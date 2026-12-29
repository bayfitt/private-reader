#![cfg(feature = "builder")]

use reader_snapshot::{MapId, RawEntry, Snapshot, SnapshotBuilder};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let root = PathBuf::from(env::var_os("TMPDIR").unwrap_or_else(|| "/tmp".into()));
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let path = root.join(format!(
            "reader-snix-castore-e2e-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&path).expect("create E2E scratch");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("protect scratch");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

fn make_writable(path: &Path) {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(_) => return,
    };
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                make_writable(&entry.path());
            }
        }
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    } else if metadata.is_file() {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        make_writable(&self.0);
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn make_fixture(root: &Path) -> (PathBuf, String) {
    let snapshot = root.join("input-snapshot");
    let mut builder =
        SnapshotBuilder::with_max_shard_bytes(&snapshot, 1024).expect("create fixture snapshot");
    for map in MapId::ALL {
        let rows = if map == MapId::Objects {
            (0..6)
                .map(|index| {
                    Ok(RawEntry {
                        key: format!("fixture-object-{index:02}").into_bytes(),
                        order: 0,
                        suffix: Vec::new(),
                        payload: vec![b'a' + index as u8; 128],
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        builder.add_map(map, rows).expect("add fixture map");
    }
    builder.finish().expect("finish fixture");
    assert_eq!(
        Snapshot::open(&snapshot)
            .expect("open fixture")
            .shard_count(),
        2,
        "fixture should deterministically contain two shards"
    );
    for entry in fs::read_dir(&snapshot).expect("list fixture") {
        fs::set_permissions(
            entry.expect("fixture entry").path(),
            fs::Permissions::from_mode(0o444),
        )
        .expect("protect fixture file");
    }
    fs::set_permissions(&snapshot, fs::Permissions::from_mode(0o555)).expect("protect snapshot");
    let manifest = fs::read(snapshot.join("manifest.bin")).expect("read manifest");
    (snapshot, format!("{:x}", Sha256::digest(manifest)))
}

fn import_identity(bin_dir: &Path, store: &Path, snapshot: &Path) -> String {
    let blob_root = store.join("blobs");
    let output = Command::new(bin_dir.join("snix-store"))
        .arg("import-path")
        .arg(snapshot)
        .env(
            "BLOB_STORE_ADDR",
            format!("objectstore+file:{}", blob_root.display()),
        )
        .env(
            "CHUNK_STORE_ADDR",
            format!("objectstore+file:{}", blob_root.display()),
        )
        .env(
            "DIRECTORY_SERVICE_ADDR",
            format!("redb:{}", store.join("directories.redb").display()),
        )
        .env(
            "PATH_INFO_SERVICE_ADDR",
            format!("redb:{}", store.join("paths.redb").display()),
        )
        .env_remove("EXPERIMENTAL_STORE_COMPOSITION")
        .output()
        .expect("repeat direct Snix import");
    assert!(
        output.status.success(),
        "repeat Snix import failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let identity = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    assert!(
        identity.starts_with("/nix/store/"),
        "invalid Snix CA identity"
    );
    identity
}

fn inventory(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut result = fs::read_dir(root)
        .expect("list snapshot")
        .map(|entry| {
            let entry = entry.expect("snapshot entry");
            (
                entry
                    .file_name()
                    .into_string()
                    .expect("UTF-8 snapshot name"),
                fs::read(entry.path()).expect("read snapshot entry"),
            )
        })
        .collect::<Vec<_>>();
    result.sort_by(|a, b| a.0.cmp(&b.0));
    result
}

#[test]
#[ignore = "requires the exact pinned Snix host tools and local file/redb services"]
fn imports_and_exports_a_valid_snapshot_without_changing_bytes() {
    let wrapper = PathBuf::from(env::var_os("READER_IMPORT_WRAPPER").expect("wrapper path"));
    let bin_dir = PathBuf::from(env::var_os("READER_SNIX_BIN_DIR").expect("Snix bin directory"));
    let scratch = Scratch::new();
    let (source, digest) = make_fixture(scratch.path());
    let output_parent = scratch.path().join("output-parent");
    let store_parent = scratch.path().join("store-parent");
    fs::create_dir(&output_parent).expect("create output parent");
    fs::create_dir(&store_parent).expect("create store parent");
    fs::set_permissions(&output_parent, fs::Permissions::from_mode(0o700))
        .expect("protect output parent");
    fs::set_permissions(&store_parent, fs::Permissions::from_mode(0o700))
        .expect("protect store parent");
    let output = output_parent.join("candidate");
    let store = store_parent.join("castore");
    let inherited_path = env::var_os("PATH").unwrap_or_default();
    let path =
        env::join_paths(std::iter::once(bin_dir.clone()).chain(env::split_paths(&inherited_path)))
            .expect("compose tool PATH");
    let verifier = env!("CARGO_BIN_EXE_reader-snapshot-verify");

    let wrong_pin = Command::new(&wrapper)
        .arg("--snapshot")
        .arg(&source)
        .arg("--manifest-sha256")
        .arg("0".repeat(64))
        .arg("--castore-root")
        .arg(&store)
        .arg("--output")
        .arg(&output)
        .env("PATH", &path)
        .env("READER_SNAPSHOT_VERIFY", verifier)
        .output()
        .expect("run rejected bad pin");
    assert!(!wrong_pin.status.success());
    assert!(
        !store.exists(),
        "bad pin must fail before creating Castore state"
    );
    assert!(!output.exists(), "bad pin must not publish output");

    let result = Command::new(&wrapper)
        .arg("--snapshot")
        .arg(&source)
        .arg("--manifest-sha256")
        .arg(&digest)
        .arg("--castore-root")
        .arg(&store)
        .arg("--output")
        .arg(&output)
        .env("PATH", &path)
        .env("READER_SNAPSHOT_VERIFY", verifier)
        .output()
        .expect("run pinned importer");
    assert!(
        result.status.success(),
        "import failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(String::from_utf8_lossy(&result.stdout).contains("verified snapshot"));
    assert_eq!(inventory(&source), inventory(&output));
    let first_identity = import_identity(&bin_dir, &store, &source);
    let second_identity = import_identity(&bin_dir, &store, &source);
    assert_eq!(
        first_identity, second_identity,
        "repeat import changed CA identity"
    );

    let overwrite = Command::new(&wrapper)
        .arg("--snapshot")
        .arg(&source)
        .arg("--manifest-sha256")
        .arg(&digest)
        .arg("--castore-root")
        .arg(&store)
        .arg("--output")
        .arg(&output)
        .env("PATH", &path)
        .env("READER_SNAPSHOT_VERIFY", verifier)
        .output()
        .expect("run refused overwrite");
    assert!(
        !overwrite.status.success(),
        "existing output must be refused"
    );
    assert_eq!(inventory(&source), inventory(&output));

    let second_output = output_parent.join("second-candidate");
    let second = Command::new(&wrapper)
        .arg("--snapshot")
        .arg(&source)
        .arg("--manifest-sha256")
        .arg(&digest)
        .arg("--castore-root")
        .arg(&store)
        .arg("--output")
        .arg(&second_output)
        .env(
            "PATH",
            env::join_paths(std::iter::once(bin_dir).chain(env::split_paths(&inherited_path)))
                .unwrap(),
        )
        .env("READER_SNAPSHOT_VERIFY", verifier)
        .output()
        .expect("repeat pinned import");
    assert!(
        second.status.success(),
        "repeat import failed: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(inventory(&source), inventory(&second_output));
}
