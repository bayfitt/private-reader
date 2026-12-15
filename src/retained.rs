//! A single, bounded screen band. The render worker owns both this description
//! and the GLES buffer. There is no timer, animation loop or second glyph atlas.
use crate::{reading, Fonts, Reader, Result, Scene};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Heading {
    widths: [f32; 3],
    middle_is_hebrew: bool,
}

#[derive(Clone, Copy)]
struct Band {
    origin: f32,
    guard: f32,
    heading: Option<Heading>,
}

#[derive(Default)]
pub(crate) struct Retained {
    band: Option<Band>,
    // Absolute desired text size, and the gesture focus in surface pixels.
    preview: Option<(f32, f32)>,
}

pub(crate) enum Frame {
    // Legacy, selection and magnifier paths keep their precise CPU clipping.
    Normal(Scene),
    // None means translate/scale the current GPU buffer without an upload.
    Body {
        upload: Option<Scene>,
        motion: [f32; 3],
    },
}

impl Retained {
    pub fn invalidate(&mut self) {
        self.band = None;
    }

    pub fn preview(&mut self, size: f32, focus: f32) {
        self.preview = Some((size.clamp(8., 180.), focus));
    }

    pub fn settle(&mut self) -> bool {
        self.preview.take().is_some()
    }

    pub fn frame(&mut self, reader: &mut Reader, fonts: &Fonts) -> Result<Frame> {
        if reader.document.is_none()
            || reader.selection_range().is_some()
            || reader.magnification.scale > 1.
            || reader.magnification.x != 0.
            || reader.magnification.y != 0.
        {
            self.invalidate();
            return reader.scene(fonts).map(Frame::Normal);
        }
        if reader.ensure_reading_view(fonts)? {
            self.invalidate();
        }
        let layout = reader.layout;
        let head = reader.header();
        let height = reader.reading_viewport();
        let (scale, focus) = match self.preview {
            Some((px, focus)) => (
                // Bound temporary motion so the smallest preview can always
                // be covered by one screen band. Settle uses the exact size.
                (px / layout.size.max(1.))
                    .clamp(height / (height + (height * 0.65).min(2400.)).max(1.), 1.5),
                focus.clamp(head, layout.height.max(head)),
            ),
            None => (1., head),
        };
        // A pinch is transient; no glyph size, anchor or LRU entry changes
        // until the single exact reflow at settle.
        let shift = focus * (1. - scale);
        let offset_y = (head - focus) * (scale - 1.);
        let doc = reader.document.as_ref().unwrap();
        let first = doc.verse_at(reader.scroll - offset_y / scale);
        let heading = (!reader.immersive).then(|| Heading {
            widths: doc.local_widths[first],
            middle_is_hebrew: reading::texts(&reader.chapter.verses[first], layout.trope)[1]
                .trim()
                .is_empty(),
        });
        reader.update_reading_access(scale, offset_y);
        let top = reader.scroll - offset_y / scale;
        let bottom = top + height / scale;
        let reusable = self.band.filter(|b| {
            b.heading == heading
                && top >= b.origin - b.guard
                && bottom <= b.origin + height + b.guard
        });
        let (origin, upload) = if let Some(b) = reusable {
            (b.origin, None)
        } else {
            let guard = (height * 0.65).min(2400.);
            let scene = reader.reading_rows(fonts, guard, Some(first))?;
            let origin = reader.scroll;
            self.band = Some(Band {
                origin,
                guard,
                heading,
            });
            (origin, Some(scene))
        };
        Ok(Frame::Body {
            upload,
            motion: [
                layout.width * 0.5 * (1. - scale),
                (origin - reader.scroll) * scale + shift,
                scale,
            ],
        })
    }
}

#[cfg(test)]
pub(crate) static EGL_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{entry, gpu, parse_chapter, Layout, DEFAULT_HEBREW_FONT};

    fn fixture() -> (Reader, Fonts) {
        let fonts = Fonts::load().unwrap();
        let chapter = parse_chapter(
            include_bytes!("../tests/fixtures/proverbs-21.json"),
            entry("Proverbs", 21).unwrap(),
        )
        .unwrap();
        let mut reader = Reader::new_reading(
            chapter,
            8,
            Layout {
                width: 412.,
                height: 780.,
                size: 18.,
                density: 1.,
                face: 0,
                trope: true,
                hebrew_font: DEFAULT_HEBREW_FONT,
                english_font: 1,
                columns: [true; 3],
                theme: 0,
            },
            reading::Options::default(),
            &fonts,
        )
        .unwrap();
        reader.viewport(0., true);
        (reader, fonts)
    }

    #[test]
    fn gesture_preserves_original_layout_and_reuses_the_mesh() {
        let (mut reader, fonts) = fixture();
        let mut page = Retained::default();
        assert!(matches!(
            page.frame(&mut reader, &fonts).unwrap(),
            Frame::Body {
                upload: Some(_),
                ..
            }
        ));
        let old = reader.layout;
        let before = reader.scroll;
        let ref_before = reader.visible[0].reference.clone();
        for f in [19., 21., 22., 24., 20., 17., 15.] {
            page.preview(f, 340.);
            let Frame::Body {
                upload: None,
                motion: [_, dy, z],
            } = page.frame(&mut reader, &fonts).unwrap()
            else {
                panic!("pinch rebuilt the mesh")
            };
            assert!((dy + 340. * z - 340.).abs() < 0.001);
            assert_eq!(reader.layout, old);
            assert_eq!(reader.scroll, before);
        }
        assert!(page.settle());
        assert!(!page.settle());
        reader.move_scroll(68.);
        let Frame::Body {
            upload: None,
            motion,
        } = page.frame(&mut reader, &fonts).unwrap()
        else {
            panic!("scroll repeated uploads")
        };
        assert_eq!(motion, [0., -68., 1.]);
        let expected = reader.visible.clone();
        reader.visible.clear();
        reader.scene(&fonts).unwrap();
        assert!(!ref_before.is_empty());
        assert!(!expected.is_empty());
        assert_eq!(reader.visible.len(), expected.len());
        for (a, b) in reader.visible.iter().zip(expected) {
            assert_eq!(
                (&a.text, a.index, a.top, a.bottom),
                (&b.text, b.index, b.top, b.bottom)
            );
        }
        reader.move_scroll(900.);
        assert!(matches!(
            page.frame(&mut reader, &fonts).unwrap(),
            Frame::Body {
                upload: Some(_),
                ..
            }
        ));
        page.invalidate();
        assert!(matches!(
            page.frame(&mut reader, &fonts).unwrap(),
            Frame::Body {
                upload: Some(_),
                ..
            }
        ));
        reader.magnify(1.4, 200., 300.);
        assert!(matches!(
            page.frame(&mut reader, &fonts).unwrap(),
            Frame::Normal(_)
        ));
    }

    #[test]
    fn gles_keeps_the_same_pixels_and_uploads_nothing_during_motion() {
        if std::env::var_os("EGL_PLATFORM").is_none() {
            return;
        }
        let _lock = EGL_TEST.lock().unwrap();
        let (mut reader, fonts) = fixture();
        let mut page = Retained::default();
        // No window is passed to the Linux pbuffer test.
        let _egl = unsafe { gpu::Egl::create(None, 412, 780) }.unwrap();
        let mut gpu = gpu::Gpu::new().unwrap();
        for immersive in [true, false] {
            reader.viewport(0., immersive);
            page.invalidate();
            let mut sent = 0;
            for delta in [0., 24., -8.] {
                reader.move_scroll(delta);
                let Frame::Body { upload, motion } = page.frame(&mut reader, &fonts).unwrap()
                else {
                    panic!("missing reading mesh")
                };
                gpu.draw_page(upload.as_ref(), &fonts, 412, 780, motion)
                    .unwrap();
                if delta == 0. {
                    sent = gpu.upload_bytes();
                } else {
                    assert_eq!(sent, gpu.upload_bytes());
                }
            }
            let retained = gpu.read_rgba(412, 780).unwrap();
            let normal = reader.scene(&fonts).unwrap();
            gpu.draw(&normal, &fonts, 412, 780).unwrap();
            let expected = gpu.read_rgba(412, 780).unwrap();
            // Fractional texture coordinates may round differently for quads
            // clipped by the fixed header. Reject any substantial deviation.
            let changed = retained
                .iter()
                .zip(&expected)
                .filter(|(a, b)| a.abs_diff(**b) > 3)
                .count();
            assert!(changed < expected.len() / 1000, "{changed} channels differ");
            assert!(gpu.draw_page(None, &fonts, 412, 780, [0., 0., 1.]).is_err());
        }
    }
}
