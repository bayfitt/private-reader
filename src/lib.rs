#[cfg(any(target_os = "android", all(test, feature = "print-jni-proof", feature = "gpu", target_os = "linux")))]
mod android;
#[cfg(any(target_os = "android", all(test, feature = "print-jni-proof", feature = "gpu", target_os = "linux")))]
mod render_log;
pub mod appearance;
pub mod english;
#[cfg(any(feature = "gpu", target_os = "android"))]
pub mod gpu;
#[cfg(any(target_os = "android", all(test, feature = "gpu", target_os = "linux")))]
mod retained;
pub mod print;
pub mod library;
pub mod public_api;
pub mod reading;
pub mod vowel_eligibility;
mod transliteration;
mod shaping;
mod footnotes;
pub use footnotes::Footnote;
#[cfg(any(target_os = "android", feature = "print-jni-proof"))]
mod library_jni;
#[cfg(any(target_os = "android", feature = "print-jni-proof"))]
mod cache_format;
#[cfg(any(target_os = "android", feature = "print-jni-proof"))]
mod print_android;

use rustybuzz::Face;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use unicode_segmentation::UnicodeSegmentation;

pub const MAX_BODY: usize = 1_500_000;
pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub type Result<T> = std::result::Result<T, String>;
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Entry {
    pub book: String,
    pub edition: String,
    pub chapter: u32,
    pub file: String,
    pub sha256: String,
}
pub fn catalog() -> Vec<Entry> {
    let all: Vec<Entry> =
        serde_json::from_str(include_str!("../assets/chapters.json")).expect("compiled catalog");
    let mut first = HashMap::new();
    all.into_iter()
        .filter(|e| {
            let ed = first.entry(e.book.clone()).or_insert(e.edition.clone());
            *ed == e.edition
        })
        .collect()
}
pub fn entry(book: &str, chapter: u32) -> Result<Entry> {
    catalog()
        .into_iter()
        .find(|x| x.book == book && x.chapter == chapter)
        .ok_or("Unsupported chapter".into())
}
#[derive(Deserialize)]
struct Run {
    text: String,
    legacy_text: String,
    #[serde(default)]
    marks: Vec<String>,
    #[serde(default)]
    punctuation: bool,
    #[serde(default)]
    source_fallback: bool,
    #[serde(default)]
    section: Option<serde_json::Value>,
}
#[derive(Deserialize)]
struct English {
    edition: String,
    html: String,
}
#[derive(Deserialize)]
struct Record {
    #[serde(rename = "ref")]
    reference: String,
    source_html: String,
    raw: String,
    status: String,
    #[serde(default)]
    plain: String,
    #[serde(default)]
    plain_sha256: String,
    #[serde(default)]
    marked: String,
    #[serde(default)]
    runs: Vec<Run>,
    #[serde(default)]
    transferred_marks: usize,
    #[serde(default)]
    all_reading_signs_preserved: bool,
    #[serde(default)]
    english: Option<English>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Verse {
    #[serde(default)]
    pub library_source: bool,
    pub reference: String,
    pub hebrew: String,
    pub plain: String,
    pub display: String,
    pub english: Option<String>,
    pub english_edition: Option<String>,
    pub h_words: Vec<String>,
    pub section_label: Option<String>,
    pub l_plain: Vec<String>,
    pub l_display: Vec<String>,
    pub unavailable: Option<String>,
    /// Persisted, source-specific vowel eligibility (`vowels_v1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vowel_eligibility: Option<char>,
    #[serde(default, skip_serializing_if = "no_emphasis")]
    pub bold: [Vec<std::ops::Range<usize>>; 3],
    #[serde(skip)]
    pub embedded_notes: Vec<String>,
    #[serde(default, skip_serializing_if = "footnotes::empty")]
    pub footnotes: [Vec<footnotes::Footnote>; 3],
}
#[derive(Clone)]
pub struct Chapter {
    pub entry: Entry,
    pub verses: Vec<Verse>,
    pub body_sha256: String,
}

pub fn project_transliteration(hebrew: &str) -> Option<(String, String)> {
    project_with_marker(hebrew.to_owned(), vowel_eligibility::head_vowel_eligibility(hebrew).marker())
}

/// Generate the same plain and marked readings as the screen using the
/// verified segment's persisted eligibility. Do not count vowels a second time.
pub fn project_source_with_marker(raw: &str, marker: char) -> Result<Option<(String, String)>> {
    if marker != '1' {
        return Ok(None);
    }
    let (hebrew, _, _) = footnotes::parse(raw)?;
    Ok(project_with_marker(hebrew, marker))
}

fn project_with_marker(hebrew: String, marker: char) -> Option<(String, String)> {
    let mut verse = Verse {
        hebrew,
        vowel_eligibility: Some(marker),
        ..Verse::default()
    };
    transliteration::fill(&mut verse);
    (!verse.plain.is_empty()).then_some((verse.plain, verse.display))
}

/// Return the persisted `vowels_v1` marker for one source segment.
///
/// The caller must supply the complete source segment for a `(ref, edition)`
/// after aggregating all of its chunks. Source markup and footnote bodies are
/// parsed away before the shared, algorithm-independent eligibility rule runs.
pub fn vowel_marker_for_source(raw: &str) -> Result<char> {
    let (hebrew, _, _) = footnotes::parse(raw)?;
    Ok(vowel_eligibility::head_vowel_eligibility(&hebrew).marker())
}

/// Return the full-source vowel coverage for one source segment after stripping
/// markup and footnote bodies. The caller must aggregate all chunks first.
pub fn vowel_coverage_for_source(raw: &str) -> Result<(u32, u32)> {
    let (hebrew, _, _) = footnotes::parse(raw)?;
    Ok(vowel_eligibility::vowel_coverage_for_hebrew(&hebrew))
}

fn no_emphasis(columns: &[Vec<std::ops::Range<usize>>; 3]) -> bool {
    columns.iter().all(Vec::is_empty)
}

pub fn html_text(s: &str) -> Result<String> {
    formatted_text(s).map(|(text, _)| text)
}

pub(crate) fn formatted_text(s: &str) -> Result<(String, Vec<std::ops::Range<usize>>)> {
    let (text, bold, _) = formatted_markup(s, 0)?;
    Ok((text, bold))
}

type Markup = (String, Vec<std::ops::Range<usize>>, Vec<std::ops::Range<usize>>);

pub(crate) fn formatted_markup(s: &str, note_count: usize) -> Result<Markup> {
    let mut text = String::new();
    let mut bold: Vec<std::ops::Range<usize>> = Vec::new();
    let mut pending_space = false;
    let mut weight: usize = 0;
    let mut notes = vec![0..0; note_count];
    let mut marker: Option<usize> = None;
    let mut tail = s;
    loop {
        let (body, tag) = tail.split_once('<').map_or((tail, None), |(body, rest)| (body, Some(rest)));
        for ch in html_escape::decode_html_entities(body).chars() {
            if ch.is_whitespace() {
                pending_space = !text.is_empty();
                continue;
            }
            if std::mem::take(&mut pending_space) {
                text.push(' ');
            }
            let start = text.len();
            text.push(ch);
            if let Some(marker) = marker {
                let at = &mut notes[marker];
                if at.start == at.end { at.start = start; }
                at.end = text.len();
            }
            if weight > 0 {
                if let Some(last) = bold.last_mut().filter(|last| last.end == start || last.end + 1 == start && text.as_bytes()[last.end] == b' ') {
                    last.end = text.len();
                } else {
                    bold.push(start..text.len());
                }
            }
        }
        let Some(tag) = tag else { return Ok((text, bold, notes)); };
        let (tag, remainder) = tag.split_once('>').filter(|(tag, _)| !tag.contains('<'))
            .ok_or("Malformed source markup")?;
        tail = remainder;
        let tag = tag.trim();
        let name = tag.trim_start_matches('/').split_whitespace().next().unwrap_or("")
            .trim_end_matches('/').to_ascii_lowercase();
        match name.as_str() {
            "script" | "style" | "iframe" | "object" => return Err("Unsupported source markup".into()),
            "br" => pending_space = !text.is_empty(),
            "b" | "strong" if tag.starts_with('/') => weight = weight.saturating_sub(1),
            "b" | "strong" if !tag.ends_with('/') => weight += 1,
            "reader-note" if tag.starts_with('/') => marker = None,
            "reader-note" => {
                marker = tag.split_whitespace().nth(1).and_then(|n|n.parse::<usize>().ok()).filter(|n| *n < note_count);
            }
            _ => (),
        }
    }
}
pub fn parse_chapter(bytes: &[u8], e: Entry) -> Result<Chapter> {
    if bytes.is_empty() || bytes.len() > MAX_BODY {
        return Err("Chapter response size rejected".into());
    }
    let actual = digest(bytes);
    if actual != e.sha256 {
        return Err("Chapter digest mismatch; no text accepted".into());
    }
    let data: BTreeMap<String, Record> =
        serde_json::from_slice(bytes).map_err(|_| "Invalid chapter JSON")?;
    if data.is_empty() || data.len() > 300 {
        return Err("Invalid chapter verse count".into());
    }
    let variants: HashMap<String, String> =
        serde_json::from_str(include_str!("../assets/variants.json")).unwrap();
    let prefix = format!("{} {}:", e.book, e.chapter);
    let mut numbered = Vec::new();
    for (key, row) in data {
        if key != row.reference || !key.starts_with(&prefix) {
            return Err("Chapter reference mismatch".into());
        }
        let n: u32 = key[prefix.len()..]
            .parse()
            .map_err(|_| "Invalid verse number")?;
        if n == 0 {
            return Err("Invalid verse number".into());
        }
        if digest(row.source_html.as_bytes()) != row.raw {
            return Err("Hebrew source digest mismatch".into());
        }
        let (hebrew, hebrew_bold, hebrew_notes) = footnotes::parse(&row.source_html)?;
        let legacy_marker = vowel_eligibility::legacy_eligibility(&hebrew).marker();
        let mut v = Verse {
            library_source: false,
            reference: key,
            hebrew,
            plain: row.plain.clone(),
            display: String::new(),
            english: None,
            english_edition: None,
            h_words: Vec::new(),
            section_label: None,
            l_plain: Vec::new(),
            l_display: Vec::new(),
            unavailable: None,
            vowel_eligibility: Some(legacy_marker),
            bold: [hebrew_bold, vec![], vec![]],
            embedded_notes: vec![],
            footnotes: [hebrew_notes, vec![], vec![]],
        };
        if let Some(en) = row.english {
            if en.edition == "The Holy Scriptures: A New Translation (JPS 1917)" {
                let (t, bold, notes) = footnotes::parse(&en.html)?;
                if !t.is_empty() {
                    v.english = Some(t);
                    v.bold[2] = bold;
                    v.footnotes[2] = notes;
                    v.english_edition = Some(en.edition)
                }
            }
        }
        if row.status != "mapped" {
            v.unavailable = Some("Verified source-word pairing unavailable".into());
            transliteration::fill(&mut v);
            transliteration::clear_if_uneligible(&mut v);
            numbered.push((n, v));
            continue;
        }
        if digest(row.plain.as_bytes()) != row.plain_sha256 || !row.all_reading_signs_preserved {
            return Err("Transliteration source check failed".into());
        }
        let mut legacy = String::new();
        let mut marked = String::new();
        let mut marks = 0;
        let mut plain_token = String::new();
        let mut shown_token = String::new();
        let mut shown_all = String::new();
        for r in row.runs {
            if r.source_fallback || r.section.is_some() {
                return Err("Unsupported transliteration source run".into());
            }
            if !r.marks.iter().all(|m| {
                m.chars().count() == 1
                    && m.chars()
                        .all(|c| ('\u{0591}'..='\u{05af}').contains(&c) || c == '\u{05bd}')
            }) {
                return Err("Invalid cantillation mark".into());
            }
            legacy.push_str(&r.legacy_text);
            let semantic = format!("{}{}", r.text, r.marks.join(""));
            marked.push_str(&semantic);
            marks += r.marks.len();
            let shown = variants.get(&semantic).cloned().unwrap_or(semantic);
            shown_all.push_str(&shown);
            if !r.punctuation
                && !r.legacy_text.is_empty()
                && r.legacy_text.chars().all(char::is_whitespace)
            {
                if !plain_token.is_empty() {
                    v.l_plain.push(std::mem::take(&mut plain_token));
                    v.l_display.push(std::mem::take(&mut shown_token));
                }
            } else {
                plain_token.push_str(&r.legacy_text);
                shown_token.push_str(&shown)
            }
        }
        if !plain_token.is_empty() {
            v.l_plain.push(plain_token);
            v.l_display.push(shown_token)
        }
        if legacy != row.plain || marked != row.marked || marks != row.transferred_marks {
            return Err("Transliteration run reconstruction failed".into());
        }
        v.display = shown_all;
        v.h_words = v.hebrew.split_whitespace().map(str::to_owned).collect();
        // Only explicit trailing Masoretic paragraph labels are paratext.
        // Retain the original complete source for copying; never pair a label
        // with an invented transliteration token.
        let mut labels = Vec::new();
        while v
            .h_words
            .last()
            .map(|w| w == "{פ}" || w == "{ס}")
            .unwrap_or(false)
        {
            let label = v.h_words.pop().unwrap();
            labels.push(label.trim_matches(|c| c == '{' || c == '}').to_owned());
        }
        if !labels.is_empty() {
            labels.reverse();
            v.section_label = Some(labels.join(" "));
        }
        if v.h_words.is_empty()
            || v.h_words.len() != v.l_plain.len()
            || v.l_plain.iter().any(|s| s.trim().is_empty())
        {
            v.l_plain.clear();
            v.l_display.clear();
            transliteration::fill(&mut v);
        }
        transliteration::clear_if_uneligible(&mut v);
        numbered.push((n, v));
    }
    numbered.sort_by_key(|x| x.0);
    for (i, (n, _)) in numbered.iter().enumerate() {
        if *n != i as u32 + 1 {
            return Err("Non-contiguous chapter rejected".into());
        }
    }
    Ok(Chapter {
        entry: e,
        verses: numbered.into_iter().map(|x| x.1).collect(),
        body_sha256: actual,
    })
}

pub struct LoadedFont {
    pub id: &'static str,
    pub hash: String,
    pub bytes: &'static [u8],
    face: Face<'static>,
    runs: shaping::RunCache,
    raster: std::sync::OnceLock<Result<fontdue::Font>>,
}
impl LoadedFont {
    pub fn raster(&self) -> Result<&fontdue::Font> {
        self.raster
            .get_or_init(|| {
                fontdue::Font::from_bytes(self.bytes, fontdue::FontSettings::default())
                    .map_err(|_| "Invalid raster font".into())
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}
/// Stock Ezra SIL SR (SILEOTSR.ttf). Shared by Android and both PDF styles.
pub const DEFAULT_HEBREW_FONT: usize = 6;

fn is_arabic_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0600..=0x06FF
            | 0x0750..=0x077F
            | 0x0870..=0x089F
            | 0x08A0..=0x08FF
            | 0xFB50..=0xFDFF
            | 0xFE70..=0xFEFF
            | 0x1EE00..=0x1EEFF
    )
}

pub struct Fonts(pub Vec<LoadedFont>);
impl Fonts {
    pub fn load() -> Result<Self> {
        let pins: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../assets/fonts.json")).unwrap();
        let data: [(&str, &[u8]); 18] = [
            ("hebrew", include_bytes!("../assets/fonts/hebrew.ttf")),
            ("regular", include_bytes!("../assets/fonts/regular.ttf")),
            (
                "trope-sans",
                include_bytes!("../assets/fonts/trope-sans.ttf"),
            ),
            (
                "trope-serif",
                include_bytes!("../assets/fonts/trope-serif.ttf"),
            ),
            // Keep both legacy regular Ezra SIL slots stable for saved layouts.
            ("hebrew-serif", include_bytes!("../assets/fonts/hebrew.ttf")),
            (
                "latin-serif",
                include_bytes!("../assets/fonts/latin-serif.ttf"),
            ),
            ("ezra-sil-sr", include_bytes!("../assets/fonts/ezra-sil-sr.ttf")),
            ("source-fallback-0", include_bytes!("../assets/fonts/source-fallback-0.ttf")),
            ("source-fallback-1", include_bytes!("../assets/fonts/source-fallback-1.ttf")),
            ("source-fallback-2", include_bytes!("../assets/fonts/source-fallback-2.ttf")),
            ("source-fallback-3", include_bytes!("../assets/fonts/source-fallback-3.ttf")),
            ("source-fallback-4", include_bytes!("../assets/fonts/source-fallback-4.ttf")),
            ("source-fallback-5", include_bytes!("../assets/fonts/source-fallback-5.ttf")),
            ("source-fallback-6", include_bytes!("../assets/fonts/source-fallback-6.ttf")),
            ("source-fallback-7", include_bytes!("../assets/fonts/source-fallback-7.ttf")),
            ("source-fallback-8", include_bytes!("../assets/fonts/source-fallback-8.ttf")),
            ("source-fallback-9", include_bytes!("../assets/fonts/source-fallback-9.ttf")),
            ("source-fallback-10", include_bytes!("../assets/fonts/source-fallback-10.ttf")),
        ];
        let mut fonts = Vec::new();
        for (id, bytes) in data {
            let hash = digest(bytes);
            if !pins.iter().any(|p| p["id"] == id && p["sha256"] == hash) {
                return Err("Compiled font digest mismatch".into());
            }
            let face = Face::from_slice(bytes, 0).ok_or("Invalid shaping font")?;
            fonts.push(LoadedFont {
                id,
                hash,
                bytes,
                face,
                runs: shaping::RunCache::default(),
                raster: std::sync::OnceLock::new(),
            });
        }
        Ok(Self(fonts))
    }
    pub fn shape(&self, text: &str, font: usize, size: f32, rtl: bool) -> Result<Shape> {
        if matches!(font,2|3) && !rtl && text.chars().any(transliteration::is_trope) {
            return transliteration::shape_marks(self,text,font,size);
        }
        match self.shape_single(text, font, size, rtl) {
            Ok(s) => return Ok(s),
            Err(e) if !e.starts_with("A source glyph") => return Err(e),
            _ => {}
        }
        // Preserve exact trope font bytes. Source Hebrew punctuation/paratext
        // absent from a trope face uses a pinned Hebrew face, never tofu or loss.
        let primary = &self.0[font].face;
        let mut spans: Vec<(usize, String, usize)> = Vec::new();
        for (at, ch) in text.char_indices() {
            let id = if primary.glyph_index(ch).is_some() {
                font
            } else {
                let classic_fallbacks = [
                    DEFAULT_HEBREW_FONT,
                    if matches!(font, 3 | 4 | 5) { 4 } else { 0 },
                    if matches!(font, 3 | 4 | 5) { 5 } else { 1 },
                ]
                .into_iter();
                let source_fallbacks = self
                    .0
                    .iter()
                    .enumerate()
                    .filter(|(_, candidate)| candidate.id.starts_with("source-fallback-"))
                    .map(|(index, _)| index);
                classic_fallbacks
                    .chain(source_fallbacks)
                    .find(|i| self.0[*i].face.glyph_index(ch).is_some())
                    .ok_or_else(|| format!("No pinned font covers U+{:04X}", ch as u32))?
            };
            if let Some((last, span, _)) = spans.last_mut() {
                if *last == id {
                    span.push(ch);
                    continue;
                }
            }
            spans.push((id, ch.to_string(), at));
        }
        if rtl {
            spans.reverse();
        }
        let mut result = Shape {
            font,
            text: text.to_owned(),
            glyphs: vec![],
            advance: 0.,
            lo: f32::INFINITY,
            hi: f32::NEG_INFINITY,
            font_digest: self.0[font].hash.clone(),
            size,
        };
        for (id, span, at) in spans {
            // Font fallback must retain the direction of an embedded script.
            let hebrew = span.chars().any(|c| ('\u{0590}'..='\u{05ff}').contains(&c));
            let arabic = span.chars().any(is_arabic_char);
            let other_right_script = span.chars().any(|c| ('\u{0700}'..='\u{08ff}').contains(&c));
            let right_script = hebrew || arabic || other_right_script;
            let left_script = span.chars().any(|c| {
                c.is_ascii_alphabetic()
                    || ('\u{00c0}'..='\u{024f}').contains(&c)
                    || ('\u{0370}'..='\u{052f}').contains(&c)
                    || ('\u{1e00}'..='\u{1eff}').contains(&c)
            });
            let direction = if right_script && !left_script {
                true
            } else if left_script && !right_script {
                false
            } else {
                rtl
            };
            let sh = self.shape_single(&span, id, size, direction)?;
            let x = result.advance;
            result.lo = result.lo.min(x + sh.lo);
            result.hi = result.hi.max(x + sh.hi);
            for mut g in sh.glyphs {
                g.x += x;
                g.cluster += at as u32;
                result.glyphs.push(g);
            }
            result.advance += sh.advance;
        }
        Ok(result)
    }
    fn shape_single(&self, text: &str, font: usize, size: f32, rtl: bool) -> Result<Shape> {
        if !size.is_finite() || !(4.0..=180.0).contains(&size) {
            return Err("Invalid type size".into());
        }
        let f = &self.0[font];
        let run = f.runs.get(&f.face, text, rtl)
            .map_err(|missing| format!("A source glyph is absent from {}: U+{missing:04X}", f.id))?;
        let scale = size / f.face.units_per_em() as f32;
        let mut pen = 0.;
        let mut glyphs = Vec::with_capacity(run.len());
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for g in run.iter() {
            let x = pen + g.offset_x as f32 * scale;
            let y = -(g.offset_y as f32) * scale;
            let m = f.raster()?.metrics_indexed(g.id, size);
            if m.width > 0 {
                lo = lo.min(x + m.xmin as f32);
                hi = hi.max(x + m.xmin as f32 + m.width as f32);
            }
            glyphs.push(Glyph {
                font,
                gid: g.id,
                x,
                y,
                cluster: g.cluster,
            });
            pen += g.advance_x as f32 * scale;
        }
        if !lo.is_finite() {
            lo = 0.;
            hi = pen.abs()
        }
        Ok(Shape {
            font,
            glyphs,
            advance: pen.abs(),
            lo,
            hi,
            font_digest: f.hash.clone(),
            size,
            text: text.to_owned(),
        })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Glyph {
    pub font: usize,
    pub gid: u16,
    pub x: f32,
    pub y: f32,
    pub cluster: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Shape {
    pub font: usize,
    pub text: String,
    pub glyphs: Vec<Glyph>,
    pub advance: f32,
    pub lo: f32,
    pub hi: f32,
    pub font_digest: String,
    pub size: f32,
}
impl Shape {
    pub fn width(&self) -> f32 {
        (self.hi - self.lo).max(0.01)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Row {
    pub continuation: Vec<(Shape, Shape)>,
    pub first: usize,
    pub end: usize,
    pub hebrew: String,
    pub latin: String,
    pub english: Option<String>,
    pub h: Shape,
    pub l: Shape,
    pub e: Option<Shape>,
    pub latin_start: f32,
    pub latin_end: f32,
    pub english_scale: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VersePlan {
    pub source: Vec<Placed>,
    pub section_label: Option<Shape>,
    pub index: usize,
    pub reference: String,
    pub rows: Vec<Row>,
    pub height: f32,
    pub error: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    pub size: f32,
    pub density: f32,
    pub face: usize,
    pub trope: bool,
    pub hebrew_font: usize,
    pub english_font: usize,
    pub columns: [bool; 3],
    pub theme: u8,
}
impl Layout {
    pub fn column(&self) -> f32 {
        let n = self.columns.iter().filter(|x| **x).count().max(1) as f32;
        (self.width - self.margin() * 2. - self.gap() * (n - 1.)) / n
    }
    pub fn left(&self, track: usize) -> f32 {
        self.margin()
            + self.columns[..track].iter().filter(|v| **v).count() as f32
                * (self.column() + self.gap())
    }
    pub fn ink(&self) -> [f32; 4] {
        match self.theme {
            0 => [0., 0., 0., 1.],
            2 => [1., 0., 0., 1.],
            _ => [1., 1., 1., 1.],
        }
    }
    pub fn background(&self) -> [f32; 4] {
        if self.theme == 0 {
            [1.; 4]
        } else {
            [0., 0., 0., 1.]
        }
    }
    pub fn margin(&self) -> f32 {
        7. * self.density
    }
    pub fn gap(&self) -> f32 {
        10. * self.density.max(1.)
    }
    pub fn line(&self) -> f32 {
        self.size * 1.85
    }
    pub fn font(&self) -> usize {
        match (self.trope, self.face) {
            (true, face) => 2 + face,
            (false, 1) => 5,
            (false, _) => 1,
        }
    }
}
fn english_parts(
    text: &str,
    widths: &[f32],
    fonts: &Fonts,
    size: f32,
    font: usize,
) -> Result<Vec<String>> {
    let mut units: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
    let mut separator = " ";
    if units.len() < widths.len() {
        units = text.graphemes(true).map(str::to_owned).collect();
        separator = ""
    }
    fit_english_units(&units,separator,widths,fonts,size,font)
}

fn fit_english_units(
    units:&[String], separator:&str, widths:&[f32], fonts:&Fonts, size:f32, font:usize,
)->Result<Vec<String>> {
    if units.len() < widths.len() {
        return Err("English too short to occupy the paired rows".into());
    }
    let natural: Vec<f32> = units
        .iter()
        .map(|s| fonts.shape(s, font, size, false).map(|x| x.advance))
        .collect::<Result<_>>()?;
    let total = natural.iter().sum::<f32>();
    let capacity = widths.iter().sum::<f32>();
    let mut out = Vec::new();
    let mut start = 0;
    let mut used = 0.;
    let mut cumulative = 0.;
    for (i, w) in widths.iter().enumerate() {
        if i == widths.len() - 1 {
            out.push(units[start..].join(separator));
            break;
        }
        cumulative += w;
        let desired = total * cumulative / capacity;
        let mut end = start + 1;
        let mut sum = used + natural[start];
        while end < units.len() - (widths.len() - i - 1)
            && (sum + natural[end] - desired).abs() < (sum - desired).abs()
        {
            sum += natural[end];
            end += 1
        }
        out.push(units[start..end].join(separator));
        start = end;
        used = sum;
    }
    Ok(out)
}
pub fn plan_verse(v: &Verse, index: usize, fonts: &Fonts, c: Layout) -> Result<VersePlan> {
    if !c.columns.iter().any(|x| *x) {
        return Err("Enable at least one column".into());
    }
    if !(c.columns[0] && c.columns[1]) {
        return unpaired(v, index, fonts, c, "");
    }
    let selected_latin = reading::texts(v,c.trope)[1];
    if selected_latin.trim().is_empty() && !v.hebrew.trim().is_empty() {
        return unpaired(v, index, fonts, c, "");
    }
    if let Some(error) = &v.unavailable {
        return unpaired(v, index, fonts, c, error);
    }
    let latin = if c.trope && !v.display.trim().is_empty() { &v.l_display } else { &v.l_plain };
    if v.h_words.is_empty() || latin.len() != v.h_words.len() {
        return unpaired(v,index,fonts,c,"");
    }
    let mut rows = Vec::new();
    let mut first = 0;
    while first < v.h_words.len() {
        let mut best = None;
        for end in first + 1..=v.h_words.len() {
            let hebrew = v.h_words[first..end].join(" ");
            let latin = latin[first..end].join(" ");
            let h = fonts.shape(&hebrew, c.hebrew_font, c.size, true)?;
            let l = fonts.shape(&latin, c.font(), c.size, false)?;
            if (c.columns[0] && h.width().max(h.advance) > c.column() - c.density * 12.)
                || (c.columns[1] && l.width().max(l.advance) > c.column())
            {
                if best.is_none() {
                    let hs: Vec<_> = hebrew.split_inclusive('־').collect();
                    let ls: Vec<_> = latin.split_inclusive('־').collect();
                    if hs.len() > 1 && hs.len() == ls.len() {
                        let pieces = hs
                            .iter()
                            .zip(ls.iter())
                            .map(|(h, l)| {
                                Ok((
                                    fonts.shape(h, c.hebrew_font, c.size, true)?,
                                    fonts.shape(l, c.font(), c.size, false)?,
                                ))
                            })
                            .collect::<Result<Vec<_>>>()?;
                        if pieces.iter().all(|(h, l)| {
                            (!c.columns[0]
                                || h.width().max(h.advance) <= c.column() - 12. * c.density)
                                && (!c.columns[1] || l.width().max(l.advance) <= c.column())
                        }) {
                            let (h, l) = pieces[0].clone();
                            best = Some(Row {
                                continuation: pieces[1..].to_vec(),
                                first,
                                end,
                                hebrew,
                                latin,
                                english: None,
                                h,
                                l,
                                e: None,
                                latin_start: 0.,
                                latin_end: 1.,
                                english_scale: 1.,
                            });
                            break;
                        }
                    }
                    return unpaired(
                        v,
                        index,
                        fonts,
                        c,
                        "Unpaired source: a source word exceeds the column at this size",
                    );
                }
                break;
            }
            let endpos = l.width() / c.column();
            best = Some(Row {
                continuation: Vec::new(),
                first,
                end,
                hebrew,
                latin,
                english: None,
                h,
                l,
                e: None,
                latin_start: 0.,
                latin_end: endpos,
                english_scale: 1.,
            });
        }
        let row = best.ok_or("No paired row")?;
        first = row.end;
        rows.push(row);
    }
    if let Some(text) = &v.english {
        let widths = rows.iter().map(|r| r.l.width()).collect::<Vec<_>>();
        let parts = match english_parts(text, &widths, fonts, c.size, c.english_font) {
            Ok(parts)=>parts,
            Err(_)=>return unpaired(v,index,fonts,c,"Independent source columns: translation cannot occupy these paired rows at this size"),
        };
        for (row, part) in rows.iter_mut().zip(parts) {
            let shaped = fonts.shape(&part, c.english_font, c.size, false)?;
            row.english_scale = row.l.width() / shaped.width();
            row.english = Some(part);
            row.e = Some(shaped)
        }
    }
    let section_label = v
        .section_label
        .as_ref()
        .map(|label| fonts.shape(label, c.hebrew_font, c.size * 0.65, true))
        .transpose()?;
    let label_height = if section_label.is_some() {
        c.line() * 0.6
    } else {
        0.
    };
    Ok(VersePlan {
        source: vec![],
        section_label,
        index,
        reference: v.reference.clone(),
        height: c.line() * rows.iter().map(|r| 1 + r.continuation.len()).sum::<usize>() as f32
            + label_height,
        rows,
        error: None,
    })
}
pub fn wrap_source(
    text: &str,
    font: usize,
    rtl: bool,
    fonts: &Fonts,
    c: Layout,
    width: f32,
) -> Result<Vec<Shape>> {
    let mut lines = Vec::new();
    let mut line = String::new();
    // Preserve every byte while preferring whitespace or explicit maqaf boundaries.
    let units: Vec<&str> = text
        .split_inclusive(|ch: char| ch.is_whitespace() || ch == '־')
        .collect();
    for unit in units {
        let next = format!("{line}{unit}");
        let sh = fonts.shape(&next, font, c.size, rtl)?;
        if sh.width().max(sh.advance) > width && !line.is_empty() {
            lines.push(fonts.shape(&line, font, c.size, rtl)?);
            line.clear();
        }
        let sh = fonts.shape(unit, font, c.size, rtl)?;
        if sh.width().max(sh.advance) <= width {
            line.push_str(unit);
            continue;
        }
        for g in unit.graphemes(true) {
            let next = format!("{line}{g}");
            let sh = fonts.shape(&next, font, c.size, rtl)?;
            if sh.width().max(sh.advance) > width && !line.is_empty() {
                lines.push(fonts.shape(&line, font, c.size, rtl)?);
                line.clear();
            }
            line.push_str(g);
        }
    }
    if !line.is_empty() {
        lines.push(fonts.shape(&line, font, c.size, rtl)?);
    }
    Ok(lines)
}
fn unpaired(v: &Verse, index: usize, fonts: &Fonts, mut c: Layout, reason: &str) -> Result<VersePlan> {
    c.columns = reading::visible_mask(v, c);
    let mut source = Vec::new();
    let mut height = c.size * 1.3;
    // Source-only pages never paint diagnostics. The exact reason remains in
    // the plan and is exposed through the explicit native Details control.
    let start = height + c.size;
    let stacked = !reason.is_empty() && (!v.plain.is_empty() || !v.display.is_empty());
    let latin_fallback = c.columns[1]
        && !c.columns[0]
        && v.plain.trim().is_empty()
        && v.display.trim().is_empty()
        && !v.hebrew.trim().is_empty();
    let mut stack_y = start;
    for (track, text, font, rtl) in [
        (0, v.hebrew.as_str(), c.hebrew_font, true),
        (
            1,
            if latin_fallback {
                v.hebrew.as_str()
            } else if c.trope && !v.display.is_empty() {
                v.display.as_str()
            } else {
                v.plain.as_str()
            },
            if latin_fallback { c.hebrew_font } else { c.font() },
            latin_fallback,
        ),
        (
            2,
            v.english.as_deref().unwrap_or(""),
            c.english_font,
            false,
        ),
    ] {
        if !c.columns[track] {
            continue;
        }
        let width = if stacked {
            c.width - 2. * c.margin()
        } else {
            c.column() - 12. * c.density
        };
        let left = if stacked { c.margin() } else { c.left(track) };
        let lines = wrap_source(text, font, rtl, fonts, c, width)?;
        let at = if stacked { stack_y } else { start };
        for (i, sh) in lines.iter().enumerate() {
            source.push(Placed {
                shape: sh.clone(),
                x: if rtl {
                    left + width - sh.hi
                } else {
                    left - sh.lo
                },
                baseline: at + i as f32 * c.line(),
                scale_x: 1.,
                color: c.ink(),
            });
        }
        height = height.max(at + lines.len() as f32 * c.line());
        if stacked {
            stack_y = height + c.line() * 0.3;
        }
    }
    Ok(VersePlan {
        source,
        index,
        reference: v.reference.clone(),
        rows: vec![],
        height,
        error: if reason.is_empty() {
            None
        } else {
            Some(reason.into())
        },
        section_label: None,
    })
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Placed {
    pub shape: Shape,
    pub x: f32,
    pub baseline: f32,
    pub scale_x: f32,
    pub color: [f32; 4],
}
#[derive(Default)]
pub struct Scene {
    pub background: [f32; 4],
    pub text: Vec<Placed>,
    pub overlay: Vec<Placed>,
    pub rects: Vec<([f32; 4], [f32; 4])>,
    pub clip_top: f32,
    /// Reading viewport transform. Glyph plans and atlas sizes stay unchanged.
    pub body_transform: Option<[f32;4]>,
}
pub fn place_plan(
    scene: &mut Scene,
    plan: &VersePlan,
    top: f32,
    fonts: &Fonts,
    c: Layout,
    selected: bool,
) -> Result<()> {
    let col = c.column();
    let left = c.margin();
    let ink = c.ink();
    let mark = fonts.shape(
        plan.reference.rsplit([':', ' ']).next().unwrap_or("?"),
        c.english_font,
        c.size * 0.52,
        false,
    )?;
    scene.text.push(Placed {
        shape: mark,
        x: left,
        baseline: top + c.size * 0.40,
        scale_x: 1.,
        color: ink,
    });
    if !plan.source.is_empty() || plan.error.is_some() {
        for p in &plan.source {
            let mut p = p.clone();
            p.baseline += top;
            scene.text.push(p);
        }
        return Ok(());
    }
    let mut y = top + c.size * 1.2;
    // Keep the paired block together, using its actual natural Hebrew width.
    // The widest Hebrew line touches the left screen inset; neither script is
    // stretched or shrunk and all existing row/continuation boundaries remain.
    let hebrew_width = plan.rows.iter().flat_map(|r| std::iter::once(&r.h).chain(r.continuation.iter().map(|(h,_)|h))).map(Shape::width).fold(plan.section_label.as_ref().map(Shape::width).unwrap_or(0.),f32::max);
    let pair_shift = (hebrew_width - (col - 12. * c.density)).min(0.);
    for (row_index, row) in plan.rows.iter().enumerate() {
        let _ = row_index;
        for (j, (h, l)) in std::iter::once((&row.h, &row.l))
            .chain(row.continuation.iter().map(|(h, l)| (h, l)))
            .enumerate()
        {
            let baseline = y + j as f32 * c.line();
            for (track, shape, scale) in [
                (0, Some(h), 1.),
                (1, Some(l), 1.),
                (
                    2,
                    if j == 0 { row.e.as_ref() } else { None },
                    row.english_scale,
                ),
            ] {
                if !c.columns[track] {
                    continue;
                }
                if let Some(shape) = shape {
                    scene.text.push(Placed {
                        shape: shape.clone(),
                        x: if track == 0 {
                            c.left(0) + col - 12. * c.density - shape.hi + pair_shift
                        } else {
                            c.left(track) - shape.lo * scale + if track == 1 {pair_shift} else {0.}
                        },
                        baseline,
                        scale_x: scale,
                        color: ink,
                    });
                }
            }
        }
        y += c.line() * (1 + row.continuation.len()) as f32;
    }
    if c.columns[0] {
        if let Some(label) = &plan.section_label {
            scene.text.push(Placed {
                shape: label.clone(),
                x: c.left(0) + col - 12. * c.density - label.hi + pair_shift,
                baseline: y,
                scale_x: 1.,
                color: ink,
            });
        }
    }
    let _ = selected;
    Ok(())
}
pub fn copy_text(v: &Verse, track: u32, trope: bool) -> String {
    match track {
        0 => v.hebrew.clone(),
        1 => {
            if trope {
                v.display.clone()
            } else {
                v.plain.clone()
            }
        }
        2 => v.english.clone().unwrap_or_default(),
        3 => v.plain.clone(),
        _ => String::new(),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VisibleVerse {
    pub index: usize,
    pub reference: String,
    pub top: f32,
    pub bottom: f32,
    pub text: String,
    pub paired: bool,
}
struct CachedPlan {
    plan: VersePlan,
    top: f32,
}
pub struct Reader {
    pub chapter: Chapter,
    pub layout: Layout,
    plans: Vec<CachedPlan>,
    pub scroll: f32,
    pub selected: usize,
    next: usize,
    height: f32,
    pub visible: Vec<VisibleVerse>,
    pub inset_top: f32,
    pub immersive: bool,
    pub reading_options: Option<reading::Options>,
    pub document: Option<reading::Document>,
    pub magnification: reading::Magnification,
    pub commentary: Vec<reading::Comment>,
    expanded_commentary: Option<String>,
    visible_comments: Vec<reading::Comment>,
    reading_window: reading::Window,
    selection: Option<[String; 2]>,
    show_embedded_notes: bool,
    open_note: Option<(String, usize, usize)>,
}
impl Reader {
    pub fn new_reading(chapter:Chapter,verse:u32,layout:Layout,options:reading::Options,fonts:&Fonts)->Result<Self> {
        let selected=if chapter.entry.file.is_empty(){(verse>0&&verse as usize<=chapter.verses.len()).then_some(verse.saturating_sub(1) as usize)}else{chapter.verses.iter().position(|v|v.reference.rsplit(':').next()==Some(&verse.to_string()))}.ok_or("Requested verse unavailable")?;
        let mut reader=Self {
            reading_window:reading::Window::new(chapter.entry.chapter),
            chapter,layout,plans:vec![],scroll:0.,selected,next:0,height:0.,visible:vec![],
            inset_top:0.,immersive:false,reading_options:Some(options),document:None,
            magnification:reading::Magnification{scale:1.,x:0.,y:0.},commentary:vec![],expanded_commentary:None,visible_comments:vec![],
            selection:None,
            show_embedded_notes:true,
            open_note:None,
        };
        reader.reflow(layout,fonts)?;
        Ok(reader)
    }
    fn available_layout(chapter:&Chapter,mut layout:Layout)->Layout {
        let data = chapter.verses.iter().fold([false; 3], |mut mask, verse| {
            let visible = reading::visible_mask(verse, layout);
            for i in 0..3 { mask[i] |= visible[i]; }
            mask
        });
        if data.iter().any(|x| *x) { layout.columns=data; }
        layout
    }
    pub fn new(chapter: Chapter, verse: u32, layout: Layout, fonts: &Fonts) -> Result<Self> {
        let layout=Self::available_layout(&chapter,layout);
        let selected = if chapter.entry.file.is_empty() {
            (verse>0 && verse as usize<=chapter.verses.len()).then_some(verse.saturating_sub(1) as usize)
        } else {
            chapter.verses.iter().position(|v| v.reference.rsplit(':').next() == Some(&verse.to_string()))
        }.ok_or("Requested verse unavailable")?;
        let reading_window=reading::Window::new(chapter.entry.chapter);
        let mut r = Self {
            chapter,
            layout,
            plans: Vec::new(),
            scroll: 0.,
            selected,
            next: 0,
            height: 0.,
            visible: Vec::new(),
            inset_top: 0.,
            immersive: false,
            reading_options: None,
            document: None,
            magnification: reading::Magnification {scale:1.,x:0.,y:0.},
            commentary: vec![],
            expanded_commentary:None,
            visible_comments:vec![],
            reading_window,
            selection: None,
            show_embedded_notes: true,
            open_note: None,
        };
        r.through(selected, fonts)?;
        r.scroll = r.plans[selected].top;
        Ok(r)
    }
    fn through(&mut self, index: usize, fonts: &Fonts) -> Result<()> {
        while self.next <= index && self.next < self.chapter.verses.len() {
            let i = self.next;
            let verse = &self.chapter.verses[i];
            let plan = plan_verse(verse, i, fonts, self.layout)?;
            self.plans.push(CachedPlan {
                top: self.height,
                plan,
            });
            self.height += self.plans.last().unwrap().plan.height;
            self.next += 1;
        }
        Ok(())
    }
    pub fn reflow(&mut self, layout: Layout, fonts: &Fonts) -> Result<()> {
        self.reflow_at(layout, fonts, self.header())
    }
    pub fn reflow_at(&mut self, layout: Layout, fonts: &Fonts, anchor: f32) -> Result<()> {
        if self.reading_options.is_some() {
            return self.rebuild_reading(layout,fonts,anchor);
        }
        let layout=Self::available_layout(&self.chapter,layout);
        let at = self.scroll + anchor - self.header();
        let index = self
            .plans
            .iter()
            .find(|p| p.top + p.plan.height > at)
            .map(|p| p.plan.index)
            .unwrap_or(self.selected);
        let old = self.plans.get(index);
        let offset = old.map(|p| (at - p.top) / p.plan.height).unwrap_or(0.);
        let row_anchor = old.and_then(|p| {
            let mut y = 0.;
            for row in &p.plan.rows {
                let h = self.layout.line() * (1 + row.continuation.len()) as f32;
                if at - p.top < y + h {
                    return Some((row.first, ((at - p.top - y) / h).clamp(0., 1.)));
                }
                y += h;
            }
            None
        });
        self.layout = layout;
        self.plans.clear();
        self.height = 0.;
        self.next = 0;
        self.through(index, fonts)?;
        let plan = &self.plans[index].plan;
        let mut local = offset * plan.height;
        if let Some((word, fraction)) = row_anchor {
            let mut y = 0.;
            for row in &plan.rows {
                let h = self.layout.line() * (1 + row.continuation.len()) as f32;
                if word >= row.first && word < row.end {
                    local = y + fraction * h;
                    break;
                }
                y += h;
            }
        }
        self.scroll = (self.plans[index].top + local - anchor + self.header()).max(0.);
        Ok(())
    }
    pub fn move_scroll(&mut self, delta: f32) {
        if delta.is_finite() {
            let next = self.scroll + delta / self.magnification.scale.max(1.);
            if next.is_finite() {
                self.scroll = next.max(0.);
            }
        }
    }
    pub fn tap(&mut self, y: f32) {
        if let Some(doc)=&self.document {
            let at=self.scroll+self.magnification.inverse_y(y,self.header())-self.header();
            if let Some(item)=doc.items.iter().min_by(|a,b|(a.placed.baseline-at).abs().total_cmp(&(b.placed.baseline-at).abs())){self.selected=item.verse;}
            return;
        }
        let at = self.scroll + y - self.header();
        if let Some(p) = self
            .plans
            .iter()
            .find(|p| at >= p.top && at < p.top + p.plan.height)
        {
            self.selected = p.plan.index
        }
    }
    pub fn header(&self) -> f32 {
        self.inset_top + if self.immersive {0.} else {self.layout.size * 1.45}
    }
    pub fn viewport(&mut self, inset_top:f32, immersive:bool) {
        let previous=self.header();
        self.inset_top=inset_top.max(0.);self.immersive=immersive;
        self.scroll=(self.scroll+(self.header()-previous)/self.magnification.scale.max(1.)).max(0.);
    }
    pub fn scene(&mut self, fonts: &Fonts) -> Result<Scene> {
        if self.document.is_some(){return self.reading_scene(fonts);}
        let c = self.layout;
        let head = self.header();
        while self.height < self.scroll + c.height - head && self.next < self.chapter.verses.len() {
            self.through(self.next, fonts)?;
        }
        if self.next == self.chapter.verses.len() {
            self.scroll = self.scroll.min((self.height - c.height + head).max(0.));
        }
        let mut scene = Scene {
            background: c.background(),
            clip_top: head,
            ..Default::default()
        };
        self.visible.clear();
        for p in &self.plans {
            let top = head + p.top - self.scroll;
            let bottom = top + p.plan.height;
            if bottom <= head + 0.5 || top >= c.height - 0.5 {
                continue;
            }
            place_plan(
                &mut scene,
                &p.plan,
                top,
                fonts,
                c,
                p.plan.index == self.selected,
            )?;
            let v = &self.chapter.verses[p.plan.index];
            self.visible.push(VisibleVerse {
                index: p.plan.index,
                reference: v.reference.clone(),
                top: top.max(head),
                bottom: bottom.min(c.height),
                text: format!(
                    "{}. {}",
                    v.reference,
                    [
                        (0, format!("Hebrew: {}", v.hebrew)),
                        (1, format!("Transliteration: {}", v.plain)),
                        (
                            2,
                            format!(
                                "English: {}",
                                v.english.as_deref().unwrap_or("not attested")
                            )
                        )
                    ]
                    .into_iter()
                    .filter(|(i, _)| c.columns[*i])
                    .map(|(_, s)| s)
                    .collect::<Vec<_>>()
                    .join(". ")
                ),
                paired: p.plan.error.is_none(),
            });
        }
        scene.text.retain(|p| {
            p.baseline + p.shape.size > head && p.baseline - p.shape.size * 1.5 < c.height
        });
        scene.rects.push(([0., 0., c.width, head], c.background()));
        for (label, col) in [
            ("Hebrew", 0),
            (
                if c.face == 0 {
                    "Latin / sans"
                } else {
                    "Latin / serif"
                },
                1,
            ),
            (if self.chapter.verses.iter().filter_map(|v|v.english_edition.as_deref()).any(|e|e.ends_with(']')&&!e.ends_with("[en]")) {"Translation / source"}else{"English"}, 2),
        ] {
            if self.immersive || !c.columns[col] {
                continue;
            }
            let s = fonts.shape(label, c.english_font, c.size * 0.57, false)?;
            scene.overlay.push(Placed {
                shape: s,
                x: c.left(col),
                baseline: self.inset_top + c.size * 0.8,
                scale_x: 1.,
                color: c.ink(),
            });
        }
        Ok(scene)
    }
    pub fn copy(&self, track: u32) -> String {
        let verse = &self.chapter.verses[self.selected];
        if track == 1 && self.layout.columns[1] && !self.layout.columns[0]
            && verse.display.trim().is_empty() && verse.plain.trim().is_empty()
            && !verse.hebrew.trim().is_empty()
        {
            verse.hebrew.clone()
        } else {
            copy_text(verse, track, self.layout.trope)
        }
    }
    pub fn selected_fully_visible(&self) -> bool {
        if let Some(d)=&self.document {return d.starts[self.selected]>=self.scroll&&d.ends[self.selected]-self.scroll+self.header()<=self.layout.height;}
        self.plans
            .get(self.selected)
            .map(|p| {
                p.plan.error.is_none()
                    && p.top >= self.scroll - 0.01
                    && self.header() + p.top - self.scroll + p.plan.height
                        <= self.layout.height + 0.01
            })
            .unwrap_or(false)
    }
    pub fn current_reference(&self) -> &str {
        &self.chapter.verses[self.selected].reference
    }
    pub fn visible_errors(&self) -> usize {
        self.visible.iter().filter(|v| !v.paired).count()
    }
    pub fn visible_notices(&self) -> Vec<String> {
        if let Some(d)=&self.document {return d.notices.clone();}
        self.visible.iter().filter_map(|v|self.plans.get(v.index)).filter_map(|p|p.plan.error.as_ref().map(|e|format!("{}: {e}",p.plan.reference))).collect()
    }
}

impl Reader {
    pub fn reading(&mut self,options:reading::Options,fonts:&Fonts,anchor:f32)->Result<()> {
        self.reading_options=Some(options);self.rebuild_reading(self.layout,fonts,anchor)
    }
    fn reading_viewport(&self) -> f32 {
        ((self.layout.height-self.header())/self.magnification.scale.max(1.)).max(1.)
    }

    pub fn scroll_progress(&self) -> Option<(f32, f32)> {
        let doc = self.document.as_ref()?;
        let viewport = self.reading_viewport();
        let distance = doc.height - viewport;
        (distance > 1.).then(|| ((self.scroll / distance).clamp(0., 1.), viewport / doc.height))
    }

    pub fn seek_scroll(&mut self, progress: f32) {
        if let Some(doc) = self.document.as_ref().filter(|_| progress.is_finite()) {
            self.scroll = progress.clamp(0., 1.) * (doc.height - self.reading_viewport()).max(0.);
        }
    }

    fn selection_at(&self, y: f32) -> Option<usize> {
        let head = self.header();
        let doc = self.document.as_ref()?;
        let at = self.scroll + self.magnification.inverse_y(y, head) - head;
        if !y.is_finite() || y < head || y >= self.layout.height || at >= doc.height {
            return None;
        }
        Some(doc.verse_at(at))
    }

    fn selection_range(&self) -> Option<std::ops::RangeInclusive<usize>> {
        let [start, end] = self.selection.as_ref()?;
        let locate = |reference: &str| self.chapter.verses.iter().position(|v| v.reference == reference);
        Some(locate(start)?..=locate(end)?)
    }

    pub fn select_verse(&mut self, y: f32) -> bool {
        let Some(index) = self.selection_at(y) else { return false; };
        let reference = self.chapter.verses[index].reference.clone();
        self.selection = Some([reference.clone(), reference]);
        self.selected = index;
        true
    }

    pub fn extend_selection(&mut self, end: bool, y: f32) {
        if let (Some(range), Some(index)) = (self.selection_range(), self.selection_at(y)) {
            let index = if end { index.max(*range.start()) } else { index.min(*range.end()) };
            self.selection.as_mut().unwrap()[usize::from(end)] = self.chapter.verses[index].reference.clone();
        }
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    pub fn tap_footnote(&mut self, x: f32, y: f32) -> bool {
        let Some(doc) = &self.document else { return false; };
        let x = (x - self.magnification.x) / self.magnification.scale.max(1.);
        let y = self.scroll + self.magnification.inverse_y(y, self.header()) - self.header();
        let tolerance = self.layout.density * 4.;
        let nearest = doc.items.iter().filter_map(|item| {
            let note = item.footnote?;
            let placed = &item.placed;
            let dx = (placed.x + placed.shape.lo * placed.scale_x - x)
                .max(x - placed.x - placed.shape.hi * placed.scale_x).max(0.);
            let dy = (placed.baseline - y).abs();
            (dx <= tolerance && dy <= placed.shape.size * 0.9)
                .then_some((item.verse, item.track, note, dx + dy))
        }).min_by(|a,b|a.3.total_cmp(&b.3));
        if let Some((verse, track, note, _)) = nearest {
            let key = (self.chapter.verses[verse].reference.clone(), track, note);
            self.open_note = if self.open_note.as_ref()==Some(&key) { None } else { Some(key) };
            true
        } else {
            false
        }
    }

    pub fn footnote(&self) -> Option<&Footnote> {
        let (reference, track, index) = self.open_note.as_ref()?;
        self.chapter.verses.iter().find(|v| &v.reference==reference)?.footnotes[*track].get(*index)
    }

    pub fn dismiss_footnote(&mut self) -> bool {
        self.open_note.take().is_some()
    }

    pub fn selection_handles(&self) -> Option<[Option<f32>; 2]> {
        let range = self.selection_range()?;
        let doc = self.document.as_ref()?;
        let head = self.header();
        Some([doc.starts[*range.start()], doc.ends[*range.end()]].map(|at| {
            let y = head + (at - self.scroll) * self.magnification.scale.max(1.) + self.magnification.y;
            (y >= head && y <= self.layout.height).then_some(y)
        }))
    }

    pub fn copy_selection(&self) -> String {
        let Some(range) = self.selection_range() else { return String::new(); };
        range.map(|i| {
            let verse = &self.chapter.verses[i];
            let columns = reading::visible_texts(verse, self.layout)
                .into_iter()
                .filter(|text| !text.trim().is_empty())
                .collect::<Vec<_>>().join("\n");
            format!("{}\n{}", verse.reference, columns)
        }).collect::<Vec<_>>().join("\n\n")
    }

    fn prepare_reading(&mut self, fonts: &Fonts, anchor: reading::Anchor, prefetch: bool) -> Result<()> {
        let (doc,scroll)=self.reading_window.render(&self.chapter.verses,fonts,&self.visible_comments,anchor,
            self.reading_viewport(),prefetch)?;
        self.height=doc.height;
        // Styles and mixed passages can change which columns belong to an
        // accessibility row even when its verse reference is unchanged.
        self.visible.clear();
        self.document=Some(doc);
        self.scroll=scroll;
        Ok(())
    }

    fn rebuild_reading(&mut self, layout: Layout, fonts: &Fonts, focus: f32) -> Result<()> {
        let at=self.magnification.inverse_y(focus.max(self.header()),self.header())-self.header();
        let mut anchor=self.document.as_ref().map_or(
            reading::Anchor{verse:self.selected,fraction:0.,offset:0.},
            |doc|reading::Anchor::at(doc,self.scroll+at,at),
        );
        let changed=self.reading_window.set_style(layout,self.reading_options.as_ref().unwrap(),
            &self.visible_comments,&self.chapter.verses);
        // A size change needs the visible text now. Scrolling can shape
        // the remaining lookahead at the new size as it approaches.
        let prefetch = layout.size == self.layout.size;
        self.layout=layout;
        self.magnification.pan(0.,0.,layout.width,layout.height-self.header());
        if changed {
            anchor.offset=(self.magnification.inverse_y(focus.max(self.header()),self.header())-self.header())
                .clamp(0.,self.reading_viewport());
            self.prepare_reading(fonts,anchor,prefetch)?;
        }
        Ok(())
    }

    /// Navigate by exact ordinal in the loaded window without fetching or
    /// reshaping the verses before the destination.
    pub fn jump_reading(&mut self, index: usize, fonts: &Fonts) -> Result<()> {
        if index>=self.chapter.verses.len() { return Err("Requested verse unavailable".into()); }
        self.clear_selection();
        self.dismiss_footnote();
        self.selected=index;
        self.prepare_reading(fonts,reading::Anchor{verse:index,fraction:0.,offset:0.},true)
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(crate) fn window_status(&self) -> Option<reading::WindowStatus> {
        self.document.as_ref().map(|doc|self.reading_window.status(doc,self.scroll,self.reading_viewport()))
    }

    pub fn extend_reading(&mut self, mut chapter:Chapter, id:u32, prepend:bool, _fonts:&Fonts)->Result<bool> {
        if chapter.entry.book!=self.chapter.entry.book||chapter.verses.is_empty()||id==0||chapter.entry.chapter!=id {
            return Err("Adjacent section identity differs".into());
        }
        let viewport=self.reading_viewport();
        let Some(doc)=&self.document else{return Ok(false);};
        if !self.reading_window.can_extend(doc,id,prepend,self.scroll,viewport){return Ok(false);}
        let window=&mut self.reading_window;
        if window.sections.len()>=reading::MAX_SECTIONS {
            if prepend {
                let first=window.sections.pop().unwrap().0;
                window.remove_outer_blocks(first..self.chapter.verses.len());
                self.chapter.verses.truncate(first);
                self.selected=self.selected.min(first-1);
            } else {
                let count=window.sections[1].0;
                self.scroll=(self.scroll-doc.starts[count]).max(0.);
                window.remove_outer_blocks(0..count);
                self.chapter.verses.drain(..count);
                self.selected=self.selected.saturating_sub(count);
                window.sections.remove(0);
                for (start,_) in &mut window.sections { *start-=count; }
            }
        }
        let count=chapter.verses.len();
        let added=window.extend(&chapter.verses,id,prepend,self.chapter.verses.len());
        if prepend {
            self.scroll+=added;
            self.selected+=count;
            chapter.verses.append(&mut self.chapter.verses);
            self.chapter.verses=chapter.verses;
        } else {
            self.chapter.verses.append(&mut chapter.verses);
        }
        let doc=window.geometry(0);
        self.height=doc.height;
        self.document=Some(doc);
        if self.selection.is_some() && self.selection_range().is_none() {
            self.clear_selection();
        }
        Ok(true)
    }

    pub fn magnify(&mut self,factor:f32,x:f32,y:f32){let head=self.header();self.magnification.change(factor,x,y,head,self.layout.width,self.layout.height);}
    pub fn pan(&mut self,dx:f32,dy:f32){self.magnification.pan(dx,dy,self.layout.width,self.layout.height-self.header());}
    fn reading_hit(&self, x: f32, y: f32) -> Option<usize> {
        let doc = self.document.as_ref()?;
        if !x.is_finite() || !y.is_finite() || y < self.header() || y >= self.layout.height {
            return None;
        }
        let x = (x - self.magnification.x) / self.magnification.scale.max(1.);
        let y = self.scroll + self.magnification.inverse_y(y, self.header()) - self.header();
        let distance = |p: &reading::Item| {
            let y_distance = (p.placed.baseline - p.placed.shape.size * 0.30 - y).abs();
            let lo = p.placed.x + p.placed.shape.lo * p.placed.scale_x;
            let hi = p.placed.x + p.placed.shape.hi * p.placed.scale_x;
            (y_distance, (lo - x).max(x - hi).max(0.))
        };
        let nearest = doc.items.iter().map(|item| distance(item).0).fold(f32::INFINITY, f32::min);
        doc.items.iter().filter(|item| distance(item).0 <= nearest + self.layout.size * 0.22)
            .min_by(|a,b| distance(a).1.total_cmp(&distance(b).1))
            .map(|item| item.verse).or_else(|| Some(doc.verse_at(y)))
    }

    pub fn select_verse_at(&mut self, x: f32, y: f32) -> bool {
        let Some(index) = self.reading_hit(x, y) else { return false; };
        let reference = self.chapter.verses[index].reference.clone();
        self.selection = Some([reference.clone(), reference]);
        self.selected = index;
        true
    }

    pub fn extend_selection_at(&mut self, end: bool, x: f32, y: f32) {
        if let (Some(range), Some(index)) = (self.selection_range(), self.reading_hit(x, y)) {
            let index = if end { index.max(*range.start()) } else { index.min(*range.end()) };
            self.selection.as_mut().unwrap()[usize::from(end)] = self.chapter.verses[index].reference.clone();
        }
    }

    pub fn tap_at(&mut self, x: f32, y: f32) {
        if let Some(index) = self.reading_hit(x, y) {
            self.selected = index;
        } else if self.document.is_none() {
            self.tap(y);
        }
    }

    pub fn set_commentary(&mut self, comments: Vec<reading::Comment>, fonts: &Fonts) -> Result<()> {
        self.commentary=comments;
        let index=self.expanded_commentary.as_ref().and_then(|reference|
            self.chapter.verses.iter().position(|v|&v.reference==reference));
        if let Some(index)=index { self.refresh_commentary(index,fonts)?; }
        Ok(())
    }

    pub fn toggle_commentary(&mut self, fonts: &Fonts) -> Result<()> {
        let reference=self.current_reference().to_owned();
        self.expanded_commentary=if self.expanded_commentary.as_ref()==Some(&reference) {
            None
        } else {
            Some(reference)
        };
        self.refresh_commentary(self.selected,fonts)
    }

    pub fn embedded_notes(&mut self, show: bool, fonts: &Fonts) -> Result<()> {
        self.show_embedded_notes = show;
        if let Some(reference) = &self.expanded_commentary {
            if let Some(i) = self.chapter.verses.iter().position(|v| &v.reference == reference) {
                self.refresh_commentary(i, fonts)?;
            }
        }
        Ok(())
    }

    fn refresh_commentary(&mut self, index: usize, fonts: &Fonts) -> Result<()> {
        let Some(doc)=&self.document else {return Ok(());};
        let offset=doc.starts[index]-self.scroll;
        self.visible_comments=self.commentary.iter().filter(|c|self.expanded_commentary.as_ref()==Some(&c.anchor))
            .cloned().collect();
        let verse = &self.chapter.verses[index];
        if self.show_embedded_notes && self.expanded_commentary.as_ref() == Some(&verse.reference) && !verse.embedded_notes.is_empty() {
            let notes = verse.embedded_notes.iter().map(|text| Verse {
                english: Some(text.clone()), ..Verse::default()
            }).collect();
            self.visible_comments.push(reading::Comment {
                anchor: verse.reference.clone(), label: "Ben’s notes".into(), verses: notes,
            });
        }
        if self.reading_window.set_style(self.layout,self.reading_options.as_ref().unwrap(),
            &self.visible_comments,&self.chapter.verses) {
            if offset>=0. && offset<=self.reading_viewport() {
                self.prepare_reading(fonts,reading::Anchor{verse:index,fraction:0.,offset},true)?;
            } else {
                self.prepare_reading(fonts,reading::Anchor::at(doc,self.scroll,0.),true)?;
            }
        }
        Ok(())
    }

    fn ensure_reading_view(&mut self,fonts:&Fonts)->Result<bool> {
        let viewport=self.reading_viewport();
        let d=self.document.as_ref().unwrap();
        self.scroll=self.scroll.min((d.height-viewport).max(0.));
        if !self.reading_window.covers(d,self.scroll,viewport) {
            let anchor=reading::Anchor::at(d,self.scroll,0.);
            self.prepare_reading(fonts,anchor,true)?;
            return Ok(true);
        }
        Ok(false)
    }

    fn reading_scene(&mut self,fonts:&Fonts)->Result<Scene> {
        self.ensure_reading_view(fonts)?;
        self.update_reading_access(self.magnification.scale.max(1.), self.magnification.y);
        self.reading_rows(fonts, 0., None)
    }

    // Retain a small band around the current screen for GPU scrolling. Other
    // consumers keep the original screen-only, pre-clipped scene.
    fn reading_rows(&self,fonts:&Fonts,guard:f32,heading_verse:Option<usize>)->Result<Scene> {
        let c=self.layout;
        let head=self.header();
        let d=self.document.as_ref().unwrap();
        let options=self.reading_options.as_ref().unwrap();
        let paper=options.paper(c);
        let ink=options.ink(c);
        let accent=options.accent(c);
        let chapter_ink=options.chapter_ink(c);
        let mut scene=Scene{background:paper,clip_top:head,body_transform:Some([self.magnification.scale.max(1.),self.magnification.x,self.magnification.y,head]),..Default::default()};
        let scale=self.magnification.scale.max(1.);
        if let Some(range) = self.selection_range() {
            let shade = std::array::from_fn(|i| paper[i] * 0.77 + ink[i] * 0.23);
            for item in d.items.iter().filter(|item| range.contains(&item.verse)) {
                let p = &item.placed;
                let x = |at: f32| (p.x + at * p.scale_x) * scale + self.magnification.x;
                let y = head + (p.baseline - self.scroll) * scale + self.magnification.y;
                let top = (y - p.shape.size * scale).max(head);
                let bottom = (y + p.shape.size * scale * 0.26).min(c.height);
                if top < bottom {
                    scene.rects.push(([x(p.shape.lo), top, x(p.shape.hi), bottom], shade));
                }
            }
        }
        for item in &d.items {
            let y=head+(item.placed.baseline-self.scroll)*scale+self.magnification.y;
            let size=item.placed.shape.size*scale;
            if y+size>head-guard&&y-size*2.<c.height+guard{
                let mut placed=item.placed.clone();
                placed.baseline+=head-self.scroll;
                placed.color = match item.ink {
                    reading::ItemInk::Body => ink,
                    reading::ItemInk::Reference => accent,
                    reading::ItemInk::Chapter => chapter_ink,
                };
                scene.text.push(placed);
            }
        }
        let first=heading_verse.unwrap_or_else(||d.verse_at(self.scroll-self.magnification.y/scale));
        scene.rects.push(([0.,0.,c.width,head],paper));
        if !self.immersive {
            let color=self.reading_options.as_ref().map_or_else(||c.ink(),|o|o.ink(c));
            let mut x=c.margin();
            // Anchor headings to the paragraph actually visible at the top.
            // A later paragraph with Latin must not leave an empty heading here.
            let widths = d.local_widths[first];
            let latin = reading::texts(&self.chapter.verses[first], c.trope)[1];
            let middle = if latin.trim().is_empty() { "Hebrew" } else { "Transliteration" };
            for (i,label) in ["Hebrew",middle,"English"].iter().enumerate() {
                if widths[i] <= 0. {continue;}
                let size=(c.size*0.57).clamp(4., 180.);
                let mut shape=fonts.shape(label,c.english_font,size,false)?;
                let width=shape.width();
                if width>widths[i] {
                    shape=fonts.shape(label,c.english_font,(size*widths[i]/width).max(4.),false)?;
                }
                let scale_x = (widths[i]/shape.width().max(0.01)).min(1.);
                scene.overlay.push(Placed{ x:x-shape.lo*scale_x,shape,baseline:self.inset_top+c.size*0.8,scale_x,color });
                x+=widths[i]+d.gap;
            }
        }
        Ok(scene)
    }

    fn update_reading_access(&mut self, z:f32, offset_y:f32) {
        let head = self.header();
        let d = self.document.as_ref().unwrap();
        let first_y = self.scroll - offset_y/z;
        let last_y = first_y + (self.layout.height-head)/z;
        let first = d.verse_at(first_y);
        let mut count=0;
        for (i,v) in self.chapter.verses.iter().enumerate().skip(first) {
            if d.starts[i]>=last_y { break; }
            let top=head+(d.starts[i]-self.scroll)*z+offset_y;
            let bottom=head+(d.ends[i]-self.scroll)*z+offset_y;
            if bottom>head && top<self.layout.height {
                let top=top.max(head);
                let bottom=bottom.min(self.layout.height);
                let mask = d.local_widths[i].map(|w|w>0.);
                if let Some(item)=self.visible.get_mut(count).filter(|item| item.index==i && item.reference==v.reference && item.paired) {
                    item.top=top;
                    item.bottom=bottom;
                } else {
                    self.visible.truncate(count);
                    self.visible.push(VisibleVerse{index:i,reference:v.reference.clone(),top,bottom,
                        text:format!("{}. {}",v.reference,texts_for_access(v,mask)),paired:true});
                }
                count+=1;
            }
        }
        self.visible.truncate(count);
    }
}
fn texts_for_access(v:&Verse,mask:[bool;3])->String {[(0,v.hebrew.as_str()),(1,v.plain.as_str()),(2,v.english.as_deref().unwrap_or(""))].into_iter().filter(|(i,t)|mask[*i]&&!t.is_empty()).map(|(_,t)|t).collect::<Vec<_>>().join(". ")}

#[cfg(test)]
mod anchor_geometry_proof {
    use super::*;
    #[test]
    fn source_row_under_pinch_stays_at_focus_through_grow_and_shrink() {
        let fonts = Fonts::load().unwrap();
        let chapter = parse_chapter(
            include_bytes!("../tests/fixtures/proverbs-21.json"),
            entry("Proverbs", 21).unwrap(),
        )
        .unwrap();
        for face in [0, 1] {
            let mut layout = Layout {
                width: 412.,
                height: 780.,
                size: 18.,
                density: 1.,
                face,
                trope: true,
                hebrew_font: 0,
                english_font: 1,
                columns: [true; 3],
                theme: 0,
            };
            let mut reader = Reader::new(chapter.clone(), 17, layout, &fonts).unwrap();
            for size in [22., 16., 20.] {
                reader.scene(&fonts).unwrap();
                let focus = 200.;
                let document_y = reader.scroll + focus - reader.header();
                let old = reader
                    .plans
                    .iter()
                    .find(|p| p.top <= document_y && p.top + p.plan.height > document_y)
                    .unwrap();
                let index = old.plan.index;
                let mut row_top = old.top;
                let (word, fraction) = old
                    .plan
                    .rows
                    .iter()
                    .find_map(|row| {
                        let height = reader.layout.line() * (1 + row.continuation.len()) as f32;
                        let result = if document_y < row_top + height {
                            Some((row.first, (document_y - row_top) / height))
                        } else {
                            None
                        };
                        row_top += height;
                        result
                    })
                    .unwrap();
                let selected = reader.selected;
                layout.size = size;
                reader.reflow_at(layout, &fonts, focus).unwrap();
                let new = &reader.plans[index];
                let mut row_top = new.top;
                let new_focus = new
                    .plan
                    .rows
                    .iter()
                    .find_map(|row| {
                        let height = reader.layout.line() * (1 + row.continuation.len()) as f32;
                        let result = if row.first <= word && word < row.end {
                            Some(reader.header() + row_top - reader.scroll + fraction * height)
                        } else {
                            None
                        };
                        row_top += height;
                        result
                    })
                    .unwrap();
                assert!(
                    (new_focus - focus).abs() < 0.01,
                    "focus moved from {focus} to {new_focus}"
                );
                assert_eq!(
                    reader.selected, selected,
                    "reflow must not select a different verse"
                );
            }
        }
    }
    #[test]
    fn high_zoom_reaches_last_source_in_long_chapter_without_fixed_scroll_cap() {
        let fonts = Fonts::load().unwrap();
        let chapter = parse_chapter(
            include_bytes!("../tests/fixtures/genesis-41.json"),
            entry("Genesis", 41).unwrap(),
        )
        .unwrap();
        let last = chapter.verses.last().unwrap().reference.clone();
        let c = Layout {
            width: 1080.,
            height: 2000.,
            size: 180.,
            density: 2.75,
            face: 1,
            trope: true,
            hebrew_font: 0,
            english_font: 1,
            columns: [true; 3],
            theme: 0,
        };
        let mut r = Reader::new(chapter, 1, c, &fonts).unwrap();
        r.move_scroll(1_000_000.);
        assert!(r.scroll > 200_000.);
        r.scene(&fonts).unwrap();
        assert!(
            r.visible.iter().any(|v| v.reference == last),
            "last source must be reachable at maximum zoom"
        );
        assert!((r.scroll - (r.height - c.height + r.header()).max(0.)).abs() < 0.01);
    }
}
