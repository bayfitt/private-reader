use anyhow::{anyhow, ensure, Result};
use quick_xml::{
    events::{BytesStart, Event},
    Reader,
};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selector {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub resource_id: Option<String>,
}

fn hierarchy_start(xml: &str) -> Option<usize> {
    xml.match_indices("<hierarchy").find_map(|(start, _)| {
        let next = xml[start + "<hierarchy".len()..].chars().next()?;
        (next.is_whitespace() || next == '>' || next == '/').then_some(start)
    })
}

fn matched_node_bounds(
    element: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    selector: &Selector,
) -> Result<(bool, Option<String>)> {
    let mut text = None;
    let mut description = None;
    let mut resource_id = None;
    let mut bounds = None;

    for attribute in element.attributes() {
        let attribute = attribute.map_err(|_| anyhow!("invalid UI dump XML"))?;
        let key = attribute.key.as_ref();
        if matches!(key, b"text" | b"content-desc" | b"resource-id" | b"bounds") {
            let value = attribute
                .decoded_and_normalized_value(quick_xml::XmlVersion::Explicit1_0, reader.decoder())
                .map_err(|_| anyhow!("invalid UI dump XML"))?
                .into_owned();
            match key {
                b"text" => text = Some(value),
                b"content-desc" => description = Some(value),
                b"resource-id" => resource_id = Some(value),
                b"bounds" => bounds = Some(value),
                _ => unreachable!(),
            }
        }
    }

    let matches = selector
        .text
        .as_ref()
        .is_none_or(|expected| text.as_deref() == Some(expected.as_str()))
        && selector
            .description
            .as_ref()
            .is_none_or(|expected| description.as_deref() == Some(expected.as_str()))
        && selector
            .resource_id
            .as_ref()
            .is_none_or(|expected| resource_id.as_deref() == Some(expected.as_str()));

    Ok((matches, bounds))
}

fn capture_node(
    element: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    selector: &Selector,
    match_count: &mut usize,
    selected_bounds: &mut Option<String>,
) -> Result<()> {
    let (matches, bounds) = matched_node_bounds(element, reader, selector)?;
    if matches {
        *match_count = match_count.saturating_add(1);
        if *match_count == 1 {
            *selected_bounds = bounds;
        }
    }
    Ok(())
}

fn parse_bounds(bounds: &str) -> Option<(i64, i64, i64, i64)> {
    let inner = bounds.strip_prefix('[')?.strip_suffix(']')?;
    let (top_left, bottom_right) = inner.split_once("][")?;
    let (left, top) = top_left.split_once(',')?;
    let (right, bottom) = bottom_right.split_once(',')?;
    let values = (
        left.trim().parse().ok()?,
        top.trim().parse().ok()?,
        right.trim().parse().ok()?,
        bottom.trim().parse().ok()?,
    );
    (values.2 > values.0 && values.3 > values.1).then_some(values)
}

/// Find the unique node matching all supplied attributes and return its
/// visible center pixel. Bounds use Android's half-open right and bottom edges.
pub fn center(xml: &str, selector: &Selector, width: u32, height: u32) -> Result<(u32, u32)> {
    ensure!(width > 0 && height > 0, "screen dimensions must be nonzero");
    ensure!(
        selector.text.is_some() || selector.description.is_some() || selector.resource_id.is_some(),
        "selector must specify at least one attribute"
    );

    let start = hierarchy_start(xml).ok_or_else(|| anyhow!("UI dump has no hierarchy"))?;
    let mut reader = Reader::from_str(&xml[start..]);
    let mut depth = 0usize;
    let mut root_seen = false;
    let mut root_closed = false;
    let mut match_count = 0usize;
    let mut selected_bounds = None;

    loop {
        let event = reader
            .read_event()
            .map_err(|_| anyhow!("invalid UI dump XML"))?;
        match event {
            Event::Start(element) => {
                let name = element.name();
                if !root_seen {
                    ensure!(name.as_ref() == b"hierarchy", "UI dump has no hierarchy");
                    root_seen = true;
                    depth = 1;
                } else {
                    depth = depth
                        .checked_add(1)
                        .ok_or_else(|| anyhow!("invalid UI dump XML"))?;
                    if name.as_ref() == b"node" {
                        capture_node(
                            &element,
                            &reader,
                            selector,
                            &mut match_count,
                            &mut selected_bounds,
                        )?;
                    }
                }
            }
            Event::Empty(element) => {
                let name = element.name();
                if !root_seen {
                    ensure!(name.as_ref() == b"hierarchy", "UI dump has no hierarchy");
                    root_seen = true;
                    root_closed = true;
                    break;
                }
                if name.as_ref() == b"node" {
                    capture_node(
                        &element,
                        &reader,
                        selector,
                        &mut match_count,
                        &mut selected_bounds,
                    )?;
                }
            }
            Event::End(_) if root_seen && depth == 1 => {
                root_closed = true;
                break;
            }
            Event::End(_) if root_seen && depth > 1 => depth -= 1,
            Event::Eof => break,
            _ => {}
        }
    }

    ensure!(root_seen && root_closed, "incomplete UI dump XML");
    ensure!(match_count > 0, "selector matched no elements");
    ensure!(match_count == 1, "selector matched multiple elements");
    let (left, top, right, bottom) = parse_bounds(
        selected_bounds
            .as_deref()
            .ok_or_else(|| anyhow!("matched element has invalid bounds"))?,
    )
    .ok_or_else(|| anyhow!("matched element has invalid bounds"))?;

    let visible_left = left.max(0);
    let visible_top = top.max(0);
    let visible_right = right.min(i64::from(width));
    let visible_bottom = bottom.min(i64::from(height));
    ensure!(
        visible_left < visible_right && visible_top < visible_bottom,
        "matched element is outside the visible screen bounds"
    );

    let x = visible_left + (visible_right - visible_left) / 2;
    let y = visible_top + (visible_bottom - visible_top) / 2;
    Ok((x.try_into()?, y.try_into()?))
}

/// Convert normalized coordinates in the closed unit square to screen pixels.
pub fn point(x: f64, y: f64, width: u32, height: u32) -> Result<(u32, u32)> {
    ensure!(width > 0 && height > 0, "screen dimensions must be nonzero");
    ensure!(
        x.is_finite() && y.is_finite() && (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y),
        "normalized coordinates must be finite and within 0..=1"
    );

    let pixel_x = (x * f64::from(width - 1)).round() as u32;
    let pixel_y = (y * f64::from(height - 1)).round() as u32;
    Ok((pixel_x, pixel_y))
}

#[cfg(test)]
mod tests {
    use super::{center, point, Selector};

    fn selector(
        text: Option<&str>,
        description: Option<&str>,
        resource_id: Option<&str>,
    ) -> Selector {
        Selector {
            text: text.map(str::to_owned),
            description: description.map(str::to_owned),
            resource_id: resource_id.map(str::to_owned),
        }
    }

    #[test]
    fn matches_all_decoded_attributes_exactly() {
        let xml = r#"<hierarchy><node text="A &amp; B" content-desc="Open &quot;book&quot;" resource-id="reader:id/title" bounds="[1,2][20,10]"/></hierarchy>"#;
        let selected = selector(
            Some("A & B"),
            Some("Open \"book\""),
            Some("reader:id/title"),
        );
        assert_eq!(center(xml, &selected, 100, 100).unwrap(), (10, 6));

        let near_miss = selector(Some("A & b"), None, None);
        assert!(center(xml, &near_miss, 100, 100).is_err());
    }

    #[test]
    fn ignores_dump_messages_and_clips_visible_bounds() {
        let xml = "WARNING: dump started\n<hierarchy><node text=\"target\" bounds=\"[-4,-3][4,4]\"/></hierarchy>\nUI hierarchy dumped to: /dev/tty";
        let selected = selector(Some("target"), None, None);
        assert_eq!(center(xml, &selected, 10, 10).unwrap(), (2, 2));
    }

    #[test]
    fn rejects_missing_ambiguous_and_invalid_bounds() {
        let selected = selector(Some("target"), None, None);
        assert!(center("<hierarchy/>", &selected, 10, 10).is_err());
        assert!(center(
            "<hierarchy><node text=\"target\" bounds=\"[0,0][2,2]\"/><node text=\"target\" bounds=\"[2,2][4,4]\"/></hierarchy>",
            &selected,
            10,
            10,
        )
        .is_err());
        assert!(center(
            "<hierarchy><node text=\"target\" bounds=\"[3,4][3,8]\"/></hierarchy>",
            &selected,
            10,
            10,
        )
        .is_err());
    }

    #[test]
    fn normalized_points_cover_edges_and_check_inputs() {
        assert_eq!(point(0.0, 1.0, 8, 4).unwrap(), (0, 3));
        assert_eq!(point(0.5, 0.5, 8, 4).unwrap(), (4, 2));
        assert!(point(-0.01, 0.5, 8, 4).is_err());
        assert!(point(f64::NAN, 0.5, 8, 4).is_err());
        assert!(point(0.5, 0.5, 0, 4).is_err());
    }
}
