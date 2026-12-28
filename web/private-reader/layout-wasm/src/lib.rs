//! C-ABI wrapper for the Android screen layout planner used by the PWA.
//!
//! The planner is `reader_gpu::reading::build_comments`; this crate does not
//! call the separate native print paginator.

use reader_gpu::{reading, Chapter, Entry, Fonts, Layout, Verse, DEFAULT_HEBREW_FONT};
use serde::Deserialize;
use serde::Serialize;
use std::alloc::{alloc, dealloc, Layout as AllocationLayout};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr;
use std::slice;

const MAX_INPUT_BYTES: usize = 4_000_000;
const MAX_OUTPUT_BYTES: usize = 8_000_000;
const MAX_VERSES: usize = 300;
const MAX_COMMENTS: usize = 300;
const MAX_COMMENT_VERSES: usize = 300;
const FONT_COUNT: usize = 18;

thread_local! {
    // `Fonts` owns non-Sync shaping caches. A thread-local instance avoids
    // reloading the pinned font set for every request without requiring wasm
    // threads or a Sync implementation on the native planner.
    static FONTS: RefCell<Option<Fonts>> = RefCell::new(None);
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(default)]
    layout: LayoutInput,
    #[serde(default)]
    options: reading::Options,
    verses: Vec<Verse>,
    #[serde(default)]
    comments: Vec<CommentInput>,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct LayoutInput {
    width: f32,
    height: f32,
    size: f32,
    density: f32,
    face: usize,
    trope: bool,
    hebrew_font: usize,
    english_font: usize,
    columns: [bool; 3],
    theme: u8,
}

impl Default for LayoutInput {
    fn default() -> Self {
        Self {
            width: 360.,
            height: 640.,
            size: 20.,
            density: 1.,
            face: 0,
            trope: false,
            hebrew_font: DEFAULT_HEBREW_FONT,
            english_font: 1,
            columns: [true, true, false],
            theme: 0,
        }
    }
}

impl LayoutInput {
    fn into_native(self) -> Result<Layout, String> {
        if !self.width.is_finite()
            || !(16.0..=16_384.0).contains(&self.width)
            || !self.height.is_finite()
            || !(1.0..=16_384.0).contains(&self.height)
            || !self.size.is_finite()
            || !(4.0..=180.0).contains(&self.size)
            || !self.density.is_finite()
            || !(0.25..=8.0).contains(&self.density)
        {
            return Err("layout dimensions are outside supported bounds".into());
        }
        if self.face > 1 || self.hebrew_font >= FONT_COUNT || self.english_font >= FONT_COUNT {
            return Err("layout font selection is outside the bundled font table".into());
        }
        if self.theme > 2 || !self.columns.iter().any(|enabled| *enabled) {
            return Err("layout needs a supported theme and at least one column".into());
        }

        Ok(Layout {
            width: self.width,
            height: self.height,
            size: self.size,
            density: self.density,
            face: self.face,
            trope: self.trope,
            hebrew_font: self.hebrew_font,
            english_font: self.english_font,
            columns: self.columns,
            theme: self.theme,
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CommentInput {
    anchor: String,
    #[serde(default)]
    label: String,
    verses: Vec<Verse>,
}

#[derive(Debug, Serialize)]
struct LayoutSignature {
    schema: u8,
    height: f32,
    rows: Vec<LinePlacement>,
}

#[derive(Debug, Serialize)]
struct LinePlacement {
    /// Zero-based index into the request's top-level `verses` array.
    verse: usize,
    reference: String,
    /// 0 Hebrew, 1 transliteration, 2 English, 4 commentary.
    track: usize,
    /// Zero-based row ordinal within this verse and track, ordered by baseline.
    row: usize,
    /// Logical source text, reconstructed by glyph-cluster byte offset.
    text: String,
    x: f32,
    baseline: f32,
    /// Horizontal compression from the planner's `Placed::scale_x`.
    scale: f32,
}

#[derive(Debug, Serialize)]
struct ErrorSignature {
    error: String,
}

struct Piece {
    first_cluster: u32,
    text: String,
    x: f32,
    scale: f32,
}

struct Group {
    baseline: f32,
    pieces: Vec<Piece>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct GroupKey {
    verse: usize,
    track: usize,
    baseline_bits: u32,
}

fn build_signature(request: Request) -> Result<LayoutSignature, String> {
    if request.verses.len() > MAX_VERSES {
        return Err("verse count exceeds the layout input limit".into());
    }
    if request.comments.len() > MAX_COMMENTS {
        return Err("comment count exceeds the layout input limit".into());
    }
    let comment_verses = request
        .comments
        .iter()
        .try_fold(0usize, |count, comment| {
            count.checked_add(comment.verses.len())
        })
        .ok_or_else(|| "comment verse count overflow".to_owned())?;
    if comment_verses > MAX_COMMENT_VERSES {
        return Err("comment verse count exceeds the layout input limit".into());
    }

    let layout = request.layout.into_native()?;
    let chapter = Chapter {
        entry: Entry {
            book: String::new(),
            edition: String::new(),
            chapter: 0,
            file: String::new(),
            sha256: String::new(),
        },
        verses: request.verses,
        body_sha256: String::new(),
    };
    let comments = request
        .comments
        .into_iter()
        .map(|comment| reading::Comment {
            anchor: comment.anchor,
            label: comment.label,
            verses: comment.verses,
        })
        .collect::<Vec<_>>();

    FONTS.with(|fonts| {
        let mut fonts = fonts.borrow_mut();
        if fonts.is_none() {
            *fonts = Some(Fonts::load().map_err(|error| format!("font load failed: {error}"))?);
        }
        let fonts = fonts.as_ref().expect("font cache initialized");
        let document =
            reading::build_comments(&chapter, layout, &request.options, fonts, &comments)?;
        let rows = group_placements(&document, &chapter.verses)?;
        Ok(LayoutSignature {
            schema: 1,
            height: document.height,
            rows,
        })
    })
}

fn group_placements(
    document: &reading::Document,
    verses: &[Verse],
) -> Result<Vec<LinePlacement>, String> {
    let mut groups = HashMap::<GroupKey, Group>::new();
    for item in &document.items {
        let placed = &item.placed;
        if !placed.x.is_finite() || !placed.baseline.is_finite() || !placed.scale_x.is_finite() {
            return Err("shared screen planner returned a non-finite placement".into());
        }
        let Some(first_cluster) = placed.shape.glyphs.iter().map(|glyph| glyph.cluster).min()
        else {
            continue;
        };
        let baseline = if placed.baseline == 0.0 {
            0.0
        } else {
            placed.baseline
        };
        let key = GroupKey {
            verse: item.verse,
            track: item.track,
            baseline_bits: baseline.to_bits(),
        };
        let group = groups.entry(key).or_insert_with(|| Group {
            baseline,
            pieces: Vec::new(),
        });
        group.pieces.push(Piece {
            first_cluster,
            text: placed.shape.text.clone(),
            x: placed.x,
            scale: placed.scale_x,
        });
    }

    let mut groups = groups.into_iter().collect::<Vec<_>>();
    groups.sort_by(|(left_key, left), (right_key, right)| {
        left_key
            .verse
            .cmp(&right_key.verse)
            .then_with(|| left_key.track.cmp(&right_key.track))
            .then_with(|| left.baseline.total_cmp(&right.baseline))
    });

    let mut row_ordinals = HashMap::<(usize, usize), usize>::new();
    let mut rows = Vec::with_capacity(groups.len());
    for (key, mut group) in groups {
        let reference = verses
            .get(key.verse)
            .ok_or_else(|| "shared screen planner returned an unknown verse index".to_owned())?
            .reference
            .clone();
        group.pieces.sort_by_key(|piece| piece.first_cluster);
        let first = group
            .pieces
            .first()
            .ok_or_else(|| "shared screen planner returned an empty row".to_owned())?;
        if group.pieces.iter().any(|piece| {
            piece.x.to_bits() != first.x.to_bits() || piece.scale.to_bits() != first.scale.to_bits()
        }) {
            return Err("split line pieces disagree on their shared x or scale".into());
        }
        let x = first.x;
        let scale = first.scale;
        let text = logical_text(group.pieces);
        let row = row_ordinals.entry((key.verse, key.track)).or_default();
        rows.push(LinePlacement {
            verse: key.verse,
            reference,
            track: key.track,
            row: *row,
            text,
            x,
            baseline: group.baseline,
            scale,
        });
        *row += 1;
    }
    Ok(rows)
}

fn logical_text(mut pieces: Vec<Piece>) -> String {
    pieces.sort_by_key(|piece| piece.first_cluster);
    pieces.into_iter().map(|piece| piece.text).collect()
}

fn error_json(error: impl Into<String>) -> Vec<u8> {
    serde_json::to_vec(&ErrorSignature {
        error: error.into(),
    })
    .unwrap_or_else(|_| br#"{"error":"layout error"}"#.to_vec())
}

fn plan_json(bytes: &[u8]) -> Vec<u8> {
    let result = serde_json::from_slice::<Request>(bytes)
        .map_err(|error| format!("invalid layout JSON: {error}"))
        .and_then(build_signature);
    let output = match result {
        Ok(signature) => serde_json::to_vec(&signature)
            .unwrap_or_else(|_| error_json("could not encode layout result")),
        Err(error) => error_json(error),
    };
    if output.len() > MAX_OUTPUT_BYTES {
        error_json("layout output exceeds the output byte limit")
    } else {
        output
    }
}

fn allocation_layout(len: u32) -> Option<AllocationLayout> {
    (len != 0 && len as usize <= MAX_OUTPUT_BYTES)
        .then(|| AllocationLayout::from_size_align(len as usize, 1).ok())
        .flatten()
}

/// Allocate an input or output byte buffer in WASM linear memory.
#[no_mangle]
pub extern "C" fn reader_alloc(len: u32) -> u32 {
    let Some(layout) = allocation_layout(len) else {
        return 0;
    };
    // SAFETY: `reader_dealloc` uses the same byte-sized allocation layout.
    unsafe { alloc(layout) as usize as u32 }
}

/// Release a buffer returned by `reader_alloc` or `reader_layout`.
///
/// # Safety
/// `ptr` must be a live pointer returned by this module, and `len` must be the
/// original length passed to `reader_alloc` or packed by `reader_layout`.
#[no_mangle]
pub unsafe extern "C" fn reader_dealloc(ptr: u32, len: u32) {
    if ptr == 0 {
        return;
    }
    let Some(layout) = allocation_layout(len) else {
        return;
    };
    // SAFETY: guaranteed by the caller contract above.
    unsafe { dealloc(ptr as usize as *mut u8, layout) };
}

/// Plan screen placements from bounded UTF-8 JSON.
///
/// Returns `(output_len << 32) | output_ptr`; zero means an invalid pointer or
/// length, or failure to allocate the encoded result. A valid call with bad
/// JSON or unsupported layout values returns a small JSON object containing an
/// `error` string instead.
///
/// # Safety
/// `ptr` must refer to `len` readable bytes in this module's WASM memory.
#[no_mangle]
pub unsafe extern "C" fn reader_layout(ptr: u32, len: u32) -> u64 {
    if ptr == 0 || len == 0 || len as usize > MAX_INPUT_BYTES {
        return 0;
    }
    // SAFETY: guaranteed by the caller contract above.
    let input = unsafe { slice::from_raw_parts(ptr as usize as *const u8, len as usize) };
    let output = plan_json(input);
    if output.is_empty() || output.len() > MAX_OUTPUT_BYTES || output.len() > u32::MAX as usize {
        return 0;
    }
    let output_len = output.len() as u32;
    let output_ptr = reader_alloc(output_len);
    if output_ptr == 0 {
        return 0;
    }
    // SAFETY: `reader_alloc` returned a writable allocation of output_len bytes.
    unsafe {
        ptr::copy_nonoverlapping(
            output.as_ptr(),
            output_ptr as usize as *mut u8,
            output.len(),
        )
    };
    (u64::from(output_len) << 32) | u64::from(output_ptr)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paired_request_json() -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "layout": {
                "width": 1200.0,
                "height": 800.0,
                "size": 20.0,
                "density": 1.0,
                "face": 0,
                "trope": false,
                "hebrew_font": DEFAULT_HEBREW_FONT,
                "english_font": 1,
                "columns": [true, true, true],
                "theme": 0
            },
            "verses": [{
                "reference": "Genesis 1:1",
                "hebrew": "אָב־בֵּן עוֹלָם",
                "plain": "av־ben olam",
                "display": "av־ben olam",
                "english": "father and son",
                "h_words": ["אָב־בֵּן", "עוֹלָם"],
                "l_plain": ["av־ben", "olam"],
                "l_display": ["av־ben", "olam"]
            }]
        }))
        .expect("synthetic request serializes")
    }

    #[test]
    fn cluster_offsets_restore_logical_order_for_split_hebrew_rows() {
        let text = logical_text(vec![
            Piece {
                first_cluster: 7,
                text: "עולם".into(),
                x: 10.,
                scale: 1.,
            },
            Piece {
                first_cluster: 0,
                text: "שלום ".into(),
                x: 10.,
                scale: 1.,
            },
        ]);
        assert_eq!(text, "שלום עולם");
    }

    #[test]
    fn json_screen_plan_keeps_paired_hebrew_transliteration_and_english_rows() {
        let output = plan_json(&paired_request_json());
        let value: serde_json::Value =
            serde_json::from_slice(&output).expect("layout output is valid JSON");
        assert!(value.get("error").is_none(), "{value}");
        assert_eq!(value["schema"], 1);

        let rows = value["rows"].as_array().expect("rows array");
        assert_eq!(rows.iter().filter(|row| row["track"] == 0).count(), 1);
        assert_eq!(rows.iter().filter(|row| row["track"] == 1).count(), 1);
        let h = rows
            .iter()
            .find(|row| row["verse"] == 0 && row["track"] == 0 && row["row"] == 0)
            .expect("Hebrew row");
        let t = rows
            .iter()
            .find(|row| row["verse"] == 0 && row["track"] == 1 && row["row"] == 0)
            .expect("transliteration row");
        let e = rows
            .iter()
            .find(|row| row["verse"] == 0 && row["track"] == 2 && row["row"] == 0)
            .expect("English row");

        assert_eq!(h["reference"], "Genesis 1:1");
        assert_eq!(h["row"], t["row"]);
        assert_eq!(h["baseline"], t["baseline"]);
        let hebrew = h["text"].as_str().expect("Hebrew row text");
        let transliteration = t["text"].as_str().expect("transliteration row text");
        assert!(hebrew.contains("אָב־בֵּן"), "{hebrew}");
        assert!(hebrew.contains("עוֹלָם"), "{hebrew}");
        assert!(transliteration.contains("av־ben"), "{transliteration}");
        assert!(transliteration.contains("olam"), "{transliteration}");
        assert!(
            hebrew.find("אָב־בֵּן").unwrap() < hebrew.find("עוֹלָם").unwrap(),
            "{hebrew}"
        );
        assert!(
            transliteration.find("av־ben").unwrap() < transliteration.find("olam").unwrap(),
            "{transliteration}"
        );
        assert!(e["text"].as_str().unwrap().contains("father and son"));
    }

    #[test]
    fn json_screen_plan_compresses_english_without_unpairing_hebrew_rows() {
        let mut request: serde_json::Value =
            serde_json::from_slice(&paired_request_json()).expect("synthetic request JSON");
        request["layout"]["width"] = serde_json::json!(420.0);
        request["options"] = serde_json::json!({
            "compression_limit": 65,
            "english_hyphenation": false
        });
        request["verses"][0]["english"] = serde_json::json!(
            "a synthetic English sentence made deliberately longer so the shared planner compresses it into the available column while the two Hebrew and transliteration slots remain paired in one row"
        );

        let input = serde_json::to_vec(&request).expect("compressed request serializes");
        let output = plan_json(&input);
        let value: serde_json::Value =
            serde_json::from_slice(&output).expect("compressed layout output is valid JSON");
        assert!(value.get("error").is_none(), "{value}");
        let rows = value["rows"].as_array().expect("rows array");
        let hebrew_rows = rows
            .iter()
            .filter(|row| row["verse"] == 0 && row["track"] == 0)
            .collect::<Vec<_>>();
        let transliteration_rows = rows
            .iter()
            .filter(|row| row["verse"] == 0 && row["track"] == 1)
            .collect::<Vec<_>>();
        assert!(!hebrew_rows.is_empty());
        assert_eq!(hebrew_rows.len(), transliteration_rows.len());
        for hebrew in &hebrew_rows {
            let transliteration = transliteration_rows
                .iter()
                .find(|row| row["row"] == hebrew["row"])
                .expect("matching transliteration row");
            assert_eq!(hebrew["baseline"], transliteration["baseline"]);
        }

        let first_hebrew = hebrew_rows[0];
        let english = rows
            .iter()
            .find(|row| {
                row["verse"] == 0
                    && row["track"] == 2
                    && row["baseline"] == first_hebrew["baseline"]
            })
            .expect("English placement aligned with first paired row");
        let scale = english["scale"].as_f64().expect("English scale");
        assert!(scale > 0.0 && scale < 1.0, "English scale was {scale}");
    }

    #[test]
    fn invalid_layout_is_returned_as_bounded_json_error() {
        let output = plan_json(br#"{"layout":{"width":0},"verses":[]}"#);
        let value: serde_json::Value =
            serde_json::from_slice(&output).expect("error output is valid JSON");
        assert!(value["error"]
            .as_str()
            .is_some_and(|error| error.contains("dimensions")));
    }

    #[test]
    fn top_level_and_aggregate_comment_verse_caps_are_enforced() {
        let top_level = Request {
            layout: LayoutInput::default(),
            options: reading::Options::default(),
            verses: vec![Verse::default(); MAX_VERSES + 1],
            comments: vec![],
        };
        assert!(build_signature(top_level)
            .unwrap_err()
            .contains("verse count exceeds"));

        let comments = Request {
            layout: LayoutInput::default(),
            options: reading::Options::default(),
            verses: vec![],
            comments: vec![CommentInput {
                anchor: "Genesis 1:1".into(),
                label: String::new(),
                verses: vec![Verse::default(); MAX_COMMENT_VERSES + 1],
            }],
        };
        assert!(build_signature(comments)
            .unwrap_err()
            .contains("comment verse count exceeds"));
    }
}
