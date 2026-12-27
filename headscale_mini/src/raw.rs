//! Optional two-slot block storage. Restore into an empty, volatile state
//! directory. Only the durable files go on disk, never Arti's directory cache.
use crate::slots;
use anyhow::{Context, Result, anyhow, ensure};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
    sync::{Mutex, OnceLock},
};
#[cfg(not(target_os = "hermit"))]
use std::{
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::PathBuf,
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
        // `DirEntry::metadata()` is lstat on Hermit, which Uhyve does not
        // implement. Open the validated regular file and use fstat instead.
        let file = File::open(&path)?;
        let bytes = file.metadata()?.len();
        ensure!(bytes <= MAX_BYTES - *len, "state too large");
        let mut blob = Vec::with_capacity(bytes as usize);
        file.take(bytes + 1).read_to_end(&mut blob)?;
        ensure!(blob.len() as u64 == bytes, "state changed during snapshot");
        *len += bytes;
        items.push((relative.into(), blob));
    }
    Ok(())
}
fn pack(root: &Path) -> Result<Vec<u8>> {
    let mut files = Vec::new();
    let mut size = 0;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name != "reader" && name != "hsm-smoke" {
            continue;
        }
        ensure!(entry.file_type()?.is_dir(), "state directory required");
        walk(root, &entry.path(), &mut files, &mut size)?;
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

fn snapshot_files(bytes: &[u8]) -> Result<Vec<(&str, &[u8])>> {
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
    Ok(files)
}

fn unpack(root: &Path, bytes: &[u8]) -> Result<()> {
    let files = snapshot_files(bytes)?;
    ensure!(
        fs::read_dir(root)?.next().is_none(),
        "restore target must be empty"
    );
    for (name, data) in files {
        let dest = root.join(name);
        create_state_dirs(dest.parent().context("no parent")?)?;
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(not(target_os = "hermit"))]
        options.mode(0o600);
        let mut file = options.open(dest)?;
        file.write_all(data)?;
        #[cfg(not(target_os = "hermit"))]
        file.sync_all()?;
    }
    sync_directories(root)?;
    Ok(())
}

fn validate_restore_tree(root: &Path, dir: &Path) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path
            .strip_prefix(root)?
            .to_str()
            .context("invalid state path")?;
        let kind = entry.file_type()?;
        if relative == "reader/cache" {
            // Arti's directory cache is volatile and intentionally absent
            // from snapshots. Leave even stale contents alone on recovery.
            ensure!(kind.is_dir(), "volatile Reader cache must be a directory");
            continue;
        }
        if kind.is_dir() {
            validate_restore_tree(root, &path)?;
            continue;
        }
        ensure!(kind.is_file(), "unexpected existing state entry");
    }
    Ok(())
}

fn validate_restore_root(root: &Path) -> Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path
            .strip_prefix(root)?
            .to_str()
            .context("invalid state path")?;
        let kind = entry.file_type()?;
        match relative {
            // The Uhyve runner owns these two files. `reader.slots` is the
            // open recovery image; `.uhyve.lock` holds the host-side lock.
            "reader.slots" | ".uhyve.lock" => {
                ensure!(kind.is_file(), "runner metadata must be regular files");
            }
            "reader" | "hsm-smoke" => {
                ensure!(kind.is_dir(), "state namespace must be a directory");
                validate_restore_tree(root, &path)?;
            }
            _ => anyhow::bail!("unexpected entry in mapped state root"),
        }
    }
    Ok(())
}

/// Remove regular files created after the last successful slot checkpoint.
/// Keep empty directories, which the Hermit Uhyve filesystem cannot remove,
/// and preserve Arti's volatile directory cache exactly as `pack` does.
fn remove_uncommitted_files(root: &Path, dir: &Path, files: &[(&str, &[u8])]) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path
            .strip_prefix(root)?
            .to_str()
            .context("invalid state path")?;
        if relative == "reader/cache" {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            remove_uncommitted_files(root, &path, files)?;
        } else {
            ensure!(kind.is_file(), "unexpected state entry");
            if !files.iter().any(|(name, _)| *name == relative) {
                fs::remove_file(path)?;
            }
        }
    }
    Ok(())
}

/// Restore Uhyve's mapped state directory from the last committed slot.
/// The slot image is authoritative after an interrupted direct file write or
/// an unconfirmed checkpoint. Only the runner's slot image, lock file, and
/// the known state namespaces may already exist at the root. Uncommitted
/// regular files inside those namespaces are discarded before replay.
fn unpack_recovery(root: &Path, bytes: &[u8]) -> Result<()> {
    let files = snapshot_files(bytes)?;
    validate_restore_root(root)?;
    // Validate all destination parents before deleting anything. The guest
    // filesystem cannot create missing mapped directories, and recovery must
    // not partially clean the working tree before discovering that condition.
    for (name, _) in &files {
        let dest = root.join(name);
        if let Some(parent) = dest.parent() {
            require_existing_state_dirs(root, parent)?;
        }
    }
    for namespace in ["reader", "hsm-smoke"] {
        let dir = root.join(namespace);
        match fs::read_dir(&dir) {
            Ok(_) => {
                remove_uncommitted_files(root, &dir, &files)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    for (name, data) in files {
        let dest = root.join(name);
        match fs::read(&dest) {
            Ok(existing) => {
                if existing == data {
                    continue;
                }
                let mut options = OpenOptions::new();
                options.write(true).truncate(true);
                #[cfg(not(target_os = "hermit"))]
                options.mode(0o600);
                let mut file = options.open(&dest)?;
                file.write_all(data)?;
                #[cfg(not(target_os = "hermit"))]
                file.sync_all()?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let mut options = OpenOptions::new();
                options.create_new(true).write(true);
                #[cfg(not(target_os = "hermit"))]
                options.mode(0o600);
                let mut file = options.open(&dest)?;
                file.write_all(data)?;
                #[cfg(not(target_os = "hermit"))]
                file.sync_all()?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    sync_directories(root)?;
    Ok(())
}

fn sync_directories(root: &Path) -> Result<()> {
    #[cfg(target_os = "hermit")]
    {
        let _ = root;
        return Ok(());
    }
    #[cfg(not(target_os = "hermit"))]
    {
        fn sync_tree(root: &Path, directory: &Path) -> Result<()> {
            for entry in fs::read_dir(directory)? {
                let entry = entry?;
                let path = entry.path();
                let relative = path
                    .strip_prefix(root)?
                    .to_str()
                    .context("invalid state path")?;
                let kind = entry.file_type()?;
                if relative == "reader/cache" {
                    ensure!(kind.is_dir(), "volatile Reader cache must be a directory");
                    continue;
                }
                if kind.is_dir() {
                    sync_tree(root, &path)?;
                } else {
                    ensure!(kind.is_file(), "unexpected state entry");
                    File::open(&path)?.sync_all()?;
                }
            }
            File::open(directory)?.sync_all()?;
            Ok(())
        }
        sync_tree(root, root)?;
    }
    Ok(())
}

fn create_state_dirs(path: &Path) -> Result<()> {
    #[cfg(target_os = "hermit")]
    fs::create_dir_all(path)?;
    #[cfg(not(target_os = "hermit"))]
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(path)?;
    Ok(())
}

/// Hermit's Uhyve mapping cannot create directories from inside the guest.
/// Durable state is provisioned on the host before boot, so recovery may only
/// write into parents that already exist below the mapped root.
fn require_existing_state_dirs(root: &Path, path: &Path) -> Result<()> {
    let relative = path.strip_prefix(root)?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        current.push(component);
        fs::read_dir(&current).with_context(|| {
            format!(
                "mapped state directory is not provisioned: {}",
                current.display()
            )
        })?;
    }
    Ok(())
}

#[cfg(not(target_os = "hermit"))]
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
#[cfg(not(target_os = "hermit"))]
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

fn restore_from_slots(file: &mut File, root: &Path, smoke: bool) -> Result<()> {
    match slots::load(file)? {
        Some((_, payload)) => {
            // Uhyve keeps a host-backed mapping between runs. A guest may have
            // failed after a direct in-place write but before committing the
            // next slot, so rebuild the working tree from the latest durable
            // slot on every boot.
            unpack_recovery(root, &payload)?;
        }
        None => ensure!(smoke, "unprovisioned state disk"),
    }
    Ok(())
}

pub fn attach(device: &str, smoke: bool) -> Result<()> {
    let mut file = OpenOptions::new().read(true).write(true).open(device)?;
    restore_from_slots(&mut file, Path::new(ROOT), smoke)?;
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
                        && err.downcast_ref::<std::io::Error>().is_some_and(|e| {
                            matches!(
                                e.kind(),
                                std::io::ErrorKind::NotFound | std::io::ErrorKind::Interrupted
                            )
                        }) =>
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
#[cfg(not(target_os = "hermit"))]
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
    fn restart_restore_keeps_durable_identity_and_omits_directory_cache() -> Result<()> {
        let root = private_dir()?;
        let state = root.join("state");
        let reader = state.join("reader");
        fs::create_dir_all(reader.join("arti/keystore"))?;
        fs::create_dir(reader.join("cache"))?;
        fs::write(reader.join("registry.postcard"), b"registry")?;
        fs::write(reader.join("hostname"), b"reader-example.onion\n")?;
        fs::write(
            reader.join("arti/keystore/hs_id.ed25519"),
            b"private identity",
        )?;
        fs::write(reader.join("cache/consensus"), b"volatile cache")?;

        let state_image = root.join("reader.slots");
        let mut image_file = image(&state_image)?;
        slots::save(&mut image_file, &pack(&state)?)?;
        image_file.sync_all()?;
        drop(image_file);

        // Initial Uhyve state directories are provisioned on the host because
        // guest mkdir is unavailable. Attach recovers durable files there.
        let restarted = root.join("restarted-state");
        fs::create_dir(&restarted)?;
        fs::create_dir_all(restarted.join("reader/arti/keystore"))?;
        let mut recovered_image = OpenOptions::new()
            .read(true)
            .write(true)
            .open(state_image)?;
        restore_from_slots(&mut recovered_image, &restarted, false)?;
        assert_eq!(
            fs::read(restarted.join("reader/arti/keystore/hs_id.ed25519"))?,
            b"private identity"
        );
        assert_eq!(
            fs::read(restarted.join("reader/hostname"))?,
            b"reader-example.onion\n"
        );
        assert!(!restarted.join("reader/cache/consensus").exists());

        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn uhyve_mapped_state_resumes_partial_restore_and_rejects_unexpected_entries() -> Result<()> {
        use sha2::{Digest, Sha256};
        use std::io::Read;

        fn digest(path: &Path) -> Result<[u8; 32]> {
            let mut input = File::open(path)?;
            let mut hasher = Sha256::new();
            let mut buffer = [0; 8192];
            loop {
                let count = input.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                hasher.update(&buffer[..count]);
            }
            Ok(hasher.finalize().into())
        }

        let root = private_dir()?;
        let seed = root.join("seed");
        let seed_reader = seed.join("reader");
        fs::create_dir_all(seed_reader.join("arti/keystore"))?;
        let registry = b"committed registry snapshot";
        let hostname = b"reader-restored.onion\n";
        let identity = b"durable Arti onion identity";
        fs::write(seed_reader.join("registry.postcard"), registry)?;
        fs::write(seed_reader.join("hostname"), hostname)?;
        fs::write(seed_reader.join("arti/keystore/hs_id.ed25519"), identity)?;
        let payload = pack(&seed)?;

        // Match run.sh's actual mapped /state layout: it requires reader/ and
        // reader.slots, then creates .uhyve.lock before launching the guest.
        let mapped = root.join("mapped-state");
        let mapped_reader = mapped.join("reader");
        fs::create_dir_all(mapped_reader.join("arti/keystore"))?;
        let cache = mapped_reader.join("cache");
        fs::create_dir(&cache)?;
        let cached_consensus = b"stale volatile consensus";
        fs::write(cache.join("consensus"), cached_consensus)?;
        let outside_cache_target = root.join("outside-cache-target");
        fs::write(&outside_cache_target, b"must not be read or changed")?;
        std::os::unix::fs::symlink(&outside_cache_target, cache.join("stale-link"))?;
        let slot_path = mapped.join("reader.slots");
        let mut disk = image(&slot_path)?;
        slots::save(&mut disk, &payload)?;
        disk.sync_all()?;
        drop(disk);
        let lock_contents = b"host lock remains owned by the runner";
        fs::write(mapped.join(".uhyve.lock"), lock_contents)?;
        // Simulate a crash after two state files were partially written.
        // Attach restores every changed file from the last committed slot.
        fs::write(
            mapped_reader.join("registry.postcard"),
            &registry[.."committed".len()],
        )?;
        fs::write(
            mapped_reader.join("arti/keystore/hs_id.ed25519"),
            &identity[.."durable".len()],
        )?;
        let slot_digest = digest(&slot_path)?;

        let mut recovery_image = OpenOptions::new().read(true).write(true).open(&slot_path)?;
        restore_from_slots(&mut recovery_image, &mapped, false)?;
        assert_eq!(fs::read(mapped_reader.join("registry.postcard"))?, registry);
        assert_eq!(fs::read(mapped_reader.join("hostname"))?, hostname);
        assert_eq!(
            fs::read(mapped_reader.join("arti/keystore/hs_id.ed25519"))?,
            identity
        );
        assert_eq!(fs::read(cache.join("consensus"))?, cached_consensus);
        assert_eq!(
            fs::read_link(cache.join("stale-link"))?,
            outside_cache_target
        );
        assert_eq!(
            fs::read(&outside_cache_target)?,
            b"must not be read or changed"
        );
        assert_eq!(fs::read(mapped.join(".uhyve.lock"))?, lock_contents);
        assert_eq!(digest(&slot_path)?, slot_digest);

        // A changed file that belongs to the snapshot is recovered. An
        // unrelated root entry is never silently overwritten or ignored.
        let conflicting = root.join("conflicting-state");
        fs::create_dir_all(conflicting.join("reader/arti/keystore"))?;
        fs::hard_link(&slot_path, conflicting.join("reader.slots"))?;
        fs::write(conflicting.join(".uhyve.lock"), lock_contents)?;
        fs::write(
            conflicting.join("reader/arti/keystore/hs_id.ed25519"),
            b"different identity",
        )?;
        let mut conflicting_image = OpenOptions::new()
            .read(true)
            .write(true)
            .open(conflicting.join("reader.slots"))?;
        restore_from_slots(&mut conflicting_image, &conflicting, false)?;
        assert_eq!(
            fs::read(conflicting.join("reader/arti/keystore/hs_id.ed25519"))?,
            identity
        );
        assert_eq!(
            fs::read(conflicting.join("reader/registry.postcard"))?,
            registry
        );

        let unexpected = root.join("unexpected-state");
        fs::create_dir(&unexpected)?;
        fs::create_dir(unexpected.join("reader"))?;
        fs::hard_link(&slot_path, unexpected.join("reader.slots"))?;
        fs::write(unexpected.join(".uhyve.lock"), lock_contents)?;
        fs::write(unexpected.join("unexpected.file"), b"preserve me")?;
        let mut unexpected_image = OpenOptions::new()
            .read(true)
            .write(true)
            .open(unexpected.join("reader.slots"))?;
        assert!(restore_from_slots(&mut unexpected_image, &unexpected, false).is_err());
        assert_eq!(
            fs::read(unexpected.join("unexpected.file"))?,
            b"preserve me"
        );
        assert!(!unexpected.join("reader/registry.postcard").exists());

        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn unconfirmed_state_mapping_is_restored_from_last_committed_slot() -> Result<()> {
        let root = private_dir()?;
        let old_state = root.join("old-state");
        fs::create_dir_all(old_state.join("reader"))?;
        fs::write(
            old_state.join("reader/registry.postcard"),
            b"older snapshot",
        )?;

        let state_image = root.join("reader.slots");
        let mut image_file = image(&state_image)?;
        slots::save(&mut image_file, &pack(&old_state)?)?;
        image_file.sync_all()?;
        drop(image_file);

        // A changed mapped file may be an interrupted direct write whose
        // checkpoint did not commit. The last slot remains authoritative.
        let live_state = root.join("live-state");
        fs::create_dir_all(live_state.join("reader"))?;
        fs::write(
            live_state.join("reader/registry.postcard"),
            b"newer mapping",
        )?;
        let pending_dir = live_state.join("reader/pending/child");
        fs::create_dir_all(&pending_dir)?;
        fs::write(
            live_state.join("reader/new-identity.key"),
            b"uncommitted key",
        )?;
        fs::write(pending_dir.join("identity.key.new"), b"partial temp key")?;
        fs::write(pending_dir.join("identity.key.lock"), b"stale lock")?;
        fs::write(pending_dir.join("extra-state"), b"uncommitted state")?;
        let mut recovered_image = OpenOptions::new()
            .read(true)
            .write(true)
            .open(state_image)?;
        restore_from_slots(&mut recovered_image, &live_state, false)?;
        assert_eq!(
            fs::read(live_state.join("reader/registry.postcard"))?,
            b"older snapshot"
        );
        assert!(!live_state.join("reader/new-identity.key").exists());
        assert!(!pending_dir.join("identity.key.new").exists());
        assert!(!pending_dir.join("identity.key.lock").exists());
        assert!(!pending_dir.join("extra-state").exists());

        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn recovery_rejects_missing_snapshot_parent_before_cleanup() -> Result<()> {
        let root = private_dir()?;
        let committed = root.join("committed");
        fs::create_dir_all(committed.join("reader/arti/keystore"))?;
        fs::write(
            committed.join("reader/arti/keystore/hs_id.ed25519"),
            b"committed onion identity",
        )?;
        let state_image = root.join("reader.slots");
        let mut image_file = image(&state_image)?;
        slots::save(&mut image_file, &pack(&committed)?)?;
        image_file.sync_all()?;
        drop(image_file);

        let mapped = root.join("mapped");
        fs::create_dir_all(mapped.join("reader"))?;
        let pending = mapped.join("reader/uncommitted-probe");
        fs::write(&pending, b"must remain when recovery preflight fails")?;
        fs::hard_link(&state_image, mapped.join("reader.slots"))?;
        fs::write(mapped.join(".uhyve.lock"), b"test lock")?;

        let mut mapped_image = OpenOptions::new()
            .read(true)
            .write(true)
            .open(mapped.join("reader.slots"))?;
        assert!(restore_from_slots(&mut mapped_image, &mapped, false).is_err());
        assert_eq!(
            fs::read(&pending)?,
            b"must remain when recovery preflight fails"
        );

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
