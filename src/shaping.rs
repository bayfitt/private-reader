//! Font-unit glyph positions are reusable across reader text sizes.
use rustybuzz::{Direction, Face, UnicodeBuffer};
use std::collections::{HashMap, VecDeque};
use std::mem::size_of;
use std::sync::{Arc, Mutex};

const BYTES_PER_FONT: usize = 512 * 1024;

#[derive(Clone, Copy)]
pub(crate) struct PositionedGlyph {
    pub id: u16,
    pub offset_x: i32,
    pub offset_y: i32,
    pub advance_x: i32,
    pub cluster: u32,
}

type Run = Result<Arc<[PositionedGlyph]>, u32>;

struct Entry {
    run: Run,
    bytes: usize,
}

#[derive(Default)]
struct Entries {
    by_direction: [HashMap<Arc<str>, Entry>; 2],
    order: VecDeque<(usize, Arc<str>)>,
    bytes: usize,
}

#[derive(Default)]
pub(crate) struct RunCache(Mutex<Entries>);

impl RunCache {
    pub fn get(&self, face: &Face<'_>, text: &str, rtl: bool) -> Run {
        let direction = usize::from(rtl);
        if let Some(entry) = self.0.lock().unwrap().by_direction[direction].get(text) {
            return entry.run.clone();
        }

        let run = shape(face, text, rtl);
        let bytes = text.len()
            + size_of::<Entry>()
            + 64
            + run
                .as_ref()
                .map_or(0, |glyphs| std::mem::size_of_val(glyphs.as_ref()));
        if bytes > BYTES_PER_FONT / 8 {
            return run;
        }

        let mut cache = self.0.lock().unwrap();
        if let Some(entry) = cache.by_direction[direction].get(text) {
            return entry.run.clone();
        }
        while cache.bytes + bytes > BYTES_PER_FONT {
            let (dir, key) = cache.order.pop_front().unwrap();
            cache.bytes -= cache.by_direction[dir].remove(&key).unwrap().bytes;
        }
        let key: Arc<str> = text.into();
        cache.order.push_back((direction, Arc::clone(&key)));
        cache.by_direction[direction].insert(
            key,
            Entry {
                run: run.clone(),
                bytes,
            },
        );
        cache.bytes += bytes;
        run
    }
}

fn shape(face: &Face<'_>, text: &str, rtl: bool) -> Run {
    let mut input = UnicodeBuffer::new();
    input.push_str(text);
    input.guess_segment_properties();
    input.set_direction(if rtl {
        Direction::RightToLeft
    } else {
        Direction::LeftToRight
    });
    let result = rustybuzz::shape(face, &[], input);
    let mut glyphs = Vec::with_capacity(result.len());
    for (glyph, position) in result.glyph_infos().iter().zip(result.glyph_positions()) {
        if glyph.glyph_id == 0 {
            let ch = text[glyph.cluster as usize..].chars().next().unwrap_or(' ');
            return Err(ch as u32);
        }
        glyphs.push(PositionedGlyph {
            id: glyph.glyph_id as u16,
            offset_x: position.x_offset,
            offset_y: position.y_offset,
            advance_x: position.x_advance,
            cluster: glyph.cluster,
        });
    }
    Ok(glyphs.into())
}
