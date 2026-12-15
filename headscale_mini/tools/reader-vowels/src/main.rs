//! Rebuild the immutable Reader API snapshot, keeping eligibility separate
//! from Latin generation. This is a host build tool, never linked in the VM.
#![forbid(unsafe_code)]
mod books;
mod flags;
mod store;
use anyhow::{Context, Result, ensure};
use flags::{Cache, Counts};
use rayon::prelude::*;
use reader_snapshot::Snapshot;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use store::{CAP, Output, Packed, Source, sha};

fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .with_context(|| format!("expected string {k}"))
}

struct Section {
    packed: Vec<Packed>,
    previous: Vec<String>,
    counts: Counts,
    updated: Option<Vec<u8>>,
}
fn encode_passage(mut part: Value, out: &mut Vec<Packed>) -> Result<()> {
    if serde_json::to_vec(&part)?.len() <= CAP {
        out.push(Packed::encode(&part)?);
    } else {
        let rows = part["rows"].as_array_mut().context("rows")?;
        ensure!(
            rows.len() > 1,
            "single verse longer than the supported Reader object"
        );
        let second = rows.split_off(rows.len() / 2);
        let mut other = part.clone();
        other["rows"] = Value::Array(second);
        encode_passage(part, out)?;
        encode_passage(other, out)?;
    }
    Ok(())
}
fn section(
    src: &Source,
    book: &str,
    sec: &Value,
    he: &HashSet<String>,
    old: &[u8],
) -> Result<Section> {
    let handles = sec["parts"].as_array().context("section parts")?;
    ensure!((1..=128).contains(&handles.len()), "bad parts count");
    let mut parts = Vec::new();
    let mut previous = Vec::new();
    for h in handles {
        let v = src.decode(h, "passage")?;
        ensure!(
            v["ref"] == sec["ref"] && v["book"] == book,
            "passage mismatched section"
        );
        previous.push(store::path("passages", h)?);
        parts.push(v);
    }
    let (counts, updated) = flags::annotate(&mut parts, he, old)?;
    let mut packed = Vec::new();
    for p in parts {
        encode_passage(p, &mut packed)?
    }
    ensure!(packed.len() <= 128, "too many passage parts");
    Ok(Section {
        packed,
        previous,
        counts,
        updated,
    })
}
fn toc(
    input: &Value,
    order: &mut HashMap<String, (usize, Value, Value)>,
    he: &mut Vec<Value>,
) -> Result<()> {
    for i in input.as_array().context("Sefaria index contents")? {
        if let Some(contents) = i.get("contents") {
            he.push(i["heCategory"].clone());
            toc(contents, order, he)?;
            he.pop();
        } else if let Some(title) = i["title"].as_str() {
            let rank = order.len();
            order.entry(title.to_owned()).or_insert((
                rank,
                i["categories"].clone(),
                Value::Array(he.clone()),
            ));
        }
    }
    Ok(())
}
fn save_json(path: &Path, obj: &Value) -> Result<()> {
    let mut data = serde_json::to_vec_pretty(obj)?;
    data.push(b'\n');
    fs::write(path, data)?;
    Ok(())
}
struct Filter {
    db: Source,
    out: Output,
    cache: Cache,
    counts: Counts,
    examples: HashMap<String, String>,
}
impl Filter {
    fn sections(&mut self, book: &str, he: &HashSet<String>, index: &mut Value) -> Result<()> {
        let mut obj = self.db.decode(index, "sections")?;
        ensure!(obj["book"] == book, "section book mismatch");
        for batch in obj["sections"]
            .as_array_mut()
            .context("section index")?
            .chunks_mut(32)
        {
            let keys = batch
                .iter()
                .map(|v| Ok(flags::key(book, field(v, "ref")?)))
                .collect::<Result<Vec<_>>>()?;
            let old = self.cache.batch(&keys)?;
            let db = &self.db;
            let processed = batch
                .par_iter()
                .zip(&old)
                .map(|(sec, prior)| section(db, book, sec, he, prior))
                .collect::<Result<Vec<_>>>()?;
            for ((sec, key), result) in batch.iter_mut().zip(keys).zip(processed) {
                self.counts.merge(&result.counts);
                if let Some(bytes) = result.updated {
                    self.cache.store(key, bytes)?;
                }
                let handles = result
                    .packed
                    .into_iter()
                    .map(|p| self.out.insert("passages", p))
                    .collect::<Result<Vec<_>>>()?;
                for (idx, path) in result.previous.iter().enumerate() {
                    if let Some(v) = self.examples.get_mut(path) {
                        *v = store::path("passages", &handles[idx])?;
                    }
                }
                sec["parts"] = Value::Array(handles);
            }
        }
        *index = self.out.add("catalog", &obj)?;
        Ok(())
    }
    fn work(&mut self, summary: &mut Value) -> Result<()> {
        let mut v = self.db.decode(&summary["work"], "work")?;
        let title = field(summary, "title")?;
        ensure!(v["title"] == title, "work title mismatch");
        let mut he = HashSet::new();
        for item in v["editions"].as_array().context("missing editions")? {
            if item["slot"] == "he" {
                he.insert(field(item, "id")?.to_owned());
            }
        }
        for idx in v["index"].as_array_mut().context("missing work index")? {
            self.sections(title, &he, idx)?;
        }
        v["categories"] = summary["categories"].clone();
        if v.get("heCategories").is_some() {
            v["heCategories"] = summary["heCategories"].clone();
        }
        summary["work"] = self.out.add("catalog", &v)?;
        Ok(())
    }
    fn catalog(&mut self, upstream: &Value) -> Result<(usize, usize)> {
        let mut root = self.db.root()?;
        ensure!(
            root["kind"] == "root" && root["schema"] == 1,
            "invalid catalog"
        );
        let mut works = Vec::new();
        let mut seen = HashSet::new();
        let mut order = HashMap::new();
        toc(upstream, &mut order, &mut Vec::new())?;
        let mut matched = 0usize;
        let mut old_catalog = Vec::new();
        for handle in root["catalog"].as_array().context("catalog")? {
            old_catalog.push(store::path("catalog", handle)?);
            let mut chunk = self.db.decode(handle, "catalog")?;
            for mut work in chunk["works"]
                .take()
                .as_array_mut()
                .context("works")?
                .drain(..)
            {
                let title = field(&work, "title")?.to_owned();
                ensure!(seen.insert(title.clone()), "duplicate title");
                if let Some((_, categories, hebrew_categories)) = order.get(&title) {
                    if categories.is_array() && work["categories"] != *categories {
                        work["categories"] = categories.clone();
                        // Mismatched category labels must never override the new path.
                        work["heCategories"] = hebrew_categories.clone();
                    }
                    matched += 1;
                }
                works.push(work);
            }
        }
        ensure!(
            root["works"] == works.len() && matched > 0,
            "stale or empty TOC"
        );
        // Stable ordering leaves private additions in their original order.
        // The Reader groups each entry into its supplied category path.
        works.sort_by_key(|w| {
            order
                .get(w["title"].as_str().unwrap_or_default())
                .map_or(usize::MAX, |v| v.0)
        });
        let total = works.len();
        let mut next = Vec::new();
        let mut page = Vec::new();
        let mut bytes = 64;
        for (n, mut w) in works.into_iter().enumerate() {
            let label = w["title"].as_str().unwrap_or_default().to_owned();
            self.work(&mut w)
                .with_context(|| format!("work {n} {label}"))?;
            let len = serde_json::to_vec(&w)?.len() + 1;
            if bytes + len > 900_000 && !page.is_empty() {
                next.push(self.out.add(
                    "catalog",
                    &json!({"schema":1,"kind":"catalog","works":std::mem::take(&mut page)}),
                )?);
                bytes = 64;
            }
            page.push(w);
            bytes += len;
            if n % 250 == 0 {
                eprintln!(
                    "works={n}/{total} parts={} checked={} reused={} omitted={} Latin removed={}",
                    self.counts.parts,
                    self.counts.scanned,
                    self.counts.reused,
                    self.counts.unpointed,
                    self.counts.removed
                );
            }
        }
        if !page.is_empty() {
            next.push(self.out.add(
                "catalog",
                &json!({"schema":1,"kind":"catalog","works":page}),
            )?);
        }
        for (old, new) in old_catalog.iter().zip(next.iter()) {
            if let Some(v) = self.examples.get_mut(old) {
                *v = store::path("catalog", new)?;
            }
        }
        root["catalog"] = Value::Array(next);
        self.out.add("root", &root)?;
        self.cache.flush()?;
        ensure!(
            self.db.count("passages") == self.counts.parts,
            "not all passage objects were rewritten"
        );
        Ok((matched, total))
    }
}
fn reference(
    golden: &mut Value,
    updated: &HashMap<String, String>,
    db: &Snapshot,
    pin: &str,
) -> Result<()> {
    golden["platform"] = json!("reader-vowels-v1");
    golden["snapshot_sha256"] = json!(pin);
    for entry in golden["results"]
        .as_array_mut()
        .context("reference checks")?
    {
        let target = field(entry, "target")?;
        let new = updated.get(target).map(String::as_str).unwrap_or(target);
        let actual = reader_snapshot::api::read(db, new)?;
        ensure!(
            entry["status"] == actual.code && entry["content_type"] == actual.content_type,
            "API shape changed"
        );
        if new != store::ROOT && target == new {
            ensure!(
                entry["body_sha256"] == sha(&actual.body),
                "unexpected change for {}",
                entry["id"]
            );
        } else {
            let body: Value = serde_json::from_slice(&actual.body)?;
            ensure!(
                body["kind"] == entry["signature"]["kind"] || entry["signature"]["kind"].is_null(),
                "wrong content kind"
            );
            let new = new.to_string();
            entry["target"] = json!(new);
            entry["body_sha256"] = json!(sha(&actual.body));
            entry["body_bytes"] = json!(actual.body.len());
            if body["kind"] == "root" {
                entry["signature"]["catalog_count"] =
                    json!(body["catalog"].as_array().context("catalog")?.len());
            }
            if body["kind"] == "catalog" {
                entry["signature"]["works_count"] =
                    json!(body["works"].as_array().context("works")?.len());
            }
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let args = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    if args.first().is_some_and(|s| s == Path::new("editions")) {
        return books::publish(&args[1..]);
    }
    let [
        source,
        original_pin,
        upstream,
        upstream_pin,
        cache,
        golden,
        output,
    ] = args.as_slice()
    else {
        anyhow::bail!(
            "reader-vowels SNAPSHOT SHA256 SEFARIA_INDEX SHA256 CACHE.redb REFERENCE.json NEW_OUTPUT"
        )
    };
    let api = fs::read(upstream)?;
    ensure!(
        sha(&api) == upstream_pin.to_string_lossy(),
        "upstream index pin mismatch"
    );
    let index = serde_json::from_slice(&api)?;
    let mut checks: Value = serde_json::from_slice(&fs::read(golden)?)?;
    let examples = checks["results"]
        .as_array()
        .context("reference results")?
        .iter()
        .filter_map(|item| {
            let t = item["target"].as_str()?;
            (t.starts_with("/api/catalog/") || t.starts_with("/api/passages/"))
                .then(|| (t.to_owned(), String::new()))
        })
        .collect();
    let digest = sha(&fs::read(source.join("manifest.bin"))?);
    ensure!(
        digest == original_pin.to_string_lossy(),
        "input snapshot pin mismatch"
    );
    let db = Snapshot::open(source)?;
    ensure!(
        !output.try_exists()?,
        "refusing to replace an existing release"
    );
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let tmp = tempfile::Builder::new()
        .prefix(".reader-vowels-")
        .tempdir_in(parent)?;
    let work = tmp.path();
    let dest = work.join("snapshot");
    let cache = Cache::open(cache)?;
    eprintln!("Indexing verified source objects");
    let (source_pack, out) = Source::load(&db, work)?;
    let mut f = Filter {
        db: source_pack,
        out,
        cache,
        counts: Counts::default(),
        examples,
    };
    let result = f.catalog(&index);
    f.cache.flush()?;
    let (matched, total) = result?;
    eprintln!("Finalizing verified shards for {total} titles");
    drop(f.db);
    drop(f.cache);
    f.out.finish(&db, &dest)?;
    let archive = Snapshot::open(&dest)?;
    archive.verify_all_shards()?;
    let pin = sha(&fs::read(dest.join("manifest.bin"))?);
    reference(&mut checks, &f.examples, &archive, &pin)?;
    save_json(&work.join("reader-checks.json"), &checks)?;
    let c = f.counts;
    let report = json!({"rule":"first_two_and_80_percent_v1","head_rule_v1_reused":c.reused,"coverage_scanned":c.measured,"coverage_reused":c.coverage_reused,"sparse":c.sparse,"source_manifest_sha256":digest,"sefaria_index_sha256":sha(&api),"snapshot_sha256":pin,"titles":total,"matched":matched,"local":total-matched,
        "input_parts":c.parts,"sections":c.sections,"eligible":c.eligible,"unvocalized":c.unpointed,"non_hebrew":c.other,"removed_latin_pairs":c.removed,"retained_latin_pairs":c.retained,
        "scanned":c.scanned,"reused":c.reused,"shards":archive.shard_count(),"verified_responses":checks["results"].as_array().map(Vec::len)});
    save_json(&work.join("report.json"), &report)?;
    fs::rename(work, output)?;
    println!("{report}");
    Ok(())
}
