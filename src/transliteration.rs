//! Local presentation derived from the exact Hebrew of a verified library packet.
//! Existing plain word proofs keep precedence. The same house engine supplies
//! missing readings and a source-syllable projection for marked text.
use crate::Verse;
use sefaria_transliteration::{transliterate, Schema};
use std::collections::HashMap;
use std::sync::OnceLock;
use unicode_segmentation::UnicodeSegmentation;

pub(crate) fn is_trope(c: char) -> bool {
    matches!(c, '\u{0591}'..='\u{05af}' | '\u{05bd}')
}

pub(crate) fn fill(verse: &mut Verse) {
    let mut words: Vec<_> = verse.hebrew.split_whitespace().collect();
    let mut section_labels = Vec::new();
    while words
        .last()
        .is_some_and(|word| matches!(*word, "{פ}" | "{ס}" | "[פ]" | "[ס]"))
    {
        section_labels.push(words.pop().unwrap().chars().nth(1).unwrap().to_string());
    }
    section_labels.reverse();
    // Only packet readers that have verified the source-to-word proof populate
    // these vectors. In particular, flat shelf text with an equal word count
    // cannot show which Latin words belong to which source token.
    let proved = verse.h_words.iter().map(String::as_str).eq(words.iter().copied())
        && verse.l_plain.len() == words.len();
    verse.h_words = words.iter().map(|word| (*word).to_owned()).collect();
    verse.section_label = (!section_labels.is_empty()).then(|| section_labels.join(" "));
    // Eligibility is persisted with the verified segment. Missing or stale
    // metadata is fail-closed; this read path never rescans Hebrew.
    if verse.vowel_eligibility != Some('1') {
        verse.plain.clear();
        verse.display.clear();
        verse.l_plain.clear();
        verse.l_display.clear();
        verse.unavailable = None;
        return;
    }
    let mut plain = Vec::with_capacity(words.len());
    let mut marked = Vec::with_capacity(words.len());
    for (i, word) in words.iter().enumerate() {
        let saved = proved.then(|| &verse.l_plain[i]).filter(|s| !s.trim().is_empty());
        let output = saved.cloned().unwrap_or_else(|| {
            transliterate(word)
                .ok()
                .filter(|result| !result.reader_unresolved())
                .and_then(|result| result.to_utf8().ok())
                .unwrap_or_default()
        });
        let reading = saved.and_then(|s| verse.l_display.get(i).filter(|d| *d != s))
            .cloned().unwrap_or_else(|| display(word, &output));
        let output = normalize_hebrew_punctuation(&output);
        let reading = normalize_hebrew_punctuation(&reading);
        plain.push(output);
        marked.push(reading);
    }
    let joined = |words: &[String]| words.iter().filter(|w| !w.is_empty())
        .map(String::as_str).collect::<Vec<_>>().join(" ");
    verse.plain = joined(&plain);
    verse.display = joined(&marked);
    verse.unavailable = verse.plain.is_empty().then(|| "No transliteration reading".into());
    verse.l_plain = plain;
    verse.l_display = marked;
}

fn normalize_hebrew_punctuation(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '\u{05f3}' => '\'',
            '\u{05f4}' => '"',
            other => other,
        })
        .collect()
}

/// Remove stored output unless this exact source segment has persisted v1
/// eligibility. This is deliberately a constant-time marker check.
pub(crate) fn clear_if_uneligible(verse: &mut Verse) {
    if verse.vowel_eligibility != Some('1') {
        verse.plain.clear();
        verse.display.clear();
        verse.l_plain.clear();
        verse.l_display.clear();
    }
}

fn display(source: &str, plain: &str) -> String {
    static SCHEMA: OnceLock<Schema> = OnceLock::new();
    static VARIANTS: OnceLock<HashMap<String, String>> = OnceLock::new();
    if !source.chars().any(is_trope) {
        return plain.to_owned();
    }
    let schema = SCHEMA.get_or_init(|| {
        Schema::from_json(
            r#"{"mapping":{"MAQAF":"־"},"cantillation":{"mode":"source-syllable-v1"}}"#,
        )
        .expect("bundled reader cantillation schema")
    });
    let Ok(marked) = schema.transliterate_annotated(source) else {
        return plain.to_owned();
    };
    if marked["plain"]
        .as_str()
        .is_none_or(|body| body.replace('־', " ") != plain.replace('־', " "))
    {
        return plain.to_owned();
    }
    let Some(latin) = marked["latin"].as_str() else {
        return plain.to_owned();
    };
    let variants = VARIANTS
        .get_or_init(|| serde_json::from_str(include_str!("../assets/variants.json")).unwrap());
    latin
        .graphemes(true)
        .map(|cluster| variants.get(cluster).map_or(cluster, String::as_str))
        .collect()
}

/// The 345 historical Reader composites already contain mirrored outlines.
/// Other clusters use the same English face's private zero-advance marks.
/// A custom code point can otherwise be treated as a separate text cluster,
/// so retain the original source offsets and the base letter's advance here.
pub(crate) fn shape_marks(
    fonts: &crate::Fonts,
    text: &str,
    font: usize,
    size: f32,
) -> crate::Result<crate::Shape> {
    let mut base = String::new();
    let mut original = Vec::new();
    let mut marks = Vec::new();
    for (offset, cluster) in text.grapheme_indices(true) {
        let anchor = base.len();
        let mut level = 0;
        for (local, ch) in cluster.char_indices() {
            if is_trope(ch) {
                marks.push((anchor, offset + local, ch, level));
                level += 1;
            } else {
                original.push((base.len(), offset + local));
                base.push(ch);
            }
        }
    }
    let mut shape = fonts.shape(&base, font, size, false)?;
    let mark_font = font;
    let face = &fonts.0[mark_font].face;
    let mut overlays = Vec::new();
    for (anchor, source, mark, level) in marks {
        let Some(letter) = shape.glyphs.iter().find(|g| g.cluster as usize == anchor) else {
            continue;
        };
        let private = char::from_u32(0xea00 + mark as u32 - 0x0591)
            .ok_or("Invalid English cantillation mark")?;
        let id = face.glyph_index(private).ok_or("Missing English cantillation outline")?;
        let body = fonts.0[letter.font]
            .raster()?
            .metrics_indexed(letter.gid, size);
        let m = fonts.0[mark_font].raster()?.metrics_indexed(id.0, size);
        let x = letter.x + body.xmin as f32 + body.width as f32 / 2.
            - m.xmin as f32
            - m.width as f32 / 2.;
        let ymax = m.ymin as f32 + m.height as f32;
        let y = if m.ymin >= size as i32 / 5 {
            letter.y - body.ymin as f32 - body.height as f32 + m.ymin as f32
                - size * (0.08 + 0.11 * level as f32)
        } else {
            letter.y - body.ymin as f32 + ymax + size * (0.06 + 0.11 * level as f32)
        };
        shape.lo = shape.lo.min(x + m.xmin as f32);
        shape.hi = shape.hi.max(x + m.xmin as f32 + m.width as f32);
        overlays.push(crate::Glyph {
            font: mark_font,
            gid: id.0,
            x,
            y,
            cluster: source as u32,
        });
    }
    for g in &mut shape.glyphs {
        if let Ok(at) = original.binary_search_by_key(&(g.cluster as usize), |m| m.0) {
            g.cluster = original[at].1 as u32;
        }
    }
    shape.glyphs.extend(overlays);
    shape.text = text.to_owned();
    Ok(shape)
}

#[cfg(test)]
mod tests {
    use super::{fill, normalize_hebrew_punctuation};
    use crate::Verse;

    #[test]
    fn shabbat_2a_geresh_projects_ascii_apostrophe() {
        let mut verse = Verse {
            hebrew: "גְּמָ׳".into(),
            vowel_eligibility: Some('1'),
            ..Verse::default()
        };

        fill(&mut verse);

        assert_eq!(verse.plain, "gmo'");
        assert_eq!(verse.display, "gmo'");
    }

    #[test]
    fn hebrew_quote_marks_map_to_ascii_punctuation() {
        assert_eq!(normalize_hebrew_punctuation("׳״"), "'\"");
    }
}
