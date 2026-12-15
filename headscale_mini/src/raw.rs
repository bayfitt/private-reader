//! Optional two-slot block storage. Restore into an empty, volatile state
//! directory. Only the durable files go on disk, never Arti's directory cache.
use crate::slots;
use anyhow::{anyhow, ensure, Context, Result};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

const MAX_BYTES: u64 = 12 * 1024 * 1024;
const MAX_FILES: usize = 4096;
const ROOT: &str = "/state";
static DISK: OnceLock<Mutex<File>> = OnceLock::new();

fn allowed(name: &str) -> bool {
    name.len() <= 1024
        && !name.is_empty()
        && name
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.contains('\0'))
        && (name.starts_with("reader/") || name.starts_with("hsm-smoke/"))
        && name != "reader/cache"
        && !name.starts_with("reader/cache/")
        && !name.ends_with(".new")
        && !name.ends_with(".lock")
        && name.split('/').count() <= 20
}

fn walk(root: &Path, dir: &Path, items: &mut Vec<(String, Vec<u8>)>, len: &mut u64) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path
            .strip_prefix(root)?
            .to_str()
            .context("invalid state path")?;
        if relative == "reader/cache" || relative.ends_with(".new") || relative.ends_with(".lock") {
            continue;
        }
        ensure!(allowed(relative), "invalid state path");
        let ty = entry.file_type()?;
        if ty.is_dir() {
            walk(root, &path, items, len)?;
            continue;
        }
        ensure!(
            ty.is_file() && items.len() < MAX_FILES,
            "unexpected state entry"
        );
        let bytes = entry.metadata()?.len();
        ensure!(bytes <= MAX_BYTES - *len, "state too large");
        let blob = fs::read(&path)?;
        ensure!(blob.len() as u64 == bytes, "state changed during snapshot");
        *len += bytes;
        items.push((relative.into(), blob));
    }
    Ok(())
}
fn pack(root: &Path) -> Result<Vec<u8>> {
    let mut files = Vec::new();
    let mut size = 0;
    for name in ["reader", "hsm-smoke"] {
        let dir = root.join(name);
        if dir.try_exists()? {
            ensure!(dir.symlink_metadata()?.is_dir(), "state directory required");
            walk(root, &dir, &mut files, &mut size)?;
        }
    }
    encode_snapshot(files)
}

fn encode_snapshot(mut files: Vec<(String, Vec<u8>)>) -> Result<Vec<u8>> {
    ensure!(!files.is_empty(), "no state to save");
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    // read_dir may report a path again during a concurrent keystore rename.
    // Coalesce only identical (path, bytes) pairs. Never commit a snapshot
    // the strict restore path would reject or choose a winner on a conflict.
    files.dedup();
    if !files.windows(2).all(|p| p[0].0 < p[1].0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "state path changed during checkpoint",
        )
        .into());
    }
    Ok(postcard::to_allocvec(&(*b"RDR1", files))?)
}

fn unpack(root: &Path, bytes: &[u8]) -> Result<()> {
    let ((tag, files), rest) = postcard::take_from_bytes::<([u8; 4], Vec<(&str, &[u8])>)>(bytes)?;
    ensure!(
        tag == *b"RDR1" && rest.is_empty() && !files.is_empty() && files.len() <= MAX_FILES,
        "invalid state"
    );
    ensure!(
        files.iter().all(|(name, _)| allowed(name)) && files.windows(2).all(|p| p[0].0 < p[1].0),
        "unsafe or duplicate state path"
    );
    let mut total_bytes = 0u64;
    for (_, data) in &files {
        ensure!(
            data.len() as u64 <= MAX_BYTES - total_bytes,
            "state too large"
        );
        total_bytes += data.len() as u64;
    }
    ensure!(
        fs::read_dir(root)?.next().is_none(),
        "restore target must be empty"
    );
    for (name, data) in files {
        let dest = root.join(name);
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(dest.parent().context("no parent")?)?;
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(dest)?;
        file.write_all(data)?;
        file.sync_all()?;
    }
    sync_directories(root)?;
    Ok(())
}

fn sync_directories(root: &Path) -> Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            sync_directories(&path)?;
        } else {
            ensure!(kind.is_file(), "unexpected state entry");
            File::open(&path)?.sync_all()?;
        }
    }
    File::open(root)?.sync_all()?;
    Ok(())
}

fn export_destination(dest: &Path) -> Result<(PathBuf, PathBuf)> {
    let name = dest
        .file_name()
        .context("export destination must name a new directory")?;
    ensure!(name != "." && name != "..", "invalid export destination");
    let parent = dest
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent = fs::canonicalize(parent).context("resolve export parent")?;
    ensure!(
        fs::symlink_metadata(&parent)?.is_dir(),
        "export parent must be a directory"
    );
    Ok((parent.join(name), parent))
}

/// Extract a committed image to a new private state root without modifying it.
/// The exported reader state is available below `dest/reader/`.
pub fn export(image: &Path, dest: &Path) -> Result<()> {
    let mut image = File::open(image).context("open state image")?;
    let (_, payload) = slots::load(&mut image)?.context("state image has no committed snapshot")?;
    let (destination, parent) = export_destination(dest)?;

    fs::DirBuilder::new()
        .mode(0o700)
        .create(&destination)
        .context("create new export destination")?;
    let result = (|| -> Result<()> {
        fs::set_permissions(&destination, fs::Permissions::from_mode(0o700))?;
        File::open(&parent)?.sync_all()?;
        unpack(&destination, &payload)?;
        File::open(&parent)?.sync_all()?;
        Ok(())
    })();

    if let Err(error) = result {
        if let Err(cleanup) = fs::remove_dir_all(&destination) {
            return Err(anyhow!(
                "state export failed ({error}); partial destination cleanup failed ({cleanup})"
            ));
        }
        if let Err(sync) = File::open(&parent).and_then(|directory| directory.sync_all()) {
            return Err(anyhow!(
                "state export failed ({error}); cleanup directory sync failed ({sync})"
            ));
        }
        return Err(error);
    }
    Ok(())
}

pub fn attach(device: &str, smoke: bool) -> Result<()> {
    let mut file = OpenOptions::new().read(true).write(true).open(device)?;
    match slots::load(&mut file)? {
        Some((_, payload)) => unpack(Path::new(ROOT), &payload)?,
        None => ensure!(smoke, "unprovisioned state disk"),
    }
    DISK.set(Mutex::new(file))
        .map_err(|_| anyhow::anyhow!("state already attached"))
}
pub fn checkpoint() -> Result<()> {
    #[cfg(test)]
    if FAIL_NEXT_CHECKPOINT.with(|fail| fail.replace(false)) {
        return Err(anyhow!("injected raw checkpoint failure"));
    }
    if let Some(lock) = DISK.get() {
        let mut disk = lock
            .lock()
            .map_err(|_| anyhow::anyhow!("state lock failed"))?;
        // Arti atomically renames files in its keystore. A name returned
        // by read_dir can disappear or be observed twice with different data.
        // Restart the entire read, never skip an input or retry a disk commit.
        let mut retries = 3;
        let snapshot = loop {
            match pack(Path::new(ROOT)) {
                Err(err)
                    if retries > 0
                        && err
                            .downcast_ref::<std::io::Error>()
                            .is_some_and(|e| matches!(
                                e.kind(),
                                std::io::ErrorKind::NotFound | std::io::ErrorKind::Interrupted
                            )) =>
                {
                    retries -= 1;
                }
                other => break other.context("collecting broker checkpoint")?,
            }
        };
        slots::save(&mut disk, &snapshot).context("writing broker checkpoint")?;
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    static FAIL_NEXT_CHECKPOINT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn fail_next_checkpoint_for_test() {
    FAIL_NEXT_CHECKPOINT.with(|fail| fail.set(true));
}

/// Provision a new file only. Never format a live disk or an existing image.
pub fn create(dir: &Path, output: &Path) -> Result<()> {
    ensure!(
        dir.file_name() == Some("reader".as_ref())
            && dir.metadata()?.permissions().mode() & 0o077 == 0,
        "use a private reader directory"
    );
    let root = dir.parent().context("missing parent")?;
    ensure!(!root.join("hsm-smoke").try_exists()?, "test state present");
    let bytes = pack(root)?;
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(output)?;
    file.set_len(64 * 1024 * 1024)?;
    slots::save(&mut file, &bytes)?;
    file.sync_all()?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    fn private_dir() -> Result<PathBuf> {
        let dir = std::env::temp_dir().join(hex::encode(crate::state::random()?));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(dir)
    }

    fn image(path: &Path) -> Result<File> {
        let file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(path)?;
        file.set_len(64 * 1024 * 1024)?;
        Ok(file)
    }

    #[test]
    fn repeated_directory_entry_is_canonical_and_conflicts_never_commit() -> Result<()> {
        let a = ("reader/arti/state".to_owned(), vec![7; 1157]);
        let b = ("reader/registry.postcard".to_owned(), vec![1, 2, 3]);
        let original = encode_snapshot(vec![a.clone(), b.clone()])?;
        let duplicate = encode_snapshot(vec![b.clone(), a.clone(), a.clone()])?;
        assert_eq!(original, duplicate);
        let root = private_dir()?;
        unpack(&root, &duplicate)?;
        assert_eq!(fs::read(root.join(&a.0))?, a.1);
        assert_eq!(fs::read(root.join(&b.0))?, b.1);
        let mut changed = a.clone();
        changed.1[0] ^= 1;
        let error = encode_snapshot(vec![a.clone(), changed, b]).unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::Interrupted
        );
        let malformed = postcard::to_allocvec(&(*b"RDR1", vec![a.clone(), a]))?;
        let empty = root.join("empty");
        fs::create_dir(&empty)?;
        assert!(unpack(&empty, &malformed).is_err());
        assert!(fs::read_dir(&empty)?.next().is_none());
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn scoped_restore_and_untrusted_paths() -> Result<()> {
        let root = private_dir()?;
        let restore = root.join("restore");
        fs::create_dir(&restore)?;
        let dir = root.join("reader");
        fs::create_dir_all(dir.join("arti/keystore"))?;
        fs::create_dir(dir.join("cache"))?;
        fs::write(dir.join("cache/skip"), b"unneeded")?;
        fs::write(dir.join("arti/keystore/identity"), b"fixture")?;
        let malicious =
            postcard::to_allocvec(&(*b"RDR1", vec![("reader/../../escape", &b"bad"[..])]))?;
        assert!(unpack(&restore, &malicious).is_err());
        unpack(&restore, &pack(&root)?)?;
        assert_eq!(
            fs::read(restore.join("reader/arti/keystore/identity"))?,
            b"fixture"
        );
        assert!(!restore.join("reader/cache").exists());
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn export_rejects_bad_slots_and_cleans_invalid_snapshots() -> Result<()> {
        let root = private_dir()?;
        let corrupt = root.join("corrupt.img");
        let mut corrupt_file = image(&corrupt)?;
        corrupt_file.write_all(b"not a commit header")?;
        corrupt_file.sync_all()?;
        drop(corrupt_file);
        let corrupt_dest = root.join("corrupt-export");
        assert!(export(&corrupt, &corrupt_dest).is_err());
        assert!(fs::symlink_metadata(&corrupt_dest).is_err());

        let malformed = root.join("malformed.img");
        let mut malformed_file = image(&malformed)?;
        slots::save(&mut malformed_file, b"not an RDR1 snapshot")?;
        drop(malformed_file);
        let malformed_dest = root.join("malformed-export");
        assert!(export(&malformed, &malformed_dest).is_err());
        assert!(fs::symlink_metadata(&malformed_dest).is_err());

        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn export_restores_revoked_state_to_a_new_private_reader_directory() -> Result<()> {
        let root = private_dir()?;
        let reader = root.join("reader");
        fs::DirBuilder::new().mode(0o700).create(&reader)?;
        let invite;
        {
            let mut registry = crate::state::Registry::open(&reader, true)?;
            invite = registry.issue()?;
            registry.register([21; 32], [22; 32], &invite)?;
            registry.revoke([22; 32])?;
        }

        let payload = pack(&root)?;
        let image_path = root.join("state.img");
        let mut disk = image(&image_path)?;
        slots::save(&mut disk, &payload)?;
        disk.sync_all()?;
        drop(disk);

        let dest = root.join("exported");
        export(&image_path, &dest)?;
        assert_eq!(
            fs::symlink_metadata(&dest)?.permissions().mode() & 0o777,
            0o700
        );
        let exported_reader = dest.join("reader");
        assert_eq!(
            fs::symlink_metadata(&exported_reader)?.permissions().mode() & 0o777,
            0o700
        );
        let mut restored = crate::state::Registry::open(&exported_reader, false)?;
        assert!(restored.table().1.is_empty());
        assert!(restored.register([21; 32], [22; 32], "").is_err());
        assert!(restored.register([23; 32], [24; 32], &invite).is_err());

        let new_invite = restored.issue()?;
        assert_eq!(
            restored.register([23; 32], [24; 32], &new_invite)?,
            [100, 64, 0, 2]
        );
        drop(restored);

        // Export is strictly new: a second call must not replace existing data.
        let sentinel = dest.join("keep");
        fs::write(&sentinel, b"preserve")?;
        assert!(export(&image_path, &dest).is_err());
        assert_eq!(fs::read(sentinel)?, b"preserve");
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
