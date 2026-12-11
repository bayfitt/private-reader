//! Opt-in proof. Attachment follows source consonant -> existing engine syllable
//! -> its single rendered vowel grapheme. Explicit source positions also cover
//! initial telisha gedolah and the pinned house reading of the Divine Name.
use crate::{
    engine,
    schema::Schema,
    syllable::{self, Node},
    unicode,
};
use serde_json::{json, Value};
use unicode_normalization::{char::canonical_combining_class, UnicodeNormalization};

fn consonant(c: char) -> bool {
    matches!(c, '\u{05d0}'..='\u{05ea}')
}
fn transferred(c: char) -> bool {
    unicode::accent(c) || c == '\u{05bd}'
}

fn flatten(node: &Node, result: &mut Vec<usize>) {
    match node {
        Node::Cluster(i) => result.push(*i),
        Node::Syllable(s) => {
            for n in &s.clusters {
                flatten(n, result);
            }
        }
    }
}

// Exactly one vowel grapheme, derived from the frozen reader mappings. Adjacent
// vowels are deliberately not collapsed or treated as an inferred diphthong.
fn nucleus(s: &str) -> Option<usize> {
    let mut candidates = Vec::new();
    let mut end = None;
    for (i, c) in s.char_indices() {
        if canonical_combining_class(c) != 0 {
            if end.is_some() {
                end = Some(i + c.len_utf8());
            }
            continue;
        }
        if let Some(e) = end.take() {
            candidates.push(e);
        }
        if c.nfd()
            .next()
            .is_some_and(|base| "aeiouAEIOU".contains(base))
        {
            end = Some(i + c.len_utf8());
        }
    }
    if let Some(e) = end {
        candidates.push(e);
    }
    (candidates.len() == 1).then(|| candidates[0])
}

fn first_latin_grapheme(s: &str) -> Option<usize> {
    let mut chars = s.char_indices();
    chars.find(|(_, c)| {
        c.nfd()
            .next()
            .is_some_and(|base| base.is_ascii_alphabetic())
    })?;
    Some(
        chars
            .find(|(_, c)| canonical_combining_class(*c) == 0)
            .map_or(s.len(), |(byte, _)| byte),
    )
}

#[derive(Clone, Copy)]
struct SourceMark {
    character: char,
    byte: usize,
    base_byte: usize,
    base_ordinal: usize,
}

fn place_marks(
    text: &str,
    marks: impl IntoIterator<Item = (usize, SourceMark)>,
    syllable: usize,
    output_offset: usize,
    latin: &mut String,
) -> Result<Vec<Value>, String> {
    let mut cursor = 0;
    let mut records = Vec::new();
    for (anchor, mark) in marks {
        if anchor < cursor {
            return Err("Source mark order would change within a syllable".into());
        }
        latin.push_str(&text[cursor..anchor]);
        let output_byte = output_offset + latin.len();
        let c = mark.character;
        records.push(json!({"codepoint": format!("U+{:04X}", c as u32),
            "character": c.to_string(), "source_byte": mark.byte,
            "source_base_byte": mark.base_byte, "source_base_ordinal_in_token": mark.base_ordinal,
            "source_syllable": syllable, "output_byte": output_byte,
            "kind": if c == '\u{05bd}' { "meteg-or-silluq-unclassified" } else { "cantillation" }}));
        latin.push(c);
        cursor = anchor;
    }
    latin.push_str(&text[cursor..]);
    Ok(records)
}

fn divine_name_trace(
    source: &str,
    plain: &str,
    bases: &[(usize, char)],
    source_offset: usize,
    output_offset: usize,
    group: usize,
) -> Result<(String, Vec<Value>), String> {
    let held = "Divine-name substitution has no verified accent crosswalk";
    let pointed: String = source.chars().filter(|c| !transferred(*c)).collect();
    let reading = pointed.strip_suffix('׃').unwrap_or(&pointed);
    let (prefix, final_vowel_base) = match (reading, plain) {
        ("יְהֹוָה" | "יְהוָה", "adōnoi") => (false, 2),
        ("לַיהֹוָה" | "לַיהוָה", "la-adōnoi") => (true, 3),
        _ => return Err(held.into()),
    };
    // The house reading's final vowel starts with the o of -oi. The audible
    // patach of the lamed prefix remains a separate anchor.
    let end_of_final_o = plain.len() - 1;
    let mut base = 0;
    let mut marks = Vec::new();
    for (byte, c) in source.char_indices() {
        if bases.get(base + 1).is_some_and(|(start, _)| *start == byte) {
            base += 1;
        }
        if !transferred(c) {
            continue;
        }
        if source[..byte].ends_with('׃') {
            return Err(held.into());
        }
        let anchor = match (c, base) {
            ('\u{05bd}', 0) if prefix => 2,
            ('\u{0591}' | '\u{05bd}', ordinal) if ordinal == final_vowel_base => end_of_final_o,
            _ => return Err(held.into()),
        };
        marks.push((
            anchor,
            SourceMark {
                character: c,
                byte: source_offset + byte,
                base_byte: source_offset + bases[base].0,
                base_ordinal: base,
            },
        ));
    }
    let mut latin = String::new();
    let records = place_marks(plain, marks, 0, output_offset, &mut latin)?;
    let trace = json!({"syllable": 0, "source_letter_bytes":
        bases.iter().map(|(byte, _)| source_offset + byte).collect::<Vec<_>>(),
        "output_start_byte": output_offset, "output_end_byte": output_offset + latin.len(),
        "plain": plain, "marks": records, "maqaf_group": group});
    Ok((latin, vec![trace]))
}

// Run the *whole-word* house cleanup with source-syllable labels. In particular,
// apostrophe removal peeks into the next syllable. Labels propagate only through
// replacements whose input comes from one syllable; a crossing rewrite is held.
fn clean_with_provenance(raw: &[String], schema: &Schema) -> Result<Vec<String>, String> {
    let mut tagged: Vec<(char, usize)> = raw
        .iter()
        .enumerate()
        .flat_map(|(si, s)| s.chars().map(move |c| (c, si)))
        .collect();
    for (find, replacement) in &schema.cleanup.rules {
        let needle: Vec<char> = find.chars().collect();
        let mut output = Vec::new();
        let mut i = 0;
        while i < tagged.len() {
            if i + needle.len() <= tagged.len()
                && tagged[i..i + needle.len()]
                    .iter()
                    .map(|(c, _)| *c)
                    .eq(needle.iter().copied())
            {
                let si = tagged[i].1;
                if tagged[i..i + needle.len()]
                    .iter()
                    .any(|(_, label)| *label != si)
                {
                    return Err("Cleanup replacement crosses source syllables".into());
                }
                output.extend(replacement.chars().map(|c| (c, si)));
                i += needle.len();
            } else {
                output.push(tagged[i]);
                i += 1;
            }
        }
        tagged = output;
    }
    if schema.cleanup.remove_apostrophe {
        tagged = tagged
            .iter()
            .enumerate()
            .filter(|(i, (c, _))| {
                if *c != '\'' {
                    return true;
                }
                !tagged.get(i+1).is_some_and(|(next,_)| {
                matches!(next,'A'..='Z'|'a'..='z'|'\u{00c0}'..='\u{024f}'|'\u{1e00}'..='\u{1eff}')
                    && !schema.cleanup.vowels.contains(&next.to_lowercase().collect::<String>())
            })
            })
            .map(|(_, pair)| *pair)
            .collect();
    }
    let mut output = vec![String::new(); raw.len()];
    for (c, si) in tagged {
        output[si].push(c);
    }
    Ok(output)
}

fn word_trace(
    source: &str,
    processed: &str,
    schema: &Schema,
    source_offset: usize,
    output_offset: usize,
    group: usize,
) -> Result<(String, Vec<Value>), String> {
    if source.contains('\u{034f}') {
        return Err("Combining grapheme joiner requires an explicit mark-barrier crosswalk".into());
    }
    if source.chars().any(|c| matches!(c, '\u{fb1d}'..='\u{fb4f}')) {
        return Err(
            "Hebrew presentation forms require an explicit source decomposition map".into(),
        );
    }
    let bases: Vec<_> = source
        .char_indices()
        .filter(|(_, c)| consonant(*c))
        .collect();
    let clusters = syllable::clusters(processed.trim_matches(unicode::whitespace));
    let mut cluster_of_base = Vec::new();
    let mut cluster_bases = Vec::new();
    for (index, cluster) in clusters.iter().enumerate() {
        for c in cluster.text.chars().filter(|c| consonant(*c)) {
            cluster_of_base.push(index);
            cluster_bases.push(c);
        }
    }
    if bases.iter().map(|(_, c)| *c).collect::<Vec<_>>() != cluster_bases {
        return Err("Source consonant identity/order differs after normalization".into());
    }
    let name: String = cluster_bases.iter().collect();
    let plain_word = engine::render_word(processed, schema)?
        .cleanup(&schema.cleanup)
        .to_utf8()
        .map_err(|_| "Non-scalar engine output")?;
    if name.contains("יהוה") {
        return divine_name_trace(
            source,
            &plain_word,
            &bases,
            source_offset,
            output_offset,
            group,
        );
    }
    if source
        .chars()
        .any(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err("Mixed Latin/Hebrew token has no exact syllable crosswalk".into());
    }
    if clusters.is_empty() || clusters.iter().all(syllable::Cluster::is_not_hebrew) {
        return Err("Mark lacks a Hebrew source base".into());
    }
    let syllables = syllable::syllabify(&clusters, processed.contains('־'), &schema.options)?;
    let raw: Vec<String> = syllables
        .iter()
        .map(|s| engine::render_syllable(s, &clusters, schema))
        .collect();
    let rendered = clean_with_provenance(&raw, schema)?;
    if rendered.concat() != plain_word {
        return Err("Cleanup crosses syllable boundaries; no exact output span".into());
    }
    let mut syllable_of_cluster = vec![None; clusters.len()];
    for (si, s) in syllables.iter().enumerate() {
        let mut ids = Vec::new();
        for n in &s.clusters {
            flatten(n, &mut ids);
        }
        for ci in ids {
            if syllable_of_cluster[ci].replace(si).is_some() {
                return Err("Source cluster occurs in multiple syllables".into());
            }
        }
    }
    let mut marks = vec![Vec::new(); syllables.len()];
    let mut ordinal = None;
    let mut base_count = 0;
    for (byte, c) in source.char_indices() {
        if consonant(c) {
            ordinal = Some(base_count);
            base_count += 1;
        } else if unicode::whitespace(c) || matches!(c, '־' | '׃' | '׀') {
            ordinal = None;
        }
        if transferred(c) {
            let bi = ordinal.ok_or("Mark has no attached source consonant")?;
            let ci = cluster_of_base[bi];
            let si = syllable_of_cluster[ci].ok_or("Source cluster has no mapped syllable")?;
            marks[si].push(SourceMark {
                character: c,
                byte: source_offset + byte,
                base_byte: source_offset + bases[bi].0,
                base_ordinal: bi,
            });
        }
    }
    let mut latin = String::new();
    let mut trace = Vec::new();
    for (si, text) in rendered.iter().enumerate() {
        let mut ids = Vec::new();
        for n in &syllables[si].clusters {
            flatten(n, &mut ids);
        }
        let source_letters: Vec<usize> = cluster_of_base
            .iter()
            .enumerate()
            .filter(|(_, ci)| ids.contains(ci))
            .map(|(bi, _)| source_offset + bases[bi].0)
            .collect();
        let start = output_offset + latin.len();
        let mut anchored = Vec::new();
        for mark in &marks[si] {
            let anchor = if mark.character == '\u{05a0}'
                && mark.base_ordinal == 0
                && mark.base_byte == source_offset
                && si == 0
            {
                first_latin_grapheme(text).ok_or("Initial telisha has no rendered Latin letter")?
            } else {
                nucleus(text).ok_or("Mapped syllable has no unique rendered vowel grapheme")?
            };
            anchored.push((anchor, *mark));
        }
        let records = place_marks(text, anchored, si, output_offset, &mut latin)?;
        trace.push(
            json!({"syllable": si, "source_letter_bytes": source_letters,
            "output_start_byte": start, "output_end_byte": output_offset + latin.len(),
            "plain": text, "marks": records, "maqaf_group": group}),
        );
    }
    // Every source mark is accounted for once, and its original order survives.
    let mut recorded: Vec<(usize, char)> = trace
        .iter()
        .flat_map(|v| v["marks"].as_array().unwrap())
        .map(|m| {
            (
                m["source_byte"].as_u64().unwrap() as usize,
                m["character"].as_str().unwrap().chars().next().unwrap(),
            )
        })
        .collect();
    let emitted: Vec<_> = latin.chars().filter(|c| transferred(*c)).collect();
    recorded.sort_by_key(|r| r.0);
    if emitted != recorded.iter().map(|r| r.1).collect::<Vec<_>>() {
        return Err("Source mark order would change across syllables".into());
    }
    Ok((latin, trace))
}

pub(crate) fn annotate(input: &str, schema: &Schema) -> Result<Value, String> {
    let plain = engine::transliterate_raw(input, schema)?
        .cleanup(&schema.cleanup)
        .to_utf8()
        .map_err(|_| "Non-scalar engine output")?;
    if input.is_empty() {
        return Ok(
            json!({"format":"cantillation-source-syllable-v1", "source":input,
            "plain":plain,"latin":plain,"segments":[],"holds":[],"source_annotations":[]}),
        );
    }
    let sequenced = unicode::normalized_sequence(input);
    let processed: String = unicode::words(&sequenced)
        .into_iter()
        .map(unicode::holem)
        .collect();
    let source = input.trim_matches(unicode::whitespace);
    let source_words = unicode::words(source);
    let processed_words = unicode::words(&processed);
    if source_words.len() != processed_words.len() {
        return Err("Normalization changed token boundaries; explicit alignment required".into());
    }
    let mut latin = String::new();
    let mut control = String::new();
    let mut segments = Vec::new();
    let mut holds = Vec::new();
    let mut group = 0;
    for (original, normalized) in source_words.iter().zip(&processed_words) {
        let source_offset = original.as_ptr() as usize - input.as_ptr() as usize;
        let normal_word = normalized.trim_end_matches(unicode::whitespace);
        let plain_word = engine::render_word(normal_word, schema)?
            .cleanup(&schema.cleanup)
            .to_utf8()
            .map_err(|_| "Non-scalar engine output")?;
        let whitespace = &normalized[normal_word.len()..];
        control.push_str(&plain_word);
        control.push_str(whitespace);
        let original_word = original.trim_end_matches(unicode::whitespace);
        if original_word.chars().any(transferred) {
            match word_trace(
                original_word,
                normal_word,
                schema,
                source_offset,
                latin.len(),
                group,
            ) {
                Ok((rendered, trace)) => {
                    latin.push_str(&rendered);
                    segments.extend(trace);
                }
                Err(reason) => {
                    let source_marks: Vec<_> = original_word
                        .char_indices()
                        .filter(|(_, c)| transferred(*c))
                        .map(|(i, c)| {
                            json!({"source_byte": source_offset+i,"character":c.to_string(),
                            "codepoint":format!("U+{:04X}",c as u32)})
                        })
                        .collect();
                    holds.push(json!({"source_start_byte":source_offset,
                        "source_end_byte":source_offset+original_word.len(),"reason":reason,
                        "source":original_word,"plain":plain_word,"marks":source_marks,"maqaf_group":group}));
                    latin.push_str(&plain_word);
                }
            }
        } else {
            latin.push_str(&plain_word);
        }
        latin.push_str(whitespace);
        if !whitespace.is_empty() {
            group += 1;
        }
    }
    if control != plain {
        return Err("Whole-input cleanup differs from traced spans; no guessed alignment".into());
    }
    if latin
        .chars()
        .filter(|c| !transferred(*c))
        .collect::<String>()
        != plain
    {
        return Err("Accent insertion changed the plain transliteration".into());
    }
    let annotations: Vec<_> = input
        .char_indices()
        .filter(|(_, c)| matches!(c, '\u{05af}' | '\u{05bf}' | '\u{05c4}' | '\u{05c5}'))
        .map(|(i, c)| {
            json!({"source_byte":i,"character":c.to_string(),
            "codepoint":format!("U+{:04X}",c as u32),"kind":"source-only-non-cantillation"})
        })
        .collect();
    Ok(
        json!({"format":"cantillation-source-syllable-v1","source":input,
        "plain":plain,"latin":latin,"segments":segments,"holds":holds,"source_annotations":annotations}),
    )
}
