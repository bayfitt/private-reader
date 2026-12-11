use crate::rendezvous::parse_allowlist;
use anyhow::{ensure, Context, Result};
use reader_shared::pairing::Role;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::FromRawFd;
use std::path::Path;

pub fn approve(path: &Path, input: &str) -> Result<bool> {
    let mut code = String::new();
    let code = if input == "-" {
        io::stdin().lock().take(513).read_to_string(&mut code)?;
        ensure!(code.len() <= 512, "expected one device pairing code");
        &code
    } else {
        input
    };
    let keys = Role::Device.decode(code)?;
    let path = match fs::canonicalize(path) {
        Ok(path) => path,
        Err(error) if error.kind() == ErrorKind::NotFound => path.to_owned(),
        Err(error) => return Err(error).context("resolve allowlist path"),
    };
    let parent = path
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let directory = File::open(parent).context("open allowlist directory")?;
    // Lock the directory because a successful update replaces the allowlist inode.
    directory.lock().context("lock allowlist directory")?;
    let (mut config, permissions) = match fs::metadata(&path) {
        Ok(metadata) => {
            ensure!(metadata.is_file(), "allowlist must be a regular file");
            (fs::read_to_string(&path)?, Some(metadata.permissions()))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => (String::new(), None),
        Err(error) => return Err(error).context("read the allowlist"),
    };
    let allowed = parse_allowlist(&config)?;
    if let Some(existing) = allowed.get(&keys.iroh) {
        ensure!(
            *existing == keys,
            "Iroh key is paired with a different Nostr key"
        );
        return Ok(false);
    }
    ensure!(
        allowed
            .values()
            .all(|existing| existing.nostr != keys.nostr),
        "Nostr key is paired with a different Iroh key"
    );
    if !config.is_empty() && !config.ends_with('\n') {
        config.push('\n');
    }
    config.push_str(&format!("{keys}\n"));
    let (fd, staged) = nix::unistd::mkstemp(&parent.join(".allowlist-XXXXXX"))?;
    // mkstemp gave this function sole ownership of the newly created file.
    let mut file = unsafe { File::from_raw_fd(fd) };
    let publish = (|| -> Result<()> {
        file.write_all(config.as_bytes())?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.sync_all()?;
        fs::rename(&staged, &path)?;
        directory.sync_all()?;
        Ok(())
    })();
    if publish.is_err() {
        let _ = fs::remove_file(staged);
    }
    publish.context("save the device allowlist")?;
    Ok(true)
}
