//! A prepared invitation is sealed and recorded before the first message to
//! the guest. Lost replies, even during a host restart, reuse the same serial.
use super::*;
use crate::live;
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};
use control_proto::{
    Key,
    admin::{Change, Serial, Status},
};
use zeroize::Zeroizing;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct VaultEntry {
    nonce: [u8; 24],
    ciphertext: String,
}
#[derive(Deserialize)]
struct Prepared<'a> {
    digest: Key,
    descriptor: &'a str,
    code: &'a str,
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub(super) enum Pending {
    Issue,
    Revoke,
}
fn serial_bytes(serial: &str) -> Result<Serial> {
    ensure!(id(serial), "invalid serial");
    let mut bytes = [0; 12];
    hex::decode_to_slice(serial, &mut bytes)?;
    Ok(bytes)
}
fn prepared<'a>(bytes: &'a [u8], serial: &str) -> Result<Prepared<'a>> {
    let item: Prepared<'a> = serde_json::from_slice(bytes).context("invalid mint response")?;
    ensure!(
        item.digest[..12] == serial_bytes(serial)?
            && item.code.len() <= 8192
            && item.code.starts_with("private-reader:4:invite:")
            && item.descriptor.starts_with("descriptor:x25519:"),
        "invite metadata mismatch"
    );
    Ok(item)
}
impl VaultEntry {
    fn seal(base: &Path, serial: &str, bytes: &[u8]) -> Result<Self> {
        prepared(bytes, serial)?;
        let mut nonce = [0; 24];
        getrandom::fill(&mut nonce).map_err(|_| anyhow::anyhow!("no entropy for storage"))?;
        let key = live::private(&base.join("invite.vault"))?;
        let sealed = XChaCha20Poly1305::new((&*key).into())
            .encrypt(
                (&nonce).into(),
                Payload {
                    msg: bytes,
                    aad: serial.as_bytes(),
                },
            )
            .map_err(|_| anyhow::anyhow!("could not protect invitation"))?;
        Ok(Self {
            nonce,
            ciphertext: hex::encode(sealed),
        })
    }
    fn open(&self, base: &Path, serial: &str) -> Result<Zeroizing<Vec<u8>>> {
        ensure!(self.ciphertext.len() <= 24000, "invalid invitation record");
        let key = live::private(&base.join("invite.vault"))?;
        XChaCha20Poly1305::new((&*key).into())
            .decrypt(
                (&self.nonce).into(),
                Payload {
                    msg: &hex::decode(&self.ciphertext)?,
                    aad: serial.as_bytes(),
                },
            )
            .map(Zeroizing::new)
            .map_err(|_| anyhow::anyhow!("could not verify stored invitation"))
    }
}

// A second invitation for the same device must advance its signed profile.
// Only the owner of the exclusive console lock calls this. Reserving an
// unused number after a crash is harmless, reusing the last value is not.
fn reserve_epoch(base: &Path, floor: u64) -> Result<u64> {
    let path = base.join("invite-epoch.json");
    let previous = if path.try_exists()? {
        serde_json::from_reader::<_, u64>(File::open(&path)?)?
    } else {
        0
    };
    let value = previous
        .max(floor)
        .checked_add(1)
        .context("epoch exhausted")?
        .max(now());
    save_json(&path, &value)?;
    Ok(value)
}

impl Console {
    pub(super) fn create_code(&self, map: &mut Index, name: &str) -> Result<String> {
        ensure!(
            capacity(map) && !map.values().any(|e| e.pending == Some(Pending::Issue)),
            "resolve the previous issuance before creating another"
        );
        let hints: Endpoints =
            serde_json::from_reader(File::open(self.base.join("state/endpoints.json"))?)?;
        ensure!(
            hints.v6.is_ipv6() && hints.v4.is_none_or(|s| s.is_ipv4()),
            "invalid hub addresses"
        );
        let stun = hints
            .reflectors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let mut issue = Command::new(self.base.join("bin/mint"));
        issue
            .arg("prepare")
            .arg(self.base.join("management.json"))
            .arg(self.base.join("signing-root"))
            .arg(reserve_epoch(&self.base, self.config.epoch)?.to_string())
            .arg(hints.v6.to_string());
        if let Some(v4) = hints.v4 {
            issue.arg(v4.to_string());
        }
        let bytes = Zeroizing::new(sign::run(&mut issue, Some(&stun))?);
        let item: Prepared<'_> =
            serde_json::from_slice(&bytes).context("invalid private preparation")?;
        let serial = hex::encode_upper(&item.digest[..12]);
        ensure!(!map.contains_key(&serial), "existing serial");
        let mut entry = Entry {
            created_at: now(),
            name: name.trim().to_owned(),
            vault: Some(VaultEntry::seal(&self.base, &serial, &bytes)?),
            pending: Some(Pending::Issue),
            ..Entry::default()
        };
        entry.add(now(), "One-use invite prepared");
        map.insert(serial.clone(), entry);
        save_json(&self.index_path(), map)?;
        Ok(serial)
    }

    pub(super) fn live_change(&self, map: &mut Index, serial: &str, action: &str) -> Result<Value> {
        let entry = map.get_mut(serial).context("unknown invite")?;
        if action == "revoke" {
            ensure!(
                entry.pending != Some(Pending::Issue),
                "confirm issuance first"
            );
            ensure!(entry.revoked.is_none(), "already revoked");
            entry.pending = Some(Pending::Revoke);
            entry.add(now(), "Revocation requested");
            save_json(&self.index_path(), map)?;
        }
        let entry = map.get_mut(serial).context("unknown invite")?;
        let serial_bytes = serial_bytes(serial)?;
        let change = match (action, entry.pending) {
            ("copy", None) if entry.issued() && entry.vault.is_some() => {
                Change::Inspect(serial_bytes)
            }
            ("mint" | "retry", Some(Pending::Issue)) => {
                let bytes = entry
                    .vault
                    .as_ref()
                    .context("missing invite")?
                    .open(&self.base, serial)?;
                let item = prepared(&bytes, serial)?;
                Change::Issue {
                    digest: item.digest,
                    descriptor: item
                        .descriptor
                        .try_into()
                        .map_err(|_| anyhow::anyhow!("invalid descriptor"))?,
                }
            }
            ("revoke" | "retry", Some(Pending::Revoke)) => Change::Revoke(serial_bytes),
            _ => bail!("invite action is unavailable"),
        };
        let mut receipt = live::call(&self.base, change)?;
        // A revoke normally gets its durable receipt just before the hub
        // acknowledges the changed table. Ask once more after that exchange
        // so the owner needn't click again. A lost confirmation stays pending.
        if entry.pending == Some(Pending::Revoke)
            && receipt.status == Status::Revoked
            && !receipt.hub_applied
        {
            std::thread::sleep(std::time::Duration::from_millis(1600));
            if let Ok(confirmation) = live::call(&self.base, Change::Inspect(serial_bytes))
                && confirmation.status == Status::Revoked
                && confirmation.generation >= receipt.generation
            {
                receipt = confirmation;
            }
        }
        let mut response = json!({"ok":true, "serial":serial});
        match receipt.status {
            Status::Issued if entry.pending != Some(Pending::Revoke) => {
                if action == "copy" {
                    let bytes = entry
                        .vault
                        .as_ref()
                        .context("missing invite")?
                        .open(&self.base, serial)?;
                    let code = prepared(&bytes, serial)?.code;
                    response["code"] = json!(code);
                    entry.add(now(), "Invitation retrieved");
                } else {
                    entry.add(now(), "One-use invite issued");
                }
                entry.pending = None;
            }
            Status::Enrolled => {
                entry.enrolled.get_or_insert_with(now);
                entry.vault = None;
                if entry.pending == Some(Pending::Issue) {
                    entry.pending = None;
                }
                entry.add(now(), "Enrollment confirmed");
            }
            Status::Revoked => {
                entry.vault = None;
                if receipt.hub_applied {
                    entry.revoked.get_or_insert_with(now);
                    entry.pending = None;
                    entry.add(now(), "Revocation confirmed by hub");
                    if self.path(serial).try_exists()? {
                        fs::remove_file(self.path(serial))?;
                    }
                } else {
                    entry.pending = Some(Pending::Revoke);
                    entry.add(now(), "Registry revoked · awaiting hub confirmation");
                }
            }
            Status::Declined if entry.pending == Some(Pending::Issue) => {
                // An authenticated refusal is conclusive. No credential was shared.
                map.remove(serial);
                save_json(&self.index_path(), map)?;
                bail!("broker declined the new invitation")
            }
            _ => bail!("broker could not confirm invitation"),
        }
        response["pending"] = json!(entry.pending.is_some());
        save_json(&self.index_path(), map)?;
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[test]
    fn issued_profile_always_advances_past_the_installed_epoch() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let first = reserve_epoch(dir.path(), 7)?;
        assert!(first > 7);
        assert!(reserve_epoch(dir.path(), 7)? > first);
        assert!(reserve_epoch(dir.path(), u64::MAX).is_err());
        Ok(())
    }
    #[test]
    fn stored_credentials_are_confidential_and_bound_to_serial() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let key = dir.path().join("invite.vault");
        fs::write(&key, [5; 32])?;
        fs::set_permissions(&key, fs::Permissions::from_mode(0o600))?;
        let serial = hex::encode_upper([7; 12]);
        let value = json!({"digest":vec![7u8;32],"descriptor":"descriptor:x25519:mock","code":"private-reader:4:invite:test-secret"});
        let raw = serde_json::to_vec(&value)?;
        let vault = VaultEntry::seal(dir.path(), &serial, &raw)?;
        assert!(!serde_json::to_string(&vault)?.contains("test-secret"));
        assert_eq!(*vault.open(dir.path(), &serial)?, raw);
        assert!(vault.open(dir.path(), &hex::encode_upper([8; 12])).is_err());
        Ok(())
    }
}
