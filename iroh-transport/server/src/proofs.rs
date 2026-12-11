use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

use crate::catalog::{arguments, inflate, Response};

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn read(db: &Connection, query: &str) -> Result<Response> {
    let Some(args) = arguments(query) else {
        return Ok(Response::empty(400));
    };
    let unique: HashMap<_, _> = args
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    if unique.len() != 3 || args.len() != 3 {
        return Ok(Response::empty(400));
    }
    let (Some(book), Some(edition), Some(refs)) = (
        unique.get("book"),
        unique.get("edition"),
        unique.get("refs"),
    ) else {
        return Ok(Response::empty(400));
    };
    let Ok(refs) = serde_json::from_str::<Vec<String>>(refs) else {
        return Ok(Response::empty(400));
    };
    if book.is_empty()
        || book.chars().count() > 512
        || edition.is_empty()
        || edition.chars().count() > 1024
        || refs.is_empty()
        || refs.len() > 32
        || refs.iter().collect::<HashSet<_>>().len() != refs.len()
        || refs
            .iter()
            .any(|r| r.is_empty() || r.chars().count() > 1024 || r.chars().any(char::is_control))
    {
        return Ok(Response::empty(400));
    }
    let key = hash(&serde_json::to_vec(&[book, edition])?);
    let mut groups = db.prepare_cached(
        "SELECT rank,release,prefix,fields FROM proof_group WHERE key=?1 ORDER BY rank",
    )?;
    let mut rows = groups.query([&key])?;
    let mut primary: Option<Value> = None;
    let mut supplements = Vec::new();
    let mut records = Map::new();
    let mut buckets =
        db.prepare_cached("SELECT gzip FROM proof_bucket WHERE key=?1 AND rank=?2 AND prefix=?3")?;
    while let Some(row) = rows.next()? {
        let rank: i64 = row.get(0)?;
        let release: String = row.get(1)?;
        let prefix: usize = row.get(2)?;
        let fields: Value = serde_json::from_slice(&row.get::<_, Vec<u8>>(3)?)?;
        ensure!(prefix <= 64, "word proof prefix invalid");
        if let Some(primary) = &primary {
            ensure!(*primary == fields, "word proof editions differ");
        } else {
            primary = Some(fields);
        }
        if rank > 0 {
            supplements.push(release.clone());
        }
        let mut cache: HashMap<String, Value> = HashMap::new();
        for reference in &refs {
            let prefix = hash(reference.as_bytes())[..prefix].to_owned();
            if !cache.contains_key(&prefix) {
                let gz: Option<Vec<u8>> = buckets
                    .query_row(params![key, rank, prefix], |row| row.get(0))
                    .optional()?;
                let subset = match gz {
                    Some(gz) => serde_json::from_slice(&inflate(&gz, 1_000_000)?)?,
                    None => Value::Null,
                };
                cache.insert(prefix.clone(), subset);
            }
            let Some(found) = cache[&prefix].get(reference) else {
                continue;
            };
            ensure!(!records.contains_key(reference), "overlapping word proofs");
            let size = found["n"].as_u64().context("word proof length missing")? as usize;
            for (field, digest) in [("h", "input"), ("l", "latin_SHA256")] {
                let words: Option<Vec<_>> = found[field]
                    .as_array()
                    .context("word proof cells missing")?
                    .iter()
                    .map(Value::as_str)
                    .collect();
                let words = words.context("invalid word proof cells")?;
                ensure!(
                    size == words.len() && found[digest] == hash(words.join(" ").as_bytes()),
                    "word proof cells differ"
                );
            }
            ensure!(found["ref"] == *reference, "word proof reference differs");
            let mut proof = found.clone();
            proof["origin_release"] = release.clone().into();
            records.insert(reference.clone(), proof);
        }
    }
    let Some(primary) = primary else {
        return Response::json(json!({"available":false,"records":{}}));
    };
    let missing: Vec<_> = refs.iter().filter(|r| !records.contains_key(*r)).collect();
    Response::json(
        json!({"schema":1,"available":true,"release":"native-paired-layout-proof-v1-20261202",
        "supplemental_releases":supplements,"default":false,"book":book,"edition":edition,
        "license":primary["license"],"source":primary["source"],"records":records,"missing_refs":missing}),
    )
}
