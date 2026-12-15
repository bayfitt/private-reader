//! Versioned, source-only transliteration eligibility.
//!
//! This rule is independent of the transliteration engine. A corpus builder can
//! persist its marker once and later transliteration releases can reuse it.
use std::mem;

pub const VOWEL_RULE_VERSION: u8 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HeadVowelEligibility {
    /// The first one or two Hebrew words have at least one vowel mark.
    Eligible,
    /// Both available head words lack vowel marks.
    UnvocalizedHead,
    /// The source contains no Hebrew words.
    NonHebrew,
}

impl HeadVowelEligibility {
    /// Compact persisted state aligned with a passage row's `texts` array.
    pub const fn marker(self) -> char {
        match self {
            Self::Eligible => '1',
            Self::UnvocalizedHead => '0',
            Self::NonHebrew => '-',
        }
    }
}

fn hebrew_letter(c: char) -> bool {
    matches!(c, '\u{05d0}'..='\u{05ea}' | '\u{05f0}'..='\u{05f2}')
}

fn hebrew_mark(c: char) -> bool {
    matches!(c, '\u{0591}'..='\u{05bd}' | '\u{05bf}'..='\u{05c2}' | '\u{05c4}'..='\u{05c5}' | '\u{05c7}')
}

fn word_separator(c: char) -> bool {
    c.is_whitespace()
        || c == '\u{05be}' // maqaf separates lexical words
        || matches!(c, '\u{05c0}' | '\u{05c3}' | '\u{05c6}') // paseq, sof pasuq, nun hafukha
        || c.is_ascii_punctuation()
        || matches!(c, '…' | '—' | '–' | '“' | '”' | '‘' | '’' | '«' | '»' | '。' | '،' | '؛' | '؟')
}

fn push_word(words: &mut Vec<String>, current: &mut String, limit: usize) {
    if !current.is_empty() && words.len() < limit {
        words.push(mem::take(current));
    } else {
        current.clear();
    }
}

fn has_vowel_mark(word: &str) -> bool {
    let mut chars = word.chars().peekable();
    while let Some(c) = chars.next() {
        // Sheva through qibbuts, including both holam forms, are vowel signs.
        // Qamats qatan has its own code point.
        if matches!(c, '\u{05b0}'..='\u{05bb}' | '\u{05c7}') {
            return true;
        }
        // Dagesh is not generally a vowel. On vav, however, vav+dagesh is
        // shuruq and supplies the vowel /u/.
        if c == 'ו' && chars.peek() == Some(&'\u{05bc}') {
            return true;
        }
    }
    false
}

fn hebrew_words(text: &str, limit: usize) -> Vec<String> {
    let mut words = Vec::with_capacity(limit.min(32));
    let mut current = String::new();
    for c in text.chars() {
        if hebrew_letter(c) {
            current.push(c);
        } else if hebrew_mark(c) {
            if !current.is_empty() {
                current.push(c);
            }
        } else if matches!(c, '\u{05f3}' | '\u{05f4}') {
            // Geresh and gershayim can be internal to Hebrew abbreviations.
            continue;
        } else if c.is_ascii_digit() || matches!(c, '⁰' | '¹' | '²' | '³' | '⁴' | '⁵' | '⁶' | '⁷' | '⁸' | '⁹') {
            // Sefaria footnote labels are visible digits, not Hebrew words.
            continue;
        } else if word_separator(c) {
            push_word(&mut words, &mut current, limit);
            if words.len() == limit {
                break;
            }
        } else {
            // Other scripts, markup punctuation, and symbols cannot create a
            // Hebrew word. They also prevent unrelated letters joining.
            push_word(&mut words, &mut current, limit);
            if words.len() == limit {
                break;
            }
        }
    }
    if words.len() < limit {
        push_word(&mut words, &mut current, limit);
    }
    words
}

/// Evaluate only the first two Hebrew lexical words in normalized visible text.
/// Trope, meteg, shin/sin dots, and dagesh alone do not make a word pointed.
pub fn head_vowel_eligibility(text: &str) -> HeadVowelEligibility {
    let head = hebrew_words(text, 2);
    if head.is_empty() {
        HeadVowelEligibility::NonHebrew
    } else if head.iter().all(|word| !has_vowel_mark(word)) {
        HeadVowelEligibility::UnvocalizedHead
    } else {
        HeadVowelEligibility::Eligible
    }
}

/// Count vowelled lexical Hebrew words across the complete normalized source.
pub fn vowel_coverage_for_hebrew(text: &str) -> (u32, u32) {
    let words = hebrew_words(text, usize::MAX);
    let vowelled = words.iter().filter(|word| has_vowel_mark(word)).count();
    (vowelled as u32, words.len() as u32)
}

/// True when at least 80% of a nonempty Hebrew word set has vowel marks.
pub fn enough_vowels(vowelled: u32, total: u32) -> bool {
    total > 0 && (vowelled as u64) * 5 >= (total as u64) * 4
}

/// Temporary fail-closed policy for legacy sources without a persisted marker.
/// The source must pass the v1 head rule and have at least 80% marked words.
pub(crate) fn legacy_eligibility(text: &str) -> HeadVowelEligibility {
    let head = head_vowel_eligibility(text);
    if head != HeadVowelEligibility::Eligible {
        return head;
    }
    let (vowelled, total) = vowel_coverage_for_hebrew(text);
    if enough_vowels(vowelled, total) {
        HeadVowelEligibility::Eligible
    } else {
        HeadVowelEligibility::UnvocalizedHead
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_two_hebrew_words_control_eligibility() {
        assert_eq!(head_vowel_eligibility("בראשית ברא וַיְהִי"), HeadVowelEligibility::UnvocalizedHead);
        assert_eq!(head_vowel_eligibility("בְּרֵאשִׁית בָּרָא אָדָם"), HeadVowelEligibility::Eligible);
        assert_eq!(head_vowel_eligibility("בראשית בָּרָא אָדָם"), HeadVowelEligibility::Eligible);
    }

    #[test]
    fn single_words_and_non_hebrew_sources_are_distinguished() {
        assert_eq!(head_vowel_eligibility("בראשית"), HeadVowelEligibility::UnvocalizedHead);
        assert_eq!(head_vowel_eligibility("שָׁלוֹם"), HeadVowelEligibility::Eligible);
        assert_eq!(head_vowel_eligibility("In the beginning 123"), HeadVowelEligibility::NonHebrew);
    }

    #[test]
    fn punctuation_and_maqaf_separate_words_without_counting_footnotes() {
        assert_eq!(head_vowel_eligibility("׃(בראשית)־ברא, וַיְהִי"), HeadVowelEligibility::UnvocalizedHead);
        assert_eq!(head_vowel_eligibility("בָּרָא־בראשית וַיְהִי"), HeadVowelEligibility::Eligible);
        assert_eq!(head_vowel_eligibility("אָב¹ בֵּן"), HeadVowelEligibility::Eligible);
    }

    #[test]
    fn trope_and_dagesh_are_not_vowels_but_shuruq_is() {
        assert_eq!(head_vowel_eligibility("בּ֑ר בּ֑ר וַיְהִי"), HeadVowelEligibility::UnvocalizedHead);
        assert_eq!(head_vowel_eligibility("וּ וּ"), HeadVowelEligibility::Eligible);
        assert_eq!(head_vowel_eligibility("וּ"), HeadVowelEligibility::Eligible);
    }

    #[test]
    fn source_marker_strips_markup_and_footnote_bodies_and_rejects_malformed_markup() {
        let raw = "<b>בראשית</b><sup class=\"footnote-marker\">1</sup><i class=\"footnote\">בָּרָא</i> ברא";
        assert_eq!(crate::vowel_marker_for_source(raw).unwrap(), '0');
        assert!(crate::vowel_marker_for_source("<b>בראשית<").is_err());
    }

    #[test]
    fn source_coverage_counts_every_visible_hebrew_word_but_skips_footnotes() {
        let raw = "<b>בָּרָא</b> בָּרָא<sup class=\"footnote-marker\">1</sup><i class=\"footnote\">בְּרֵאשִׁית</i> ברא";
        assert_eq!(crate::vowel_coverage_for_source(raw).unwrap(), (2, 3));
        assert!(crate::vowel_coverage_for_source("<b>בראשית<").is_err());
    }

    #[test]
    fn legacy_policy_adds_eighty_percent_coverage_without_changing_v1_marker() {
        let four_of_five = "בָּרָא בָּרָא בָּרָא בָּרָא ברא";
        assert_eq!(head_vowel_eligibility(four_of_five), HeadVowelEligibility::Eligible);
        assert_eq!(legacy_eligibility(four_of_five), HeadVowelEligibility::Eligible);
        let three_of_five = "בָּרָא בָּרָא בָּרָא ברא ברא";
        assert_eq!(head_vowel_eligibility(three_of_five), HeadVowelEligibility::Eligible);
        assert_eq!(legacy_eligibility(three_of_five), HeadVowelEligibility::UnvocalizedHead);
        assert!(enough_vowels(4, 5));
        assert!(!enough_vowels(3, 5));
        assert!(!enough_vowels(0, 0));
        assert!(enough_vowels(u32::MAX - 1, u32::MAX));
    }
}
