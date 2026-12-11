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
        text.push_str(body);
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

fn paired_ranges(verse: &Verse, trope: bool) -> (String, [Vec<Range<usize>>; 2]) {
    let hebrew = &verse.hebrew;
    let mut source = words(hebrew);
    if source.is_empty() {
        return (String::new(), [source, Vec::new()]);
    }
    let plain = if trope {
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
    let mut latin = String::new();
    let mut latin_words = Vec::with_capacity(source.len());
    if proved {
        source.truncate(verse.h_words.len());
    }
    for i in 0..source.len() {
        if i > 0 {
            latin.push(' ');
        }
        let at = latin.len();
        if proved {
            latin.push_str(&plain[i]);
        }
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
    (latin, pairs)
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
        let (latin, [hebrew_words, latin_words]) = paired_ranges(v, c.trope);
        let english = v.english.as_deref().unwrap_or("");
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
                marker_style.map(|style| (labels[track].as_str(), style)),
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
                        c.size,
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
                    let shaped = Rc::new(shape(f, &shown, font(c, track), c.size, track == 0)?);
                    if range.len() <= 384 && cache.len() < 256 {
                        cache.insert(key, Rc::clone(&shaped));
                    }
                    shaped
                }
            };
            Ok(Line { offset: range.start, shape: shaped, scale: 1. })
        };
        let mut joined = prior.open && prior.widths == widths;
        let space = c.size * 0.38;
        let mut inset = prior.used.map(|w| if w > 0. { w + space } else { 0. });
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
        if widths[..2].iter().any(|w| *w > 0.) {
            let mut first = 0;
            while first < count {
                let r = rows.len();
                let end = longest(first, count, |end| {
                    for track in 0..2 {
                        if widths[track] > 0.
                            && get(track, lanes[track].range(first, end))?.width()
                                > capacity(track, r)
                        {
                            return Ok(false);
                        }
                    }
                    Ok(true)
                })?
                .max(first + 1);
                let mut row = [None, None, None];
                let mut scale = 1f32;
                for track in 0..2 {
                    if widths[track] == 0. {
                        continue;
                    }
                    let line = get(track, lanes[track].range(first, end))?;
                    scale = scale.min(capacity(track, r) / line.width().max(0.01));
                    row[track] = Some(line);
                }
                for line in row.iter_mut().flatten() {
                    line.scale = scale.min(1.);
                }
                rows.push(row);
                first = end;
            }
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
            let scale = rows.iter().filter_map(|row| row[2].as_ref())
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
                for shaped in wrap(&en.text[offset..], font(c, 2), false, f, c, widths[2] / scale, None)? {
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
            open: shared == 0 || shared == rows.len(),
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
                split_shape(
                    &line.shape,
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
