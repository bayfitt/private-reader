use reader_gpu::{print::*, *};
use std::{
    fs,
    path::PathBuf,
    sync::{atomic::AtomicBool, OnceLock},
};

fn fonts() -> &'static Fonts {
    static FONTS: OnceLock<Fonts> = OnceLock::new();
    FONTS.get_or_init(|| Fonts::load().unwrap())
}
fn chapter() -> Chapter {
    parse_chapter(
        include_bytes!("fixtures/proverbs-21.json"),
        entry("Proverbs", 21).unwrap(),
    )
    .unwrap()
}
fn print(verses: &[Verse], settings: Settings, label: &str) -> (PathBuf, Snapshot, Vec<Page>) {
    let root = std::env::temp_dir().join(format!(
        "reader-print-followup-{label}-{}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let source = root.join("source.json");
    fs::write(&source, serde_json::to_vec(verses).unwrap()).unwrap();
    let snapshot = paginate(
        &[source],
        settings,
        &root.join("pages"),
        fonts(),
        &AtomicBool::new(false),
    )
    .unwrap();
    let pages = (1..=snapshot.pages)
        .map(|number| read_page(&snapshot, number).unwrap())
        .collect();
    (root, snapshot, pages)
}
fn clean(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_whitespace())
        .collect()
}

#[test]
fn mixed_hebrew_arabic_print_pdf_uses_pinned_rtl_arabic_glyphs() {
    let arabic = "مَثَلٌ";
    let source = format!("מִלָּה {arabic} דָּבָר");
    let verse = Verse {
        library_source: true,
        reference: "Genesis 1:1".into(),
        hebrew: source,
        plain: "mixed script source".into(),
        display: "mixed script source".into(),
        vowel_eligibility: Some('1'),
        ..Verse::default()
    };
    let (root, snapshot, pages) = print(
        &[verse],
        Settings::default(),
        "mixed-hebrew-arabic",
    );
    let fallback = fonts()
        .0
        .iter()
        .position(|font| font.id == "source-fallback-0")
        .unwrap();
    let placed = pages
        .iter()
        .flat_map(|page| &page.text)
        .find(|placed| placed.shape.text.contains(arabic))
        .expect("mixed Hebrew and Arabic source was laid out");
    assert!(placed
        .shape
        .glyphs
        .iter()
        .any(|glyph| glyph.font == fallback && glyph.gid != 0));
    assert!(placed
        .shape
        .glyphs
        .iter()
        .all(|glyph| glyph.font != fallback || glyph.gid != 0));

    // Arabic must keep its shaping direction even when the outer text run is
    // marked left-to-right. The fallback path should match direct RTL shaping.
    let expected = fonts().shape(arabic, fallback, 24., true).unwrap();
    let shaped = fonts()
        .shape(arabic, DEFAULT_HEBREW_FONT, 24., false)
        .unwrap();
    let left_to_right = fonts().shape(arabic, fallback, 24., false).unwrap();
    let glyph_signature = |shape: &Shape| {
        shape
            .glyphs
            .iter()
            .map(|glyph| (glyph.font, glyph.gid, glyph.cluster))
            .collect::<Vec<_>>()
    };
    assert_ne!(glyph_signature(&expected), glyph_signature(&left_to_right));
    assert_eq!(glyph_signature(&shaped), glyph_signature(&expected));

    let bytes = pdf(&snapshot, &[1], fonts(), &AtomicBool::new(false)).unwrap();
    assert!(bytes.starts_with(b"%PDF-"));
    assert!(bytes.len() > 5);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unsupported_print_characters_get_visible_markers_without_aborting_pdf() {
    let missing = '🦄';
    let hebrew = "שָׁלוֹם🦄 בַּיִת ".repeat(24).trim_end().to_owned();
    let english = "Supported English continues 🦄 across this sentence. "
        .repeat(18)
        .trim_end()
        .to_owned();
    let verse = Verse {
        reference: "Genesis 1:1".into(),
        hebrew: hebrew.clone(),
        plain: english.clone(),
        display: english.clone(),
        english: Some(english.clone()),
        h_words: vec!["שָׁלוֹם".into()],
        l_display: vec!["shalom".into()],
        ..Verse::default()
    };
    let settings = Settings {
        width: 240.,
        height: 200.,
        top: 10.,
        bottom: 10.,
        inside: 12.,
        outside: 12.,
        columns: [true, false, true],
        title: "Private Reader 🦄".into(),
        ..Settings::default()
    };
    let (root, snapshot, pages) = print(&[verse.clone()], settings, "unsupported-glyph-marker");
    assert!(snapshot.pages > 1, "fixture must exercise page breaks");

    let body: Vec<_> = pages
        .iter()
        .flat_map(|page| &page.text)
        .filter(|placed| placed.shape.size >= snapshot.settings.size)
        .collect();
    let printed_hebrew = body
        .iter()
        .filter(|placed| placed.shape.font == DEFAULT_HEBREW_FONT)
        .map(|placed| placed.shape.text.as_str())
        .collect::<String>();
    let printed_english = body
        .iter()
        .filter(|placed| placed.shape.font == 1)
        .map(|placed| placed.shape.text.as_str())
        .collect::<String>();
    assert_eq!(printed_hebrew, hebrew);
    assert_eq!(printed_english, english);

    let marked = body
        .iter()
        .find(|placed| placed.shape.text.contains(missing))
        .expect("the original unsupported character remains attached to its marked glyphs");
    let source_offset = marked.shape.text.find(missing).unwrap() as u32;
    let visible_marker_glyphs = marked
        .shape
        .glyphs
        .iter()
        .filter(|glyph| glyph.cluster == source_offset)
        .collect::<Vec<_>>();
    assert!(visible_marker_glyphs.len() >= 3, "the compact ASCII marker should render visibly");
    assert!(visible_marker_glyphs.iter().all(|glyph| glyph.gid != 0));

    let all_pages = (1..=snapshot.pages).collect::<Vec<_>>();
    let full_pdf = pdf(&snapshot, &all_pages, fonts(), &AtomicBool::new(false)).unwrap();
    assert!(full_pdf.starts_with(b"%PDF-"));
    let later_page_pdf = pdf(&snapshot, &[2], fonts(), &AtomicBool::new(false)).unwrap();
    assert!(later_page_pdf.starts_with(b"%PDF-"));
    fs::remove_dir_all(root).unwrap();

    let narrow_settings = Settings {
        width: 144.,
        height: 144.,
        size: 48.,
        top: 0.,
        bottom: 0.,
        inside: 22.,
        outside: 22.,
        title: "Reader".into(),
        ..Settings::default()
    };
    let (narrow_root, narrow_snapshot, narrow_pages) =
        print(&[verse], narrow_settings, "narrow-unsupported-marker");
    let footer_text = narrow_pages
        .last()
        .unwrap()
        .text
        .iter()
        .filter(|placed| placed.shape.size <= 9.)
        .map(|placed| placed.shape.text.as_str())
        .collect::<String>();
    assert!(footer_text.contains("עמוד"));
    assert!(footer_text.contains("Reader"));
    assert!(footer_text.contains("Page"));
    let (marker_page, marker) = narrow_pages
        .iter()
        .flat_map(|page| page.text.iter().map(move |placed| (page, placed)))
        .find(|(_, placed)| placed.shape.text.contains(missing))
        .expect("narrow three-column print keeps the unsupported character visible");
    let narrow_column = narrow_snapshot.settings.layout(marker_page.number).column();
    assert!(marker.shape.width() * marker.scale_x <= narrow_column + 0.01);
    let narrow_pdf = pdf(
        &narrow_snapshot,
        &(1..=narrow_snapshot.pages).collect::<Vec<_>>(),
        fonts(),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(narrow_pdf.starts_with(b"%PDF-"));
    fs::remove_dir_all(narrow_root).unwrap();
}

#[test]
fn print_track_sizes_reach_paired_and_independent_pdf_shapes() {
    let verse = chapter().verses[12].clone();
    let paired_settings = Settings {
        track_sizes: Some([12., 20., 28.]),
        ..Settings::default()
    };
    let (paired_root, paired_snapshot, paired_pages) =
        print(&[verse.clone()], paired_settings, "paired-track-sizes");
    let paired_body: Vec<_> = paired_pages
        .iter()
        .flat_map(|page| &page.text)
        .filter(|placed| placed.shape.size > 9.)
        .collect();
    assert!(paired_body
        .iter()
        .any(|placed| placed.shape.font == DEFAULT_HEBREW_FONT && placed.shape.size == 12.));
    assert!(paired_body
        .iter()
        .any(|placed| placed.shape.font == 2 && placed.shape.size == 20.));
    assert!(paired_body
        .iter()
        .any(|placed| placed.shape.font == 1 && placed.shape.size == 28.));
    let paired_pdf = pdf(
        &paired_snapshot,
        &(1..=paired_snapshot.pages).collect::<Vec<_>>(),
        fonts(),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(paired_pdf.starts_with(b"%PDF-"));
    fs::remove_dir_all(paired_root).unwrap();

    let independent_settings = Settings {
        columns: [true, false, true],
        track_sizes: Some([14., 20., 30.]),
        ..Settings::default()
    };
    let (independent_root, independent_snapshot, independent_pages) = print(
        &[verse.clone()],
        independent_settings,
        "independent-track-sizes",
    );
    let independent_body: Vec<_> = independent_pages
        .iter()
        .flat_map(|page| &page.text)
        .filter(|placed| placed.shape.size > 9.)
        .collect();
    assert!(independent_body
        .iter()
        .any(|placed| placed.shape.font == DEFAULT_HEBREW_FONT && placed.shape.size == 14.));
    assert!(independent_body
        .iter()
        .any(|placed| placed.shape.font == 1 && placed.shape.size == 30.));
    let independent_pdf = pdf(
        &independent_snapshot,
        &(1..=independent_snapshot.pages).collect::<Vec<_>>(),
        fonts(),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(independent_pdf.starts_with(b"%PDF-"));
    fs::remove_dir_all(independent_root).unwrap();

    let legacy: Settings = serde_json::from_str(r#"{"size":18.0}"#).unwrap();
    assert_eq!(legacy.track_sizes, None);
    let (legacy_root, legacy_snapshot, legacy_pages) =
        print(&[verse.clone()], legacy, "legacy-track-size-default");
    let legacy_body: Vec<_> = legacy_pages
        .iter()
        .flat_map(|page| &page.text)
        .filter(|placed| placed.shape.size > 9.)
        .collect();
    assert!(legacy_body
        .iter()
        .any(|placed| placed.shape.font == DEFAULT_HEBREW_FONT && placed.shape.size == 18.));
    assert!(legacy_body
        .iter()
        .any(|placed| placed.shape.font == 2 && placed.shape.size == 18.));
    assert!(legacy_body
        .iter()
        .any(|placed| placed.shape.font == 1 && placed.shape.size == 18.));
    assert!(pdf(
        &legacy_snapshot,
        &(1..=legacy_snapshot.pages).collect::<Vec<_>>(),
        fonts(),
        &AtomicBool::new(false),
    )
    .unwrap()
    .starts_with(b"%PDF-"));
    fs::remove_dir_all(legacy_root).unwrap();

    let mut overridden = verse;
    let hebrew_word = overridden.h_words[0].clone();
    let latin_word = overridden.l_display[0].clone();
    overridden.h_words = vec![hebrew_word; 60];
    overridden.l_display = vec![latin_word; 60];
    overridden.hebrew = overridden.h_words.join(" ");
    overridden.english = Some("God created the heavens and the earth. ".repeat(60));
    let overridden_settings = Settings {
        width: 420.,
        height: 180.,
        top: 0.,
        bottom: 0.,
        inside: 8.,
        outside: 8.,
        track_sizes: Some([12., 20., 30.]),
        overrides: [(2, 36.)].into_iter().collect(),
        compression_limit: Some(0),
        english_hyphenation: false,
        ..Settings::default()
    };
    let (override_root, override_snapshot, override_pages) = print(
        &[overridden],
        overridden_settings,
        "track-sizes-page-override",
    );
    assert!(override_snapshot.pages > 2);
    let second_page = &override_pages[1];
    assert!(second_page.text.iter().any(|placed| {
        placed.shape.font == DEFAULT_HEBREW_FONT && placed.shape.size == 24.
    }));
    assert!(second_page
        .text
        .iter()
        .any(|placed| placed.shape.font == 2 && placed.shape.size == 40.));
    assert!(second_page
        .text
        .iter()
        .any(|placed| placed.shape.font == 1 && placed.shape.size == 48.));
    assert!(pdf(
        &override_snapshot,
        &(1..=override_snapshot.pages).collect::<Vec<_>>(),
        fonts(),
        &AtomicBool::new(false),
    )
    .unwrap()
    .starts_with(b"%PDF-"));
    fs::remove_dir_all(override_root).unwrap();
}

#[test]
fn page_break_preserves_whole_verse_fitting_without_size_override() {
    let verse = &chapter().verses[12];
    let tall = Settings {
        width: 420.,
        height: 1000.,
        title: "Proverbs 21:13".into(),
        ..Settings::default()
    };
    let short = Settings {
        width: 420.,
        height: 180.,
        landscape: true,
        title: "Proverbs 21:13".into(),
        ..Settings::default()
    };
    let (tall_root, _, tall_pages) = print(&[verse.clone()], tall, "tall-carry");
    let (short_root, _, short_pages) = print(&[verse.clone()], short, "short-carry");
    assert!(short_pages.len() > 1);
    let signature = |pages: &[Page]| {
        pages
            .iter()
            .flat_map(|page| {
                page.text[..page.text.len() - 3]
                    .iter()
                    .filter(|placed| placed.shape.size > 17.9)
                    .map(|placed| {
                        (
                            placed.shape.text.clone(),
                            placed.shape.font,
                            placed.scale_x.to_bits(),
                            ((placed.x - page.left) * 100.).round() as i32,
                        )
                    })
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(signature(&tall_pages), signature(&short_pages));
    fs::remove_dir_all(tall_root).unwrap();
    fs::remove_dir_all(short_root).unwrap();
}

#[test]
fn genesis_tov_and_hebrew_page_numbers_use_the_same_sr_face_in_both_styles() {
    let chapter = parse_chapter(
        include_bytes!("fixtures/genesis-1.json"),
        entry("Genesis", 1).unwrap(),
    ).unwrap();
    let verse = &chapter.verses[3];
    let tov = "ט\u{0591}וֹב";
    assert!(verse.hebrew.contains(tov));
    for serif in [false, true] {
        let settings = Settings { serif, columns: [true; 3], ..Settings::default() };
        let (root, _, pages) = print(std::slice::from_ref(verse), settings, "genesis-tov-sr");
        let text: Vec<_> = pages.iter().flat_map(|p| &p.text).collect();
        for part in [tov, "עמוד"] {
            let shape = &text.iter().find(|p| p.shape.text.contains(part)).unwrap().shape;
            assert_eq!(shape.font, DEFAULT_HEBREW_FONT);
            assert_eq!(fonts().0[shape.font].id, "ezra-sil-sr");
            assert!(shape.glyphs.iter().all(|g| g.font == DEFAULT_HEBREW_FONT && g.gid != 0));
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn default_print_fills_hebrew_without_stretching_letters_or_vowels() {
    let settings = Settings {
        columns: [true, false, true],
        ..Settings::default()
    };
    assert_eq!(settings.margins(1), (24., 24.));
    assert_eq!(settings.margins(2), (24., 24.));
    let bound = Settings { gutter: 18., ..settings.clone() };
    assert_eq!(bound.margins(1), (42., 24.));
    assert_eq!(bound.margins(2), (24., 42.));
    let verse = Verse {
        hebrew: "אָמַר מֹשֶׁה בֶּן הָרַב ".repeat(11).trim_end().into(),
        english: Some("A parallel English text.".into()),
        ..Verse::default()
    };
    let (root, snapshot, pages) = print(&[verse], settings, "hebrew-fill");
    let config = snapshot.settings.layout(1);
    let lines: Vec<_> = pages[0].text.iter().filter(|p| {
        p.shape.font == config.hebrew_font && p.shape.size == config.size
    }).collect();
    assert!(lines.len() > 2);
    let mut expanded = 0;
    for (i, placed) in lines.iter().enumerate() {
        let shaped = &placed.shape;
        let source = fonts().shape(&shaped.text, shaped.font, shaped.size, true).unwrap();
        assert_eq!(placed.scale_x, 1.);
        assert!(placed.x + shaped.lo >= pages[0].left - 0.01);
        assert!((placed.x + shaped.hi - pages[0].left - config.column()).abs() < 0.01);
        if i + 1 == lines.len() {
            assert!((shaped.width() - source.width()).abs() < 0.01);
        } else if shaped.width() > source.width() + 0.01 {
            expanded += 1;
        }
        assert_eq!(shaped.glyphs.len(), source.glyphs.len());
        let mut cluster_offsets = std::collections::BTreeMap::new();
        for (a, b) in shaped.glyphs.iter().zip(&source.glyphs) {
            assert_eq!((a.gid, a.cluster, a.y), (b.gid, b.cluster, b.y));
            let shift = a.x - b.x;
            let expected = cluster_offsets.entry(a.cluster).or_insert(shift);
            assert!((shift - *expected).abs() < 0.001);
        }
    }
    assert!(expanded > 0);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn missing_transliteration_reclaims_width_without_fallback_or_warning() {
    let mut verse = chapter().verses[18].clone();
    verse.hebrew = "א".into();
    verse.h_words.clear();
    verse.l_plain.clear();
    verse.l_display.clear();
    assert!(project_transliteration(&verse.hebrew).is_none());
    verse.display = "UNVERIFIED DISPLAY".into();
    verse.plain = "UNVERIFIED PLAIN".into();
    for serif in [false, true] {
        let settings = Settings {
            serif,
            ..Settings::default()
        };
        let (root, snapshot, pages) = print(
            &[verse.clone()],
            settings,
            if serif {
                "missing-serif"
            } else {
                "missing-sans"
            },
        );
        let hebrew_font = DEFAULT_HEBREW_FONT;
        let english_font = if serif { 5 } else { 1 };
        let body: Vec<_> = pages
            .iter()
            .flat_map(|page| page.text.iter())
            .filter(|placed| placed.shape.size >= 17.9)
            .collect();
        assert!(body
            .iter()
            .all(|placed| [hebrew_font, english_font].contains(&placed.shape.font)));
        let hebrew = body
            .iter()
            .filter(|placed| placed.shape.font == hebrew_font)
            .map(|placed| placed.shape.text.as_str())
            .collect::<String>();
        let english = body
            .iter()
            .filter(|placed| placed.shape.font == english_font)
            .map(|placed| placed.shape.text.as_str())
            .collect::<String>();
        assert_eq!(hebrew, verse.hebrew);
        assert_eq!(english, verse.english.clone().unwrap());
        for page in &pages {
            let config = snapshot.settings.layout(page.number);
            let mut visible = config;
            visible.columns = [true, false, true];
            assert!(visible.column() > config.column());
            for placed in page.text.iter().filter(|placed| placed.shape.size >= 17.9) {
                if placed.shape.font == hebrew_font {
                    assert!((placed.x + placed.shape.hi - page.left - visible.column()).abs() < 0.01);
                    assert!(placed.x + placed.shape.lo >= page.left - 0.01);
                } else {
                    assert!(placed.x + placed.shape.lo >= page.left + visible.left(2) - 0.01);
                }
            }
        }
        assert!(
            !pages.iter().flat_map(|page| &page.text).any(|placed| placed
                .shape
                .text
                .contains("Unpaired")
                || placed.shape.text.contains("unavailable")
                || placed.shape.text.contains("UNVERIFIED"))
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn trailing_space_does_not_force_an_english_word_to_split() {
    let verse = &chapter().verses[18];
    let word = fonts().shape("contentious ", 1, 32., false).unwrap();
    assert!(word.advance > word.width());
    let column = (word.width() + word.advance) / 2.;
    let settings = Settings {
        size: 32.,
        width: column * 3. + 98.,
        title: "Proverbs 21:19".into(),
        ..Settings::default()
    };
    let (root, _, pages) = print(&[verse.clone()], settings, "trailing-space");
    let english = pages
        .iter()
        .flat_map(|page| &page.text)
        .filter(|placed| placed.shape.font == 1 && placed.shape.size == 32.)
        .collect::<Vec<_>>();
    assert!(english
        .iter()
        .any(|placed| placed.shape.text.contains("contentious")));
    assert_eq!(
        english
            .iter()
            .map(|placed| placed.shape.text.as_str())
            .collect::<String>(),
        verse.english.clone().unwrap()
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn paired_verse_uses_right_edge_and_balances_english_at_matching_endpoints() {
    let verse = &chapter().verses[12];
    for serif in [false, true] {
        let settings = Settings {
            serif,
            compression_limit: None,
            english_hyphenation: false,
            ..Settings::default()
        };
        let (root, snapshot, pages) = print(
            &[verse.clone()],
            settings,
            if serif { "paired-serif" } else { "paired-sans" },
        );
        let hebrew_font = DEFAULT_HEBREW_FONT;
        let latin_font = if serif { 3 } else { 2 };
        let english_font = if serif { 5 } else { 1 };
        let page = &pages[0];
        let rows: Vec<_> = page
            .text
            .iter()
            .filter(|placed| placed.shape.font == latin_font)
            .collect();
        let english: Vec<_> = page
            .text
            .iter()
            .filter(|placed| placed.shape.font == english_font && placed.shape.size > 17.9)
            .collect();
        assert!(rows.len() >= 3);
        assert_eq!(english.len(), rows.len());
        let minimum = english
            .iter()
            .map(|placed| placed.scale_x)
            .fold(f32::INFINITY, f32::min);
        let maximum = english
            .iter()
            .map(|placed| placed.scale_x)
            .fold(0., f32::max);
        assert!(
            maximum / minimum < 1.7,
            "uneven fitting: {minimum}..{maximum}"
        );
        let frame_width = page.width - page.left - page.right;
        let column_width = (frame_width - 20.) / 3.;
        assert!(rows.iter().all(|latin| {
            (latin.x + latin.shape.lo - page.left - column_width - 10.).abs() < 0.02
        }));
        for (latin, english) in rows.iter().zip(&english) {
            assert_eq!(latin.scale_x, 1.);
            assert!((latin.baseline - english.baseline).abs() < 0.01);
            assert!((english.scale_x - minimum).abs() < 0.0001);
            assert!(english.shape.width() * english.scale_x <= column_width + 0.02);
        }
        assert!((rows[0].x + rows[0].shape.lo - page.left - snapshot.settings.layout(1).left(1)).abs() < 0.02);
        for placed in page
            .text
            .iter()
            .filter(|placed| placed.shape.font == hebrew_font && placed.shape.size > 17.9)
        {
            assert_eq!(placed.scale_x, 1.);
            assert!((placed.x + placed.shape.hi - page.left - column_width).abs() < 0.01);
        }
        assert_eq!(
            english
                .iter()
                .map(|placed| placed.shape.text.as_str())
                .collect::<String>(),
            verse.english.clone().unwrap()
        );
        assert_eq!(
            clean(
                &rows
                    .iter()
                    .map(|placed| placed.shape.text.as_str())
                    .collect::<String>()
            ),
            clean(&verse.display)
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn narrow_paired_missing_and_both_bindings_keep_every_attested_source() {
    let verses = &chapter().verses[12..23];
    for right_bound in [false, true] {
        for serif in [false, true] {
            let mut settings = Settings {
                width: 420.,
                height: 595.,
                right_bound,
                serif,
                english_hyphenation: false,
                title: "Proverbs 21:13–23".into(),
                ..Settings::default()
            };
            settings.overrides.insert(2, 22.);
            let (root, snapshot, pages) =
                print(verses, settings, &format!("narrow-{right_bound}-{serif}"));
            assert!(pages.len() >= 2);
            let hebrew_font = DEFAULT_HEBREW_FONT;
            let latin_font = if serif { 3 } else { 2 };
            let english_font = if serif { 5 } else { 1 };
            let mut actual_english = String::new();
            let mut actual_latin = String::new();
            for page in &pages {
                assert_eq!(
                    (page.left, page.right),
                    snapshot.settings.margins(page.number)
                );
                for placed in &page.text {
                    assert!(placed.scale_x.is_finite() && placed.scale_x > 0.);
                    assert!(placed.x + placed.shape.lo * placed.scale_x >= page.left - 0.02);
                    assert!(
                        placed.x + placed.shape.hi * placed.scale_x
                            <= page.width - page.right + 0.02
                    );
                    if placed.shape.size > 17.9 {
                        if [hebrew_font, latin_font].contains(&placed.shape.font) {
                            assert_eq!(placed.scale_x, 1.);
                        }
                        if placed.shape.font == hebrew_font {
                            let column=snapshot.settings.layout(page.number).column();
                            assert!((placed.x + placed.shape.hi - page.left - column).abs() < 0.02);
                        }
                        if placed.shape.font == english_font {
                            actual_english.push_str(&placed.shape.text);
                        }
                        if placed.shape.font == latin_font {
                            actual_latin.push_str(&placed.shape.text);
                        }
                    }
                }
            }
            let expected_english = verses
                .iter()
                .map(|verse| verse.english.as_deref().unwrap_or(""))
                .collect::<String>();
            let expected_latin = verses
                .iter()
                .filter(|verse| verse.unavailable.is_none())
                .map(|verse| verse.display.as_str())
                .collect::<String>();
            assert_eq!(actual_english, expected_english);
            assert_eq!(clean(&actual_latin), clean(&expected_latin));
            fs::remove_dir_all(root).unwrap();
        }
    }
}

#[test]
fn real_proverbs_17_retains_honest_maqaf_pairs_both_fonts() {
    let verse = &chapter().verses[16];
    for serif in [false, true] {
        let (root, _, pages) = print(
            &[verse.clone()],
            Settings {
                serif,
                ..Settings::default()
            },
            &format!("verse17-{serif}"),
        );
        let hebrew_font = DEFAULT_HEBREW_FONT;
        let latin_font = if serif { 3 } else { 2 };
        let hebrew = pages
            .iter()
            .flat_map(|page| &page.text)
            .filter(|placed| placed.shape.font == hebrew_font && placed.shape.size > 17.9)
            .map(|placed| placed.shape.text.as_str())
            .collect::<String>();
        let latin = pages
            .iter()
            .flat_map(|page| &page.text)
            .filter(|placed| placed.shape.font == latin_font)
            .map(|placed| placed.shape.text.as_str())
            .collect::<String>();
        assert_eq!(clean(&hebrew), clean(&verse.h_words.join(" ")));
        assert_eq!(clean(&latin), clean(&verse.display));
        let hebrew_rows: Vec<_> = pages[0]
            .text
            .iter()
            .filter(|placed| placed.shape.font == hebrew_font && placed.shape.size > 17.9)
            .collect();
        let latin_rows: Vec<_> = pages[0]
            .text
            .iter()
            .filter(|placed| placed.shape.font == latin_font)
            .collect();
        assert_eq!(hebrew_rows.len(), latin_rows.len());
        for (hebrew, latin) in hebrew_rows.iter().zip(latin_rows) {
            assert_eq!(
                hebrew.shape.text.matches('־').count(),
                latin.shape.text.matches('־').count()
            );
        }
        fs::remove_dir_all(root).unwrap();
    }
}
