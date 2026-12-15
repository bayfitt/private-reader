//! Offline generator for the Reader's byte-length index. No content, keys or
//! endpoint information is copied into this file. All lengths are decoded
//! response bodies, never the gzip size of a snapshot row or a UTF-16 count.
#![forbid(unsafe_code)]

use anyhow::{bail, ensure, Context, Result};
use flate2::read::GzDecoder;
use reader_snapshot::{MapId, Snapshot};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{Read, Write},
    path::Path,
};

type Id = [u8; 32];
const MAGIC: &[u8; 8] = b"PRSZ0001";
const LIMIT: u32 = 960_000;
const MAX_INDEX: usize = 8 * 1024 * 1024;
const HEADER: usize = 64;
const CATALOG: usize = 36;
const BOOK: usize = 64;

#[derive(Default)]
struct Objects {
    root: Option<(u32, Vec<Id>)>,
    catalogs: BTreeMap<Id, (u32, Vec<(Id, u32)>)>,
    works: BTreeMap<Id, (u32, Vec<Id>)>,
    indexes: BTreeMap<Id, (u32, Vec<Vec<Id>>)>,
    texts: BTreeMap<Id, u32>,
    multipart: BTreeMap<String, Vec<Id>>,
}

fn array<'a>(v: &'a Value, k: &str) -> Result<&'a Vec<Value>> {
    v[k].as_array().with_context(|| format!("missing {k}"))
}

fn digest(s: &str) -> Result<Id> {
    let mut result = [0u8; 32];
    hex::decode_to_slice(s, &mut result)?;
    Ok(result)
}

fn id(h: &Value) -> Result<Id> {
    let sha = h["sha256"].as_str().context("missing sha256")?;
    let sha = digest(sha)?;
    ensure!(h["id"] == hex::encode(&sha[..16]), "object id mismatch");
    Ok(sha)
}

fn handles(v: &Value, key: &str) -> Result<Vec<Id>> {
    array(v, key)?.iter().map(id).collect()
}

fn unpack(gzip: &[u8], size: i64) -> Result<Vec<u8>> {
    ensure!((1..=i64::from(LIMIT)).contains(&size), "bad body size");
    let mut body = Vec::with_capacity(size as usize);
    GzDecoder::new(gzip)
        .take(size as u64 + 1)
        .read_to_end(&mut body)?;
    ensure!(body.len() == size as usize, "decoded byte count mismatch");
    Ok(body)
}

impl Objects {
    fn scan(db: &Snapshot) -> Result<Self> {
        let mut objects = Self::default();
        for row in db.raw_rows(MapId::Objects) {
            let row = row?;
            let path = std::str::from_utf8(&row.key)?;
            let root = path == "/api/catalog.json";
            let passage = path.starts_with("/api/passages/");
            if !passage && !root && !path.starts_with("/api/catalog/") {
                continue;
            }
            ensure!(row.suffix.is_empty(), "unexpected suffix");
            let raw = unpack(&row.payload, row.order).with_context(|| path.to_string())?;
            let n = u32::try_from(raw.len())?;
            let key: Id = Sha256::digest(&raw).into();
            if !root {
                ensure!(
                    path.rsplit('/').next() == Some(&format!("{}.json", hex::encode(&key[..16]))),
                    "bad snapshot id"
                );
            }
            if passage {
                ensure!(objects.texts.insert(key, n).is_none(), "duplicate passage");
                continue;
            }
            let value: Value = serde_json::from_slice(&raw)?;
            ensure!(value["schema"] == 1, "incompatible object");
            match value["kind"].as_str() {
                Some("root") if root => {
                    let count = value["works"].as_u64().context("work count")?.try_into()?;
                    ensure!(
                        objects
                            .root
                            .replace((count, handles(&value, "catalog")?))
                            .is_none(),
                        "duplicate root"
                    );
                }
                Some("catalog") if !root => {
                    let mut works = Vec::new();
                    for w in array(&value, "works")? {
                        works.push((
                            id(&w["work"])?,
                            w["sections"]
                                .as_u64()
                                .context("sections count")?
                                .try_into()?,
                        ));
                    }
                    ensure!(
                        objects.catalogs.insert(key, (n, works)).is_none(),
                        "duplicate catalog"
                    );
                }
                Some("work") if !root => {
                    ensure!(
                        objects
                            .works
                            .insert(key, (n, handles(&value, "index")?))
                            .is_none(),
                        "duplicate work"
                    );
                }
                Some("sections") if !root => {
                    let rows = array(&value, "sections")?
                        .iter()
                        .map(|s| {
                            let parts = handles(s, "parts")?;
                            ensure!((1..=128).contains(&parts.len()), "bad part count");
                            if parts.len() > 1 {
                                let reference =
                                    s["ref"].as_str().context("missing section reference")?;
                                objects
                                    .multipart
                                    .insert(reference.to_owned(), parts.clone());
                            }
                            Ok(parts)
                        })
                        .collect::<Result<_>>()?;
                    ensure!(
                        objects.indexes.insert(key, (n, rows)).is_none(),
                        "duplicate index"
                    );
                }
                _ => bail!("unknown catalog object"),
            }
        }
        Ok(objects)
    }
}

struct Work {
    header: u32,
    sections: u32,
    metadata: u64,
    text: u64,
    parts: Vec<u32>,
}

fn put(out: &mut Vec<u8>, value: usize) -> Result<()> {
    out.extend(u32::try_from(value)?.to_be_bytes());
    Ok(())
}

fn encode(rows: &Objects, pin: Id) -> Result<(Vec<u8>, Value)> {
    let (count, roots) = rows.root.as_ref().context("missing root")?;
    ensure!(!roots.is_empty() && *count > 0, "empty library");
    let mut books = BTreeMap::new();
    let mut seen_indexes = BTreeSet::new();
    let mut seen_parts = BTreeSet::new();
    let mut seen_catalogs = BTreeSet::new();
    let mut bytes = 0u64;
    let mut sections = 0usize;
    let mut multipart = 0usize;
    for root in roots {
        ensure!(seen_catalogs.insert(root), "duplicate catalog reference");
        let (_, entries) = rows.catalogs.get(root).context("missing catalog")?;
        for (key, section_count) in entries {
            let (header, indexes) = rows.works.get(key).context("missing work")?;
            let mut book = Work {
                header: *header,
                sections: 0,
                metadata: u64::from(*header),
                text: 0,
                parts: Vec::new(),
            };
            for idx in indexes {
                ensure!(seen_indexes.insert(idx), "duplicate index reference");
                let (n, rows_of_parts) = rows.indexes.get(idx).context("missing index")?;
                book.metadata += u64::from(*n);
                for parts in rows_of_parts {
                    book.sections = book.sections.checked_add(1).context("too many sections")?;
                    multipart += usize::from(parts.len() > 1);
                    for hash in parts {
                        ensure!(seen_parts.insert(hash), "duplicate passage reference");
                        let size = *rows.texts.get(hash).context("missing passage")?;
                        book.parts.push(size);
                        book.text += u64::from(size);
                    }
                }
            }
            ensure!(book.sections == *section_count, "wrong section count");
            sections += book.sections as usize;
            bytes += book.text;
            ensure!(
                books.insert(*key, book).is_none(),
                "duplicate work reference"
            );
        }
    }
    ensure!(
        seen_catalogs.len() == rows.catalogs.len()
            && books.len() == *count as usize
            && books.len() == rows.works.len()
            && seen_indexes.len() == rows.indexes.len()
            && seen_parts.len() == rows.texts.len(),
        "unreachable objects or missing work"
    );
    let offset = HEADER + CATALOG * rows.catalogs.len() + BOOK * books.len();
    let length = offset + seen_parts.len() * 4;
    ensure!(length <= MAX_INDEX, "size index exceeds Reader cap");
    let mut out = Vec::with_capacity(length);
    out.extend(MAGIC);
    put(&mut out, rows.catalogs.len())?;
    put(&mut out, books.len())?;
    put(&mut out, sections)?;
    put(&mut out, seen_parts.len())?;
    out.extend(bytes.to_be_bytes());
    out.extend(pin);
    for (key, (n, _)) in &rows.catalogs {
        out.extend(key);
        out.extend(n.to_be_bytes());
    }
    let mut next = offset;
    for (key, work) in &books {
        // The digest authenticates the ordered indexes, and those authenticate
        // the ordered part handles. A changed work can never inherit old sizes.
        out.extend(key);
        out.extend(work.header.to_be_bytes());
        out.extend(work.metadata.to_be_bytes());
        out.extend(work.text.to_be_bytes());
        put(&mut out, next)?;
        put(&mut out, work.parts.len())?;
        out.extend(work.sections.to_be_bytes());
        next += work.parts.len() * 4;
    }
    ensure!(out.len() == offset, "bad table length");
    for work in books.values() {
        for n in &work.parts {
            out.extend(n.to_be_bytes());
        }
    }
    ensure!(out.len() == length, "bad index length");
    let report = json!({"snapshot":hex::encode(pin),"catalog_files":rows.catalogs.len(),
        "catalog_bytes":rows.catalogs.values().map(|v|u64::from(v.0)).sum::<u64>(),
        "works":books.len(),"index_files":seen_indexes.len(),"sections":sections,
        "multipart_sections":multipart,"text_parts":seen_parts.len(),"text_bytes":bytes,
        "index_bytes":out.len(),"index_sha256":hex::encode(Sha256::digest(&out))});
    Ok((out, report))
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().collect();
    ensure!(
        args.len() == 4 || args.len() == 5 && args[4] == "--samples",
        "usage: reader-sizes SNAPSHOT MANIFEST_SHA256 OUTPUT [--samples]"
    );
    let source = Path::new(&args[1]);
    let pin = digest(&args[2])?;
    let manifest = source.join("manifest.bin");
    let verify = || -> Result<()> {
        ensure!(
            fs::metadata(&manifest)?.len() <= 8 * 1024 * 1024,
            "manifest too large"
        );
        ensure!(
            Sha256::digest(fs::read(&manifest)?)[..] == pin,
            "manifest pin mismatch"
        );
        Ok(())
    };
    verify()?;
    let database = Snapshot::open(source)?;
    let objects = Objects::scan(&database)?;
    verify()?;
    let (index, mut report) = encode(&objects, pin)?;
    if args.len() == 5 {
        // Optional local QA cases, never part of the embedded table.
        let mut samples = serde_json::Map::new();
        for (reference, parts) in &objects.multipart {
            let lengths = parts.iter().map(|h| objects.texts[h]).collect::<Vec<_>>();
            samples.insert(reference.to_owned(), json!(lengths));
        }
        report["samples"] = Value::Object(samples);
    }
    let mut output = fs::File::create_new(&args[3])?;
    output.write_all(&index)?;
    output.sync_all()?;
    println!("{report}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Objects {
        let mut rows = Objects {
            root: Some((1, vec![[1; 32]])),
            ..Default::default()
        };
        rows.catalogs.insert([1; 32], (100, vec![([2; 32], 2)]));
        rows.works.insert([2; 32], (200, vec![[3; 32]]));
        rows.indexes
            .insert([3; 32], (300, vec![vec![[6; 32], [4; 32]], vec![[5; 32]]]));
        for key in 4..=6 {
            rows.texts.insert([key; 32], u32::from(key) * 11);
        }
        rows
    }

    #[test]
    fn table_preserves_manifest_order_and_excludes_metadata() {
        let rows = sample();
        let (bytes, report) = encode(&rows, [7; 32]).unwrap();
        assert_eq!(bytes, encode(&rows, [7; 32]).unwrap().0);
        assert_eq!(&bytes[..8], MAGIC);
        assert_eq!(&bytes[32..64], &[7; 32]);
        assert_eq!(report["sections"], 2);
        assert_eq!(report["multipart_sections"], 1);
        assert_eq!(report["text_bytes"], 165);
        assert_eq!(&bytes[24..32], &165_u64.to_be_bytes());
        assert_eq!(
            &bytes[HEADER + CATALOG + BOOK..],
            &[0, 0, 0, 66, 0, 0, 0, 44, 0, 0, 0, 55]
        );
    }

    #[test]
    fn inconsistent_references_never_produce_an_index() {
        let mut rows = sample();
        rows.texts.remove(&[6; 32]);
        assert!(encode(&rows, [7; 32]).is_err());
        let mut rows = sample();
        rows.texts.insert([9; 32], 600);
        assert!(encode(&rows, [7; 32]).is_err());
        let mut rows = sample();
        rows.indexes.get_mut(&[3; 32]).unwrap().1[0].push([5; 32]);
        assert!(encode(&rows, [7; 32]).is_err());
        let mut rows = sample();
        rows.catalogs.get_mut(&[1; 32]).unwrap().1[0].1 = 3;
        assert!(encode(&rows, [7; 32]).is_err());
    }

    #[test]
    fn byte_count_matches_decoded_utf8_exactly() {
        use flate2::{write::GzEncoder, Compression};
        let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
        let text = "אָב".as_bytes();
        enc.write_all(text).unwrap();
        let data = enc.finish().unwrap();
        let size = text.len() as i64;
        assert_eq!(unpack(&data, size).unwrap(), text);
        for wrong in [-1, 0, size - 1, size + 1, i64::from(LIMIT) + 1] {
            assert!(unpack(&data, wrong).is_err());
        }
        assert!(unpack(&data[..data.len() - 1], size).is_err());
    }
}
