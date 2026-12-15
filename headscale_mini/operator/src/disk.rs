//! Offline, transactional guest mutations. Only usable with an inactive guest.
//! Never edit mounted guest storage or initialize on missing/corrupt input.
use crate::sign::command;
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::TempDir;

pub fn sync(dir: &Path) -> Result<()> {
    File::open(dir)?.sync_all()?;
    Ok(())
}
pub fn save_json(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    let parent = path.parent().context("missing directory")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut tmp, value)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    sync(parent)
}

pub struct Guest {
    _work: TempDir,
    _exclusive: File,
    pub reader: PathBuf,
    pub admin: PathBuf,
    pub base: PathBuf,
    pub tmp: PathBuf,
}

impl Guest {
    fn lock(state: &Path) -> Result<File> {
        let lock = File::open(state)?;
        lock.try_lock().context("The guest is still running")?;
        Ok(lock)
    }

    /// Only for staging a new, unpublished instance. Never reset a live registry.
    pub fn fresh(base: &Path) -> Result<Self> {
        let state = base.join("state");
        fs::create_dir(&state)?;
        let lock = Self::lock(&state)?;
        let work = tempfile::Builder::new()
            .prefix(".seed-")
            .tempdir_in(&state)?;
        let tmp = work.path().to_owned();
        Ok(Self {
            _work: work,
            _exclusive: lock,
            reader: tmp.join("reader"),
            tmp,
            admin: base.join("bin/asterinas"),
            base: base.to_owned(),
        })
    }
    pub fn open(base: &Path) -> Result<Self> {
        let state = base.join("state");
        let lock = Self::lock(&state)?;
        let disk = state.join("active.ext2");
        ensure!(
            disk.symlink_metadata()?.is_file() && disk.metadata()?.len() == 80 * 1024 * 1024,
            "guest disk absent or invalid"
        );
        let work = tempfile::Builder::new()
            .prefix(".issue-")
            .tempdir_in(&state)?;
        let tmp = work.path().to_owned();
        let admin = base.join("bin/asterinas");
        command(Command::new("/usr/sbin/e2fsck").arg("-fn").arg(&disk))?;
        let root = tmp.join("recovered");
        Self::extract(&tmp, &admin, &disk, &root)?;
        let reader = root.join("reader");
        command(
            Command::new(&admin)
                .arg("check-pair")
                .arg(&reader)
                .arg(base.join("keys")),
        )?;
        Ok(Self {
            _work: work,
            _exclusive: lock,
            reader,
            admin,
            base: base.to_owned(),
            tmp,
        })
    }

    fn extract(tmp: &Path, admin: &Path, disk: &Path, root: &Path) -> Result<()> {
        command(
            Command::new("/usr/sbin/debugfs")
                .current_dir(tmp)
                .args(["-R", "dump /reader.slots disk.slots"])
                .arg(disk),
        )?;
        let slot = tmp.join("disk.slots");
        ensure!(
            slot.metadata()?.len() == 64 * 1024 * 1024,
            "invalid state size"
        );
        command(Command::new(admin).arg("unpack-raw").arg(&slot).arg(root))?;
        fs::remove_file(slot)?;
        command(Command::new(admin).arg("check").arg(root.join("reader")))?;
        Ok(())
    }
    // Pack and round-trip the exact registry before the atomic disk swap.
    pub fn prepare(&self) -> Result<PathBuf> {
        let seed = self.tmp.join("seed");
        fs::create_dir(&seed)?;
        command(
            Command::new(&self.admin)
                .arg("pack-raw")
                .arg(&self.reader)
                .arg(seed.join("reader.slots")),
        )?;
        let disk = self.tmp.join("next.ext2");
        let file = File::create_new(&disk)?;
        file.set_len(80 * 1024 * 1024)?;
        command(
            Command::new("/usr/sbin/mke2fs")
                .args([
                    "-q",
                    "-t",
                    "ext2",
                    "-m",
                    "0",
                    "-b",
                    "4096",
                    "-I",
                    "256",
                    "-O",
                    "none,filetype,sparse_super,large_file",
                    "-E",
                    "lazy_itable_init=0",
                    "-e",
                    "continue",
                    "-d",
                ])
                .arg(seed)
                .arg(&disk),
        )?;
        command(
            Command::new("/usr/sbin/debugfs")
                .args(["-w", "-R", "fallocate /reader.slots 0 16383"])
                .arg(&disk),
        )?;
        for block in [0, 8192, 16383] {
            let idx = command(
                Command::new("/usr/sbin/debugfs")
                    .arg("-R")
                    .arg(format!("bmap /reader.slots {block}"))
                    .arg(&disk),
            )?;
            ensure!(
                std::str::from_utf8(&idx)?.trim().parse::<usize>()? > 0,
                "sparse state file"
            );
        }
        command(Command::new("/usr/sbin/e2fsck").arg("-fn").arg(&disk))?;
        let check = self.tmp.join("checked");
        Self::extract(&self.tmp, &self.admin, &disk, &check)?;
        if self.reader.join("operator.pub").try_exists()? {
            ensure!(
                fs::read(self.reader.join("operator.pub"))?
                    == fs::read(check.join("reader/operator.pub"))?,
                "operator pin changed on state round trip"
            );
        }
        for key in [
            "hostname",
            "registry.postcard",
            "config.json",
            "lease.key",
            "psk-root.key",
        ] {
            ensure!(
                fs::read(self.reader.join(key))? == fs::read(check.join("reader").join(key))?,
                "state round trip"
            );
        }
        file.sync_all()?;
        Ok(disk)
    }
    pub fn switch(&self, disk: &Path) -> Result<()> {
        let state = self.base.join("state");
        fs::rename(disk, state.join("active.ext2"))?;
        sync(&state)
    }
}
