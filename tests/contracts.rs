use reader_gpu::*;
use std::sync::OnceLock;
fn fonts() -> &'static Fonts {
    static F: OnceLock<Fonts> = OnceLock::new();
    F.get_or_init(|| Fonts::load().unwrap())
}
fn chapter() -> Chapter {
    parse_chapter(
        include_bytes!("fixtures/genesis-1.json"),
        entry("Genesis", 1).unwrap(),
    )
    .unwrap()
}
fn config(face: usize, trope: bool, width: f32) -> Layout {
    Layout {
        width,
        height: 800.,
        size: 18.,
        density: 1.,
        face,
        trope,
        hebrew_font: 0,
        english_font: 1,
        columns: [true; 3],
        theme: 1,
    }
}
#[test]
fn approved_parser_and_raw_plain_copy() {
    let c = chapter();
    assert_eq!(c.verses.len(), 31);
    let v = &c.verses[2];
    assert_eq!(v.h_words.len(), 5);
    assert_eq!(v.h_words.len(), v.l_display.len());
    assert_eq!(copy_text(v, 1, false), "ṿayōmer elōhim yhi ōr ṿayhi ōr.");
    assert_eq!(
        copy_text(v, 1, true),
        "ṿay\u{e93d}mer elōh\u{e86a}m yh\u{e87c} \u{e91f}r ṿ\u{e827}yhi־\u{e94d}r׃"
    );
    assert!(v.english.as_ref().unwrap().starts_with("And God said"));
}
#[test]
fn tampered_endpoint_is_rejected() {
    let mut bytes = include_bytes!("fixtures/genesis-1.json").to_vec();
    bytes.push(b' ');
    assert!(parse_chapter(&bytes, entry("Genesis", 1).unwrap()).is_err());
}
#[test]
fn source_and_run_checks_fail_closed() {
    for field in ["raw", "plain_sha256", "marked"] {
        let mut value: serde_json::Value =
            serde_json::from_slice(include_bytes!("fixtures/genesis-1.json")).unwrap();
        value["Genesis 1:3"][field] = "broken".into();
        let bytes = serde_json::to_vec(&value).unwrap();
        let mut e = entry("Genesis", 1).unwrap();
        e.sha256 = digest(&bytes);
        assert!(parse_chapter(&bytes, e).is_err(), "field {field}");
    }
}
#[test]
fn font_identity_and_complete_pua_map() {
    let f = fonts();
    let map: std::collections::HashMap<String, String> =
        serde_json::from_str(include_str!("../assets/variants.json")).unwrap();
    assert_eq!(map.len(), 345);
    for text in map.values() {
        for font in [2, 3] {
            let s = f.shape(text, font, 36., false).unwrap();
            assert!(s.glyphs.iter().all(|g| g.gid != 0));
            assert_eq!(s.font_digest, f.0[font].hash);
            assert!(s.width() > 0.)
        }
    }
}
#[test]
fn paired_geometry_both_faces_modes_and_widths() {
    let c = chapter();
    for face in [0, 1] {
        for trope in [true, false] {
            for width in [390., 430., 840.] {
                let cfg = config(face, trope, width);
                for i in [2, 3] {
                    let p = plan_verse(&c.verses[i], i, fonts(), cfg).unwrap();
                    let mut at = 0;
                    for row in &p.rows {
                        assert_eq!(row.first, at);
                        assert!(row.end > at);
                        at = row.end;
                        assert_eq!(
                            row.hebrew,
                            c.verses[i].h_words[row.first..row.end].join(" ")
                        );
                        assert!(
                            (row.e.as_ref().unwrap().width() * row.english_scale - row.l.width())
                                .abs()
                                < 0.001
                        );
                        assert!(row.h.width() <= cfg.column());
                    }
                    assert_eq!(at, c.verses[i].h_words.len());
                    let mut scene = Scene::default();
                    place_plan(&mut scene, &p, 12., fonts(), cfg, false).unwrap();
                    assert!(scene
                        .text
                        .iter()
                        .filter(|p| p.shape.glyphs.iter().any(|g| g.font == 0))
                        .all(|p| p.scale_x == 1.));
                }
            }
        }
    }
}
#[test]
fn glyph_plan_rejects_other_font() {
    let f = fonts();
    let mut shape = f.shape("hello", 1, 18., false).unwrap();
    shape.font_digest = f.0[2].hash.clone();
    let scene = Scene {
        text: vec![Placed {
            shape,
            x: 0.,
            baseline: 20.,
            scale_x: 1.,
            color: [1.; 4],
        }],
        ..Default::default()
    };
    assert!(gpu::vertices(&scene, f, &mut gpu::Atlas::new(1024)).is_err());
}
#[test]
fn atlas_raster_has_coverage_and_reuses_glyph() {
    let f = fonts();
    let mut a = gpu::Atlas::new(1024);
    for font in [0, 2, 3] {
        let s = f
            .shape(
                if font == 0 {
                    "בְּרֵאשִׁ֖ית"
                } else {
                    "\u{e93d}"
                },
                font,
                48.,
                font == 0,
            )
            .unwrap();
        for g in &s.glyphs {
            let (_, new) = a.insert(f, font, g.gid, 48.).unwrap();
            assert_eq!(a.insert(f, font, g.gid, 48.).unwrap().1, false);
            let _ = new;
        }
    }
    assert!(a.pixels.iter().filter(|p| **p > 0).count() > 100);
}
#[test]
fn html_entities_and_rejected_markup() {
    assert_eq!(
        html_text("<b>God</b><br/>said &amp; did").unwrap(),
        "God said & did"
    );
    assert!(html_text("<script>x</script>").is_err());
    assert!(entry("Unknown", 1).is_err());
}
#[test]
fn unattested_english_is_not_invented() {
    let mut v = chapter().verses[2].clone();
    v.english = None;
    let p = plan_verse(&v, 2, fonts(), config(0, true, 390.)).unwrap();
    assert!(p.rows.iter().all(|r| r.e.is_none()));
    assert_eq!(copy_text(&v, 2, true), "");
}
#[test]
fn actual_reader_entry_scroll_reflow_copy_and_visible_mesh() {
    let c = chapter();
    let f = fonts();
    let mut r = Reader::new(c.clone(), 3, config(0, true, 390.), f).unwrap();
    let scene = r.scene(f).unwrap();
    assert!(r.visible.iter().any(|v| v.reference == "Genesis 1:3"));
    assert_eq!(r.copy(1), c.verses[2].display);
    let (mut atlas, mut count) = (gpu::Atlas::new(2048), 0);
    let (mesh, _) = gpu::vertices(&scene, f, &mut atlas).unwrap();
    assert!(mesh.len() > 100);
    for v in mesh.chunks(8) {
        assert!(v.iter().all(|x| x.is_finite()));
        if v[1] < r.header() {
            count += 1
        }
    }
    assert!(count > 0);
    r.move_scroll(123.);
    r.scene(f).unwrap();
    r.reflow(config(1, true, 840.), f).unwrap();
    let scene = r.scene(f).unwrap();
    gpu::vertices(&scene, f, &mut atlas).unwrap();
    r.reflow(config(0, false, 840.), f).unwrap();
    assert_eq!(r.copy(1), c.verses[2].plain);
    assert!(r.scene(f).is_ok());
}
#[test]
fn navigation_endpoint_fixtures_and_selected_passages() {
    for (book, chapter_no, verse, bytes) in [
        (
            "Genesis",
            2,
            1,
            include_bytes!("fixtures/genesis-2.json").as_slice(),
        ),
        (
            "Genesis",
            41,
            16,
            include_bytes!("fixtures/genesis-41.json").as_slice(),
        ),
        (
            "Proverbs",
            21,
            5,
            include_bytes!("fixtures/proverbs-21.json").as_slice(),
        ),
    ] {
        let c = parse_chapter(bytes, entry(book, chapter_no).unwrap()).unwrap();
        for face in [0, 1] {
            let mut reader =
                Reader::new(c.clone(), verse, config(face, true, 430.), fonts()).unwrap();
            let scene = reader.scene(fonts()).unwrap();
            assert!(!scene.text.is_empty());
            assert!(reader
                .visible
                .iter()
                .any(|v| v.reference == format!("{book} {chapter_no}:{verse}") && v.paired));
        }
    }
    assert_eq!(catalog().len(), 81);
}

#[test]
fn physical_column_order_and_unscaled_hebrew() {
    let f = fonts();
    let chapter = chapter();
    for (face, trope) in [(0, true), (1, true), (0, false)] {
        let c = config(face, trope, 430.);
        let left = c.margin();
        let col = c.column();
        let latin = left + col + c.gap();
        let english = latin + col + c.gap();
        let mut reader = Reader::new(chapter.clone(), 3, c, f).unwrap();
        let scene = reader.scene(f).unwrap();
        for (i, label) in [(0, "Hebrew"), (2, "English")] {
            let header = f.shape(label, 1, c.size * 0.57, false).unwrap();
            let displayed = &scene.overlay[i];
            assert_eq!(
                displayed
                    .shape
                    .glyphs
                    .iter()
                    .map(|g| g.gid)
                    .collect::<Vec<_>>(),
                header.glyphs.iter().map(|g| g.gid).collect::<Vec<_>>()
            );
            assert!((displayed.x - [left, latin, english][i]).abs() < 0.01);
        }
        let bounds = |p: &Placed| (p.x + p.shape.lo * p.scale_x, p.x + p.shape.hi * p.scale_x);
        for index in [2, 3] {
            let plan = plan_verse(&chapter.verses[index], index, f, c).unwrap();
            assert!(plan.error.is_none());
            let mut scene = Scene::default();
            place_plan(&mut scene, &plan, 0., f, c, false).unwrap();
            assert_eq!(scene.text.len(), 1 + plan.rows.len() * 3);
            for row in scene.text[1..].chunks_exact(3) {
                let h = bounds(&row[0]);
                let l = bounds(&row[1]);
                let e = bounds(&row[2]);
                assert!(h.0 >= left - 0.01 && h.1 <= left + col + 0.01);
                assert!(l.0 <= latin + 0.01 && l.0 > h.1 && l.1 <= latin + col + 0.01);
                assert!((e.0 - english).abs() < 0.01);
                assert!(((l.1 - l.0) - (e.1 - e.0)).abs() < 0.01);
                assert_eq!(row[0].scale_x, 1.);
                assert_eq!(row[0].baseline, row[1].baseline);
                assert_eq!(row[1].baseline, row[2].baseline);
            }
        }
    }
}

#[test]
fn paragraph_markers_are_hebrew_paratext_not_fake_word_pairs() {
    let c = chapter();
    let v = &c.verses[4];
    assert_eq!(v.section_label.as_deref(), Some("פ"));
    assert!(copy_text(v, 0, true).ends_with("{פ}"));
    assert_eq!(v.h_words.len(), v.l_display.len());
    assert!(!v.l_display.iter().any(|w| w.contains('פ')));
    let p = plan_verse(v, 4, fonts(), config(0, true, 390.)).unwrap();
    assert!(p.error.is_none());
    assert!(p.section_label.is_some());
}
