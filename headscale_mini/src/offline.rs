//! Real directory manager and persistent onion keys, without Tor bootstrap.
use anyhow::{Context, Result};
use arti_client::{config::TorClientConfigBuilder, BootstrapBehavior, TorClient};
use safelog::DisplayRedacted;
use std::{fs, os::unix::fs::DirBuilderExt, path::Path};

pub(crate) async fn run() -> Result<()> {
    let root = Path::new("/var/lib/arti-probe");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)?;
    eprintln!("offline state root ready");
    let cfg =
        TorClientConfigBuilder::from_directories(root.join("state"), root.join("cache")).build()?;
    let builder = TorClient::builder()
        .config(cfg.clone())
        .bootstrap_behavior(BootstrapBehavior::Manual);
    eprintln!("offline Arti manual bootstrap configured");
    let _client = builder
        .create_unbootstrapped_async()
        .await
        .context("directory manager")?;
    eprintln!("offline Arti directory manager opened");
    let key = "descriptor:x25519:zprrmiv6dv6sjfl7sfbsvlj5vunpgcdfevz7m23ltlvtccxjqbka";
    let service = builder
        .create_inert()?
        .create_onion_service(&cfg, crate::onion::config(&[key.into()], Some("probe"))?)?;
    eprintln!("offline restricted discovery configured");
    let existing = service.onion_address();
    let id = service.generate_identity_key(tor_keymgr::KeystoreSelector::Primary)?;
    anyhow::ensure!(existing.is_none_or(|old| old == id));
    eprintln!(
        "offline onion={} restored={}",
        id.display_unredacted(),
        existing.is_some()
    );
    Ok(())
}

/// Provision just the disposable service identity without making any
/// connection or exporting the private key outside this locked state directory.
pub(crate) fn provision(dir: &Path, settings: &crate::state::Config) -> Result<()> {
    let cfg =
        TorClientConfigBuilder::from_directories(dir.join("arti"), dir.join("cache")).build()?;
    let service = TorClient::builder()
        .config(cfg.clone())
        .bootstrap_behavior(BootstrapBehavior::Manual)
        .create_inert()?
        .create_onion_service(
            &cfg,
            crate::onion::config(&settings.discovery, settings.nickname.as_deref())?,
        )?;
    anyhow::ensure!(
        service.onion_address().is_none() && !dir.join("hostname").try_exists()?,
        "refusing to overwrite an existing onion identity"
    );
    let id = service.generate_identity_key(tor_keymgr::KeystoreSelector::Primary)?;
    let hostname = id.display_unredacted().to_string();
    crate::state::atomic_write(&dir.join("hostname"), hostname.as_bytes())
}
