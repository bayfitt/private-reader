//! Browser invitations use stable broker ids and locally sealed bearer codes.
//! The broker only receives the id, digest, and expiry; the bearer stays in
//! the Debian operator vault so uncertain commands can be retried identically.
use super::*;
use crate::live;
use control_proto::admin::{BrowserId, Change, Status};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const BROWSER_CODE_PREFIX: &str = "browser-invite-";
const BROWSER_ID_PREFIX: &str = "bi-";
const BROWSER_LIFETIME: u64 = 7 * 24 * 60 * 60;
const MAX_BROWSER_INVITES: usize = 1024;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct BrowserInviteEntry {
    pub(super) id: String,
    pub(super) issued_at: u64,
    pub(super) expires_at: u64,
    pub(super) status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) pending: Option<Pending>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) vault: Option<VaultEntry>,
}

fn browser_id_text(id: &BrowserId) -> String {
    format!("{BROWSER_ID_PREFIX}{}", hex::encode_upper(id))
}

fn browser_id(value: &str) -> Result<BrowserId> {
    ensure!(
        value.len() == BROWSER_ID_PREFIX.len() + 32
            && value.starts_with(BROWSER_ID_PREFIX)
            && value[BROWSER_ID_PREFIX.len()..]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte)),
        "invalid browser invitation id"
    );
    let mut id = [0; 16];
    hex::decode_to_slice(&value[BROWSER_ID_PREFIX.len()..], &mut id)?;
    ensure!(id != [0; 16], "invalid browser invitation id");
    Ok(id)
}

fn valid_code(value: &str) -> bool {
    value.len() == BROWSER_CODE_PREFIX.len() + 64
        && value.starts_with(BROWSER_CODE_PREFIX)
        && value[BROWSER_CODE_PREFIX.len()..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn read_code(base: &Path, entry: &BrowserInviteEntry) -> Result<Zeroizing<String>> {
    let vault = entry.vault.as_ref().context("missing browser invitation")?;
    let bytes = vault.open_bytes(base, &entry.id)?;
    let value = String::from_utf8(bytes.to_vec()).context("invalid stored browser invitation")?;
    ensure!(valid_code(&value), "invalid stored browser invitation");
    Ok(Zeroizing::new(value))
}

fn issue_change(base: &Path, entry: &BrowserInviteEntry) -> Result<Change> {
    let code = read_code(base, entry)?;
    let digest: [u8; 32] = Sha256::digest(code.as_bytes()).into();
    Ok(Change::BrowserIssue {
        id: browser_id(&entry.id)?,
        digest,
        expires_at: entry.expires_at,
    })
}

fn status_name(status: Status) -> &'static str {
    match status {
        Status::Missing => "missing",
        Status::Issued => "issued",
        Status::Enrolled => "enrolled",
        Status::Revoked => "revoked",
        Status::Declined => "declined",
        Status::Unavailable => "unavailable",
    }
}

fn apply_status(entry: &mut BrowserInviteEntry, status: Status) {
    entry.status = status_name(status).to_owned();
    match status {
        Status::Issued => {
            if entry.pending == Some(Pending::Issue) {
                entry.pending = None;
            }
            if entry.expires_at <= now() {
                entry.status = "expired".to_owned();
                entry.pending = None;
                entry.vault = None;
            }
        }
        Status::Enrolled => {
            if entry.pending == Some(Pending::Issue) {
                entry.pending = None;
            }
            entry.vault = None;
        }
        Status::Revoked => {
            entry.vault = None;
            // Browser revocation is durable in the guest's browser registry;
            // it does not wait for a WireGuard peer-table generation.
            entry.pending = None;
        }
        Status::Declined => {
            entry.pending = None;
            entry.vault = None;
        }
        Status::Missing => {
            if entry.pending == Some(Pending::Revoke) {
                entry.pending = None;
            }
            if entry.pending != Some(Pending::Issue) {
                entry.vault = None;
            }
            if entry.expires_at <= now() {
                entry.status = "expired".to_owned();
                entry.pending = None;
                entry.vault = None;
            }
        }
        Status::Unavailable => {}
    }
}

fn projected_status(entry: &BrowserInviteEntry) -> &'static str {
    if entry.pending.is_some() {
        "pending"
    } else if entry.status == "issued" && entry.expires_at <= now() {
        "expired"
    } else {
        match entry.status.as_str() {
            "issued" => "issued",
            "enrolled" => "enrolled",
            "expired" => "expired",
            "revoked" => "revoked",
            "declined" => "declined",
            "missing" => "missing",
            "unavailable" => "unavailable",
            _ => "unavailable",
        }
    }
}

fn normalize_expired(entry: &mut BrowserInviteEntry) -> bool {
    if entry.pending.is_none()
        && entry.expires_at <= now()
        && matches!(entry.status.as_str(), "issued" | "missing" | "expired")
    {
        let changed = entry.status != "expired" || entry.vault.is_some();
        entry.status = "expired".to_owned();
        entry.vault = None;
        changed
    } else {
        false
    }
}

fn needs_inspection(entry: &BrowserInviteEntry) -> bool {
    entry.pending.is_some()
        || !matches!(
            entry.status.as_str(),
            "enrolled" | "revoked" | "declined" | "expired"
        )
}

fn is_terminal(entry: &BrowserInviteEntry) -> bool {
    entry.pending.is_none() && matches!(entry.status.as_str(), "revoked" | "declined" | "expired")
}

fn has_capacity(entries: &[BrowserInviteEntry]) -> bool {
    entries.len() < MAX_BROWSER_INVITES || entries.iter().any(is_terminal)
}

fn make_room(entries: &mut Vec<BrowserInviteEntry>) -> Result<()> {
    while entries.len() >= MAX_BROWSER_INVITES {
        let oldest_terminal = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| is_terminal(entry))
            .min_by_key(|(_, entry)| entry.issued_at)
            .map(|(index, _)| index);
        let Some(index) = oldest_terminal else {
            bail!("browser invitation capacity reached")
        };
        entries.remove(index);
    }
    Ok(())
}

fn random_nonzero<const N: usize>() -> Result<[u8; N]> {
    for _ in 0..8 {
        let mut bytes = [0; N];
        getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("private entropy unavailable"))?;
        if bytes != [0; N] {
            return Ok(bytes);
        }
    }
    bail!("private entropy unavailable")
}

fn make_entry(base: &Path) -> Result<BrowserInviteEntry> {
    let id = random_nonzero::<16>()?;
    let code = Zeroizing::new(format!(
        "{BROWSER_CODE_PREFIX}{}",
        hex::encode(random_nonzero::<32>()?)
    ));
    let issued_at = now();
    let expires_at = issued_at
        .checked_add(BROWSER_LIFETIME)
        .context("browser invitation expiry exhausted")?;
    let id = browser_id_text(&id);
    let vault = VaultEntry::seal_bytes(base, &id, code.as_bytes())?;
    Ok(BrowserInviteEntry {
        id,
        issued_at,
        expires_at,
        status: "missing".to_owned(),
        pending: Some(Pending::Issue),
        vault: Some(vault),
    })
}

fn response(entry: &BrowserInviteEntry, code: Option<&str>) -> Value {
    let mut value = json!({
        "ok": true,
        "id": entry.id.as_str(),
        "status": projected_status(entry),
        "pending": entry.pending.is_some(),
    });
    if let Some(code) = code {
        value["code"] = json!(code);
    }
    value
}

impl Console {
    pub(super) fn browser_dashboard_state(&self) -> Result<(Vec<Value>, bool)> {
        let mut entries = self.store.load_browser_invites()?;
        ensure!(
            entries.iter().all(|entry| browser_id(&entry.id).is_ok()),
            "invalid browser invitation metadata"
        );
        ensure!(
            entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == entries.len(),
            "duplicate browser invitation id"
        );
        let mut dirty = false;
        for entry in &mut entries {
            dirty |= normalize_expired(entry);
        }
        let provisioned = self.base.join("management.json").is_file();
        let mut control_failed = !provisioned;

        if provisioned {
            for entry in entries.iter_mut().filter(|entry| needs_inspection(entry)) {
                match live::call(&self.base, Change::BrowserInspect(browser_id(&entry.id)?)) {
                    Ok(receipt) if receipt.status == Status::Unavailable => {
                        control_failed = true;
                        break;
                    }
                    Ok(receipt) => {
                        let old = (entry.status.clone(), entry.pending, entry.vault.is_some());
                        apply_status(entry, receipt.status);
                        dirty |=
                            old != (entry.status.clone(), entry.pending, entry.vault.is_some());
                    }
                    Err(_) => {
                        control_failed = true;
                        break;
                    }
                }
            }
        }

        if control_failed {
            for entry in entries.iter_mut().filter(|entry| needs_inspection(entry)) {
                if entry.status != "unavailable" {
                    entry.status = "unavailable".to_owned();
                    dirty = true;
                }
            }
        }
        if dirty {
            self.store.save_browser_invites(&entries)?;
        }

        let can_issue = provisioned
            && has_capacity(&entries)
            && !entries
                .iter()
                .any(|entry| entry.pending == Some(Pending::Issue));
        let items = entries
            .iter()
            .map(|entry| {
                let status = projected_status(entry);
                let code_is_available = entry.vault.is_some()
                    && entry.pending.is_none()
                    && status == "issued"
                    && provisioned;
                let revocable = entry.pending.is_none()
                    && matches!(entry.status.as_str(), "issued" | "enrolled")
                    && provisioned;
                json!({
                    "id": entry.id.as_str(),
                    "status": status,
                    "issued_at": entry.issued_at,
                    "created_at": entry.issued_at,
                    "expires_at": entry.expires_at,
                    "pending": entry.pending.is_some(),
                    "copyable": code_is_available,
                    "revocable": revocable,
                })
            })
            .collect();
        Ok((items, can_issue))
    }

    pub fn change_browser(&self, id: Option<&str>, action: &str) -> Result<Value> {
        ensure!(
            self.base.join("management.json").is_file(),
            "browser issuance is not provisioned"
        );
        let mut entries = self.store.load_browser_invites()?;
        ensure!(
            entries.iter().all(|entry| browser_id(&entry.id).is_ok()),
            "invalid browser invitation metadata"
        );
        ensure!(
            entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == entries.len(),
            "duplicate browser invitation id"
        );

        let index = if id.is_none() && action == "issue" {
            make_room(&mut entries)?;
            ensure!(
                !entries
                    .iter()
                    .any(|entry| entry.pending == Some(Pending::Issue)),
                "resolve the previous browser issuance first"
            );
            entries.push(make_entry(&self.base)?);
            let index = entries.len() - 1;
            // The sealed bearer and stable id must be durable before the first
            // signed request leaves Debian. A retry then sends the same change.
            self.store.save_browser_invites(&entries)?;
            index
        } else {
            let id = id.context("browser invitation id is required")?;
            let id_bytes = browser_id(id)?;
            let index = entries
                .iter()
                .position(|entry| entry.id == id)
                .context("unknown browser invitation")?;
            match action {
                "copy" => {
                    ensure!(
                        entries[index].pending.is_none()
                            && entries[index].status == "issued"
                            && entries[index].expires_at > now()
                            && entries[index].vault.is_some(),
                        "browser invitation is unavailable"
                    );
                }
                "revoke" => {
                    ensure!(
                        entries[index].pending.is_none(),
                        "resolve the previous change first"
                    );
                    ensure!(
                        matches!(entries[index].status.as_str(), "issued" | "enrolled"),
                        "browser invitation is unavailable"
                    );
                    entries[index].pending = Some(Pending::Revoke);
                    self.store.save_browser_invites(&entries)?;
                }
                "retry" => ensure!(
                    entries[index].pending.is_some(),
                    "no browser change to retry"
                ),
                _ => bail!("invalid browser action"),
            }
            // Decode here as validation before any state change or live request.
            ensure!(
                id_bytes == browser_id(&entries[index].id)?,
                "browser invitation id mismatch"
            );
            index
        };

        let entry = &entries[index];
        let change = match (action, entry.pending) {
            ("issue", Some(Pending::Issue)) => issue_change(&self.base, entry)?,
            ("retry", Some(Pending::Issue)) if entry.expires_at > now() => {
                issue_change(&self.base, entry)?
            }
            ("retry", Some(Pending::Issue)) | ("copy", None) => {
                Change::BrowserInspect(browser_id(&entry.id)?)
            }
            ("revoke", Some(Pending::Revoke)) | ("retry", Some(Pending::Revoke)) => {
                Change::BrowserRevoke(browser_id(&entry.id)?)
            }
            _ => bail!("browser action is unavailable"),
        };

        let receipt = live::call(&self.base, change)?;
        apply_status(&mut entries[index], receipt.status);
        let code = if receipt.status == Status::Issued
            && entries[index].expires_at > now()
            && matches!(action, "issue" | "copy" | "retry")
            && entries[index].pending.is_none()
        {
            Some(read_code(&self.base, &entries[index])?)
        } else {
            None
        };
        self.store.save_browser_invites(&entries)?;
        Ok(response(
            &entries[index],
            code.as_ref().map(|value| value.as_str()),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn test_vault(dir: &Path) -> Result<()> {
        let path = dir.join("invite.vault");
        fs::write(&path, [5; 32])?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        Ok(())
    }

    #[test]
    fn stable_issue_change_uses_only_encrypted_bearer_storage() -> Result<()> {
        let dir = tempfile::tempdir()?;
        test_vault(dir.path())?;
        let code = format!("{BROWSER_CODE_PREFIX}{}", "a".repeat(64));
        let entry = BrowserInviteEntry {
            id: browser_id_text(&[7; 16]),
            issued_at: now(),
            expires_at: now() + BROWSER_LIFETIME,
            status: "missing".into(),
            pending: Some(Pending::Issue),
            vault: Some(VaultEntry::seal_bytes(
                dir.path(),
                &browser_id_text(&[7; 16]),
                code.as_bytes(),
            )?),
        };
        let first = issue_change(dir.path(), &entry)?;
        let retry = issue_change(dir.path(), &entry)?;
        assert!(first == retry, "an uncertain issue must retry identically");
        assert!(!serde_json::to_string(&entry)?.contains(&code));
        assert!(valid_code(&read_code(dir.path(), &entry)?));

        let store = Store::open(dir.path(), &Index::new(), 0)?;
        store.save_browser_invites(std::slice::from_ref(&entry))?;
        drop(store);
        let database = fs::read(dir.path().join("reader-operator.db"))?;
        assert!(
            !database
                .windows(code.len())
                .any(|window| window == code.as_bytes())
        );
        let store = Store::open(dir.path(), &Index::new(), 0)?;
        let restored = store.load_browser_invites()?;
        assert_eq!(restored.len(), 1);
        assert!(issue_change(dir.path(), &restored[0])? == first);
        Ok(())
    }

    #[test]
    fn dashboard_projection_never_contains_the_bearer() -> Result<()> {
        let dir = tempfile::tempdir()?;
        test_vault(dir.path())?;
        let code = format!("{BROWSER_CODE_PREFIX}{}", "b".repeat(64));
        let entry = BrowserInviteEntry {
            id: browser_id_text(&[8; 16]),
            issued_at: now(),
            expires_at: now() + BROWSER_LIFETIME,
            status: "issued".into(),
            pending: None,
            vault: Some(VaultEntry::seal_bytes(
                dir.path(),
                &browser_id_text(&[8; 16]),
                code.as_bytes(),
            )?),
        };
        let list_state = json!({
            "id": entry.id.as_str(),
            "status": projected_status(&entry),
            "issued_at": entry.issued_at,
            "created_at": entry.issued_at,
            "expires_at": entry.expires_at,
            "pending": entry.pending.is_some(),
            "copyable": true,
            "revocable": true,
        });
        assert!(!list_state.to_string().contains(&code));
        assert!(!serde_json::to_string(&entry)?.contains(&code));
        Ok(())
    }

    #[test]
    fn ids_are_canonical_and_expired_codes_are_not_copyable() -> Result<()> {
        let id = browser_id_text(&[9; 16]);
        assert_eq!(browser_id(&id)?, [9; 16]);
        assert!(browser_id("bi-00000000000000000000000000000000").is_err());
        assert!(browser_id("bi-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").is_err());
        let entry = BrowserInviteEntry {
            id,
            issued_at: now().saturating_sub(BROWSER_LIFETIME + 1),
            expires_at: now().saturating_sub(1),
            status: "issued".into(),
            pending: None,
            vault: None,
        };
        assert_eq!(projected_status(&entry), "expired");
        Ok(())
    }

    #[test]
    fn expired_invites_are_normalized_without_guest_inspection() -> Result<()> {
        let dir = tempfile::tempdir()?;
        test_vault(dir.path())?;
        let id = browser_id_text(&[11; 16]);
        let mut entry = BrowserInviteEntry {
            id: id.clone(),
            issued_at: now().saturating_sub(BROWSER_LIFETIME + 1),
            expires_at: now().saturating_sub(1),
            status: "issued".into(),
            pending: None,
            vault: Some(VaultEntry::seal_bytes(dir.path(), &id, b"expired-bearer")?),
        };

        assert!(normalize_expired(&mut entry));
        assert_eq!(entry.status, "expired");
        assert!(entry.vault.is_none());
        assert!(!needs_inspection(&entry));
        assert!(!normalize_expired(&mut entry));
        Ok(())
    }

    #[test]
    fn bounded_history_evicts_oldest_terminal_invite_first() {
        let mut entries = (0..MAX_BROWSER_INVITES)
            .map(|index| {
                let mut id = [0; 16];
                id[14..].copy_from_slice(&((index + 1) as u16).to_be_bytes());
                BrowserInviteEntry {
                    id: browser_id_text(&id),
                    issued_at: index as u64 + 1,
                    expires_at: u64::MAX,
                    status: "enrolled".into(),
                    pending: None,
                    vault: None,
                }
            })
            .collect::<Vec<_>>();
        entries[5].status = "revoked".into();
        entries[10].status = "declined".into();
        let oldest_terminal_id = entries[5].id.clone();

        assert!(has_capacity(&entries));
        make_room(&mut entries).expect("terminal history can be pruned");
        assert_eq!(entries.len(), MAX_BROWSER_INVITES - 1);
        assert!(!entries.iter().any(|entry| entry.id == oldest_terminal_id));
        assert!(has_capacity(&entries));
    }

    #[test]
    fn bounded_history_rejects_when_all_invites_are_live_or_pending() {
        let entries = (0..MAX_BROWSER_INVITES)
            .map(|index| BrowserInviteEntry {
                id: format!("entry-{index}"),
                issued_at: index as u64,
                expires_at: u64::MAX,
                status: "enrolled".into(),
                pending: None,
                vault: None,
            })
            .collect::<Vec<_>>();
        assert!(!has_capacity(&entries));
        assert!(make_room(&mut entries.clone()).is_err());
    }

    #[test]
    fn authenticated_browser_revocation_clears_pending_without_hub_apply() {
        let mut entry = BrowserInviteEntry {
            id: browser_id_text(&[10; 16]),
            issued_at: now(),
            expires_at: now() + BROWSER_LIFETIME,
            status: "issued".into(),
            pending: Some(Pending::Revoke),
            vault: None,
        };
        apply_status(&mut entry, Status::Revoked);
        assert_eq!(entry.status, "revoked");
        assert!(entry.pending.is_none());
    }
}
