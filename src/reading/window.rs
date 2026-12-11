use super::{build_slice_from, flow::Tail, section_key, texts, ColumnProfile, Comment, Document, Item, Options};
use crate::{Fonts, Layout, Result, Verse};
use serde::Serialize;
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::mem::size_of;
use std::ops::Range;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

pub const ZOOM_BUDGET_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_SECTIONS: usize = 6;
const VERSES_PER_BLOCK: usize = 3;

#[derive(Clone, PartialEq)]
struct LayoutKey {
    layout: Layout,
    options: Options,
    commentary: u64,
}

impl LayoutKey {
    fn new(mut layout: Layout, options: &Options, comments: &[Comment]) -> Self {
        layout.height = 0.;
        layout.theme = 0;
        let mut options = options.clone();
        options.palette = None;
        options.color = [0.; 3];
        let mut hash = DefaultHasher::new();
        for comment in comments {
            comment.anchor.hash(&mut hash);
            comment.label.hash(&mut hash);
            for v in &comment.verses {
                v.reference.hash(&mut hash);
                v.hebrew.hash(&mut hash);
                v.display.hash(&mut hash);
                v.plain.hash(&mut hash);
                v.english.hash(&mut hash);
            }
        }
        Self {
            layout,
            options,
            commentary: hash.finish(),
        }
    }
}

struct CachedLayout {
    block: u64,
    key: LayoutKey,
    incoming: Tail,
    doc: Arc<Document>,
    bytes: usize,
}

struct Metrics {
    starts: Vec<f32>,
    ends: Vec<f32>,
    widths: Vec<[f32; 3]>,
    tail: Tail,
    last_baseline: f32,
}

struct Block {
    id: u64,
    verses: Range<usize>,
    profile: ColumnProfile,
    height: f32,
    metrics: Option<Metrics>,
}

pub(crate) struct Window {
    pub sections: Vec<(usize, u32)>,
    blocks: Vec<Block>,
    next_id: u64,
    style: Option<LayoutKey>,
    recent: VecDeque<CachedLayout>,
    view: Range<f32>,
    bytes: usize,
    hits: usize,
    shaped_blocks: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct Anchor {
    pub verse: usize,
    pub fraction: f32,
    pub offset: f32,
}

impl Anchor {
    pub fn at(doc: &Document, y: f32, offset: f32) -> Self {
        let verse = doc.verse_at(y);
        let fraction =
            ((y - doc.starts[verse]) / (doc.ends[verse] - doc.starts[verse]).max(1.)).clamp(0., 1.);
        Self {
            verse,
            fraction,
            offset,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct WindowStatus {
    pub first: u32,
    pub current: u32,
    pub last: u32,
    pub paragraph: usize,
    pub before: f32,
    pub after: f32,
    pub cache_bytes: usize,
    pub cache_hits: usize,
    pub shaped_blocks: usize,
    pub total_blocks: usize,
    pub document_bytes: usize,
}

impl Window {
    pub fn new(section: u32) -> Self {
        Self {
            sections: vec![(0, section)],
            blocks: vec![],
            next_id: 0,
            style: None,
            recent: VecDeque::new(),
            view: 0.0..0.0,
            bytes: 0,
            hits: 0,
            shaped_blocks: 0,
        }
    }

    pub fn status(&self, doc: &Document, scroll: f32, viewport: f32) -> WindowStatus {
        let verse = doc.verse_at(scroll);
        let (start, current) = self
            .sections
            .iter()
            .rev()
            .find(|(start, _)| *start <= verse)
            .copied()
            .unwrap_or(self.sections[0]);
        WindowStatus {
            first: self.sections[0].1,
            current,
            last: self.sections.last().unwrap().1,
            paragraph: verse - start + 1,
            before: scroll,
            after: (doc.height - scroll - viewport).max(0.),
            cache_bytes: self.bytes,
            cache_hits: self.hits,
            shaped_blocks: self.shaped_blocks,
            total_blocks: self.blocks.len(),
            document_bytes: doc.approx_bytes(),
        }
    }

    pub fn set_style(
        &mut self,
        layout: Layout,
        options: &Options,
        comments: &[Comment],
        verses: &[Verse],
    ) -> bool {
        let key = LayoutKey::new(layout, options, comments);
        if self.style.as_ref() == Some(&key) {
            return false;
        }
        if self.blocks.is_empty() {
            self.add_blocks(verses, 0, layout, options, false);
        }
        if let Some(previous) = &self.style {
            // Exact heights are restored from a cached block as soon as it is
            // needed. These estimates only place offscreen source references.
            let size = (layout.size / previous.layout.size).clamp(0.1, 10.);
            let width = (previous.layout.width / layout.width.max(1.)).clamp(0.1, 10.);
            let scale = size * (size * width).sqrt();
            for block in &mut self.blocks {
                block.height = (block.height * scale).max(layout.size * block.verses.len() as f32);
                block.metrics = None;
            }
        }
        self.style = Some(key);
        self.view = 0.0..0.0;
        true
    }

    fn add_blocks(
        &mut self,
        verses: &[Verse],
        start: usize,
        layout: Layout,
        options: &Options,
        prepend: bool,
    ) -> f32 {
        let profile = ColumnProfile::new(verses);
        let (widths, _, _) = profile.widths(layout, options);
        let mut blocks = Vec::new();
        let mut height = 0.;
        for (n, slice) in verses.chunks(VERSES_PER_BLOCK).enumerate() {
            let first = start + n * VERSES_PER_BLOCK;
            let estimate = slice
                .iter()
                .map(|v| {
                    let lines = texts(v, layout.trope)
                        .iter()
                        .zip(widths)
                        .filter(|(_, w)| *w > 0.)
                        .map(|(text, w)| {
                            ((text.graphemes(true).count() as f32 * layout.size * 0.52) / w).ceil()
                        })
                        .fold(1., f32::max);
                    (lines + 0.5) * layout.size * 1.85
                })
                .sum::<f32>();
            blocks.push(Block {
                id: self.next_id,
                verses: first..first + slice.len(),
                profile,
                height: estimate,
                metrics: None,
            });
            self.next_id += 1;
            height += estimate;
        }
        if prepend {
            blocks.append(&mut self.blocks);
            self.blocks = blocks;
        } else {
            self.blocks.append(&mut blocks);
        }
        height
    }

    fn plan(
        &mut self,
        index: usize,
        verses: &[Verse],
        fonts: &Fonts,
        comments: &[Comment],
        incoming: Tail,
    ) -> Result<Arc<Document>> {
        let block = &mut self.blocks[index];
        let key = self.style.as_ref().unwrap();
        let doc = if let Some(position) = self
            .recent
            .iter()
            .position(|e| e.block == block.id && &e.key == key && e.incoming == incoming)
        {
            let entry = self.recent.remove(position).unwrap();
            let doc = Arc::clone(&entry.doc);
            self.recent.push_back(entry);
            self.hits += 1;
            doc
        } else {
            let first = block.verses.start;
            let starts_section = first == 0
                || self.sections.iter().any(|(start, _)| *start == first)
                || section_key(&verses[first - 1].reference) != section_key(&verses[first].reference);
            let doc = Arc::new(build_slice_from(
                &verses[block.verses.clone()],
                block.profile,
                key.layout,
                &key.options,
                fonts,
                comments,
                incoming,
                true,
                starts_section,
            )?);
            self.shaped_blocks += 1;
            let bytes = doc.approx_bytes() + size_of::<CachedLayout>();
            if bytes <= ZOOM_BUDGET_BYTES {
                while self.bytes + bytes > ZOOM_BUDGET_BYTES {
                    self.bytes -= self.recent.pop_front().unwrap().bytes;
                }
                self.bytes += bytes;
                self.recent.push_back(CachedLayout {
                    block: block.id,
                    key: key.clone(),
                    incoming,
                    doc: Arc::clone(&doc),
                    bytes,
                });
            }
            doc
        };
        Ok(doc)
    }

    pub fn covers(&self, doc: &Document, scroll: f32, viewport: f32) -> bool {
        let guard = (viewport * 0.10).min(160.);
        let above = (scroll - guard).max(0.);
        let below = (scroll + viewport + guard).min(doc.height);
        self.view.start <= above + 0.01 && self.view.end >= below - 0.01
    }

    pub fn render(
        &mut self,
        verses: &[Verse],
        fonts: &Fonts,
        comments: &[Comment],
        anchor: Anchor,
        viewport: f32,
        prefetch: bool,
    ) -> Result<(Document, f32)> {
        let focus = self
            .blocks
            .partition_point(|b| b.verses.end <= anchor.verse);
        let current = &self.blocks[focus];
        let local = anchor.verse - current.verses.start;
        let position = current.metrics.as_ref().map_or_else(
            || current.height * (local as f32 + anchor.fraction) / current.verses.len() as f32,
            |part| part.starts[local] + anchor.fraction * (part.ends[local] - part.starts[local]),
        );
        let guard = (viewport * if prefetch { 0.18 } else { 0.10 }).min(160.);
        let mut above = position;
        let mut below = current.height - position;
        let mut first = focus;
        let mut last = focus + 1;
        let need_above = anchor.offset + guard;
        let need_below = viewport - anchor.offset + guard;
        while first > 0 && above < need_above {
            first -= 1;
            above += self.blocks[first].height;
        }
        let need_below = need_below + (anchor.offset - above).max(0.);
        while last < self.blocks.len() && below < need_below {
            below += self.blocks[last].height;
            last += 1;
        }
        let need_above = need_above + (viewport - anchor.offset - below).max(0.);
        while first > 0 && above < need_above {
            first -= 1;
            above += self.blocks[first].height;
        }
        // Resolve at least one offscreen block before packing the viewport.
        // The carry contains only the final row's occupied widths, so neither
        // font-size changes nor distant seeks have to lay out a whole chapter.
        first = first.saturating_sub(1);
        if prefetch {
            last = (last + 1).min(self.blocks.len());
        }
        let mut packed = Vec::new();
        let mut top = self.blocks[..first].iter().map(|b| b.height).sum::<f32>();
        self.view.start = top;
        let mut i = first;
        loop {
            let begin = self.blocks[i].verses.start;
            let prior = i.checked_sub(1)
                .and_then(|j| self.blocks[j].metrics.as_ref()
                    .map(|m| (m.tail, self.blocks[j].height - m.last_baseline)))
                .filter(|_| begin > 0 && section_key(&verses[begin - 1].reference)
                    == section_key(&verses[begin].reference));
            let incoming = prior.map_or_else(Tail::default, |(tail, _)| tail);
            let part = self.plan(i, verses, fonts, comments, incoming)?;
            let overlap = if part.joined_head {
                prior.map_or(0., |(_, trailing)| trailing + part.leading)
            } else {
                0.
            };
            let origin = top - overlap;
            let block = &mut self.blocks[i];
            block.height = (part.height - overlap).max(0.);
            block.metrics = Some(Metrics {
                starts: part.starts.iter().map(|y| y - overlap).collect(),
                ends: part.ends.iter().map(|y| y - overlap).collect(),
                widths: part.local_widths.clone(),
                tail: part.tail,
                last_baseline: part.last_baseline - overlap,
            });
            top += block.height;
            packed.push((begin, origin, part));
            i += 1;
            if i >= self.blocks.len() {
                break;
            }
            if i >= last {
                let (_, origin, p) = &packed[focus - first];
                let visible_at = origin + p.starts[local]
                    + anchor.fraction * (p.ends[local] - p.starts[local]);
                if top >= visible_at - anchor.offset + viewport + guard {
                    break;
                }
            }
        }
        let mut doc = self.geometry(focus);
        doc.baseline = packed[focus - first].2.baseline;
        for (start, origin, part) in packed {
            doc.items.extend(part.items.iter().cloned().map(|mut item| {
                item.verse += start;
                item.placed.baseline += origin;
                item
            }));
            for note in &part.notices {
                if !doc.notices.contains(note) {
                    doc.notices.push(note.clone());
                }
            }
        }
        self.view.end = top;
        let scroll = (doc.starts[anchor.verse]
            + anchor.fraction * (doc.ends[anchor.verse] - doc.starts[anchor.verse])
            - anchor.offset).clamp(0., (doc.height - viewport).max(0.));
        Ok((doc, scroll))
    }

    pub fn geometry(&self, focus: usize) -> Document {
        let key = self.style.as_ref().unwrap();
        let (widths, enabled, gap) = self.blocks[focus].profile.widths(key.layout, &key.options);
        let mut doc = Document {
            items: vec![],
            starts: vec![],
            ends: vec![],
            height: 0.,
            widths,
            enabled,
            baseline: 0.,
            local_widths: vec![],
            notices: vec![],
            gap,
            tail: super::flow::Tail::default(),
            joined_head: false,
            leading: 0.,
            last_baseline: 0.,
        };
        for b in &self.blocks {
            let top = doc.height;
            if let Some(m) = &b.metrics {
                for start in &m.starts {
                    doc.starts.push((top + start).max(doc.starts.last().copied().unwrap_or(0.)));
                }
                doc.ends.extend(m.ends.iter().map(|y| top + y));
                doc.local_widths.extend(&m.widths);
            } else {
                let step = b.height / b.verses.len() as f32;
                for n in 0..b.verses.len() {
                    doc.starts.push(top + n as f32 * step);
                    doc.ends.push(top + (n + 1) as f32 * step);
                    doc.local_widths.push(widths);
                }
            }
            doc.height += b.height;
        }
        doc
    }

    pub fn can_extend(
        &self,
        doc: &Document,
        id: u32,
        prepend: bool,
        scroll: f32,
        viewport: f32,
    ) -> bool {
        let consecutive = if prepend {
            id.checked_add(1) == Some(self.sections[0].1)
        } else {
            self.sections.last().unwrap().1.checked_add(1) == Some(id)
        };
        if !consecutive {
            return false;
        }
        if self.sections.len() < MAX_SECTIONS {
            return true;
        }
        if prepend {
            doc.starts[self.sections.last().unwrap().0] >= scroll + viewport
        } else {
            doc.starts[self.sections[1].0] <= scroll
        }
    }

    pub fn remove_outer_blocks(&mut self, removed: Range<usize>) {
        self.blocks.retain(|b| !removed.contains(&b.verses.start));
        if removed.start == 0 {
            for b in &mut self.blocks {
                b.verses = b.verses.start - removed.end..b.verses.end - removed.end;
            }
        }
        self.recent
            .retain(|item| self.blocks.iter().any(|block| block.id == item.block));
        self.bytes = self.recent.iter().map(|item| item.bytes).sum();
    }

    pub fn extend(&mut self, chapter: &[Verse], id: u32, prepend: bool, old_count: usize) -> f32 {
        let style = self.style.as_ref().unwrap();
        let layout = style.layout;
        let options = style.options.clone();
        self.view = 0.0..0.0;
        if prepend {
            for b in &mut self.blocks {
                b.verses = b.verses.start + chapter.len()..b.verses.end + chapter.len();
            }
            for (start, _) in &mut self.sections {
                *start += chapter.len();
            }
            self.sections.insert(0, (0, id));
            self.add_blocks(chapter, 0, layout, &options, true)
        } else {
            self.sections.push((old_count, id));
            self.add_blocks(chapter, old_count, layout, &options, false)
        }
    }
}

impl Document {
    pub(crate) fn verse_at(&self, at: f32) -> usize {
        let i = self.starts.partition_point(|y| *y <= at).saturating_sub(1);
        // Several consecutive short verses may start on a single shared row.
        self.starts.partition_point(|y| *y < self.starts[i])
    }

    fn approx_bytes(&self) -> usize {
        self.items.capacity() * size_of::<Item>()
            + self
                .items
                .iter()
                .map(|item| {
                    let s = &item.placed.shape;
                    s.text.capacity()
                        + s.font_digest.capacity()
                        + s.glyphs.capacity() * size_of::<crate::Glyph>()
                })
                .sum::<usize>()
            + (self.starts.capacity() + self.ends.capacity()) * size_of::<f32>()
            + self.local_widths.capacity() * size_of::<[f32; 3]>()
            + self.notices.iter().map(String::capacity).sum::<usize>()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{entry, parse_chapter, Chapter, Reader};
    use std::time::Instant;

    fn sample(section: u32) -> Chapter {
        let mut chapter = parse_chapter(
            include_bytes!("../../tests/fixtures/proverbs-21.json"),
            entry("Proverbs", 21).unwrap(),
        )
        .unwrap();
        chapter.entry.chapter = section;
        for verse in &mut chapter.verses {
            verse.reference = verse
                .reference
                .replace("Proverbs 21:", "Proverbs TEMP:")
                .replace("TEMP", &section.to_string());
        }
        chapter
    }

    fn layout() -> Layout {
        Layout {
            width: 412.,
            height: 892.,
            size: 18.,
            density: 1.,
            face: 0,
            trope: true,
            hebrew_font: 0,
            english_font: 1,
            columns: [true; 3],
            theme: 1,
        }
    }

    #[test]
    fn adjacent_chapters_append_and_prepend_without_a_viewport_jump() {
        let fonts = Fonts::load().unwrap();
        let mut reader =
            Reader::new_reading(sample(21), 1, layout(), Options::default(), &fonts).unwrap();
        reader.viewport(0., true);
        assert!(reader
            .extend_reading(sample(22), 22, false, &fonts)
            .unwrap());
        let chapter_22 = reader.document.as_ref().unwrap().starts[sample(21).verses.len()];
        reader.move_scroll(chapter_22 + 50.);
        assert_eq!(reader.window_status().unwrap().current, 22);
        reader.scene(&fonts).unwrap();
        let first = sample(21).verses.len();
        let doc = reader.document.as_ref().unwrap();
        for track in 0..3 {
            assert!(doc.items.iter().any(|item| item.ink == crate::reading::ItemInk::Chapter
                && item.verse == first && item.track == track));
        }
        assert!(doc.items.iter().filter(|item| item.ink == crate::reading::ItemInk::Chapter)
            .all(|item| item.verse == 0 || item.verse == first));
        let visible = reader.visible.first().unwrap().reference.clone();
        assert!(reader.extend_reading(sample(20), 20, true, &fonts).unwrap());
        reader.scene(&fonts).unwrap();
        assert_eq!(reader.visible.first().unwrap().reference, visible);
        assert!(!reader
            .extend_reading(sample(24), 24, false, &fonts)
            .unwrap());
        for id in 23..=25 {
            assert!(reader
                .extend_reading(sample(id), id, false, &fonts)
                .unwrap());
        }
        reader.move_scroll(4000.);
        assert!(reader
            .extend_reading(sample(26), 26, false, &fonts)
            .unwrap());
        assert_eq!(reader.window_status().unwrap().first, 21);
        assert_eq!(reader.window_status().unwrap().last, 26);
        assert!(reader
            .document
            .as_ref()
            .unwrap()
            .items
            .iter()
            .all(|i| i.verse < reader.chapter.verses.len()));
    }

    #[test]
    fn recently_used_zoom_layouts_are_reused_and_bounded() {
        let fonts = Fonts::load().unwrap();
        let base = layout();
        let mut reader =
            Reader::new_reading(sample(21), 16, base, Options::default(), &fonts).unwrap();
        for chapter in 22..=26 {
            assert!(reader
                .extend_reading(sample(chapter), chapter, false, &fonts)
                .unwrap());
        }
        reader.scene(&fonts).unwrap();
        let before_zoom = reader.window_status().unwrap();
        let bytes = before_zoom.document_bytes;
        let mut enlarged = base;
        enlarged.size = 20.;
        let before = Instant::now();
        reader.reflow(enlarged, &fonts).unwrap();
        let uncached = before.elapsed();
        let after_zoom = reader.window_status().unwrap();
        let shaped = after_zoom.shaped_blocks - before_zoom.shaped_blocks;
        assert!(shaped > 0 && shaped * 4 < after_zoom.total_blocks);
        let before = Instant::now();
        reader.reflow(base, &fonts).unwrap();
        let cached = before.elapsed();
        assert!(reader.window_status().unwrap().cache_hits > after_zoom.cache_hits);
        for size in 15..24 {
            let mut layout = base;
            layout.size = size as f32;
            reader.reflow(layout, &fonts).unwrap();
            assert!(reader.window_status().unwrap().cache_bytes <= ZOOM_BUDGET_BYTES);
        }
        eprintln!(
            "Six chapters: {shaped}/{} blocks shaped, {bytes} visible layout bytes, uncached {uncached:?}, cached {cached:?}",
            after_zoom.total_blocks
        );
    }
}
