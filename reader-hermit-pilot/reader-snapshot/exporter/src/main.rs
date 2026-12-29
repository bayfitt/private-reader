use anyhow::{ensure, Context, Result};
use reader_snapshot::{
    encode_link, encode_metadata, encode_proof_group, ordered_i64_key, proof_bucket_archive_key,
    MapId, RawEntry, Snapshot, SnapshotBuilder, DEFAULT_MAX_SHARD_BYTES,
};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use turso::{Builder, Connection, Database, Row, Rows};

const PWA_ASSETS_ENV: &str = "PRIVATE_READER_ASSETS_ROOT";
const PWA_WEB_ROOT_ENV: &str = "PRIVATE_READER_WEB_ROOT";
const MAX_PWA_JSON_BYTES: u64 = 8_000_000;
const MAX_PWA_METADATA_BYTES: u64 = 12_000_000;
const MAX_PWA_CATALOG_BYTES: u64 = 3_000_000;
const MAX_PWA_WEB_FILE_BYTES: u64 = 12_000_000;
const PWA_SHELL_OBJECTS: [(&str, &str); 17] = [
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
#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<()> {
    let all_args = std::env::args_os().skip(1).collect::<Vec<_>>();
    if all_args
        .first()
        .is_some_and(|argument| argument.to_string_lossy() == "--refresh-pwa-shell-snapshot")
    {
        let mut args = all_args.into_iter().skip(1);
        let Some(source) = args.next() else {
            anyhow::bail!(
                "usage: reader-snapshot-exporter --refresh-pwa-shell-snapshot SOURCE_SNAPSHOT OUTPUT_DIRECTORY [MAX_SHARD_BYTES]"
            );
        };
        let Some(output) = args.next() else {
            anyhow::bail!(
                "usage: reader-snapshot-exporter --refresh-pwa-shell-snapshot SOURCE_SNAPSHOT OUTPUT_DIRECTORY [MAX_SHARD_BYTES]"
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

        let shell_entries = load_current_pwa_shell_objects()?;
        let output = PathBuf::from(output);
        let snapshot = refresh_snapshot_shell_with_pwa(
            Path::new(&source),
            &output,
            max_shard_bytes,
            shell_entries,
        )?;
        println!("archive={}", output.display());
        println!("shards={}", snapshot.shard_count());
        println!("max_shard_bytes={}", snapshot.max_shard_bytes());
        for (name, count) in snapshot.table_counts() {
            println!("{name}={count}");
        }
        let stats = snapshot.read_stats();
        println!("verified_shard_loads={}", stats.shard_loads);
        println!("verified_shard_bytes={}", stats.shard_bytes_read);
        println!("largest_shard_bytes={}", stats.largest_shard_read);
        return Ok(());
    }
    if all_args
        .first()
        .is_some_and(|argument| argument.to_string_lossy() == "--refresh-pwa-snapshot")
    {
        let mut args = all_args.into_iter().skip(1);
        let Some(source) = args.next() else {
            anyhow::bail!(
                "usage: reader-snapshot-exporter --refresh-pwa-snapshot SOURCE_SNAPSHOT OUTPUT_DIRECTORY [MAX_SHARD_BYTES]"
            );
        };
        let Some(output) = args.next() else {
            anyhow::bail!(
                "usage: reader-snapshot-exporter --refresh-pwa-snapshot SOURCE_SNAPSHOT OUTPUT_DIRECTORY [MAX_SHARD_BYTES]"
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

        let pwa_entries = load_current_pwa_objects()?.entries;
        let output = PathBuf::from(output);
        let snapshot =
            refresh_snapshot_with_pwa(Path::new(&source), &output, max_shard_bytes, pwa_entries)?;
        println!("archive={}", output.display());
        println!("shards={}", snapshot.shard_count());
        println!("max_shard_bytes={}", snapshot.max_shard_bytes());
        for (name, count) in snapshot.table_counts() {
            println!("{name}={count}");
        }
        let stats = snapshot.read_stats();
        println!("verified_shard_loads={}", stats.shard_loads);
        println!("verified_shard_bytes={}", stats.shard_bytes_read);
        println!("largest_shard_bytes={}", stats.largest_shard_read);
        return Ok(());
    }
    if all_args
        .first()
        .is_some_and(|argument| argument.to_string_lossy() == "--repack-snapshot")
    {
        let mut args = all_args.into_iter().skip(1);
        let Some(source) = args.next() else {
            anyhow::bail!(
                "usage: reader-snapshot-exporter --repack-snapshot SOURCE_SNAPSHOT OUTPUT_DIRECTORY [MAX_SHARD_BYTES]"
            );
        };
        let Some(output) = args.next() else {
            anyhow::bail!(
                "usage: reader-snapshot-exporter --repack-snapshot SOURCE_SNAPSHOT OUTPUT_DIRECTORY [MAX_SHARD_BYTES]"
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

        let pwa_entries = load_current_pwa_objects()?.entries;
        let output = PathBuf::from(output);
        let snapshot =
            repack_snapshot_with_pwa(Path::new(&source), &output, max_shard_bytes, pwa_entries)?;
        println!("archive={}", output.display());
        println!("shards={}", snapshot.shard_count());
        println!("max_shard_bytes={}", snapshot.max_shard_bytes());
        for (name, count) in snapshot.table_counts() {
            println!("{name}={count}");
        }
        let stats = snapshot.read_stats();
        println!("verified_shard_loads={}", stats.shard_loads);
        println!("verified_shard_bytes={}", stats.shard_bytes_read);
        println!("largest_shard_bytes={}", stats.largest_shard_read);
        return Ok(());
    }

    let mut args = all_args.into_iter();
    let Some(database) = args.next() else {
        anyhow::bail!(
            "usage: reader-snapshot-exporter DATABASE OUTPUT_DIRECTORY [MAX_SHARD_BYTES] | reader-snapshot-exporter --repack-snapshot SOURCE_SNAPSHOT OUTPUT_DIRECTORY [MAX_SHARD_BYTES] | reader-snapshot-exporter --refresh-pwa-snapshot SOURCE_SNAPSHOT OUTPUT_DIRECTORY [MAX_SHARD_BYTES] | reader-snapshot-exporter --refresh-pwa-shell-snapshot SOURCE_SNAPSHOT OUTPUT_DIRECTORY [MAX_SHARD_BYTES]"
        );
    };
    let Some(output) = args.next() else {
        anyhow::bail!(
            "usage: reader-snapshot-exporter DATABASE OUTPUT_DIRECTORY [MAX_SHARD_BYTES]"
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

    let database = PathBuf::from(database);
    let output = PathBuf::from(output);
    let pwa_objects = load_current_pwa_objects()?;
    let mut source = open_read_only_database(&database).await?;
    export_consistent_snapshot_with_pwa(
        &mut source.connection,
        &output,
        max_shard_bytes,
        pwa_objects,
        std::future::ready(Ok::<(), anyhow::Error>(())),
    )
    .await?;

    let snapshot = Snapshot::open(&output)?;
    snapshot.verify_all_shards()?;
    let counts = snapshot.table_counts();
    println!("archive={}", output.display());
    println!("shards={}", snapshot.shard_count());
    println!("max_shard_bytes={}", snapshot.max_shard_bytes());
    for (name, count) in counts {
        println!("{name}={count}");
    }
    let stats = snapshot.read_stats();
    println!("verified_shard_loads={}", stats.shard_loads);
    println!("verified_shard_bytes={}", stats.shard_bytes_read);
    println!("largest_shard_bytes={}", stats.largest_shard_read);
    Ok(())
}

fn load_current_pwa_objects() -> Result<PwaObjects> {
    let assets_root = std::env::var_os(PWA_ASSETS_ENV)
        .map(PathBuf::from)
        .context("PRIVATE_READER_ASSETS_ROOT must point to the Private Reader assets directory")?;
    let web_root = std::env::var_os(PWA_WEB_ROOT_ENV)
        .map(PathBuf::from)
        .context("PRIVATE_READER_WEB_ROOT must point to the Private Reader web directory")?;
    let mut pwa_objects = PwaObjects::load(&assets_root)?;
    pwa_objects
        .entries
        .extend(load_pwa_shell_objects(&web_root)?);
    pwa_objects
        .entries
        .sort_by(|left, right| left.key.cmp(&right.key));
    ensure!(
        pwa_objects
            .entries
            .windows(2)
            .all(|pair| pair[0].key != pair[1].key),
        "duplicate Private Reader deployment object path"
    );
    Ok(pwa_objects)
}

fn load_current_pwa_shell_objects() -> Result<Vec<RawEntry>> {
    let web_root = std::env::var_os(PWA_WEB_ROOT_ENV)
        .map(PathBuf::from)
        .context("PRIVATE_READER_WEB_ROOT must point to the Private Reader web directory")?;
    load_pwa_shell_objects(&web_root)
}

/// Repack a verified immutable snapshot with the current PWA deployment
/// objects. This mode never opens the source for writes and refuses any
/// destination that aliases or is nested under the source archive.
fn repack_snapshot_with_pwa(
    source_path: &Path,
    output_path: &Path,
    max_shard_bytes: u64,
    mut pwa_entries: Vec<RawEntry>,
) -> Result<Snapshot> {
    let source_path = source_path
        .canonicalize()
        .with_context(|| format!("resolve source snapshot {}", source_path.display()))?;
    let output_candidate = canonicalize_future_path(output_path)?;
    ensure!(
        source_path != output_candidate,
        "snapshot source and output must be different paths"
    );
    match std::fs::symlink_metadata(output_path) {
        Ok(_) => anyhow::bail!("snapshot output already exists: {}", output_path.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("inspect snapshot output path"),
    }
    ensure!(
        !output_candidate.starts_with(&source_path),
        "snapshot output must be outside the source archive"
    );

    let source = Snapshot::open(&source_path)?;
    source.verify_all_shards()?;
    pwa_entries.sort_by(|left, right| left.key.cmp(&right.key));
    ensure!(
        pwa_entries
            .windows(2)
            .all(|pair| pair[0].key != pair[1].key),
        "duplicate Private Reader deployment object path"
    );
    for (_, route) in PWA_SHELL_OBJECTS {
        ensure!(
            pwa_entries
                .iter()
                .any(|entry| entry.key == route.as_bytes()),
            "PWA deployment is missing required shell object {route}"
        );
    }

    let pwa_keys = pwa_entries
        .iter()
        .map(|entry| entry.key.clone())
        .collect::<BTreeSet<_>>();
    for row in source.raw_rows(MapId::Objects) {
        let row = row?;
        ensure!(
            !pwa_keys.contains(&row.key),
            "PWA object path {} already exists in source snapshot",
            String::from_utf8_lossy(&row.key)
        );
    }

    let expected_pwa_entries = pwa_entries.clone();
    let mut builder = SnapshotBuilder::with_max_shard_bytes(output_path, max_shard_bytes)?;
    for map in MapId::ALL {
        if map == MapId::Objects {
            builder.add_map_for_random_reads(
                map,
                merge_object_entries(
                    source.raw_rows(MapId::Objects),
                    pwa_entries.clone().into_iter().map(Ok),
                ),
            )?;
        } else {
            builder.add_map_for_random_reads(map, source.raw_rows(map))?;
        }
    }
    builder.finish()?;

    let output = Snapshot::open(output_path)?;
    output.verify_all_shards()?;
    verify_repacked_snapshot(&source, &output, &expected_pwa_entries)?;
    Ok(output)
}

/// Replace only the PWA-owned deployment objects in an immutable snapshot.
/// This mode leaves every Reader/backend object outside the exact PWA route
/// set byte-for-byte unchanged.
fn refresh_snapshot_shell_with_pwa(
    source_path: &Path,
    output_path: &Path,
    max_shard_bytes: u64,
    mut shell_entries: Vec<RawEntry>,
) -> Result<Snapshot> {
    let source_path = source_path
        .canonicalize()
        .with_context(|| format!("resolve source snapshot {}", source_path.display()))?;
    let output_candidate = canonicalize_future_path(output_path)?;
    ensure!(
        source_path != output_candidate,
        "snapshot source and output must be different paths"
    );
    match std::fs::symlink_metadata(output_path) {
        Ok(_) => anyhow::bail!("snapshot output already exists: {}", output_path.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("inspect snapshot output path"),
    }
    ensure!(
        !output_candidate.starts_with(&source_path),
        "snapshot output must be outside the source archive"
    );

    let source = Snapshot::open(&source_path)?;
    source.verify_all_shards()?;
    shell_entries.sort_by(|left, right| left.key.cmp(&right.key));
    let expected_shell_keys = PWA_SHELL_OBJECTS
        .iter()
        .map(|(_, route)| route.as_bytes().to_vec())
        .collect::<BTreeSet<_>>();
    let supplied_shell_keys = shell_entries
        .iter()
        .map(|entry| entry.key.clone())
        .collect::<BTreeSet<_>>();
    ensure!(
        shell_entries
            .iter()
            .all(|entry| is_pwa_shell_path(&entry.key)),
        "PWA shell refresh object path is outside the managed shell routes"
    );
    ensure!(
        supplied_shell_keys == expected_shell_keys
            && supplied_shell_keys.len() == shell_entries.len(),
        "PWA shell refresh must supply the exact allowlisted shell object set"
    );

    let source_object_count = snapshot_map_count(&source, MapId::Objects)?;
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
    let mut builder = SnapshotBuilder::with_max_shard_bytes(output_path, max_shard_bytes)?;
    for map in MapId::ALL {
        if map == MapId::Objects {
            let retained_source_objects = source.raw_rows(MapId::Objects).filter(|row| match row {
                Ok(entry) => !is_pwa_shell_path(&entry.key),
                Err(_) => true,
            });
            builder.add_map_for_random_reads(
                map,
                merge_object_entries(
                    retained_source_objects,
                    shell_entries.clone().into_iter().map(Ok),
                ),
            )?;
        } else {
            builder.add_map_for_random_reads(map, source.raw_rows(map))?;
        }
    }
    builder.finish()?;

    let output = Snapshot::open(output_path)?;
    output.verify_all_shards()?;
    verify_shell_refreshed_snapshot(
        &source,
        &output,
        &expected_shell_entries,
        expected_object_count,
    )?;
    Ok(output)
}

fn is_pwa_shell_path(key: &[u8]) -> bool {
    let Ok(path) = std::str::from_utf8(key) else {
        return false;
    };
    PWA_SHELL_OBJECTS.iter().any(|(_, route)| *route == path)
}

fn is_reader_shell_path(key: &[u8]) -> bool {
    std::str::from_utf8(key).is_ok_and(|path| path.starts_with("/reader/"))
}

fn refresh_snapshot_with_pwa(
    source_path: &Path,
    output_path: &Path,
    max_shard_bytes: u64,
    mut pwa_entries: Vec<RawEntry>,
) -> Result<Snapshot> {
    let source_path = source_path
        .canonicalize()
        .with_context(|| format!("resolve source snapshot {}", source_path.display()))?;
    let output_candidate = canonicalize_future_path(output_path)?;
    ensure!(
        source_path != output_candidate,
        "snapshot source and output must be different paths"
    );
    match std::fs::symlink_metadata(output_path) {
        Ok(_) => anyhow::bail!("snapshot output already exists: {}", output_path.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("inspect snapshot output path"),
    }
    ensure!(
        !output_candidate.starts_with(&source_path),
        "snapshot output must be outside the source archive"
    );

    let source = Snapshot::open(&source_path)?;
    source.verify_all_shards()?;
    pwa_entries.sort_by(|left, right| left.key.cmp(&right.key));
    ensure!(
        pwa_entries
            .windows(2)
            .all(|pair| pair[0].key != pair[1].key),
        "duplicate Private Reader deployment object path"
    );
    for entry in &pwa_entries {
        ensure!(
            is_pwa_deployment_path(&entry.key),
            "PWA refresh object path {} is outside the managed deployment routes",
            String::from_utf8_lossy(&entry.key)
        );
    }
    for (_, route) in PWA_SHELL_OBJECTS {
        ensure!(
            pwa_entries
                .iter()
                .any(|entry| entry.key == route.as_bytes()),
            "PWA deployment is missing required shell object {route}"
        );
    }

    let source_object_count = snapshot_map_count(&source, MapId::Objects)?;
    let mut removed_pwa_count = 0_u64;
    for row in source.raw_rows(MapId::Objects) {
        if is_pwa_deployment_path(&row?.key) {
            removed_pwa_count = removed_pwa_count
                .checked_add(1)
                .context("PWA refresh source object count overflow")?;
        }
    }
    let retained_object_count = source_object_count
        .checked_sub(removed_pwa_count)
        .context("PWA refresh removed more objects than the source contains")?;
    let expected_object_count = retained_object_count
        .checked_add(pwa_entries.len() as u64)
        .context("PWA refresh output object count overflow")?;

    let expected_pwa_entries = pwa_entries.clone();
    let mut builder = SnapshotBuilder::with_max_shard_bytes(output_path, max_shard_bytes)?;
    for map in MapId::ALL {
        if map == MapId::Objects {
            let retained_source_objects = source.raw_rows(MapId::Objects).filter(|row| match row {
                Ok(entry) => !is_pwa_deployment_path(&entry.key),
                Err(_) => true,
            });
            builder.add_map_for_random_reads(
                map,
                merge_object_entries(
                    retained_source_objects,
                    pwa_entries.clone().into_iter().map(Ok),
                ),
            )?;
        } else {
            builder.add_map_for_random_reads(map, source.raw_rows(map))?;
        }
    }
    builder.finish()?;

    let output = Snapshot::open(output_path)?;
    output.verify_all_shards()?;
    verify_refreshed_snapshot(
        &source,
        &output,
        &expected_pwa_entries,
        expected_object_count,
    )?;
    Ok(output)
}

fn is_pwa_deployment_path(key: &[u8]) -> bool {
    let Ok(path) = std::str::from_utf8(key) else {
        return false;
    };
    if PWA_SHELL_OBJECTS.iter().any(|(_, route)| *route == path)
        || matches!(
            path,
            "/reader-data/private-reader-config.json" | "/reader-data/library-pins.json"
        )
    {
        return true;
    }

    let Some(key) = path
        .strip_prefix("/reader-data/library/")
        .and_then(|path| path.strip_suffix(".json"))
    else {
        return false;
    };
    key.len() == 24
        && key
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn verify_shell_refreshed_snapshot(
    source: &Snapshot,
    output: &Snapshot,
    shell_entries: &[RawEntry],
    expected_object_count: u64,
) -> Result<()> {
    for map in MapId::ALL {
        let output_count = snapshot_map_count(output, map)?;
        if map == MapId::Objects {
            ensure!(
                output_count == expected_object_count,
                "refreshed object count differs from retained source plus current PWA shell"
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
            let source_count = snapshot_map_count(source, map)?;
            ensure!(
                output_count == source_count,
                "refreshed {} row count differs from source",
                map.name()
            );
            verify_map_rows_equal(source, output, map)?;
        }
    }

    let expected_shell_keys = shell_entries
        .iter()
        .map(|entry| entry.key.clone())
        .collect::<BTreeSet<_>>();
    let mut actual_shell_keys = BTreeSet::new();
    for row in output.raw_rows(MapId::Objects) {
        let row = row?;
        if is_pwa_shell_path(&row.key) {
            actual_shell_keys.insert(row.key);
        }
    }
    ensure!(
        actual_shell_keys == expected_shell_keys,
        "refreshed snapshot contains stale or missing PWA shell objects"
    );
    for entry in shell_entries {
        let path =
            std::str::from_utf8(&entry.key).context("PWA shell object path is not valid UTF-8")?;
        let (size, bytes) = output
            .object(path)?
            .with_context(|| format!("refreshed snapshot is missing PWA shell object {path}"))?;
        ensure!(
            usize::try_from(entry.order).ok() == Some(size) && bytes == entry.payload,
            "refreshed snapshot PWA shell object differs from source asset {path}"
        );
    }
    Ok(())
}

fn verify_refreshed_snapshot(
    source: &Snapshot,
    output: &Snapshot,
    pwa_entries: &[RawEntry],
    expected_object_count: u64,
) -> Result<()> {
    for map in MapId::ALL {
        let output_count = snapshot_map_count(output, map)?;
        if map == MapId::Objects {
            ensure!(
                output_count == expected_object_count,
                "refreshed object count differs from retained source plus current PWA objects"
            );
            verify_entry_streams_equal(
                source.raw_rows(map).filter(|row| match row {
                    Ok(entry) => !is_pwa_deployment_path(&entry.key),
                    Err(_) => true,
                }),
                output.raw_rows(map).filter(|row| match row {
                    Ok(entry) => !is_pwa_deployment_path(&entry.key),
                    Err(_) => true,
                }),
                map,
            )?;
        } else {
            let source_count = snapshot_map_count(source, map)?;
            ensure!(
                output_count == source_count,
                "refreshed {} row count differs from source",
                map.name()
            );
            verify_map_rows_equal(source, output, map)?;
        }
    }

    let expected_pwa_keys = pwa_entries
        .iter()
        .map(|entry| entry.key.clone())
        .collect::<BTreeSet<_>>();
    let mut actual_managed_keys = BTreeSet::new();
    for row in output.raw_rows(MapId::Objects) {
        let row = row?;
        if is_pwa_deployment_path(&row.key) {
            actual_managed_keys.insert(row.key.clone());
        }
    }
    ensure!(
        actual_managed_keys == expected_pwa_keys,
        "refreshed snapshot contains stale or missing PWA deployment objects"
    );

    for entry in pwa_entries {
        let path = std::str::from_utf8(&entry.key)
            .context("PWA deployment object path is not valid UTF-8")?;
        let (size, bytes) = output
            .object(path)?
            .with_context(|| format!("refreshed snapshot is missing PWA object {path}"))?;
        ensure!(
            usize::try_from(entry.order).ok() == Some(size) && bytes == entry.payload,
            "refreshed snapshot PWA object differs from source asset {path}"
        );
    }
    Ok(())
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

fn verify_repacked_snapshot(
    source: &Snapshot,
    output: &Snapshot,
    pwa_entries: &[RawEntry],
) -> Result<()> {
    for map in MapId::ALL {
        let source_count = snapshot_map_count(source, map)?;
        let output_count = snapshot_map_count(output, map)?;
        if map == MapId::Objects {
            let expected_count = source_count
                .checked_add(pwa_entries.len() as u64)
                .context("repacked object count overflow")?;
            ensure!(
                output_count == expected_count,
                "repacked object count differs from source plus PWA deployment objects"
            );
            verify_source_rows_preserved(source, output, map)?;
        } else {
            ensure!(
                output_count == source_count,
                "repacked {} row count differs from source",
                map.name()
            );
            verify_map_rows_equal(source, output, map)?;
        }
    }

    for entry in pwa_entries {
        let path = std::str::from_utf8(&entry.key)
            .context("PWA deployment object path is not valid UTF-8")?;
        let (size, bytes) = output
            .object(path)?
            .with_context(|| format!("repacked snapshot is missing PWA object {path}"))?;
        ensure!(
            usize::try_from(entry.order).ok() == Some(size) && bytes == entry.payload,
            "repacked snapshot PWA object differs from source asset {path}"
        );
    }
    for (_, route) in PWA_SHELL_OBJECTS {
        ensure!(
            output.object(route)?.is_some(),
            "repacked snapshot is missing PWA shell object {route}"
        );
    }
    Ok(())
}

fn snapshot_map_count(snapshot: &Snapshot, map: MapId) -> Result<u64> {
    snapshot
        .table_counts()
        .into_iter()
        .find_map(|(name, count)| (name == map.name()).then_some(count))
        .with_context(|| format!("snapshot is missing map {}", map.name()))
}

fn verify_map_rows_equal(source: &Snapshot, output: &Snapshot, map: MapId) -> Result<()> {
    verify_entry_streams_equal(source.raw_rows(map), output.raw_rows(map), map)
}

fn verify_entry_streams_equal(
    mut source_rows: impl Iterator<Item = Result<RawEntry>>,
    mut output_rows: impl Iterator<Item = Result<RawEntry>>,
    map: MapId,
) -> Result<()> {
    loop {
        match (
            source_rows.next().transpose()?,
            output_rows.next().transpose()?,
        ) {
            (None, None) => return Ok(()),
            (Some(source), Some(output)) => ensure!(
                raw_entries_equal(&source, &output),
                "repacked {} row differs from source",
                map.name()
            ),
            _ => anyhow::bail!(
                "repacked {} row stream length differs from source",
                map.name()
            ),
        }
    }
}

fn verify_source_rows_preserved(source: &Snapshot, output: &Snapshot, map: MapId) -> Result<()> {
    let mut output_rows = output.raw_rows(map);
    let mut next_output = output_rows.next().transpose()?;
    for source_row in source.raw_rows(map) {
        let source_row = source_row?;
        loop {
            let output_row = next_output
                .as_ref()
                .with_context(|| format!("repacked {} map ended before source rows", map.name()))?;
            match raw_entry_order(output_row, &source_row) {
                std::cmp::Ordering::Less => next_output = output_rows.next().transpose()?,
                std::cmp::Ordering::Equal => {
                    ensure!(
                        raw_entries_equal(output_row, &source_row),
                        "repacked {} row content differs from source",
                        map.name()
                    );
                    next_output = output_rows.next().transpose()?;
                    break;
                }
                std::cmp::Ordering::Greater => {
                    anyhow::bail!("repacked {} map omitted a source row", map.name())
                }
            }
        }
    }
    Ok(())
}

fn raw_entry_order(left: &RawEntry, right: &RawEntry) -> std::cmp::Ordering {
    left.key
        .cmp(&right.key)
        .then_with(|| left.order.cmp(&right.order))
        .then_with(|| left.suffix.cmp(&right.suffix))
}

fn raw_entries_equal(left: &RawEntry, right: &RawEntry) -> bool {
    left.key == right.key
        && left.order == right.order
        && left.suffix == right.suffix
        && left.payload == right.payload
}

/// Export every table from one Turso read transaction. The first metadata
/// query establishes the read snapshot; all subsequent table cursors are
/// bound to that same transaction until the completed snapshot is committed.
async fn export_consistent_snapshot<F>(
    connection: &mut Connection,
    output: &std::path::Path,
    max_shard_bytes: u64,
    after_catalog_read: F,
) -> Result<()>
where
    F: Future<Output = Result<()>>,
{
    export_consistent_snapshot_with_optional_pwa(
        connection,
        output,
        max_shard_bytes,
        None,
        after_catalog_read,
    )
    .await
}

async fn export_consistent_snapshot_with_pwa<F>(
    connection: &mut Connection,
    output: &Path,
    max_shard_bytes: u64,
    pwa: PwaObjects,
    after_catalog_read: F,
) -> Result<()>
where
    F: Future<Output = Result<()>>,
{
    export_consistent_snapshot_with_optional_pwa(
        connection,
        output,
        max_shard_bytes,
        Some(pwa),
        after_catalog_read,
    )
    .await
}

async fn export_consistent_snapshot_with_optional_pwa<F>(
    connection: &mut Connection,
    output: &Path,
    max_shard_bytes: u64,
    pwa: Option<PwaObjects>,
    after_catalog_read: F,
) -> Result<()>
where
    F: Future<Output = Result<()>>,
{
    let transaction = connection
        .transaction()
        .await
        .context("begin consistent source read transaction")?;
    let result = export_from_transaction(
        &transaction,
        output,
        max_shard_bytes,
        pwa,
        after_catalog_read,
    )
    .await;
    match result {
        Ok(()) => transaction
            .commit()
            .await
            .context("finish consistent source read transaction"),
        Err(error) => match transaction.rollback().await {
            Ok(()) => Err(error),
            Err(rollback_error) => Err(error.context(format!(
                "export failed and read transaction rollback also failed: {rollback_error}"
            ))),
        },
    }
}

async fn export_from_transaction<F>(
    connection: &Connection,
    output: &Path,
    max_shard_bytes: u64,
    pwa: Option<PwaObjects>,
    after_catalog_read: F,
) -> Result<()>
where
    F: Future<Output = Result<()>>,
{
    let mut rows = connection.query("PRAGMA user_version", ()).await?;
    let user_version = rows
        .next()
        .await?
        .context("source database has no user_version result")?
        .get::<i64>(0)?;
    ensure!(
        user_version == 1,
        "unsupported Reader snapshot database version"
    );
    let mut rows = connection
        .query(
            "SELECT count(*) FROM objects WHERE path='/api/catalog.json'",
            (),
        )
        .await?;
    let catalog_count = rows
        .next()
        .await?
        .context("catalog check returned no result")?
        .get::<i64>(0)?;
    ensure!(
        catalog_count == 1,
        "snapshot is missing the Reader catalog object"
    );
    if let Some(pwa) = &pwa {
        validate_pwa_catalog(connection, &pwa.catalog_sha256).await?;
    }
    // Tests use this seam to let a second connection commit after the
    // exporter has established its read snapshot and before table streaming.
    after_catalog_read.await?;

    let mut builder = SnapshotBuilder::with_max_shard_bytes(output, max_shard_bytes)?;
    export_objects(connection, &mut builder, pwa).await?;
    export_aliases(connection, &mut builder).await?;
    export_book_index(connection, &mut builder).await?;
    export_edition_by_title(connection, &mut builder).await?;
    export_edition_by_id(connection, &mut builder).await?;
    export_native_metadata(connection, &mut builder).await?;
    export_links(connection, &mut builder).await?;
    export_proof_groups(connection, &mut builder).await?;
    export_proof_buckets(connection, &mut builder).await?;
    builder.finish()?;
    Ok(())
}

async fn validate_pwa_catalog(connection: &Connection, expected_sha256: &str) -> Result<()> {
    let mut rows = connection
        .query(
            "SELECT bytes,gzip FROM objects WHERE path='/library-data.js'",
            (),
        )
        .await?;
    let row = rows
        .next()
        .await?
        .context("snapshot is missing the PWA catalog object")?;
    let size = row.get::<i64>(0)?;
    let gzip = row.get::<Vec<u8>>(1)?;
    ensure!(
        rows.next().await?.is_none(),
        "snapshot has duplicate PWA catalog objects"
    );
    ensure!(
        (0..=MAX_PWA_CATALOG_BYTES as i64).contains(&size),
        "PWA catalog exceeds its response size limit"
    );
    let catalog = decode_gzip_limited(&gzip, MAX_PWA_CATALOG_BYTES)
        .context("inflate PWA catalog for pin verification")?;
    ensure!(
        catalog.len() as i64 == size,
        "PWA catalog object length differs"
    );
    ensure!(
        reader_snapshot::pack::sha256_hex(&catalog) == expected_sha256,
        "PWA catalog digest differs from Private Reader pin manifest"
    );
    Ok(())
}

fn decode_gzip_limited(input: &[u8], max_bytes: u64) -> Result<Vec<u8>> {
    use std::process::Stdio;

    let mut child = Command::new("gzip")
        .args(["-d", "-c"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("start gzip decoder")?;
    let stdin = child.stdin.take().context("gzip decoder has no stdin")?;
    let input = input.to_vec();
    let writer = std::thread::spawn(move || {
        let mut stdin = stdin;
        stdin.write_all(&input)
    });
    let stdout = child.stdout.take().context("gzip decoder has no stdout")?;
    let mut output = Vec::new();
    stdout
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut output)?;
    let too_large = output.len() as u64 > max_bytes;
    if too_large {
        let _ = child.kill();
    }
    let status = child.wait().context("wait for gzip decoder")?;
    let input_result = writer
        .join()
        .map_err(|_| anyhow::anyhow!("gzip input writer task panicked"))?;
    ensure!(
        !too_large,
        "inflated object exceeds its response size limit"
    );
    input_result.context("write compressed object to gzip decoder")?;
    ensure!(status.success(), "gzip decoder rejected object bytes");
    Ok(output)
}

struct ReadOnlyDatabase {
    // Keep the handle alive for the lifetime of the connection and its rows.
    _database: Database,
    connection: Connection,
}

async fn open_read_only_database(path: &std::path::Path) -> Result<ReadOnlyDatabase> {
    let absolute = path
        .canonicalize()
        .context("resolve source database path")?;
    ensure!(absolute.is_file(), "source database is not a regular file");
    let path = absolute
        .to_str()
        .context("database path is not valid UTF-8")?;
    let database = Builder::new_local(path)
        .read_only(true)
        .build()
        .await
        .context("open source database read-only with Turso")?;
    let connection = database.connect().context("connect to source database")?;
    // The database-level read-only flag prevents writes through the VFS. Keep
    // this SQL guard too so a future connection change cannot enable mutation.
    connection
        .execute("PRAGMA query_only=1", ())
        .await
        .context("enable query-only mode")?;
    Ok(ReadOnlyDatabase {
        _database: database,
        connection,
    })
}

struct PwaObjects {
    entries: Vec<RawEntry>,
    catalog_sha256: String,
}

impl PwaObjects {
    fn load(assets_root: &Path) -> Result<Self> {
        let assets_root = assets_root
            .canonicalize()
            .context("resolve Private Reader assets directory")?;
        ensure!(
            assets_root.is_dir(),
            "Private Reader assets root is not a directory"
        );
        let pins_path = assets_root.join("library-pins.json");
        ensure_regular_file(&pins_path, "Private Reader pin manifest")?;
        let pins = read_limited_file(
            &pins_path,
            MAX_PWA_JSON_BYTES,
            "Private Reader pin manifest",
        )?;
        let parsed_pins = parse_metadata_pins(&pins)?;
        let metadata_pins = parsed_pins.metadata;
        let pin_digest = reader_snapshot::pack::sha256_hex(&pins);
        let config =
            format!("{{\"schema\":1,\"library_pins_sha256\":\"{pin_digest}\"}}\n").into_bytes();

        let library_root = assets_root.join("library");
        let library_metadata = std::fs::symlink_metadata(&library_root)
            .context("read Private Reader metadata directory")?;
        ensure!(
            library_metadata.file_type().is_dir(),
            "Private Reader metadata root is not a regular directory"
        );

        let temporary = PrivateTempDir::new()?;
        let staged_reader_data = temporary.path.join("reader-data");
        let staged_library = staged_reader_data.join("library");
        create_private_dir(&staged_reader_data)?;
        create_private_dir(&staged_library)?;
        write_private_file(
            &staged_reader_data.join("private-reader-config.json"),
            &config,
        )?;
        write_private_file(&staged_reader_data.join("library-pins.json"), &pins)?;

        let mut total_metadata_bytes = 0_u64;
        for (key, expected_digest) in &metadata_pins {
            let source = library_root.join(format!("{key}.json"));
            ensure_regular_file(&source, "Private Reader work metadata")?;
            let source_bytes = read_limited_file(
                &source,
                MAX_PWA_METADATA_BYTES,
                "Private Reader work metadata",
            )?;
            let actual_digest = reader_snapshot::pack::sha256_hex(&source_bytes);
            ensure!(
                actual_digest == *expected_digest,
                "Private Reader metadata digest differs from pin for {key}"
            );
            total_metadata_bytes = total_metadata_bytes
                .checked_add(source_bytes.len() as u64)
                .context("Private Reader metadata size overflow")?;
            write_private_file(&staged_library.join(format!("{key}.json")), &source_bytes)?;
        }

        let output = Command::new("gzip")
            .args(["-n", "-k", "-r"])
            .arg(&staged_reader_data)
            .output()
            .context("run gzip to package Private Reader deployment objects")?;
        ensure!(
            output.status.success(),
            "gzip could not package Private Reader deployment objects: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );

        let mut entries = Vec::with_capacity(metadata_pins.len() + 2);
        for (route, path, size) in [
            (
                "/reader-data/private-reader-config.json",
                staged_reader_data.join("private-reader-config.json"),
                config.len() as u64,
            ),
            (
                "/reader-data/library-pins.json",
                staged_reader_data.join("library-pins.json"),
                pins.len() as u64,
            ),
        ] {
            entries.push(RawEntry::new(
                route,
                i64::try_from(size).context("PWA deployment object exceeds snapshot size range")?,
                [],
                std::fs::read(path.with_extension("json.gz"))?,
            ));
        }
        for (key, _) in metadata_pins {
            let source = staged_library.join(format!("{key}.json"));
            let size = std::fs::metadata(&source)?.len();
            ensure!(
                size <= MAX_PWA_METADATA_BYTES,
                "metadata exceeds PWA response limit"
            );
            entries.push(RawEntry::new(
                format!("/reader-data/library/{key}.json"),
                i64::try_from(size).context("PWA metadata exceeds snapshot size range")?,
                [],
                std::fs::read(source.with_extension("json.gz"))?,
            ));
        }
        entries.sort_by(|left, right| left.key.cmp(&right.key));
        ensure!(
            total_metadata_bytes <= i64::MAX as u64,
            "Private Reader metadata total exceeds supported size"
        );
        Ok(Self {
            entries,
            catalog_sha256: parsed_pins.catalog_sha256,
        })
    }
}

fn load_pwa_shell_objects(web_root: &Path) -> Result<Vec<RawEntry>> {
    ensure_real_directory(web_root, "Private Reader web root")?;
    for directory in ["fonts", "icons", "layout-wasm"] {
        ensure_real_directory(
            &web_root.join(directory),
            "Private Reader web asset directory",
        )?;
    }

    let mut entries = Vec::with_capacity(PWA_SHELL_OBJECTS.len());
    for (relative, route) in PWA_SHELL_OBJECTS {
        let source = web_root.join(relative);
        ensure_regular_file(&source, "Private Reader shell asset")?;
        let bytes = read_limited_file(
            &source,
            MAX_PWA_WEB_FILE_BYTES,
            "Private Reader shell asset",
        )?;
        let gzip = gzip_bytes(&bytes, route)?;
        entries.push(RawEntry::new(
            route,
            i64::try_from(bytes.len())
                .context("Private Reader shell asset exceeds snapshot size range")?,
            [],
            gzip,
        ));
    }
    entries.sort_by(|left, right| left.key.cmp(&right.key));
    Ok(entries)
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
    let stdin = child
        .stdin
        .take()
        .context("gzip encoder has no stdin for Private Reader shell asset")?;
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

struct PrivateTempDir {
    path: PathBuf,
}

impl PrivateTempDir {
    fn new() -> Result<Self> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        for _ in 0..32 {
            let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "reader-pwa-assets-{}-{sequence}",
                std::process::id()
            ));
            match std::fs::create_dir(&path) {
                Ok(()) => {
                    set_private_permissions(&path, true)?;
                    return Ok(Self { path });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error).context("create private PWA staging directory"),
            }
        }
        anyhow::bail!("could not allocate a private PWA staging directory")
    }
}

impl Drop for PrivateTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn create_private_dir(path: &Path) -> Result<()> {
    std::fs::create_dir(path).with_context(|| format!("create {}", path.display()))?;
    set_private_permissions(path, true)
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("create private staging file {}", path.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn set_private_permissions(path: &Path, directory: bool) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            path,
            std::fs::Permissions::from_mode(if directory { 0o700 } else { 0o600 }),
        )?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, directory);
    }
    Ok(())
}

fn ensure_regular_file(path: &Path, label: &str) -> Result<()> {
    let metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("read {label} metadata at {}", path.display()))?;
    ensure!(
        metadata.file_type().is_file(),
        "{label} is not a regular non-symlink file: {}",
        path.display()
    );
    Ok(())
}

fn read_limited_file(path: &Path, limit: u64, label: &str) -> Result<Vec<u8>> {
    let metadata = std::fs::metadata(path).with_context(|| format!("read {label} metadata"))?;
    ensure!(metadata.len() <= limit, "{label} exceeds its size limit");
    let bytes = std::fs::read(path).with_context(|| format!("read {label}"))?;
    ensure!(
        bytes.len() as u64 <= limit,
        "{label} exceeds its size limit"
    );
    Ok(bytes)
}

struct ParsedMetadataPins {
    metadata: BTreeMap<String, String>,
    catalog_sha256: String,
}

fn parse_metadata_pins(bytes: &[u8]) -> Result<ParsedMetadataPins> {
    let source = std::str::from_utf8(bytes).context("Private Reader pin manifest is not UTF-8")?;
    let mut json = JsonCursor::new(source);
    json.space();
    json.expect(b'{')?;
    let mut schema = None;
    let mut works_found = false;
    let mut metadata = BTreeMap::new();
    let mut catalog_sha256 = None;
    json.space();
    if !json.take(b'}')? {
        loop {
            let name = json.string()?;
            json.space();
            json.expect(b':')?;
            match name.as_str() {
                "schema" => {
                    ensure!(schema.is_none(), "duplicate pin manifest schema field");
                    schema = Some(json.integer()?);
                }
                "works" => {
                    ensure!(!works_found, "duplicate pin manifest works field");
                    works_found = true;
                    json.parse_work_array(&mut metadata)?;
                }
                "catalog_sha256" => {
                    ensure!(catalog_sha256.is_none(), "duplicate catalog digest field");
                    catalog_sha256 = Some(json.string()?);
                }
                _ => json.skip_value(0)?,
            }
            json.space();
            if json.take(b'}')? {
                break;
            }
            json.expect(b',')?;
            json.space();
        }
    }
    json.finish()?;
    ensure!(schema == Some(1), "unsupported Private Reader pin schema");
    ensure!(
        works_found,
        "Private Reader pin manifest has no works array"
    );
    let catalog_sha256 =
        catalog_sha256.context("Private Reader pin manifest has no catalog digest")?;
    ensure!(
        is_lower_hex(&catalog_sha256, 64),
        "invalid Private Reader catalog digest"
    );
    Ok(ParsedMetadataPins {
        metadata,
        catalog_sha256,
    })
}

fn insert_metadata_pin(
    metadata: &mut BTreeMap<String, String>,
    key: String,
    digest: String,
) -> Result<()> {
    ensure!(
        is_lower_hex(&key, 24),
        "invalid Private Reader metadata key"
    );
    ensure!(
        is_lower_hex(&digest, 64),
        "invalid Private Reader metadata digest for {key}"
    );
    if let Some(previous) = metadata.insert(key.clone(), digest.clone()) {
        ensure!(
            previous == digest,
            "conflicting Private Reader metadata pins for {key}"
        );
    }
    Ok(())
}

fn is_lower_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

struct JsonCursor<'a> {
    source: &'a str,
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> JsonCursor<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            bytes: source.as_bytes(),
            offset: 0,
        }
    }

    fn space(&mut self) {
        while self
            .bytes
            .get(self.offset)
            .is_some_and(u8::is_ascii_whitespace)
        {
            self.offset += 1;
        }
    }

    fn take(&mut self, expected: u8) -> Result<bool> {
        self.space();
        if self.bytes.get(self.offset) == Some(&expected) {
            self.offset += 1;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn expect(&mut self, expected: u8) -> Result<()> {
        ensure!(
            self.take(expected)?,
            "invalid Private Reader pin manifest JSON"
        );
        Ok(())
    }

    fn string(&mut self) -> Result<String> {
        self.space();
        self.expect(b'"')?;
        let mut value = String::new();
        loop {
            let byte = *self
                .bytes
                .get(self.offset)
                .context("unterminated JSON string in pin manifest")?;
            self.offset += 1;
            match byte {
                b'"' => return Ok(value),
                b'\\' => {
                    let escape = *self
                        .bytes
                        .get(self.offset)
                        .context("unterminated JSON escape in pin manifest")?;
                    self.offset += 1;
                    match escape {
                        b'"' => value.push('"'),
                        b'\\' => value.push('\\'),
                        b'/' => value.push('/'),
                        b'b' => value.push('\u{0008}'),
                        b'f' => value.push('\u{000c}'),
                        b'n' => value.push('\n'),
                        b'r' => value.push('\r'),
                        b't' => value.push('\t'),
                        b'u' => {
                            let first = self.hex4()?;
                            let scalar = if (0xd800..=0xdbff).contains(&first) {
                                ensure!(
                                    self.bytes.get(self.offset..self.offset + 2) == Some(b"\\u"),
                                    "invalid JSON surrogate pair in pin manifest"
                                );
                                self.offset += 2;
                                let second = self.hex4()?;
                                ensure!(
                                    (0xdc00..=0xdfff).contains(&second),
                                    "invalid JSON surrogate pair in pin manifest"
                                );
                                0x10000
                                    + (((first - 0xd800) as u32) << 10)
                                    + (second - 0xdc00) as u32
                            } else {
                                ensure!(
                                    !(0xdc00..=0xdfff).contains(&first),
                                    "unpaired JSON surrogate in pin manifest"
                                );
                                first as u32
                            };
                            value.push(
                                char::from_u32(scalar).context("invalid JSON unicode escape")?,
                            );
                        }
                        _ => anyhow::bail!("invalid JSON escape in pin manifest"),
                    }
                }
                0..=0x1f => anyhow::bail!("unescaped control byte in pin manifest JSON string"),
                0x20..=0x7f => value.push(byte as char),
                _ => {
                    let tail = self
                        .source
                        .get(self.offset - 1..)
                        .context("invalid UTF-8 boundary in pin manifest")?;
                    let character = tail
                        .chars()
                        .next()
                        .context("invalid UTF-8 in pin manifest")?;
                    self.offset += character.len_utf8() - 1;
                    value.push(character);
                }
            }
        }
    }

    fn hex4(&mut self) -> Result<u16> {
        let mut value = 0_u16;
        for _ in 0..4 {
            let digit = *self
                .bytes
                .get(self.offset)
                .context("short JSON unicode escape in pin manifest")?;
            self.offset += 1;
            value = value
                .checked_mul(16)
                .and_then(|value| match digit {
                    b'0'..=b'9' => value.checked_add((digit - b'0') as u16),
                    b'a'..=b'f' => value.checked_add((digit - b'a' + 10) as u16),
                    b'A'..=b'F' => value.checked_add((digit - b'A' + 10) as u16),
                    _ => None,
                })
                .context("invalid JSON unicode escape in pin manifest")?;
        }
        Ok(value)
    }

    fn integer(&mut self) -> Result<i64> {
        let token = self.number_token()?;
        ensure!(
            !token.contains(['.', 'e', 'E']),
            "pin manifest schema must be an integer"
        );
        token.parse::<i64>().context("invalid pin manifest schema")
    }

    fn number_token(&mut self) -> Result<&'a str> {
        self.space();
        let start = self.offset;
        if self.bytes.get(self.offset) == Some(&b'-') {
            self.offset += 1;
        }
        match self.bytes.get(self.offset) {
            Some(b'0') => self.offset += 1,
            Some(b'1'..=b'9') => {
                self.offset += 1;
                while self.bytes.get(self.offset).is_some_and(u8::is_ascii_digit) {
                    self.offset += 1;
                }
            }
            _ => anyhow::bail!("invalid number in pin manifest JSON"),
        }
        if self.bytes.get(self.offset) == Some(&b'.') {
            self.offset += 1;
            ensure!(
                self.bytes.get(self.offset).is_some_and(u8::is_ascii_digit),
                "invalid number in pin manifest JSON"
            );
            while self.bytes.get(self.offset).is_some_and(u8::is_ascii_digit) {
                self.offset += 1;
            }
        }
        if self
            .bytes
            .get(self.offset)
            .is_some_and(|byte| matches!(byte, b'e' | b'E'))
        {
            self.offset += 1;
            if self
                .bytes
                .get(self.offset)
                .is_some_and(|byte| matches!(byte, b'+' | b'-'))
            {
                self.offset += 1;
            }
            ensure!(
                self.bytes.get(self.offset).is_some_and(u8::is_ascii_digit),
                "invalid number in pin manifest JSON"
            );
            while self.bytes.get(self.offset).is_some_and(u8::is_ascii_digit) {
                self.offset += 1;
            }
        }
        self.source
            .get(start..self.offset)
            .context("invalid number boundary in pin manifest JSON")
    }

    fn parse_work_array(&mut self, metadata: &mut BTreeMap<String, String>) -> Result<()> {
        self.expect(b'[')?;
        if self.take(b']')? {
            return Ok(());
        }
        loop {
            self.parse_work_object(metadata)?;
            if self.take(b']')? {
                return Ok(());
            }
            self.expect(b',')?;
        }
    }

    fn parse_work_object(&mut self, metadata: &mut BTreeMap<String, String>) -> Result<()> {
        self.expect(b'{')?;
        let mut key = None;
        let mut digest = None;
        let mut editions_seen = false;
        if !self.take(b'}')? {
            loop {
                let name = self.string()?;
                self.expect(b':')?;
                match name.as_str() {
                    "key" => {
                        ensure!(key.is_none(), "duplicate metadata key field");
                        key = Some(self.string()?);
                    }
                    "sha256" => {
                        ensure!(digest.is_none(), "duplicate metadata digest field");
                        digest = Some(self.string()?);
                    }
                    "editions" => {
                        ensure!(!editions_seen, "duplicate work editions field");
                        editions_seen = true;
                        self.skip_value(0)?;
                    }
                    _ => self.skip_value(0)?,
                }
                if self.take(b'}')? {
                    break;
                }
                self.expect(b',')?;
            }
        }
        insert_metadata_pin(
            metadata,
            key.context("Private Reader pin has no metadata key")?,
            digest.context("Private Reader pin has no metadata digest")?,
        )
    }

    fn skip_value(&mut self, depth: usize) -> Result<()> {
        ensure!(depth <= 64, "Private Reader pin JSON nesting is too deep");
        self.space();
        match self.bytes.get(self.offset).copied() {
            Some(b'"') => {
                self.string()?;
            }
            Some(b'{') => {
                self.offset += 1;
                if self.take(b'}')? {
                    return Ok(());
                }
                loop {
                    self.string()?;
                    self.expect(b':')?;
                    self.skip_value(depth + 1)?;
                    if self.take(b'}')? {
                        return Ok(());
                    }
                    self.expect(b',')?;
                }
            }
            Some(b'[') => {
                self.offset += 1;
                if self.take(b']')? {
                    return Ok(());
                }
                loop {
                    self.skip_value(depth + 1)?;
                    if self.take(b']')? {
                        return Ok(());
                    }
                    self.expect(b',')?;
                }
            }
            Some(b't') => self.literal(b"true")?,
            Some(b'f') => self.literal(b"false")?,
            Some(b'n') => self.literal(b"null")?,
            Some(b'-' | b'0'..=b'9') => {
                self.number_token()?;
            }
            _ => anyhow::bail!("invalid JSON value in Private Reader pin manifest"),
        }
        Ok(())
    }

    fn literal(&mut self, literal: &[u8]) -> Result<()> {
        ensure!(
            self.bytes.get(self.offset..self.offset + literal.len()) == Some(literal),
            "invalid JSON literal in Private Reader pin manifest"
        );
        self.offset += literal.len();
        Ok(())
    }

    fn finish(&mut self) -> Result<()> {
        self.space();
        ensure!(
            self.offset == self.bytes.len(),
            "trailing bytes in Private Reader pin manifest"
        );
        Ok(())
    }
}

async fn add_mapped<C>(
    builder: &mut SnapshotBuilder,
    map: MapId,
    mut rows: Rows,
    mut convert: C,
) -> Result<()>
where
    C: FnMut(Row) -> Result<RawEntry> + Send + 'static,
{
    // SnapshotBuilder is deliberately synchronous and consumes one row at a
    // time. Drain Turso's asynchronous cursor into a small channel so this
    // bridge stays bounded even for a multi-gigabyte library database.
    let (send, receive) = std::sync::mpsc::sync_channel::<std::result::Result<Row, String>>(2);
    let reader = tokio::spawn(async move {
        loop {
            match rows.next().await {
                Ok(Some(row)) => {
                    if send.send(Ok(row)).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    let _ = send.send(Err(error.to_string()));
                    break;
                }
            }
        }
    });
    let result = tokio::task::block_in_place(|| {
        builder.add_map_for_random_reads(
            map,
            receive.into_iter().map(|row| {
                let row = row.map_err(anyhow::Error::msg)?;
                convert(row)
            }),
        )
    });
    reader.await.context("Turso row reader task failed")?;
    result
}

async fn export_objects(
    connection: &Connection,
    builder: &mut SnapshotBuilder,
    pwa: Option<PwaObjects>,
) -> Result<()> {
    let rows = connection
        .query(
            "SELECT path,bytes,gzip FROM objects ORDER BY path COLLATE BINARY",
            (),
        )
        .await?;
    add_objects(
        builder,
        rows,
        pwa.map_or_else(Vec::new, |objects| objects.entries),
    )
    .await
}

async fn add_objects(
    builder: &mut SnapshotBuilder,
    mut rows: Rows,
    pwa_entries: Vec<RawEntry>,
) -> Result<()> {
    let (send, receive) = std::sync::mpsc::sync_channel::<std::result::Result<Row, String>>(2);
    let reader = tokio::spawn(async move {
        loop {
            match rows.next().await {
                Ok(Some(row)) => {
                    if send.send(Ok(row)).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    let _ = send.send(Err(error.to_string()));
                    break;
                }
            }
        }
    });
    let database_entries = receive.into_iter().map(|row| {
        let row = row.map_err(anyhow::Error::msg)?;
        let path = row.get::<String>(0)?;
        let bytes = row.get::<i64>(1)?;
        let gzip = row.get::<Vec<u8>>(2)?;
        ensure!(bytes >= 0, "object has a negative uncompressed size");
        Ok(RawEntry::new(path.as_bytes(), bytes, [], gzip))
    });
    let pwa_entries = pwa_entries.into_iter().map(Ok);
    let result = tokio::task::block_in_place(|| {
        builder.add_map_for_random_reads(
            MapId::Objects,
            merge_object_entries(database_entries, pwa_entries),
        )
    });
    reader.await.context("Turso object reader task failed")?;
    result
}

fn merge_object_entries(
    database: impl Iterator<Item = Result<RawEntry>>,
    pwa: impl Iterator<Item = Result<RawEntry>>,
) -> impl Iterator<Item = Result<RawEntry>> {
    let mut database = database.peekable();
    let mut pwa = pwa.peekable();
    std::iter::from_fn(move || {
        if matches!(database.peek(), Some(Err(_))) {
            return database.next();
        }
        if matches!(pwa.peek(), Some(Err(_))) {
            return pwa.next();
        }
        let ordering = match (database.peek(), pwa.peek()) {
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (Some(_), None) => std::cmp::Ordering::Less,
            (Some(Ok(database)), Some(Ok(pwa))) => database.key.cmp(&pwa.key),
            (None, None) => return None,
            _ => unreachable!("iterator errors were returned above"),
        };
        match ordering {
            std::cmp::Ordering::Less => database.next(),
            std::cmp::Ordering::Greater => pwa.next(),
            std::cmp::Ordering::Equal => {
                let path = database
                    .peek()
                    .and_then(|entry| entry.as_ref().ok())
                    .map(|entry| String::from_utf8_lossy(&entry.key).into_owned())
                    .unwrap_or_default();
                Some(Err(anyhow::anyhow!(
                    "duplicate snapshot object path {path}"
                )))
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_PATH: AtomicU64 = AtomicU64::new(1);

    fn test_path(label: &str) -> PathBuf {
        let id = NEXT_PATH.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "reader-snapshot-exporter-{label}-{}-{id}",
            std::process::id()
        ))
    }

    fn sidecar_path(path: &std::path::Path, suffix: &str) -> PathBuf {
        let mut path = path.as_os_str().to_owned();
        path.push(suffix);
        PathBuf::from(path)
    }

    fn read_optional_file(path: &std::path::Path) -> Result<Option<Vec<u8>>> {
        match std::fs::read(path) {
            Ok(contents) => Ok(Some(contents)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn gunzip_for_test(bytes: &[u8]) -> Result<Vec<u8>> {
        use std::process::Stdio;

        let mut child = Command::new("gzip")
            .args(["-d", "-c"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("start gzip test decoder")?;
        child
            .stdin
            .take()
            .context("gzip test decoder has no stdin")?
            .write_all(bytes)?;
        let output = child.wait_with_output()?;
        ensure!(
            output.status.success(),
            "gzip test decoder failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(output.stdout)
    }

    fn write_shell_fixture(root: &Path) -> Result<()> {
        for (relative, _) in PWA_SHELL_OBJECTS {
            let path = root.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, format!("asset:{relative}"))?;
        }
        Ok(())
    }

    #[test]
    fn pwa_shell_packages_only_the_exact_allowlisted_files() -> Result<()> {
        let root = test_path("pwa-shell-allowlist");
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        write_shell_fixture(&root)?;
        std::fs::write(root.join("icons/orange.svg"), b"excluded")?;

        let entries = load_pwa_shell_objects(&root)?;
        assert_eq!(PWA_SHELL_OBJECTS.len(), 17);
        assert_eq!(entries.len(), PWA_SHELL_OBJECTS.len());
        for (relative, route) in PWA_SHELL_OBJECTS {
            let entry = entries
                .iter()
                .find(|entry| entry.key == route.as_bytes())
                .with_context(|| format!("missing shell snapshot object {route}"))?;
            assert_eq!(
                gunzip_for_test(&entry.payload)?.as_slice(),
                format!("asset:{relative}").as_bytes()
            );
        }
        assert!(entries
            .iter()
            .all(|entry| entry.key.as_slice() != &b"/reader/icons/orange.svg"[..]));
        Ok(())
    }

    #[test]
    fn pwa_shell_requires_every_allowlisted_regular_file() -> Result<()> {
        let root = test_path("pwa-shell-missing");
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        write_shell_fixture(&root)?;
        std::fs::remove_file(root.join("app.js"))?;
        assert!(load_pwa_shell_objects(&root).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn pwa_shell_rejects_symlinked_assets() -> Result<()> {
        let root = test_path("pwa-shell-symlink");
        let outside = test_path("pwa-shell-symlink-target");
        struct Cleanup(PathBuf, PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
                let _ = std::fs::remove_file(&self.1);
            }
        }
        let _cleanup = Cleanup(root.clone(), outside.clone());
        write_shell_fixture(&root)?;
        std::fs::write(&outside, b"outside")?;
        std::fs::remove_file(root.join("app.js"))?;
        std::os::unix::fs::symlink(&outside, root.join("app.js"))?;
        assert!(load_pwa_shell_objects(&root).is_err());
        Ok(())
    }

    #[test]
    fn pwa_shell_and_reader_data_round_trip_through_snapshot_objects() -> Result<()> {
        let root = test_path("pwa-shell-data-round-trip");
        let output = test_path("pwa-shell-data-snapshot");
        struct Cleanup(PathBuf, PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
                let _ = std::fs::remove_dir_all(&self.1);
            }
        }
        let _cleanup = Cleanup(root.clone(), output.clone());
        write_shell_fixture(&root)?;
        let mut entries = load_pwa_shell_objects(&root)?;
        let data = br#"{"schema":1}"#;
        entries.push(RawEntry::new(
            "/reader-data/private-reader-config.json",
            data.len() as i64,
            [],
            gzip_bytes(data, "test reader data")?,
        ));
        entries.sort_by(|left, right| left.key.cmp(&right.key));

        let mut builder = SnapshotBuilder::with_max_shard_bytes(&output, DEFAULT_MAX_SHARD_BYTES)?;
        builder.add_map(MapId::Objects, entries.into_iter().map(Ok))?;
        for map in MapId::ALL {
            if map != MapId::Objects {
                builder.add_map(map, std::iter::empty::<Result<RawEntry>>())?;
            }
        }
        builder.finish()?;

        let snapshot = Snapshot::open(&output)?;
        let shell = reader_snapshot::api::read(&snapshot, "/reader/")?;
        assert_eq!(shell.code, 200);
        assert_eq!(shell.content_type, "text/html; charset=utf-8");
        assert_eq!(shell.body.as_slice(), b"asset:index.html");
        let reader_data =
            reader_snapshot::api::read(&snapshot, "/reader-data/private-reader-config.json")?;
        assert_eq!(reader_data.code, 200);
        assert_eq!(reader_data.content_type, "application/json");
        assert_eq!(reader_data.body.as_slice(), data);
        let layout_wasm =
            reader_snapshot::api::read(&snapshot, "/reader/layout-wasm/reader_layout_wasm.wasm")?;
        assert_eq!(layout_wasm.code, 200);
        assert_eq!(layout_wasm.content_type, "application/wasm");
        assert_eq!(
            layout_wasm.body.as_slice(),
            b"asset:layout-wasm/reader_layout_wasm.wasm"
        );
        snapshot.verify_all_shards()?;
        Ok(())
    }

    #[test]
    fn pwa_deployment_objects_match_exact_pins_and_work_metadata() -> Result<()> {
        let root = test_path("pwa-assets");
        let library = root.join("library");
        std::fs::create_dir_all(&library)?;
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());

        let work_key = "0123456789abcdef01234567";
        let edition_key = "fedcba9876543210fedcba98";
        let work = br#"{"title":"Fixture work","sections":[],"versions":[]}"#;
        let edition = br#"{"title":"Fixture work","edition_id":"fedcba9876543210fedcba98","sections":[],"versions":[]}"#;
        std::fs::write(library.join(format!("{work_key}.json")), work)?;
        std::fs::write(library.join(format!("{edition_key}.json")), edition)?;
        let pins = format!(
            r#"{{"schema":1,"catalog_sha256":"{}","works":[{{"title":"Fixture \"work\" 🕎","categories":["Fixture"],"editions":[{{"key":"{edition_key}","sha256":"{}","other":{{"nested":[true,null,3]}}}}],"key":"{work_key}","sha256":"{}"}}]}}"#,
            "0".repeat(64),
            reader_snapshot::pack::sha256_hex(edition),
            reader_snapshot::pack::sha256_hex(work),
        )
        .into_bytes();
        std::fs::write(root.join("library-pins.json"), &pins)?;

        let objects = PwaObjects::load(&root)?;
        assert_eq!(objects.entries.len(), 3);
        let object = |path: &str| {
            objects
                .entries
                .iter()
                .find(|entry| entry.key == path.as_bytes())
                .with_context(|| format!("missing PWA snapshot object {path}"))
        };
        assert_eq!(
            gunzip_for_test(&object("/reader-data/private-reader-config.json")?.payload)?,
            format!(
                "{{\"schema\":1,\"library_pins_sha256\":\"{}\"}}\n",
                reader_snapshot::pack::sha256_hex(&pins)
            )
            .as_bytes()
        );
        assert_eq!(
            gunzip_for_test(&object("/reader-data/library-pins.json")?.payload)?,
            pins
        );
        assert_eq!(
            gunzip_for_test(&object(&format!("/reader-data/library/{work_key}.json"))?.payload)?,
            work
        );
        let edition_route = format!("/reader-data/library/{edition_key}.json");
        assert!(objects
            .entries
            .iter()
            .all(|entry| entry.key.as_slice() != edition_route.as_bytes()));

        let database_entries = ["/api/catalog.json", "/library-data.js"]
            .into_iter()
            .map(|path| Ok(RawEntry::new(path, 1, [], vec![1])));
        let merged = merge_object_entries(database_entries, objects.entries.into_iter().map(Ok))
            .collect::<Result<Vec<_>>>()?;
        assert!(merged.windows(2).all(|pair| pair[0].key < pair[1].key));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn read_only_open_does_not_change_source_database() -> Result<()> {
        let path = test_path("read-only");
        let path_string = path.to_str().context("test path is not UTF-8")?;
        let database = Builder::new_local(path_string).build().await?;
        let connection = database.connect()?;
        connection
            .execute("CREATE TABLE sample (value TEXT NOT NULL)", ())
            .await?;
        connection
            .execute("INSERT INTO sample VALUES ('unchanged')", ())
            .await?;
        drop(connection);
        drop(database);

        let before = std::fs::read(&path)?;
        let sidecars = ["-journal", "-wal", "-shm"].map(|suffix| sidecar_path(&path, suffix));
        let sidecars_before = sidecars
            .iter()
            .map(|sidecar| read_optional_file(sidecar))
            .collect::<Result<Vec<_>>>()?;
        let source = open_read_only_database(&path).await?;
        let mut rows = source
            .connection
            .query("SELECT value FROM sample", ())
            .await?;
        let value = rows
            .next()
            .await?
            .context("fixture row missing")?
            .get::<String>(0)?;
        assert_eq!(value, "unchanged");
        assert!(
            source
                .connection
                .execute("CREATE TABLE forbidden (value INTEGER)", ())
                .await
                .is_err(),
            "Turso accepted a write through the read-only exporter connection"
        );
        drop(rows);
        drop(source);
        assert_eq!(std::fs::read(&path)?, before);
        let sidecars_after = sidecars
            .iter()
            .map(|sidecar| read_optional_file(sidecar))
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(
            sidecars_after, sidecars_before,
            "read-only exporter changed a SQLite sidecar"
        );
        std::fs::remove_file(path)?;
        for sidecar in sidecars {
            if sidecar.exists() {
                std::fs::remove_file(sidecar)?;
            }
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ordered_turso_cursor_streams_into_snapshot_without_reordering() -> Result<()> {
        let database = Builder::new_local(":memory:").build().await?;
        let connection = database.connect()?;
        connection
            .execute(
                "CREATE TABLE alias (name TEXT NOT NULL, title TEXT NOT NULL)",
                (),
            )
            .await?;
        connection
            .execute("INSERT INTO alias VALUES ('z', 'last'), ('a', 'first')", ())
            .await?;
        let rows = connection
            .query(
                "SELECT name,title FROM alias ORDER BY name COLLATE BINARY",
                (),
            )
            .await?;

        let output = test_path("ordered");
        let mut builder = SnapshotBuilder::with_max_shard_bytes(&output, DEFAULT_MAX_SHARD_BYTES)?;
        add_mapped(&mut builder, MapId::Alias, rows, |row| {
            let name = row.get::<String>(0)?;
            let title = row.get::<String>(1)?;
            Ok(RawEntry::new(name.as_bytes(), 0, [], title.into_bytes()))
        })
        .await?;
        for map in MapId::ALL {
            if map != MapId::Alias {
                builder.add_map(map, std::iter::empty::<Result<RawEntry>>())?;
            }
        }
        builder.finish()?;

        let snapshot = Snapshot::open(&output)?;
        let rows = snapshot
            .raw_rows(MapId::Alias)
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].key, b"a");
        assert_eq!(rows[0].payload, b"first");
        assert_eq!(rows[1].key, b"z");
        assert_eq!(rows[1].payload, b"last");
        snapshot.verify_all_shards()?;
        std::fs::remove_dir_all(output)?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exporter_read_transaction_pins_one_generation_across_tables() -> Result<()> {
        let path = test_path("consistent-snapshot");
        let path_string = path.to_str().context("test path is not UTF-8")?;
        let database = Builder::new_local(path_string).build().await?;
        let setup = database.connect()?;
        // MVCC lets the writer commit a new generation while the exporter
        // holds its older, deferred read snapshot open.
        let mut journal_mode = setup.query("PRAGMA journal_mode='mvcc'", ()).await?;
        let mode = journal_mode
            .next()
            .await?
            .context("journal mode did not return a row")?
            .get::<String>(0)?;
        ensure!(
            mode.eq_ignore_ascii_case("mvcc"),
            "MVCC mode is required for test"
        );
        drop(journal_mode);
        setup.execute("PRAGMA user_version=1", ()).await?;
        for ddl in [
            "CREATE TABLE objects (path TEXT NOT NULL, bytes INTEGER NOT NULL, gzip BLOB NOT NULL)",
            "CREATE TABLE alias (name TEXT NOT NULL, title TEXT NOT NULL)",
            "CREATE TABLE book_index (title TEXT NOT NULL, fields BLOB NOT NULL)",
            "CREATE TABLE edition (title TEXT NOT NULL, id INTEGER NOT NULL, fields BLOB NOT NULL, chapter BLOB NOT NULL)",
            "CREATE TABLE native_metadata (ref TEXT NOT NULL, sha256 TEXT NOT NULL, provider BLOB NOT NULL, payload TEXT NOT NULL)",
            "CREATE TABLE link (anchor TEXT NOT NULL, row INTEGER NOT NULL, other TEXT NOT NULL, kind TEXT NOT NULL)",
            "CREATE TABLE proof_group (key TEXT NOT NULL, rank INTEGER NOT NULL, release TEXT NOT NULL, prefix INTEGER NOT NULL, fields BLOB NOT NULL)",
            "CREATE TABLE proof_bucket (key TEXT NOT NULL, rank INTEGER NOT NULL, prefix TEXT NOT NULL, gzip BLOB NOT NULL)",
        ] {
            setup.execute(ddl, ()).await?;
        }
        setup
            .execute(
                "INSERT INTO objects(path,bytes,gzip) VALUES \
                 ('/api/catalog.json',1,x'01'), ('/generation.json',1,x'01')",
                (),
            )
            .await?;
        setup
            .execute(
                "INSERT INTO alias(name,title) VALUES ('generation','1')",
                (),
            )
            .await?;

        let mut source = open_read_only_database(&path).await?;
        let mut publisher = database.connect()?;
        let after_catalog_read = async move {
            let update = publisher.transaction().await?;
            update
                .execute(
                    "UPDATE objects SET gzip=x'02' WHERE path='/generation.json'",
                    (),
                )
                .await?;
            update
                .execute("UPDATE alias SET title='2' WHERE name='generation'", ())
                .await?;
            update.commit().await?;
            Ok::<(), anyhow::Error>(())
        };
        drop(setup);

        let output = test_path("consistent-snapshot-output");
        export_consistent_snapshot(
            &mut source.connection,
            &output,
            DEFAULT_MAX_SHARD_BYTES,
            after_catalog_read,
        )
        .await?;

        let snapshot = Snapshot::open(&output)?;
        snapshot.verify_all_shards()?;
        let objects = snapshot
            .raw_rows(MapId::Objects)
            .collect::<Result<Vec<_>>>()?;
        let generation_object = objects
            .iter()
            .find(|row| row.key == b"/generation.json")
            .context("generation object missing from exported snapshot")?;
        assert_eq!(
            generation_object.payload,
            [1],
            "object rows must come from the generation pinned by the catalog read"
        );
        let aliases = snapshot
            .raw_rows(MapId::Alias)
            .collect::<Result<Vec<_>>>()?;
        let generation_alias = aliases
            .iter()
            .find(|row| row.key == b"generation")
            .context("generation alias missing from exported snapshot")?;
        assert_eq!(
            generation_alias.payload, b"1",
            "later table reads must remain on the generation pinned by the catalog read"
        );

        let mut current = database.connect()?;
        let mut current_rows = current
            .query("SELECT gzip FROM objects WHERE path='/generation.json'", ())
            .await?;
        assert_eq!(
            current_rows
                .next()
                .await?
                .context("writer-updated object missing from source")?
                .get::<Vec<u8>>(0)?,
            [2],
            "the test writer must have committed generation 2"
        );

        drop(current_rows);
        drop(current);
        drop(source);
        drop(database);
        std::fs::remove_dir_all(output)?;
        let _ = std::fs::remove_file(&path);
        for suffix in ["-journal", "-wal", "-shm"] {
            let _ = std::fs::remove_file(sidecar_path(&path, suffix));
        }
        Ok(())
    }

    fn build_repack_source(path: &Path) -> Result<()> {
        let mut builder = SnapshotBuilder::with_max_shard_bytes(path, DEFAULT_MAX_SHARD_BYTES)?;
        let objects = [
            RawEntry::new("/api/catalog.json", 1, [], vec![1]),
            RawEntry::new("/library-data.js", 2, [], vec![2]),
        ];
        builder.add_map(MapId::Objects, objects.into_iter().map(Ok))?;
        for map in MapId::ALL {
            if map != MapId::Objects {
                builder.add_map(
                    map,
                    std::iter::once(Ok(RawEntry::new(
                        format!("fixture-{}", map.name()),
                        0,
                        [],
                        vec![map as u8],
                    ))),
                )?;
            }
        }
        builder.finish()
    }

    fn test_pwa_entries(version: &str, metadata_keys: &[&str]) -> Vec<RawEntry> {
        let mut entries = PWA_SHELL_OBJECTS
            .iter()
            .map(|(_, route)| {
                let body = format!("{version}:{route}");
                RawEntry::new(*route, body.len() as i64, [], body.into_bytes())
            })
            .collect::<Vec<_>>();
        for (route, body) in [
            (
                "/reader-data/private-reader-config.json",
                format!("{version}:config"),
            ),
            ("/reader-data/library-pins.json", format!("{version}:pins")),
        ] {
            entries.push(RawEntry::new(
                route,
                body.len() as i64,
                [],
                body.into_bytes(),
            ));
        }
        for key in metadata_keys {
            let route = format!("/reader-data/library/{key}.json");
            let body = format!("{version}:{key}");
            entries.push(RawEntry::new(
                route,
                body.len() as i64,
                [],
                body.into_bytes(),
            ));
        }
        entries.sort_by(|left, right| left.key.cmp(&right.key));
        entries
    }

    fn build_snapshot_with_objects(path: &Path, mut objects: Vec<RawEntry>) -> Result<()> {
        objects.sort_by(|left, right| left.key.cmp(&right.key));
        let mut builder = SnapshotBuilder::with_max_shard_bytes(path, DEFAULT_MAX_SHARD_BYTES)?;
        builder.add_map(MapId::Objects, objects.into_iter().map(Ok))?;
        for map in MapId::ALL {
            if map != MapId::Objects {
                builder.add_map(
                    map,
                    std::iter::once(Ok(RawEntry::new(
                        format!("fixture-{}", map.name()),
                        0,
                        [],
                        vec![map as u8],
                    ))),
                )?;
            }
        }
        builder.finish()
    }

    #[test]
    fn snapshot_repack_preserves_maps_and_adds_all_shell_objects() -> Result<()> {
        let root = test_path("repack-preserves-maps");
        let source_path = root.join("source");
        let output_path = root.join("output");
        let web_root = root.join("web");
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        std::fs::create_dir_all(&root)?;
        write_shell_fixture(&web_root)?;
        build_repack_source(&source_path)?;
        let source_manifest_before = std::fs::read(source_path.join("manifest.bin"))?;
        let additions = load_pwa_shell_objects(&web_root)?;

        let source = Snapshot::open(&source_path)?;
        let original_counts = source.table_counts();
        let output = repack_snapshot_with_pwa(
            &source_path,
            &output_path,
            DEFAULT_MAX_SHARD_BYTES,
            additions,
        )?;

        output.verify_all_shards()?;
        assert_eq!(
            std::fs::read(source_path.join("manifest.bin"))?,
            source_manifest_before,
            "repacking must leave the source manifest unchanged"
        );
        for map in MapId::ALL {
            let source_count = original_counts
                .iter()
                .find_map(|(name, count)| (*name == map.name()).then_some(*count))
                .context("source map count missing")?;
            let output_count = snapshot_map_count(&output, map)?;
            if map == MapId::Objects {
                assert_eq!(output_count, source_count + PWA_SHELL_OBJECTS.len() as u64);
                assert!(source.object("/reader/index.html")?.is_none());
            } else {
                assert_eq!(output_count, source_count);
                verify_map_rows_equal(&source, &output, map)?;
            }
        }
        for (relative, route) in PWA_SHELL_OBJECTS {
            let (size, gzip) = output
                .object(route)?
                .with_context(|| format!("missing repacked shell object {route}"))?;
            let body = gunzip_for_test(&gzip)?;
            let expected = format!("asset:{relative}");
            assert_eq!(size, expected.len());
            assert_eq!(body, expected.as_bytes());
        }
        Ok(())
    }

    #[test]
    fn snapshot_refresh_replaces_managed_objects_and_preserves_other_objects() -> Result<()> {
        let root = test_path("refresh-replaces-managed-pwa");
        let source_path = root.join("source");
        let output_path = root.join("output");
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        std::fs::create_dir_all(&root)?;

        let obsolete_key = "0123456789abcdef01234567";
        let current_key = "fedcba9876543210fedcba98";
        let old_pwa = test_pwa_entries("old", &[obsolete_key]);
        let current_pwa = test_pwa_entries("current", &[current_key]);
        let near_match_paths = [
            "/reader/index.html.bak",
            "/reader-data/library-pins.json.bak",
            "/reader-data/library/0123456789abcdef0123456g.json",
            "/reader-data/library/0123456789abcdef01234567.JSON",
        ];
        let unrelated = near_match_paths
            .iter()
            .map(|path| RawEntry::new(*path, 8, [], path.as_bytes().to_vec()))
            .chain([
                RawEntry::new("/api/catalog.json", 6, [], b"catalog".to_vec()),
                RawEntry::new("/library-data.js", 7, [], b"library".to_vec()),
            ])
            .collect::<Vec<_>>();
        let mut source_objects = old_pwa.clone();
        source_objects.extend(unrelated.clone());
        build_snapshot_with_objects(&source_path, source_objects)?;
        let source = Snapshot::open(&source_path)?;
        let source_manifest_before = std::fs::read(source_path.join("manifest.bin"))?;
        let source_object_count = snapshot_map_count(&source, MapId::Objects)?;
        let removed_pwa_count = old_pwa.len() as u64;

        let output = refresh_snapshot_with_pwa(
            &source_path,
            &output_path,
            DEFAULT_MAX_SHARD_BYTES,
            current_pwa.clone(),
        )?;

        assert_eq!(
            std::fs::read(source_path.join("manifest.bin"))?,
            source_manifest_before,
            "refreshing must leave the source snapshot unchanged"
        );
        assert_eq!(
            snapshot_map_count(&output, MapId::Objects)?,
            source_object_count - removed_pwa_count + current_pwa.len() as u64
        );
        for object in unrelated {
            let path = std::str::from_utf8(&object.key)?;
            assert_eq!(
                source.object(path)?,
                output.object(path)?,
                "unrelated object {path} must be preserved exactly"
            );
        }
        for object in &current_pwa {
            let path = std::str::from_utf8(&object.key)?;
            assert_eq!(
                output.object(path)?,
                Some((object.order as usize, object.payload.clone())),
                "current PWA object {path} must replace any older value"
            );
        }
        assert!(output
            .object(&format!("/reader-data/library/{obsolete_key}.json"))?
            .is_none());
        assert!(output
            .object(&format!("/reader-data/library/{current_key}.json"))?
            .is_some());
        for map in MapId::ALL {
            if map != MapId::Objects {
                verify_map_rows_equal(&source, &output, map)?;
            }
        }
        Ok(())
    }

    #[test]
    fn snapshot_shell_refresh_preserves_private_reader_data_and_replaces_only_shell() -> Result<()>
    {
        let root = test_path("refresh-pwa-shell-only");
        let source_path = root.join("source");
        let output_path = root.join("output");
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        std::fs::create_dir_all(&root)?;

        let existing_key = "0123456789abcdef01234567";
        let unexpected_new_key = "fedcba9876543210fedcba98";
        let old_pwa = test_pwa_entries("old", &[existing_key]);
        let current_pwa = test_pwa_entries("current", &[unexpected_new_key]);
        let shell_entries = current_pwa
            .iter()
            .filter(|entry| is_pwa_shell_path(&entry.key))
            .cloned()
            .collect::<Vec<_>>();
        let unrelated = RawEntry::new("/api/catalog.json", 7, [], b"catalog".to_vec());
        let mut source_objects = old_pwa.clone();
        source_objects.push(unrelated.clone());
        build_snapshot_with_objects(&source_path, source_objects)?;

        let source = Snapshot::open(&source_path)?;
        let source_manifest_before = std::fs::read(source_path.join("manifest.bin"))?;
        let source_object_count = snapshot_map_count(&source, MapId::Objects)?;
        let output = refresh_snapshot_shell_with_pwa(
            &source_path,
            &output_path,
            DEFAULT_MAX_SHARD_BYTES,
            shell_entries.clone(),
        )?;

        assert_eq!(
            std::fs::read(source_path.join("manifest.bin"))?,
            source_manifest_before,
            "shell refresh must leave the source snapshot unchanged"
        );
        assert_eq!(
            snapshot_map_count(&output, MapId::Objects)?,
            source_object_count,
            "a shell refresh changes no private Reader data object count"
        );
        for object in old_pwa
            .iter()
            .filter(|object| !is_pwa_shell_path(&object.key))
            .chain(std::iter::once(&unrelated))
        {
            let path = std::str::from_utf8(&object.key)?;
            assert_eq!(
                source.object(path)?,
                output.object(path)?,
                "non-shell object {path} must remain byte-identical"
            );
        }
        for object in &shell_entries {
            let path = std::str::from_utf8(&object.key)?;
            assert_eq!(
                output.object(path)?,
                Some((object.order as usize, object.payload.clone())),
                "new PWA shell object {path} must replace its prior value"
            );
        }
        assert!(output
            .object(&format!("/reader-data/library/{existing_key}.json"))?
            .is_some());
        assert!(output
            .object(&format!("/reader-data/library/{unexpected_new_key}.json"))?
            .is_none());
        for map in MapId::ALL {
            if map != MapId::Objects {
                verify_map_rows_equal(&source, &output, map)?;
            }
        }
        Ok(())
    }

    #[test]
    fn snapshot_shell_refresh_adds_layout_wasm_and_install_icon_to_v15_shell() -> Result<()> {
        let root = test_path("refresh-pwa-shell-v15-to-v16");
        let source_path = root.join("source");
        let output_path = root.join("output");
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        std::fs::create_dir_all(&root)?;

        const LAYOUT_WASM_ROUTE: &str = "/reader/layout-wasm/reader_layout_wasm.wasm";
        const INSTALL_ICON_ROUTE: &str = "/reader/icons/reader-native-512.png";
        let existing_key = "0123456789abcdef01234567";
        let old_pwa = test_pwa_entries("v15", &[existing_key]);
        let current_pwa = test_pwa_entries("v16", &[existing_key]);
        let old_shell = old_pwa
            .iter()
            .filter(|entry| {
                is_pwa_shell_path(&entry.key)
                    && entry.key.as_slice() != LAYOUT_WASM_ROUTE.as_bytes()
                    && entry.key.as_slice() != INSTALL_ICON_ROUTE.as_bytes()
            })
            .cloned()
            .collect::<Vec<_>>();
        let current_shell = current_pwa
            .iter()
            .filter(|entry| is_pwa_shell_path(&entry.key))
            .cloned()
            .collect::<Vec<_>>();
        let retained = old_pwa
            .iter()
            .filter(|entry| !is_pwa_shell_path(&entry.key))
            .cloned()
            .chain(std::iter::once(RawEntry::new(
                "/api/catalog.json",
                7,
                [],
                b"catalog".to_vec(),
            )))
            .collect::<Vec<_>>();
        assert_eq!(old_shell.len(), 15);
        assert_eq!(current_shell.len(), 17);

        let mut source_objects = old_shell.clone();
        source_objects.extend(retained.iter().cloned());
        build_snapshot_with_objects(&source_path, source_objects)?;

        let source = Snapshot::open(&source_path)?;
        assert!(source.object(LAYOUT_WASM_ROUTE)?.is_none());
        assert!(source.object(INSTALL_ICON_ROUTE)?.is_none());
        let source_manifest_before = std::fs::read(source_path.join("manifest.bin"))?;
        let source_object_count = snapshot_map_count(&source, MapId::Objects)?;
        let output = refresh_snapshot_shell_with_pwa(
            &source_path,
            &output_path,
            DEFAULT_MAX_SHARD_BYTES,
            current_shell.clone(),
        )?;

        assert_eq!(
            std::fs::read(source_path.join("manifest.bin"))?,
            source_manifest_before,
            "shell refresh must leave the old source snapshot unchanged"
        );
        assert_eq!(
            snapshot_map_count(&output, MapId::Objects)?,
            source_object_count + 2,
            "adding the layout WASM and install icon must add exactly two shell objects"
        );
        for object in retained {
            let path = std::str::from_utf8(&object.key)?;
            assert_eq!(source.object(path)?, output.object(path)?);
        }
        for object in &current_shell {
            let path = std::str::from_utf8(&object.key)?;
            assert_eq!(
                output.object(path)?,
                Some((object.order as usize, object.payload.clone())),
                "current shell object {path} must replace or add its source value"
            );
        }
        let output_shell_keys = output
            .raw_rows(MapId::Objects)
            .filter_map(|row| match row {
                Ok(entry) if is_reader_shell_path(&entry.key) => Some(Ok(entry.key)),
                Ok(_) => None,
                Err(error) => Some(Err(error)),
            })
            .collect::<Result<BTreeSet<_>>>()?;
        let expected_shell_keys = current_shell
            .iter()
            .map(|entry| entry.key.clone())
            .collect::<BTreeSet<_>>();
        assert_eq!(output_shell_keys, expected_shell_keys);
        assert!(output.object(LAYOUT_WASM_ROUTE)?.is_some());
        assert!(output.object(INSTALL_ICON_ROUTE)?.is_some());
        for map in MapId::ALL {
            if map != MapId::Objects {
                verify_map_rows_equal(&source, &output, map)?;
            }
        }
        Ok(())
    }

    #[test]
    fn snapshot_shell_refresh_rejects_unmanaged_reader_shell_paths() -> Result<()> {
        let root = test_path("refresh-pwa-shell-rejects-unmanaged-path");
        let source_path = root.join("source");
        let output_path = root.join("output");
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        std::fs::create_dir_all(&root)?;

        let pwa = test_pwa_entries("source", &[]);
        let shell_entries = pwa
            .iter()
            .filter(|entry| is_pwa_shell_path(&entry.key))
            .cloned()
            .collect::<Vec<_>>();
        let mut source_objects = pwa;
        source_objects.push(RawEntry::new(
            "/reader/unmanaged.js",
            8,
            [],
            b"unmanaged".to_vec(),
        ));
        build_snapshot_with_objects(&source_path, source_objects)?;

        let error = refresh_snapshot_shell_with_pwa(
            &source_path,
            &output_path,
            DEFAULT_MAX_SHARD_BYTES,
            shell_entries,
        )
        .err()
        .context("shell refresh must reject paths outside its exact allowlist")?;
        assert!(error
            .to_string()
            .contains("unmanaged Reader shell object path"));
        assert!(!output_path.exists());
        Ok(())
    }

    #[test]
    fn snapshot_refresh_rejects_similarly_named_or_out_of_scope_pwa_paths() -> Result<()> {
        let root = test_path("refresh-rejects-out-of-scope");
        let source_path = root.join("source");
        let output_path = root.join("output");
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        std::fs::create_dir_all(&root)?;
        build_repack_source(&source_path)?;

        let mut additions = test_pwa_entries("current", &[]);
        let outside_route = "/reader-data/library-pins.json.bak";
        additions.push(RawEntry::new(outside_route, 3, [], b"bad".to_vec()));
        assert!(!is_pwa_deployment_path(outside_route.as_bytes()));
        assert!(!is_pwa_deployment_path(
            b"/reader-data/library/0123456789abcdef0123456g.json"
        ));
        assert!(is_pwa_deployment_path(
            b"/reader-data/library/0123456789abcdef01234567.json"
        ));
        assert!(is_pwa_deployment_path(b"/reader/fonts/ezra-sil.ttf"));

        let error = match refresh_snapshot_with_pwa(
            &source_path,
            &output_path,
            DEFAULT_MAX_SHARD_BYTES,
            additions,
        ) {
            Err(error) => error,
            Ok(_) => anyhow::bail!("similarly named non-owned path was accepted as PWA input"),
        };
        assert!(error
            .to_string()
            .contains("outside the managed deployment routes"));
        assert!(
            !output_path.exists(),
            "rejected refresh must not create output"
        );
        Ok(())
    }

    #[test]
    fn snapshot_repack_refuses_same_or_existing_output_paths() -> Result<()> {
        let root = test_path("repack-refuses-overwrite");
        let source_path = root.join("source");
        let web_root = root.join("web");
        let existing_output = root.join("existing-output");
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        std::fs::create_dir_all(&root)?;
        write_shell_fixture(&web_root)?;
        build_repack_source(&source_path)?;
        let additions = load_pwa_shell_objects(&web_root)?;
        let manifest_before = std::fs::read(source_path.join("manifest.bin"))?;

        assert!(repack_snapshot_with_pwa(
            &source_path,
            &source_path,
            DEFAULT_MAX_SHARD_BYTES,
            additions.clone(),
        )
        .is_err());
        let nested_output = source_path.join("repack-output");
        assert!(repack_snapshot_with_pwa(
            &source_path,
            &nested_output,
            DEFAULT_MAX_SHARD_BYTES,
            additions.clone(),
        )
        .is_err());
        std::fs::create_dir(&existing_output)?;
        let marker = existing_output.join("keep.txt");
        std::fs::write(&marker, b"keep")?;
        assert!(repack_snapshot_with_pwa(
            &source_path,
            &existing_output,
            DEFAULT_MAX_SHARD_BYTES,
            additions,
        )
        .is_err());
        assert_eq!(std::fs::read(marker)?, b"keep");
        assert_eq!(
            std::fs::read(source_path.join("manifest.bin"))?,
            manifest_before
        );
        Ok(())
    }
}

async fn export_aliases(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let rows = connection
        .query(
            "SELECT name,title FROM alias ORDER BY name COLLATE BINARY",
            (),
        )
        .await?;
    add_mapped(builder, MapId::Alias, rows, |row| {
        let name = row.get::<String>(0)?;
        let title = row.get::<String>(1)?;
        Ok(RawEntry::new(name.as_bytes(), 0, [], title.into_bytes()))
    })
    .await
}

async fn export_book_index(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let rows = connection
        .query(
            "SELECT title,fields FROM book_index ORDER BY title COLLATE BINARY",
            (),
        )
        .await?;
    add_mapped(builder, MapId::BookIndex, rows, |row| {
        let title = row.get::<String>(0)?;
        let fields = row.get::<Vec<u8>>(1)?;
        Ok(RawEntry::new(title.as_bytes(), 0, [], fields))
    })
    .await
}

async fn export_edition_by_title(
    connection: &Connection,
    builder: &mut SnapshotBuilder,
) -> Result<()> {
    let rows = connection
        .query(
            "SELECT title,id,fields FROM edition ORDER BY title COLLATE BINARY,id",
            (),
        )
        .await?;
    add_mapped(builder, MapId::EditionByTitle, rows, |row| {
        let title = row.get::<String>(0)?;
        let id = row.get::<i64>(1)?;
        let fields = row.get::<Vec<u8>>(2)?;
        Ok(RawEntry::new(title.as_bytes(), id, [], fields))
    })
    .await
}

async fn export_edition_by_id(
    connection: &Connection,
    builder: &mut SnapshotBuilder,
) -> Result<()> {
    let rows = connection
        .query("SELECT id,chapter FROM edition ORDER BY id", ())
        .await?;
    add_mapped(builder, MapId::EditionById, rows, |row| {
        let id = row.get::<i64>(0)?;
        let chapter = row.get::<Vec<u8>>(1)?;
        Ok(RawEntry::new(ordered_i64_key(id), 0, [], chapter))
    })
    .await
}

async fn export_native_metadata(
    connection: &Connection,
    builder: &mut SnapshotBuilder,
) -> Result<()> {
    let rows = connection
        .query(
            "SELECT ref,sha256,provider,payload FROM native_metadata ORDER BY ref COLLATE BINARY",
            (),
        )
        .await?;
    add_mapped(builder, MapId::NativeMetadata, rows, |row| {
        let section = row.get::<String>(0)?;
        let sha256 = row.get::<String>(1)?;
        let provider = row.get::<Vec<u8>>(2)?;
        let payload = row.get::<String>(3)?;
        Ok(RawEntry::new(
            section.as_bytes(),
            0,
            [],
            encode_metadata(sha256, provider, payload)?,
        ))
    })
    .await
}

async fn export_links(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let rows = connection
        .query(
            "SELECT anchor,row,rowid,other,kind FROM link ORDER BY anchor COLLATE BINARY,row,rowid",
            (),
        )
        .await?;
    add_mapped(builder, MapId::Link, rows, |row| {
        let anchor = row.get::<String>(0)?;
        let order = row.get::<i64>(1)?;
        let rowid = row.get::<i64>(2)?;
        let other = row.get::<String>(3)?;
        let kind = row.get::<String>(4)?;
        Ok(RawEntry::new(
            anchor.as_bytes(),
            order,
            ordered_i64_key(rowid),
            encode_link(other, kind)?,
        ))
    })
    .await
}

async fn export_proof_groups(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let rows = connection
        .query(
            "SELECT key,rank,release,prefix,fields FROM proof_group ORDER BY key COLLATE BINARY,rank",
            (),
        )
        .await?;
    add_mapped(builder, MapId::ProofGroup, rows, |row| {
        let key = row.get::<String>(0)?;
        let rank = row.get::<i64>(1)?;
        let release = row.get::<String>(2)?;
        let prefix = row.get::<i64>(3)?;
        let fields = row.get::<Vec<u8>>(4)?;
        ensure!(prefix >= 0, "proof group has a negative prefix length");
        Ok(RawEntry::new(
            key.as_bytes(),
            rank,
            [],
            encode_proof_group(release, prefix as usize, fields)?,
        ))
    })
    .await
}

async fn export_proof_buckets(
    connection: &Connection,
    builder: &mut SnapshotBuilder,
) -> Result<()> {
    let rows = connection
        .query(
            "SELECT key,rank,prefix,gzip FROM proof_bucket ORDER BY key COLLATE BINARY,rank,prefix COLLATE BINARY",
            (),
        )
        .await?;
    add_mapped(builder, MapId::ProofBucket, rows, |row| {
        let key = row.get::<String>(0)?;
        let rank = row.get::<i64>(1)?;
        let prefix = row.get::<String>(2)?;
        let gzip = row.get::<Vec<u8>>(3)?;
        Ok(RawEntry::new(
            proof_bucket_archive_key(&key, rank, &prefix),
            0,
            [],
            gzip,
        ))
    })
    .await
}
