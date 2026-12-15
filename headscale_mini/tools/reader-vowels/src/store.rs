//! Temporary packed files, so a 2.5 GiB archive never needs to fit in RAM.
//! Every handle is verified before decoding. The new tree is rehashed up to
//! /api/catalog.json, and untouched non-API entries are copied verbatim.
use anyhow::{Context, Result, ensure};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use reader_snapshot::{MapId, RawEntry, Snapshot, SnapshotBuilder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufWriter, Read, Write},
    os::unix::fs::FileExt,
    path::Path,
};

pub const CAP: usize = 960_000;
pub const ROOT: &str = "/api/catalog.json";
pub fn sha(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}
pub fn path(family: &str, h: &Value) -> Result<String> {
    let id = h["id"].as_str().context("invalid handle")?;
    let digest = h["sha256"].as_str().context("missing sha256")?;
    ensure!(
        id.len() == 32
            && digest.len() == 64
            && digest.starts_with(id)
            && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "malformed handle"
    );
    Ok(format!("/api/{family}/{id}.json"))
}
pub struct Packed {
    pub handle: Value,
    body: Vec<u8>,
    size: usize,
}
impl Packed {
    pub fn into_row(self, key: String) -> Result<RawEntry> {
        Ok(RawEntry {
            key: key.into_bytes(),
            order: self.size.try_into()?,
            suffix: Vec::new(),
            payload: self.body,
        })
    }
    pub fn encode(body: &Value) -> Result<Self> {
        let raw = serde_json::to_vec(body)?;
        ensure!(
            raw.len() <= CAP,
            "{} object of {} bytes exceeds limit",
            body["kind"],
            raw.len()
        );
        let digest = sha(&raw);
        let mut zipper = GzEncoder::new(Vec::new(), Compression::new(5));
        zipper.write_all(&raw)?;
        Ok(Self {
            handle: json!({"id":&digest[..32],"sha256":digest}),
            size: raw.len(),
            body: zipper.finish()?,
        })
    }
}
#[derive(Copy, Clone)]
struct Location {
    offset: u64,
    n: usize,
    size: usize,
}
struct Pack {
    index: BTreeMap<String, Location>,
    file: BufWriter<File>,
    offset: u64,
}
impl Pack {
    fn new(dir: &Path) -> Result<Self> {
        Ok(Self {
            index: BTreeMap::new(),
            file: BufWriter::with_capacity(1024 * 1024, tempfile::tempfile_in(dir)?),
            offset: 0,
        })
    }
    fn push(&mut self, key: String, bytes: &[u8], size: usize) -> Result<()> {
        let loc = Location {
            offset: self.offset,
            n: bytes.len(),
            size,
        };
        ensure!(
            self.index.insert(key, loc).is_none(),
            "duplicate output path"
        );
        self.file.write_all(bytes)?;
        self.offset += bytes.len() as u64;
        Ok(())
    }
    fn fetch(&self, key: &str) -> Result<Vec<u8>> {
        let loc = self.index.get(key).context("missing object")?;
        ensure!(loc.size <= CAP, "overlong object");
        let mut encoded = vec![0; loc.n];
        self.file
            .get_ref()
            .read_exact_at(&mut encoded, loc.offset)?;
        let mut bytes = Vec::with_capacity(loc.size);
        GzDecoder::new(encoded.as_slice())
            .take((loc.size + 1) as u64)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() == loc.size, "bad object length");
        Ok(bytes)
    }
}

pub struct Source {
    inner: Pack,
}
pub struct Output {
    inner: Pack,
}
impl Source {
    pub fn load(db: &Snapshot, dir: &Path) -> Result<(Self, Output)> {
        let mut source = Pack::new(dir)?;
        let mut out = Pack::new(dir)?;
        for row in db.raw_rows(MapId::Objects) {
            let row = row?;
            ensure!(
                row.suffix.is_empty() && row.order >= 0,
                "invalid source row"
            );
            let key = String::from_utf8(row.key)?;
            let pack = if key.starts_with("/api/") {
                &mut source
            } else {
                &mut out
            };
            pack.push(key, &row.payload, row.order as usize)?;
        }
        source.file.flush()?;
        Ok((Self { inner: source }, Output { inner: out }))
    }
    pub fn count(&self, family: &str) -> usize {
        let prefix = format!("/api/{family}/");
        self.inner
            .index
            .keys()
            .filter(|k| k.starts_with(&prefix))
            .count()
    }
    pub fn root(&self) -> Result<Value> {
        Ok(serde_json::from_slice(&self.inner.fetch(ROOT)?)?)
    }
    pub fn decode(&self, h: &Value, kind: &str) -> Result<Value> {
        let family = if kind == "passage" {
            "passages"
        } else {
            "catalog"
        };
        let raw = self.inner.fetch(&path(family, h)?)?;
        ensure!(h["sha256"] == sha(&raw), "corrupt source object");
        let v: Value = serde_json::from_slice(&raw)?;
        ensure!(v["schema"] == 1 && v["kind"] == kind, "wrong object type");
        Ok(v)
    }
}
impl Output {
    pub fn insert(&mut self, family: &str, p: Packed) -> Result<Value> {
        let key = if family == "root" {
            ROOT.to_string()
        } else {
            path(family, &p.handle)?
        };
        self.inner.push(key, &p.body, p.size)?;
        Ok(p.handle)
    }
    pub fn add(&mut self, family: &str, v: &Value) -> Result<Value> {
        self.insert(family, Packed::encode(v)?)
    }
    pub fn finish(mut self, input: &Snapshot, out: &Path) -> Result<()> {
        self.inner.file.flush()?;
        let file = self.inner.file.into_inner()?;
        let mut snapshot = SnapshotBuilder::create(out)?;
        snapshot.add_map(
            MapId::Objects,
            self.inner.index.into_iter().map(|(key, obj)| {
                let mut bytes = vec![0; obj.n];
                file.read_exact_at(&mut bytes, obj.offset)?;
                Ok(RawEntry {
                    key: key.into_bytes(),
                    order: obj.size.try_into()?,
                    suffix: Vec::new(),
                    payload: bytes,
                })
            }),
        )?;
        for table in MapId::ALL.into_iter().filter(|m| *m != MapId::Objects) {
            snapshot.add_map(table, input.raw_rows(table))?;
        }
        snapshot.finish()
    }
}
