//! The Android package manager checks that an update keeps the installed
//! package and signer. This test covers the native side after that in-place
//! update: an empty bundled invite must reuse the spent profile and device
//! state already stored in app-private files.

use std::{
    env, fs,
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{Reader, bootstrap::Pairing, transport::Transport};
use control_proto::{Bootstrap, Site, public};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..32 {
            let path = env::temp_dir().join(format!(
                "reader-android-upgrade-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a temporary upgrade directory",
        ))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[test]
fn tokenless_update_reloads_spent_profile_and_preserves_device_state() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let root_seed = [3; 32];
    let hub = [6; 32];
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let pair = Pairing::issue(
        &root_seed,
        Bootstrap {
            epoch: 1,
            expires: now + 86_400,
            hub,
            primary: Site {
                onion_id: public(&[5; 32]),
                lease_key: public(&[11; 32]),
            },
            standby: None,
        },
        [13; 32],
        [12; 32],
        vec!["192.0.2.1:51820".parse()?, "[2001:db8::1]:51820".parse()?],
    )?;

    // Model the state left after the device has spent its one-time invite.
    let mut spent = pair;
    spent.clear_token();
    assert!(spent.token.is_none());
    let active = spent.json()?;
    write_private(&dir.path().join("active.json"), &active)?;
    write_private(&dir.path().join("bootstrap.bin"), &spent.signed)?;

    // Seed the per-install identity through the same reader initializer used
    // by Transport, then retain a lease-file marker to check update preservation.
    drop(Reader::open(dir.path(), spent.root, hub)?);
    write_private(&dir.path().join("lease.bin"), b"saved-device-lease-fixture")?;
    let before = ["active.json", "bootstrap.bin", "device.bin", "lease.bin"]
        .map(|name| fs::read(dir.path().join(name)))
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;

    // The Android installer has already accepted this package/signer update.
    // The new APK has no bundled invitation, so configure must reopen local
    // state without calling registration or replacing the installed identity.
    let mut slot = None;
    let hub_id = Transport::configure(&mut slot, dir.path(), "", false)?;
    assert_eq!(hub_id, hex::encode(hub));
    drop(slot);

    let after = ["active.json", "bootstrap.bin", "device.bin", "lease.bin"]
        .map(|name| fs::read(dir.path().join(name)))
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(after, before, "in-place update changed stored Reader state");
    let restored = Pairing::parse(std::str::from_utf8(&after[0])?)?;
    assert!(restored.token.is_none(), "spent invite token was restored");
    assert_eq!(restored.root, spent.root);
    assert_eq!(restored.profile.hub, hub);
    Ok(())
}
