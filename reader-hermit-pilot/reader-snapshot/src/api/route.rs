//! Target matching from the MIT-licensed released Private Reader transport.

const MAX_PATH: usize = 16_384;
use percent_encoding::percent_decode_str;

fn object(path: &str, prefix: &str, digits: usize) -> bool {
    path.strip_prefix(prefix)
        .and_then(|tail| tail.strip_suffix(".json"))
        .is_some_and(|key| {
            key.len() == digits
                && key
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

#[derive(Debug, PartialEq, Eq)]
pub enum Resource<'a> {
    Object(&'a str),
    Text(std::borrow::Cow<'a, str>, &'a str),
    Related(std::borrow::Cow<'a, str>),
    Proofs(&'a str),
}

/// Map the application protocol's targets to a closed set of read operations.
pub fn resource(target: &str) -> Option<Resource<'_>> {
    if target.len() > MAX_PATH
        || !target.bytes().all(|b| b.is_ascii_graphic())
        || target.contains(['#', '\\'])
    {
        return None;
    }
    let (route, query) = target
        .split_once('?')
        .map_or((target, None), |(p, q)| (p, Some(q)));
    if query.is_none()
        && (route == "/api/catalog.json"
            || object(route, "/api/catalog/", 32)
            || object(route, "/api/passages/", 32)
            || route == "/library-data.js"
            || object(route, "/static/js/font-cantillation-data/", 64))
    {
        return Some(Resource::Object(route));
    }
    if route == "/api/private-reader/word-pairs" {
        return query.map(Resource::Proofs);
    }
    let (reference, text) = if let Some(encoded) = route.strip_prefix("/api/v3/texts/") {
        (encoded, true)
    } else {
        (route.strip_prefix("/api/related/")?, false)
    };
    let decoded = percent_decode_str(reference).decode_utf8().ok()?;
    if reference.len() > 1600
        || decoded.is_empty()
        || matches!(decoded.as_ref(), "." | "..")
        || decoded.contains(['/', '\\', '?', '#'])
        || decoded.chars().any(char::is_control)
    {
        return None;
    }
    if text {
        Some(Resource::Text(decoded, query.unwrap_or("")))
    } else {
        query.is_none().then_some(Resource::Related(decoded))
    }
}
