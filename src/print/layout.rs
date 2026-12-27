use super::check;
use crate::*;
use std::sync::atomic::AtomicBool;

pub(super) struct Unit {
    pub hebrew: String,
    pub latin: String,
}

pub(super) struct Line {
    pub end: usize,
    pub english_end: usize,
    pub transliteration_continuation: bool,
    pub text: Vec<Placed>,
}

pub(super) fn units(verse: &Verse) -> Option<Vec<Unit>> {
    if verse.h_words.is_empty()
        || verse.h_words.len() != verse.l_display.len()
        // Empty placeholders preserve token indices but supply no printable
        // Latin. Let the independent paths reclaim this column.
        || verse.l_display.iter().all(|word| word.trim().is_empty())
    {
        return None;
    }
    let mut result = Vec::new();
    for (index, (hebrew, latin)) in verse.h_words.iter().zip(&verse.l_display).enumerate() {
        let hebrew_parts: Vec<_> = hebrew.split_inclusive('־').collect();
        let latin_parts: Vec<_> = latin.split_inclusive('־').collect();
        let pieces = if hebrew_parts.len() == latin_parts.len() {
            hebrew_parts
                .into_iter()
                .zip(latin_parts)
                .collect::<Vec<_>>()
        } else {
            vec![(hebrew.as_str(), latin.as_str())]
        };
        let last = pieces.len() - 1;
        for (part, (hebrew, latin)) in pieces.into_iter().enumerate() {
            let separator = if part == last && index + 1 < verse.h_words.len() {
                " "
            } else {
                ""
            };
            result.push(Unit {
                hebrew: format!("{hebrew}{separator}"),
                latin: format!("{latin}{separator}"),
            });
        }
    }
    Some(result)
}

struct Candidate {
    end: usize,
    hebrew: Shape,
    latin: Shape,
    hebrew_scale: f32,
    latin_scale: f32,
    hebrew_fits_without_compression: bool,
}

pub(super) fn wrap(
    text: &str,
    font: usize,
    rtl: bool,
    fonts: &Fonts,
    config: Layout,
    width: f32,
) -> Result<Vec<Shape>> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for unit in
        text.split_inclusive(|character: char| character.is_whitespace() || character == '־')
    {
        let candidate = super::shape_for_print(fonts, &format!("{line}{unit}"), font, config.size, rtl)?;
        if candidate.width() > width && !line.is_empty() {
            lines.push(super::shape_for_print(fonts, &line, font, config.size, rtl)?);
            line.clear();
        }
        if super::shape_for_print(fonts, unit, font, config.size, rtl)?.width() <= width {
            line.push_str(unit);
        } else {
            for grapheme in unit.graphemes(true) {
                if super::shape_for_print(
                    fonts,
                    &format!("{line}{grapheme}"),
                    font,
                    config.size,
                    rtl,
                )?
                    .width()
                    > width
                    && !line.is_empty()
                {
                    lines.push(super::shape_for_print(fonts, &line, font, config.size, rtl)?);
                    line.clear();
                }
                line.push_str(grapheme);
            }
        }
    }
    if !line.is_empty() {
        lines.push(super::shape_for_print(fonts, &line, font, config.size, rtl)?);
    }
    Ok(lines)
}

fn english_breaks(
    text: &str,
    targets: &[f32],
    fonts: &Fonts,
    config: Layout,
    cancel: &AtomicBool,
    hyphens: &[usize],
) -> Result<Vec<(usize, Option<Shape>, f32)>> {
    let mut bounds = vec![0];
    let mut previous_space = false;
    let mut first_word = true;
    for (index, character) in text.char_indices() {
        if !character.is_whitespace() && (index == 0 || previous_space) {
            if !first_word {
                bounds.push(index);
            }
            first_word = false;
        }
        previous_space = character.is_whitespace();
    }
    if first_word {
        return Ok(targets.iter().map(|_| (text.len(), None, 1.)).collect());
    }
    bounds.push(text.len());
    bounds.extend(hyphens);
    bounds.sort_unstable();
    bounds.dedup();
    let words = bounds.len() - 1;
    let rows = targets.len();
    let natural = super::shape_for_print(fonts, text, config.english_font, config.size, false)?
        .advance;
    let desired = targets.iter().sum::<f32>() / natural.max(0.01);
    let mut widths = vec![vec![f32::NAN; words + 1]; words + 1];
    let mut costs = vec![vec![f32::INFINITY; words + 1]; rows + 1];
    let mut choices = vec![vec![0; words + 1]; rows];
    costs[rows][words] = 0.;
    for row in (0..rows).rev() {
        check(cancel)?;
        for start in 0..=words {
            let remaining_rows = rows - row;
            let allow_empty = words - start < remaining_rows;
            for end in start..=words {
                if end == start && !allow_empty {
                    continue;
                }
                if !costs[row + 1][end].is_finite() {
                    continue;
                }
                let penalty = if start == end {
                    1. + targets[row] / config.width
                } else {
                    if widths[start][end].is_nan() {
                        let shown = crate::english::shown(text, bounds[start], bounds[end], hyphens);
                        widths[start][end] = super::shape_for_print(fonts, &shown, config.english_font, config.size, false)?.width();
                    }
                    let scale = targets[row] / widths[start][end];
                    let deviation = (scale / desired).ln();
                    deviation * deviation + if hyphens.binary_search(&bounds[end]).is_ok() { 0.085 } else { 0. }
                };
                let cost = penalty + costs[row + 1][end];
                if cost < costs[row][start] {
                    costs[row][start] = cost;
                    choices[row][start] = end;
                }
            }
        }
    }
    if !costs[0][0].is_finite() {
        return Err("English could not be distributed over print rows".into());
    }
    let mut start = 0;
    let mut result = Vec::new();
    for row in 0..rows {
        let end = choices[row][start];
        let shape = if end == start {
            None
        } else {
            let shown = crate::english::shown(text, bounds[start], bounds[end], hyphens);
            Some(super::shape_for_print(fonts, &shown, config.english_font, config.size, false)?)
        };
        let scale = shape
            .as_ref()
            .map(|shape| (targets[row] / shape.width().max(0.01)).min(1.))
            .unwrap_or(1.);
        result.push((bounds[end], shape, scale));
        start = end;
    }
    Ok(result)
}

fn english_prefix(
    text: &str, widths: &[f32], fonts: &Fonts, config: Layout, minimum: f32, hyphens: &[usize],
) -> Result<Vec<(usize, Option<Shape>, f32)>> {
    let mut result = Vec::with_capacity(widths.len());
    let Some(width) = widths.first() else { return Ok(result); };
    let mut ends = Vec::new();
    let mut offset = 0;
    for word in text.split_inclusive(char::is_whitespace) {
        if minimum > 0. && super::shape_for_print(fonts, word, config.english_font, config.size, false)?.width() * minimum > *width {
            ends.extend(word.grapheme_indices(true).skip(1).map(|(at, _)| offset + at));
        }
        offset += word.len();
        ends.push(offset);
    }
    ends.extend(hyphens);
    ends.sort_unstable();
    ends.dedup();
    let mut cursors = ends.into_iter().peekable();
    let mut start = 0;
    for (i, width) in widths.iter().enumerate() {
        let mut accepted = None;
        let budget = if minimum == 0. {
            let remaining = widths.len() - i;
            text[start..].split_whitespace().count().div_ceil(remaining)
        } else {
            usize::MAX
        };
        let mut end = start;
        for _ in 0..budget {
            let Some(&next) = cursors.peek() else { break; };
            let shown = crate::english::shown(text, start, next, hyphens);
            let shape = super::shape_for_print(fonts, &shown, config.english_font, config.size, false)?;
            let scale = (width / shape.width().max(0.01)).min(1.);
            if scale < minimum {
                break;
            }
            accepted = Some((shape, scale));
            end = next;
            cursors.next();
        }
        let (shape, scale) = accepted.map_or((None, 1.), |(s, factor)| (Some(s), factor));
        result.push((end, shape, scale));
        start = end;
    }
    Ok(result)
}

pub(super) fn plan(
    units: &[Unit],
    english: Option<&str>,
    fonts: &Fonts,
    config: Layout,
    cancel: &AtomicBool,
    settings: &super::Settings,
    fixed_scale: Option<f32>,
) -> Result<(Vec<Line>, Option<f32>)> {
    let minimum_english_scale = fixed_scale.unwrap_or_else(||
        settings.compression_limit.map_or(0., |limit| 1. - limit.min(65) as f32 / 100.));
    let minimum_transliteration_scale = settings
        .transliteration_compression_limit
        .map(|limit| 1. - limit.min(65) as f32 / 100.);
    let track_sizes = settings.track_sizes_at(config.size);
    let mut hebrew_config = config;
    hebrew_config.size = track_sizes[0];
    let mut latin_config = config;
    latin_config.size = track_sizes[1];
    let mut english_config = config;
    english_config.size = track_sizes[2];
    let row_size = settings.largest_visible_track_size(config.size, config.columns);
    let capacity = config.column();
    let mut candidates = Vec::new();
    for start in 0..units.len() {
        check(cancel)?;
        let mut hebrew = String::new();
        let mut latin = String::new();
        let mut spans = Vec::new();
        for (end, unit) in units.iter().enumerate().skip(start) {
            hebrew.push_str(&unit.hebrew);
            latin.push_str(&unit.latin);
            let hebrew_shape = super::shape_for_print(fonts, &hebrew, config.hebrew_font, hebrew_config.size, true)?;
            let latin_shape = super::shape_for_print(fonts, &latin, config.font(), latin_config.size, false)?;
            let measure = |s: &Shape| s.width().max(s.advance).max(0.01);
            let hebrew_scale = (capacity / measure(&hebrew_shape)).min(1.);
            let required_latin_scale = (capacity / measure(&latin_shape)).min(1.);
            let latin_marker = super::single_missing_grapheme(
                fonts,
                &latin,
                config.font(),
                latin_config.size,
                false,
            );
            let latin_fits_with_limit = minimum_transliteration_scale
                .map_or(true, |minimum| required_latin_scale >= minimum);
            if (hebrew_scale < 1. || !latin_fits_with_limit) && end != start {
                break;
            }
            spans.push(Candidate {
                end: end + 1,
                hebrew: hebrew_shape,
                latin: latin_shape,
                hebrew_scale,
                latin_scale: if latin_marker {
                    required_latin_scale
                } else {
                    minimum_transliteration_scale
                        .map_or(required_latin_scale, |minimum| required_latin_scale.max(minimum))
                },
                hebrew_fits_without_compression: hebrew_scale >= 1.,
            });
            if hebrew_scale < 1. || !latin_fits_with_limit {
                break;
            }
        }
        candidates.push(spans);
    }
    let mut scores = vec![(usize::MAX, f32::INFINITY, 0); units.len() + 1];
    scores[units.len()] = (0, 0., 0);
    for start in (0..units.len()).rev() {
        for (choice, candidate) in candidates[start].iter().enumerate() {
            let next = scores[candidate.end];
            let slack = (1. - candidate.latin.width() / capacity).powi(2)
                + 0.25 * (1. - candidate.hebrew.width() / capacity).powi(2);
            let score = (next.0 + 1, next.1 + slack);
            if score.0 < scores[start].0
                || (score.0 == scores[start].0 && score.1 < scores[start].1)
            {
                scores[start] = (score.0, score.1, choice);
            }
        }
    }
    let mut selected = Vec::new();
    let mut cursor = 0;
    while cursor < units.len() {
        let candidate = &candidates[cursor][scores[cursor].2];
        selected.push(candidate);
        cursor = candidate.end;
    }
    // Each print column owns a fixed share of the printable page frame.
    // Hebrew and transliteration apply their compression rules independently.
    let latin_left = config.left(1);
    let english_left = config.left(2);
    let english_width = config.column();
    let english = english.filter(|_| config.columns[2]).unwrap_or("");
    let hyphens = crate::english::break_points(english, settings.english_hyphenation);
    let uniform = vec![english_width; selected.len()];
    let small = english.split_whitespace().take(193).count() + hyphens.len() <= 192;
    let mut parts = if !uniform.is_empty() && small {
        english_breaks(english, &uniform, fonts, english_config, cancel, &hyphens)?
    } else {
        Vec::new()
    };
    let fits = |rows: &[(usize, Option<Shape>, f32)]|
        rows.iter().all(|(_, shape, scale)| shape.is_none() || *scale >= minimum_english_scale);
    if parts.is_empty() || !fits(&parts) {
        parts = english_prefix(english, &uniform, fonts, english_config, minimum_english_scale, &hyphens)?;
    }
    let scale = fixed_scale.unwrap_or_else(|| parts.iter()
        .filter(|(_, shape, _)| shape.is_some())
        .fold(1.0, |scale, (_, _, required)| f32::min(scale, *required)));
    let mut english_offset = parts.last().map_or(0, |(end, _, _)| *end);
    let mut result = Vec::new();
    for (candidate, (english_end, english_shape, _)) in selected.into_iter().zip(parts) {
        let filled = if candidate.end < units.len() && candidate.hebrew_fits_without_compression {
            crate::reading::fill_hebrew_line(&candidate.hebrew, capacity)
        } else {
            None
        };
        let hebrew = filled.as_ref().unwrap_or(&candidate.hebrew);
        let mut text = vec![
            Placed {
                shape: hebrew.clone(),
                x: config.column() - hebrew.hi * candidate.hebrew_scale,
                baseline: row_size * 1.2,
                scale_x: candidate.hebrew_scale,
                color: config.ink(),
            },
        ];
        let latin_lines = if candidate.latin.glyphs.is_empty() {
            Vec::new()
        } else if settings.transliteration_compression_limit.is_some() {
            wrap(
                &candidate.latin.text,
                config.font(),
                false,
                fonts,
                latin_config,
                capacity / candidate.latin_scale.max(0.01),
            )?
        } else {
            vec![candidate.latin.clone()]
        };
        let mut continuation_latin = Vec::new();
        if let Some(latin) = latin_lines.first() {
            text.push(Placed {
                shape: latin.clone(),
                x: latin_left - latin.lo * candidate.latin_scale,
                baseline: row_size * 1.2,
                scale_x: candidate.latin_scale,
                color: config.ink(),
            });
            continuation_latin.extend(latin_lines.into_iter().skip(1));
        }
        if let Some(shape) = english_shape {
            let english_scale = if super::single_missing_grapheme(
                fonts,
                &shape.text,
                config.english_font,
                english_config.size,
                false,
            ) {
                (english_width / shape.width().max(0.01)).min(scale)
            } else {
                scale
            };
            text.push(Placed {
                x: english_left - shape.lo * english_scale,
                shape,
                baseline: row_size * 1.2,
                scale_x: english_scale,
                color: config.ink(),
            });
        }
        result.push(Line {
            end: candidate.end,
            english_end,
            transliteration_continuation: false,
            text,
        });
        for latin in continuation_latin {
            result.push(Line {
                end: candidate.end,
                english_end,
                transliteration_continuation: true,
                text: vec![Placed {
                    x: latin_left - latin.lo * candidate.latin_scale,
                    shape: latin,
                    baseline: row_size * 1.2,
                    scale_x: candidate.latin_scale,
                    color: config.ink(),
                }],
            });
        }
    }
    while settings.english_hyphenation && english_offset < english.len() {
        check(cancel)?;
        let remaining = &english[english_offset..];
        let cuts = &hyphens[hyphens.partition_point(|point| *point <= english_offset)..];
        if cuts.is_empty() { break; }
        let cuts = cuts.iter().map(|point| point - english_offset).collect::<Vec<_>>();
        let Some((consumed, Some(shape), _)) =
            english_prefix(remaining, &[english_width], fonts, english_config, scale, &cuts)?.into_iter().next()
        else { break; };
        let line_scale = if super::single_missing_grapheme(
            fonts,
            &shape.text,
            config.english_font,
            english_config.size,
            false,
        ) {
            (english_width / shape.width().max(0.01)).min(scale)
        } else {
            scale
        };
        english_offset += consumed;
        result.push(Line {
            end: units.len(), english_end: english_offset,
            transliteration_continuation: false,
            text: vec![Placed {
                x: english_left - shape.lo * line_scale, baseline: row_size * 1.2,
                scale_x: line_scale, color: config.ink(), shape,
            }],
        });
    }
    if english_offset < english.len() {
        for shape in wrap(&english[english_offset..], config.english_font, false, fonts, english_config, english_width / scale)? {
            english_offset += shape.text.len();
            let line_scale = if super::single_missing_grapheme(
                fonts,
                &shape.text,
                config.english_font,
                english_config.size,
                false,
            ) {
                (english_width / shape.width().max(0.01)).min(scale)
            } else {
                scale
            };
            result.push(Line {
                end: units.len(),
                english_end: english_offset,
                transliteration_continuation: false,
                text: vec![Placed {
                    x: english_left - shape.lo * line_scale, baseline: row_size * 1.2,
                    scale_x: line_scale, color: config.ink(), shape,
                }],
            });
        }
    }
    Ok((result, Some(scale)))
}
