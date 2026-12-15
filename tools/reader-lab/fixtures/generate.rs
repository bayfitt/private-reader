//! Optional host-only fixture builder, linked to the existing snapshot reader.
//! The main lab and Reader have no dependency on this utility.
#![forbid(unsafe_code)]
use anyhow::{ensure, Context, Result};
use reader_snapshot::{api, Snapshot};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

// On-disk CacheRecord v1 in src/cache_format.rs. Exercise the shipped decoder.
#[derive(rkyv::Archive, rkyv::Serialize)]
struct Record {
    version: u16,
    body_hash: [u8; 32],
    body: Vec<u8>,
}

fn digest(body: &[u8]) -> String {
    format!("{:x}", Sha256::digest(body))
}
fn list<'a>(v: &'a Value, key: &str) -> Result<&'a [Value]> {
    Ok(v[key]
        .as_array()
        .with_context(|| format!("missing {key} array"))?)
}

struct Exporter {
    db: Snapshot,
    dir: PathBuf,
    origin: String,
    files: BTreeMap<String, String>,
}
impl Exporter {
    fn store(&mut self, identity: &str, body: Vec<u8>) -> Result<Value> {
        let data: Value = serde_json::from_slice(&body)?;
        let record = Record {
            version: 1,
            body_hash: *blake3::hash(&body).as_bytes(),
            body,
        };
        let mut bytes = b"PRTCACHE".to_vec();
        bytes.extend_from_slice(&rkyv::to_bytes::<rkyv::rancor::Error>(&record)?);
        ensure!(bytes.len() <= 24_000_000, "oversized record");
        let name = format!("{}.bin", digest(identity.as_bytes()));
        fs::write(self.dir.join(&name), &bytes)?;
        self.files.insert(name, digest(&bytes));
        Ok(data)
    }
    fn object(&mut self, family: &str, handle: &Value) -> Result<Value> {
        let sha = handle["sha256"].as_str().context("missing digest")?;
        let id = handle["id"].as_str().context("missing id")?;
        ensure!(
            id.len() == 32
                && sha.len() == 64
                && sha.starts_with(id)
                && sha.bytes().all(|b| b.is_ascii_hexdigit()),
            "bad object handle"
        );
        let r = api::read(&self.db, &format!("/api/{family}/{id}.json"))?;
        ensure!(
            r.code == 200 && digest(&r.body) == sha,
            "snapshot object failed verification"
        );
        self.store(&format!("public-api-v1\n{}\n{sha}", self.origin), r.body)
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [snapshot, pin, hub, out] = args.as_slice() else {
        anyhow::bail!("expected SNAPSHOT MANIFEST_SHA256 TEST_HUB_PUBLIC_ID NEW_DIR")
    };
    let path = Path::new(snapshot);
    ensure!(
        &digest(&fs::read(path.join("manifest.bin"))?) == pin,
        "wrong snapshot pin"
    );
    ensure!(
        hub.len() == 64 && hub.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid test hub public id"
    );
    let db = Snapshot::open(path)?;
    let root = api::read(&db, "/api/catalog.json")?;
    ensure!(root.code == 200, "missing catalog");
    let dir = Path::new(out).join("verified-reader-texts");
    fs::DirBuilder::new().mode(0o700).create(out)?;
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    let mut f = Exporter {
        db,
        dir,
        origin: format!("wire:{hub}"),
        files: BTreeMap::new(),
    };
    let catalog = f.store(&format!("public-api-root-v1\n{}", f.origin), root.body)?;
    let mut sections = Vec::new();
    let mut count = 0;
    for handle in list(&catalog, "catalog")? {
        let shard = f.object("catalog", handle)?;
        for entry in list(&shard, "works")? {
            count += 1;
            let title = entry["title"].as_str().context("missing title")?;
            if !matches!(title, "Genesis" | "Tosefta Makkot" | "Berakhot") {
                continue;
            }
            let work = f.object("catalog", &entry["work"])?;
            let mut n = 0;
            for page in list(&work, "index")? {
                let index = f.object("catalog", page)?;
                for section in list(&index, "sections")? {
                    n += 1;
                    if n > 4 {
                        continue;
                    }
                    for part in list(section, "parts")? {
                        f.object("passages", part)?;
                    }
                    sections.push(section["ref"].clone());
                }
            }
        }
    }
    ensure!(
        catalog["works"] == count && sections.iter().any(|s| s == "Genesis 1"),
        "fixture incomplete"
    );
    let manifest = json!({"schema":1,"snapshot_sha256":pin,"catalog_count":count,"sections":sections,
        "records":f.files.len(),"files":f.files});
    fs::write(
        Path::new(out).join("fixture.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    println!(
        "{}",
        json!({"ok":true,"catalog_count":count,"sections":sections,"records":f.files.len()})
    );
    Ok(())
}
