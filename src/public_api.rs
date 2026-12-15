//! Validate public API passage objects against their catalog handles.
use crate::{digest, footnotes, Chapter, Entry, Result, Verse};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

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
    // A private edition can supply an intentionally edited whole reading.
    // It is bound to the same checksummed row as the Hebrew and its flag.
    author_readings: HashSet<String>,
    vowel_markers: HashMap<String, char>,
    unmarked_editions: std::collections::HashSet<String>,
    notes: Vec<String>,
}

fn apply_vowels_v1(
    row: &Value,
    texts: &[Value],
    editions: &HashMap<&str, (&str, &str)>,
    passage: &mut Passage,
) -> Result<()> {
    let mut text_ids = Vec::with_capacity(texts.len());
    let mut seen_ids = HashSet::with_capacity(texts.len());
    for pair in texts {
        let pair = pair.as_array().filter(|pair| pair.len() == 2)
            .ok_or("Invalid API text alternative")?;
        let id = pair[0].as_str().filter(|id| editions.contains_key(id))
            .ok_or("Unknown API edition")?;
        if pair[1].as_str().is_none() || !seen_ids.insert(id) {
            return Err("Invalid or duplicate API text alternative".into());
        }
        text_ids.push(id);
    }
    if let Some(marker_value) = row.get("vowels_v1") {
        let marker_text = marker_value.as_str().ok_or("Invalid v1 vowel marker")?;
        let markers: Vec<char> = marker_text.chars().collect();
        if markers.len() != text_ids.len()
            || markers.iter().any(|marker| !matches!(marker, '1' | '0' | '-'))
        {
            return Err("V1 vowel marker count or value differs from text alternatives".into());
        }
        for (id, marker) in text_ids.iter().copied().zip(markers) {
            let slot = editions.get(id).map(|(_, slot)| *slot).unwrap_or("");
            if slot != "he" && marker != '-' {
                return Err("Non-Hebrew API text has a Hebrew vowel marker".into());
            }
            if passage.unmarked_editions.contains(id) {
                passage.vowel_markers.remove(id);
                continue;
            }
            if passage.vowel_markers.get(id).is_some_and(|known| *known != marker) {
                return Err("V1 vowel marker differs across source chunks".into());
            }
            passage.vowel_markers.insert(id.to_owned(), marker);
        }
    } else {
        // Old cached objects have no persisted eligibility. They stay readable
        // in Hebrew, but saved Latin is never rescanned on a read.
        for id in text_ids {
            passage.unmarked_editions.insert(id.to_owned());
            passage.vowel_markers.remove(id);
        }
    }
    Ok(())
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
            let texts = row["texts"].as_array().ok_or("Missing API text alternatives")?;
            apply_vowels_v1(row, texts, &edition_names, passage)?;
            for pair in texts {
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
                    if row["author_latin_v1"].as_str() == Some(id.as_str()) {
                        if plain != marked
                            || plain.trim().is_empty()
                            || plain.chars().any(|c| matches!(c, '\u{e000}'..='\u{f8ff}' | '\u{0591}'..='\u{05af}' | '\u{05bd}'))
                            || !passage.author_readings.insert(id.clone())
                        {
                            return Err("Bad editorial reading".into());
                        }
                    }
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
        let vowel_eligibility = he.and_then(|id| row.vowel_markers.get(id).copied())
            .or_else(|| he.filter(|id| row.unmarked_editions.contains(*id))
                .map(|_| crate::vowel_eligibility::legacy_eligibility(&hebrew).marker()));
        let mut verse = Verse {
            library_source: true,
            reference,
            hebrew,
            vowel_eligibility,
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
            // Offline copies of the first Milchamot edition contain an old
            // paragraph-only reading. Use the ordinary per-word projection.
            // New packets already use the standard schema.
            const LEGACY_PROJECTED_EDITION: &str = "5e28c44150036bff1bfce8c8276fd6b6";
            let author = he.is_some_and(|id| {
                id != LEGACY_PROJECTED_EDITION && row.author_readings.contains(id)
            }) && attested.is_some();
            if verse.vowel_eligibility == Some('1') && project && !author {
                // The object's digest authenticates the stored string, but
                // v1 Latin has no source-word boundaries.
                crate::transliteration::fill(&mut verse);
            } else if verse.vowel_eligibility == Some('1') {
                if let Some([plain, marked]) = attested {
                    verse.plain = plain;
                    verse.display = marked;
                }
            } else {
                crate::transliteration::clear_if_uneligible(&mut verse);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{print, reading, Fonts, Layout, Reader};
    use std::{fs, path::PathBuf, sync::{atomic::AtomicBool, OnceLock}};

    fn fonts() -> &'static Fonts {
        static FONTS: OnceLock<Fonts> = OnceLock::new();
        FONTS.get_or_init(|| Fonts::load().unwrap())
    }

    fn layout(columns: [bool; 3]) -> Layout {
        Layout {
            width: 780.,
            height: 800.,
            size: 18.,
            density: 1.,
            face: 0,
            trope: true,
            hebrew_font: 0,
            english_font: 1,
            columns,
            theme: 0,
        }
    }

    fn temp_dir(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("reader-vowels-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn fixture_packet(marker: Option<&str>) -> (Value, Vec<u8>) {
        let he = "11111111111111111111111111111111";
        let en = "22222222222222222222222222222222";
        let mut latin = serde_json::Map::new();
        latin.insert(he.to_owned(), serde_json::json!(["saved plain", "saved marked"]));
        let mut row = serde_json::json!({
            "ref": "Genesis 1:1",
            "he": he,
            "en": en,
            "texts": [[he, "בראשית ברא"], [en, "In the beginning"]]
        });
        row["latin"] = Value::Object(latin);
        if let Some(marker) = marker {
            row["vowels_v1"] = Value::String(marker.to_owned());
        }
        let body = serde_json::json!({
            "schema": 1,
            "kind": "passage",
            "book": "Genesis",
            "ref": "Genesis 1",
            "rows": [row]
        });
        let body_text = body.to_string();
        let sum = digest(body_text.as_bytes());
        let id = sum[..32].to_owned();
        let packet = serde_json::json!({
            "format": "public-v1",
            "book": "Genesis",
            "ref": "Genesis 1",
            "section": 0,
            "he": he,
            "en": en,
            "editions": [
                {"id": he, "title": "Hebrew", "slot": "he"},
                {"id": en, "title": "English", "slot": "en"}
            ],
            "parts": [{
                "handle": {"id": id, "sha256": sum},
                "body": body_text
            }]
        });
        let bytes = serde_json::to_vec(&packet).unwrap();
        (packet, bytes)
    }

    #[test]
    fn cached_edition_gets_the_same_projection_as_new_library_packets() {
        let id = digest(b"Reader edition v1/Sefer Milchamot Hashem/he");
        let letter = digest(b"Reader edition v1/Iggeres HaShmad/he");
        let hebrew = "וַאַלְקַאעִדַה אַלְתַּאנִיַה וַחְדַתֻהֻ";
        let old = "wa-l-qāʿida al-thāniya waḥdatuhu";
        for (edition, editorial, expect_generated) in [
            (&id[..32], true, true),
            (&id[..32], false, true),
            (&letter[..32], true, false),
        ] {
            let (mut packet, _) = fixture_packet(Some("1-"));
            let mut body: Value = serde_json::from_str(packet["parts"][0]["body"].as_str().unwrap()).unwrap();
            packet["he"] = edition.into();
            packet["editions"][0]["id"] = edition.into();
            let row = &mut body["rows"][0];
            row["he"] = edition.into();
            row["texts"][0] = serde_json::json!([edition, hebrew]);
            row["latin"] = serde_json::json!({(edition):[old, old]});
            if editorial {
                row["author_latin_v1"] = edition.into();
            }
            let raw = body.to_string();
            let sha = digest(raw.as_bytes());
            packet["parts"][0] = serde_json::json!({
                "handle":{"id": &sha[..32], "sha256":sha}, "body":raw
            });
            let bytes = serde_json::to_vec(&packet).unwrap();
            let v = parse_packet(packet, &bytes, true).unwrap().verses.remove(0);
            assert_eq!(v.hebrew, hebrew);
            if expect_generated {
                assert_eq!(v.h_words.len(), 3);
                assert_eq!(v.l_plain, ["ṿaalḳaidah", "altaniyah", "ṿacḥdaṣuhu"]);
                assert_eq!(v.l_plain, v.l_display);
                let pair = crate::project_source_with_marker(hebrew, '1').unwrap().unwrap();
                assert_eq!((v.plain, v.display), pair);
            } else {
                assert_eq!(v.plain, old);
                assert!(v.h_words.is_empty());
            }
        }
        assert_eq!(crate::project_source_with_marker(hebrew, '0').unwrap(), None);
    }

    #[test]
    fn persisted_marker_controls_saved_plain_and_marked_transliteration() {
        let (packet, bytes) = fixture_packet(Some("0-"));
        let hidden = parse_packet(packet, &bytes, false).unwrap();
        let verse = &hidden.verses[0];
        assert_eq!(verse.hebrew, "בראשית ברא");
        assert_eq!(verse.vowel_eligibility, Some('0'));
        assert!(verse.plain.is_empty() && verse.display.is_empty());
        assert!(verse.l_plain.is_empty() && verse.l_display.is_empty());

        let (packet, bytes) = fixture_packet(Some("1-"));
        let shown = parse_packet(packet, &bytes, false).unwrap();
        let verse = &shown.verses[0];
        assert_eq!(verse.vowel_eligibility, Some('1'));
        assert_eq!(verse.plain, "saved plain");
        assert_eq!(verse.display, "saved marked");
    }

    #[test]
    fn legacy_rows_fail_closed_and_malformed_markers_are_rejected() {
        let (packet, bytes) = fixture_packet(None);
        let legacy = parse_packet(packet, &bytes, false).unwrap();
        assert_eq!(legacy.verses[0].vowel_eligibility, Some('0'));
        assert!(legacy.verses[0].plain.is_empty() && legacy.verses[0].display.is_empty());

        let (packet, bytes) = fixture_packet(Some("1"));
        assert!(parse_packet(packet, &bytes, false).is_err());

        let (mut packet, _) = fixture_packet(Some("0-"));
        let mut body: Value = serde_json::from_str(packet["parts"][0]["body"].as_str().unwrap()).unwrap();
        body["rows"][0]["texts"][0] = serde_json::json!(["11111111111111111111111111111111"]);
        let body = body.to_string();
        let checksum = digest(body.as_bytes());
        packet["parts"][0]["body"] = Value::String(body);
        packet["parts"][0]["handle"]["id"] = Value::String(checksum[..32].into());
        packet["parts"][0]["handle"]["sha256"] = Value::String(checksum);
        let bytes = serde_json::to_vec(&packet).unwrap();
        assert!(parse_packet(packet, &bytes, false).is_err());
    }

    #[test]
    fn suppressed_latin_has_no_blank_screen_copy_or_print_lane_and_falls_back_when_solo() {
        let (packet, bytes) = fixture_packet(Some("0-"));
        let chapter = parse_packet(packet, &bytes, false).unwrap();
        let verse = &chapter.verses[0];
        let hebrew = verse.hebrew.clone();
        let compact_hebrew = hebrew.replace(' ', "");
        assert!(verse.plain.is_empty() && verse.display.is_empty());

        for columns in [[true, true, false], [false, true, false]] {
            let config = layout(columns);
            let reading = reading::build(&chapter, config, &reading::Options::default(), fonts()).unwrap();
            let track = if columns[0] { 0 } else { 1 };
            let reading_text = reading.items.iter().filter(|item| item.track == track)
                .map(|item| item.placed.shape.text.as_str()).collect::<Vec<_>>().join(" ");
            assert!(reading_text.replace(' ', "").contains(&compact_hebrew));
            assert!(!reading.items.iter().any(|item| item.placed.shape.text.contains("saved plain")
                || item.placed.shape.text.contains("saved marked")));
            if columns[0] {
                assert!(reading.enabled[0]);
                assert!(!reading.enabled[1]);
                assert!(!reading.items.iter().any(|item| item.track == 1));
                assert_eq!(reading::visible_texts(verse, config), [hebrew.as_str(), "", ""]);
            } else {
                assert!(!reading.enabled[0]);
                assert!(reading.enabled[1]);
                assert!(reading.items.iter().any(|item| item.track == 1));
                let hebrew_items = reading.items.iter().filter(|item| item.track == 1
                    && item.placed.shape.text.chars().any(|ch| ('\u{05d0}'..='\u{05ea}').contains(&ch)));
                assert!(hebrew_items.clone().next().is_some());
                assert!(hebrew_items.into_iter().all(|item|
                    item.placed.shape.glyphs.iter().all(|glyph| glyph.font == config.hebrew_font)));
                assert_eq!(reading::visible_texts(verse, config), ["", hebrew.as_str(), ""]);
            }

            let mut reader = Reader::new(chapter.clone(), 1, config, fonts()).unwrap();
            let scene = reader.scene(fonts()).unwrap();
            let scene_text = scene.text.iter().map(|placed| placed.shape.text.as_str()).collect::<String>();
            assert!(scene_text.replace(' ', "").contains(&compact_hebrew));
            assert!(!scene.text.iter().any(|placed| placed.shape.text.contains("saved plain")
                || placed.shape.text.contains("saved marked")));
            assert_eq!(reader.copy(1), if columns[0] { "" } else { hebrew.as_str() });

            let mut selection_reader = Reader::new_reading(
                chapter.clone(), 1, config, reading::Options::default(), fonts(),
            ).unwrap();
            selection_reader.viewport(0., true);
            let selection_scene = selection_reader.scene(fonts()).unwrap();
            let source_y = selection_scene.text.iter()
                .find(|placed| placed.shape.text.chars().any(|ch| ('\u{05d0}'..='\u{05ea}').contains(&ch)))
                .unwrap().baseline - selection_reader.scroll;
            assert!(selection_reader.select_verse(source_y));
            let copied_selection = selection_reader.copy_selection();
            assert!(copied_selection.contains(&hebrew));
            assert!(!copied_selection.contains("saved plain") && !copied_selection.contains("saved marked"));
        }

        for (case, columns) in [[true, true, false], [false, true, false]].into_iter().enumerate() {
            let root = temp_dir(&format!("print-{case}"));
            let source = root.join("verse.json");
            fs::write(&source, serde_json::to_vec(&chapter.verses).unwrap()).unwrap();
            let output = root.join("pages");
            let snapshot = print::paginate(
                &[source],
                print::Settings { columns, ..Default::default() },
                &output,
                fonts(),
                &AtomicBool::new(false),
            ).unwrap();
            let page = print::read_page(&snapshot, 1).unwrap();
            assert_eq!(page.text.iter().filter(|placed| placed.shape.text.contains(&hebrew)).count(), 1);
            assert!(page.text.iter().all(|placed| !placed.shape.text.trim().is_empty()));
            assert!(!page.text.iter().any(|placed| placed.shape.text.contains("saved plain")
                || placed.shape.text.contains("saved marked")));
            assert!(page.text.iter().filter(|placed| placed.shape.text.contains(&hebrew))
                .all(|placed| placed.shape.glyphs.iter().all(|glyph| glyph.font == crate::DEFAULT_HEBREW_FONT)));
            fs::remove_dir_all(root).unwrap();
        }
    }
}
