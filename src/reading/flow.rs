use super::*;
use std::{cell::RefCell, ops::Range, rc::Rc};

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(crate) struct Tail {
    pub widths: [f32; 3],
    pub used: [f32; 3],
    pub open: bool,
}

struct Lane {
    text: String,
    words: Vec<Range<usize>>,
    spans: Vec<(Range<usize>, Emphasis)>,
}

impl Lane {
    fn new(
        body: &str,
        words: Vec<Range<usize>>,
        label: Option<(&str, Emphasis)>,
        verse: &Verse,
        track: usize,
    ) -> Self {
        let mut text = String::new();
        let mut spans = Vec::new();
        if let Some((label, emphasis)) = label {
            text.push_str(label);
            spans.push((0..label.len(), emphasis));
            if !body.is_empty() {
                text.push('\u{a0}');
            }
        }
        let start = text.len();
        // Spreadsheet cells can contain tabs or manual line breaks. No
        // outline is needed for them. Keep offsets stable for footnotes,
        // selection and emphasis, and keep the original copy text intact.
        text.extend(
            body.chars()
                .map(|ch| if ch.is_ascii_control() { ' ' } else { ch }),
        );
        for span in &verse.bold[track] {
            if span.start < span.end
                && body.is_char_boundary(span.start)
                && body.is_char_boundary(span.end)
            {
                spans.push((start + span.start..start + span.end, Emphasis::Bold));
            }
        }
        for (note, item) in verse.footnotes[track].iter().enumerate() {
            let span = &item.span;
            if span.start < span.end
                && body.is_char_boundary(span.start)
                && body.is_char_boundary(span.end)
            {
                spans.push((
                    start + span.start..start + span.end,
                    Emphasis::Footnote(note),
                ));
            }
        }
        let words = words
            .into_iter()
            .map(|r| start + r.start..start + r.end)
            .collect();
        Self { text, words, spans }
    }

    fn range(&self, first: usize, end: usize) -> Range<usize> {
        let start = if first == 0 {
            0
        } else {
            self.words[first].start
        };
        let end = if end == 0 {
            self.text.len()
        } else {
            self.words[end - 1].end
        };
        start..end
    }
}

fn words(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = None;
    for (offset, c) in text.char_indices() {
        if c.is_whitespace() && c != '\u{a0}' {
            if let Some(at) = start.take() {
                ranges.push(at..offset);
            }
        } else {
            start.get_or_insert(offset);
        }
    }
    if let Some(at) = start {
        ranges.push(at..text.len());
    }
    ranges
}

fn pieces(text: &str, range: Range<usize>) -> Vec<Range<usize>> {
    let mut start = range.start;
    text[range.clone()]
        .split_inclusive('־')
        .map(|part| {
            let end = start + part.len();
            let r = start..end;
            start = end;
            r
        })
        .collect()
}

fn text_ranges(verse: &Verse, trope: bool) -> (String, [Vec<Range<usize>>; 2], bool) {
    let hebrew = &verse.hebrew;
    let mut source = words(hebrew);
    let plain = if trope && !verse.display.trim().is_empty() {
        &verse.l_display
    } else {
        &verse.l_plain
    };
    let proved = source.len() >= verse.h_words.len()
        && !verse.h_words.is_empty()
        && plain.len() == verse.h_words.len()
        && source
            .iter()
            .zip(&verse.h_words)
            .all(|(r, word)| &hebrew[r.clone()] == word);
    // A curated paragraph can have an exact reading and no per-word map.
    // Keep that reading verbatim and wrap the two lanes independently. In
    // particular, do not manufacture empty Latin ranges for every Hebrew word.
    if !proved {
        let latin = texts(verse, trope)[1];
        return (latin.to_owned(), [source, words(latin)], false);
    }
    let mut latin = String::new();
    let mut latin_words = Vec::with_capacity(source.len());
    source.truncate(verse.h_words.len());
    for (i, word) in plain.iter().enumerate() {
        if i > 0 {
            latin.push(' ');
        }
        let at = latin.len();
        latin.push_str(word);
        latin_words.push(at..latin.len());
    }

    let mut pairs = [Vec::new(), Vec::new()];
    for (h, l) in source.into_iter().zip(latin_words) {
        let h_parts = pieces(hebrew, h.clone());
        let l_parts = pieces(&latin, l.clone());
        if h_parts.len() > 1 && h_parts.len() == l_parts.len() {
            pairs[0].extend(h_parts);
            pairs[1].extend(l_parts);
        } else {
            pairs[0].push(h);
            pairs[1].push(l);
        }
    }
    // A paragraph sign remains part of the source line, outside the word map.
    if let Some(last) = pairs[0].last_mut() {
        last.end = hebrew.trim_end().len();
    }
    (latin, pairs, true)
}

struct Line {
    offset: usize,
    shape: Rc<Shape>,
    scale: f32,
}

impl Line {
    fn width(&self) -> f32 {
        measure(&self.shape) * self.scale
    }
}

fn measure(shape: &Shape) -> f32 {
    shape.hi.max(shape.advance) - shape.lo.min(0.)
}

const UNPAIRED_UNLIMITED_TARGET_SCALE: f32 = 0.35;
const MIN_PAIRED_TRANSLITERATION_SCALE: f32 = 0.35;

// Without mapped Hebrew words, an unlimited transliteration line still needs
// a readable packing target. A single overlong word may shrink further below.
fn transliteration_minimum(options: &Options, hebrew_fallback: bool, paired: bool) -> f32 {
    if hebrew_fallback {
        1.
    } else {
        options.transliteration_compression_limit.map_or_else(
            || {
                if paired {
                    0.
                } else {
                    UNPAIRED_UNLIMITED_TARGET_SCALE
                }
            },
            |_| options.minimum_transliteration_scale(),
        )
    }
}

fn transliteration_fits(
    width: f32,
    available: f32,
    options: &Options,
    hebrew_fallback: bool,
    paired: bool,
) -> bool {
    width * transliteration_minimum(options, hebrew_fallback, paired) <= available
}

fn transliteration_scale(
    width: f32,
    available: f32,
    options: &Options,
    hebrew_fallback: bool,
    paired: bool,
    units: usize,
) -> Option<f32> {
    let scale = (available / width.max(0.01)).min(1.);
    let minimum = if !paired
        && units == 1
        && !hebrew_fallback
        && options.transliteration_compression_limit.is_none()
    {
        0.
    } else {
        transliteration_minimum(options, hebrew_fallback, paired)
    };
    if scale + 0.0001 < minimum {
        None
    } else {
        Some(scale)
    }
}

/// Keep a mapped transliteration word on its matching Hebrew row while
/// honoring the selected compression limit. An indivisible word that cannot
/// fit at that limit gets the existing emergency scale, down to 35%, so it
/// stays paired and the client can show its selected-cap warning.
fn paired_transliteration_scale(
    width: f32,
    available: f32,
    options: &Options,
    hebrew_fallback: bool,
    words: usize,
) -> Option<f32> {
    let selected = transliteration_scale(width, available, options, hebrew_fallback, true, words);
    let scale = match selected {
        Some(scale) => scale,
        None if words == 1 => (available / width.max(0.01)).min(1.),
        None => return None,
    };
    (scale.is_finite() && scale + 0.0001 >= MIN_PAIRED_TRANSLITERATION_SCALE).then_some(scale)
}

fn line_word_count(lane: &Lane, line: &Line) -> usize {
    let end = line.offset + line.shape.text.len();
    lane.words
        .iter()
        .filter(|word| word.start >= line.offset && word.end <= end)
        .count()
        .max(1)
}

fn wrap_uncompressed(
    line: &Line,
    font: usize,
    rtl: bool,
    f: &Fonts,
    c: Layout,
    width: f32,
) -> Result<Vec<Line>> {
    let c = Layout {
        size: line.shape.size,
        ..c
    };
    let fragments = wrap(&line.shape.text, font, rtl, f, c, width, None)?;
    let mut offset = line.offset;
    let mut rows = Vec::with_capacity(fragments.len().max(1));
    for fragment in fragments {
        let text = fragment.text;
        let shaped = shape(f, &text, font, c.size, rtl)?;
        rows.push(Line {
            offset,
            shape: Rc::new(shaped),
            scale: 1.,
        });
        offset += text.len();
    }
    if rows.is_empty() {
        rows.push(Line {
            offset: line.offset,
            shape: Rc::clone(&line.shape),
            scale: 1.,
        });
    }
    Ok(rows)
}

// Distribute a small amount of slack at real spaces on continuing Hebrew
// lines. Never scale the outlines or move a vowel away from its base cluster.
// Keep short final lines ragged and do not perturb mixed-direction quotations.
pub(crate) fn fill_hebrew_line(shape: &Shape, width: f32) -> Option<Shape> {
    let slack = width - shape.width();
    if slack < 0.5
        || !shape.text.chars().any(|c| ('א'..='ת').contains(&c))
        || shape
            .text
            .chars()
            .any(|c| c.is_alphabetic() && !('\u{0590}'..='\u{05ff}').contains(&c))
    {
        return None;
    }
    // Wrapped runs can end with a separator. Stretch internal word gaps only.
    let text = shape.text.trim_end();
    let leading = text.len() - text.trim_start().len();
    let spaces: Vec<usize> = text
        .match_indices(' ')
        .filter_map(|(i, _)| (i > leading).then_some(i))
        .collect();
    if spaces.is_empty() {
        return None;
    }
    let per_gap = (slack / spaces.len() as f32).min(0.32 * shape.size);
    let mut line = shape.clone();
    for g in &mut line.glyphs {
        let after = spaces.partition_point(|s| *s < g.cluster as usize);
        g.x += per_gap * (spaces.len() - after) as f32;
    }
    line.hi += per_gap * spaces.len() as f32;
    line.advance += per_gap * spaces.len() as f32;
    Some(line)
}

fn longest(
    start: usize,
    stop: usize,
    mut fits: impl FnMut(usize) -> Result<bool>,
) -> Result<usize> {
    let mut left = start;
    let mut step = 1;
    let mut right = (left + step).min(stop);
    while right > left && fits(right)? {
        left = right;
        step *= 2;
        right = (left + step).min(stop);
    }
    while right.saturating_sub(left) > 1 {
        let mid = (left + right) / 2;
        if fits(mid)? {
            left = mid;
        } else {
            right = mid;
        }
    }
    Ok(left)
}

type Row = [Option<Line>; 3];

pub(super) struct Flow {
    lanes: [Lane; 3],
    rows: Vec<Row>,
    pub tail: Tail,
    pub joined: bool,
    inset: [f32; 3],
    widths: [f32; 3],
}

impl Flow {
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn new(
        v: &Verse,
        index: usize,
        c: Layout,
        f: &Fonts,
        widths: [f32; 3],
        prior: Tail,
        options: &Options,
        marker_style: Option<Emphasis>,
    ) -> Result<Self> {
        let (mut latin, [hebrew_words, mut latin_words], paired) = text_ranges(v, c.trope);
        let latin_fallback =
            widths[1] > 0. && texts(v, c.trope)[1].trim().is_empty() && !v.hebrew.trim().is_empty();
        let paired_lanes = paired && widths[0] > 0. && widths[1] > 0.;
        if latin_fallback {
            latin = v.hebrew.clone();
            latin_words = hebrew_words.clone();
        }
        let english = v.english.as_deref().unwrap_or("");
        let sizes: [f32; 3] = std::array::from_fn(|track| options.track_size(c, track));
        let count = hebrew_words.len();
        let labels = std::array::from_fn::<_, 3, _>(|i| marker(v, index, i));
        let mut lanes: [Lane; 3] = [
            (v.hebrew.as_str(), hebrew_words),
            (&latin, latin_words),
            (english, words(english)),
        ]
        .into_iter()
        .enumerate()
        .map(|(track, (body, words))| {
            Lane::new(
                body,
                words,
                marker_style
                    .filter(|_| !body.trim().is_empty())
                    .map(|style| (labels[track].as_str(), style)),
                v,
                track,
            )
        })
        .collect::<Vec<_>>()
        .try_into()
        .ok()
        .unwrap();

        let minimum = options.minimum_english_scale();
        let first_english_end = lanes[2].words.first().map(|word| word.end);
        let hyphens = crate::english::break_points(
            &lanes[2].text,
            options.english_hyphenation && widths[2] > 0.,
        );
        if widths[2] > 0. {
            let en = &mut lanes[2];
            let mut units = Vec::new();
            for (i, word) in en.words.iter().enumerate() {
                let first = hyphens.partition_point(|at| *at <= word.start);
                let last = hyphens.partition_point(|at| *at < word.end);
                let mut start = word.start;
                for &at in &hyphens[first..last] {
                    units.push(start..at);
                    start = at;
                }
                let lead = if i == 0 { 0 } else { word.start };
                if first == last
                    && minimum > 0.
                    && measure(&shape(
                        f,
                        &en.text[lead..word.end],
                        font(c, 2),
                        sizes[2],
                        false,
                    )?) * minimum
                        > widths[2]
                {
                    units.extend(
                        en.text[word.clone()]
                            .grapheme_indices(true)
                            .map(|(at, text)| word.start + at..word.start + at + text.len()),
                    );
                } else {
                    units.push(start..word.end);
                }
            }
            en.words = units;
        }
        let first_english_word = first_english_end.map_or(0, |end| {
            lanes[2].words.partition_point(|unit| unit.end <= end)
        });
        // Line fitting often measures the same span several times before
        // placing it. Share its exact pixel-size shape within this verse.
        let measured: [RefCell<HashMap<(usize, usize), Rc<Shape>>>; 3] =
            std::array::from_fn(|_| RefCell::new(HashMap::new()));
        let get = |track: usize, range: Range<usize>| -> Result<Line> {
            let key = (range.start, range.end);
            let mut cache = measured[track].borrow_mut();
            let shaped = match cache.get(&key) {
                Some(shaped) => Rc::clone(shaped),
                None => {
                    let shown = crate::english::shown(
                        &lanes[track].text,
                        range.start,
                        range.end,
                        if track == 2 { &hyphens } else { &[] },
                    );
                    let latin_fallback = track == 1 && latin_fallback;
                    let shaped = Rc::new(shape(
                        f,
                        &shown,
                        if latin_fallback {
                            c.hebrew_font
                        } else {
                            font(c, track)
                        },
                        sizes[track],
                        track == 0 || latin_fallback,
                    )?);
                    if range.len() <= 384 && cache.len() < 256 {
                        cache.insert(key, Rc::clone(&shaped));
                    }
                    shaped
                }
            };
            Ok(Line {
                offset: range.start,
                shape: shaped,
                scale: 1.,
            })
        };
        let mut joined = prior.open && prior.widths == widths;
        let mut inset = std::array::from_fn(|track| {
            let used = prior.used[track];
            if used > 0. {
                used + sizes[track] * 0.38
            } else {
                0.
            }
        });
        if joined {
            for (track, width) in widths.into_iter().enumerate().filter(|(_, w)| *w > 0.) {
                let end = if track == 2 {
                    first_english_word
                } else {
                    lanes[track].words.len().min(1)
                };
                let range = lanes[track].range(0, end);
                if get(track, range)?.width() > width - inset[track] {
                    joined = false;
                    break;
                }
            }
        }
        if !joined {
            inset = [0.; 3];
        }
        let capacity =
            |track: usize, row: usize| widths[track] - if row == 0 { inset[track] } else { 0. };
        let mut rows = Vec::<Row>::new();
        if !paired_lanes {
            // Keep verse starts synchronized, without inferring a word-to-word
            // correspondence. Only visible lanes contribute rows and labels.
            for track in 0..2 {
                if widths[track] <= 0. {
                    continue;
                }
                let mut first = 0;
                let mut r = 0;
                let lane = &lanes[track];
                while first < lane.words.len() {
                    let end = longest(first, lane.words.len(), |end| {
                        let width = get(track, lane.range(first, end))?.width();
                        Ok(if track == 1 {
                            transliteration_fits(
                                width,
                                capacity(track, r),
                                options,
                                latin_fallback,
                                false,
                            )
                        } else {
                            width <= capacity(track, r)
                        })
                    })?
                    .max(first + 1);
                    let mut line = get(track, lane.range(first, end))?;
                    if track == 1 {
                        if let Some(scale) = transliteration_scale(
                            line.width(),
                            capacity(track, r),
                            options,
                            latin_fallback,
                            false,
                            end - first,
                        ) {
                            line.scale = scale;
                            if r == rows.len() {
                                rows.push([None, None, None]);
                            }
                            rows[r][track] = Some(line);
                            r += 1;
                        } else {
                            for fragment in wrap_uncompressed(
                                &line,
                                if latin_fallback {
                                    c.hebrew_font
                                } else {
                                    font(c, track)
                                },
                                latin_fallback,
                                f,
                                c,
                                capacity(track, r),
                            )? {
                                if r == rows.len() {
                                    rows.push([None, None, None]);
                                }
                                rows[r][track] = Some(fragment);
                                r += 1;
                            }
                        }
                    } else {
                        line.scale = (capacity(track, r) / line.width().max(0.01)).min(1.);
                        if r == rows.len() {
                            rows.push([None, None, None]);
                        }
                        rows[r][track] = Some(line);
                        r += 1;
                    }
                    first = end;
                }
            }
        } else if paired_lanes {
            let mut first = 0;
            while first < count {
                let r = rows.len();
                let end = longest(first, count, |end| {
                    for track in 0..2 {
                        if widths[track] > 0. {
                            let width = get(track, lanes[track].range(first, end))?.width();
                            let fits = if track == 1 {
                                paired_transliteration_scale(
                                    width,
                                    capacity(track, r),
                                    options,
                                    latin_fallback,
                                    end - first,
                                )
                                .is_some()
                            } else {
                                width <= capacity(track, r)
                            };
                            if !fits {
                                return Ok(false);
                            }
                        }
                    }
                    Ok(true)
                })?
                .max(first + 1);
                let mut row = [None, None, None];
                for track in 0..2 {
                    if widths[track] == 0. {
                        continue;
                    }
                    let mut line = get(track, lanes[track].range(first, end))?;
                    if track == 0 {
                        line.scale = (capacity(track, r) / line.width().max(0.01)).min(1.);
                    }
                    row[track] = Some(line);
                }
                rows.push(row);
                first = end;
            }
        }
        if paired_lanes {
            let mut expanded = Vec::with_capacity(rows.len());
            for (r, mut row) in rows.into_iter().enumerate() {
                let Some(mut line) = row[1].take() else {
                    return Err(
                        "A paired Hebrew row is missing its transliteration placement".into(),
                    );
                };
                let Some(scale) = paired_transliteration_scale(
                    line.width(),
                    capacity(1, r),
                    options,
                    latin_fallback,
                    line_word_count(&lanes[1], &line),
                ) else {
                    return Err(format!(
                        "A paired transliteration word {:?} cannot fit at the minimum readable scale (width {:.2}, available {:.2})",
                        line.shape.text,
                        line.width(),
                        capacity(1, r),
                    ));
                };
                line.scale = scale;
                row[1] = Some(line);
                expanded.push(row);
            }
            rows = expanded;
        }
        let shared = rows.len();
        let mut first = 0;
        let en = &lanes[2];
        if widths[2] > 0. {
            let prefer_word = |start: usize, end: usize, required: usize| -> Result<usize> {
                if end <= start || hyphens.binary_search(&en.words[end - 1].end).is_err() {
                    return Ok(end);
                }
                if let Some(natural) = (required.max(start + 1)..end)
                    .rev()
                    .find(|n| hyphens.binary_search(&en.words[n - 1].end).is_err())
                {
                    if get(2, en.range(start, natural))?.width()
                        >= get(2, en.range(start, end))?.width() * 0.84
                    {
                        return Ok(natural);
                    }
                }
                Ok(end)
            };
            let mut needed = vec![en.words.len(); shared + 1];
            for r in (0..shared).rev() {
                let end = needed[r + 1];
                let taken = longest(0, end, |take| {
                    Ok(get(2, en.range(end - take, end))?.width() * minimum <= capacity(2, r))
                })?;
                needed[r] = end - taken;
            }
            let complete = needed[0] == 0;
            for (r, row) in rows.iter_mut().enumerate() {
                let left = en.words.len() - first;
                if left == 0 {
                    break;
                }
                let joined_minimum = if joined && r == 0 {
                    first_english_word
                } else {
                    0
                };
                let reserve = (shared - r - 1).min(left - 1);
                let maximum = (en.words.len() - reserve)
                    .max(needed[r + 1])
                    .max(joined_minimum);
                let end = longest(first, maximum, |end| {
                    Ok(get(2, en.range(first, end))?.width() * minimum <= capacity(2, r))
                })?;
                let end = if complete && end > first && r + 1 < shared {
                    let total = get(2, en.range(first, en.words.len()))?.width();
                    let remaining_width: f32 = (r..shared).map(|i| capacity(2, i)).sum();
                    let available = capacity(2, r);
                    let desired = total * available / remaining_width;
                    let lower = longest(first, end, |end| {
                        Ok(get(2, en.range(first, end))?.width() <= desired)
                    })?
                    .max(first + 1)
                    .max(needed[r + 1])
                    .max(joined_minimum)
                    .min(end);
                    // Always choosing the earlier break makes the last line
                    // carry the accumulated difference from the target widths.
                    let upper = (lower + 1).min(end);
                    let cost = |cut: usize| -> Result<f32> {
                        let width = get(2, en.range(first, cut))?.width();
                        let hyphen = hyphens.binary_search(&en.words[cut - 1].end).is_ok();
                        Ok((width - desired).abs() + if hyphen { available * 0.035 } else { 0. })
                    };
                    if upper > lower && cost(upper)? < cost(lower)? {
                        upper
                    } else {
                        lower
                    }
                } else {
                    prefer_word(first, end, joined_minimum.max(first))?
                };
                if first < end {
                    let mut line = get(2, en.range(first, end))?;
                    line.scale = (capacity(2, r) / line.width().max(0.01)).min(1.);
                    row[2] = Some(line);
                    first = end;
                } else if first == 0 {
                    // The leading label belongs with the first English word.
                    // Leave this row for Hebrew and continue on the next one.
                    continue;
                }
            }
            let scale = rows
                .iter()
                .filter_map(|row| row[2].as_ref())
                .fold(1.0, |scale, line| f32::min(scale, line.scale));
            for line in rows.iter_mut().filter_map(|row| row[2].as_mut()) {
                line.scale = scale;
            }
            // Overflow lines use the same scale as the aligned lines.
            while !hyphens.is_empty() && first < en.words.len() {
                let available = capacity(2, rows.len());
                let end = longest(first, en.words.len(), |end| {
                    Ok(get(2, en.range(first, end))?.width() * scale <= available)
                })?;
                if end == first {
                    break;
                }
                let end = prefer_word(first, end, first)?;
                let mut line = get(2, en.range(first, end))?;
                line.scale = scale;
                rows.push([None, None, Some(line)]);
                first = end;
            }
            if first < en.words.len() {
                let start = en.range(first, first + 1).start;
                let mut offset = start;
                if joined && rows.is_empty() {
                    if let Some(line) = wrap(
                        &en.text[start..],
                        font(c, 2),
                        false,
                        f,
                        c,
                        capacity(2, 0) / scale,
                        None,
                    )?
                    .into_iter()
                    .next()
                    {
                        offset += line.text.len();
                        rows.push([
                            None,
                            None,
                            Some(Line {
                                offset: start,
                                shape: Rc::new(line),
                                scale,
                            }),
                        ]);
                    }
                }
                for shaped in wrap(
                    &en.text[offset..],
                    font(c, 2),
                    false,
                    f,
                    c,
                    widths[2] / scale,
                    None,
                )? {
                    let len = shaped.text.len();
                    rows.push([
                        None,
                        None,
                        Some(Line {
                            offset,
                            shape: Rc::new(shaped),
                            scale,
                        }),
                    ]);
                    offset += len;
                }
            }
        }
        if rows.is_empty() {
            rows.push([None, None, None]);
            for track in 0..3 {
                if widths[track] > 0. && !lanes[track].text.is_empty() {
                    let mut line = get(track, 0..lanes[track].text.len())?;
                    line.scale = (capacity(track, 0) / line.width().max(0.01)).min(1.);
                    rows[0][track] = Some(line);
                }
            }
        }
        let used = std::array::from_fn(|track| {
            rows.last().unwrap()[track].as_ref().map_or(0., Line::width)
                + if rows.len() == 1 { inset[track] } else { 0. }
        });
        let tail = Tail {
            widths,
            used,
            // A Latin continuation occupies its own line. The next paired
            // verse must not start beside the preceding verse's last word.
            open: (shared == 0 || shared == rows.len())
                && (!paired_lanes
                    || rows
                        .last()
                        .is_some_and(|r| r[0].is_some() && r[1].is_some())),
        };
        Ok(Self {
            lanes,
            rows,
            tail,
            joined,
            inset,
            widths,
        })
    }

    pub fn place(
        &self,
        verse: usize,
        first_row: f32,
        gap: f32,
        c: Layout,
        f: &Fonts,
        color: [f32; 4],
        items: &mut Vec<Item>,
    ) -> Result<()> {
        for (i, row) in self.rows.iter().enumerate() {
            for (track, line) in row
                .iter()
                .enumerate()
                .filter_map(|(i, l)| Some((i, l.as_ref()?)))
            {
                if line.shape.glyphs.is_empty() {
                    continue;
                }
                let inset = if i == 0 { self.inset[track] } else { 0. };
                let width = self.widths[track] - inset;
                let x = left(self.widths, track, c, gap) + if track == 0 { 0. } else { inset };
                let marker = &self.lanes[track].spans;
                let start = line.offset;
                let end = start + line.shape.text.len();
                let mut bounds = vec![start, end];
                for (span, _) in marker
                    .iter()
                    .filter(|(span, _)| span.start < end && start < span.end)
                {
                    bounds.extend([span.start.max(start), span.end.min(end)]);
                }
                bounds.sort_unstable();
                bounds.dedup();
                let spans = bounds
                    .windows(2)
                    .map(|p| Span {
                        start: p[0] - start,
                        end: p[1] - start,
                        verse,
                        emphasis: marker
                            .iter()
                            .rev()
                            .find(|(r, _)| r.contains(&p[0]))
                            .map_or(Emphasis::Plain, |(_, style)| *style),
                    })
                    .collect::<Vec<_>>();
                let before = items.len();
                let filled = if track == 0
                    && line.scale >= 1.
                    && self.rows.get(i + 1).is_some_and(|next| next[0].is_some())
                {
                    fill_hebrew_line(&line.shape, width)
                } else {
                    None
                };
                split_shape(
                    filled.as_ref().unwrap_or(&line.shape),
                    &spans,
                    track,
                    first_row + i as f32,
                    x,
                    width / line.scale,
                    f,
                    color,
                    items,
                )?;
                for item in &mut items[before..] {
                    item.placed.x = x + (item.placed.x - x) * line.scale;
                    item.placed.scale_x = line.scale;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paired_long_word_case(
        fonts: &Fonts,
        transliteration_limit: Option<u8>,
        width_ratio: f32,
    ) -> (Result<Flow>, Options) {
        let c = Layout {
            width: 294.,
            height: 640.,
            size: 18.,
            density: 1.,
            face: 0,
            trope: false,
            hebrew_font: DEFAULT_HEBREW_FONT,
            english_font: 1,
            columns: [true, true, true],
            theme: 0,
        };
        let hebrew = "אָב־בֵּן";
        let transliteration = "extraordinaryreadingword";
        let verse = Verse {
            reference: "Book 1:1".into(),
            hebrew: hebrew.into(),
            plain: transliteration.into(),
            display: transliteration.into(),
            english: Some("and".into()),
            h_words: vec![hebrew.into()],
            l_plain: vec![transliteration.into()],
            l_display: vec![transliteration.into()],
            ..Verse::default()
        };
        let hebrew_width = measure(&fonts.shape(hebrew, c.hebrew_font, c.size, true).unwrap());
        let transliteration_width = measure(
            &fonts
                .shape(transliteration, c.font(), c.size, false)
                .unwrap(),
        );
        let options = Options {
            transliteration_compression_limit: transliteration_limit,
            ..Options::default()
        };
        let widths = [
            hebrew_width * 1.25,
            transliteration_width * width_ratio,
            90.,
        ];
        (
            Flow::new(&verse, 0, c, fonts, widths, Tail::default(), &options, None),
            options,
        )
    }

    fn paired_multiple_long_words_case(fonts: &Fonts) -> (Result<Flow>, Options, f32, f32) {
        let c = Layout {
            width: 294.,
            height: 640.,
            size: 18.,
            density: 1.,
            face: 0,
            trope: false,
            hebrew_font: DEFAULT_HEBREW_FONT,
            english_font: 1,
            columns: [true, true, true],
            theme: 0,
        };
        let hebrew_words = ["אָב־בֵּן", "עוֹלָם"];
        let transliteration_word = "extraordinaryreadingword";
        let hebrew = hebrew_words.join(" ");
        let transliterations = vec![transliteration_word, transliteration_word];
        let latin = transliterations.join(" ");
        let verse = Verse {
            reference: "Book 1:1".into(),
            hebrew: hebrew.clone(),
            plain: latin.clone(),
            display: latin,
            english: Some("and made".into()),
            h_words: hebrew_words.into_iter().map(str::to_owned).collect(),
            l_plain: transliterations
                .iter()
                .map(|word| (*word).to_owned())
                .collect(),
            l_display: transliterations
                .iter()
                .map(|word| (*word).to_owned())
                .collect(),
            ..Verse::default()
        };
        let hebrew_width = measure(&fonts.shape(&hebrew, c.hebrew_font, c.size, true).unwrap());
        let transliteration_width = measure(
            &fonts
                .shape(transliteration_word, c.font(), c.size, false)
                .unwrap(),
        );
        let combined_transliteration_width = measure(
            &fonts
                .shape(&transliterations.join(" "), c.font(), c.size, false)
                .unwrap(),
        );
        let options = Options {
            transliteration_compression_limit: None,
            ..Options::default()
        };
        let paired_widths = [hebrew_width * 1.25, transliteration_width * 0.50, 200.];
        (
            Flow::new(
                &verse,
                0,
                c,
                fonts,
                paired_widths,
                Tail::default(),
                &options,
                None,
            ),
            options,
            transliteration_width,
            combined_transliteration_width,
        )
    }

    #[test]
    fn trailing_latin_continuation_closes_the_line_for_the_next_verse() {
        let fonts = Fonts::load().unwrap();
        let c = Layout {
            width: 320.,
            height: 480.,
            size: 20.,
            density: 1.,
            face: 0,
            trope: false,
            hebrew_font: 0,
            english_font: 1,
            columns: [true, true, false],
            theme: 0,
        };
        let word = "thisisalongwordneedinganotherline";
        let v = Verse {
            reference: "Book 1:1".into(),
            hebrew: "א".into(),
            h_words: vec!["א".into()],
            plain: word.into(),
            l_plain: vec![word.into()],
            ..Verse::default()
        };
        let flow = Flow::new(
            &v,
            0,
            c,
            &fonts,
            [140., 140., 0.],
            Tail::default(),
            &Options::default(),
            None,
        )
        .unwrap();
        assert!(flow.len() > 1 && flow.rows.last().unwrap()[0].is_none());
        assert!(!flow.tail.open);
    }

    #[test]
    fn transliteration_limit_is_independent_of_english_limit() {
        let options = Options {
            compression_limit: Some(35),
            transliteration_compression_limit: Some(0),
            ..Options::default()
        };
        assert!((options.minimum_english_scale() - 0.65).abs() < 0.001);
        assert!((options.minimum_transliteration_scale() - 1.).abs() < 0.001);

        let options = Options {
            compression_limit: Some(0),
            transliteration_compression_limit: Some(65),
            ..Options::default()
        };
        assert!((options.minimum_english_scale() - 1.).abs() < 0.001);
        assert!((options.minimum_transliteration_scale() - 0.35).abs() < 0.001);
    }

    #[test]
    fn transliteration_scale_obeys_its_limit_and_preserves_hebrew_fallback() {
        let options = Options {
            transliteration_compression_limit: Some(0),
            ..Options::default()
        };
        assert_eq!(
            transliteration_scale(100., 75., &options, false, true, 1),
            None
        );

        let options = Options {
            transliteration_compression_limit: Some(35),
            ..Options::default()
        };
        assert_eq!(
            transliteration_scale(100., 75., &options, false, true, 2),
            Some(0.75)
        );
        assert_eq!(
            transliteration_scale(100., 60., &options, false, true, 1),
            None
        );

        let options = Options {
            transliteration_compression_limit: None,
            ..Options::default()
        };
        assert_eq!(
            transliteration_scale(100., 30., &options, false, true, 3),
            Some(0.3)
        );
        assert_eq!(
            transliteration_scale(100., 30., &options, false, false, 2),
            None
        );
        assert_eq!(
            transliteration_scale(100., 30., &options, false, false, 1),
            Some(0.3)
        );
        assert_eq!(
            transliteration_scale(100., 75., &options, true, false, 1),
            None
        );
        assert!((transliteration_minimum(&options, false, true) - 0.).abs() < 0.001);
        assert!((transliteration_minimum(&options, false, false) - 0.35).abs() < 0.001);
    }

    #[test]
    fn transliteration_fit_uses_paired_or_standalone_targets() {
        let options = Options {
            transliteration_compression_limit: Some(35),
            ..Options::default()
        };
        assert!(transliteration_fits(150., 100., &options, false, true));
        assert!(!transliteration_fits(160., 100., &options, false, true));

        let options = Options {
            transliteration_compression_limit: None,
            ..Options::default()
        };
        assert!(transliteration_fits(100_000., 100., &options, false, true));
        assert!(transliteration_fits(285., 100., &options, false, false));
        assert!(!transliteration_fits(286., 100., &options, false, false));

        let options = Options {
            transliteration_compression_limit: Some(0),
            ..Options::default()
        };
        assert!(!transliteration_fits(101., 100., &options, false, false));
    }

    #[test]
    fn paired_long_transliteration_stays_on_its_hebrew_row_under_zero_and_capped_limits() {
        let fonts = Fonts::load().unwrap();
        for limit in [Some(0), Some(35)] {
            let (flow, options) = paired_long_word_case(&fonts, limit, 0.50);
            let flow = flow.expect("word fits above the paired emergency floor");
            assert_eq!(flow.rows.len(), 1);
            let row = &flow.rows[0];
            assert!(row[0].is_some(), "Hebrew stays on the paired row");
            assert!(row[1].is_some(), "transliteration stays on the paired row");
            assert!(row[2].is_some(), "English stays on the shared row");

            let scale = row[1].as_ref().unwrap().scale;
            assert!(scale >= MIN_PAIRED_TRANSLITERATION_SCALE);
            assert!(
                scale < options.minimum_transliteration_scale(),
                "effective scale {scale} should signal an override of limit {limit:?}"
            );
        }
    }

    #[test]
    fn paired_long_transliteration_errors_below_the_readable_scale_floor() {
        let fonts = Fonts::load().unwrap();
        for limit in [Some(0), None] {
            let (flow, _) = paired_long_word_case(&fonts, limit, 0.25);
            let error = flow.err().expect("unfit word is rejected instead of split");
            assert!(error.contains("minimum readable scale"), "{error}");
        }
    }

    #[test]
    fn unlimited_transliteration_splits_at_paired_boundary_before_readable_floor() {
        let fonts = Fonts::load().unwrap();
        let (flow, _, single_width, combined_width) = paired_multiple_long_words_case(&fonts);
        let available = single_width * 0.50;
        assert!(single_width * MIN_PAIRED_TRANSLITERATION_SCALE <= available);
        assert!(combined_width * MIN_PAIRED_TRANSLITERATION_SCALE > available);

        let flow = flow.expect("two shorter mapped pairs fit above the readable floor");
        assert_eq!(flow.rows.len(), 2);
        for row in &flow.rows {
            assert!(row[0].is_some(), "Hebrew remains on each paired row");
            assert!(
                row[1].is_some(),
                "transliteration remains on each paired row"
            );
            assert!(row[2].is_some(), "English remains on each shared row");
            let scale = row[1].as_ref().unwrap().scale;
            assert!(scale >= MIN_PAIRED_TRANSLITERATION_SCALE && scale < 1.0);
        }
        assert!(flow.rows[0][0]
            .as_ref()
            .unwrap()
            .shape
            .text
            .contains("אָב־בֵּן"));
        assert!(flow.rows[0][1]
            .as_ref()
            .unwrap()
            .shape
            .text
            .contains("extraordinaryreadingword"));
        assert!(flow.rows[1][0]
            .as_ref()
            .unwrap()
            .shape
            .text
            .contains("עוֹלָם"));
        assert!(flow.rows[1][1]
            .as_ref()
            .unwrap()
            .shape
            .text
            .contains("extraordinaryreadingword"));
    }
}
