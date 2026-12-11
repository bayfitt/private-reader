//! Validate public API passage objects against their catalog handles.
use crate::{digest, footnotes, Chapter, Entry, Result, Verse};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

pub const MAX_OBJECT: usize = 960_000;

pub fn object_path(family: &str, handle: &Value) -> Result<String> {
    let id = handle["id"].as_str().ok_or("Missing API object ID")?;
    let sum = handle["sha256"]
        .as_str()
        .ok_or("Missing API object checksum")?;
    if !matches!(family, "catalog" | "passages")
        || !hex_id(id, 32)
        || !hex_id(sum, 64)
        || !sum.starts_with(id)
    {
        return Err("Invalid API object handle".into());
    }
    Ok(format!("/api/{family}/{id}.json"))
}

pub fn verified_object(raw: &str, family: &str, handle: &Value) -> Result<Value> {
    object_path(family, handle)?;
    if raw.is_empty() || raw.len() > MAX_OBJECT || digest(raw.as_bytes()) != handle["sha256"] {
        return Err("API object checksum or size differs from its catalog".into());
    }
    let value: Value = serde_json::from_str(raw).map_err(|_| "Invalid reader API object")?;
    if value["schema"] != 1 {
        return Err("Unsupported reader API version".into());
    }
    Ok(value)
}

fn hex_id(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Missing API {key}"))
}

#[derive(Default)]
struct Passage {
    he: Option<String>,
    en: Option<String>,
    values: BTreeMap<String, String>,
    latin: HashMap<String, [String; 2]>,
    notes: Vec<String>,
}

pub(crate) fn parse_packet(packet: Value, bytes: &[u8], project: bool) -> Result<Chapter> {
    let book = text(&packet, "book")?;
    let section = text(&packet, "ref")?;
    let ordinal = packet["section"]
        .as_u64()
        .filter(|n| *n < 1_000_000)
        .ok_or("Invalid API section")? as u32
        + 1;
    let editions = packet["editions"]
        .as_array()
        .ok_or("Missing API edition index")?;
    let mut edition_names = HashMap::new();
    for edition in editions {
        let id = text(edition, "id")?;
        if !hex_id(id, 32)
            || edition_names
                .insert(
                    id,
                    (
                        text(edition, "title")?,
                        edition["slot"].as_str().unwrap_or(""),
                    ),
                )
                .is_some()
        {
            return Err("Invalid API edition index".into());
        }
    }
    let selected = ["he", "en"].map(|slot| packet[slot].as_str().unwrap_or(""));
    for (edition, slot) in selected.into_iter().zip(["he", "en"]) {
        if !edition.is_empty()
            && edition_names
                .get(edition)
                .is_none_or(|(_, actual)| *actual != slot)
        {
            return Err("The selected API edition does not match the language".into());
        }
    }
    let parts = packet["parts"]
        .as_array()
        .filter(|p| !p.is_empty() && p.len() <= 128)
        .ok_or("Missing bounded API passage parts")?;
    let mut positions = HashMap::<String, usize>::new();
    let mut sequence: Vec<(String, Passage)> = Vec::new();
    let mut seen_parts = std::collections::HashSet::new();
    for part in parts {
        let body = verified_object(text(part, "body")?, "passages", &part["handle"])?;
        if body["kind"] != "passage"
            || body["book"] != book
            || body["ref"] != section
            || !seen_parts.insert(part["handle"]["id"].as_str().unwrap())
        {
            return Err("API passage identity differs from its catalog".into());
        }
        for row in body["rows"].as_array().ok_or("Missing API passage rows")? {
            let reference = text(row, "ref")?;
            if reference != section
                && !reference
                    .strip_prefix(section)
                    .is_some_and(|rest| rest.starts_with([':', ' ']))
            {
                return Err("API passage contains a different reference".into());
            }
            let index = *positions.entry(reference.to_owned()).or_insert_with(|| {
                sequence.push((reference.to_owned(), Passage::default()));
                sequence.len() - 1
            });
            let passage = &mut sequence[index].1;
            for (target, slot) in [(&mut passage.he, "he"), (&mut passage.en, "en")] {
                if let Some(id) = row[slot].as_str() {
                    if edition_names
                        .get(id)
                        .is_none_or(|(_, actual)| *actual != slot)
                        || target.as_deref().is_some_and(|known| known != id)
                    {
                        return Err("API default edition differs within a passage".into());
                    }
                    *target = Some(id.to_owned());
                }
            }
            for pair in row["texts"]
                .as_array()
                .ok_or("Missing API text alternatives")?
            {
                let id = pair[0]
                    .as_str()
                    .filter(|id| edition_names.contains_key(id))
                    .ok_or("Unknown API edition")?;
                let value = pair[1].as_str().ok_or("Invalid API source text")?;
                passage
                    .values
                    .entry(id.to_owned())
                    .or_default()
                    .push_str(value);
            }
            if let Some(latin) = row["latin"].as_object() {
                for (id, variants) in latin {
                    let [plain, marked] = serde_json::from_value::<[String; 2]>(variants.clone())
                        .map_err(|_| "Invalid API transliteration")?;
                    passage.latin.insert(id.clone(), [plain, marked]);
                }
            }
            if let Some(notes) = row["notes"].as_array() {
                for note in notes.iter().filter(|n| n["label"] == "Ben’s notes") {
                    passage.notes.push(text(note, "text")?.to_owned());
                }
            }
        }
    }
    let mut verses = Vec::new();
    for (reference, mut row) in sequence {
        if selected == ["", ""] && row.he.is_none() && row.en.is_none() {
            row.en = row.values.keys().next().cloned();
        }
        let he = if selected[0].is_empty() {
            row.he.as_deref()
        } else {
            Some(selected[0])
        };
        let en = if selected[1].is_empty() {
            row.en.as_deref()
        } else {
            Some(selected[1])
        };
        let raw = |id: Option<&str>| {
            id.and_then(|id| row.values.get(id))
                .map_or("", String::as_str)
        };
        let (hebrew, h_bold, h_notes) = footnotes::parse(raw(he))?;
        let (english, e_bold, e_notes) = footnotes::parse(raw(en))?;
        if hebrew.is_empty() && english.is_empty() {
            continue;
        }
        let mut verse = Verse {
            library_source: true,
            reference,
            hebrew,
            english: (!english.is_empty()).then_some(english),
            english_edition: en
                .and_then(|id| edition_names.get(id).map(|(title, _)| (*title).into())),
            bold: [h_bold, vec![], e_bold],
            footnotes: [h_notes, vec![], e_notes],
            embedded_notes: row.notes,
            ..Verse::default()
        };
        if !verse.hebrew.is_empty() {
            let attested = if verse.footnotes[0].is_empty() {
                he.and_then(|id| row.latin.remove(id))
            } else {
                None
            };
            if project {
                // The object's digest authenticates the stored string, but
                // v1 Latin has no source-word boundaries.
                crate::transliteration::fill(&mut verse);
            } else if let Some([plain, marked]) = attested {
                verse.plain = plain;
                verse.display = marked;
            }
        }
        verses.push(verse);
    }
    if verses.is_empty() {
        return Err("This section has no text in the selected editions".into());
    }
    let sum = digest(bytes);
    let edition = selected
        .into_iter()
        .filter_map(|id| edition_names.get(id).map(|(name, _)| *name))
        .collect::<Vec<_>>()
        .join(" / ");
    Ok(Chapter {
        entry: Entry {
            book: book.into(),
            edition,
            chapter: ordinal,
            file: String::new(),
            sha256: sum.clone(),
        },
        body_sha256: sum,
        verses,
    })
}
