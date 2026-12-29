//! Verify a complete, immutable Reader snapshot before it enters a release pipeline.
use anyhow::{bail, ensure, Context, Result};
use reader_snapshot::{Snapshot, DEFAULT_MAX_SHARD_BYTES};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    env,
    fs::{self, File},
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const MANIFEST_FILE: &str = "manifest.bin";
const MAX_MANIFEST_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SHARDS: usize = 4096;

struct Report {
    manifest_sha256: String,
    shards: usize,
    bytes: u64,
}

fn normalized_sha256(value: &str) -> Result<String> {
    ensure!(
        value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()),
        "expected a 64-character SHA-256"
    );
    Ok(value.to_ascii_lowercase())
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).context("open manifest for hashing")?;
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .context("read manifest for hashing")?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn shard_index(name: &str) -> Option<usize> {
    let digits = name.strip_prefix("shard-")?.strip_suffix(".rkyv")?;
    if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let index = digits.parse::<usize>().ok()?;
    (index < MAX_SHARDS).then_some(index)
}

fn scan_snapshot(root: &Path) -> Result<(BTreeSet<String>, u64)> {
    let root_meta = fs::symlink_metadata(root).context("inspect snapshot root")?;
    ensure!(
        root_meta.is_dir() && !root_meta.file_type().is_symlink(),
        "snapshot root must be a real directory"
    );
    ensure!(
        root_meta.mode() & 0o222 == 0,
        "snapshot root must be read-only"
    );

    let mut names = BTreeSet::new();
    let mut bytes = 0_u64;
    for entry in fs::read_dir(root).context("list snapshot root")? {
        let entry = entry.context("read snapshot entry")?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("snapshot entry name is not UTF-8"))?;
        let meta = fs::symlink_metadata(entry.path()).context("inspect snapshot entry")?;
        ensure!(
            meta.is_file() && !meta.file_type().is_symlink(),
            "snapshot must contain only regular files"
        );
        ensure!(meta.nlink() == 1, "snapshot files must not be hard-linked");
        ensure!(meta.mode() & 0o222 == 0, "snapshot files must be read-only");
        let limit = if name == MANIFEST_FILE {
            MAX_MANIFEST_BYTES
        } else {
            ensure!(shard_index(&name).is_some(), "unexpected snapshot file");
            DEFAULT_MAX_SHARD_BYTES
        };
        ensure!(
            meta.len() <= limit,
            "snapshot file exceeds its format limit"
        );
        ensure!(names.insert(name), "duplicate snapshot file name");
        bytes = bytes
            .checked_add(meta.len())
            .context("snapshot byte total overflow")?;
        ensure!(names.len() <= MAX_SHARDS + 1, "snapshot has too many files");
    }
    ensure!(
        names.contains(MANIFEST_FILE),
        "snapshot manifest is missing"
    );
    Ok((names, bytes))
}

fn verify(root: &Path, expected_sha256: &str) -> Result<Report> {
    let expected_sha256 = normalized_sha256(expected_sha256)?;
    let (names, bytes) = scan_snapshot(root)?;
    let actual_sha256 = sha256_file(&root.join(MANIFEST_FILE))?;
    ensure!(
        actual_sha256 == expected_sha256,
        "snapshot manifest does not match the trusted SHA-256"
    );

    let snapshot = Snapshot::open(root).context("decode snapshot manifest")?;
    let shards = snapshot.shard_count();
    ensure!(
        (1..=MAX_SHARDS).contains(&shards),
        "snapshot shard count is outside limits"
    );
    let mut expected_names = BTreeSet::new();
    expected_names.insert(MANIFEST_FILE.to_owned());
    for index in 0..shards {
        expected_names.insert(format!("shard-{index:06}.rkyv"));
    }
    ensure!(
        names == expected_names,
        "snapshot shard files are incomplete"
    );
    snapshot
        .verify_all_shards()
        .context("verify snapshot shard contents")?;
    Ok(Report {
        manifest_sha256: actual_sha256,
        shards,
        bytes,
    })
}

fn parse_args() -> Result<(PathBuf, String)> {
    let mut args = env::args_os().skip(1);
    let mut root = None;
    let mut expected = None;
    while let Some(arg) = args.next() {
        if arg == "--manifest-sha256" {
            ensure!(expected.is_none(), "manifest SHA-256 was supplied twice");
            expected = Some(
                args.next()
                    .context("missing value for --manifest-sha256")?
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("manifest SHA-256 is not UTF-8"))?,
            );
        } else if root.is_none() {
            root = Some(PathBuf::from(arg));
        } else {
            bail!("unexpected argument");
        }
    }
    Ok((
        root.context("usage: reader-snapshot-verify --manifest-sha256 SHA256 SNAPSHOT")?,
        expected.context("usage: reader-snapshot-verify --manifest-sha256 SHA256 SNAPSHOT")?,
    ))
}

fn main() -> Result<()> {
    let (root, expected_sha256) = parse_args()?;
    let report = verify(&root, &expected_sha256)?;
    // All fields are internally generated integers or normalized hex.
    writeln!(
        std::io::stdout().lock(),
        "{{\"manifest_sha256\":\"{}\",\"shards\":{},\"files\":{},\"bytes\":{}}}",
        report.manifest_sha256,
        report.shards,
        report.shards + 1,
        report.bytes
    )?;
    Ok(())
}

#[cfg(all(test, feature = "builder"))]
mod tests {
    use super::*;
    use reader_snapshot::{MapId, RawEntry, SnapshotBuilder};
    use std::os::unix::fs::PermissionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock")
                .as_nanos();
            let path = env::temp_dir().join(format!(
                "reader-snapshot-verify-{}-{nonce}",
                std::process::id()
            ));
            fs::create_dir(&path).expect("create test scratch");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    fn make_writable(path: &Path) {
        let meta = fs::symlink_metadata(path).expect("test path metadata");
        if meta.is_dir() && !meta.file_type().is_symlink() {
            for entry in fs::read_dir(path).expect("test directory") {
                make_writable(&entry.expect("test entry").path());
            }
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))
                .expect("make test directory writable");
        } else if meta.is_file() {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))
                .expect("make test file writable");
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            make_writable(&self.0);
            fs::remove_dir_all(&self.0).expect("remove test scratch");
        }
    }

    fn make_fixture(root: &Path) -> (PathBuf, String) {
        let snapshot_path = root.join("fixture");
        let mut builder = SnapshotBuilder::create(&snapshot_path).expect("create fixture");
        for map in MapId::ALL {
            let rows = if map == MapId::Objects {
                vec![Ok(RawEntry {
                    key: b"probe".to_vec(),
                    order: 0,
                    suffix: Vec::new(),
                    payload: b"fixture".to_vec(),
                })]
            } else {
                Vec::new()
            };
            builder.add_map(map, rows).expect("add fixture map");
        }
        builder.finish().expect("finish fixture");
        for entry in fs::read_dir(&snapshot_path).expect("fixture entries") {
            fs::set_permissions(
                entry.expect("fixture entry").path(),
                fs::Permissions::from_mode(0o444),
            )
            .expect("protect fixture file");
        }
        fs::set_permissions(&snapshot_path, fs::Permissions::from_mode(0o555))
            .expect("protect fixture directory");
        let digest = sha256_file(&snapshot_path.join(MANIFEST_FILE)).expect("manifest hash");
        (snapshot_path, digest)
    }

    #[test]
    fn accepts_read_only_snapshot_with_trusted_manifest() {
        let scratch = Scratch::new();
        let (path, digest) = make_fixture(scratch.path());
        let report = verify(&path, &digest).expect("fixture verifies");
        assert_eq!(report.shards, 1);
        assert!(report.bytes > 0);
    }

    #[test]
    fn rejects_wrong_manifest_pin() {
        let scratch = Scratch::new();
        let (path, _) = make_fixture(scratch.path());
        assert!(verify(&path, &"0".repeat(64)).is_err());
    }

    #[test]
    fn rejects_extra_and_non_flat_files() {
        let scratch = Scratch::new();
        let (path, digest) = make_fixture(scratch.path());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(path.join("extra"), b"extra").unwrap();
        fs::set_permissions(path.join("extra"), fs::Permissions::from_mode(0o444)).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o555)).unwrap();
        assert!(verify(&path, &digest).is_err());
    }

    #[test]
    fn rejects_writable_files_and_symlinks() {
        let scratch = Scratch::new();
        let (path, digest) = make_fixture(scratch.path());
        let manifest = path.join(MANIFEST_FILE);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&manifest, fs::Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o555)).unwrap();
        assert!(verify(&path, &digest).is_err());

        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&manifest, fs::Permissions::from_mode(0o644)).unwrap();
        fs::remove_file(&manifest).unwrap();
        std::os::unix::fs::symlink("shard-000000.rkyv", &manifest).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o555)).unwrap();
        assert!(verify(&path, &digest).is_err());
    }

    #[test]
    fn rejects_corrupted_shard() {
        let scratch = Scratch::new();
        let (path, digest) = make_fixture(scratch.path());
        let shard = path.join("shard-000000.rkyv");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&shard, fs::Permissions::from_mode(0o644)).unwrap();
        fs::write(&shard, b"corrupted shard").unwrap();
        fs::set_permissions(&shard, fs::Permissions::from_mode(0o444)).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o555)).unwrap();
        assert!(verify(&path, &digest).is_err());
    }
}
