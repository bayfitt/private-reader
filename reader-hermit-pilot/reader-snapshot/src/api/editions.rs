use crate::Snapshot;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::OnceLock;

use super::{arguments, inflate, Response};

const DELIMITERS: [char; 4] = [' ', ',', '.', ':'];

struct Reference {
    title: String,
    hebrew: String,
    index_hebrew: String,
    index: Value,
    leaf: Value,
    labels: Vec<String>,
    keys: Vec<String>,
    addresses: Vec<String>,
    positions: Vec<usize>,
}

impl Reference {
    fn book(&self) -> String {
        std::iter::once(self.title.as_str())
            .chain(self.labels.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn section(&self) -> String {
        format!("{} {}", self.book(), self.addresses[0])
    }
}

fn primary_hebrew(node: &Value) -> Option<&str> {
    node["titles"]
        .as_array()?
        .iter()
        .find(|title| title["lang"] == "he" && title["primary"] == true)?["text"]
        .as_str()
}

fn leaf_child<'a, 'b>(
    children: &'a [Value],
    tail: &'b str,
) -> Option<(&'a Value, &'b str, Option<&'a str>)> {
    let mut best: Option<(&Value, &str)> = None;
    for child in children {
        let titles = child["titles"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v["text"].as_str());
        for name in child["key"].as_str().into_iter().chain(titles) {
            if name.is_empty() || best.is_some_and(|(_, prior)| prior.len() >= name.len()) {
                continue;
            }
            if tail
                .get(..name.len())
                .is_some_and(|prefix| prefix.to_lowercase() == name.to_lowercase())
                && (tail.len() == name.len() || tail[name.len()..].starts_with(DELIMITERS))
            {
                best = Some((child, name));
            }
        }
    }
    if let Some((child, name)) = best {
        return Some((
            child,
            tail[name.len()..].trim_start_matches(DELIMITERS),
            Some(name),
        ));
    }
    let child = children
        .iter()
        .find(|v| v["default"] == true || v["key"] == "default")?;
    Some((child, tail, None))
}

fn position(address: &str, talmud: bool) -> Option<usize> {
    let (digits, side) = if talmud {
        let end = address.len().checked_sub(1)?;
        match address.as_bytes().get(end)? {
            b'a' => (&address[..end], 1),
            b'b' => (&address[..end], 0),
            _ => return None,
        }
    } else {
        (address, 0)
    };
    let limit = if talmud { 4 } else { 6 };
    if digits.is_empty()
        || digits.len() > limit
        || digits.starts_with('0')
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let number = digits.parse::<usize>().ok()?;
    Some(if talmud { 2 * number - side } else { number })
}

fn resolve(db: &Snapshot, raw: &str) -> Result<Option<Reference>> {
    let normalized = raw.replace('_', " ");
    let reference = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    if reference.chars().count() > 360 {
        return Ok(None);
    }
    let ends = std::iter::once(reference.len())
        .chain(reference.rmatch_indices(DELIMITERS).map(|(end, _)| end));
    for end in ends {
        let Some(title) = db.alias(&reference[..end].to_lowercase())? else {
            continue;
        };
        let Some(fields) = db.book_fields(&title)? else {
            continue;
        };
        let index: Value = serde_json::from_slice(&fields)?;
        let schema = &index["schema"];
        let mut node = schema;
        let mut tail = reference[end..].trim_start_matches(DELIMITERS);
        let mut labels = Vec::new();
        let mut keys = Vec::new();
        while let Some(children) = node["nodes"].as_array().filter(|nodes| !nodes.is_empty()) {
            let Some((next, rest, label)) = leaf_child(children, tail) else {
                return Ok(None);
            };
            let Some(key) = next["key"].as_str() else {
                return Ok(None);
            };
            keys.push(key.to_owned());
            labels.extend(label.map(str::to_owned));
            tail = rest;
            node = next;
        }
        if tail.is_empty() {
            tail = if node["addressTypes"][0] == "Talmud" {
                "2a"
            } else {
                "1"
            };
        }
        let addresses: Vec<String> = tail.split(['.', ':', ' ']).map(str::to_owned).collect();
        if addresses.len() as u64 > node["depth"].as_u64().unwrap_or(0) {
            return Ok(None);
        }
        let positions: Option<Vec<_>> = addresses
            .iter()
            .enumerate()
            .map(|(i, a)| position(a, node["addressTypes"][i] == "Talmud"))
            .collect();
        let Some(positions) = positions else {
            return Ok(None);
        };
        let index_hebrew = primary_hebrew(schema).unwrap_or(&title).to_owned();
        return Ok(Some(Reference {
            hebrew: primary_hebrew(node).unwrap_or(&index_hebrew).to_owned(),
            index_hebrew,
            leaf: node.clone(),
            title,
            index,
            labels,
            keys,
            addresses,
            positions,
        }));
    }
    Ok(None)
}

fn normalize_edition(mut fields: Value) -> Value {
    let language = fields["language"].as_str().unwrap_or("");
    let rtl = language == "he";
    let family = match fields["actualLanguage"]
        .as_str()
        .filter(|v| !v.is_empty())
        .unwrap_or(language)
    {
        "he" => "hebrew",
        "en" => "english",
        "arc" if rtl => "hebrew",
        "arc" => "aramaic",
        "yi" => "yiddish",
        "es" => "spanish",
        "fr" => "french",
        "de" => "german",
        other => other,
    }
    .to_owned();
    fields["direction"] = (if rtl { "rtl" } else { "ltr" }).into();
    fields["languageFamilyName"] = family.into();
    fields["isSource"] = rtl.into();
    fields["isPrimary"] = false.into();
    fields
}

fn default_edition(title: &str, family: &str) -> Option<&'static str> {
    match (title, family) {
        ("Genesis", "hebrew") => Some("Tanach with Ta'amei Hamikra"),
        ("Genesis", "english") => Some("The Holy Scriptures: A New Translation (JPS 1917)"),
        ("Berakhot", "hebrew") => Some("William Davidson Edition - Vocalized Aramaic"),
        ("Berakhot", "english") => Some("William Davidson Edition - English"),
        ("The Book of Maccabees I" | "The Book of Maccabees II", "hebrew") => {
            Some("כתובים אחרונים - יצחק זעקיל פרענקיל")
        }
        ("The Book of Maccabees I" | "The Book of Maccabees II", "english") => {
            Some("Ben’s English Edition")
        }
        _ => None,
    }
}

pub(super) fn text(db: &Snapshot, raw: &str, query: &str) -> Result<Response> {
    let Some(fields) = arguments(query) else {
        return Ok(Response::empty(400));
    };
    if fields
        .iter()
        .any(|(key, value)| key != "version" && (key != "fill_in_missing_segments" || value != "0"))
        || fields
            .iter()
            .filter(|(key, _)| key == "fill_in_missing_segments")
            .count()
            > 1
    {
        return Ok(Response::empty(400));
    }
    let Some(reference) = resolve(db, raw)? else {
        return Ok(Response::empty(404));
    };
    let mut request: Vec<_> = fields
        .iter()
        .filter(|(key, _)| key == "version")
        .map(|(_, value)| value.as_str())
        .collect();
    if request.is_empty() {
        request.extend(["hebrew", "english"]);
    }
    if request.len() > 2 {
        return Ok(Response::empty(400));
    }

    let editions = db
        .editions(&reference.title)?
        .into_iter()
        .map(|(id, fields)| Ok((id, normalize_edition(serde_json::from_slice(&fields)?))))
        .collect::<Result<Vec<_>>>()?;
    let mut versions = Vec::new();
    for choice in &request {
        let (family, exact) = choice
            .split_once('|')
            .map_or((*choice, None), |(a, b)| (a, Some(b.replace('_', " "))));
        let preferred = exact
            .as_deref()
            .or_else(|| default_edition(&reference.title, family));
        let mut candidates: Vec<_> = editions
            .iter()
            .filter(|(_, fields)| {
                (family == "all"
                    || fields["languageFamilyName"] == family
                    || fields["language"] == family)
                    && exact
                        .as_ref()
                        .is_none_or(|title| fields["versionTitle"] == *title)
            })
            .collect();
        if let Some(title) = preferred {
            candidates.sort_by_key(|(_, fields)| fields["versionTitle"] != title);
        }
        for (id, fields) in candidates.into_iter().take(5) {
            let gz = db.chapter(*id)?.context("edition chapter missing")?;
            let edition: Value = serde_json::from_slice(&inflate(&gz, 32 * 1024 * 1024)?)?;
            let mut data = &edition;
            for key in &reference.keys {
                data = &data[key];
            }
            for address in &reference.positions {
                data = &data[address - 1];
            }
            if data.is_null() || data == "" || data.as_array().is_some_and(Vec::is_empty) {
                continue;
            }
            let mut version = fields.clone();
            version["text"] = data.clone();
            versions.push(version);
            break;
        }
    }
    if versions.is_empty() {
        return Ok(Response::empty(404));
    }

    let book = reference.book();
    let full_ref = format!("{} {}", book, reference.addresses.join(":"));
    let section = reference.section();
    let category = reference.index["categories"][0].as_str().unwrap_or("");
    let talmud = reference.leaf["addressTypes"][0] == "Talmud";
    let first = if talmud { "2a" } else { "1" };
    let start = if talmud { 3 } else { 1 };
    let count = reference.leaf["lengths"][0].as_u64().unwrap_or(0) as usize;
    let neighbor = |number: usize| {
        let address = if talmud {
            format!(
                "{}{}",
                number.div_ceil(2),
                if number % 2 == 1 { 'a' } else { 'b' }
            )
        } else {
            number.to_string()
        };
        format!("{book} {address}")
    };
    let mut result = json!({
        "versions": versions, "available_versions": editions.into_iter().map(|(_, fields)| fields).collect::<Vec<_>>(),
        "ref": full_ref, "heRef": format!("{} {}", reference.hebrew, reference.addresses.join(":")),
        "sections": reference.addresses, "toSections": reference.addresses, "sectionRef": section,
        "heSectionRef": format!("{} {}", reference.hebrew, reference.addresses[0]),
        "firstAvailableSectionRef": format!("{book} {first}"),
        "next": (reference.positions[0] < count).then(|| neighbor(reference.positions[0] + 1)),
        "prev": (reference.positions[0] > start).then(|| neighbor(reference.positions[0] - 1)),
        "isSpanning": false, "title": book, "book": book, "heTitle": reference.hebrew,
        "primary_category": category, "type": category, "indexTitle": reference.title,
        "heIndexTitle": reference.index_hebrew, "categories": reference.index["categories"],
        "isComplex": reference.index["schema"]["nodes"].as_array().is_some_and(|a| !a.is_empty()),
        "isDependant": false, "order": [], "collectiveTitle": null, "heCollectiveTitle": null,
        "alts": {}, "lengths": reference.leaf.get("lengths").cloned().unwrap_or(json!([])), "length": count,
        "textDepth": reference.leaf["depth"], "sectionNames": reference.leaf["sectionNames"],
        "addressTypes": reference.leaf["addressTypes"], "titleVariants": [], "heTitleVariants": [],
        "index_offsets_by_depth": null, "warnings": [],
    });
    if fields
        .iter()
        .any(|(key, _)| key == "fill_in_missing_segments")
        && full_ref == section
        && request.len() == 2
    {
        attach_metadata(db, &mut result, &section, &request)?;
    }
    Response::json(result)
}

fn attach_metadata(
    db: &Snapshot,
    response: &mut Value,
    section: &str,
    request: &[&str],
) -> Result<()> {
    let Some((digest, provider, raw)) = db.metadata(section)? else {
        return Ok(());
    };
    let provider: Value = serde_json::from_slice(&provider)?;
    let hebrew = provider["versionTitle"]
        .as_str()
        .context("metadata source title missing")?;
    let english = provider["English_versionTitle"]
        .as_str()
        .context("metadata translation title missing")?;
    if response["indexTitle"] != provider["book"]
        || !request.contains(&format!("hebrew|{hebrew}").as_str())
        || !request.contains(&format!("english|{english}").as_str())
    {
        return Ok(());
    }
    let payload: Value = serde_json::from_str(&raw)?;
    let refs = payload["refs"]
        .as_array()
        .context("metadata references missing")?;
    let versions = response["versions"]
        .as_array()
        .context("metadata versions missing")?;
    for (language, edition, field) in [("he", hebrew, "raw"), ("en", english, "english")] {
        let matching: Vec<_> = versions
            .iter()
            .filter(|v| v["language"] == language && v["versionTitle"] == edition)
            .collect();
        if matching.len() != 1 {
            return Ok(());
        }
        let v = matching[0];
        if v["actualLanguage"] != language
            || (language == "he" && v["license"] != provider["source_license"])
        {
            return Ok(());
        }
        let expected: Option<Vec<_>> = refs
            .iter()
            .map(|key| payload[field].get(key.as_str()?).cloned())
            .collect();
        if expected.is_none_or(|expected| v["text"].as_array() != Some(&expected)) {
            return Ok(());
        }
        if language == "en"
            && !v["license"].is_null()
            && v["license"] != ""
            && refs
                .iter()
                .filter_map(Value::as_str)
                .any(|key| payload["bindings"][key]["English_license_unset"] == true)
        {
            return Ok(());
        }
    }
    response["private_reader_metadata"] =
        json!({"schema":1, "provider_key":provider["key"], "SHA256":digest, "payload_json":raw});
    Ok(())
}

pub(super) fn related(db: &Snapshot, raw: &str) -> Result<Response> {
    let Some(reference) = resolve(db, raw)? else {
        return Ok(Response::empty(404));
    };
    let mut links = Vec::new();
    let mut seen_rows = HashSet::new();
    let mut seen_links = HashSet::new();
    for link in db.links(&reference.section())? {
        if !seen_rows.insert(link.row) {
            continue;
        }
        let (anchor, other, kind) = (link.anchor, link.other, link.kind);
        let Some(source) = resolve_link_source(db, &other)? else {
            continue;
        };
        seen_links.insert(link_identity(&anchor, &other, &kind));
        let category = if kind == "commentary" {
            "Commentary"
        } else {
            source.index["categories"][0].as_str().unwrap_or("Other")
        };
        links.push(json!({"anchorRef":anchor, "sourceRef":other, "ref":other,
            "sourceHeRef":format!("{} {}", source.index_hebrew, source.addresses.join(":")),
            "index_title":source.title, "category":category, "type":kind,
            "collectiveTitle":{"en":source.title,"he":source.index_hebrew}}));
    }

    // The imported `link` table can omit valid Sefaria relationships. Merge the
    // checked-in link metadata for the requested section, then keep fetching
    // every linked passage from the local, pinned text snapshot as usual.
    for link in pinned_commentary_links(&reference.section())? {
        let (anchor, other) = (&link.anchor, &link.source);
        if !seen_links.insert(link_identity(anchor, other, &link.kind)) {
            continue;
        }
        let Some(source) = resolve_link_source(db, other)? else {
            continue;
        };
        links.push(json!({"anchorRef":anchor,"sourceRef":other,"ref":other,
            "sourceHeRef":format!("{} {}", source.index_hebrew, source.addresses.join(":")),
            "index_title":source.title,"category":"Commentary","type":link.kind,
            "collectiveTitle":{"en":source.title,"he":source.index_hebrew}}));
    }
    Response::json(
        json!({"links":links,"sheets":[],"notes":[],"topics":[],"webpages":[],"media":[],"manuscripts":[],"guides":[]}),
    )
}

fn resolve_link_source(db: &Snapshot, raw: &str) -> Result<Option<Reference>> {
    if let Some(reference) = resolve(db, raw)? {
        return Ok(Some(reference));
    }
    let Some(first_segment) = range_start_reference(raw) else {
        return Ok(None);
    };
    resolve(db, &first_segment)
}

fn range_start_reference(raw: &str) -> Option<String> {
    let normalized = raw.replace('_', " ");
    let (prefix, final_segment) = normalized.rsplit_once(':')?;
    let (first, last) = final_segment.split_once('-')?;
    if first.is_empty()
        || last.is_empty()
        || !first.bytes().all(|byte| byte.is_ascii_digit())
        || !last.bytes().all(|byte| byte.is_ascii_digit())
        || first.starts_with('0')
        || last.starts_with('0')
    {
        return None;
    }
    let first_number = first.parse::<usize>().ok()?;
    let last_number = last.parse::<usize>().ok()?;
    if last_number < first_number || last_number - first_number > 512 {
        return None;
    }
    Some(format!("{prefix}:{first}"))
}

#[derive(Clone, serde::Deserialize)]
struct PinnedLink {
    refs: Vec<String>,
    #[serde(rename = "type")]
    kind: String,
}

struct CuratedCommentaryLink {
    anchor: String,
    source: String,
    kind: String,
}

const PINNED_LINKS_JSON: &str = include_str!("../../../../assets/library-links.json");

static PINNED_LINKS: OnceLock<std::result::Result<Vec<PinnedLink>, String>> = OnceLock::new();

fn pinned_commentary_links(section: &str) -> Result<Vec<CuratedCommentaryLink>> {
    let rows = PINNED_LINKS
        .get_or_init(|| serde_json::from_str(PINNED_LINKS_JSON).map_err(|error| error.to_string()));
    let rows = rows
        .as_ref()
        .map_err(|error| anyhow::anyhow!("invalid embedded Reader link metadata: {error}"))?;

    let mut result = Vec::new();
    for row in rows {
        if row.kind != "commentary" || row.refs.len() != 2 {
            continue;
        }
        let first_matches = anchor_in_section(section, &row.refs[0]);
        let second_matches = anchor_in_section(section, &row.refs[1]);
        let (anchor, source) = match (first_matches, second_matches) {
            (true, false) => (&row.refs[0], &row.refs[1]),
            (false, true) => (&row.refs[1], &row.refs[0]),
            _ => continue,
        };
        result.push(CuratedCommentaryLink {
            anchor: anchor.clone(),
            source: source.clone(),
            kind: row.kind.clone(),
        });
    }
    Ok(result)
}

fn normalized_reference(reference: &str) -> String {
    reference
        .replace('_', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn anchor_in_section(section: &str, anchor: &str) -> bool {
    let section = normalized_reference(section);
    let anchor = normalized_reference(anchor);
    anchor == section
        || anchor
            .strip_prefix(&section)
            .is_some_and(|tail| tail.starts_with(':') || tail.starts_with(';'))
}

fn link_identity(anchor: &str, source: &str, kind: &str) -> (String, String, String) {
    (
        normalized_reference(anchor),
        normalized_reference(source),
        kind.to_owned(),
    )
}

#[cfg(test)]
mod related_tests {
    use super::{anchor_in_section, pinned_commentary_links, range_start_reference};

    #[test]
    fn pinned_shabbat_commentary_is_available_by_daf_and_stays_scoped() {
        let links = pinned_commentary_links("Shabbat 2a").expect("embedded links parse");
        assert_eq!(links.len(), 81);
        assert_eq!(
            links
                .iter()
                .filter(|link| link.source.starts_with("Rashi on Shabbat 2a:"))
                .count(),
            16
        );
        assert!(pinned_commentary_links("Shabbat 20b")
            .expect("embedded links parse")
            .is_empty());
    }

    #[test]
    fn commentary_anchor_matching_respects_reference_boundaries_and_ranges() {
        assert!(anchor_in_section("Shabbat 2a", "Shabbat 2a:2-3"));
        assert!(anchor_in_section("Shabbat 2a", "Shabbat_2a:3"));
        assert!(!anchor_in_section("Shabbat 2a", "Shabbat 2ab:3"));
        assert!(!anchor_in_section("Shabbat 2a", "Shabbat 20a:3"));
    }

    #[test]
    fn commentary_source_range_resolves_through_its_first_pinned_segment() {
        assert_eq!(
            range_start_reference("Penei Yehoshua on Shabbat 2a:11-12").as_deref(),
            Some("Penei Yehoshua on Shabbat 2a:11")
        );
        assert_eq!(range_start_reference("Shabbat 2a:12-11"), None);
        assert_eq!(range_start_reference("Shabbat 2a:1-9999"), None);
    }

    #[cfg(feature = "builder")]
    #[test]
    fn related_route_merges_pinned_commentary_and_resolves_local_work_metadata() {
        use crate::{MapId, RawEntry, Snapshot, SnapshotBuilder};
        use serde_json::json;
        use serde_json::Value;
        use std::path::PathBuf;

        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let temp_root = std::env::var_os("TMPDIR").unwrap_or_else(|| "/tmp".into());
        let output = PathBuf::from(temp_root).join(format!(
            "reader-related-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock")
                .as_nanos()
        ));
        let _scratch = Scratch(output.clone());
        let mut builder = SnapshotBuilder::create(&output).expect("create snapshot fixture");
        for map in MapId::ALL {
            let rows: Vec<anyhow::Result<RawEntry>> = match map {
                MapId::Alias => [
                    ("penei yehoshua on shabbat", "Penei Yehoshua on Shabbat"),
                    ("rashi on shabbat", "Rashi on Shabbat"),
                    ("shabbat", "Shabbat"),
                ]
                .into_iter()
                .map(|(alias, title)| {
                    Ok(RawEntry::new(alias, 0, [], title.as_bytes().to_vec()))
                })
                .collect(),
                MapId::BookIndex => [
                    (
                        "Penei Yehoshua on Shabbat",
                        json!({"categories":["Talmud"],"schema":{"titles":[{"lang":"he","primary":true,"text":"פני יהושע על שבת"}],"depth":2,"addressTypes":["Talmud","Integer"]}}),
                    ),
                    (
                        "Rashi on Shabbat",
                        json!({"categories":["Talmud"],"schema":{"titles":[{"lang":"he","primary":true,"text":"רש״י על שבת"}],"depth":3,"addressTypes":["Talmud","Integer","Integer"]}}),
                    ),
                    (
                        "Shabbat",
                        json!({"categories":["Talmud"],"schema":{"titles":[{"lang":"he","primary":true,"text":"שבת"}],"depth":1,"addressTypes":["Talmud"]}}),
                    ),
                ]
                .into_iter()
                .map(|(title, fields)| {
                    Ok(RawEntry::new(
                        title,
                        0,
                        [],
                        serde_json::to_vec(&fields).expect("serialize book fields"),
                    ))
                })
                .collect(),
                _ => Vec::new(),
            };
            builder
                .add_map(map, rows)
                .expect("add snapshot fixture map");
        }
        builder.finish().expect("finish snapshot fixture");

        let snapshot = Snapshot::open(&output).expect("open snapshot fixture");
        let response = super::related(&snapshot, "Shabbat_2a").expect("related response");
        assert_eq!(response.code, 200);
        let body: Value = serde_json::from_slice(&response.body).expect("JSON response");
        let links = body["links"].as_array().expect("links array");
        assert_eq!(links.len(), 20);
        assert_eq!(
            links
                .iter()
                .filter(|link| link["sourceRef"] == "Penei Yehoshua on Shabbat 2a:11-12")
                .count(),
            1
        );
        assert_eq!(
            links
                .iter()
                .filter(|link| link["index_title"] == "Penei Yehoshua on Shabbat")
                .count(),
            4
        );
        assert_eq!(
            links
                .iter()
                .filter(|link| link["sourceRef"]
                    .as_str()
                    .is_some_and(|source| source.starts_with("Rashi on Shabbat 2a:")))
                .count(),
            16
        );
        assert!(links.iter().all(|link| {
            link["category"] == "Commentary"
                && link["type"] == "commentary"
                && (link["index_title"] == "Rashi on Shabbat"
                    || link["index_title"] == "Penei Yehoshua on Shabbat")
                && link["anchorRef"]
                    .as_str()
                    .is_some_and(|anchor| anchor.starts_with("Shabbat 2a:"))
        }));
    }
}
