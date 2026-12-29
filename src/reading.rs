//! Shared continuous reading layout and viewport cache.
use crate::*;
mod flow;
pub(crate) use flow::fill_hebrew_line;
mod preview;
pub use preview::{preview, Preview};
mod window;
pub(crate) use window::{Anchor, Window, WindowStatus, MAX_SECTIONS};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Options {
    pub compression_limit: Option<u8>,
    pub transliteration_compression_limit: Option<u8>,
    pub english_hyphenation: bool,
    pub track_scales: [f32; 3],
    pub palette: Option<crate::appearance::Palette>,
    /// 0 Compact, 1 Default, 2 Roomy. No effect on wrapping or glyph shaping.
    pub spacing: u8,
    pub color: [f32; 3],
    pub column_gap_dp: f32,
    pub line_scale: Option<f32>,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            compression_limit: Some(35),
            // Preserve natural-size transliteration in existing layouts.
            transliteration_compression_limit: Some(0),
            english_hyphenation: true,
            track_scales: [1.; 3],
            palette: None,
            spacing: 1,
            color: [1., 0., 0.],
            column_gap_dp: 10.,
            line_scale: None,
        }
    }
}
impl Options {
    pub(crate) fn track_size(&self, layout: Layout, track: usize) -> f32 {
        let scale = self.track_scales[track];
        let scale = if scale.is_finite() && scale > 0. { scale } else { 1. };
        (layout.size * scale).clamp(4., 180.)
    }

    pub(crate) fn ink(&self, layout: Layout) -> [f32; 4] {
        if let Some(p) = self.palette {
            [p.ink[0], p.ink[1], p.ink[2], 1.]
        } else if layout.theme == 2 {
            [self.color[0], self.color[1], self.color[2], 1.]
        } else {
            layout.ink()
        }
    }

    pub(crate) fn paper(&self, layout: Layout) -> [f32; 4] {
        self.palette.map_or_else(|| layout.background(), |p| [p.paper[0], p.paper[1], p.paper[2], 1.])
    }

    pub(crate) fn accent(&self, layout: Layout) -> [f32; 4] {
        self.palette.map_or_else(|| marker_ink(layout.theme, self.ink(layout)),
            |p| [p.accent[0], p.accent[1], p.accent[2], 1.])
    }

    pub(crate) fn chapter_ink(&self, layout: Layout) -> [f32; 4] {
        self.palette
            .and_then(|palette| palette.chapter)
            .map_or_else(|| self.accent(layout), |[r, g, b]| [r, g, b, 1.])
    }

    pub(crate) fn minimum_english_scale(&self) -> f32 {
        self.compression_limit.map_or(0., |limit| 1. - limit.min(65) as f32 / 100.)
    }

    pub(crate) fn minimum_transliteration_scale(&self) -> f32 {
        self.transliteration_compression_limit
            .map_or(0., |limit| 1. - limit.min(65) as f32 / 100.)
    }
}
#[derive(Clone, Debug, Default)]
pub struct Magnification {
    pub scale: f32,
    pub x: f32,
    pub y: f32,
}
impl Magnification {
    pub fn reset(&mut self) {
        self.scale = 1.;
        self.x = 0.;
        self.y = 0.;
    }
    pub fn change(&mut self, factor: f32, x: f32, y: f32, header: f32, width: f32, height: f32) {
        if !factor.is_finite() || !x.is_finite() || !y.is_finite() {
            return;
        }
        if self.scale < 1. {
            self.reset();
        }
        let next = (self.scale * factor).clamp(1., 4.);
        let ratio = next / self.scale;
        self.x = x - (x - self.x) * ratio;
        self.y = (y - header) - (y - header - self.y) * ratio;
        self.scale = next;
        self.pan(0., 0., width, height - header);
    }
    pub fn pan(&mut self, dx: f32, dy: f32, w: f32, h: f32) {
        if dx.is_finite() && dy.is_finite() {
            self.x = (self.x + dx).clamp(w * (1. - self.scale), 0.);
            self.y = (self.y + dy).clamp(h * (1. - self.scale), 0.);
        }
    }
    pub fn inverse_y(&self, y: f32, head: f32) -> f32 {
        head + (y - head - self.y) / self.scale.max(1.)
    }
    pub fn transform(&self, p: &mut Placed, head: f32) {
        let z = self.scale.max(1.);
        p.x = p.x * z + self.x;
        p.baseline = head + (p.baseline - head) * z + self.y;
        p.shape.size *= z;
        p.shape.advance *= z;
        p.shape.lo *= z;
        p.shape.hi *= z;
        for g in &mut p.shape.glyphs {
            g.x *= z;
            g.y *= z;
        }
    }
}
#[derive(Clone, Debug)]
pub struct Item {
    pub verse: usize,
    pub track: usize,
    pub placed: Placed,
    pub(crate) footnote: Option<usize>,
    pub(crate) ink: ItemInk,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ItemInk {
    Body,
    Reference,
    Chapter,
}

#[derive(Clone, Debug)]
pub struct Document {
    pub items: Vec<Item>,
    pub starts: Vec<f32>,
    pub ends: Vec<f32>,
    pub height: f32,
    pub widths: [f32; 3],
    pub enabled: [bool; 3],
    pub baseline: f32,
    pub local_widths: Vec<[f32; 3]>,
    pub notices: Vec<String>,
    pub(crate) gap: f32,
    pub(crate) tail: flow::Tail,
    pub(crate) joined_head: bool,
    pub(crate) leading: f32,
    pub(crate) last_baseline: f32,
}
#[derive(Clone, Debug)]
pub struct Comment {
    pub anchor: String,
    pub label: String,
    pub verses: Vec<Verse>,
}
pub(crate) fn texts(v: &Verse, trope: bool) -> [&str; 3] {
    let latin = if trope && !v.display.trim().is_empty() {
        &v.display
    } else {
        &v.plain
    };
    [&v.hebrew, latin, v.english.as_deref().unwrap_or("")]
}
fn present(v: &Verse, trope: bool) -> [bool; 3] {
    let [hebrew, latin, english] = texts(v, trope);
    [!hebrew.trim().is_empty(), !latin.trim().is_empty(), !english.trim().is_empty()]
}
fn active(request: [bool; 3], data: [bool; 3]) -> [bool; 3] {
    let mut a = std::array::from_fn(|i| request[i] && data[i]);
    if !a.iter().any(|x| *x) {
        a = data;
    }
    a
}
// If Latin is the only selected language and a passage has none, reading
// must remain possible. Show its Hebrew *as Hebrew* in the single available
// slot. Never duplicate that text or reserve a second slot beside English.
fn source_in_solo_slot(request: [bool; 3], data: [bool; 3]) -> bool {
    request[1] && !request[0] && data[0] && !data[1] && !(request[2] && data[2])
}

pub(crate) fn visible_texts(v: &Verse, layout: Layout) -> [&str; 3] {
    let mut body = texts(v, layout.trope);
    let mask = visible_mask(v, layout);
    if mask[1] && body[1].trim().is_empty() {
        body[1] = body[0];
    }
    std::array::from_fn(|track| if mask[track] { body[track] } else { "" })
}

pub(crate) fn visible_mask(v: &Verse, layout: Layout) -> [bool; 3] {
    let mut data = present(v, layout.trope);
    if source_in_solo_slot(layout.columns, data) { data[1] = true; }
    active(layout.columns, data)
}

pub fn numeral(mut n: usize) -> String {
    let mut s = String::new();
    for (v, c) in [(400, 'ת'), (300, 'ש'), (200, 'ר'), (100, 'ק')] {
        while n >= v {
            s.push(c);
            n -= v;
        }
    }
    if n == 15 {
        s.push_str("טו");
        n = 0;
    } else if n == 16 {
        s.push_str("טז");
        n = 0;
    }
    for (v, c) in [
        (90, 'צ'),
        (80, 'פ'),
        (70, 'ע'),
        (60, 'ס'),
        (50, 'נ'),
        (40, 'מ'),
        (30, 'ל'),
        (20, 'כ'),
        (10, 'י'),
        (9, 'ט'),
        (8, 'ח'),
        (7, 'ז'),
        (6, 'ו'),
        (5, 'ה'),
        (4, 'ד'),
        (3, 'ג'),
        (2, 'ב'),
        (1, 'א'),
    ] {
        while n >= v {
            s.push(c);
            n -= v;
        }
    }
    if s.chars().count() == 1 {
        s.push('׳');
    } else if let Some((at, _)) = s.char_indices().last() {
        s.insert(at, '״');
    }
    s
}
pub(crate) fn section_key(reference: &str) -> &str {
    reference.rsplit_once(':').map_or(reference, |(section, _)| section)
}

fn marker(v: &Verse, i: usize, track: usize) -> String {
    let address = v.reference.rsplit(' ').next().unwrap_or("");
    let components: Vec<_> = address.split(':').collect();
    let number = |value: &str| {
        value
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=9999).contains(n))
    };
    let label = |n: usize| {
        if track == 0 {
            numeral(n)
        } else {
            n.to_string()
        }
    };
    if components.len() > 1 && components.iter().all(|part| number(part).is_some()) {
        return components
            .iter()
            .map(|part| label(number(part).unwrap()).replace(['׳', '״'], ""))
            .collect::<Vec<_>>()
            .join(".");
    }
    if track != 0 && components.len() > 1 && components[0].ends_with(['a', 'b']) {
        return components.join(".");
    }
    label(
        components
            .last()
            .and_then(|part| number(part))
            .unwrap_or(i + 1),
    )
}
fn font(c: Layout, t: usize) -> usize {
    match t {
        0 => c.hebrew_font,
        1 => c.font(),
        _ => c.english_font,
    }
}
fn covered(f: &Fonts, c: char) -> bool {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<char, bool>>> =
        std::sync::OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    *cache.entry(c).or_insert_with(|| {
        f.0.iter().any(|font| font.face.glyph_index(c).is_some())
    })
}
fn allocate(weights: [f32; 3], mask: [bool; 3], usable: f32, gap: f32) -> [f32; 3] {
    let n = mask.iter().filter(|b| **b).count().max(1) as f32;
    let room = (usable - gap * (n - 1.)).max(12.);
    // A chapter can have just one transliterated paragraph. Weighting it by
    // the whole chapter alone can squeeze the only real reading to a sliver.
    let largest = (0..3).filter(|i| mask[*i]).map(|i| weights[i]).fold(0., f32::max);
    let weights = weights.map(|weight| weight.max(largest * 0.60));
    let sum = (0..3)
        .filter(|i| mask[*i])
        .map(|i| weights[i])
        .sum::<f32>()
        .max(1.);
    std::array::from_fn(|i| {
        if mask[i] {
            room * (weights[i] / sum)
        } else {
            0.
        }
    })
}
fn left(widths: [f32; 3], t: usize, c: Layout, gap: f32) -> f32 {
    c.margin()
        + (0..t)
            .filter(|i| widths[*i] > 0.)
            .map(|i| widths[i] + gap)
            .sum::<f32>()
}
fn align(shaped: &Shape, track: usize, left: f32, width: f32) -> f32 {
    if track == 0 {
        left + width - shaped.hi
    } else {
        left - shaped.lo
    }
}
fn ink_bounds(s: &Shape, f: &Fonts) -> Result<(f32, f32)> {
    let (mut above, mut below) = (0f32, 0f32);
    for g in &s.glyphs {
        let m = f.0[g.font].raster()?.metrics_indexed(g.gid, s.size);
        if m.width > 0 && m.height > 0 {
            above = above.max(m.height as f32 + m.ymin as f32 - g.y);
            below = below.max(g.y - m.ymin as f32);
        }
    }
    Ok((above, below))
}
fn add(
    items: &mut Vec<Item>,
    verse: usize,
    track: usize,
    sh: Shape,
    x: f32,
    row: f32,
    color: [f32; 4],
) {
    items.push(Item {
        verse,
        track,
        footnote: None,
        ink: ItemInk::Body,
        placed: Placed {
            shape: sh,
            x,
            baseline: row,
            scale_x: 1.,
            color,
        },
    });
}

#[derive(Clone, Copy, PartialEq)]
enum Emphasis {
    Plain,
    Bold,
    Marker,
    ChapterMarker,
    Footnote(usize),
}

struct Span {
    start: usize,
    end: usize,
    verse: usize,
    emphasis: Emphasis,
}

fn marker_ink(theme: u8, body: [f32; 4]) -> [f32; 4] {
    match theme {
        0 => [0.43, 0.28, 0.04, 1.],
        1 => [1., 0.86, 0., 1.],
        _ => [body[0], body[1] * 0.86, body[2] * 0.72, 1.],
    }
}

fn split_shape(
    shaped: &Shape,
    spans: &[Span],
    track: usize,
    row: f32,
    column_left: f32,
    column_width: f32,
    f: &Fonts,
    color: [f32; 4],
    items: &mut Vec<Item>,
) -> Result<()> {
    let x = align(shaped, track, column_left, column_width);
    for span in spans {
        let glyphs = shaped
            .glyphs
            .iter()
            .filter(|g| (span.start..span.end).contains(&(g.cluster as usize)))
            .cloned()
            .collect::<Vec<_>>();
        if glyphs.is_empty() {
            continue;
        }
        let mut part = Shape {
            glyphs,
            text: shaped.text[span.start..span.end].into(),
            font: shaped.font,
            advance: shaped.advance,
            lo: shaped.lo,
            hi: shaped.hi,
            font_digest: shaped.font_digest.clone(),
            size: shaped.size,
        };
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for g in &part.glyphs {
            let metrics = f.0[g.font].raster()?.metrics_indexed(g.gid, shaped.size);
            if metrics.width > 0 {
                lo = lo.min(g.x + metrics.xmin as f32);
                hi = hi.max(g.x + metrics.xmin as f32 + metrics.width as f32);
            }
        }
        if lo.is_finite() {
            part.lo = lo;
            part.hi = hi;
            if matches!(span.emphasis, Emphasis::Bold | Emphasis::Marker | Emphasis::ChapterMarker) {
                // Add weight within the column without changing the text's advance.
                let stroke = (shaped.size * 0.062).clamp(0.65, 1.5);
                let right = column_left + column_width - x - hi;
                let left = x - column_left + lo;
                let shift = if right >= stroke {
                    stroke
                } else {
                    -left.max(0.).min(stroke)
                };
                if shift.abs() > 0.01 {
                    let heavier = part
                        .glyphs
                        .iter()
                        .cloned()
                        .map(|mut g| {
                            g.x += shift;
                            g
                        })
                        .collect::<Vec<_>>();
                    part.glyphs.extend(heavier);
                    part.lo += shift.min(0.);
                    part.hi += shift.max(0.);
                }
            }
        }
        let ink = match span.emphasis {
            Emphasis::Marker | Emphasis::Footnote(_) => ItemInk::Reference,
            Emphasis::ChapterMarker => ItemInk::Chapter,
            Emphasis::Plain | Emphasis::Bold => ItemInk::Body,
        };
        if let Emphasis::Footnote(index) = span.emphasis {
            let origin = x + part.lo;
            let note = shape(f, &part.text, part.font, part.size * 0.72, false)?;
            let note_x = (origin - note.lo).min(column_left + column_width - note.hi);
            add(items, span.verse, track, note, note_x, row - 0.20, color);
            items.last_mut().unwrap().footnote = Some(index);
        } else {
            add(items, span.verse, track, part, x, row, color);
        }
        items.last_mut().unwrap().ink = ink;
    }
    Ok(())
}

/// Chapter-specific proportions, calculated once from source clusters. A pinch
/// changes the type within these frames; it does not measure the whole chapter.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ColumnProfile {
    weights: [f32; 3],
    data: [[bool; 3]; 2],
}

impl ColumnProfile {
    pub fn new(verses: &[Verse]) -> Self {
        let mut counts = [0usize; 3];
        let mut data = [[false; 3]; 2];
        for verse in verses {
            for trope in [false, true] {
                let mask = present(verse, trope);
                for track in 0..3 {
                    data[trope as usize][track] |= mask[track];
                }
            }
            for (track, text) in texts(verse, true).into_iter().enumerate() {
                counts[track] += text.graphemes(true).count();
            }
        }
        Self {
            weights: counts.map(|n| (n as f32 + 1.).sqrt()),
            data,
        }
    }

    pub fn widths(self, layout: Layout, options: &Options) -> ([f32; 3], [bool; 3], f32) {
        let mut data = self.data[layout.trope as usize];
        if source_in_solo_slot(layout.columns, data) {
            data[1] = true;
        }
        let enabled = active(layout.columns, data);
        let usable = (layout.width - 2. * layout.margin()).max(12.);
        let gap = (options.column_gap_dp.clamp(0., 32.) * layout.density.max(1.))
            .min((usable - 12.) / 2.);
        (allocate(self.weights, enabled, usable, gap), enabled, gap)
    }
}

pub fn build(chapter: &Chapter, c: Layout, options: &Options, fonts: &Fonts) -> Result<Document> {
    build_comments(chapter, c, options, fonts, &[])
}
pub fn build_comments(
    chapter: &Chapter,
    c: Layout,
    options: &Options,
    fonts: &Fonts,
    comments: &[Comment],
) -> Result<Document> {
    let profile = ColumnProfile::new(&chapter.verses);
    build_slice(&chapter.verses, profile, c, options, fonts, comments)
}
pub(crate) fn build_slice(
    verses: &[Verse],
    profile: ColumnProfile,
    c: Layout,
    options: &Options,
    fonts: &Fonts,
    comments: &[Comment],
) -> Result<Document> {
    build_slice_from(verses, profile, c, options, fonts, comments, flow::Tail::default(), true, true)
}

pub(crate) fn build_slice_from(
    verses: &[Verse],
    profile: ColumnProfile,
    c: Layout,
    options: &Options,
    fonts: &Fonts,
    comments: &[Comment],
    mut tail: flow::Tail,
    marks: bool,
    starts_section: bool,
) -> Result<Document> {
    let (widths, enabled, gap) = profile.widths(c, options);
    let usable = (c.width - 2. * c.margin()).max(12.);
    let unsupported: std::collections::BTreeSet<char> = verses
        .iter()
        .flat_map(|v| texts(v, c.trope).into_iter().flat_map(str::chars))
        .filter(|ch| !invisible(*ch) && !covered(fonts, *ch))
        .collect();
    let mut doc = Document {
        items: vec![],
        starts: vec![0.; verses.len()],
        ends: vec![0.; verses.len()],
        height: 0.,
        widths,
        enabled,
        baseline: 0.,
        local_widths: vec![],
        notices: vec![],
        gap,
        tail: flow::Tail::default(),
        joined_head: false,
        leading: 0.,
        last_baseline: 0.,
    };
    if !unsupported.is_empty() {
        doc.notices.push(format!("No supplied outline font defines {}. Explicit U+ code point cells retain the original characters in copy; no glyph identity is guessed.",unsupported.iter().map(|c|format!("U+{:04X}",*c as u32)).collect::<Vec<_>>().join(", ")));
    }
    let color = options.ink(c);
    let mut row = 0.;
    for (verse, v) in verses.iter().enumerate() {
        let mask = visible_mask(v, c);
        let widths = allocate(profile.weights, mask, usable, gap);
        doc.local_widths.push(widths);
        let opens_section = if verse == 0 {
            starts_section
        } else {
            section_key(&verses[verse - 1].reference) != section_key(&v.reference)
        };
        if opens_section {
            tail.open = false;
        }
        let marker_style = marks.then_some(if opens_section { Emphasis::ChapterMarker } else { Emphasis::Marker });
        let flow = flow::Flow::new(v, verse, c, fonts, widths, tail, options, marker_style)?;
        if flow.joined && verse > 0 {
            row -= 1.;
        }
        if verse == 0 {
            doc.joined_head = flow.joined;
        }
        doc.starts[verse] = row;
        let first_item = doc.items.len();
        flow.place(verse, row, gap, c, fonts, color, &mut doc.items)?;
        let compression_floor = options.minimum_transliteration_scale();
        if doc.items[first_item..].iter().any(|item| {
            item.track == 1
                && item.ink == ItemInk::Body
                && item.placed.scale_x + 0.0001 < compression_floor
        }) {
            let warning = "A long transliteration word exceeded its selected compression limit so it could stay paired with the Hebrew row.";
            if !doc.notices.iter().any(|notice| notice == warning) {
                doc.notices.push(warning.into());
            }
        }
        row += flow.len() as f32;
        doc.ends[verse] = row;
        tail = flow.tail;
        if comments.iter().any(|comment| comment.anchor == v.reference) {
            tail.open = false;
        }
    }
    doc.tail = tail;
    let (mut above, mut below) = (0f32, 0f32);
    for item in &doc.items {
        let (a, b) = ink_bounds(&item.placed.shape, fonts)?;
        above = above.max(a);
        below = below.max(b);
    }
    let nominal = c.size
        * options
            .line_scale
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(1.25, 2.65))
            .unwrap_or(match options.spacing {
                0 => 1.45,
                2 => 2.3,
                _ => 1.85,
            });
    doc.baseline = nominal.max(above + below + c.size * 0.10);
    let first_row = doc
        .items
        .iter()
        .map(|i| i.placed.baseline)
        .fold(0., f32::min);
    let leading = above - first_row * doc.baseline;
    doc.leading = leading;
    doc.last_baseline = leading + (row - 1.).max(0.) * doc.baseline;
    let reference_ink = options.accent(c);
    let chapter_ink = options.chapter_ink(c);
    for item in &mut doc.items {
        item.placed.baseline = leading + item.placed.baseline * doc.baseline;
        item.placed.color = match item.ink {
            ItemInk::Body => color,
            ItemInk::Reference => reference_ink,
            ItemInk::Chapter => chapter_ink,
        };
    }
    for x in &mut doc.starts {
        *x *= doc.baseline;
    }
    for x in &mut doc.ends {
        *x = leading + *x * doc.baseline;
    }
    doc.height = doc.ends.iter().copied().fold(0., f32::max) + below;
    for i in 0..verses.len() {
        let selected: Vec<_> = comments
            .iter()
            .filter(|x| x.anchor == verses[i].reference)
            .collect();
        if selected.is_empty() {
            continue;
        }
        let insertion = doc.ends[i] + c.size * 0.4;
        let mut y = insertion;
        let mut extra = vec![];
        let mut small = c;
        small.size = (c.size * 0.72).max(4.);
        for (n, comment) in selected.into_iter().enumerate() {
            if n > 0 {
                y += small.size * 1.25;
            }
            if comment.verses.is_empty() {
                continue;
            }
            let profile = ColumnProfile::new(&comment.verses);
            let comment_doc = build_slice_from(&comment.verses, profile, small, options, fonts,
                &[], flow::Tail::default(), false, false)?;
            for mut item in comment_doc.items {
                item.verse = i;
                item.track = 4;
                item.footnote = None;
                item.placed.baseline += y;
                extra.push(item);
            }
            y += comment_doc.height;
        }
        let delta = y - insertion + c.size * 0.6;
        for item in &mut doc.items {
            if item.verse > i {
                item.placed.baseline += delta;
            }
        }
        for k in i + 1..doc.starts.len() {
            doc.starts[k] += delta;
            doc.ends[k] += delta;
        }
        doc.ends[i] += delta;
        doc.height += delta;
        doc.last_baseline += delta;
        doc.items.extend(extra);
    }
    Ok(doc)
}

/// Each column is an isolated directional paragraph. UBA resolves embedded
/// script runs without normalizing/reordering the source's combining marks.
fn shape(f: &Fonts, text: &str, font: usize, size: f32, rtl: bool) -> Result<Shape> {
    if !rtl && text.bytes().all(|ch| (32..127).contains(&ch)) {
        return source_shape(f, text, font, size, false);
    }
    let bidi = unicode_bidi::BidiInfo::new(
        text,
        Some(if rtl {
            unicode_bidi::Level::rtl()
        } else {
            unicode_bidi::Level::ltr()
        }),
    );
    if bidi.paragraphs.len() != 1 {
        return source_shape(f, text, font, size, rtl);
    }
    let (_, runs) = bidi.visual_runs(&bidi.paragraphs[0], 0..text.len());
    if let [run] = runs.as_slice() {
        return source_shape(f, text, font, size, bidi.levels[run.start].is_rtl());
    }
    let mut result = Shape {
        font,
        text: text.into(),
        glyphs: vec![],
        advance: 0.,
        lo: f32::INFINITY,
        hi: f32::NEG_INFINITY,
        font_digest: f.0[font].hash.clone(),
        size,
    };
    for run in runs {
        let s = source_shape(
            f,
            &text[run.clone()],
            font,
            size,
            bidi.levels[run.start].is_rtl(),
        )?;
        result.lo = result.lo.min(result.advance + s.lo);
        result.hi = result.hi.max(result.advance + s.hi);
        for mut g in s.glyphs {
            g.x += result.advance;
            g.cluster += run.start as u32;
            result.glyphs.push(g);
        }
        result.advance += s.advance;
    }
    if !result.lo.is_finite() {
        result.lo = 0.;
        result.hi = 0.;
    }
    Ok(result)
}
fn invisible(c: char) -> bool {
    c.is_control()
        || matches!(c,'\u{034f}'|'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{fe00}'..='\u{fe0f}'|'\u{feff}')
}
fn source_shape(f: &Fonts, text: &str, font: usize, size: f32, rtl: bool) -> Result<Shape> {
    if matches!(font, 2 | 3) && !rtl && text.chars().any(crate::transliteration::is_trope) {
        return crate::transliteration::shape_marks(f, text, font, size);
    }
    if let Ok(s) = f.shape_single(text, font, size, rtl) {
        return Ok(s);
    }
    let mut spans: Vec<(usize, String, usize, bool)> = vec![];
    for (at, g) in text.grapheme_indices(true) {
        let id = [font, crate::DEFAULT_HEBREW_FONT].into_iter().chain(0..f.0.len()).find(|i| {
            let face = &f.0[*i].face;
            g.chars()
                .all(|c| invisible(c) || face.glyph_index(c).is_some())
        });
        let (id, shown, escape) = if let Some(id) = id {
            (id, g.to_owned(), false)
        } else {
            (
                1,
                g.chars()
                    .filter(|c| !invisible(*c))
                    .map(|c| format!("[U+{:04X}]", c as u32))
                    .collect::<String>(),
                true,
            )
        };
        if shown.is_empty() {
            continue;
        }
        if let Some((last, span, _, escaped)) = spans.last_mut() {
            if *last == id && !*escaped && !escape {
                span.push_str(&shown);
                continue;
            }
        }
        spans.push((id, shown, at, escape));
    }
    if rtl {
        spans.reverse();
    }
    let mut out = Shape {
        font,
        text: text.into(),
        glyphs: vec![],
        advance: 0.,
        lo: f32::INFINITY,
        hi: f32::NEG_INFINITY,
        font_digest: f.0[font].hash.clone(),
        size,
    };
    for (id, span, at, escape) in spans {
        let s = f.shape_single(&span, id, size, rtl && !escape)?;
        out.lo = out.lo.min(out.advance + s.lo);
        out.hi = out.hi.max(out.advance + s.hi);
        for mut g in s.glyphs {
            g.x += out.advance;
            g.cluster = if escape {
                at as u32
            } else {
                g.cluster + at as u32
            };
            out.glyphs.push(g);
        }
        out.advance += s.advance;
    }
    if !out.lo.is_finite() {
        out.lo = 0.;
        out.hi = 0.;
    }
    Ok(out)
}
fn wrap(
    text: &str,
    font: usize,
    rtl: bool,
    f: &Fonts,
    c: Layout,
    width: f32,
    pinned: Option<std::ops::Range<usize>>,
) -> Result<Vec<Shape>> {
    let mut lines = vec![];
    let mut line = String::new();
    let mut offset = 0;
    for unit in text.split_inclusive(|ch: char| (ch.is_whitespace() && ch != '\u{a0}') || ch == '־')
    {
        let start = offset;
        offset += unit.len();
        if shape(f, &format!("{line}{unit}"), font, c.size, rtl)?.width() > width
            && !line.is_empty()
        {
            lines.push(shape(f, &line, font, c.size, rtl)?);
            line.clear();
        }
        if shape(f, unit, font, c.size, rtl)?.width() <= width {
            line.push_str(unit);
            continue;
        }
        let mut clusters = unit.grapheme_indices(true).peekable();
        while let Some((at, mut g)) = clusters.next() {
            if let Some(pin) = pinned
                .as_ref()
                .filter(|pin| pin.start == start + at && pin.end <= offset)
            {
                while clusters
                    .peek()
                    .is_some_and(|(next, _)| start + next < pin.end)
                {
                    clusters.next();
                }
                g = &unit[at..pin.end - start];
            }
            if shape(f, &format!("{line}{g}"), font, c.size, rtl)?.width() > width
                && !line.is_empty()
            {
                lines.push(shape(f, &line, font, c.size, rtl)?);
                line.clear();
            }
            line.push_str(g);
        }
    }
    if !line.is_empty() {
        lines.push(shape(f, &line, font, c.size, rtl)?);
    }
    for line in &mut lines {
        if line.width() > width {
            let size = (line.size * width / line.width()).max(0.2);
            *line = shape(f, &line.text, font, size, rtl)?;
        }
    }
    Ok(lines)
}
