//! Create the public lookup accelerator without exporting private titles,
//! content, passage references, or the authenticated deployment profile.
#[cfg(feature = "api")]
fn main() -> anyhow::Result<()> {
    use anyhow::{ensure, Context};
    use reader_snapshot::{api, Snapshot};
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};
    use std::{
        collections::{HashMap, HashSet},
        env, fs,
        path::Path,
    };

    fn works(value: &Value) -> anyhow::Result<&Vec<Value>> {
        value["works"].as_array().context("missing catalog entries")
    }
    fn title(value: &Value) -> anyhow::Result<&str> {
        value["title"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("missing title")
    }
    let args: Vec<_> = env::args().collect();
    ensure!(
        args.len() == 4,
        "usage: catalog_hints SNAPSHOT PINS MANIFEST_SHA256"
    );
    let source = Path::new(&args[1]);
    let pins: Value = serde_json::from_slice(&fs::read(&args[2])?)?;
    let mut lookup = HashMap::new();
    for (i, row) in works(&pins)?.iter().enumerate() {
        ensure!(
            lookup.insert(title(row)?, i).is_none(),
            "duplicate pinned title"
        );
    }
    let manifest = fs::read(source.join("manifest.bin"))?;
    ensure!(
        format!("{:x}", Sha256::digest(&manifest)) == args[3],
        "manifest pin mismatch"
    );
    let db = Snapshot::open(source)?;
    db.verify_all_shards()?;
    ensure!(
        manifest == fs::read(source.join("manifest.bin"))?,
        "manifest changed"
    );
    let get = |path: &str, kind: &str, sha: Option<&str>| -> anyhow::Result<Value> {
        let reply = api::read(&db, path)?;
        ensure!(
            reply.code == 200 && reply.content_type == "application/json",
            "catalog read failed"
        );
        if let Some(expected) = sha {
            ensure!(
                format!("{:x}", Sha256::digest(&reply.body)) == expected,
                "digest mismatch"
            );
        }
        let data: Value = serde_json::from_slice(&reply.body)?;
        ensure!(
            data["kind"] == kind && data["schema"] == 1,
            "unexpected catalog version"
        );
        Ok(data)
    };
    let root = get("/api/catalog.json", "root", None)?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut matched = 0;
    for part in root["catalog"].as_array().context("missing catalog")? {
        let digest = part["sha256"].as_str().context("missing digest")?;
        let id = part["id"].as_str().context("missing handle")?;
        ensure!(
            id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) && digest.starts_with(id),
            "bad handle"
        );
        let data = get(&format!("/api/catalog/{id}.json"), "catalog", Some(digest))?;
        let mut ordinals = Vec::new();
        let mut extra = false;
        for row in works(&data)? {
            let name = title(row)?;
            ensure!(seen.insert(name.to_owned()), "duplicate catalog title");
            if let Some(&n) = lookup.get(name) {
                ordinals.push(n);
                matched += 1;
            } else {
                extra = true;
            }
        }
        out.push(json!({"sha256":digest,"works":ordinals,"extra":extra}));
    }
    ensure!(
        matched > 0 && root["works"].as_u64() == Some(seen.len() as u64),
        "count mismatch"
    );
    eprintln!(
        "Catalog hints: {matched}/{} titles, {} shards, {} extras shards",
        seen.len(),
        out.len(),
        out.iter().filter(|v| v["extra"] == true).count()
    );
    println!("{}", serde_json::to_string(&out)?);
    Ok(())
}

#[cfg(not(feature = "api"))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("enable the api feature to read a pinned Reader snapshot")
}
