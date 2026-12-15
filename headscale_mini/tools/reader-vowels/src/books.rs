//! Add annotated editions to a previously verified library without rescanning
//! its Hebrew, replacing its Sefaria editions, or importing editorial worksheets.
use super::*;
use reader_snapshot::{MapId, RawEntry, SnapshotBuilder};
use std::collections::{BTreeMap, BTreeSet};

const IH: &str = "Iggeres HaShmad";
const MH: &str = "Sefer Milchamot Hashem";

fn source(dir: &Path, name: &str) -> Result<Value> {
    let sums = fs::read_to_string(dir.join("SHA256SUMS"))?;
    let bytes = fs::read(dir.join(name))?;
    let expected = format!("{}  {name}", sha(&bytes));
    ensure!(
        sums.lines().filter(|l| *l == expected).count() == 1,
        "changed source {name}"
    );
    Ok(serde_json::from_slice(&bytes)?)
}
fn cell<'a>(book: &'a Value, sheet: &str, col: char, n: usize) -> Result<&'a str> {
    let p = &book["sheets"][sheet]["cells"][format!("{col}{n}")];
    if p.is_null() {
        return Ok("");
    }
    p["value"]
        .as_str()
        .with_context(|| format!("expected text at {sheet} {col}{n}"))
}
fn reading(book: &Value, col: char, n: usize) -> Result<&str> {
    cell(book, "Reading", col, n)
}
fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn flat(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Debug, Clone)]
struct Note {
    id: String,
    text: String,
}
#[derive(Debug)]
struct Entry {
    anchor: String,
    reference: String,
    hebrew: String,
    // Only an explicitly edited reading bypasses the standard word engine.
    editorial_latin: Option<String>,
    english: String,
    notes: Vec<Note>,
}
struct Book {
    title: &'static str,
    hebrew: &'static str,
    aliases: &'static [&'static str],
    edition: &'static str,
    parts: BTreeMap<usize, Vec<Entry>>,
}
impl Book {
    fn push(&mut self, section: usize, e: Entry) -> Result<()> {
        ensure!(
            [&e.hebrew, &e.english].iter().all(|s| !s.trim().is_empty())
                && e.editorial_latin
                    .as_ref()
                    .is_none_or(|s| !s.trim().is_empty()),
            "empty text at {}",
            e.anchor
        );
        self.parts.entry(section).or_default().push(e);
        Ok(())
    }
    fn size(&self) -> usize {
        self.parts.values().map(Vec::len).sum()
    }
    fn notes(&self) -> usize {
        self.parts.values().flatten().map(|v| v.notes.len()).sum()
    }
    fn meta(&self) -> Value {
        json!({"title":self.title,"heTitle":self.hebrew,"categories":["Ben’s Editions"],"heCategories":["מהדורות בן"],"aliases":self.aliases,"heAliases":[self.hebrew],"sections":self.parts.len()})
    }
    fn versions(&self) -> Value {
        Value::Array(["he","en"].into_iter().map(|slot|{
            let id=&sha(format!("Reader edition v1/{}/{slot}",self.title).as_bytes())[..32];
            let lang=if slot=="he"{"Pointed Hebrew"}else{"English with footnotes"};
            json!({"id":id,"title":format!("{} · {lang}",self.edition),"slot":slot,"language":slot,"actual":slot,"provenance":self.edition,"credit":"Ben"})
        }).collect())
    }
}
fn iggeres(dir: &Path) -> Result<Book> {
    let data = source(dir, "iggeres.json")?;
    let mut notes = BTreeMap::new();
    for row in 2..=51 {
        let [id, anchor, topic, body, link] =
            ['A', 'B', 'C', 'D', 'E'].map(|c| cell(&data, "Source notes", c, row));
        let id = id?;
        ensure!(id == format!("HC{:02}", row - 1), "bad note ID");
        let note = Note {
            id: id.into(),
            text: format!("{}\n\n{}\n{}", body?, topic?, link?),
        };
        ensure!(
            notes.insert(anchor?, note).is_none(),
            "duplicate source note"
        );
    }
    let mut book = Book {
        title: IH,
        hebrew: "איגרת השמד",
        aliases: &[
            IH,
            "Iggeret HaShmad",
            "Iggeret HaShemad",
            "Iggeres HaShemad",
            "Igeret Hashmad",
            "Epistle on Martyrdom",
            "אגרת השמד",
        ],
        edition: "Ben’s edition, Geiger 1850",
        parts: BTreeMap::new(),
    };
    let mut ids = BTreeSet::new();
    for row in 2..=100 {
        let anchor = reading(&data, 'A', row)?;
        ensure!(
            ids.insert(anchor)
                && anchor.ends_with(&format!("-{:03}", row - 1))
                && anchor == cell(&data, "Editorial review", 'A', row)?,
            "bad alignment {anchor}"
        );
        let page = anchor
            .strip_prefix("IH-G1850-P")
            .and_then(|s| s.split_once('L'))
            .context("page ID")?
            .0
            .parse::<usize>()?;
        ensure!((3..=13).contains(&page), "unexpected printed page");
        let section = page - 2;
        let note = notes.remove(anchor);
        ensure!(
            note.as_ref().map_or("", |v| v.id.as_str()) == reading(&data, 'F', row)?,
            "note link mismatch {anchor}"
        );
        book.push(
            section,
            Entry {
                anchor: anchor.into(),
                reference: format!("{} {section}:{}", book.title, row - 1),
                hebrew: reading(&data, 'C', row)?.into(),
                editorial_latin: Some(reading(&data, 'D', row)?.into()),
                english: reading(&data, 'E', row)?.into(),
                notes: note.into_iter().collect(),
            },
        )?;
    }
    ensure!(
        book.parts.len() == 11 && book.notes() == 50 && notes.is_empty() && book.size() == 99,
        "incomplete epistle"
    );
    Ok(book)
}

fn tagged(v: &str) -> Result<Vec<(&str, &str)>> {
    if v.trim().is_empty() {
        return Ok(vec![]);
    }
    v.trim()
        .strip_prefix('[')
        .context("untagged note")?
        .split("\n[")
        .map(|p| {
            let (id, txt) = p.trim().split_once("] ").context("note syntax")?;
            ensure!(
                id.starts_with("HC")
                    && id.len() == 4
                    && id[2..].chars().all(|c| c.is_ascii_digit())
                    && !txt.is_empty(),
                "note key"
            );
            Ok((id, txt))
        })
        .collect()
}

fn milchamot(dir: &Path) -> Result<Book> {
    let data = source(dir, "milchamot.json")?;
    let anchors = source(dir, "alignment.json")?;
    let annotations = source(dir, "reading-notes.json")?;
    let mut inline = BTreeMap::new();
    for note in annotations["notes"].as_array().context("cell notes")? {
        let row = note["row"].as_u64().context("cell row")? as usize;
        ensure!(
            note["passage"] == cell(&data, "Corrected English", 'A', row)?,
            "cell note anchor mismatch"
        );
        ensure!(
            inline
                .insert((row, field(note, "column")?), field(note, "body")?)
                .is_none(),
            "duplicate cell note"
        );
    }
    let mut book = Book {
        title: MH,
        hebrew: "ספר מלחמות השם",
        aliases: &[
            MH,
            "Milchamot Hashem",
            "Milhamot Hashem",
            "Michamot Hashem",
            "The Book of the Wars of Hashem",
            "מלחמות השם",
        ],
        edition: "Ben’s aligned edition",
        parts: BTreeMap::new(),
    };
    ensure!(
        cell(&data, "Corrected English", 'A', 2)? == "MH-TITLE-001",
        "no title"
    );
    book.push(
        1,
        Entry {
            anchor: "MH-TITLE-001".into(),
            reference: format!("{MH} 1:Title"),
            hebrew: reading(&data, 'A', 2)?.into(),
            editorial_latin: None,
            english: reading(&data, 'C', 2)?.into(),
            notes: vec![],
        },
    )?;
    let mut seen = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let mut next = 3;
    let mut pron = 0;
    let records = anchors["records"].as_array().context("alignment")?;
    ensure!(records.len() == 258, "incomplete alignment");
    for record in records {
        let section = record["native_indices"][0].as_u64().context("chapter")? as usize;
        let verse = record["native_indices"][1].as_u64().context("passage")? as usize;
        let segments = record["parts"].as_array().context("parts")?;
        for (i, part) in segments.iter().enumerate() {
            let row = part["sheet_row"].as_u64().context("sheet row")? as usize;
            let anchor = field(part, "id")?;
            let prefix = format!("MH-SEF-{section:02}-{verse:03}");
            ensure!(
                next == row
                    && ids.insert(anchor)
                    && (anchor == prefix || anchor == format!("{prefix}-P{:02}", i + 1))
                    && anchor == cell(&data, "Corrected English", 'A', row)?,
                "alignment mismatch {anchor} at {row}"
            );
            next += 1;
            let mut notes = Vec::new();
            let history = tagged(reading(&data, 'D', row)?)?;
            let sources = tagged(reading(&data, 'E', row)?)?;
            let labels = tagged(inline.remove(&(row, "D")).unwrap_or(""))?;
            ensure!(
                history.len() == sources.len() && history.len() == labels.len(),
                "inconsistent notes at {anchor}"
            );
            for (((id, body), (source_id, source)), (label_id, label)) in
                history.into_iter().zip(sources).zip(labels)
            {
                ensure!(
                    id == source_id && id == label_id && seen.insert(id),
                    "conflicting footnote {id}"
                );
                let (key, source) = source.split_once(" · ").context("source key")?;
                let (match_key, hebrew) = label.split_once(" · ").context("anchor key")?;
                ensure!(
                    match_key == key && key.starts_with(&format!("{anchor}:")),
                    "note not bound to its passage {id}"
                );
                notes.push(Note {
                    id: id.into(),
                    text: format!("{hebrew}\n{body}\n\n{source}"),
                });
            }
            if let Some(body) = inline.remove(&(row, "B")) {
                ensure!(body.contains(anchor), "pronunciation note does not match");
                pron += 1;
                notes.push(Note {
                    id: format!("P{pron}"),
                    text: body.to_owned(),
                });
            }
            let suffix = if segments.len() == 1 {
                format!("{verse}")
            } else {
                format!("{verse}:{}", i + 1)
            };
            book.push(
                section,
                Entry {
                    anchor: anchor.to_owned(),
                    reference: format!("{MH} {section}:{suffix}"),
                    hebrew: reading(&data, 'A', row)?.into(),
                    editorial_latin: None,
                    english: reading(&data, 'C', row)?.into(),
                    notes,
                },
            )?;
        }
    }
    ensure!(
        inline.is_empty()
            && seen.len() == 89
            && pron == 11
            && book.parts.len() == 10
            && book.size() == 645
            && book.notes() == 100,
        "incomplete annotated book"
    );
    Ok(book)
}

impl Entry {
    fn as_row(&self, he: &str, en: &str) -> Value {
        let mut english = escape(&self.english);
        for n in &self.notes {
            english.push_str(&format!(
                "<sup class=\"footnote-marker\">{}</sup><i class=\"footnote\">{}</i>",
                escape(&n.id),
                escape(&n.text)
            ));
        }
        let mut row = json!({"ref":self.reference,"he":he,"en":en,
            "texts":[[he,escape(&self.hebrew)],[en,english]],"source_id":self.anchor});
        if let Some(latin) = &self.editorial_latin {
            row["latin"] = json!({(he):[latin,latin]});
            row["author_latin_v1"] = json!(he);
        }
        row
    }
}
type Changes = BTreeMap<Vec<u8>, RawEntry>;
fn insert(out: &mut Changes, family: &str, item: Packed) -> Result<Value> {
    let handle = item.handle.clone();
    let key = if family == "root" {
        store::ROOT.into()
    } else {
        store::path(family, &handle)?
    };
    let row = item.into_row(key)?;
    ensure!(
        out.insert(row.key.clone(), row).is_none(),
        "repeated object key"
    );
    Ok(handle)
}
fn pack(book: &Book, out: &mut Changes, cache: &mut Cache, counts: &mut Counts) -> Result<Value> {
    let editions = book.versions();
    let he = field(&editions[0], "id")?;
    let en = field(&editions[1], "id")?;
    let hebrew = HashSet::from([he.to_owned()]);
    let mut sections = Vec::new();
    for (&section, rows) in &book.parts {
        let label = format!("{} {section}", book.title);
        let mut part = json!({"schema":1,"kind":"passage","book":book.title,"ref":label,
            "rows":rows.iter().map(|r|r.as_row(he,en)).collect::<Vec<_>>()});
        let key = flags::key(book.title, &label);
        let old = cache.batch(&[key])?;
        let (stats, next) = flags::annotate(std::slice::from_mut(&mut part), &hebrew, &old[0])?;
        if let Some(data) = next {
            cache.store(key, data)?;
        }
        counts.merge(&stats);
        for (entry, r) in rows
            .iter()
            .zip(part["rows"].as_array_mut().context("passages")?)
        {
            if entry.editorial_latin.is_none() {
                // Each complete source row above is [Hebrew, English].
                // Generate from its verified Hebrew before splitting into parts.
                let marker = field(r, "vowels_v1")?
                    .chars()
                    .next()
                    .context("missing Hebrew marker")?;
                if marker == '1' {
                    let raw = r["texts"][0][1].as_str().context("Hebrew source")?;
                    let reading = reader_gpu::project_source_with_marker(raw, marker)
                        .map_err(anyhow::Error::msg)?
                        .with_context(|| format!("empty projection at {}", entry.anchor))?;
                    r["latin"] = json!({(he):reading});
                }
            } else if r.get("latin").is_none() {
                r.as_object_mut().context("row")?.remove("author_latin_v1");
            }
        }
        let mut pieces = vec![];
        encode_passage(part, &mut pieces)?;
        let parts = pieces
            .into_iter()
            .map(|p| insert(out, "passages", p))
            .collect::<Result<Vec<_>>>()?;
        sections.push(json!({"ref":label,"parts":parts,"leaves":rows.len()}));
    }
    let idx = insert(
        out,
        "catalog",
        Packed::encode(
            &json!({"schema":1,"kind":"sections","book":book.title,"sections":sections}),
        )?,
    )?;
    let mut meta = book.meta();
    let mut work = meta.clone();
    work["kind"] = json!("work");
    work["schema"] = json!(1);
    work["editions"] = editions;
    work["index"] = json!([idx]);
    meta["work"] = insert(out, "catalog", Packed::encode(&work)?)?;
    Ok(meta)
}
fn raw(db: &Snapshot, path: &str) -> Result<Vec<u8>> {
    let item = reader_snapshot::api::read(db, path)?;
    ensure!(item.code == 200, "not reachable {path}");
    Ok(item.body)
}
fn read(db: &Snapshot, handle: &Value, kind: &str) -> Result<Value> {
    let bytes = raw(
        db,
        &store::path(
            if kind == "passage" {
                "passages"
            } else {
                "catalog"
            },
            handle,
        )?,
    )?;
    ensure!(sha(&bytes) == handle["sha256"], "object digest");
    let obj: Value = serde_json::from_slice(&bytes)?;
    ensure!(
        obj["schema"] == 1 && obj["kind"] == kind,
        "wrong object kind"
    );
    Ok(obj)
}
fn check(db: &Snapshot, books: &[Book], fonts: Option<&reader_gpu::Fonts>) -> Result<Vec<Value>> {
    let root: Value = serde_json::from_slice(&raw(db, store::ROOT)?)?;
    let catalog = read(
        db,
        root["catalog"]
            .as_array()
            .and_then(|x| x.last())
            .context("book index")?,
        "catalog",
    )?;
    let mut stats = vec![];
    for book in books {
        let summary = catalog["works"]
            .as_array()
            .context("catalog")?
            .iter()
            .find(|w| w["title"] == book.title)
            .context("edition omitted from catalog")?;
        let work = read(db, &summary["work"], "work")?;
        ensure!(
            work["title"] == book.title && work["editions"] == book.versions(),
            "lost work"
        );
        let section_index = read(db, &work["index"][0], "sections")?;
        let sections = section_index["sections"].as_array().context("sections")?;
        ensure!(sections.len() == book.parts.len(), "missing sections");
        let mut note_count = 0;
        let mut marked = 0;
        let mut generated = 0;
        for (idx, section) in sections.iter().enumerate() {
            let mut pieces = vec![];
            for handle in section["parts"].as_array().context("handles")? {
                let bytes = raw(db, &store::path("passages", handle)?)?;
                pieces.push(json!({"handle":handle,"body":String::from_utf8(bytes)?}));
            }
            let pkt = serde_json::to_vec(
                &json!({"format":"public-v1","book":book.title,"ref":section["ref"],
                "section":idx,"editions":work["editions"],"parts":pieces,"he":"","en":""}),
            )?;
            let chapter = reader_gpu::library::parse_packet(&pkt).map_err(anyhow::Error::msg)?;
            let stored = reader_gpu::library::verify_packet(&pkt).map_err(anyhow::Error::msg)?;
            let rows = &book.parts[&(idx + 1)];
            ensure!(rows.len() == chapter.verses.len(), "passage count");
            if let Some(fonts) = fonts {
                check_screen(&chapter, fonts)?;
            }
            ensure!(stored.verses.len() == rows.len(), "stored passage count");
            for ((expected, got), saved) in rows.iter().zip(chapter.verses).zip(stored.verses) {
                ensure!(
                    expected.reference == got.reference
                        && flat(&expected.hebrew) == flat(&got.hebrew),
                    "Hebrew changed {}",
                    expected.anchor
                );
                let mut expected_english = expected.english.clone();
                let notes = &got.footnotes[2];
                ensure!(
                    notes.len() == expected.notes.len(),
                    "note count {}",
                    expected.anchor
                );
                for (note, parsed) in expected.notes.iter().zip(notes) {
                    expected_english.push_str(&note.id);
                    ensure!(
                        note.id == parsed.number && flat(&note.text) == flat(&parsed.text),
                        "footnote changed {} {}",
                        expected.anchor,
                        note.id
                    );
                    note_count += 1;
                }
                ensure!(
                    flat(got.english.as_deref().unwrap_or_default()) == flat(&expected_english),
                    "translation changed {}",
                    expected.anchor
                );
                if got.vowel_eligibility == Some('1') {
                    if let Some(latin) = &expected.editorial_latin {
                        ensure!(
                            &got.plain == latin && &got.display == latin,
                            "editorial Latin changed {}",
                            expected.anchor
                        );
                    } else {
                        ensure!(
                            !got.h_words.is_empty()
                                && got.h_words.len() == got.l_plain.len()
                                && got.h_words.len() == got.l_display.len()
                                && got
                                    .h_words
                                    .iter()
                                    .map(String::as_str)
                                    .eq(got.hebrew.split_whitespace())
                                && !got.plain.trim().is_empty(),
                            "missing source alignment {}",
                            expected.anchor
                        );
                        generated += 1;
                    }
                    ensure!(
                        saved.plain == got.plain && saved.display == got.display,
                        "stored reading differs from screen at {}",
                        expected.anchor
                    );
                    marked += 1;
                } else {
                    ensure!(
                        got.plain.is_empty() && got.display.is_empty(),
                        "unfiltered row"
                    );
                }
            }
        }
        ensure!(note_count == book.notes(), "lost annotations");
        stats.push(json!({"title":book.title,"sections":sections.len(),"rows":book.size(),"footnotes":note_count,
                          "latin":marked,"generated":generated,"latin_skipped":book.size()-marked}));
    }
    Ok(stats)
}
/// Copy in key order with O(new editions + one shard) memory. Supersede
/// only the root and its previous final page. Never write to the source.
fn merge(db: &Snapshot, dest: &Path, mut changes: Changes, retired: &str) -> Result<()> {
    let mut output = SnapshotBuilder::create(dest)?;
    let mut old = db
        .raw_rows(MapId::Objects)
        .filter(|r| !matches!(r,Ok(e) if e.key==retired.as_bytes()))
        .peekable();
    let mut changed = false;
    output.add_map(
        MapId::Objects,
        std::iter::from_fn(|| {
            if let Some(Ok(entry)) = old.peek()
                && let Some((next, _)) = changes.first_key_value()
            {
                if *next < entry.key {
                    return changes.pop_first().map(|(_, r)| Ok(r));
                }
                if *next == entry.key {
                    if next != store::ROOT.as_bytes() || changed {
                        return Some(Err(anyhow::anyhow!("source object collision")));
                    }
                    changed = true;
                    old.next();
                    return changes.pop_first().map(|(_, r)| Ok(r));
                }
            }
            old.next()
                .or_else(|| changes.pop_first().map(|(_, r)| Ok(r)))
        }),
    )?;
    ensure!(changed && changes.is_empty(), "catalog root not replaced");
    for id in MapId::ALL.into_iter().filter(|m| *m != MapId::Objects) {
        output.add_map(id, db.raw_rows(id))?;
    }
    output.finish()
}

pub fn publish(args: &[PathBuf]) -> Result<()> {
    let [base, pin, dir, cache, dest] = args else {
        anyhow::bail!("editions BASE_DIR BASE_PIN EDITIONS_SOURCE CACHE.redb NEW_DIR")
    };
    let books = [iggeres(dir)?, milchamot(dir)?];
    ensure!(!dest.try_exists()?, "target already exists");
    let original = base.join("snapshot");
    let sum = sha(&fs::read(original.join("manifest.bin"))?);
    ensure!(sum == pin.to_string_lossy(), "base pin mismatch");
    let db = Snapshot::open(&original)?;
    let mut root: Value = serde_json::from_slice(&raw(&db, store::ROOT)?)?;
    let mut seen = BTreeSet::new();
    for h in root["catalog"].as_array().context("root catalog")? {
        let index = read(&db, h, "catalog")?;
        for w in index["works"].as_array().context("works")? {
            ensure!(
                seen.insert(field(w, "title")?.to_owned()),
                "duplicate title in base"
            );
        }
    }
    ensure!(
        root["works"] == seen.len() && books.iter().all(|b| !seen.contains(b.title)),
        "unexpected input book count or existing author edition"
    );
    let mut cache = Cache::open(cache)?;
    let mut changes = Changes::new();
    let mut counts = Counts::default();
    let summaries = books
        .iter()
        .map(|b| pack(b, &mut changes, &mut cache, &mut counts))
        .collect::<Result<Vec<_>>>()?;
    // Keep first launch to the same number of round trips. Only split if
    // appending the two books really would overflow the final catalog page.
    let pages = root["catalog"].as_array_mut().context("root")?;
    let last = pages.last_mut().context("empty catalog")?;
    let mut page = read(&db, last, "catalog")?;
    page["works"]
        .as_array_mut()
        .context("last page")?
        .extend(summaries.iter().cloned());
    let mut remap = HashMap::new();
    let mut retired = String::new();
    if serde_json::to_vec(&page)?.len() <= CAP {
        retired = store::path("catalog", last)?;
        *last = insert(&mut changes, "catalog", Packed::encode(&page)?)?;
        remap.insert(retired.clone(), store::path("catalog", last)?);
    } else {
        pages.push(insert(
            &mut changes,
            "catalog",
            Packed::encode(&json!({"schema":1,"kind":"catalog","works":summaries}))?,
        )?);
    }
    root["works"] = json!(seen.len() + books.len());
    insert(&mut changes, "root", Packed::encode(&root)?)?;
    cache.flush()?;
    drop(cache);
    let temp = tempfile::Builder::new()
        .prefix(".annotated-")
        .tempdir_in(dest.parent().context("output parent")?)?;
    let output = temp.path().join("snapshot");
    eprintln!(
        "Verified both workbooks. Packing {} new reading rows.",
        counts.scanned + counts.reused
    );
    merge(&db, &output, changes, &retired)?;
    let archive = Snapshot::open(&output)?;
    archive.verify_all_shards()?;
    let check_books = check(&archive, &books, None)?;
    let digest = sha(&fs::read(output.join("manifest.bin"))?);
    let mut checks: Value = serde_json::from_slice(&fs::read(base.join("reader-checks.json"))?)?;
    ensure!(checks["snapshot_sha256"] == sum, "mismatched base checks");
    reference(&mut checks, &remap, &archive, &digest)?;
    save_json(&temp.path().join("reader-checks.json"), &checks)?;
    let report = json!({"base_sha256":sum,"snapshot_sha256":digest,"titles":root["works"],"shards":archive.shard_count(),
        "author_editions":check_books, "retained":counts.retained, "removed":counts.removed,"scanned":counts.scanned,
        "reused":counts.reused,"coverage_scanned":counts.measured,"coverage_reused":counts.coverage_reused,
        "verified_responses":checks["results"].as_array().map(Vec::len)});
    save_json(&temp.path().join("report.json"), &report)?;
    fs::rename(temp.path(), dest)?;
    println!("{report}");
    Ok(())
}

fn check_screen(chapter: &reader_gpu::Chapter, fonts: &reader_gpu::Fonts) -> Result<()> {
    for (face, trope) in [(0, false), (1, true)] {
        let config = reader_gpu::Layout {
            width: 720.,
            height: 1600.,
            size: 36.,
            density: 2.,
            face,
            trope,
            hebrew_font: 0,
            english_font: 1,
            columns: [true; 3],
            theme: 0,
        };
        let doc = reader_gpu::reading::build(chapter, config, &Default::default(), fonts)
            .map_err(anyhow::Error::msg)?;
        let mut rendered = vec![String::new(); chapter.verses.len()];
        for item in doc.items.into_iter().filter(|item| item.track == 1) {
            rendered[item.verse].push_str(&item.placed.shape.text);
            rendered[item.verse].push(' ');
        }
        let squeeze = |s: &str| s.split_whitespace().collect::<String>();
        for (i, (v, text)) in chapter.verses.iter().zip(rendered).enumerate() {
            let expected = reader_gpu::copy_text(v, 1, trope);
            if expected.trim().is_empty() {
                ensure!(
                    text.is_empty() && doc.local_widths[i][1] == 0.,
                    "empty Latin lane for {}",
                    v.reference
                );
            } else {
                ensure!(
                    squeeze(&text).ends_with(&squeeze(&expected)),
                    "screen lost Latin for {} (face={face})",
                    v.reference
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires private edition exports and pinned snapshot"]
    fn whole_book_screen_proof() -> Result<()> {
        let dir = PathBuf::from(std::env::var("DATA")?).join("editions");
        let root = PathBuf::from(std::env::var("SNAP")?);
        ensure!(
            sha(&fs::read(root.join("manifest.bin"))?) == std::env::var("PIN")?,
            "wrong library"
        );
        let books = [iggeres(&dir)?, milchamot(&dir)?];
        let fonts = reader_gpu::Fonts::load().map_err(anyhow::Error::msg)?;
        let result = check(&Snapshot::open(&root)?, &books, Some(&fonts))?;
        for row in result {
            eprintln!("{row}");
        }
        Ok(())
    }
}
