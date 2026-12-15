//! The Latin trope generator must never become the Hebrew renderer.
#![forbid(unsafe_code)]

use reader_gpu::{digest, print::Settings, Fonts, DEFAULT_HEBREW_FONT};
use rustybuzz::{Direction, Face, UnicodeBuffer};

// Independent pins from SIL's EzraSIL-2.51.zip, SILEOT.ttf and SILEOTSR.ttf.
const EZRA: &str = "53c98ab95d2b5bd615527cdd05da42d7dd77f2690b79c043e9f90753d4930dce";
const SR: &str = "9794bf85dfe22ed7c87a3765b647987e1b87f11b6b082711d64567855ed61b35";

#[test]
fn both_print_styles_and_the_default_reader_use_stock_ezra_sr() {
    let fonts = Fonts::load().unwrap();
    assert_eq!(digest(fonts.0[0].bytes), EZRA);
    assert_eq!(digest(fonts.0[DEFAULT_HEBREW_FONT].bytes), SR);
    for serif in [false, true] {
        let layout = Settings {
            serif,
            ..Settings::default()
        }
        .layout(1);
        assert_eq!(layout.hebrew_font, DEFAULT_HEBREW_FONT);
        assert_eq!(digest(fonts.0[layout.hebrew_font].bytes), SR);
        assert_eq!(layout.font(), if serif { 3 } else { 2 });
        assert_eq!(layout.english_font, if serif { 5 } else { 1 });
    }
}

#[test]
fn hebrew_accents_follow_the_original_rtl_glyphs_and_anchors() {
    let fonts = Fonts::load().unwrap();
    for (slot, expected) in [(0, EZRA), (4, EZRA), (6, SR)] {
        let bytes = fonts.0[slot].bytes;
        assert_eq!(digest(bytes), expected);
        let face = Face::from_slice(bytes, 0).unwrap();
        let scale = 42.0 / face.units_per_em() as f32;
        for cp in (0x0591..=0x05af).chain([0x05bd]) {
            let mark = char::from_u32(cp).unwrap();
            assert!(face.glyph_index(mark).is_some());
            let text = format!("בָּרָ{mark}א אֱלֹהִ֑ים");
            let mut input = UnicodeBuffer::new();
            input.push_str(&text);
            input.set_direction(Direction::RightToLeft);
            input.guess_segment_properties();
            let reference = rustybuzz::shape(&face, &[], input);
            let shaped = fonts.shape(&text, slot, 42., true).unwrap();
            assert_eq!(shaped.text, text);
            assert_eq!(shaped.glyphs.len(), reference.len());
            let mut pen = 0.;
            for ((glyph, info), pos) in shaped
                .glyphs
                .iter()
                .zip(reference.glyph_infos())
                .zip(reference.glyph_positions())
            {
                assert_eq!(glyph.font, slot);
                assert_ne!(glyph.gid, 0);
                assert_eq!(u32::from(glyph.gid), info.glyph_id);
                assert_eq!(glyph.cluster, info.cluster);
                assert_eq!(glyph.x, pen + pos.x_offset as f32 * scale);
                assert_eq!(glyph.y, -(pos.y_offset as f32) * scale);
                pen += pos.x_advance as f32 * scale;
            }
        }
    }
}
