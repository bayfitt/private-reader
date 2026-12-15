//! Independently count the stored alternatives and sample real rendered text.
//! Does not recompute eligibility or change the sidecar.
#![forbid(unsafe_code)]
use anyhow::{Context, Result, ensure};
use flate2::read::GzDecoder;
use reader_snapshot::{MapId, Snapshot};
use serde_json::{Value, json};
use std::{collections::BTreeSet, env, io::Read, path::Path};

fn main() -> Result<()> {
    let path = env::args().nth(1).context("usage: inspect SNAPSHOT")?;
    let source = Snapshot::open(Path::new(&path))?;
    let mut seen = BTreeSet::new();
    let (mut keep, mut flag, mut skip, mut empty, mut weak, mut muted, mut marked) =
        (0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    for r in source.raw_rows(MapId::Objects) {
        let r = r?;
        if !r.key.starts_with(b"/api/passages/") {
            continue;
        }
        let mut raw = Vec::new();
        GzDecoder::new(r.payload.as_slice())
            .take(960_001)
            .read_to_end(&mut raw)?;
        ensure!(
            raw.len() as i64 == r.order && raw.len() <= 960_000,
            "length"
        );
        let part: Value = serde_json::from_slice(&raw)?;
        for row in part["rows"].as_array().context("rows")? {
            let marks = row["vowels_v1"].as_str().context("no flags")?;
            let texts = row["texts"].as_array().context("texts")?;
            ensure!(marks.len() == texts.len(), "incorrect flag alignment");
            if let Some(l) = row.get("latin") {
                ensure!(
                    !l.as_object().context("bad Latin")?.is_empty(),
                    "empty placeholder"
                )
            }
            for (pair, m) in texts.iter().zip(marks.bytes()) {
                let id = pair[0].as_str().context("edition")?;
                let lat = row["latin"].get(id);
                if row["ref"] == "Ibn Ezra on Exodus 9:3:2"
                    && pair[1].as_str().is_some_and(|s| s.contains("דֶבֶר"))
                {
                    ensure!(m == b'0' && lat.is_none(), "unpointed commentary retained");
                    println!(
                        "{}",
                        json!({"reference":row["ref"],"has_latin":false,"eligible":false})
                    );
                }
                if m != b'1' {
                    if m == b'0' {
                        skip += 1;
                    }
                    ensure!(lat.is_none(), "Latin attached to ineligible source");
                    continue;
                }
                flag += 1;
                let Some(l) = lat else {
                    empty += 1;
                    continue;
                };
                keep += 1;
                let text = pair[1].as_str().context("hebrew")?;
                let plain = l[0].as_str().context("plain")?;
                let reference = row["ref"].as_str().context("ref")?;
                let book = part["book"].as_str().context("book")?;
                let count = text.chars().filter(|c| matches!(c, 'א'..='ת')).count();
                let vowels = text
                    .chars()
                    .filter(|c| matches!(c, '\u{05b0}'..='\u{05bb}' | '\u{05c7}'))
                    .count()
                    + text.matches("וּ").count();
                if plain.trim().is_empty() {
                    muted += 1
                }
                if l[1]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .any(|c| matches!(c, '\u{0591}'..='\u{05ae}'))
                {
                    marked += 1
                }
                let low = count >= 25 && vowels * 10 < count;
                if low {
                    weak += 1
                }
                let classic = matches!(
                    reference,
                    "Genesis 1:1"
                        | "Deuteronomy 6:4"
                        | "Psalms 23:1"
                        | "Berakhot 2a:1"
                        | "Mishnah Berakhot 1:1"
                        | "Exodus 1:1"
                        | "Proverbs 1:1"
                );
                let key = if classic {
                    reference.to_owned()
                } else if low {
                    format!("weak-{book}")
                } else {
                    book.to_owned()
                };
                if (classic || seen.len() < 12 || (low && seen.len() < 38)) && seen.insert(key) {
                    println!(
                        "{}",
                        json!({"reference":reference,"letters":count,"vowels":vowels,"low":low,"hebrew":text.chars().take(105).collect::<String>(),"plain":plain.chars().take(110).collect::<String>()})
                    );
                }
            }
        }
    }
    println!(
        "{}",
        json!({"eligible_fragments":flag,"suppressed_fragments":skip,"kept":keep,"eligible_without_latin":empty,"sparse_long_retained":weak,"empty_plain":muted,"marked":marked})
    );
    Ok(())
}
