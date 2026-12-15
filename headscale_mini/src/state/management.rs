//! Live grants are part of the registry snapshot. Merge with the recovery
//! anchor and legacy config on boot, so there is no second file to commit.
use super::*;
use control_proto::admin::{Change, Status};

impl Registry {
    pub(crate) fn authorized_descriptors(&self, base: &[String]) -> Result<Vec<String>> {
        self.ensure_healthy()?;
        ensure!(!base.is_empty(), "missing recovery key");
        let revoked = revoked_discovery_keys(&self.db);
        let mut keys = vec![base[0].clone()];
        for item in base.iter().skip(1) {
            if !revoked.iter().any(|key| key.eq_ignore_ascii_case(item)) {
                push_discovery_key(&mut keys, Some(item));
            }
        }
        for record in &self.db.serials {
            if record.revoked_at.is_none() {
                push_discovery_key(&mut keys, record.discovery_key.as_deref());
            }
        }
        Ok(keys)
    }

    pub(crate) fn manage(&mut self, change: &Change, cfg: &Config) -> Result<Status> {
        self.ensure_healthy()?;
        let serial = change.serial();
        let found = self
            .db
            .serials
            .iter()
            .find(|r| serial_for_digest(&r.digest) == serial);
        if let Some(record) = found {
            if let Change::Issue { digest, descriptor } = change {
                if *digest != record.digest
                    || record.discovery_key.as_deref() != Some(descriptor.as_str())
                {
                    return Ok(Status::Declined);
                }
            }
            // A repeated delivery cannot reinstate a revoked or spent code.
            if record.revoked_at.is_some() {
                return Ok(Status::Revoked);
            }
            if matches!(change, Change::Revoke(_)) {
                self.revoke_serial(&serial_text(&serial))?;
                return Ok(Status::Revoked);
            }
            return Ok(if record.enrolled_at.is_some() {
                Status::Enrolled
            } else {
                Status::Issued
            });
        }
        let Change::Issue { digest, descriptor } = change else {
            return Ok(Status::Missing);
        };
        let mut keys = self.authorized_descriptors(&cfg.discovery)?;
        // Arti recommends at most 160 descriptor clients, including recovery.
        if *digest == [0; 32]
            || keys.len() >= 160
            || self.db.invites.len() >= MAX_INVITES
            || self.db.serials.len() >= MAX_SERIALS
            || self.db.invites.len() + self.db.devices.len() >= 253
            || keys
                .iter()
                .any(|s| s.eq_ignore_ascii_case(descriptor.as_str()))
            || self.db.serials.iter().any(|s| {
                s.discovery_key
                    .as_deref()
                    .is_some_and(|key| key.eq_ignore_ascii_case(descriptor.as_str()))
            })
        {
            return Ok(Status::Declined);
        }
        keys.push(descriptor.as_str().to_owned());
        if crate::onion::config(&keys, cfg.nickname.as_deref()).is_err() {
            return Ok(Status::Declined);
        }
        self.insert_invitation(*digest, Some(descriptor.as_str()))?;
        Ok(Status::Issued)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::DirBuilderExt;
    fn cfg() -> Config {
        Config {
            hub_key: format!("nodekey:{}", hex::encode([1; 32])),
            endpoint: "192.0.2.2:51820".parse().unwrap(),
            sync_bind: "127.0.0.1:9000".parse().unwrap(),
            sync_hub: "127.0.0.2:51820".parse().unwrap(),
            discovery: vec![format!("descriptor:x25519:{}", "a".repeat(52))],
            nickname: None,
        }
    }

    #[test]
    fn replay_reload_and_revocation_preserve_other_keys() -> Result<()> {
        let cfg = cfg();
        let root = std::env::temp_dir().join(hex::encode(random()?));
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let mut db = Registry::open(&root, true)?;
        let descriptor = format!("descriptor:x25519:{}a", "b".repeat(51));
        let q = Change::Issue {
            digest: [7; 32],
            descriptor: descriptor.as_str().try_into().unwrap(),
        };
        assert_eq!(db.manage(&q, &cfg)?, Status::Issued);
        assert_eq!(db.manage(&q, &cfg)?, Status::Issued);
        assert_eq!(db.list_serials()?.len(), 1);
        let mut collision = [7; 32];
        collision[31] ^= 1;
        assert_eq!(
            db.manage(
                &Change::Issue {
                    digest: collision,
                    descriptor: descriptor.as_str().try_into().unwrap()
                },
                &cfg
            )?,
            Status::Declined
        );
        drop(db);
        let mut db = Registry::open(&root, false)?;
        assert_eq!(db.authorized_descriptors(&cfg.discovery)?.len(), 2);
        assert_eq!(
            db.manage(&Change::Revoke(q.serial()), &cfg)?,
            Status::Revoked
        );
        drop(db);
        let mut db = Registry::open(&root, false)?;
        assert_eq!(db.manage(&q, &cfg)?, Status::Revoked);
        assert_eq!(db.authorized_descriptors(&cfg.discovery)?, cfg.discovery);
        drop(db);
        fs::remove_dir_all(&root)?;
        Ok(())
    }
}
