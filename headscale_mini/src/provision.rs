//! Offline cross-provisioning for the two locally trusted roles. Never print a
//! provisioning secret or copy the hub's WireGuard private key to the broker.
use crate::state::{self, read_key, Config};
use anyhow::{ensure, Context, Result};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

fn private_dir(dir: &Path) -> Result<()> {
    let meta = dir.symlink_metadata()?;
    ensure!(
        meta.is_dir() && meta.permissions().mode() & 0o077 == 0,
        "private directory required"
    );
    Ok(())
}

fn private_key(dir: &Path, name: &str) -> Result<state::Key> {
    let meta = dir.join(name).symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.permissions().mode() & 0o077 == 0 && meta.len() == 32,
        "invalid key file or permissions for {name}"
    );
    read_key(dir, name)
}

/// Only populate absent files. A retry can complete a partial provisioning
/// operation, but can never silently re-home a previously paired device.
pub fn pair(dir: &Path, hub: &Path, config: &Config, create: bool) -> Result<()> {
    private_dir(dir)?;
    private_dir(hub)?;
    ensure!(
        dir.canonicalize()? != hub.canonicalize()?,
        "roles must be separate"
    );
    let lock = fs::File::open(hub)?;
    lock.try_lock().context("hub keys in use")?;
    let hub_wg = private_key(hub, "wireguard.key")?;
    let hub_sign = private_key(hub, "hub-update.key")?;
    let root = private_key(dir, "psk-root.key")?;
    let broker_sign = private_key(dir, "update.key")?;
    let keys = [
        hub_wg,
        hub_sign,
        root,
        broker_sign,
        private_key(dir, "lease.key")?,
        private_key(dir, "noise.key")?,
    ];
    for (i, k) in keys.iter().enumerate() {
        ensure!(!keys[..i].contains(k), "shared role keys prohibited");
    }
    ensure!(
        x25519_dalek::x25519(hub_wg, x25519_dalek::X25519_BASEPOINT_BYTES)
            == state::node_key(&config.hub_key)?,
        "configured WireGuard key does not belong to this hub"
    );
    let signer = control_proto::public(&broker_sign);
    let hub_pin = control_proto::public(&hub_sign);
    ensure!(
        private_key(dir, "broker-update.pub")? == signer
            && private_key(hub, "hub-update.pub")? == hub_pin,
        "signing pin mismatch"
    );
    let broker = config.sync_bind.to_string();
    let outputs = [
        (dir.join("hub-update.pub"), &hub_pin[..]),
        (hub.join("psk-root.key"), &root[..]),
        (hub.join("broker-update.pub"), &signer[..]),
        (hub.join("broker-addr"), broker.as_bytes()),
    ];
    let mut missing = Vec::new();
    for (file, bytes) in &outputs {
        match file.symlink_metadata() {
            Ok(m) => {
                ensure!(
                    m.is_file()
                        && m.permissions().mode() & 0o077 == 0
                        && m.len() == bytes.len() as u64
                        && fs::read(file)? == *bytes,
                    "bound role file mismatch"
                );
            }
            Err(e) if create && e.kind() == std::io::ErrorKind::NotFound => {
                missing.push((file, *bytes))
            }
            Err(e) => return Err(e.into()),
        }
    }
    for (file, bytes) in missing {
        state::atomic_write(file, bytes)?;
    }
    crate::sync::Keys::load(dir, config)?;
    Ok(())
}
