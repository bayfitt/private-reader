//! Live grants are part of the registry snapshot. Merge with the recovery
//! anchor and legacy config on boot, so there is no second file to commit.
use super::*;
use control_proto::admin::{Change, Status};

impl Registry {
    fn browser_status(record: &BrowserCredentialRecord) -> Status {
        if record.revoked_at.is_some() {
            Status::Revoked
        } else if record.session.is_some() {
            Status::Enrolled
        } else {
            Status::Issued
        }
    }

    fn manage_browser_issue(
        &mut self,
        id: BrowserId,
        digest: Key,
        expires_at: u64,
    ) -> Result<Status> {
        self.ensure_healthy()?;
        if id == [0; 16] || digest == [0; 32] {
            return Ok(Status::Declined);
        }

        if let Some(record) = self
            .db
            .browser_credentials
            .iter()
            .find(|record| record.invite_id == id)
        {
            return Ok(
                if record.invite_digest == digest && record.expires_at == expires_at {
                    Self::browser_status(record)
                } else {
                    Status::Declined
                },
            );
        }

        if self.db.browser_credentials.iter().any(|record| {
            record.invite_digest == digest
                || record
                    .session
                    .as_ref()
                    .is_some_and(|session| session.digest == digest)
                || record
                    .session
                    .as_ref()
                    .is_some_and(|session| session.id == id)
        }) || self.db.invites.contains(&digest)
            || self.db.serials.iter().any(|record| record.digest == digest)
        {
            return Ok(Status::Declined);
        }

        let now = unix_seconds()?;
        let Some(latest_expiry) = now.checked_add(MAX_BROWSER_INVITE_LIFETIME) else {
            return Ok(Status::Declined);
        };
        if expires_at <= now || expires_at > latest_expiry {
            return Ok(Status::Declined);
        }
        if self.db.browser_credentials.len() >= MAX_BROWSER_CREDENTIALS {
            return Ok(Status::Declined);
        }

        let mut next = self.db.clone();
        next.browser_credentials.push(BrowserCredentialRecord {
            invite_id: id,
            invite_digest: digest,
            issued_at: now,
            expires_at,
            redeemed_at: None,
            revoked_at: None,
            session: None,
        });
        // Browser credentials do not affect WireGuard peers or relay routes.
        self.commit(next, false)?;
        Ok(Status::Issued)
    }

    fn manage_browser_inspect(&self, id: BrowserId) -> Result<Status> {
        self.ensure_healthy()?;
        if id == [0; 16] {
            return Ok(Status::Declined);
        }
        Ok(self
            .db
            .browser_credentials
            .iter()
            .find(|record| record.invite_id == id)
            .map_or(Status::Missing, Self::browser_status))
    }

    fn manage_browser_revoke(&mut self, id: BrowserId) -> Result<Status> {
        self.ensure_healthy()?;
        if id == [0; 16] {
            return Ok(Status::Declined);
        }
        let Some(record) = self
            .db
            .browser_credentials
            .iter()
            .find(|record| record.invite_id == id)
        else {
            return Ok(Status::Missing);
        };
        if record.revoked_at.is_some() {
            return Ok(Status::Revoked);
        }

        self.revoke_browser_invite(&browser_id_text(BROWSER_INVITE_ID_PREFIX, &id))?;
        Ok(Status::Revoked)
    }

    fn manage_browser_change(&mut self, change: &Change) -> Result<Option<Status>> {
        match change {
            Change::BrowserIssue {
                id,
                digest,
                expires_at,
            } => self
                .manage_browser_issue(*id, *digest, *expires_at)
                .map(Some),
            Change::BrowserInspect(id) => self.manage_browser_inspect(*id).map(Some),
            Change::BrowserRevoke(id) => self.manage_browser_revoke(*id).map(Some),
            _ => Ok(None),
        }
    }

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
        if let Some(status) = self.manage_browser_change(change)? {
            return Ok(status);
        }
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
        #[cfg(feature = "full-network")]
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
    use sha2::{Digest, Sha256};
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

    fn browser_registry_dir() -> Result<std::path::PathBuf> {
        let dir = std::env::temp_dir().join(hex::encode(random()?));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(dir)
    }

    #[test]
    fn browser_issue_replay_conflicts_inspect_and_revoke() -> Result<()> {
        let dir = browser_registry_dir()?;
        let cfg = cfg();
        let mut db = Registry::open(&dir, true)?;
        let generation = db.table().0;
        let token = format!("{BROWSER_INVITE_PREFIX}{}", "a".repeat(64));
        let digest: Key = Sha256::digest(token.as_bytes()).into();
        let id = [91; 16];
        let expires_at = unix_seconds()? + 600;
        let issue = Change::BrowserIssue {
            id,
            digest,
            expires_at,
        };

        assert_eq!(db.manage(&issue, &cfg)?, Status::Issued);
        assert_eq!(db.manage(&issue, &cfg)?, Status::Issued);
        assert_eq!(db.table().0, generation);
        assert_eq!(
            db.manage(&Change::BrowserInspect(id), &cfg)?,
            Status::Issued
        );
        assert_eq!(
            db.manage(&Change::BrowserInspect([92; 16]), &cfg)?,
            Status::Missing
        );

        assert_eq!(
            db.manage(
                &Change::BrowserIssue {
                    id,
                    digest: [93; 32],
                    expires_at,
                },
                &cfg,
            )?,
            Status::Declined,
            "an existing id cannot be rebound to another digest"
        );
        assert_eq!(
            db.manage(
                &Change::BrowserIssue {
                    id,
                    digest,
                    expires_at: expires_at + 1,
                },
                &cfg,
            )?,
            Status::Declined,
            "an existing id cannot be replayed with a different expiry"
        );
        assert_eq!(
            db.manage(
                &Change::BrowserIssue {
                    id: [92; 16],
                    digest,
                    expires_at,
                },
                &cfg,
            )?,
            Status::Declined,
            "a digest cannot be rebound to a different id"
        );

        let session_token = format!("{BROWSER_SESSION_PREFIX}{}", "b".repeat(64));
        let active = db.redeem_browser_invite(&token, &session_token, 3600)?;
        assert_eq!(active.status, "active");
        let session_record = db.db.browser_credentials[0].session.as_ref().unwrap();
        let session_id = session_record.id;
        let session_digest = session_record.digest;
        assert_eq!(
            db.manage(
                &Change::BrowserIssue {
                    id: session_id,
                    digest: [94; 32],
                    expires_at,
                },
                &cfg,
            )?,
            Status::Declined,
            "an invitation ID cannot collide with an existing session ID"
        );
        assert_eq!(
            db.manage(
                &Change::BrowserIssue {
                    id: [95; 16],
                    digest: session_digest,
                    expires_at,
                },
                &cfg,
            )?,
            Status::Declined,
            "a digest cannot collide with an existing session digest"
        );
        assert_eq!(db.manage(&issue, &cfg)?, Status::Enrolled);
        assert_eq!(
            db.manage(&Change::BrowserInspect(id), &cfg)?,
            Status::Enrolled
        );
        assert_eq!(
            db.manage(&Change::BrowserRevoke(id), &cfg)?,
            Status::Revoked
        );
        assert_eq!(
            db.manage(&Change::BrowserRevoke(id), &cfg)?,
            Status::Revoked
        );
        assert_eq!(
            db.manage(&Change::BrowserInspect(id), &cfg)?,
            Status::Revoked
        );
        assert_eq!(db.manage(&issue, &cfg)?, Status::Revoked);
        assert!(db.lookup_browser_session(&session_token)?.is_none());
        assert_eq!(
            db.lookup_browser_session_status(&session_token)?
                .unwrap()
                .status,
            "revoked"
        );
        assert_eq!(db.table().0, generation);
        drop(db);

        let mut db = Registry::open(&dir, false)?;
        assert_eq!(
            db.manage(&Change::BrowserInspect(id), &cfg)?,
            Status::Revoked
        );
        assert_eq!(db.table().0, generation);
        drop(db);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn browser_issue_rejects_invalid_ids_digests_and_expiry() -> Result<()> {
        let dir = browser_registry_dir()?;
        let cfg = cfg();
        let mut db = Registry::open(&dir, true)?;
        let now = unix_seconds()?;
        for (id, digest, expires_at) in [
            ([0; 16], [1; 32], now + 60),
            ([1; 16], [0; 32], now + 60),
            ([2; 16], [3; 32], now),
            ([4; 16], [5; 32], now.saturating_sub(1)),
            ([6; 16], [7; 32], now + MAX_BROWSER_INVITE_LIFETIME + 1),
        ] {
            assert_eq!(
                db.manage(
                    &Change::BrowserIssue {
                        id,
                        digest,
                        expires_at,
                    },
                    &cfg,
                )?,
                Status::Declined
            );
        }
        assert_eq!(db.list_browser_invites()?.len(), 0);
        assert_eq!(
            db.manage(&Change::BrowserInspect([0; 16]), &cfg)?,
            Status::Declined
        );
        assert_eq!(
            db.manage(&Change::BrowserRevoke([0; 16]), &cfg)?,
            Status::Declined
        );
        drop(db);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
}
