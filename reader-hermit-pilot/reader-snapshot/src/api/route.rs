//! Target matching from the MIT-licensed released Private Reader transport.

const MAX_PATH: usize = 16_384;
const READER_SHELL_OBJECTS: [&str; 17] = [
    "/reader/index.html",
    "/reader/styles.css",
    "/reader/app.js",
    "/reader/sw.js",
    "/reader/manifest.webmanifest",
    "/reader/transliteration.wasm",
    "/reader/layout-wasm/reader_layout_wasm.wasm",
    "/reader/icons/reader-native.png",
    "/reader/icons/reader-native-512.png",
    "/reader/fonts/hebrew.ttf",
    "/reader/fonts/hebrew-serif.ttf",
    "/reader/fonts/ezra-sil-sr.ttf",
    "/reader/fonts/ezra-sil.ttf",
    "/reader/fonts/regular.ttf",
    "/reader/fonts/latin-serif.ttf",
    "/reader/fonts/trope-sans.ttf",
    "/reader/fonts/trope-serif.ttf",
];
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
    if query.is_none() {
        if route == "/reader/" {
            return Some(Resource::Object("/reader/index.html"));
        }
        if let Some(path) = READER_SHELL_OBJECTS
            .iter()
            .copied()
            .find(|path| *path == route)
        {
            return Some(Resource::Object(path));
        }
    }
    if query.is_none()
        && (route == "/api/catalog.json"
            || object(route, "/api/catalog/", 32)
            || object(route, "/api/passages/", 32)
            || route == "/library-data.js"
            || route == "/reader-data/private-reader-config.json"
            || route == "/reader-data/library-pins.json"
            || object(route, "/reader-data/library/", 24)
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

#[cfg(test)]
mod tests {
    use super::{resource, Resource, MAX_PATH, READER_SHELL_OBJECTS};

    #[test]
    fn pwa_snapshot_objects_are_allowlisted() {
        for path in [
            "/reader-data/private-reader-config.json",
            "/reader-data/library-pins.json",
            "/reader-data/library/0123456789abcdef01234567.json",
        ] {
            assert_eq!(resource(path), Some(Resource::Object(path)));
        }
    }

    #[test]
    fn reader_shell_routes_are_exact_and_reader_root_maps_to_index() {
        assert_eq!(
            resource("/reader/"),
            Some(Resource::Object("/reader/index.html"))
        );
        for path in READER_SHELL_OBJECTS {
            assert_eq!(resource(path), Some(Resource::Object(path)));
        }
        for path in [
            "/reader",
            "/reader/unknown.js",
            "/reader/icons/orange.svg",
            "/reader/fonts/../../app.js",
            "/reader/app.js?cache=1",
            "/reader/layout-wasm/reader_layout_wasm.wasm?cache=1",
        ] {
            assert_eq!(resource(path), None, "unexpectedly accepted {path}");
        }
    }

    #[test]
    fn pwa_library_object_key_must_be_24_lowercase_hex_bytes() {
        assert_eq!(
            resource("/reader-data/library/000000000000000000000000.json"),
            Some(Resource::Object(
                "/reader-data/library/000000000000000000000000.json"
            ))
        );
        assert_eq!(
            resource("/reader-data/library/ffffffffffffffffffffffff.json"),
            Some(Resource::Object(
                "/reader-data/library/ffffffffffffffffffffffff.json"
            ))
        );

        for path in [
            "/reader-data/library/0123456789abcdef0123456.json",
            "/reader-data/library/0123456789abcdef012345678.json",
            "/reader-data/library/0123456789abcdef0123456g.json",
            "/reader-data/library/0123456789ABCDEF01234567.json",
            "/reader-data/library/0123456789abcdef01234567.json/extra",
            "/reader-data/library//0123456789abcdef01234567.json",
            "/reader-data/library/0123456789abcdef01234567.JSON",
        ] {
            assert_eq!(resource(path), None, "unexpectedly accepted {path}");
        }
    }

    #[test]
    fn pwa_snapshot_object_routes_reject_queries() {
        for target in [
            "/reader-data/private-reader-config.json?",
            "/reader-data/library-pins.json?cache=1",
            "/reader-data/library/0123456789abcdef01234567.json?download=1",
        ] {
            assert_eq!(resource(target), None, "unexpectedly accepted {target}");
        }
    }

    #[test]
    fn target_length_is_bounded_before_route_matching() {
        let target = format!(
            "/reader-data/private-reader-config.json?{}",
            "x".repeat(MAX_PATH)
        );
        assert!(target.len() > MAX_PATH);
        assert_eq!(resource(&target), None);
    }
}
