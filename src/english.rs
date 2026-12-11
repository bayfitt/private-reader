use hyphenation::{Hyphenator, Language, Load, Standard};
use std::{borrow::Cow, sync::OnceLock};

pub(crate) fn break_points(text: &str, enabled: bool) -> Vec<usize> {
    if !enabled {
        return Vec::new();
    }
    static ENGLISH: OnceLock<Standard> = OnceLock::new();
    let dictionary = ENGLISH.get_or_init(|| {
        Standard::from_embedded(Language::EnglishUS).expect("embedded English hyphenation")
    });
    let mut start = 0;
    let mut points = Vec::new();
    for (end, character) in text
        .char_indices()
        .chain(std::iter::once((text.len(), ' ')))
    {
        if character.is_ascii_alphabetic() {
            continue;
        }
        if end.saturating_sub(start) >= 5 {
            points.extend(
                dictionary
                    .hyphenate(&text[start..end])
                    .breaks
                    .into_iter()
                    .map(|at| start + at),
            );
        }
        start = end + character.len_utf8();
    }
    points
}

pub(crate) fn shown<'a>(
    text: &'a str,
    start: usize,
    end: usize,
    hyphens: &[usize],
) -> Cow<'a, str> {
    let source = &text[start..end];
    if start < end && hyphens.binary_search(&end).is_ok() {
        Cow::Owned(format!("{source}-"))
    } else {
        Cow::Borrowed(source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_breaks_are_optional_and_render_the_marker_only_at_the_cut() {
        let word = "hyphenation";
        let breaks = break_points(word, true);
        assert_eq!(breaks, [2, 6, 7]);
        assert_eq!(shown(word, 0, 2, &breaks), "hy-");
        assert_eq!(shown(word, 2, word.len(), &breaks), "phenation");
        assert_eq!(shown(word, 0, word.len(), &breaks), word);
        assert!(break_points(word, false).is_empty());
    }
}
