use reader_gpu::print::*;
use reader_gpu::*;
use std::{
    fs,
    path::PathBuf,
    sync::{atomic::AtomicBool, OnceLock},
};
fn fonts() -> &'static Fonts {
    static F: OnceLock<Fonts> = OnceLock::new();
    F.get_or_init(|| Fonts::load().unwrap())
}
fn chapter() -> Chapter {
    parse_chapter(
        include_bytes!("fixtures/proverbs-21.json"),
        entry("Proverbs", 21).unwrap(),
    )
    .unwrap()
}
fn cfg() -> Layout {
    Layout {
        width: 412.,
        height: 780.,
        size: 18.,
        density: 1.,
        face: 0,
        trope: true,
        hebrew_font: 0,
        english_font: 1,
        columns: [true; 3],
        theme: 0,
    }
}
fn dir(label: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("gpu02-{label}-{}", std::process::id()));
    fs::create_dir_all(&p).unwrap();
    p
}
#[test]
fn reproduced_verse_now_pairs_by_attested_maqaf() {
    let ch = chapter();
    for face in 0..2 {
        let mut c = cfg();
        c.face = face;
        for n in 15..18 {
            let p = plan_verse(&ch.verses[n], n, fonts(), c).unwrap();
            assert!(p.error.is_none(), "{}", ch.verses[n].reference);
            if n == 16 {
                assert!(p.rows.iter().any(|r| r.continuation.len() == 1));
                let r = p.rows.iter().find(|r| !r.continuation.is_empty()).unwrap();
                assert_eq!(
                    format!("{}{}", r.h.text, r.continuation[0].0.text),
                    r.hebrew
                );
                assert_eq!(format!("{}{}", r.l.text, r.continuation[0].1.text), r.latin);
            }
        }
    }
}
#[test]
fn extreme_zoom_keeps_complete_unpaired_source() {
    let v = &chapter().verses[16];
    let mut c = cfg();
    c.size = 64.;
    let p = plan_verse(v, 16, fonts(), c).unwrap();
    assert!(p.error.is_some());
    assert!(!p.source.is_empty());
    for (font, text) in [(0, v.hebrew.as_str()), (2, v.display.as_str())] {
        let reconstructed = p
            .source
            .iter()
            .filter(|p| p.shape.glyphs.first().unwrap().font == font)
            .map(|p| p.shape.text.as_str())
            .collect::<String>();
        assert_eq!(reconstructed, text);
    }
    for p in &p.source {
        assert_eq!(p.scale_x, 1.);
        assert!(p.x + p.shape.lo >= -0.01);
        assert!(p.x + p.shape.hi <= c.width + 0.01);
    }
}
#[test]
fn all_columns_and_themes_have_natural_geometry() {
    let v = &chapter().verses[16];
    for mask in 1..8 {
        for theme in 0..3 {
            for face in 0..2 {
                let mut c = cfg();
                c.columns = [mask & 1 != 0, mask & 2 != 0, mask & 4 != 0];
                c.theme = theme;
                c.face = face;
                let p = plan_verse(v, 16, fonts(), c).unwrap();
                let mut scene = Scene::default();
                place_plan(&mut scene, &p, 0., fonts(), c, false).unwrap();
                for p in &scene.text {
                    assert_eq!(p.color, c.ink());
                    assert!(p.x + p.shape.lo * p.scale_x >= -0.1);
                    assert!(
                        p.x + p.shape.hi * p.scale_x <= c.width + 0.1,
                        "mask={mask} {:?}",
                        p
                    );
                    if p.shape.glyphs[0].font == 0 {
                        assert_eq!(p.scale_x, 1.);
                    }
                }
            }
        }
    }
}
#[test]
fn font_selectors_and_copy_preserve_raw_plain() {
    let ch = chapter();
    for hf in [0, 4, DEFAULT_HEBREW_FONT] {
        for ef in [1, 5] {
            let mut c = cfg();
            c.hebrew_font = hf;
            c.english_font = ef;
            let p = plan_verse(&ch.verses[16], 16, fonts(), c).unwrap();
            assert_eq!(p.rows[0].h.glyphs[0].font, hf);
            assert_eq!(p.rows[0].e.as_ref().unwrap().glyphs[0].font, ef);
        }
    }
    let v = &ch.verses[16];
    assert_eq!(copy_text(v, 1, true), v.display);
    assert_eq!(copy_text(v, 1, false), v.plain);
    assert_eq!(copy_text(v, 3, true), v.plain);
    assert_eq!(copy_text(v, 0, true), v.hebrew);
}
#[test]
fn zoom_keeps_selected_verse_near_focus() {
    let mut r = Reader::new(chapter(), 17, cfg(), fonts()).unwrap();
    r.scene(fonts()).unwrap();
    let before = r.scroll;
    let mut c = cfg();
    c.size = 22.;
    r.reflow_at(c, fonts(), 200.).unwrap();
    assert!(r.scroll.is_finite());
    assert_ne!(r.scroll, before);
    r.scene(fonts()).unwrap();
    assert!(r.visible.iter().any(|v| v.reference == "Proverbs 21:17"));
}
#[test]
fn print_margins_bindings_overrides_columns_and_cancellation() {
    let root = dir("print-tests");
    let source = root.join("source.json");
    let ch = chapter();
    fs::write(&source, serde_json::to_vec(&ch.verses[12..23]).unwrap()).unwrap();
    // Existing bound-book presets retain their asymmetric margins.
    let mut s = Settings {
        inside: 36.,
        gutter: 18.,
        ..Settings::default()
    };
    assert_eq!(s.margins(1), (54., 24.));
    assert_eq!(s.margins(2), (24., 54.));
    s.right_bound = true;
    assert_eq!(s.margins(1), (24., 54.));
    assert_eq!(s.margins(2), (54., 24.));
    let cancel = AtomicBool::new(false);
    let snap = paginate(
        &[source.clone()],
        s.clone(),
        &root.join("base"),
        fonts(),
        &cancel,
    )
    .unwrap();
    assert!(snap.pages >= 2);
    for n in 1..=snap.pages {
        let p = read_page(&snap, n).unwrap();
        assert_eq!((p.left, p.right), s.margins(n));
        assert!(p.text.iter().all(|p| p.color == [0., 0., 0., 1.]));
        assert!(p
            .text
            .iter()
            .any(|p| p.shape.text == format!("Page {n} of {}", snap.pages)));
    }
    let original = read_page(&snap, 2).unwrap();
    s.overrides.insert(2, 24.);
    let changed = paginate(
        &[source.clone()],
        s.clone(),
        &root.join("override"),
        fonts(),
        &cancel,
    )
    .unwrap();
    assert_eq!(read_page(&changed, 2).unwrap().size, 24.);
    assert_ne!(
        serde_json::to_vec(&original.text).unwrap(),
        serde_json::to_vec(&read_page(&changed, 2).unwrap().text).unwrap()
    );
    s.overrides.clear();
    for mask in 1..8 {
        s.columns = [mask & 1 != 0, mask & 2 != 0, mask & 4 != 0];
        let snap = paginate(
            &[source.clone()],
            s.clone(),
            &root.join(format!("cols-{mask}")),
            fonts(),
            &cancel,
        )
        .unwrap();
        assert!(snap.pages > 0);
    }
    let canceled = AtomicBool::new(true);
    assert_eq!(
        paginate(&[source], s, &root.join("canceled"), fonts(), &canceled).unwrap_err(),
        "Canceled"
    );
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn no_all_hidden_or_invalid_print_settings() {
    let mut s = Settings::default();
    s.columns = [false; 3];
    assert!(s.validate().is_err());
    s.columns = [true; 3];
    s.gutter = 500.;
    assert!(s.validate().is_err());
    assert_eq!(hebrew_number(15), "ט״ו");
    assert_eq!(hebrew_number(16), "ט״ז");
}
#[test]
fn unmapped_verse_rebuilds_transliteration_and_retains_attested_english() {
    let c = chapter();
    let v = &c.verses[18];
    assert_eq!(v.h_words.len(), v.l_plain.len());
    assert_eq!(v.plain, project_transliteration(&v.hebrew).unwrap().0);
    assert!(v.english.as_deref().unwrap().contains("desert"));
    assert_eq!(copy_text(v, 2, true), v.english.clone().unwrap());
}
#[test]
fn every_print_setting_changes_actual_plan() {
    let root = dir("settings");
    let source = root.join("source.json");
    let ch = chapter();
    fs::write(&source, serde_json::to_vec(&ch.verses[12..23]).unwrap()).unwrap();
    let cancel = AtomicBool::new(false);
    // Binding direction only affects placement when a binding allowance exists.
    let s = Settings {
        gutter: 18.,
        ..Settings::default()
    };
    let base = paginate(
        &[source.clone()],
        s.clone(),
        &root.join("base"),
        fonts(),
        &cancel,
    )
    .unwrap();
    let signature = |snap: &Snapshot| {
        let ps = (1..=snap.pages)
            .map(|n| read_page(snap, n).unwrap().text)
            .collect::<Vec<_>>();
        digest(&serde_json::to_vec(&ps).unwrap())
    };
    let baseline = signature(&base);
    for key in [
        "width",
        "height",
        "top",
        "bottom",
        "inside",
        "outside",
        "gutter",
        "size",
        "family",
        "binding",
        "orientation",
    ] {
        let mut s = s.clone();
        match key {
            "width" => s.width = 680.,
            "height" => s.height = 900.,
            "top" => s.top = 60.,
            "bottom" => s.bottom = 72.,
            "inside" => s.inside = 60.,
            "outside" => s.outside = 42.,
            "gutter" => s.gutter = 30.,
            "size" => s.size = 22.,
            "family" => s.serif = true,
            "binding" => s.right_bound = true,
            _ => s.landscape = true,
        };
        let snap = paginate(&[source.clone()], s, &root.join(key), fonts(), &cancel).unwrap();
        assert_ne!(
            signature(&snap),
            baseline,
            "{key} did not affect rendered page plans"
        );
    }
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn print_never_loses_attested_english_across_overrides() {
    let root = dir("english");
    let source = root.join("source.json");
    let ch = chapter();
    fs::write(&source, serde_json::to_vec(&ch.verses[12..23]).unwrap()).unwrap();
    let mut s = Settings::default();
    s.title = "x".into();
    s.overrides.insert(2, 24.);
    s.english_hyphenation = false;
    let snap = paginate(
        &[source],
        s,
        &root.join("pages"),
        fonts(),
        &AtomicBool::new(false),
    )
    .unwrap();
    let actual = (1..=snap.pages)
        .flat_map(|n| {
            read_page(&snap, n)
                .unwrap()
                .text
                .into_iter()
                .filter(|p| p.shape.font == 1 && p.shape.size >= 17.9)
                .map(|p| p.shape.text)
        })
        .collect::<String>();
    let expected = ch.verses[12..23]
        .iter()
        .map(|v| v.english.as_deref().unwrap_or("Not attested"))
        .collect::<String>();
    let clean = |s: String| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    assert_eq!(clean(actual), clean(expected));
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn one_print_family_includes_warnings_and_footer() {
    let root = dir("families");
    let source = root.join("source.json");
    let ch = chapter();
    fs::write(&source, serde_json::to_vec(&ch.verses[12..23]).unwrap()).unwrap();
    for serif in [false, true] {
        let mut s = Settings::default();
        s.serif = serif;
        let snapshot = paginate(
            &[source.clone()],
            s,
            &root.join(if serif { "serif" } else { "sans" }),
            fonts(),
            &AtomicBool::new(false),
        )
        .unwrap();
        let allowed = if serif { [3, DEFAULT_HEBREW_FONT, 5] } else { [DEFAULT_HEBREW_FONT, 1, 2] };
        for n in 1..=snapshot.pages {
            for p in read_page(&snapshot, n).unwrap().text {
                assert!(
                    allowed.contains(&p.shape.font),
                    "wrong family in {}",
                    p.shape.text
                );
                assert!(p.shape.glyphs.iter().all(|g| allowed.contains(&g.font)));
            }
        }
    }
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn narrow_custom_paper_rejects_overlapping_required_footer() {
    let root = dir("narrow-footer");
    let source = root.join("source.json");
    let ch = chapter();
    fs::write(&source, serde_json::to_vec(&ch.verses[16..17]).unwrap()).unwrap();
    let mut s = Settings::default();
    s.width = 144.;
    s.height = 144.;
    s.top = 0.;
    s.bottom = 0.;
    s.inside = 0.;
    s.outside = 0.;
    s.gutter = 0.;
    s.size = 8.;
    s.title = "Genesis 50:26 – Proverbs 31:31".into();
    let result = paginate(
        &[source],
        s,
        &root.join("pages"),
        fonts(),
        &AtomicBool::new(false),
    );
    assert!(result.unwrap_err().contains("Required footer does not fit"));
    fs::remove_dir_all(root).unwrap();
}
