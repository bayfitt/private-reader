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
