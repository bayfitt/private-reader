//! Real directory manager and persistent onion keys, without Tor bootstrap.
use anyhow::{Context, Result};
use arti_client::{config::TorClientConfigBuilder, BootstrapBehavior, TorClient};
use safelog::DisplayRedacted;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::Path,
};

fn ensure_private_dir(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            anyhow::ensure!(
                metadata.is_dir() && metadata.permissions().mode() & 0o7777 == 0o700,
                "Arti state directories must have mode 0700"
            );
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(path)
                .with_context(|| format!("create private Arti directory {}", path.display()))?;
            let metadata = fs::symlink_metadata(path)?;
            anyhow::ensure!(
                metadata.is_dir() && metadata.permissions().mode() & 0o7777 == 0o700,
                "Arti state directories must have mode 0700"
            );
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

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
    let arti_dir = dir.join("arti");
    ensure_private_dir(&arti_dir)?;
    ensure_private_dir(&arti_dir.join("keystore"))?;
    let cache_dir = dir.join("cache");
    ensure_private_dir(&cache_dir)?;
    let cfg = TorClientConfigBuilder::from_directories(arti_dir, cache_dir).build()?;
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

#[cfg(test)]
mod tests {
    use super::ensure_private_dir;
    use std::{
        fs,
        os::unix::fs::{symlink, DirBuilderExt, PermissionsExt},
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new() -> std::io::Result<Self> {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "private-reader-arti-{}-{nonce}-{}",
                std::process::id(),
                NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::DirBuilder::new().mode(0o700).create(&path)?;
            Ok(Self(path))
        }

        fn child(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn mode(path: &Path) -> std::io::Result<u32> {
        Ok(fs::symlink_metadata(path)?.permissions().mode() & 0o7777)
    }

    #[test]
    fn creates_missing_directory_with_private_mode() -> anyhow::Result<()> {
        let scratch = ScratchDir::new()?;
        let private = scratch.child("arti");

        ensure_private_dir(&private)?;

        assert_eq!(mode(&private)?, 0o700);
        Ok(())
    }

    #[test]
    fn rejects_existing_directory_with_broad_permissions() -> anyhow::Result<()> {
        let scratch = ScratchDir::new()?;
        let directory = scratch.child("cache");
        fs::create_dir(&directory)?;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o750))?;

        assert!(ensure_private_dir(&directory).is_err());
        assert_eq!(mode(&directory)?, 0o750);
        Ok(())
    }

    #[test]
    fn rejects_symlink_in_place_of_private_directory() -> anyhow::Result<()> {
        let scratch = ScratchDir::new()?;
        let target = scratch.child("target");
        let link = scratch.child("keystore");
        fs::create_dir(&target)?;
        symlink(&target, &link)?;

        assert!(ensure_private_dir(&link).is_err());
        assert!(fs::symlink_metadata(&link)?.file_type().is_symlink());
        Ok(())
    }
}
