//! Whole-paragraph author editions and missing Latin are distinct cases.
#![forbid(unsafe_code)]
use reader_gpu::{entry, reading, Chapter, Fonts, Layout, Reader, Verse};
use std::sync::OnceLock;
fn fonts() -> &'static Fonts {
    static F: OnceLock<Fonts> = OnceLock::new();
    F.get_or_init(|| Fonts::load().unwrap())
}
fn verse(n: u32, latin: &str) -> Verse {
    Verse {
        library_source: true,
        reference: format!("A letter 1:{n}"),
        hebrew: "דְּבָרִים שֶׁל מַמָּשׁ".into(),
        english: Some("A short English translation".into()),
        plain: latin.into(),
        display: latin.into(),
        vowel_eligibility: Some(if latin.is_empty() { '0' } else { '1' }),
        ..Default::default()
    }
}
fn chapter(verses: Vec<Verse>) -> Chapter {
    let mut entry = entry("Proverbs", 21).unwrap();
    entry.file.clear();
    Chapter {
        entry,
        verses,
        body_sha256: "fixture".into(),
    }
}
fn style() -> Layout {
    Layout {
        width: 360.,
        height: 515.,
        size: 20.,
        density: 1.,
        face: 0,
        trope: true,
        hebrew_font: 0,
        english_font: 1,
        columns: [true; 3],
        theme: 0,
    }
}
fn labels(r: &mut Reader) -> Vec<String> {
    r.scene(fonts())
        .unwrap()
        .overlay
        .into_iter()
        .map(|part| part.shape.text)
        .collect()
}
#[test]
fn complete_editorial_paragraph_wraps_without_inventing_word_pairs() {
    let text = "omar mōshe ben horav hadayyon mayymōn zichrōnō livrocho";
    for trope in [true, false] {
        let mut c = style();
        c.trope = trope;
        for columns in [[true; 3], [false, true, false], [false, true, true]] {
            c.columns = columns;
            let ch = chapter(vec![verse(1, text), verse(2, "second paragraph")]);
            let doc = reading::build(&ch, c, &Default::default(), fonts()).unwrap();
            let lines = doc
                .items
                .iter()
                .filter(|item| item.verse == 0 && item.track == 1)
                .map(|item| item.placed.shape.text.as_str())
                .collect::<Vec<_>>();
            assert!(lines.len() > 1);
            assert!(
                lines
                    .join(" ")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .ends_with(&text.split_whitespace().collect::<Vec<_>>()),
                "{lines:?}"
            );
            assert!(doc
                .items
                .iter()
                .filter(|item| item.track == 1)
                .all(
                    |item| item.placed.x + item.placed.shape.hi * item.placed.scale_x
                        <= c.width + 0.1
                ));
            assert!(!reader_gpu::plan_verse(&ch.verses[0], 0, fonts(), c)
                .unwrap()
                .source
                .is_empty());
            let mut r = Reader::new_reading(ch, 1, c, Default::default(), fonts()).unwrap();
            assert!(labels(&mut r).iter().any(|s| s == "Transliteration"));
            assert!(r
                .scene(fonts())
                .unwrap()
                .text
                .iter()
                .any(|p| p.shape.text.contains("omar")));
        }
    }
}
#[test]
fn mixed_chapter_uses_the_visible_paragraph_for_heading_and_width() {
    let mut first = verse(1, "");
    first.hebrew = "ארבע מילים בלי תנועות ".repeat(14);
    first.english = Some("No transliteration is present here. ".repeat(14));
    let mut last = verse(2, "a real reading");
    last.english = first.english.clone();
    last.hebrew = first.hebrew.clone();
    let mut r = Reader::new_reading(
        chapter(vec![first, last]),
        1,
        style(),
        Default::default(),
        fonts(),
    )
    .unwrap();
    assert_eq!(labels(&mut r), ["Hebrew", "English"]);
    let doc = r.document.as_ref().unwrap();
    assert_eq!(doc.local_widths[0][1], 0.);
    assert!(
        doc.local_widths[0][0] > doc.local_widths[1][0]
            && doc.local_widths[0][2] > doc.local_widths[1][2]
    );
    assert!(!doc.items.iter().any(|i| i.verse == 0 && i.track == 1));
    r.scroll = doc.starts[1] + 0.1;
    assert_eq!(labels(&mut r), ["Hebrew", "Transliteration", "English"]);
    r.scroll = 0.;
    assert_eq!(labels(&mut r), ["Hebrew", "English"]);
}
#[test]
fn no_placeholder_labels_or_paragraph_numbers_when_latin_is_missing() {
    for (cols, titles) in [
        ([true, true, true], vec!["Hebrew", "English"]),
        ([false, true, true], vec!["English"]),
        ([false, true, false], vec!["Hebrew"]),
        ([true, true, false], vec!["Hebrew"]),
    ] {
        let mut c = style();
        c.columns = cols;
        let mut r = Reader::new_reading(
            chapter(vec![verse(1, ""), verse(2, "")]),
            1,
            c,
            Default::default(),
            fonts(),
        )
        .unwrap();
        assert_eq!(labels(&mut r), titles);
        let doc = r.document.as_ref().unwrap();
        if cols != [false, true, false] {
            assert!(!doc.items.iter().any(|i| i.track == 1));
            assert_eq!(doc.local_widths[0][1], 0.);
        }
        assert_eq!(r.layout.columns, cols);
    }
}
