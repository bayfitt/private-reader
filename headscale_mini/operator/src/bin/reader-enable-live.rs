//! One-time offline migration for an already provisioned Reader. Never
//! controls systemd, edits a mounted filesystem, or replaces an identity.
#![forbid(unsafe_code)]
use anyhow::{Result, ensure};
use reader_operator::{console::has_pending_database_change, disk::Guest, live};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

fn main() -> Result<()> {
    let [arg]: [PathBuf; 1] = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| anyhow::anyhow!("usage: reader-enable-live PRIVATE_BASE"))?;
    let base = arg.canonicalize()?;
    ensure!(
        base.is_dir() && base.metadata()?.permissions().mode() & 0o077 == 0,
        "private base required"
    );
    let console = fs::File::open(base.join("apks"))?;
    console
        .try_lock()
        .map_err(|_| anyhow::anyhow!("dashboard is still running"))?;
    ensure!(
        !base.join("change.pending").try_exists()? && !has_pending_database_change(&base)?,
        "resolve the previous offline change first"
    );
    let guest = Guest::open(&base)?;
    let present = guest.reader.join("operator.pub").try_exists()?;
    live::provision(&guest)?;
    if !present {
        let next = guest.prepare()?;
        guest.switch(&next)?;
    }
    drop(guest);
    let verified = Guest::open(&base)?;
    ensure!(
        verified.reader.join("operator.pub").is_file(),
        "missing operator pin"
    );
    live::provision(&verified)?;
    println!("Verified live management pin, identity and existing registry.");
    Ok(())
}
