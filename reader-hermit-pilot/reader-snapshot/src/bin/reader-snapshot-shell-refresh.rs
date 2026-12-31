//! Replace the fixed Private Reader PWA shell in an immutable snapshot.
#![forbid(unsafe_code)]

use anyhow::{ensure, Context, Result};
use reader_snapshot::{MapId, RawEntry, Snapshot, SnapshotBuilder, DEFAULT_MAX_SHARD_BYTES};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

const MAX_WEB_FILE_BYTES: u64 = 12_000_000;
const SHELL_OBJECTS: [(&str, &str); 17] = [
    ("index.html", "/reader/index.html"),
    ("styles.css", "/reader/styles.css"),
    ("app.js", "/reader/app.js"),
    ("sw.js", "/reader/sw.js"),
    ("manifest.webmanifest", "/reader/manifest.webmanifest"),
    ("transliteration.wasm", "/reader/transliteration.wasm"),
    (
        "layout-wasm/reader_layout_wasm.wasm",
        "/reader/layout-wasm/reader_layout_wasm.wasm",
    ),
    ("icons/reader-native.png", "/reader/icons/reader-native.png"),
    (
        "icons/reader-native-512.png",
        "/reader/icons/reader-native-512.png",
    ),
    ("fonts/hebrew.ttf", "/reader/fonts/hebrew.ttf"),
    ("fonts/hebrew-serif.ttf", "/reader/fonts/hebrew-serif.ttf"),
    ("fonts/ezra-sil.ttf", "/reader/fonts/ezra-sil.ttf"),
    ("fonts/ezra-sil-sr.ttf", "/reader/fonts/ezra-sil-sr.ttf"),
    ("fonts/regular.ttf", "/reader/fonts/regular.ttf"),
    ("fonts/latin-serif.ttf", "/reader/fonts/latin-serif.ttf"),
    ("fonts/trope-sans.ttf", "/reader/fonts/trope-sans.ttf"),
    ("fonts/trope-serif.ttf", "/reader/fonts/trope-serif.ttf"),
];

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let Some(source) = args.next() else {
        anyhow::bail!(
            "usage: reader-snapshot-shell-refresh SOURCE OUTPUT WEB_ROOT [MAX_SHARD_BYTES]"
        );
    };
    let Some(output) = args.next() else {
        anyhow::bail!(
            "usage: reader-snapshot-shell-refresh SOURCE OUTPUT WEB_ROOT [MAX_SHARD_BYTES]"
        );
    };
    let Some(web_root) = args.next() else {
        anyhow::bail!(
            "usage: reader-snapshot-shell-refresh SOURCE OUTPUT WEB_ROOT [MAX_SHARD_BYTES]"
        );
    };
    let max_shard_bytes = match args.next() {
        Some(value) => value
            .to_string_lossy()
            .parse::<u64>()
            .context("MAX_SHARD_BYTES must be an integer")?,
        None => DEFAULT_MAX_SHARD_BYTES,
    };
    ensure!(args.next().is_none(), "too many command-line arguments");

    let output_path = PathBuf::from(output);
    let output = refresh_shell_snapshot(
        Path::new(&source),
        &output_path,
        Path::new(&web_root),
        max_shard_bytes,
    )?;
    println!("archive={}", output_path.display());
    println!("shards={}", output.shard_count());
    println!("max_shard_bytes={}", output.max_shard_bytes());
    for (name, count) in output.table_counts() {
        println!("{name}={count}");
    }
    Ok(())
}

fn refresh_shell_snapshot(
    source_path: &Path,
    output_path: &Path,
    web_root: &Path,
    max_shard_bytes: u64,
) -> Result<Snapshot> {
    let source_path = source_path
        .canonicalize()
        .with_context(|| format!("resolve source snapshot {}", source_path.display()))?;
    let output_path = canonicalize_future_path(output_path)?;
    ensure!(
        source_path != output_path,
        "snapshot source and output must be different paths"
    );
    match std::fs::symlink_metadata(&output_path) {
        Ok(_) => anyhow::bail!("snapshot output already exists: {}", output_path.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("inspect snapshot output path"),
    }
    ensure!(
        !output_path.starts_with(&source_path),
        "snapshot output must be outside the source archive"
    );

    let source = Snapshot::open(&source_path)?;
    source.verify_all_shards()?;
    let mut shell_entries = load_shell_objects(web_root)?;
    shell_entries.sort_by(|left, right| left.key.cmp(&right.key));

    let expected_shell_keys = shell_routes();
    let supplied_shell_keys = shell_entries
        .iter()
        .map(|entry| entry.key.clone())
        .collect::<BTreeSet<_>>();
    ensure!(
        supplied_shell_keys == expected_shell_keys
            && supplied_shell_keys.len() == shell_entries.len(),
        "shell refresh must supply the exact allowlisted PWA object set"
    );

    let source_object_count = map_count(&source, MapId::Objects)?;
    let source_shell_keys = source
        .raw_rows(MapId::Objects)
        .filter_map(|row| match row {
            Ok(entry) if is_reader_shell_path(&entry.key) => Some(Ok(entry.key)),
            Ok(_) => None,
            Err(error) => Some(Err(error)),
        })
        .collect::<Result<BTreeSet<_>>>()?;
    ensure!(
        source_shell_keys.is_subset(&expected_shell_keys),
        "source snapshot contains an unmanaged Reader shell object path"
    );
    let expected_object_count = source_object_count
        .checked_sub(source_shell_keys.len() as u64)
        .and_then(|count| count.checked_add(shell_entries.len() as u64))
        .context("PWA shell refresh object count overflow")?;

    let expected_shell_entries = shell_entries.clone();
    let mut builder = SnapshotBuilder::with_max_shard_bytes(&output_path, max_shard_bytes)?;
    for map in MapId::ALL {
        if map == MapId::Objects {
            let retained = source.raw_rows(map).filter(|row| match row {
                Ok(entry) => !is_pwa_shell_path(&entry.key),
                Err(_) => true,
            });
            builder.add_map_for_random_reads(
                map,
                merge_object_entries(retained, shell_entries.clone().into_iter().map(Ok)),
            )?;
        } else {
            builder.add_map_for_random_reads(map, source.raw_rows(map))?;
        }
    }
    builder.finish()?;

    let output = Snapshot::open(&output_path)?;
    output.verify_all_shards()?;
    verify_refreshed_snapshot(
        &source,
        &output,
        &expected_shell_entries,
        expected_object_count,
    )?;
    Ok(output)
}

fn load_shell_objects(web_root: &Path) -> Result<Vec<RawEntry>> {
    ensure_real_directory(web_root, "Private Reader web root")?;
    for directory in ["fonts", "icons", "layout-wasm"] {
        ensure_real_directory(
            &web_root.join(directory),
            "Private Reader web asset directory",
        )?;
    }

    SHELL_OBJECTS
        .iter()
        .map(|(relative, route)| {
            let source = web_root.join(relative);
            let metadata = std::fs::symlink_metadata(&source)
                .with_context(|| format!("read Private Reader shell asset {}", source.display()))?;
            ensure!(
                metadata.file_type().is_file(),
                "Private Reader shell asset is not a regular non-symlink file: {}",
                source.display()
            );
            ensure!(
                metadata.len() <= MAX_WEB_FILE_BYTES,
                "Private Reader shell asset exceeds its size limit: {}",
                source.display()
            );
            let bytes = std::fs::read(&source)
                .with_context(|| format!("read Private Reader shell asset {}", source.display()))?;
            ensure!(
                bytes.len() as u64 <= MAX_WEB_FILE_BYTES,
                "Private Reader shell asset exceeds its size limit: {}",
                source.display()
            );
            Ok(RawEntry::new(
                route,
                i64::try_from(bytes.len()).context("shell asset exceeds snapshot size range")?,
                [],
                gzip_bytes(&bytes, route)?,
            ))
        })
        .collect()
}

fn ensure_real_directory(path: &Path, label: &str) -> Result<()> {
    let metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("read {label} metadata at {}", path.display()))?;
    ensure!(
        metadata.file_type().is_dir(),
        "{label} is not a regular non-symlink directory: {}",
        path.display()
    );
    Ok(())
}

fn gzip_bytes(bytes: &[u8], label: &str) -> Result<Vec<u8>> {
    use std::process::Stdio;

    let mut child = Command::new("gzip")
        .args(["-n", "-c"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("start gzip encoder for Private Reader shell asset")?;
    let stdin = child.stdin.take().context("gzip encoder has no stdin")?;
    let bytes = bytes.to_vec();
    let writer = std::thread::spawn(move || {
        let mut stdin = stdin;
        stdin.write_all(&bytes)
    });
    let output = child
        .wait_with_output()
        .context("wait for gzip encoder for Private Reader shell asset")?;
    writer
        .join()
        .map_err(|_| anyhow::anyhow!("gzip shell asset input writer task panicked"))?
        .with_context(|| format!("write {label} to gzip encoder"))?;
    ensure!(
        output.status.success(),
        "gzip could not package Private Reader shell asset {label}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

fn merge_object_entries(
    source: impl Iterator<Item = Result<RawEntry>>,
    shell: impl Iterator<Item = Result<RawEntry>>,
) -> impl Iterator<Item = Result<RawEntry>> {
    let mut source = source.peekable();
    let mut shell = shell.peekable();
    std::iter::from_fn(move || {
        if matches!(source.peek(), Some(Err(_))) {
            return source.next();
        }
        if matches!(shell.peek(), Some(Err(_))) {
            return shell.next();
        }
        match (source.peek(), shell.peek()) {
            (None, None) => None,
            (None, Some(_)) => shell.next(),
            (Some(_), None) => source.next(),
            (Some(Ok(source_entry)), Some(Ok(shell_entry))) => {
                match source_entry.key.cmp(&shell_entry.key) {
                    std::cmp::Ordering::Less => source.next(),
                    std::cmp::Ordering::Greater => shell.next(),
                    std::cmp::Ordering::Equal => Some(Err(anyhow::anyhow!(
                        "duplicate snapshot object path {}",
                        String::from_utf8_lossy(&source_entry.key)
                    ))),
                }
            }
            (Some(_), Some(_)) => unreachable!("iterator errors are returned above"),
        }
    })
}

fn verify_refreshed_snapshot(
    source: &Snapshot,
    output: &Snapshot,
    shell_entries: &[RawEntry],
    expected_object_count: u64,
) -> Result<()> {
    for map in MapId::ALL {
        let output_count = map_count(output, map)?;
        if map == MapId::Objects {
            ensure!(
                output_count == expected_object_count,
                "refreshed object count differs from retained source plus PWA shell"
            );
            verify_entry_streams_equal(
                source.raw_rows(map).filter(|row| match row {
                    Ok(entry) => !is_pwa_shell_path(&entry.key),
                    Err(_) => true,
                }),
                output.raw_rows(map).filter(|row| match row {
                    Ok(entry) => !is_pwa_shell_path(&entry.key),
                    Err(_) => true,
                }),
                map,
            )?;
        } else {
            ensure!(
                output_count == map_count(source, map)?,
                "refreshed {} row count differs from source",
                map.name()
            );
            verify_entry_streams_equal(source.raw_rows(map), output.raw_rows(map), map)?;
        }
    }

    let expected_keys = shell_entries
        .iter()
        .map(|entry| entry.key.clone())
        .collect::<BTreeSet<_>>();
    let actual_keys = output
        .raw_rows(MapId::Objects)
        .filter_map(|row| match row {
            Ok(entry) if is_pwa_shell_path(&entry.key) => Some(Ok(entry.key)),
            Ok(_) => None,
            Err(error) => Some(Err(error)),
        })
        .collect::<Result<BTreeSet<_>>>()?;
    ensure!(
        actual_keys == expected_keys,
        "refreshed snapshot has stale or missing PWA shell objects"
    );
    for entry in shell_entries {
        let route = std::str::from_utf8(&entry.key).context("shell route is not UTF-8")?;
        let (size, payload) = output
            .object(route)?
            .with_context(|| format!("refreshed snapshot is missing {route}"))?;
        ensure!(
            usize::try_from(entry.order).ok() == Some(size) && payload == entry.payload,
            "refreshed snapshot shell object differs from its source asset: {route}"
        );
    }
    Ok(())
}

fn verify_entry_streams_equal(
    mut source: impl Iterator<Item = Result<RawEntry>>,
    mut output: impl Iterator<Item = Result<RawEntry>>,
    map: MapId,
) -> Result<()> {
    loop {
        match (source.next().transpose()?, output.next().transpose()?) {
            (None, None) => return Ok(()),
            (Some(source), Some(output)) => ensure!(
                source.key == output.key
                    && source.order == output.order
                    && source.suffix == output.suffix
                    && source.payload == output.payload,
                "refreshed {} row differs from source",
                map.name()
            ),
            _ => anyhow::bail!(
                "refreshed {} row stream length differs from source",
                map.name()
            ),
        }
    }
}

fn map_count(snapshot: &Snapshot, map: MapId) -> Result<u64> {
    snapshot
        .table_counts()
        .into_iter()
        .find_map(|(name, count)| (name == map.name()).then_some(count))
        .with_context(|| format!("snapshot is missing map {}", map.name()))
}

fn shell_routes() -> BTreeSet<Vec<u8>> {
    SHELL_OBJECTS
        .iter()
        .map(|(_, route)| route.as_bytes().to_vec())
        .collect()
}

fn is_pwa_shell_path(key: &[u8]) -> bool {
    SHELL_OBJECTS
        .iter()
        .any(|(_, route)| key == route.as_bytes())
}

fn is_reader_shell_path(key: &[u8]) -> bool {
    std::str::from_utf8(key).is_ok_and(|path| path.starts_with("/reader/"))
}

fn canonicalize_future_path(path: &Path) -> Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }

    let mut ancestor = normalized;
    let mut missing = Vec::new();
    loop {
        match std::fs::symlink_metadata(&ancestor) {
            Ok(_) => {
                let mut result = ancestor
                    .canonicalize()
                    .with_context(|| format!("resolve output ancestor {}", ancestor.display()))?;
                for component in missing.iter().rev() {
                    result.push(component);
                }
                return Ok(result);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let name = ancestor
                    .file_name()
                    .context("snapshot output path has no filename")?
                    .to_os_string();
                missing.push(name);
                ensure!(
                    ancestor.pop(),
                    "snapshot output path has no existing ancestor"
                );
            }
            Err(error) => return Err(error).context("inspect snapshot output ancestor"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_PATH: AtomicU64 = AtomicU64::new(1);

    fn test_path(label: &str) -> PathBuf {
        let id = NEXT_PATH.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "reader-shell-refresh-{label}-{}-{id}",
            std::process::id()
        ))
    }

    fn write_shell_fixture(root: &Path, marker: &str) -> Result<()> {
        for (relative, _) in SHELL_OBJECTS {
            let path = root.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, format!("{marker}:{relative}"))?;
        }
        Ok(())
    }

    fn build_snapshot(path: &Path, entries: Vec<RawEntry>) -> Result<()> {
        let mut builder = SnapshotBuilder::create(path)?;
        for map in MapId::ALL {
            if map == MapId::Objects {
                builder.add_map_for_random_reads(map, entries.iter().cloned().map(Ok))?;
            } else {
                builder.add_map_for_random_reads(map, std::iter::empty())?;
            }
        }
        builder.finish()
    }

    #[test]
    fn refresh_replaces_only_the_allowlisted_shell_and_verifies_all_maps() -> Result<()> {
        let root = test_path("preserves-data");
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let source_path = root.join("source");
        let output_path = root.join("output");
        let web_root = root.join("web");
        std::fs::create_dir_all(&root)?;
        write_shell_fixture(&web_root, "current")?;

        let private_data = RawEntry::new(
            "/reader-data/private.json",
            19,
            [],
            b"private-data".to_vec(),
        );
        let old_shell = SHELL_OBJECTS
            .iter()
            .map(|(_, route)| RawEntry::new(route, 3, [], b"old".to_vec()))
            .collect::<Vec<_>>();
        let mut source_entries = old_shell;
        source_entries.push(private_data.clone());
        source_entries.sort_by(|left, right| left.key.cmp(&right.key));
        build_snapshot(&source_path, source_entries)?;

        let output = refresh_shell_snapshot(
            &source_path,
            &output_path,
            &web_root,
            DEFAULT_MAX_SHARD_BYTES,
        )?;
        let source = Snapshot::open(&source_path)?;
        assert_eq!(
            source.object("/reader-data/private.json")?.unwrap().1,
            b"private-data"
        );
        assert_eq!(
            output.object("/reader-data/private.json")?.unwrap().1,
            b"private-data"
        );
        assert_eq!(
            map_count(&source, MapId::Objects)?,
            map_count(&output, MapId::Objects)?
        );
        for (relative, route) in SHELL_OBJECTS {
            let expected = format!("current:{relative}");
            let (size, payload) = output
                .object(route)?
                .context("missing refreshed shell object")?;
            assert_eq!(size, expected.len());
            assert_eq!(payload, gzip_bytes(expected.as_bytes(), route)?);
        }
        Ok(())
    }

    #[test]
    fn refresh_rejects_unmanaged_reader_objects_and_symlinked_assets() -> Result<()> {
        let root = test_path("rejects-unmanaged");
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        std::fs::create_dir_all(&root)?;
        let source_path = root.join("source");
        let output_path = root.join("output");
        let web_root = root.join("web");
        write_shell_fixture(&web_root, "current")?;
        let mut entries = SHELL_OBJECTS
            .iter()
            .map(|(_, route)| RawEntry::new(route, 3, [], b"old".to_vec()))
            .collect::<Vec<_>>();
        entries.push(RawEntry::new(
            "/reader/unmanaged.js",
            9,
            [],
            b"unmanaged".to_vec(),
        ));
        entries.sort_by(|left, right| left.key.cmp(&right.key));
        build_snapshot(&source_path, entries)?;
        assert!(refresh_shell_snapshot(
            &source_path,
            &output_path,
            &web_root,
            DEFAULT_MAX_SHARD_BYTES,
        )
        .is_err());

        let source_path = root.join("source-clean");
        let mut entries = SHELL_OBJECTS
            .iter()
            .map(|(_, route)| RawEntry::new(route, 3, [], b"old".to_vec()))
            .collect::<Vec<_>>();
        entries.sort_by(|left, right| left.key.cmp(&right.key));
        build_snapshot(&source_path, entries)?;
        let outside = root.join("outside.js");
        std::fs::write(&outside, b"outside")?;
        std::fs::remove_file(web_root.join("app.js"))?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, web_root.join("app.js"))?;
        #[cfg(not(unix))]
        return Ok(());
        assert!(refresh_shell_snapshot(
            &source_path,
            &root.join("symlink-output"),
            &web_root,
            DEFAULT_MAX_SHARD_BYTES,
        )
        .is_err());
        Ok(())
    }
}
