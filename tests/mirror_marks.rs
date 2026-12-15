//! Verify the Reader's actual shaping path for both English trope families.
#![forbid(unsafe_code)]
use reader_gpu::{copy_text, entry, parse_chapter, Fonts};
use rustybuzz::ttf_parser::{Face, gdef::GlyphClass};
use std::sync::OnceLock;

fn fonts() -> &'static Fonts {
    static F: OnceLock<Fonts> = OnceLock::new();
    F.get_or_init(|| Fonts::load().unwrap())
}

#[test]
fn plain_copy_has_no_private_use_or_combining_trope_marks() {
    let chapter = parse_chapter(
        include_bytes!("fixtures/genesis-1.json"),
        entry("Genesis", 1).unwrap(),
    )
    .unwrap();
    for v in &chapter.verses {
        let text = copy_text(v, 1, false);
        assert_eq!(text, v.plain);
        assert!(!text
            .chars()
            .any(|ch| matches!(ch,'\u{e000}'..='\u{f8ff}'|'\u{0591}'..='\u{05af}'|'\u{05bd}')));
        assert_eq!(copy_text(v, 0, true), v.hebrew);
    }
    assert!(copy_text(&chapter.verses[0], 1, true)
        .chars()
        .any(|c| ('\u{e800}'..='\u{e958}').contains(&c)));
}

#[test]
fn every_custom_combination_retains_the_original_advance_and_bounds() {
    let variants: std::collections::BTreeMap<String, char> =
        serde_json::from_str(include_str!("../assets/variants.json")).unwrap();
    for (family, original) in [
        (
            2,
            include_bytes!("../assets/font-sources/trope-sans-original.ttf").as_slice(),
        ),
        (
            3,
            include_bytes!("../assets/font-sources/trope-serif-original.ttf").as_slice(),
        ),
    ] {
        let old = Face::parse(original, 0).unwrap();
        let new = Face::parse(fonts().0[family].bytes, 0).unwrap();
        for (sequence, &ch) in &variants {
            let a = old.glyph_index(ch).unwrap();
            let b = new.glyph_index(ch).unwrap();
            assert_eq!(a, b);
            assert_eq!(old.glyph_bounding_box(a), new.glyph_bounding_box(b));
            assert_eq!(old.glyph_hor_advance(a), new.glyph_hor_advance(b));
            let base = sequence.chars().next().unwrap();
            assert_eq!(
                new.glyph_hor_advance(b),
                new.glyph_hor_advance(new.glyph_index(base).unwrap())
            );
            let shape = fonts().shape(&ch.to_string(), family, 36., false).unwrap();
            assert_eq!(shape.glyphs.len(), 1);
            assert_eq!(shape.glyphs[0].gid, b.0);
            assert_eq!(shape.glyphs[0].font, family);
        }
    }
}

#[test]
fn arbitrary_stacks_use_the_matching_english_mark_font_and_zero_advance() {
    for family in [2, 3] {
        let face = Face::parse(fonts().0[family].bytes, 0).unwrap();
        let gdef = face.tables().gdef.unwrap();
        for cp in (0x0591..=0x05af).chain([0x05bd]) {
            let original = char::from_u32(cp).unwrap();
            let custom = char::from_u32(0xea00 + cp - 0x0591).unwrap();
            let id = face.glyph_index(custom).unwrap();
            assert_eq!(gdef.glyph_class(id), Some(GlyphClass::Mark));
            assert_eq!(face.glyph_hor_advance(id), Some(0));
            for base in ["a", "ō", "é"] {
                let text = format!("{base}{original}\u{0594}");
                let shape = fonts().shape(&text, family, 42., false).unwrap();
                let letter = fonts().shape(base, family, 42., false).unwrap();
                assert_eq!(shape.advance, letter.advance);
                assert_eq!(shape.glyphs.len(), 3, "{text}");
                assert_eq!(shape.glyphs[1].gid, id.0);
                assert!(shape
                    .glyphs
                    .iter()
                    .all(|g| g.font == family && g.gid > 0 && g.x.is_finite() && g.y.is_finite()));
            }
        }
    }
}
