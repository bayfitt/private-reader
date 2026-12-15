//! The sidecar tracks exact source bytes and a rule version. A different
//! Latin renderer, notes, and the current spelling of the Latin are not inputs.
use crate::field;
use anyhow::{Context, Result, ensure};
use reader_gpu::{
    vowel_coverage_for_source,
    vowel_eligibility::{VOWEL_RULE_VERSION, enough_vowels},
    vowel_marker_for_source,
};
use redb::{Database, TableDefinition};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};
type Hash = [u8; 32];
const V1: TableDefinition<&[u8; 32], &[u8]> = TableDefinition::new("hebrew-head-v1");
// V2 persists the v1 result and a pair of word counts. No renderer setting
// or coverage threshold participates in the cache key.
const V2: TableDefinition<&[u8; 32], &[u8]> = TableDefinition::new("hebrew-head-and-coverage-v1");

const _: () = assert!(VOWEL_RULE_VERSION == 1);

#[derive(Default, Debug)]
pub struct Counts {
    pub scanned: usize,
    pub reused: usize,
    pub measured: usize,
    pub coverage_reused: usize,
    pub sparse: usize,
    pub unpointed: usize,
    pub eligible: usize,
    pub other: usize,
    pub removed: usize,
    pub retained: usize,
    pub parts: usize,
    pub sections: usize,
}
impl Counts {
    pub fn merge(&mut self, a: &Self) {
        self.scanned += a.scanned;
        self.reused += a.reused;
        self.measured += a.measured;
        self.coverage_reused += a.coverage_reused;
        self.sparse += a.sparse;
        self.unpointed += a.unpointed;
        self.eligible += a.eligible;
        self.other += a.other;
        self.removed += a.removed;
        self.retained += a.retained;
        self.parts += a.parts;
        self.sections += a.sections;
    }
}
pub struct Cache {
    db: Database,
    pending: Vec<(Hash, Vec<u8>)>,
    bytes: usize,
}
pub fn key(book: &str, section: &str) -> Hash {
    let mut hasher =
        blake3::Hasher::new_derive_key("private reader section keys for vowel flags v1");
    hasher
        .update(&(book.len() as u64).to_be_bytes())
        .update(book.as_bytes())
        .update(section.as_bytes());
    *hasher.finalize().as_bytes()
}
impl Cache {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Database::create(path)?;
        let write = db.begin_write()?;
        write.open_table(V1)?;
        write.open_table(V2)?;
        write.commit()?;
        Ok(Self {
            db,
            pending: Vec::new(),
            bytes: 0,
        })
    }
    pub fn batch(&self, keys: &[Hash]) -> Result<Vec<Vec<u8>>> {
        let read = self.db.begin_read()?;
        let legacy = read.open_table(V1)?;
        let table = read.open_table(V2)?;
        keys.iter()
            .map(|k| {
                if let Some(value) = table.get(k)? {
                    return Ok(value.value().to_vec());
                }
                let mut expanded = Vec::new();
                if let Some(v) = legacy.get(k)? {
                    let (rows, left) = v.value().as_chunks::<33>();
                    ensure!(left.is_empty(), "incomplete v1 cache");
                    expanded.reserve(rows.len() * 41);
                    for row in rows {
                        expanded.extend_from_slice(row);
                        expanded.extend([0; 8]);
                    }
                }
                Ok(expanded)
            })
            .collect()
    }
    pub fn store(&mut self, key: Hash, bytes: Vec<u8>) -> Result<()> {
        self.bytes += bytes.len();
        self.pending.push((key, bytes));
        if self.pending.len() >= 4096 || self.bytes >= 4 * 1024 * 1024 {
            self.flush()?;
        }
        Ok(())
    }
    pub fn flush(&mut self) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let tx = self.db.begin_write()?;
        {
            let mut table = tx.open_table(V2)?;
            for (k, v) in self.pending.drain(..) {
                table.insert(&k, v.as_slice())?;
            }
        }
        tx.commit()?;
        self.bytes = 0;
        Ok(())
    }
}

type ByEdition<T> = HashMap<String, HashMap<String, T>>;

// One (ref, edition) may be split over multiple content-addressed objects.
// Always classify the reassembled source, then annotate all of its fragments.
pub fn annotate(
    parts: &mut [Value],
    he: &HashSet<String>,
    old: &[u8],
) -> Result<(Counts, Option<Vec<u8>>)> {
    let mut stats = Counts {
        parts: parts.len(),
        sections: 1,
        ..Counts::default()
    };
    let mut raw = ByEdition::<String>::new();
    for part in parts.iter() {
        for row in part["rows"].as_array().context("rows")? {
            let label = field(row, "ref")?;
            let map = raw.entry(label.to_owned()).or_default();
            for pair in row["texts"].as_array().context("texts")? {
                let id = pair[0].as_str().context("edition id")?;
                if he.contains(id) {
                    map.entry(id.to_owned())
                        .or_default()
                        .push_str(pair[1].as_str().context("source")?);
                }
            }
        }
    }
    let mut saved = BTreeMap::new();
    let (records, remainder) = old.as_chunks::<41>();
    ensure!(remainder.is_empty(), "bad cached length");
    for record in records {
        ensure!(matches!(record[32], b'0' | b'1' | b'-'), "bad cached flag");
        let n = u32::from_be_bytes(record[33..37].try_into()?);
        let total = u32::from_be_bytes(record[37..].try_into()?);
        ensure!(
            n <= total && (record[32] == b'1' || total == 0),
            "invalid coverage"
        );
        ensure!(
            saved
                .insert(<Hash>::try_from(&record[..32])?, (record[32], n, total))
                .is_none(),
            "duplicate cached key"
        );
    }
    let mut updated = BTreeMap::new();
    let mut marks = ByEdition::<u8>::new();
    for (reference, by_id) in raw {
        let flags = marks.entry(reference.clone()).or_default();
        for (edition, text) in by_id {
            let digest = *blake3::hash(text.as_bytes()).as_bytes();
            let (head, mut n, mut total) =
                if let Some(&known) = updated.get(&digest).or_else(|| saved.get(&digest)) {
                    stats.reused += 1;
                    known
                } else {
                    stats.scanned += 1;
                    (
                        vowel_marker_for_source(&text)
                            .map_err(anyhow::Error::msg)
                            .with_context(|| format!("normalizing {reference}"))?
                            as u8,
                        0,
                        0,
                    )
                };
            let flag = if head == b'1' {
                if total == 0 {
                    stats.measured += 1;
                    (n, total) = vowel_coverage_for_source(&text).map_err(anyhow::Error::msg)?;
                    ensure!(total > 0 && n <= total, "contradictory coverage");
                } else {
                    stats.coverage_reused += 1;
                }
                if enough_vowels(n, total) {
                    b'1'
                } else {
                    stats.sparse += 1;
                    b'0'
                }
            } else {
                head
            };
            match flag {
                b'1' => stats.eligible += 1,
                b'0' => stats.unpointed += 1,
                b'-' => stats.other += 1,
                _ => anyhow::bail!("invalid source marker"),
            };
            updated.insert(digest, (head, n, total));
            flags.insert(edition, flag);
        }
    }
    for part in parts.iter_mut() {
        for row in part["rows"].as_array_mut().context("missing rows")? {
            let flags = &marks[field(row, "ref")?];
            let marker = row["texts"]
                .as_array()
                .context("text pairs")?
                .iter()
                .map(|p| {
                    let key = p[0].as_str().context("edition")?;
                    Ok(*flags.get(key).unwrap_or(&b'-') as char)
                })
                .collect::<Result<String>>()?;
            if let Some(latin) = row.get_mut("latin") {
                let readings = latin.as_object_mut().context("Latin map")?;
                let total = readings.len();
                readings.retain(|k, _| flags.get(k) == Some(&b'1'));
                stats.removed += total - readings.len();
                stats.retained += readings.len();
                if readings.is_empty() {
                    row.as_object_mut().context("row")?.remove("latin");
                }
            }
            row["vowels_v1"] = Value::String(marker);
        }
    }
    let next = if updated == saved {
        None
    } else {
        let mut v = Vec::with_capacity(41 * updated.len());
        for (sum, (flag, n, total)) in updated {
            v.extend_from_slice(&sum);
            v.push(flag);
            v.extend(n.to_be_bytes());
            v.extend(total.to_be_bytes());
        }
        Some(v)
    };
    Ok((stats, next))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn filtered_variant_is_deleted_and_a_changed_renderer_reuses_the_flag() -> Result<()> {
        let mut parts = vec![
            json!({"rows":[{"ref":"Test 1","texts":[["h","אמר רבי דָּבָר"],["e","English"],["pointed","אָמַר רַבִּי"]],"latin":{"h":["bad","bad"],"pointed":["good","good"]},"notes":[1]}]}),
        ];
        let original = parts.clone();
        let he = HashSet::from(["h".into(), "pointed".into()]);
        let (c, cache) = annotate(&mut parts, &he, &[])?;
        assert_eq!((c.scanned, c.removed, c.retained), (2, 1, 1));
        assert_eq!(parts[0]["rows"][0]["vowels_v1"], "0-1");
        assert!(parts[0]["rows"][0]["latin"].get("h").is_none());
        assert_eq!(
            parts[0]["rows"][0]["texts"],
            original[0]["rows"][0]["texts"]
        );
        let cache = cache.unwrap();
        let mut next = original;
        next[0]["rows"][0]["latin"]["h"] = json!(["new", "renderer"]);
        let (c, change) = annotate(&mut next, &he, &cache)?;
        assert_eq!((c.scanned, c.reused), (0, 2));
        assert!(change.is_none());
        assert_eq!(parts, next);
        next[0]["rows"][0]["texts"][0][1] = json!("אָמַר רַב");
        let (c, _) = annotate(&mut next, &he, &cache)?;
        assert_eq!((c.scanned, c.reused), (1, 1));
        assert_eq!(next[0]["rows"][0]["vowels_v1"], "1-1");
        Ok(())
    }
    #[test]
    fn mixed_passages_and_exact_threshold() -> Result<()> {
        let he = HashSet::from(["h".to_string()]);
        for (text, expected) in [
            ("ומלת דֶבֶר שם כלל לא מצאנוהו בפעלים", "0"),
            ("אָב בֵּן גַם דָּג שם", "1"),
            ("אָב בֵּן גַם דג שם", "0"),
            ("אמר רבי דוּגְמָה טוֹבָה הַיּוֹם גַם דָּג אָב בֵּן נֵר", "0"),
        ] {
            let mut parts = vec![
                json!({"rows":[{"ref":"verse","texts":[["h",text]],"latin":{"h":["a","a"]}}]}),
            ];
            let (c, cached) = annotate(&mut parts, &he, &[])?;
            assert_eq!(c.scanned, 1);
            assert_eq!(parts[0]["rows"][0]["vowels_v1"], expected);
            assert_eq!(parts[0]["rows"][0].get("latin").is_some(), expected == "1");
            let (c, no_change) = annotate(&mut parts, &he, &cached.unwrap())?;
            assert!(no_change.is_none());
            assert_eq!((c.scanned, c.measured), (0, 0));
        }
        Ok(())
    }
    #[test]
    fn chunked_source_is_classified_as_a_single_verse() -> Result<()> {
        let he = HashSet::from(["h".into()]);
        let mut parts = vec![
            json!({"rows":[{"ref":"Test","texts":[["h","אָמַר "]]}]}),
            json!({"rows":[{"ref":"Test","texts":[["h","רַבִּי"]]}]}),
        ];
        let (count, _) = annotate(&mut parts, &he, &[])?;
        assert_eq!(count.scanned, 1);
        for part in &parts {
            assert_eq!(part["rows"][0]["vowels_v1"], "1");
        }
        Ok(())
    }
}
