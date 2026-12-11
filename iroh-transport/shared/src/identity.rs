use anyhow::{ensure, Context, Result};
use iroh::SecretKey;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

pub fn private_dir(path: &Path) -> Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    Ok(())
}

pub fn load(path: &Path) -> Result<SecretKey> {
    let mut file = File::open(path).context("open endpoint identity")?;
    ensure!(
        file.metadata()?.is_file(),
        "endpoint identity must be a regular file"
    );
    let mut key = [0; 32];
    file.read_exact(&mut key)
        .context("incomplete endpoint identity")?;
    ensure!(
        file.read(&mut [0])? == 0,
        "endpoint identity must be 32 bytes"
    );
    Ok(SecretKey::from_bytes(&key))
}

fn load_if_present(path: &Path) -> Result<Option<SecretKey>> {
    match load(path) {
        Ok(key) => Ok(Some(key)),
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Publish the key only after writing it completely so concurrent starts reuse one identity.
pub fn create(path: &Path) -> Result<SecretKey> {
    if let Some(key) = load_if_present(path)? {
        return Ok(key);
    }
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    // Android app data permits atomic renames, while SELinux denies hard links.
    #[cfg(target_os = "android")]
    let _lock = {
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path.with_extension("key.lock"))
            .context("open the endpoint identity lock")?;
        lock.lock().context("lock the endpoint identity")?;
        if let Some(key) = load_if_present(path)? {
            return Ok(key);
        }
        lock
    };
    let key = SecretKey::generate();
    let staged = directory.join(format!(".iroh-key-{}.tmp", key.public()));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o400)
        .open(&staged)?;
    let published = file
        .write_all(&key.to_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            #[cfg(target_os = "android")]
            return fs::rename(&staged, path);
            #[cfg(not(target_os = "android"))]
            return fs::hard_link(&staged, path);
        });
    match fs::remove_file(staged) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
        _ => (),
    }
    match published {
        Ok(()) => {
            File::open(directory)?.sync_all()?;
            Ok(key)
        }
        Err(error) if error.kind() == ErrorKind::AlreadyExists => load(path),
        Err(error) => Err(error.into()),
    }
}
