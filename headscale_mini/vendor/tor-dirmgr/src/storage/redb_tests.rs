//! Tests for the redb-backed implementation of [`Store`].

// @@ begin test lint list maintained by maint/add_warning @@
#![allow(clippy::unwrap_used)]
#![allow(clippy::unchecked_time_subtraction)]
//! <!-- @@ end test lint list maintained by maint/add_warning @@ -->

use super::{EXPIRATION_DEFAULTS, RedbStore, Store};
use crate::Result;
use crate::docmeta::{AuthCertMeta, ConsensusMeta};
use std::path::Path;
use std::time::SystemTime;
use tempfile::tempdir;
use time::{Duration, OffsetDateTime};
use tor_netdoc::doc::authcert::AuthCertKeyIds;
use tor_netdoc::doc::netstatus::{ConsensusFlavor, Lifetime, ProtoStatuses};
use web_time_compat::SystemTimeExt;

fn open_store(path: &Path, readonly: bool) -> Result<RedbStore> {
    let mistrust = fs_mistrust::Mistrust::new_dangerously_trust_everyone();
    RedbStore::from_path_and_mistrust(path, &mistrust, readonly)
}

#[test]
fn in_memory_store_round_trips_and_is_discarded_on_restart() -> Result<()> {
    let valid_after = OffsetDateTime::from(now());
    let meta = consensus_meta(valid_after, 0xCD);
    {
        let mut store = RedbStore::in_memory(true)?;
        assert!(store.is_readonly());
        assert!(store.upgrade_to_readwrite()?);
        store.store_consensus(
            &meta,
            ConsensusFlavor::Microdesc,
            false,
            "ephemeral test consensus",
        )?;
        assert_eq!(
            store
                .latest_consensus(ConsensusFlavor::Microdesc, Some(false))?
                .unwrap()
                .as_str()?,
            "ephemeral test consensus"
        );
    }

    let reopened = RedbStore::in_memory(false)?;
    assert!(reopened
        .latest_consensus(ConsensusFlavor::Microdesc, None)?
        .is_none());
    Ok(())
}

#[test]
fn in_memory_store_fails_closed_and_recovers_after_database_limit_is_exceeded() -> Result<()> {
    // redb needs several MiB for its schema and metadata; leave enough room
    // for normal setup while keeping the attempted record well over the cap.
    const TEST_LIMIT_BYTES: usize = 8 * 1024 * 1024;

    let valid_after = OffsetDateTime::from(now());
    let retained_meta = consensus_meta(valid_after, 0xA1);
    let oversized_meta = consensus_meta(valid_after, 0xB1);
    let recovery_meta = consensus_meta(valid_after, 0xC1);
    let mut store = RedbStore::in_memory_with_limit(false, TEST_LIMIT_BYTES)?;
    store.store_consensus(
        &retained_meta,
        ConsensusFlavor::Microdesc,
        false,
        "retained consensus",
    )?;

    let oversized_contents = "x".repeat(TEST_LIMIT_BYTES * 2);
    assert!(store
        .store_consensus(
            &oversized_meta,
            ConsensusFlavor::Microdesc,
            false,
            &oversized_contents,
        )
        .is_err());
    drop(oversized_contents);

    assert_eq!(
        store
            .latest_consensus(ConsensusFlavor::Microdesc, Some(false))?
            .unwrap()
            .as_str()?,
        "retained consensus"
    );
    assert!(store
        .consensus_by_sha3_digest_of_signed_part(oversized_meta.sha3_256_of_signed())?
        .is_none());

    // A rejected over-limit transaction must leave the database usable for a
    // later write that fits. The bounded backend should reject the oversized
    // growth before modifying committed records or poisoning redb's writer.
    store.store_consensus(
        &recovery_meta,
        ConsensusFlavor::Microdesc,
        false,
        "recovered consensus",
    )?;
    assert_eq!(
        store
            .consensus_by_sha3_digest_of_signed_part(recovery_meta.sha3_256_of_signed())?
            .unwrap()
            .0
            .as_str()?,
        "recovered consensus"
    );
    Ok(())
}

fn now() -> SystemTime {
    SystemTime::get()
}

fn consensus_meta(valid_after: OffsetDateTime, digest: u8) -> ConsensusMeta {
    let hour = Duration::hours(1);
    let lifetime = Lifetime::new(
        valid_after.into(),
        (valid_after + hour).into(),
        SystemTime::from(valid_after + hour * 2),
    )
    .unwrap();
    ConsensusMeta::new(lifetime, [digest; 32], [digest.wrapping_add(1); 32])
}

fn authcert_ids(id: u8, signing: u8) -> AuthCertKeyIds {
    AuthCertKeyIds {
        id_fingerprint: [id; 20].into(),
        sk_fingerprint: [signing; 20].into(),
    }
}

#[test]
fn consensus_is_persistent_and_tracks_pending_status() -> Result<()> {
    let tmp = tempdir().unwrap();
    let valid_after = OffsetDateTime::from(now());
    let meta = consensus_meta(valid_after, 0xAB);

    {
        let mut store = open_store(tmp.path(), false)?;
        assert!(!store.is_readonly());
        store.store_consensus(
            &meta,
            ConsensusFlavor::Microdesc,
            true,
            "synthetic pending consensus",
        )?;

        assert_eq!(
            store
                .latest_consensus(ConsensusFlavor::Microdesc, Some(true))?
                .unwrap()
                .as_str()?,
            "synthetic pending consensus"
        );
        assert!(
            store
                .latest_consensus(ConsensusFlavor::Microdesc, Some(false))?
                .is_none()
        );
        assert!(
            store
                .latest_consensus_meta(ConsensusFlavor::Microdesc)?
                .is_none()
        );
    }

    {
        let mut store = open_store(tmp.path(), false)?;
        assert!(
            store
                .latest_consensus(ConsensusFlavor::Microdesc, Some(true))?
                .is_some()
        );
        store.mark_consensus_usable(&meta)?;

        let consensus = store
            .latest_consensus(ConsensusFlavor::Microdesc, Some(false))?
            .unwrap();
        assert_eq!(consensus.as_str()?, "synthetic pending consensus");
        assert!(
            store
                .latest_consensus(ConsensusFlavor::Microdesc, Some(true))?
                .is_none()
        );

        let latest = store
            .latest_consensus_meta(ConsensusFlavor::Microdesc)?
            .unwrap();
        assert_eq!(latest.sha3_256_of_signed(), &[0xAB; 32]);
        assert_eq!(latest.sha3_256_of_whole(), &[0xAC; 32]);
        assert_eq!(
            store.consensus_by_meta(&meta)?.as_str()?,
            "synthetic pending consensus"
        );
        let (consensus, by_digest_meta) = store
            .consensus_by_sha3_digest_of_signed_part(&[0xAB; 32])?
            .unwrap();
        assert_eq!(consensus.as_str()?, "synthetic pending consensus");
        assert_eq!(by_digest_meta.sha3_256_of_signed(), &[0xAB; 32]);

        store.delete_consensus(&meta)?;
        assert!(
            store
                .latest_consensus(ConsensusFlavor::Microdesc, None)?
                .is_none()
        );
        assert!(
            store
                .consensus_by_sha3_digest_of_signed_part(&[0xAB; 32])?
                .is_none()
        );
    }
    Ok(())
}

#[test]
fn authcert_microdesc_and_protocol_data_survive_reopen() -> Result<()> {
    let tmp = tempdir().unwrap();
    let timestamp = now();
    let timestamp_dt = OffsetDateTime::from(timestamp);
    let authcert = authcert_ids(3, 4);
    let other_authcert = authcert_ids(4, 3);
    let microdesc = [5_u8; 32];
    let missing_microdesc = [99_u8; 32];
    let protocols: ProtoStatuses = serde_json::from_str(
        r#"{
            "client":{"required":"Link=5 LinkAuth=3","recommended":"Link=1-5 LinkAuth=2-5"},
            "relay":{"required":"Wombat=20-22 Knish=25-27","recommended":"Wombat=20-30 Knish=20-30"}
        }"#,
    )
    .unwrap();

    {
        let mut store = open_store(tmp.path(), false)?;
        let authcert_meta = AuthCertMeta::new(
            authcert,
            timestamp,
            SystemTime::from(timestamp_dt + Duration::days(1)),
        );
        store.store_authcerts(&[(authcert_meta, "synthetic authority certificate")])?;
        store.store_microdescs(&[("synthetic microdescriptor", &microdesc)], timestamp)?;
        store.update_protocol_recommendations(timestamp, &protocols)?;
    }

    let store = open_store(tmp.path(), true)?;
    assert!(store.is_readonly());

    let certs = store.authcerts(&[authcert, other_authcert])?;
    assert_eq!(certs.len(), 1);
    assert_eq!(
        certs.get(&authcert).unwrap(),
        "synthetic authority certificate"
    );

    let microdescs = store.microdescs(&[microdesc, missing_microdesc])?;
    assert_eq!(microdescs.len(), 1);
    assert_eq!(
        microdescs.get(&microdesc).unwrap(),
        "synthetic microdescriptor"
    );

    let (cached_at, cached_protocols) = store.cached_protocol_recommendations()?.unwrap();
    assert_eq!(cached_at, timestamp);
    assert_eq!(
        serde_json::to_string(&protocols).unwrap(),
        serde_json::to_string(&cached_protocols).unwrap()
    );
    Ok(())
}

#[test]
fn expiration_removes_old_consensuses_certs_and_unlisted_microdescs() -> Result<()> {
    let tmp = tempdir().unwrap();
    let mut store = open_store(tmp.path(), false)?;
    let now = OffsetDateTime::from(now());
    let old = now - Duration::days(100);

    let old_meta = consensus_meta(old, 0x10);
    let current_meta = consensus_meta(now, 0x20);
    store.store_consensus(
        &old_meta,
        ConsensusFlavor::Microdesc,
        false,
        "expired consensus",
    )?;
    store.store_consensus(
        &current_meta,
        ConsensusFlavor::Microdesc,
        false,
        "current consensus",
    )?;

    let expired_cert = authcert_ids(1, 2);
    let retained_cert = authcert_ids(2, 1);
    store.store_authcerts(&[
        (
            AuthCertMeta::new(
                expired_cert,
                SystemTime::from(old),
                SystemTime::from(old + Duration::hours(1)),
            ),
            "expired certificate",
        ),
        (
            AuthCertMeta::new(
                retained_cert,
                now.into(),
                SystemTime::from(now + Duration::days(1)),
            ),
            "retained certificate",
        ),
    ])?;

    let expired_microdesc = [0x31_u8; 32];
    let retained_microdesc = [0x32_u8; 32];
    store.store_microdescs(
        &[
            ("expired microdescriptor", &expired_microdesc),
            ("retained microdescriptor", &retained_microdesc),
        ],
        SystemTime::from(old),
    )?;
    store.update_microdescs_listed(&[retained_microdesc], now.into())?;

    store.expire_all(&EXPIRATION_DEFAULTS)?;

    assert!(
        store
            .consensus_by_sha3_digest_of_signed_part(&[0x10; 32])?
            .is_none()
    );
    assert_eq!(
        store
            .latest_consensus(ConsensusFlavor::Microdesc, Some(false))?
            .unwrap()
            .as_str()?,
        "current consensus"
    );
    let certs = store.authcerts(&[expired_cert, retained_cert])?;
    assert_eq!(certs.len(), 1);
    assert_eq!(certs.get(&retained_cert).unwrap(), "retained certificate");
    let microdescs = store.microdescs(&[expired_microdesc, retained_microdesc])?;
    assert_eq!(microdescs.len(), 1);
    assert_eq!(
        microdescs.get(&retained_microdesc).unwrap(),
        "retained microdescriptor"
    );
    Ok(())
}

#[test]
fn exclusive_writer_and_logical_readonly() -> Result<()> {
    let tmp = tempdir().unwrap();
    assert!(open_store(tmp.path(), true).is_err());
    let mut store = open_store(tmp.path(), false)?;
    let digest = [7; 32];
    store.store_microdescs(&[("first", &digest)], now())?;
    assert!(open_store(tmp.path(), false).is_err());
    drop(store);
    let mut reader = open_store(tmp.path(), true)?;
    assert!(
        reader
            .store_microdescs(&[("second", &digest)], now())
            .is_err()
    );
    assert_eq!(reader.microdescs(&[digest])?[&digest], "first");
    Ok(())
}

#[cfg(feature = "routerdesc")]
#[test]
fn router_descriptor_expiry() -> Result<()> {
    let tmp = tempdir().unwrap();
    let mut store = open_store(tmp.path(), false)?;
    let current = [9; 20];
    let expired = [8; 20];
    store.store_routerdescs(&[
        ("new", now(), &current),
        ("old", now() - Duration::days(9), &expired),
    ])?;
    assert_eq!(store.routerdescs(&[current, expired])?.len(), 2);
    store.expire_all(&EXPIRATION_DEFAULTS)?;
    drop(store);
    let docs = open_store(tmp.path(), true)?.routerdescs(&[current, expired])?;
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[&current], "new");
    Ok(())
}
