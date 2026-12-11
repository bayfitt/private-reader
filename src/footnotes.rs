use crate::{formatted_markup, html_text, Result};
use serde::{Deserialize, Serialize};
use std::ops::Range;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Footnote {
    pub number: String,
    pub text: String,
    pub(crate) span: Range<usize>,
}

pub(crate) fn empty(notes: &[Vec<Footnote>; 3]) -> bool {
    notes.iter().all(Vec::is_empty)
}

struct Tag<'a> {
    name: &'a str,
    closing: bool,
    note_class: Option<&'a str>,
    body: &'a str,
}

fn tag(s: &str) -> Option<Tag<'_>> {
    let (raw, body) = s.strip_prefix('<')?.split_once('>')?;
    let name = raw.trim_start_matches('/').split_whitespace().next()?;
    let note_class = raw.split_once("class=").and_then(|(_, value)| {
        let quote = value.chars().next()?;
        match quote {
            '\'' | '"' => value[1..].split_once(quote).map(|(class, _)| class),
            _ => None,
        }
    });
    Some(Tag {
        name,
        closing: raw.starts_with('/'),
        note_class,
        body,
    })
}

fn marked_pair(raw: &str) -> Option<(&str, &str, &str)> {
    let sup = tag(raw)?;
    if sup.name != "sup" || sup.closing {
        return None;
    }
    let (marker, rest) = sup.body.split_once("</sup>")?;
    let note = tag(rest.trim_start())?;
    if note.closing || !matches!(note.name, "i" | "span") {
        return None;
    }
    let has = |value: Option<&str>, name| {
        value.is_some_and(|classes| classes.split_whitespace().any(|class| class == name))
    };
    if !has(note.note_class, "footnote") {
        return None;
    }
    if marker.trim().is_empty() || marker.len() > 48 {
        return None;
    }
    let mut trailing = note.body;
    let mut depth = 1;
    while let Some(at) = trailing.find('<') {
        let next = tag(&trailing[at..])?;
        if next.name == note.name {
            if next.closing {
                depth -= 1;
            } else {
                depth += 1;
            }
            if depth == 0 {
                let count = note.body.len() - trailing.len() + at;
                return Some((marker, &note.body[..count], next.body));
            }
        }
        trailing = next.body;
    }
    None
}

type Annotated = (String, Vec<Range<usize>>, Vec<Footnote>);

pub(crate) fn parse(s: &str) -> Result<Annotated> {
    let mut remaining = s;
    let mut markup = String::new();
    let mut notes = Vec::new();
    while let Some(at) = remaining.find("<sup") {
        let source = &remaining[at..];
        markup.push_str(&remaining[..at]);
        if let Some((marker, body, after)) = marked_pair(source) {
            let number = html_text(marker)?;
            let note_text = html_text(body)?;
            if !number.is_empty() && !note_text.is_empty() {
                markup.push_str(&format!(
                    "<reader-note {}>{marker}</reader-note>",
                    notes.len()
                ));
                notes.push(Footnote {
                    number,
                    text: note_text,
                    span: 0..0,
                });
                remaining = after;
                continue;
            }
        }
        markup.push_str("<sup");
        remaining = &source[4..];
    }
    markup.push_str(remaining);
    let (text, bold, markers) = formatted_markup(&markup, notes.len())?;
    for (note, span) in notes.iter_mut().zip(markers) {
        note.span = span;
    }
    notes.retain(|n| !n.span.is_empty());
    Ok((text, bold, notes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{entry, parse_chapter, reading, Fonts, Layout, Reader};

    #[test]
    fn source_emphasis_and_inline_footnotes_are_distinct() {
        let raw = "<b>Here</b> &amp; there.<sup class=\"footnote-marker\">45</sup><i class=\"footnote\">Source <i>detail</i>.</i> <strong>Then</strong> more.";
        let (body, bold, notes) = parse(raw).unwrap();
        assert_eq!(body, "Here & there.45 Then more.");
        assert_eq!(
            bold.iter()
                .map(|range| &body[range.clone()])
                .collect::<Vec<_>>(),
            ["Here", "Then"]
        );
        assert_eq!(
            (&notes[0].number[..], &notes[0].text[..]),
            ("45", "Source detail.")
        );
        assert_eq!(&body[notes[0].span.clone()], "45");
        let bare = "Here.<sup>45</sup><i>Note body.</i> After.";
        assert!(parse(bare).unwrap().2.is_empty());
        assert!(parse("Here<sup>2</sup><i>ordinary italic</i>")
            .unwrap()
            .2
            .is_empty());
    }

    #[test]
    fn marker_hit_opens_note_and_copy_uses_all_visible_tracks() {
        let mut chapter = parse_chapter(
            include_bytes!("../tests/fixtures/genesis-1.json"),
            entry("Genesis", 1).unwrap(),
        )
        .unwrap();
        let (english, bold, notes) =
            parse("<b>At first</b><sup>2</sup><i class=\"footnote\">A note.</i> there.").unwrap();
        let first = &mut chapter.verses[0];
        first.english = Some(english);
        first.bold[2] = bold;
        first.footnotes[2] = notes;
        let fonts = Fonts::load().unwrap();
        let layout = Layout {
            width: 780.,
            height: 580.,
            size: 24.,
            density: 1.,
            face: 0,
            trope: true,
            hebrew_font: 0,
            english_font: 1,
            columns: [true; 3],
            theme: 1,
        };
        let mut reader = Reader::new_reading(
            chapter,
            1,
            layout,
            reading::Options {
                ..Default::default()
            },
            &fonts,
        )
        .unwrap();
        reader.viewport(0., true);
        reader.scene(&fonts).unwrap();
        let note = reader
            .document
            .as_ref()
            .unwrap()
            .items
            .iter()
            .find(|i| i.footnote.is_some())
            .unwrap()
            .placed
            .clone();
        assert!(reader.tap_footnote(
            note.x + (note.shape.lo + note.shape.hi) / 2.,
            note.baseline - reader.scroll
        ));
        assert_eq!(reader.footnote().unwrap().text, "A note.");
        assert!(reader.dismiss_footnote());
        assert!(reader.select_verse(note.baseline - reader.scroll));
        let text = reader.copy_selection();
        assert!(text.contains("Genesis 1:1") && text.contains("At first2 there."));
        assert!(!text.contains("A note."));
        assert_eq!(text.lines().count(), 4);
        reader.seek_scroll(1.);
        reader.scene(&fonts).unwrap();
        assert!(reader.scroll_progress().unwrap().0 > 0.90);
    }
}
