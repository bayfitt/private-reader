use sefaria_transliteration::{transliterate as transliterate_word, Schema};
use std::alloc::{alloc, dealloc, Layout};
use std::collections::HashMap;
use std::ptr;
use std::slice;
use std::str;
use std::sync::OnceLock;
use unicode_segmentation::UnicodeSegmentation;

const MAX_INPUT_BYTES: usize = 1_000_000;
const VOWELS: std::ops::RangeInclusive<char> = '\u{05b0}'..='\u{05bb}';
const CANTILLATION_SCHEMA: &str =
    r#"{"mapping":{"MAQAF":"־"},"cantillation":{"mode":"source-syllable-v1"}}"#;

fn layout(len: u32) -> Option<Layout> {
    (len != 0).then(|| Layout::from_size_align(len as usize, 1).ok()).flatten()
}

#[no_mangle]
pub extern "C" fn reader_alloc(len: u32) -> u32 {
    let Some(layout) = layout(len) else {
        return 0;
    };
    // SAFETY: the matching reader_dealloc uses the same byte-sized layout.
    unsafe { alloc(layout) as usize as u32 }
}

#[no_mangle]
pub extern "C" fn reader_dealloc(ptr: u32, len: u32) {
    if ptr == 0 {
        return;
    }
    let Some(layout) = layout(len) else {
        return;
    };
    // SAFETY: callers pass a pointer returned by reader_alloc or by the
    // transliteration output path, with the original byte length.
    unsafe { dealloc(ptr as usize as *mut u8, layout) };
}

/// Accepts UTF-8 Hebrew bytes in memory and returns a packed `(len, ptr)` pair.
/// The output is the same display transliteration used by the Android renderer.
/// A zero result means no reading was available.
#[no_mangle]
pub extern "C" fn reader_transliterate(ptr: u32, len: u32) -> u64 {
    if ptr == 0 || len == 0 || len as usize > MAX_INPUT_BYTES {
        return 0;
    }
    // SAFETY: the caller provides a live UTF-8 buffer allocated by reader_alloc.
    let bytes = unsafe { slice::from_raw_parts(ptr as usize as *const u8, len as usize) };
    let Ok(source) = str::from_utf8(bytes) else {
        return 0;
    };
    let output = display_verse(source);
    if output.is_empty() || output.len() > u32::MAX as usize {
        return 0;
    }
    let output_len = output.len() as u32;
    let output_ptr = reader_alloc(output_len);
    if output_ptr == 0 {
        return 0;
    }
    // SAFETY: the destination has output_len writable bytes from reader_alloc.
    unsafe {
        ptr::copy_nonoverlapping(
            output.as_ptr(),
            output_ptr as usize as *mut u8,
            output_len as usize,
        )
    };
    (u64::from(output_len) << 32) | u64::from(output_ptr)
}

fn display_verse(source: &str) -> String {
    if !source
        .chars()
        .any(|c| VOWELS.contains(&c) || c == '\u{05c7}')
    {
        return String::new();
    }
    let mut words = source.split_whitespace().collect::<Vec<_>>();
    while words
        .last()
        .is_some_and(|word| matches!(*word, "{פ}" | "{ס}" | "[פ]" | "[ס]"))
    {
        words.pop();
    }
    let displays = words
        .iter()
        .map(|word| {
            let plain = transliterate_word(word)
                .ok()
                .filter(|output| !output.reader_unresolved())
                .and_then(|output| output.to_utf8().ok())
                .unwrap_or_default();
            if plain.is_empty() {
                String::new()
            } else {
                normalize_hebrew_punctuation(&display_word(word, &plain))
            }
        })
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();
    displays.join(" ")
}

fn display_word(source: &str, plain: &str) -> String {
    if !source.chars().any(is_trope) {
        return plain.to_owned();
    }
    static SCHEMA: OnceLock<Schema> = OnceLock::new();
    static VARIANTS: OnceLock<HashMap<String, String>> = OnceLock::new();
    let schema = SCHEMA.get_or_init(|| {
        Schema::from_json(CANTILLATION_SCHEMA).expect("bundled reader cantillation schema")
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
    let variants = VARIANTS.get_or_init(|| {
        serde_json::from_str(include_str!("../../../../assets/variants.json"))
            .expect("bundled reader cantillation variant table")
    });
    latin
        .graphemes(true)
        .map(|cluster| variants.get(cluster).map_or(cluster, String::as_str))
        .collect()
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

fn is_trope(c: char) -> bool {
    matches!(c, '\u{0591}'..='\u{05ae}' | '\u{05bd}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointed_source_matches_native_display_projection() {
        assert_eq!(display_verse("אָב"), "ov");
    }

    #[test]
    fn shabbat_2a_geresh_projects_ascii_apostrophe() {
        assert_eq!(display_verse("גְּמָ׳"), "gmo'");
    }

    #[test]
    fn hebrew_quote_marks_map_to_ascii_punctuation() {
        assert_eq!(normalize_hebrew_punctuation("׳״"), "'\"");
    }

    #[cfg(target_arch = "wasm32")]
    #[test]
    fn alloc_and_transliterate_uses_native_output_and_packed_abi() {
        let input = "אָב";
        let input_len = input.len() as u32;
        let input_ptr = reader_alloc(input_len);
        assert_ne!(input_ptr, 0);
        // SAFETY: input_ptr points to the input_len bytes allocated above.
        unsafe {
            ptr::copy_nonoverlapping(
                input.as_ptr(),
                input_ptr as usize as *mut u8,
                input.len(),
            )
        };

        let packed = reader_transliterate(input_ptr, input_len);
        assert_ne!(packed, 0);
        let output_ptr = packed as u32;
        let output_len = (packed >> 32) as u32;
        assert_ne!(output_ptr, 0);
        assert!(output_len > 0);
        // SAFETY: reader_transliterate allocated output_len bytes at output_ptr.
        let output = unsafe {
            String::from_utf8(slice::from_raw_parts(output_ptr as usize as *const u8, output_len as usize).to_vec())
                .unwrap()
        };
        assert_eq!(output, display_verse(input));
        assert_eq!(output, "av");
        reader_dealloc(output_ptr, output_len);
        reader_dealloc(input_ptr, input_len);
    }

    #[test]
    fn unpointed_or_unavailable_source_returns_zero() {
        for input in ["אב", "123"] {
            assert_eq!(display_verse(input), "");
        }
    }

    #[test]
    fn cantillation_matches_the_native_reader_display_projection() {
        let source = "פַּלְגֵי־מַ֣יִם לֶב־מֶ֭לֶךְ בְּיַד־יְהֹוָ֑ה עַֽל־כׇּל־אֲשֶׁ֖ר יַחְפֹּ֣ץ יַטֶּֽנּוּ׃";
        assert_eq!(
            display_verse(source),
            "palgē־m\u{e817}yim lev־m\u{e858}lech byad־adōn\u{e892}i \u{e827}l־kol־ash\u{e836}r yacḥp\u{e937}tz yaṭ\u{e85a}nu."
        );
    }
}
