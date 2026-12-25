//! Build a deterministic, synthetic one-passage Reader snapshot for the
//! Asterinas Tor smoke path. No production corpus data is read.

use anyhow::{ensure, Context, Result};
use flate2::{write::GzEncoder, Compression};
use reader_snapshot::{api, MapId, RawEntry, Snapshot, SnapshotBuilder};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    fs::OpenOptions,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

const ROUTE: &str = "/api/v3/texts/Genesis%201%3A1?version=hebrew&version=english";
// Filled with the verified response digest after the first local run.
const EXPECTED_PASSAGE_SHA256: &str =
    "a16c245ff6bc5ef4f7abaac51a06fee205f71725b0c0fefed2b1e8fe17713bad";
const HEBREW_TEXT: &str = "בְּרֵאשִׁית — tiny smoke fixture";
const ENGLISH_TEXT: &str = "Genesis one one — tiny smoke fixture.";

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn json_bytes(value: &Value) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(value)?)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("create fixture source {}", path.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn gzip(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(bytes)?;
    Ok(encoder.finish()?)
}

fn object(path: &str, bytes: &[u8]) -> Result<RawEntry> {
    Ok(RawEntry::new(
        path,
        i64::try_from(bytes.len())?,
        [],
        gzip(bytes)?,
    ))
}

fn edition_fields(language: &str, version_title: &str, license: &str) -> Value {
    json!({
        "language": language,
        "actualLanguage": language,
        "versionTitle": version_title,
        "license": license,
    })
}

fn run(output: &Path) -> Result<()> {
    ensure!(
        !output.exists(),
        "fixture output must be a new directory: {}",
        output.display()
    );
    fs::create_dir(output).context("create fixture output directory")?;
    fs::set_permissions(output, fs::Permissions::from_mode(0o700))?;
    let source = output.join("source");
    fs::create_dir(&source)?;
    fs::set_permissions(&source, fs::Permissions::from_mode(0o700))?;

    let catalog_work = json!({
        "title": "Genesis",
        "heTitle": "בראשית",
        "categories": ["Tanakh"],
        "path": "/Genesis",
    });
    let catalog_shard = json!({
        "schema": 1,
        "kind": "catalog",
        "works": [catalog_work],
    });
    let catalog_shard_bytes = json_bytes(&catalog_shard)?;
    let catalog_digest = sha256(&catalog_shard_bytes);
    let catalog_id = &catalog_digest[..32];
    let catalog_root = json!({
        "schema": 1,
        "kind": "root",
        "works": 1,
        "catalog": [{"id": catalog_id, "sha256": catalog_digest}],
    });
    let catalog_root_bytes = json_bytes(&catalog_root)?;
    let catalog_shard_path = format!("/api/catalog/{catalog_id}.json");
    write_private(&source.join("root-catalog.json"), &catalog_root_bytes)?;
    write_private(&source.join("catalog-genesis.json"), &catalog_shard_bytes)?;

    let index = json!({
        "title": "Genesis",
        "categories": ["Tanakh"],
        "schema": {
            "titles": [
                {"lang": "en", "text": "Genesis", "primary": true},
                {"lang": "he", "text": "בראשית", "primary": true},
            ],
            "nodes": [],
            "depth": 2,
            "sectionNames": ["Chapter", "Verse"],
            "addressTypes": ["Integer", "Integer"],
            "lengths": [1, 1],
        },
    });
    let index_bytes = json_bytes(&index)?;
    let hebrew_fields = edition_fields("he", "Tiny Hebrew smoke fixture", "Fixture-only");
    let english_fields = edition_fields("en", "Tiny English smoke fixture", "Fixture-only");
    let hebrew_chapter = json!([[HEBREW_TEXT]]);
    let english_chapter = json!([[ENGLISH_TEXT]]);
    let passage_source = json!({
        "route": ROUTE,
        "alias": {"genesis": "Genesis"},
        "book_index": index,
        "editions": [
            {"id": 1, "fields": hebrew_fields, "chapter": hebrew_chapter},
            {"id": 2, "fields": english_fields, "chapter": english_chapter},
        ],
    });
    write_private(
        &source.join("genesis-1-1-source.json"),
        &json_bytes(&passage_source)?,
    )?;

    let snapshot_path = output.join("snapshot");
    let mut builder = SnapshotBuilder::with_max_shard_bytes(&snapshot_path, 64 * 1024)?;
    let mut objects = vec![
        object("/api/catalog.json", &catalog_root_bytes)?,
        object(&catalog_shard_path, &catalog_shard_bytes)?,
    ];
    objects.sort_by(|left, right| left.key.cmp(&right.key));
    builder.add_map(MapId::Objects, objects.into_iter().map(Ok))?;
    builder.add_map(
        MapId::Alias,
        [Ok(RawEntry::new("genesis", 0, [], b"Genesis".to_vec()))],
    )?;
    builder.add_map(
        MapId::BookIndex,
        [Ok(RawEntry::new("Genesis", 0, [], index_bytes))],
    )?;

    let editions = [
        (1, hebrew_fields, hebrew_chapter),
        (2, english_fields, english_chapter),
    ];
    builder.add_map(
        MapId::EditionByTitle,
        editions
            .iter()
            .map(|(id, fields, _)| Ok(RawEntry::new("Genesis", *id, [], json_bytes(fields)?))),
    )?;
    builder.add_map(
        MapId::EditionById,
        editions.into_iter().map(|(id, _, chapter)| {
            Ok(RawEntry::new(
                reader_snapshot::ordered_i64_key(id),
                0,
                [],
                gzip(&json_bytes(&chapter)?)?,
            ))
        }),
    )?;
    for map in MapId::ALL.into_iter().skip(5) {
        builder.add_map(map, std::iter::empty::<Result<RawEntry>>())?;
    }
    builder.finish()?;

    let snapshot = Snapshot::open(&snapshot_path)?;
    snapshot.verify_all_shards()?;
    let root_response = api::read(&snapshot, "/api/catalog.json")?;
    ensure!(
        root_response.code == 200
            && root_response.content_type == "application/json"
            && root_response.body == catalog_root_bytes,
        "root catalog did not round-trip through the snapshot"
    );
    let shard_response = api::read(&snapshot, &catalog_shard_path)?;
    ensure!(
        shard_response.code == 200 && shard_response.body == catalog_shard_bytes,
        "catalog shard did not round-trip through the snapshot"
    );

    let response = api::read(&snapshot, ROUTE)?;
    ensure!(
        response.code == 200 && response.content_type == "application/json",
        "fixture passage route did not return JSON 200"
    );
    let value: Value = serde_json::from_slice(&response.body)?;
    let versions = value["versions"]
        .as_array()
        .context("fixture route has no version array")?;
    ensure!(
        versions.len() == 2,
        "fixture route did not return two versions"
    );
    ensure!(
        versions[0]["text"] == HEBREW_TEXT && versions[1]["text"] == ENGLISH_TEXT,
        "fixture route returned unexpected passage source"
    );

    let manifest_bytes = fs::read(snapshot_path.join("manifest.bin"))?;
    let manifest_digest = sha256(&manifest_bytes);
    let passage_digest = sha256(&response.body);
    write_private(
        &output.join("manifest.sha256"),
        format!("{manifest_digest}\n").as_bytes(),
    )?;
    write_private(
        &output.join("passage.sha256"),
        format!("{passage_digest}\n").as_bytes(),
    )?;
    ensure!(
        passage_digest == EXPECTED_PASSAGE_SHA256,
        "fixture passage digest differs from the pinned expected SHA-256"
    );

    println!("fixture_dir={}", output.display());
    println!("snapshot_dir={}", snapshot_path.display());
    println!(
        "root_catalog={}",
        source.join("root-catalog.json").display()
    );
    println!(
        "passage_source={}",
        source.join("genesis-1-1-source.json").display()
    );
    println!("manifest_sha256={manifest_digest}");
    println!("passage_sha256={passage_digest}");
    println!("passage_bytes={}", response.body.len());
    println!("shards={}", snapshot.shard_count());
    Ok(())
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let output = args
        .next()
        .map(PathBuf::from)
        .context("usage: tiny_reader_fixture NEW_OUTPUT_DIRECTORY")?;
    ensure!(args.next().is_none(), "too many arguments");
    run(&output)
}
