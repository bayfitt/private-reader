use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashSet;

use crate::catalog::{arguments, inflate, Response};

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

fn resolve(db: &Connection, raw: &str) -> Result<Option<Reference>> {
    let normalized = raw.replace('_', " ");
    let reference = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    if reference.chars().count() > 360 {
        return Ok(None);
    }
    let mut alias = db.prepare_cached(
        "SELECT b.title,b.fields FROM alias a JOIN book_index b ON b.title=a.title WHERE a.name=?1",
    )?;
    let ends = std::iter::once(reference.len())
        .chain(reference.rmatch_indices(DELIMITERS).map(|(end, _)| end));
    for end in ends {
        let matched = alias
            .query_row([reference[..end].to_lowercase()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
            })
            .optional()?;
        let Some((title, fields)) = matched else {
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

pub fn text(db: &Connection, raw: &str, query: &str) -> Result<Response> {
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

    let mut list = db.prepare_cached("SELECT id,fields FROM edition WHERE title=?1 ORDER BY id")?;
    let mut editions = Vec::new();
    let mut rows = list.query([&reference.title])?;
    while let Some(row) = rows.next()? {
        editions.push((
            row.get::<_, i64>(0)?,
            normalize_edition(serde_json::from_slice(&row.get::<_, Vec<u8>>(1)?)?),
        ));
    }
    let mut versions = Vec::new();
    let mut material = db.prepare_cached("SELECT chapter FROM edition WHERE id=?1")?;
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
            let gz: Vec<u8> = material.query_row([id], |row| row.get(0))?;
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
    db: &Connection,
    response: &mut Value,
    section: &str,
    request: &[&str],
) -> Result<()> {
    let pack = db
        .query_row(
            "SELECT sha256,provider,payload FROM native_metadata WHERE ref=?1",
            [section],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((digest, provider, raw)) = pack else {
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

pub fn related(db: &Connection, raw: &str) -> Result<Response> {
    let Some(reference) = resolve(db, raw)? else {
        return Ok(Response::empty(404));
    };
    let section = reference.section();
    let start = format!("{section}:");
    let end = format!("{section};");
    let mut select = db.prepare_cached("SELECT anchor,row,other,kind FROM link WHERE anchor=?1 OR (anchor>=?2 AND anchor<?3) ORDER BY row,rowid LIMIT 12000")?;
    let mut rows = select.query([section, start, end])?;
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    while let Some(row) = rows.next()? {
        if !seen.insert(row.get::<_, i64>(1)?) {
            continue;
        }
        let anchor: String = row.get(0)?;
        let other: String = row.get(2)?;
        let kind: String = row.get(3)?;
        let Some(source) = resolve(db, &other)? else {
            continue;
        };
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
    Response::json(
        json!({"links":links,"sheets":[],"notes":[],"topics":[],"webpages":[],"media":[],"manuscripts":[],"guides":[]}),
    )
}
