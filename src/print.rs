//! Local, cancellable print snapshots. Only a chapter and a page's plans need be
//! resident while paginating. Snapshot scenes are immutable point coordinates.
use crate::*;
pub mod remote;
mod layout;
use krilla::{
    geom::{Point, Transform},
    page::{PageLabel, PageSettings},
    text::{Font, GlyphId, KrillaGlyph},
    Document,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
fn legacy_transliteration_compression_limit() -> Option<u8> {
    None
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub width: f32,
    pub height: f32,
    pub landscape: bool,
    pub size: f32,
    /// Optional point sizes for the Hebrew, transliteration, and English tracks.
    /// These scale with the legacy base size and page-specific overrides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_sizes: Option<[f32; 3]>,
    pub serif: bool,
    pub columns: [bool; 3],
    pub top: f32,
    pub bottom: f32,
    pub inside: f32,
    pub outside: f32,
    pub gutter: f32,
    pub right_bound: bool,
    pub overrides: BTreeMap<usize, f32>,
    pub title: String,
    pub compression_limit: Option<u8>,
    /// Maximum transliteration compression. `None` permits unlimited
    /// compression; missing fields in older settings use that permissive mode.
    #[serde(default = "legacy_transliteration_compression_limit")]
    pub transliteration_compression_limit: Option<u8>,
    pub english_hyphenation: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            width: 612.,
            height: 792.,
            landscape: false,
            size: 18.,
            track_sizes: None,
            serif: false,
            columns: [true; 3],
            top: 36.,
            bottom: 36.,
            inside: 24.,
            outside: 24.,
            gutter: 0.,
            right_bound: false,
            overrides: BTreeMap::new(),
            title: "Private Reader".into(),
            compression_limit: Some(35),
            transliteration_compression_limit: Some(0),
            english_hyphenation: true,
        }
    }
}
impl Settings {
    pub fn dimensions(&self) -> (f32, f32) {
        if self.landscape {
            (self.width.max(self.height), self.width.min(self.height))
        } else {
            (self.width.min(self.height), self.width.max(self.height))
        }
    }
    pub fn margins(&self, page: usize) -> (f32, f32) {
        if (page % 2 == 1) ^ self.right_bound {
            (self.inside + self.gutter, self.outside)
        } else {
            (self.outside, self.inside + self.gutter)
        }
    }
    fn track_sizes_at(&self, page_size: f32) -> [f32; 3] {
        self.track_sizes.map_or([page_size; 3], |sizes| {
            sizes.map(|size| (size * (page_size / self.size)).clamp(8., 48.))
        })
    }
    fn largest_visible_track_size(&self, page_size: f32, visible: [bool; 3]) -> f32 {
        let sizes = self.track_sizes_at(page_size);
        (0..3)
            .filter(|track| visible[*track])
            .map(|track| sizes[track])
            .fold(0., f32::max)
            .max(if visible.iter().any(|lane| *lane) { 0. } else { page_size })
    }
    pub fn validate(&self) -> Result<()> {
        let (w, h) = self.dimensions();
        if !self.columns.iter().any(|v| *v) {
            return Err("Enable at least one print column".into());
        }
        // Validate stored values before min/max can mask a NaN.
        for n in [
            self.width,
            self.height,
            self.size,
            self.top,
            self.bottom,
            self.inside,
            self.outside,
            self.gutter,
        ] {
            if !n.is_finite() || n < 0. {
                return Err("Invalid print dimensions".into());
            }
        }
        if !(144. ..=2000.).contains(&w)
            || !(144. ..=2000.).contains(&h)
            || !(8. ..=48.).contains(&self.size)
            || self
                .overrides
                .iter()
                .any(|(p, s)| *p == 0 || !s.is_finite() || !(8. ..=48.).contains(s))
        {
            return Err("Paper must be 144–2000 pt; text 8–48 pt".into());
        }
        if self.track_sizes.is_some_and(|sizes| {
            sizes
                .iter()
                .any(|size| !size.is_finite() || !(8. ..=48.).contains(size))
        }) {
            return Err("Track text sizes must be 8–48 pt".into());
        }
        if w - self.inside - self.gutter - self.outside < 100. || h - self.top - self.bottom < 100.
        {
            return Err("Margins leave too little printable space".into());
        }
        Ok(())
    }
    pub fn layout(&self, page: usize) -> Layout {
        let (w, h) = self.dimensions();
        Layout {
            width: w - self.inside - self.gutter - self.outside,
            height: h - self.top - self.bottom - 14.,
            size: *self.overrides.get(&page).unwrap_or(&self.size),
            density: 0.,
            face: usize::from(self.serif),
            trope: true,
            hebrew_font: DEFAULT_HEBREW_FONT,
            english_font: if self.serif { 5 } else { 1 },
            columns: self.columns,
            theme: 0,
        }
    }
}
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Page {
    pub number: usize,
    pub width: f32,
    pub height: f32,
    pub left: f32,
    pub right: f32,
    pub size: f32,
    pub title: String,
    pub text: Vec<Placed>,
}
#[derive(Clone, Debug)]
struct PendingFootnoteLine {
    placed: Placed,
    gap_before: f32,
}
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Snapshot {
    pub settings: Settings,
    pub pages: usize,
    pub verses: usize,
    pub directory: PathBuf,
    #[serde(default)]
    pub notices: Vec<String>,
}
fn io(e: std::io::Error) -> String {
    e.to_string()
}
fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err("Canceled".into())
    } else {
        Ok(())
    }
}
fn missing_glyph_error(error: &str) -> bool {
    error.starts_with("No pinned font covers U+")
}
fn print_invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{034f}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{feff}'
        )
}

/// Shape print text through the pinned font fallback chain. If no supplied
/// font covers a codepoint, render a compact ASCII marker for that character
/// and map the marker's glyphs back to the source byte offset.
pub(super) fn shape_for_print(
    fonts: &Fonts,
    text: &str,
    font: usize,
    size: f32,
    rtl: bool,
) -> Result<Shape> {
    match fonts.shape(text, font, size, rtl) {
        Ok(shape) => return Ok(shape),
        Err(error) if missing_glyph_error(&error) => {}
        Err(error) => return Err(error),
    }

    let mut expanded = String::with_capacity(text.len());
    let mut source_clusters = Vec::<(usize, usize)>::new();
    for (source_offset, character) in text.char_indices() {
        if print_invisible(character) {
            continue;
        }
        let missing = match fonts.shape(&character.to_string(), font, size, rtl) {
            Ok(_) => false,
            Err(error) if missing_glyph_error(&error) => true,
            Err(error) => return Err(error),
        };
        if missing {
            // A compact marker stays inside narrow print columns while making
            // the unsupported character visible in the saved PDF.
            let marker = "[X]";
            let marker_offset = expanded.len();
            source_clusters.extend(
                marker
                    .char_indices()
                    .map(|(offset, _)| (marker_offset + offset, source_offset)),
            );
            expanded.push_str(marker);
        } else {
            source_clusters.push((expanded.len(), source_offset));
            expanded.push(character);
        }
    }

    let mut shape = fonts.shape(&expanded, font, size, rtl)?;
    shape.text = text.to_owned();
    for glyph in &mut shape.glyphs {
        let index = source_clusters
            .partition_point(|(expanded_offset, _)| *expanded_offset <= glyph.cluster as usize)
            .saturating_sub(1);
        if let Some((_, source_offset)) = source_clusters.get(index) {
            glyph.cluster = *source_offset as u32;
        }
    }
    Ok(shape)
}

pub(super) fn single_missing_grapheme(
    fonts: &Fonts,
    text: &str,
    font: usize,
    size: f32,
    rtl: bool,
) -> bool {
    let text = text.trim();
    let mut graphemes = text.graphemes(true);
    let single_grapheme = graphemes.next().is_some() && graphemes.next().is_none();
    !text.is_empty()
        && single_grapheme
        && matches!(
            fonts.shape(text, font, size, rtl),
            Err(error) if missing_glyph_error(&error)
        )
}

fn append_footnotes(
    verse: &Verse,
    settings: &Settings,
    dir: &Path,
    fonts: &Fonts,
    cancel: &AtomicBool,
    page: &mut Page,
    y: &mut f32,
    pending: &mut BTreeMap<usize, Vec<PendingFootnoteLine>>,
) -> Result<()> {
    let latin_fallback = settings.columns[1]
        && !settings.columns[0]
        && verse.plain.trim().is_empty()
        && verse.display.trim().is_empty()
        && !verse.hebrew.trim().is_empty();
    let visible = [settings.columns[0] || settings.columns[1] || latin_fallback, false, settings.columns[2]];
    for track in 0..3 {
        if !visible[track] {
            continue;
        }
        for note in &verse.footnotes[track] {
            check(cancel)?;
            if note.text.trim().is_empty() {
                continue;
            }
            let text = if note.number.trim().is_empty() {
                note.text.clone()
            } else {
                format!("{}: {}", note.number, note.text)
            };
            let rtl = track == 0;
            let mut offset = 0usize;
            let mut first_line = true;
            while offset < text.len() {
                check(cancel)?;
                let mut config = settings.layout(page.number);
                config.size = (settings.track_sizes_at(config.size)[track] * 0.82).max(6.);
                let width = (config.width - 2. * config.margin()).max(12.);
                let lines = layout::wrap(&text[offset..], match track {
                    0 => config.hebrew_font,
                    1 => config.font(),
                    _ => config.english_font,
                }, rtl, fonts, config, width)?;
                let Some(line) = lines.first() else { break; };
                let line_height = config.size * 1.42;
                let gap = if first_line { config.size * 0.3 } else { 0. };
                let current_note_height = pending
                    .get(&page.number)
                    .map_or(0., |lines| footnote_height(lines));
                let next_note_height = current_note_height + gap + line_height;
                if *y > config.height - next_note_height + 0.01
                    && (!page.text.is_empty() || current_note_height > 0.)
                {
                    write_page(dir, page)?;
                    *page = new_page(settings, page.number + 1);
                    *y = 0.;
                    continue;
                }
                if gap + line_height > config.height {
                    return Err("Footnote row exceeds usable page height".into());
                }
                let left = config.margin();
                pending
                    .entry(page.number)
                    .or_default()
                    .push(PendingFootnoteLine {
                        placed: Placed {
                            shape: line.clone(),
                            x: page.left + if rtl { left + width - line.hi } else { left - line.lo },
                            baseline: 0.,
                            scale_x: 1.,
                            color: [0., 0., 0., 1.],
                        },
                        gap_before: gap,
                    });
                offset += line.text.len();
                first_line = false;
            }
        }
    }
    Ok(())
}
fn footnote_height(lines: &[PendingFootnoteLine]) -> f32 {
    lines
        .iter()
        .map(|line| line.gap_before + line.placed.shape.size * 1.42)
        .sum()
}
fn body_limit(
    settings: &Settings,
    page: &Page,
    pending: &BTreeMap<usize, Vec<PendingFootnoteLine>>,
) -> f32 {
    (settings.layout(page.number).height
        - pending.get(&page.number).map_or(0., |lines| footnote_height(lines)))
    .max(0.)
}
fn place_bottom_footnotes(
    page: &mut Page,
    settings: &Settings,
    lines: Vec<PendingFootnoteLine>,
) {
    let layout = settings.layout(page.number);
    let mut y = layout.height - footnote_height(&lines);
    for mut line in lines {
        let line_height = line.placed.shape.size * 1.42;
        y += line.gap_before;
        line.placed.baseline = settings.top + y + line.placed.shape.size * 1.12;
        page.text.push(line.placed);
        y += line_height;
    }
}
pub fn hebrew_number(mut n: usize) -> String {
    let mut s = String::new();
    for (v, ch) in [
        (400, 'ת'),
        (300, 'ש'),
        (200, 'ר'),
        (100, 'ק'),
        (90, 'צ'),
        (80, 'פ'),
        (70, 'ע'),
        (60, 'ס'),
        (50, 'נ'),
        (40, 'מ'),
        (30, 'ל'),
        (20, 'כ'),
    ] {
        while n >= v {
            s.push(ch);
            n -= v;
        }
    }
    if n == 15 {
        s.push_str("טו")
    } else if n == 16 {
        s.push_str("טז")
    } else {
        for (v, ch) in [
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
            if n >= v {
                s.push(ch);
                n -= v;
            }
        }
    }
    if s.chars().count() == 1 {
        s.push('׳')
    } else if let Some((i, _)) = s.char_indices().last() {
        s.insert(i, '״')
    }
    s
}
fn write_page(dir: &Path, page: &Page) -> Result<()> {
    fs::write(
        dir.join(format!("page-{}.json", page.number)),
        serde_json::to_vec(page).map_err(|e| e.to_string())?,
    )
    .map_err(io)
}
pub fn read_page(snapshot: &Snapshot, n: usize) -> Result<Page> {
    serde_json::from_slice(
        &fs::read(snapshot.directory.join(format!("page-{n}.json"))).map_err(io)?,
    )
    .map_err(|e| e.to_string())
}
fn new_page(s: &Settings, n: usize) -> Page {
    let (w, h) = s.dimensions();
    let (l, r) = s.margins(n);
    Page {
        number: n,
        width: w,
        height: h,
        left: l,
        right: r,
        size: s.layout(n).size,
        title: s.title.clone(),
        text: vec![],
    }
}
fn body_line_height(settings: &Settings, config: Layout, visible: [bool; 3]) -> f32 {
    config.line() * settings.largest_visible_track_size(config.size, visible) / config.size
}
fn collapse_print_whitespace(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() || ch.is_control() {
            pending_space = !output.is_empty();
        } else {
            if std::mem::take(&mut pending_space) {
                output.push(' ');
            }
            output.push(ch);
        }
    }
    output
}
fn bracket_print_footnote_markers(text: &str, notes: &[crate::Footnote]) -> String {
    let mut spans: Vec<_> = notes.iter().map(|note| note.span.clone()).collect();
    spans.sort_by_key(|span| (span.start, span.end));
    let mut output = String::with_capacity(text.len() + spans.len() * 2);
    let mut cursor = 0;
    for span in spans {
        if span.start < cursor || span.end <= span.start || span.end > text.len()
            || !text.is_char_boundary(span.start) || !text.is_char_boundary(span.end)
        {
            continue;
        }
        output.push_str(&text[cursor..span.start]);
        output.push('[');
        output.push_str(&text[span.clone()]);
        output.push(']');
        cursor = span.end;
    }
    output.push_str(&text[cursor..]);
    output
}
/// Sources contain verified chapter slices, written on demand by the platform.
/// A page override takes effect before re-planning its remaining source.
pub fn paginate(
    sources: &[PathBuf],
    settings: Settings,
    dir: &Path,
    fonts: &Fonts,
    cancel: &AtomicBool,
) -> Result<Snapshot> {
    settings.validate()?;
    fs::create_dir_all(dir).map_err(io)?;
    let mut page = new_page(&settings, 1);
    let mut y = 0.;
    let mut verses = 0;
    let notices = Vec::new();
    let mut pending_footnotes = BTreeMap::<usize, Vec<PendingFootnoteLine>>::new();
    for source in sources {
        check(cancel)?;
        let vv: Vec<Verse> =
            serde_json::from_slice(&fs::read(source).map_err(io)?).map_err(|e| e.to_string())?;
        for mut v in vv {
            check(cancel)?;
            // Editorial Latin may contain authored line breaks. Print is a
            // single flowing body, so collapse control whitespace here only;
            // the saved/copyable source strings remain unchanged.
            v.hebrew = bracket_print_footnote_markers(&v.hebrew, &v.footnotes[0]);
            if let Some(english) = &mut v.english {
                *english = bracket_print_footnote_markers(english, &v.footnotes[2]);
            }
            v.plain = collapse_print_whitespace(&v.plain);
            v.display = collapse_print_whitespace(&v.display);
            v.hebrew = collapse_print_whitespace(&v.hebrew);
            if let Some(english) = &mut v.english {
                *english = collapse_print_whitespace(english);
            }
            v.l_plain.iter_mut().for_each(|text| *text = collapse_print_whitespace(text));
            v.l_display.iter_mut().for_each(|text| *text = collapse_print_whitespace(text));
            verses += 1;
            let verified_authored_latin = v.library_source
                && v.vowel_eligibility == Some('1')
                && v.h_words.is_empty()
                && v.l_plain.is_empty()
                && v.l_display.is_empty()
                && !v.plain.trim().is_empty()
                && !v.display.trim().is_empty();
            if layout::units(&v).is_none() && !v.hebrew.is_empty() && !verified_authored_latin {
                crate::transliteration::fill(&mut v);
            }
            let paired = layout::units(&v);
            let english_len = if settings.columns[2] { v.english.as_deref().unwrap_or("").len() } else { 0 };

            let mut cursor = 0;
            let mut english_cursor = 0;
            if paired.is_none() || !(settings.columns[0] && settings.columns[1]) {
                independent_print(
                    &v,
                    &settings,
                    dir,
                    fonts,
                    cancel,
                    &mut page,
                    &mut y,
                    &pending_footnotes,
                )?;
                append_footnotes(
                    &v,
                    &settings,
                    dir,
                    fonts,
                    cancel,
                    &mut page,
                    &mut y,
                    &mut pending_footnotes,
                )?;
                continue;
            }
            let paired = paired.unwrap();
            let mut pending_rows = std::collections::VecDeque::<layout::Line>::new();
            let mut planned_size = 0.;
            let mut fixed_scale = None;
            while cursor < paired.len() || english_cursor < english_len || !pending_rows.is_empty() {
                check(cancel)?;
                if page.number > 2048 {
                    return Err("Job exceeds 2048 pages; use a smaller range or text size".into());
                }
                let mut c = settings.layout(page.number);
                c.columns[2] = english_len != 0;
                let mut carry_rows = std::collections::VecDeque::new();
                if planned_size != c.size {
                    while pending_rows
                        .front()
                        .is_some_and(|row| row.transliteration_continuation)
                    {
                        carry_rows.push_back(pending_rows.pop_front().unwrap());
                    }
                }
                if pending_rows.is_empty() || planned_size != c.size {
                    let remaining_english = v.english.as_ref().map(|text| &text[english_cursor..]);
                    let (mut rows, scale) = layout::plan(&paired[cursor..], remaining_english, fonts, c, cancel, &settings, fixed_scale)?;
                    fixed_scale = scale;
                    if rows.is_empty() && carry_rows.is_empty() {
                        break;
                    }
                    for row in &mut rows {
                        row.end += cursor;
                        row.english_end += english_cursor;
                    }
                    carry_rows.extend(rows);
                    pending_rows = carry_rows;
                    planned_size = c.size;
                }
                while !pending_rows.is_empty() {
                    check(cancel)?;
                    let row_height = body_line_height(&settings, c, c.columns);
                    if y + row_height > body_limit(&settings, &page, &pending_footnotes)
                        && (!page.text.is_empty() || pending_footnotes.contains_key(&page.number))
                    {
                        break;
                    }
                    if row_height > c.height {
                        return Err(
                            "Text row exceeds usable page height; reduce size/margins".into()
                        );
                    }
                    let row = pending_rows.pop_front().unwrap();
                    if cursor == 0 {
                        let mark = shape_for_print(
                            fonts,
                            v.reference.rsplit(':').next().unwrap_or("?"),
                            c.english_font,
                            c.size * 0.52,
                            false,
                        )?;
                        page.text.push(Placed {
                            x: page.left - mark.lo,
                            shape: mark,
                            baseline: settings.top + y + c.size * 0.4,
                            scale_x: 1.,
                            color: c.ink(),
                        });
                    }
                    cursor = row.end;
                    english_cursor = row.english_end;
                    for mut line in row.text {
                        line.x += page.left;
                        line.baseline += y + settings.top;
                        page.text.push(line);
                    }
                    y += row_height;
                }
                if cursor < paired.len() || english_cursor < english_len || !pending_rows.is_empty() {
                    write_page(dir, &page)?;
                    page = new_page(&settings, page.number + 1);
                    y = 0.;
                }
            }
            // Paratext remains source, never a fabricated word pair.
            if settings.columns[0] {
                if let Some(label) = &v.section_label {
                    let c = settings.layout(page.number);
                    let row_height = body_line_height(&settings, c, c.columns);
                    let section_size = settings.track_sizes_at(c.size)[0];
                    if y + row_height * 0.6 > body_limit(&settings, &page, &pending_footnotes)
                        && (!page.text.is_empty() || pending_footnotes.contains_key(&page.number))
                    {
                        write_page(dir, &page)?;
                        page = new_page(&settings, page.number + 1);
                        y = 0.;
                    }
                    let sh = shape_for_print(fonts, label, c.hebrew_font, section_size * 0.65, true)?;
                    page.text.push(Placed {
                        x: page.left - sh.lo,
                        shape: sh,
                        baseline: settings.top + y + section_size * 0.65,
                        scale_x: 1.,
                        color: [0., 0., 0., 1.],
                    });
                    y += row_height * 0.6;
                }
            }
            append_footnotes(
                &v,
                &settings,
                dir,
                fonts,
                cancel,
                &mut page,
                &mut y,
                &mut pending_footnotes,
            )?;
        }
    }
    if verses == 0 {
        return Err("No verses in requested range".into());
    }
    write_page(dir, &page)?;
    let count = page.number;
    if settings.overrides.keys().any(|n| *n > count) {
        return Err(format!(
            "Page override outside the resulting {count}-page document"
        ));
    }
    for n in 1..=count {
        check(cancel)?;
        let snap = Snapshot {
            settings: settings.clone(),
            pages: count,
            verses,
            directory: dir.into(),
            notices: notices.clone(),
        };
        let mut p = read_page(&snap, n)?;
        place_bottom_footnotes(
            &mut p,
            &settings,
            pending_footnotes.remove(&n).unwrap_or_default(),
        );
        let layout = settings.layout(n);
        let hf = layout.hebrew_font;
        let ef = layout.english_font;
        let base = p.height - settings.bottom - 2.;
        let labels = [
            (
                format!("עמוד {} מתוך {}", hebrew_number(n), hebrew_number(count)),
                hf,
                true,
                0,
            ),
            (settings.title.clone(), ef, false, 1),
            (format!("Page {n} of {count}"), ef, false, 2),
        ];
        let usable = p.width - p.left - p.right;
        for (text, font, rtl, pos) in labels {
            let mut sh = shape_for_print(fonts, &text, font, 9., rtl)?;
            // Give each footer label its full, non-overlapping third before
            // shrinking it; the old 6 pt buffer rejected valid narrow pages.
            let max = usable / 3.;
            if sh.width() > max {
                sh = shape_for_print(fonts, &text, font, (9. * max / sh.width()).max(4.), rtl)?;
            }
            while sh.width() > max && sh.size > 4.01 {
                sh = shape_for_print(fonts, &text, font, (sh.size - 0.1).max(4.), rtl)?;
            }
            if sh.width() > max + 0.01 {
                let mut footer_layout = layout;
                footer_layout.size = sh.size;
                let mut lines = layout::wrap(&text, font, rtl, fonts, footer_layout, max)?;
                if lines.is_empty() {
                    lines.push(sh);
                }
                let line_height = footer_layout.size * 1.2;
                let line_count = lines.len();
                for (index, line) in lines.into_iter().enumerate() {
                    let scale = (max / line.width().max(0.01)).min(1.);
                    let width = line.width() * scale;
                    let x = match pos {
                        0 => p.left - line.lo * scale,
                        1 => p.left + (usable - width) / 2. - line.lo * scale,
                        _ => p.width - p.right - line.hi * scale,
                    };
                    p.text.push(Placed {
                        shape: line,
                        x,
                        baseline: base - (line_count - index - 1) as f32 * line_height,
                        scale_x: scale,
                        color: [0., 0., 0., 1.],
                    });
                }
                continue;
            }
            let x = match pos {
                0 => p.left - sh.lo,
                1 => p.left + (usable - sh.width()) / 2. - sh.lo,
                _ => p.width - p.right - sh.hi,
            };
            p.text.push(Placed {
                shape: sh,
                x,
                baseline: base,
                scale_x: 1.,
                color: [0., 0., 0., 1.],
            });
        }
        write_page(dir, &p)?;
    }
    let snap = Snapshot {
        settings,
        pages: count,
        verses,
        directory: dir.into(),
        notices,
    };
    fs::write(
        dir.join("snapshot.json"),
        serde_json::to_vec_pretty(&snap).unwrap(),
    )
    .map_err(io)?;
    Ok(snap)
}
fn independent_print(
    v: &Verse,
    s: &Settings,
    dir: &Path,
    fonts: &Fonts,
    cancel: &AtomicBool,
    page: &mut Page,
    y: &mut f32,
    pending_footnotes: &BTreeMap<usize, Vec<PendingFootnoteLine>>,
) -> Result<()> {
    let latin_fallback = s.columns[1] && !s.columns[0]
        && v.display.trim().is_empty() && v.plain.trim().is_empty() && !v.hebrew.trim().is_empty();
    let latin = if !v.display.trim().is_empty() {
        v.display.as_str()
    } else if !v.plain.trim().is_empty() {
        v.plain.as_str()
    } else if latin_fallback {
        v.hebrew.as_str()
    } else {
        ""
    };
    let texts = [v.hebrew.as_str(), latin, v.english.as_deref().unwrap_or("")];
    let mut visible = std::array::from_fn(|i| s.columns[i] && !texts[i].is_empty());
    if !visible.iter().any(|value| *value) {
        visible = texts.map(|text| !text.is_empty());
    }
    let mut offsets = [0usize; 3];
    let initial = s.layout(page.number);
    let initial_line_height = body_line_height(s, initial, visible);
    if *y + initial_line_height * 2. > body_limit(s, page, pending_footnotes)
        && (!page.text.is_empty() || pending_footnotes.contains_key(&page.number))
    {
        write_page(dir, page)?;
        *page = new_page(s, page.number + 1);
        *y = 0.;
    }
    let initial = s.layout(page.number);
    let mark = shape_for_print(
        fonts,
        v.reference.rsplit(':').next().unwrap_or("?"),
        initial.english_font,
        initial.size * 0.52,
        false,
    )?;
    page.text.push(Placed {
        shape: mark,
        x: page.left + initial.margin(),
        baseline: s.top + *y + initial.size * 0.4,
        scale_x: 1.,
        color: [0., 0., 0., 1.],
    });
    loop {
        check(cancel)?;
        if (0..3).all(|i| !visible[i] || offsets[i] >= texts[i].len()) {
            break;
        }
        if page.number > 2048 {
            return Err("Job exceeds 2048 pages".into());
        }
        let mut c = s.layout(page.number);
        c.columns = visible;
        let mut row_height = body_line_height(s, c, visible);
        if *y + row_height > body_limit(s, page, pending_footnotes)
            && (!page.text.is_empty() || pending_footnotes.contains_key(&page.number))
        {
            write_page(dir, page)?;
            *page = new_page(s, page.number + 1);
            *y = 0.;
            c = s.layout(page.number);
            c.columns = visible;
            row_height = body_line_height(s, c, visible);
        }
        if row_height > c.height {
            return Err("Text row exceeds page".into());
        }
        let track_sizes = s.track_sizes_at(c.size);
        let row_size = s.largest_visible_track_size(c.size, visible);
        for i in 0..3 {
            if !c.columns[i] || offsets[i] >= texts[i].len() {
                continue;
            }
            let font = match i {
                0 => c.hebrew_font,
                1 if latin_fallback => c.hebrew_font,
                1 => c.font(),
                _ => c.english_font,
            };
            let rtl = i == 0 || (i == 1 && latin_fallback);
            let transliteration = i == 1 && !latin_fallback;
            let mut lane_config = c;
            lane_config.size = track_sizes[i];
            let minimum_transliteration_scale = s
                .transliteration_compression_limit
                .map_or(0.35, |limit| 1. - limit.min(65) as f32 / 100.);
            let mut wrap_width = c.column();
            if transliteration {
                wrap_width /= minimum_transliteration_scale;
                if s.transliteration_compression_limit.is_none() {
                    let remaining = &texts[i][offsets[i]..];
                    if let Some(first_word) = remaining
                        .split_inclusive(char::is_whitespace)
                        .next()
                    {
                        let word = shape_for_print(fonts, first_word, font, lane_config.size, false)?;
                        let word_width = word.width().max(word.advance).max(0.01);
                        // Unlimited mode packs ordinary words to a 35% target,
                        // while a single wider word may shrink further.
                        wrap_width = wrap_width.max(word_width);
                    }
                }
            }
            let lines = layout::wrap(
                &texts[i][offsets[i]..],
                font,
                rtl,
                fonts,
                lane_config,
                wrap_width,
            )?;
            if let Some(sh) = lines.first() {
                let mut scale = if transliteration {
                    let required = (c.column() / sh.width().max(0.01)).min(1.);
                    s.transliteration_compression_limit.map_or(required, |limit| {
                        required.max(1. - limit.min(65) as f32 / 100.)
                    })
                } else {
                    1.
                };
                if sh.width() * scale > c.column() + 0.01 {
                    if single_missing_grapheme(fonts, &sh.text, font, lane_config.size, rtl) {
                        scale = (c.column() / sh.width().max(0.01)).min(scale);
                    } else {
                        return Err("A source glyph exceeds its print column; reduce text size or increase usable paper width".into());
                    }
                }
                offsets[i] += sh.text.len();
                let filled = if rtl && !texts[i][offsets[i]..].trim_start().is_empty() {
                    crate::reading::fill_hebrew_line(sh, c.column())
                } else {
                    None
                };
                let sh = filled.as_ref().unwrap_or(sh);
                page.text.push(Placed {
                    shape: sh.clone(),
                    x: page.left + c.left(i) + if rtl {
                        c.column() - sh.hi * scale
                    } else {
                        -sh.lo * scale
                    },
                    baseline: s.top + *y + row_size * 1.2,
                    scale_x: scale,
                    color: [0., 0., 0., 1.],
                });
            }
        }
        *y += row_height;
    }
    Ok(())
}
pub fn pdf(
    snapshot: &Snapshot,
    numbers: &[usize],
    fonts: &Fonts,
    cancel: &AtomicBool,
) -> Result<Vec<u8>> {
    pdf_with_size_limit(snapshot, numbers, fonts, cancel, None)
}

fn pdf_with_size_limit(
    snapshot: &Snapshot,
    numbers: &[usize],
    fonts: &Fonts,
    cancel: &AtomicBool,
    max_bytes: Option<usize>,
) -> Result<Vec<u8>> {
    snapshot.settings.validate()?;
    let pf: Vec<Font> = fonts
        .0
        .iter()
        .map(|f| Font::new(f.bytes.into(), 0).ok_or("PDF font rejected".to_string()))
        .collect::<Result<_>>()?;
    let mut doc = Document::new();
    for n in numbers {
        check(cancel)?;
        if *n == 0 || *n > snapshot.pages {
            return Err("Page outside snapshot".into());
        }
        let p = read_page(snapshot, *n)?;
        let ps = PageSettings::from_wh(p.width, p.height)
            .ok_or("Invalid page size")?
            .with_page_label(PageLabel::new(None, Some(n.to_string()), None));
        let mut page = doc.start_page_with(ps);
        let mut surface = page.surface();
        for placed in &p.text {
            let sh = &placed.shape;
            let font = sh.font;
            if sh.font_digest != fonts.0[font].hash {
                return Err("Snapshot font mismatch".into());
            }
            let mut clusters: Vec<usize> = sh.glyphs.iter().map(|g| g.cluster as usize).collect();
            clusters.push(sh.text.len());
            clusters.sort();
            clusters.dedup();
            let mut runs: Vec<(usize, Vec<KrillaGlyph>)> = Vec::new();
            for g in &sh.glyphs {
                let start = g.cluster as usize;
                let end = *clusters
                    .iter()
                    .find(|x| **x > start)
                    .unwrap_or(&sh.text.len());
                let kg = KrillaGlyph::new(
                    GlyphId::new(g.gid as u32),
                    0.,
                    g.x / sh.size,
                    -g.y / sh.size,
                    0.,
                    start..end,
                    None,
                );
                if let Some((f, gs)) = runs.last_mut() {
                    if *f == g.font {
                        gs.push(kg);
                        continue;
                    }
                }
                runs.push((g.font, vec![kg]));
            }
            surface.push_transform(&Transform::from_row(
                placed.scale_x,
                0.,
                0.,
                1.,
                placed.x,
                placed.baseline,
            ));
            for (font, gs) in runs {
                surface.draw_glyphs(
                    Point::from_xy(0., 0.),
                    &gs,
                    pf[font].clone(),
                    &sh.text,
                    sh.size,
                    false,
                );
            }
            surface.pop();
        }
        surface.finish();
        page.finish();
    }
    check(cancel)?;
    let result = match max_bytes {
        Some(limit) => doc.finish_with_max_size(limit),
        None => doc.finish(),
    };
    result.map_err(|e| format!("PDF serialization: {e:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::OnceLock;

    fn fonts() -> &'static Fonts {
        static FONTS: OnceLock<Fonts> = OnceLock::new();
        FONTS.get_or_init(|| Fonts::load().unwrap())
    }

    #[test]
    fn arabic_source_fallback_shapes_rtl_and_exports_to_pdf() {
        const ARABIC: &str = "محمد";
        let f = fonts();
        let face = &f.0[7].face;
        assert!(
            face.glyph_index('م').is_some(),
            "Noto Naskh fallback covers U+0645"
        );

        let ltr_request = f.shape(ARABIC, DEFAULT_HEBREW_FONT, 18., false).unwrap();
        let rtl_request = f.shape(ARABIC, DEFAULT_HEBREW_FONT, 18., true).unwrap();
        assert!(!ltr_request.glyphs.is_empty());
        assert!(ltr_request.glyphs.iter().all(|glyph| glyph.font == 7));
        let signature = |shape: &Shape| {
            shape
                .glyphs
                .iter()
                .map(|glyph| (glyph.font, glyph.gid, glyph.x.to_bits(), glyph.cluster))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            signature(&ltr_request),
            signature(&rtl_request),
            "Arabic retains RTL shaping inside a left-to-right source run"
        );

        let mut joined: Vec<_> = ltr_request.glyphs.iter().map(|glyph| glyph.gid).collect();
        let mut isolated: Vec<_> = ARABIC
            .chars()
            .flat_map(|character| {
                f.shape(&character.to_string(), DEFAULT_HEBREW_FONT, 18., false)
                    .unwrap()
                    .glyphs
                    .into_iter()
                    .map(|glyph| glyph.gid)
                    .collect::<Vec<_>>()
            })
            .collect();
        joined.sort_unstable();
        isolated.sort_unstable();
        assert_ne!(joined, isolated, "Arabic joining substitutions are applied across the word");

        let root = std::env::temp_dir().join(format!(
            "reader-print-arabic-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let settings = Settings::default();
        let page = Page {
            number: 1,
            width: 612.,
            height: 792.,
            left: 36.,
            right: 36.,
            size: 18.,
            title: "Arabic source test".into(),
            text: vec![Placed {
                shape: ltr_request,
                x: 36.,
                baseline: 100.,
                scale_x: 1.,
                color: [0., 0., 0., 1.],
            }],
        };
        write_page(&root, &page).unwrap();
        let snapshot = Snapshot {
            settings,
            pages: 1,
            verses: 1,
            directory: root.clone(),
            notices: vec![],
        };
        assert!(pdf_with_size_limit(
            &snapshot,
            &[1],
            f,
            &AtomicBool::new(false),
            Some(1)
        )
        .is_err());
        let bytes = pdf(&snapshot, &[1], f, &AtomicBool::new(false)).unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
        assert!(bytes.len() > 1024, "PDF contains the shaped Arabic source glyphs");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn track_sizes_scale_with_page_overrides_and_default_legacy_settings() {
        let settings = Settings {
            track_sizes: Some([12., 20., 30.]),
            overrides: [(2, 36.)].into_iter().collect(),
            ..Settings::default()
        };
        assert_eq!(settings.track_sizes_at(settings.layout(1).size), [12., 20., 30.]);
        assert_eq!(settings.track_sizes_at(settings.layout(2).size), [24., 40., 48.]);

        let legacy: Settings = serde_json::from_str(r#"{"size":18.0}"#).unwrap();
        assert_eq!(legacy.track_sizes, None);
        assert_eq!(legacy.track_sizes_at(36.), [36.; 3]);
        assert!(Settings {
            track_sizes: Some([12., 7., 24.]),
            ..Settings::default()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn settings_reject_invalid_paper_margins_columns_and_overrides() {
        let invalid = [
            Settings {
                size: 49.,
                ..Default::default()
            },
            Settings {
                width: f32::NAN,
                ..Default::default()
            },
            Settings {
                top: 700.,
                bottom: 100.,
                ..Default::default()
            },
            Settings {
                columns: [false; 3],
                ..Default::default()
            },
            Settings {
                overrides: BTreeMap::from([(0, 12.)]),
                ..Default::default()
            },
            Settings {
                overrides: BTreeMap::from([(1, 7.)]),
                ..Default::default()
            },
        ];
        for settings in invalid {
            assert!(settings.validate().is_err());
        }
        assert!(Settings::default().validate().is_ok());
        let invalid_snapshot = Snapshot {
            settings: Settings {
                size: 49.,
                ..Default::default()
            },
            pages: 1,
            verses: 1,
            directory: PathBuf::new(),
            notices: vec![],
        };
        assert!(pdf(&invalid_snapshot, &[1], fonts(), &AtomicBool::new(false)).is_err());
    }

    #[test]
    fn transliteration_compression_is_separate_from_english_and_legacy_json() {
        let old_settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(old_settings.transliteration_compression_limit, None);
        assert_eq!(old_settings.compression_limit, Some(35));
        assert_eq!(Settings::default().transliteration_compression_limit, Some(0));

        let settings_for = |limit| Settings {
            width: 144.,
            height: 144.,
            size: 18.,
            top: 0.,
            bottom: 0.,
            inside: 0.,
            outside: 0.,
            columns: [true, true, false],
            transliteration_compression_limit: limit,
            ..Default::default()
        };
        let plan = |limit| {
            let settings = settings_for(limit);
            let config = settings.layout(1);
            let units = [layout::Unit {
                hebrew: "בְּרֵאשִׁית".into(),
                latin: "antidisestablishmentarianism".into(),
            }];
            let rows = layout::plan(
                &units,
                None,
                fonts(),
                config,
                &AtomicBool::new(false),
                &settings,
                None,
            )
            .unwrap()
            .0;
            (rows, config.column())
        };

        let (unlimited, width) = plan(None);
        let first_unlimited = &unlimited[0].text;
        let hebrew_unlimited = &first_unlimited[0];
        let latin_unlimited = &first_unlimited[1];
        assert_eq!(hebrew_unlimited.shape.text, "בְּרֵאשִׁית");
        assert_eq!(hebrew_unlimited.scale_x, 1.);
        assert!(latin_unlimited.scale_x < 1.);
        assert_eq!(latin_unlimited.shape.text, "antidisestablishmentarianism");
        assert_eq!(unlimited.len(), 1, "unlimited compression fits the word on one row");

        let (none, none_width) = plan(Some(0));
        assert_eq!(width, none_width);
        assert!(none.len() > 1, "zero compression wraps an overwide word");
        assert_eq!(none[0].text[0].shape.text, hebrew_unlimited.shape.text);
        assert_eq!(none[0].text[0].scale_x, hebrew_unlimited.scale_x);
        let latin_fragments: Vec<_> = none
            .iter()
            .flat_map(|row| row.text.iter())
            .filter(|placed| placed.shape.text.chars().any(|ch| ch.is_ascii_alphabetic()))
            .collect();
        assert!(latin_fragments.len() > 1);
        assert!(latin_fragments.iter().all(|placed| {
            placed.scale_x == 1. && placed.shape.width() <= width + 0.01
        }));

        let (limited, limited_width) = plan(Some(35));
        assert_eq!(width, limited_width);
        let hebrew_limited = &limited[0].text[0];
        assert_eq!(hebrew_limited.shape.text, hebrew_unlimited.shape.text);
        assert_eq!(hebrew_limited.scale_x, hebrew_unlimited.scale_x);
        assert!(limited.iter().flat_map(|row| &row.text).all(|placed| {
            placed.shape.text.chars().all(|ch| !ch.is_ascii_alphabetic())
                || placed.scale_x >= 0.65
        }));
        assert!(limited.iter().flat_map(|row| &row.text).all(|placed| {
            !placed.shape.text.chars().any(|ch| ch.is_ascii_alphabetic())
                || placed.shape.width() * placed.scale_x <= width + 0.01
        }));
    }

    #[test]
    fn transliteration_limit_can_fit_more_words_without_compressing_hebrew() {
        let settings_for = |limit| Settings {
            width: 144.,
            height: 144.,
            size: 14.,
            top: 0.,
            bottom: 0.,
            inside: 0.,
            outside: 0.,
            columns: [true, true, false],
            transliteration_compression_limit: limit,
            ..Default::default()
        };
        let settings = settings_for(Some(0));
        let config = settings.layout(1);
        let width = config.column();
        let latin = fonts()
            .shape("bereshit shalom", config.font(), config.size, false)
            .unwrap();
        let latin_width = latin.width().max(latin.advance).max(0.01);
        let required_scale = (width / latin_width).min(1.);
        assert!(required_scale < 1. && required_scale >= 0.35);
        let limit = ((1. - required_scale) * 100.).ceil() as u8;
        let hebrew = fonts()
            .shape("א ב", config.hebrew_font, config.size, true)
            .unwrap();
        assert!(hebrew.width().max(hebrew.advance) <= width);

        let units = [
            layout::Unit {
                hebrew: "א ".into(),
                latin: "bereshit ".into(),
            },
            layout::Unit {
                hebrew: "ב".into(),
                latin: "shalom".into(),
            },
        ];
        let plan = |limit| {
            let settings = settings_for(limit);
            layout::plan(
                &units,
                None,
                fonts(),
                settings.layout(1),
                &AtomicBool::new(false),
                &settings,
                None,
            )
            .unwrap()
            .0
        };
        let natural = plan(Some(0));
        let limited = plan(Some(limit));
        assert!(natural.len() > limited.len());
        assert_eq!(limited.len(), 1);
        let hebrew_line = &limited[0].text[0];
        assert_eq!(hebrew_line.shape.text, "א ב");
        assert_eq!(hebrew_line.scale_x, 1.);
        assert!(hebrew_line.shape.width() <= width);
        let latin_line = &limited[0].text[1];
        assert_eq!(latin_line.shape.text, "bereshit shalom");
        assert!(latin_line.scale_x >= required_scale);
        assert!(latin_line.shape.width() * latin_line.scale_x <= width + 0.01);
    }

    #[test]
    fn paired_transliteration_continuations_survive_page_breaks_and_size_overrides() {
        let latin = "abcdefghijklmnopqrst".repeat(60);
        let verse = Verse {
            reference: "Test 1:1".into(),
            hebrew: "א".into(),
            h_words: vec!["א".into()],
            l_display: vec![latin.clone()],
            l_plain: vec![latin.clone()],
            vowel_eligibility: Some('1'),
            ..Verse::default()
        };
        let source = std::env::temp_dir().join(format!("reader-print-wrap-{}.json", std::process::id()));
        let root = std::env::temp_dir().join(format!("reader-print-wrap-pages-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::write(&source, serde_json::to_vec(&[verse]).unwrap()).unwrap();
        let settings = Settings {
            width: 200.,
            height: 144.,
            size: 8.,
            top: 0.,
            bottom: 0.,
            inside: 0.,
            outside: 0.,
            columns: [true, true, false],
            overrides: BTreeMap::from([(2, 12.)]),
            transliteration_compression_limit: Some(0),
            ..Default::default()
        };
        let snapshot = paginate(
            std::slice::from_ref(&source),
            settings,
            &root,
            fonts(),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(snapshot.pages > 2);
        let rendered = (1..=snapshot.pages)
            .flat_map(|number| read_page(&snapshot, number).unwrap().text)
            .filter(|placed| {
                !placed.shape.text.is_empty()
                    && placed.shape.text.chars().all(|ch| ch.is_ascii_alphabetic())
            })
            .map(|placed| placed.shape.text)
            .collect::<String>();
        assert_eq!(rendered, latin);
        let _ = fs::remove_file(source);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn independent_transliteration_honors_compression_and_long_word_policy() {
        let latin = "abcdefghijklmnopqrst".repeat(24);
        let verse = Verse {
            library_source: true,
            reference: "Test 1:1".into(),
            plain: latin.clone(),
            display: latin.clone(),
            vowel_eligibility: Some('1'),
            ..Verse::default()
        };
        let source = std::env::temp_dir().join(format!("reader-print-solo-{}.json", std::process::id()));
        let root = std::env::temp_dir().join(format!("reader-print-solo-pages-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::write(&source, serde_json::to_vec(&[verse]).unwrap()).unwrap();
        let render = |limit, suffix: &str| {
            let settings = Settings {
                width: 200.,
                height: 144.,
                size: 8.,
                top: 0.,
                bottom: 0.,
                inside: 0.,
                outside: 0.,
                columns: [false, true, false],
                transliteration_compression_limit: limit,
                ..Default::default()
            };
            let snapshot = paginate(
                std::slice::from_ref(&source),
                settings,
                &root.join(suffix),
                fonts(),
                &AtomicBool::new(false),
            )
            .unwrap();
            (1..=snapshot.pages)
                .flat_map(|number| read_page(&snapshot, number).unwrap().text)
                .filter(|placed| {
                    !placed.shape.text.is_empty()
                        && placed.shape.text.chars().all(|ch| ch.is_ascii_alphabetic())
                })
                .collect::<Vec<_>>()
        };
        let natural = render(Some(0), "natural");
        assert!(natural.iter().all(|placed| placed.scale_x == 1.));
        assert_eq!(natural.iter().map(|placed| placed.shape.text.as_str()).collect::<String>(), latin);

        let limited = render(Some(35), "limited");
        assert!(limited.iter().all(|placed| placed.scale_x >= 0.65));
        assert!(limited.iter().map(|placed| placed.shape.text.len()).max().unwrap()
            > natural.iter().map(|placed| placed.shape.text.len()).max().unwrap());
        assert_eq!(limited.iter().map(|placed| placed.shape.text.as_str()).collect::<String>(), latin);

        let unlimited = render(None, "unlimited");
        assert_eq!(unlimited.len(), 1, "an overwide solo word fits one line when unlimited");
        assert!(unlimited[0].scale_x < 0.35);
        assert_eq!(unlimited[0].shape.text, latin);
        let _ = fs::remove_file(source);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn source_footnotes_are_grouped_at_the_bottom_after_page_verse_text() {
        let (first_text, first_bold, notes) = crate::footnotes::parse(
            "First verse<sup>EN01</sup><i class=\"footnote\">Commentary details that should remain at the bottom of the printed page, after the later verse text.</i>",
        )
        .unwrap();
        let verses = [
            Verse {
                reference: "Test 1:1".into(),
                english: Some(first_text),
                bold: [vec![], vec![], first_bold],
                footnotes: [vec![], vec![], notes],
                ..Verse::default()
            },
            Verse {
                reference: "Test 1:2".into(),
                english: Some("Second verse body follows the first note source.".into()),
                ..Verse::default()
            },
        ];
        let source = std::env::temp_dir().join(format!(
            "reader-print-bottom-footnote-{}.json",
            std::process::id()
        ));
        let root = std::env::temp_dir().join(format!(
            "reader-print-bottom-footnote-pages-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::write(&source, serde_json::to_vec(&verses).unwrap()).unwrap();
        let settings = Settings {
            width: 240.,
            height: 260.,
            top: 8.,
            bottom: 10.,
            inside: 12.,
            outside: 12.,
            size: 10.,
            columns: [false, false, true],
            ..Settings::default()
        };
        let snapshot = paginate(
            std::slice::from_ref(&source),
            settings.clone(),
            &root,
            fonts(),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(snapshot.pages, 1, "the fixture should fit on one page");
        let page = read_page(&snapshot, 1).unwrap();
        let body_baseline = page
            .text
            .iter()
            .filter(|placed| placed.shape.size >= settings.size)
            .map(|placed| placed.baseline)
            .fold(f32::NEG_INFINITY, f32::max);
        let notes = page
            .text
            .iter()
            .filter(|placed| placed.shape.size < settings.size * 0.9 && placed.shape.size > 6.)
            .filter(|placed| placed.shape.text.chars().any(char::is_alphabetic))
            .collect::<Vec<_>>();
        assert!(notes.len() >= 2, "the long commentary should wrap across lines");
        assert!(
            notes.iter().all(|placed| placed.baseline > body_baseline),
            "commentary lines belong below all verse text on the page"
        );
        assert!(
            notes
                .iter()
                .all(|placed| placed.baseline <= page.height - settings.bottom - 12.),
            "commentary stays above the required page-label footer"
        );
        assert!(notes.iter().any(|placed| placed.shape.text.contains("Commentary")));

        let _ = fs::remove_file(source);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn source_footnotes_stay_below_body_on_every_page_after_page_breaks() {
        let mut verses = Vec::new();
        for number in 1..=18 {
            let html = format!(
                "Body verse {number} remains readable above its commentary.<sup>EN{number:02}</sup><i class=\"footnote\">Commentary-{number:02}.</i>"
            );
            let (english, bold, footnotes) = crate::footnotes::parse(&html).unwrap();
            verses.push(Verse {
                reference: format!("Test 1:{number}"),
                english: Some(english),
                bold: [vec![], vec![], bold],
                footnotes: [vec![], vec![], footnotes],
                ..Verse::default()
            });
        }
        let source = std::env::temp_dir().join(format!(
            "reader-print-bottom-footnote-pages-source-{}.json",
            std::process::id()
        ));
        let root = std::env::temp_dir().join(format!(
            "reader-print-bottom-footnote-pages-multi-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::write(&source, serde_json::to_vec(&verses).unwrap()).unwrap();
        let settings = Settings {
            width: 240.,
            height: 220.,
            top: 8.,
            bottom: 10.,
            inside: 12.,
            outside: 12.,
            size: 12.,
            columns: [false, false, true],
            ..Settings::default()
        };
        let snapshot = paginate(
            std::slice::from_ref(&source),
            settings.clone(),
            &root,
            fonts(),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(snapshot.pages > 1, "the fixture must force page breaks");

        for number in 1..=snapshot.pages {
            let page = read_page(&snapshot, number).unwrap();
            let body = page
                .text
                .iter()
                .enumerate()
                .filter(|(_, placed)| placed.shape.size >= settings.size)
                .collect::<Vec<_>>();
            let notes = page
                .text
                .iter()
                .enumerate()
                .filter(|(_, placed)| placed.shape.text.contains("Commentary-"))
                .collect::<Vec<_>>();
            assert!(!body.is_empty(), "page {number} should contain verse text");
            assert!(!notes.is_empty(), "page {number} should contain commentary");
            let last_body_index = body.last().unwrap().0;
            let last_body_baseline = body
                .iter()
                .map(|(_, placed)| placed.baseline)
                .fold(f32::NEG_INFINITY, f32::max);
            for (note_index, note) in &notes {
                assert!(
                    *note_index > last_body_index,
                    "page {number} has verse text after its commentary"
                );
                assert!(
                    note.baseline > last_body_baseline,
                    "page {number} commentary must be below all verse text"
                );
                assert!(
                    note.baseline >= page.height * 0.6,
                    "page {number} commentary must be in the footer zone"
                );
                assert!(
                    note.baseline <= page.height - settings.bottom - 12.,
                    "page {number} commentary must stay above page labels"
                );
            }
        }

        let _ = fs::remove_file(source);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn exported_pages_contain_source_footnote_bodies() {
        let (hebrew, bold, h_notes) = crate::footnotes::parse(
            "בְּרֵאשִׁית<sup>HC01</sup><i class=\"footnote\">Source footnote body.</i>",
        ).unwrap();
        let (english, e_bold, e_notes) = crate::footnotes::parse(
            "In the beginning<sup>EN02</sup><i class=\"footnote\">English footnote body.</i>",
        ).unwrap();
        let mut verse = Verse {
            reference: "Genesis 1:1".into(),
            hebrew,
            english: Some(english),
            vowel_eligibility: Some('0'),
            bold: [bold, vec![], e_bold],
            footnotes: [h_notes.clone(), vec![], e_notes],
            ..Verse::default()
        };
        crate::transliteration::clear_if_uneligible(&mut verse);
        let source = std::env::temp_dir().join(format!("reader-print-footnotes-{}.json", std::process::id()));
        let root = std::env::temp_dir().join(format!("reader-print-footnotes-pages-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::write(&source, serde_json::to_vec(&[verse]).unwrap()).unwrap();
        let cancel = AtomicBool::new(false);

        let snapshot = paginate(
            std::slice::from_ref(&source),
            Settings { columns: [true, false, true], ..Default::default() },
            &root.join("both"), fonts(), &cancel,
        ).unwrap();
        let page = read_page(&snapshot, 1).unwrap();
        let body_text = page.text.iter().map(|placed| placed.shape.text.as_str())
            .collect::<Vec<_>>().join(" ");
        assert!(body_text.contains("[HC01]"));
        assert!(body_text.contains("[EN02]"));
        assert!(body_text.contains("HC01: Source footnote body."));
        assert!(body_text.contains("EN02: English footnote body."));

        let snapshot = paginate(
            std::slice::from_ref(&source),
            Settings { columns: [false, true, false], ..Default::default() },
            &root.join("source-fallback"), fonts(), &cancel,
        ).unwrap();
        let page = read_page(&snapshot, 1).unwrap();
        let body_text = page.text.iter().map(|placed| placed.shape.text.as_str())
            .collect::<Vec<_>>().join(" ");
        assert!(body_text.contains("HC01: Source footnote body."));
        assert!(!body_text.contains("EN02: English footnote body."));

        let latin_only = Verse {
            // Authored whole phrases are provided by a verified library shard.
            library_source: true,
            reference: "Genesis 1:1".into(),
            hebrew: "בְּרֵאשִׁית[HC01]".into(),
            plain: "Bereshit".into(),
            display: "Bereshit".into(),
            vowel_eligibility: Some('1'),
            footnotes: [h_notes, vec![], vec![]],
            ..Verse::default()
        };
        fs::write(&source, serde_json::to_vec(&[latin_only]).unwrap()).unwrap();
        let snapshot = paginate(
            std::slice::from_ref(&source),
            Settings { columns: [false, true, false], ..Default::default() },
            &root.join("latin-source-note"), fonts(), &cancel,
        ).unwrap();
        let body_text = read_page(&snapshot, 1).unwrap().text.iter()
            .map(|placed| placed.shape.text.as_str()).collect::<Vec<_>>().join(" ");
        assert!(body_text.contains("Bereshit"));
        assert!(body_text.contains("HC01: Source footnote body."));

        let _ = fs::remove_file(source);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn authored_latin_without_word_map_is_preserved_and_print_whitespace_collapses() {
        let verse = Verse {
            library_source: true,
            reference: "Test 1:1".into(),
            hebrew: "בְּרֵאשִׁית".into(),
            plain: "Authored\nLatin".into(),
            display: "Authored\r\nLatin".into(),
            vowel_eligibility: Some('1'),
            ..Verse::default()
        };
        assert!(verse.h_words.is_empty());
        let source = std::env::temp_dir().join(format!("reader-print-author-{}.json", std::process::id()));
        let root = std::env::temp_dir().join(format!("reader-print-author-pages-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::write(&source, serde_json::to_vec(&[verse]).unwrap()).unwrap();
        let snapshot = paginate(
            std::slice::from_ref(&source),
            Settings { columns: [true, true, false], ..Default::default() },
            &root, fonts(), &AtomicBool::new(false),
        ).unwrap();
        let text = read_page(&snapshot, 1).unwrap().text.into_iter()
            .map(|placed| placed.shape.text).collect::<Vec<_>>().join(" ");
        assert!(text.contains("Authored Latin"), "{text}");
        assert!(!text.contains('\n') && !text.contains('\r'));
        let original: Vec<Verse> = serde_json::from_slice(&fs::read(&source).unwrap()).unwrap();
        assert_eq!(original[0].plain, "Authored\nLatin");
        assert_eq!(original[0].display, "Authored\r\nLatin");
        let _ = fs::remove_file(source);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn mixed_paragraph_without_transliteration_reclaims_print_width() {
        let paired = Verse {
            reference: "Test 1:1".into(),
            hebrew: "בְּרֵאשִׁית".into(),
            plain: "Bereshit".into(),
            display: "Bereshit".into(),
            h_words: vec!["בְּרֵאשִׁית".into()],
            l_plain: vec!["Bereshit".into()],
            l_display: vec!["Bereshit".into()],
            vowel_eligibility: Some('1'),
            ..Verse::default()
        };
        let unpaired = Verse {
            reference: "Test 1:2".into(),
            hebrew: "אֱמֶת ".repeat(24),
            vowel_eligibility: Some('0'),
            ..Verse::default()
        };
        let source = std::env::temp_dir().join(format!("reader-print-mixed-{}.json", std::process::id()));
        let root = std::env::temp_dir().join(format!("reader-print-mixed-pages-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::write(&source, serde_json::to_vec(&[paired, unpaired]).unwrap()).unwrap();
        let snapshot = paginate(
            std::slice::from_ref(&source),
            Settings { columns: [true, true, false], ..Default::default() },
            &root, fonts(), &AtomicBool::new(false),
        ).unwrap();
        let page = read_page(&snapshot, 1).unwrap();
        assert!(page.text.iter().any(|placed| {
            placed.shape.text.contains("אֱמֶת") && placed.shape.width() > 262.
        }), "unpaired Hebrew should use the full page text width");
        assert!(page.text.iter().all(|placed| !placed.shape.text.trim().is_empty()));
        let _ = fs::remove_file(source);
        let _ = fs::remove_dir_all(root);
    }
}
