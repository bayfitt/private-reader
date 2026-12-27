//! Server-side print jobs resolved from short handles in the pinned public API.
//! The request never contains passage text or arbitrary URLs.
use super::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

pub const MAX_REQUEST_BYTES: usize = 20 * 1024;
pub const MAX_SECTIONS: usize = 128;
pub const MAX_SECTION_PARTS: usize = 128;
pub const MAX_PDF_BYTES: usize = 12_000_000;
pub const MAX_PAGES: usize = 2048;
const MAX_CATALOG_SHARDS: usize = 64;
const MAX_INDEX_SHARDS: usize = 512;
const MAX_OBJECTS_PER_SECTION_BYTES: usize = 12 * 1024 * 1024;
/// Bound all catalogue, index, and passage responses accepted for one render.
/// The per-section cap still permits a small number of large sections while
/// this aggregate cap prevents a 128-section request from multiplying it.
pub const MAX_RENDER_INPUT_BYTES: usize = 32 * 1024 * 1024;
const MAX_RENDER_FETCH_BYTES: usize = MAX_OBJECTS_PER_SECTION_BYTES;

#[derive(Default)]
struct RenderInputBudget {
    fetched: usize,
}

impl RenderInputBudget {
    fn account(&mut self, bytes: usize) -> Result<()> {
        if bytes > MAX_RENDER_FETCH_BYTES {
            return Err("One public print object exceeds the 12 MiB response limit".into());
        }
        self.fetched = self
            .fetched
            .checked_add(bytes)
            .ok_or("Remote print input size overflow")?;
        if self.fetched > MAX_RENDER_INPUT_BYTES {
            return Err("Remote print inputs exceed the 32 MiB per-render limit".into());
        }
        Ok(())
    }
}

fn fetch_bounded<F>(
    fetch: &mut F,
    budget: &mut RenderInputBudget,
    path: &str,
) -> Result<String>
where
    F: FnMut(&str) -> Result<String>,
{
    let response = fetch(path)?;
    budget.account(response.len())?;
    Ok(response)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Metadata,
    Pdf,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectRef {
    pub id: String,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SourceRef {
    pub book: String,
    #[serde(rename = "ref")]
    pub reference: String,
    /// Zero-based section index in the pinned work metadata.
    pub section: u32,
    /// Selected edition IDs. `None` preserves the server's default edition.
    pub he: Option<String>,
    pub en: Option<String>,
    pub parts: Vec<ObjectRef>,
    /// One-based inclusive verse bounds. `to == 0` means the section end.
    pub from: u32,
    pub to: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub format: String,
    pub mode: Mode,
    pub settings: Settings,
    pub sources: Vec<SourceRef>,
    /// `None` means all pages for PDF mode.
    pub pages: Option<Vec<usize>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PrintMetadata {
    pub pages: usize,
    pub width: f32,
    pub height: f32,
    pub notices: Vec<String>,
}

pub enum RenderResponse {
    Metadata(PrintMetadata),
    Pdf(Vec<u8>),
}

pub struct RemotePrepared {
    pub snapshot: Snapshot,
    pub metadata: PrintMetadata,
    pub mode: Mode,
    pub pages: Option<Vec<usize>>,
}

fn id(value: &str) -> bool {
    value.len() == 32
        && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn sha(value: &str, id: &str) -> bool {
    value.len() == 64
        && value.starts_with(id)
        && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_label(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.len() <= limit
        && !value.chars().any(|c| c.is_control())
}

fn validate_source(source: &SourceRef) -> Result<()> {
    if !valid_label(&source.book, 256)
        || !valid_label(&source.reference, 360)
        || source.section >= 1_000_000
        || source.from == 0
        || source.to != 0 && source.to < source.from
        || source.to >= 1_000_000
        || source.parts.is_empty()
        || source.parts.len() > MAX_SECTION_PARTS
    {
        return Err("Invalid remote print section or verse range".into());
    }
    for selected in [&source.he, &source.en].into_iter().flatten() {
        if !id(selected) {
            return Err("Invalid selected edition ID".into());
        }
    }
    let mut seen = HashSet::with_capacity(source.parts.len());
    for part in &source.parts {
        if !id(&part.id) || !sha(&part.sha256, &part.id) || !seen.insert(part.id.as_str()) {
            return Err("Invalid or duplicate public object handle".into());
        }
    }
    Ok(())
}

fn validate_request(request: &Request) -> Result<()> {
    if !matches!(request.format.as_str(), "reader-print-v1" | "reader-print-v2")
        || request.sources.is_empty()
        || request.sources.len() > MAX_SECTIONS
        || request.settings.title.len() > 2048
    {
        return Err("Invalid remote print request".into());
    }
    request.settings.validate()?;
    let book = &request.sources[0].book;
    for source in &request.sources {
        validate_source(source)?;
        if &source.book != book {
            return Err("A remote print request may contain one work at a time".into());
        }
    }
    match (request.mode, request.pages.as_deref()) {
        (Mode::Metadata, None) | (Mode::Pdf, None) => (),
        (Mode::Metadata, Some(_)) => return Err("Metadata request cannot select PDF pages".into()),
        (Mode::Pdf, Some(pages)) => {
            if pages.is_empty() || pages.len() > MAX_PAGES
                || pages.iter().any(|page| *page == 0 || *page > MAX_PAGES)
                || pages.windows(2).any(|pair| pair[0] >= pair[1])
            {
                return Err("Invalid selected PDF page list".into());
            }
        }
    }
    Ok(())
}

pub fn parse_request(bytes: &[u8]) -> Result<Request> {
    if bytes.is_empty() || bytes.len() > MAX_REQUEST_BYTES {
        return Err("Remote print request exceeds 20 KiB".into());
    }
    let request: Request = serde_json::from_slice(bytes).map_err(|_| "Invalid remote print JSON")?;
    validate_request(&request)?;
    Ok(request)
}

/// Validate the raw HTTP response returned by the fixed private print route.
/// Keeping this parser in Rust means the Android dialog never trusts response
/// lengths, content types, or metadata supplied by the network.
pub fn parse_http_response(bytes: &[u8], expected: Mode) -> Result<RenderResponse> {
    const MAX_HEADER_BYTES: usize = 16 * 1024;
    const MAX_TOTAL_BYTES: usize = MAX_PDF_BYTES + MAX_HEADER_BYTES + 4;
    if bytes.is_empty() || bytes.len() > MAX_TOTAL_BYTES {
        return Err("Remote print response exceeds bounds".into());
    }
    let boundary = bytes.windows(4).position(|part| part == b"\r\n\r\n")
        .filter(|position| *position <= MAX_HEADER_BYTES)
        .ok_or("Remote print response has invalid headers")?;
    let header = std::str::from_utf8(&bytes[..boundary])
        .map_err(|_| "Remote print response headers are not ASCII")?;
    let mut lines = header.split("\r\n");
    let status = lines.next().ok_or("Remote print response has no status")?;
    if !(status.starts_with("HTTP/1.0 200 ") || status.starts_with("HTTP/1.1 200 ")) {
        return Err("Remote print service did not return HTTP 200".into());
    }
    let mut content_type: Option<&str> = None;
    let mut content_length: Option<usize> = None;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or("Invalid remote print header")?;
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err("Remote print transfer encoding is unsupported".into());
        }
        if name.eq_ignore_ascii_case("content-type") {
            if content_type.is_some() {
                return Err("Duplicate remote print content type".into());
            }
            content_type = Some(value.trim());
        } else if name.eq_ignore_ascii_case("content-length") {
            if content_length.is_some() {
                return Err("Duplicate remote print content length".into());
            }
            let raw = value.trim();
            if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err("Invalid remote print content length".into());
            }
            content_length = Some(raw.parse().map_err(|_| "Invalid remote print content length")?);
        }
    }
    let body_start = boundary + 4;
    let body = &bytes[body_start..];
    if content_length != Some(body.len()) {
        return Err("Remote print response length does not match its body".into());
    }
    match (expected, content_type) {
        (Mode::Metadata, Some("application/json")) => {
            let metadata: PrintMetadata = serde_json::from_slice(body)
                .map_err(|_| "Invalid remote print metadata")?;
            if metadata.pages == 0 || metadata.pages > MAX_PAGES
                || !metadata.width.is_finite() || !(144. ..=2000.).contains(&metadata.width)
                || !metadata.height.is_finite() || !(144. ..=2000.).contains(&metadata.height)
                || metadata.notices.len() > MAX_PAGES
                || metadata.notices.iter().any(|notice| notice.len() > 4096 || notice.chars().any(char::is_control))
            {
                return Err("Remote print metadata is outside supported bounds".into());
            }
            Ok(RenderResponse::Metadata(metadata))
        }
        (Mode::Pdf, Some("application/pdf")) => {
            if body.is_empty() || body.len() > MAX_PDF_BYTES || !body.starts_with(b"%PDF-")
                || !body.windows(5).rev().take(2048).any(|part| part == b"%%EOF")
            {
                return Err("Remote print service returned an invalid PDF".into());
            }
            Ok(RenderResponse::Pdf(body.to_vec()))
        }
        (Mode::Metadata, _) => Err("Remote print metadata has an unsupported content type".into()),
        (Mode::Pdf, _) => Err("Remote print PDF has an unsupported content type".into()),
    }
}

pub fn source_from_metadata_json(
    metadata: &str,
    section: usize,
    he: Option<&str>,
    en: Option<&str>,
    from: u32,
    to: u32,
) -> Result<SourceRef> {
    let value: Value = serde_json::from_str(metadata).map_err(|_| "Invalid public work metadata")?;
    if value["public"] != true {
        return Err("Remote printing requires public object metadata".into());
    }
    let book = value["title"].as_str().filter(|name| !name.is_empty())
        .ok_or("Missing public work title")?.to_owned();
    let rows = value["sections"].as_array().ok_or("Missing public work sections")?;
    let row = rows.get(section).ok_or("Print section outside work metadata")?;
    let reference = row["ref"].as_str().filter(|name| !name.is_empty())
        .ok_or("Missing public section reference")?.to_owned();
    let handles = row["parts"].as_array().filter(|parts| !parts.is_empty() && parts.len() <= MAX_SECTION_PARTS)
        .ok_or("Missing public section object handles")?;
    let parts = handles.iter().map(|handle| {
        Ok(ObjectRef {
            id: handle["id"].as_str().ok_or("Missing public object ID")?.to_owned(),
            sha256: handle["sha256"].as_str().ok_or("Missing public object checksum")?.to_owned(),
        })
    }).collect::<Result<Vec<_>>>()?;
    let editions = value["editions"].as_array().ok_or("Missing public edition index")?;
    let selected = |id: Option<&str>, slot: &str| -> Result<Option<String>> {
        let Some(id) = id.filter(|id| !id.is_empty()) else { return Ok(None); };
        if !editions.iter().any(|edition| {
            (edition["id"].as_str() == Some(id) || edition["key"].as_str() == Some(id))
                && edition["slot"].as_str() == Some(slot)
        }) {
            return Err("Selected edition is not available in this work".into());
        }
        Ok(Some(id.to_owned()))
    };
    let source = SourceRef {
        book,
        reference,
        section: u32::try_from(section).map_err(|_| "Invalid public section index")?,
        he: selected(he, "he")?,
        en: selected(en, "en")?,
        parts,
        from,
        to,
    };
    validate_source(&source)?;
    Ok(source)
}

pub fn encode_request(
    mode: Mode,
    settings: Settings,
    sources: Vec<SourceRef>,
    pages: Option<Vec<usize>>,
) -> Result<Vec<u8>> {
    // A v1 renderer ignores new nested settings. Require v2 for transliteration
    // so an older server triggers the existing local fallback instead of
    // producing a PDF with the wrong line breaks.
    let format = if settings.columns[1] { "reader-print-v2" } else { "reader-print-v1" };
    let request = Request { format: format.into(), mode, settings, sources, pages };
    validate_request(&request)?;
    let bytes = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err("Remote print request exceeds 20 KiB; use local printing".into());
    }
    Ok(bytes)
}

fn handle_value(handle: &ObjectRef) -> Value {
    serde_json::json!({"id":handle.id,"sha256":handle.sha256})
}

fn fetch_object<F>(fetch: &mut F, family: &str, handle: &Value) -> Result<(Value, String)>
where
    F: FnMut(&str) -> Result<String>,
{
    let path = crate::public_api::object_path(family, handle)?;
    let raw = fetch(&path)?;
    let value = crate::public_api::verified_object(&raw, family, handle)?;
    Ok((value, raw))
}

fn catalog_work<F>(book: &str, fetch: &mut F) -> Result<(Value, Value)>
where
    F: FnMut(&str) -> Result<String>,
{
    let root_raw = fetch("/api/catalog.json")?;
    if root_raw.len() > 1_000_000 {
        return Err("Public catalog root exceeds limits".into());
    }
    let root: Value = serde_json::from_str(&root_raw).map_err(|_| "Invalid public catalog root")?;
    let shards = root["catalog"].as_array()
        .filter(|shards| !shards.is_empty() && shards.len() <= MAX_CATALOG_SHARDS)
        .ok_or("Invalid public catalog shard list")?;
    if root["schema"] != 1 || root["kind"] != "root"
        || root["works"].as_u64().filter(|n| *n <= 10_000).is_none()
    {
        return Err("Unsupported public catalog root".into());
    }
    let mut found: Option<Value> = None;
    for shard in shards {
        let (body, _) = fetch_object(fetch, "catalog", shard)?;
        if body["kind"] != "catalog" {
            return Err("Invalid public catalog shard".into());
        }
        let works = body["works"].as_array().ok_or("Missing public catalog works")?;
        for work in works.iter().filter(|work| work["title"] == book) {
            if found.replace(work.clone()).is_some() {
                return Err("Duplicate work title in public catalog".into());
            }
        }
        if found.is_some() {
            break;
        }
    }
    let work = found.ok_or("Work is not in the pinned public catalog")?;
    let handle = &work["work"];
    let (metadata, _) = fetch_object(fetch, "catalog", handle)?;
    if metadata["kind"] != "work" || metadata["title"] != book {
        return Err("Public work metadata identity differs".into());
    }
    Ok((work, metadata))
}

fn section_index<F>(
    work: &Value,
    metadata: &Value,
    sources: &[SourceRef],
    fetch: &mut F,
) -> Result<HashMap<u32, Value>>
where
    F: FnMut(&str) -> Result<String>,
{
    let handles = metadata["index"].as_array()
        .filter(|handles| !handles.is_empty() && handles.len() <= MAX_INDEX_SHARDS)
        .ok_or("Missing public section index objects")?;
    let expected = work["sections"].as_u64().filter(|n| *n <= 1_000_000)
        .ok_or("Invalid public section count")? as u32;
    let requested: HashSet<u32> = sources.iter().map(|source| source.section).collect();
    let max_index = requested.iter().copied().max().ok_or("No print sections")?;
    if max_index >= expected {
        return Err("Print section outside pinned work metadata".into());
    }
    let book = work["title"].as_str().ok_or("Missing catalog work title")?;
    let mut sections = HashMap::with_capacity(requested.len());
    let mut index = 0u32;
    for handle in handles {
        let (body, _) = fetch_object(fetch, "catalog", handle)?;
        if body["kind"] != "sections" || body["book"] != book {
            return Err("Public section index identity differs".into());
        }
        let rows = body["sections"].as_array().ok_or("Missing public sections")?;
        for row in rows {
            if requested.contains(&index) {
                sections.insert(index, row.clone());
            }
            index = index.checked_add(1).ok_or("Public section index overflow")?;
            if index > max_index && sections.len() == requested.len() {
                break;
            }
        }
        if index > max_index && sections.len() == requested.len() {
            break;
        }
    }
    if sections.len() != requested.len() {
        return Err("Public section index is incomplete".into());
    }
    Ok(sections)
}

fn selected_editions(metadata: &Value, source: &SourceRef) -> Result<()> {
    let editions = metadata["editions"].as_array().ok_or("Missing public edition metadata")?;
    for (id, slot) in [(&source.he, "he"), (&source.en, "en")] {
        if let Some(id) = id {
            if !editions.iter().any(|edition| edition["id"] == *id && edition["slot"] == slot) {
                return Err("Selected edition differs from pinned work metadata".into());
            }
        }
    }
    Ok(())
}

fn same_handles(section: &Value, requested: &[ObjectRef]) -> Result<()> {
    let handles = section["parts"].as_array().ok_or("Missing section passage handles")?;
    let actual = handles.iter().map(|handle| {
        Ok(ObjectRef {
            id: handle["id"].as_str().ok_or("Missing section object ID")?.to_owned(),
            sha256: handle["sha256"].as_str().ok_or("Missing section object checksum")?.to_owned(),
        })
    }).collect::<Result<Vec<_>>>()?;
    if actual != requested {
        return Err("Passage handles differ from the pinned section".into());
    }
    Ok(())
}

fn selected_verses<F>(
    source: &SourceRef,
    section: &Value,
    metadata: &Value,
    fetch: &mut F,
) -> Result<Vec<Verse>>
where
    F: FnMut(&str) -> Result<String>,
{
    same_handles(section, &source.parts)?;
    selected_editions(metadata, source)?;
    let mut parts = Vec::with_capacity(source.parts.len());
    let mut total = 0usize;
    for part in &source.parts {
        let handle = handle_value(part);
        let (body, raw) = fetch_object(fetch, "passages", &handle)?;
        total = total.checked_add(raw.len()).ok_or("Passage size overflow")?;
        if total > MAX_OBJECTS_PER_SECTION_BYTES {
            return Err("Passage section exceeds print bounds".into());
        }
        if body["kind"] != "passage" || body["book"] != source.book || body["ref"] != source.reference {
            return Err("Passage object differs from the pinned print section".into());
        }
        parts.push(serde_json::json!({"handle":handle,"body":raw}));
    }
    let packet = serde_json::json!({
        "format":"public-v1",
        "book":source.book,
        "ref":source.reference,
        "section":source.section,
        "editions":metadata["editions"],
        "he":source.he.as_deref().unwrap_or(""),
        "en":source.en.as_deref().unwrap_or(""),
        "parts":parts
    });
    let bytes = serde_json::to_vec(&packet).map_err(|e| e.to_string())?;
    // As in the Android reader and local print path, project ordinary text
    // into word-aligned lanes. A stored paragraph has no word boundaries.
    let chapter = crate::public_api::parse_packet(packet, &bytes, true)?;
    let end = if source.to == 0 { chapter.verses.len() } else { source.to as usize };
    if source.from as usize > chapter.verses.len() || end < source.from as usize || end > chapter.verses.len() {
        return Err("Paragraph range outside verified section".into());
    }
    Ok(chapter.verses[source.from as usize - 1..end].to_vec())
}

pub fn prepare<F>(
    request_bytes: &[u8],
    workspace: &Path,
    fonts: &Fonts,
    cancel: &AtomicBool,
    mut fetch: F,
) -> Result<RemotePrepared>
where
    F: FnMut(&str) -> Result<String>,
{
    let request = parse_request(request_bytes)?;
    if cancel.load(Ordering::Relaxed) {
        return Err("Canceled".into());
    }
    let mut budget = RenderInputBudget::default();
    let mut bounded_fetch = |path: &str| fetch_bounded(&mut fetch, &mut budget, path);
    let (work, metadata) = catalog_work(&request.sources[0].book, &mut bounded_fetch)?;
    let sections = section_index(&work, &metadata, &request.sources, &mut bounded_fetch)?;
    let sources_dir = workspace.join("remote-sources");
    let pages_dir = workspace.join("remote-pages");
    let _ = fs::remove_dir_all(&sources_dir);
    let _ = fs::remove_dir_all(&pages_dir);
    fs::create_dir_all(&sources_dir).map_err(|e| e.to_string())?;
    let mut paths: Vec<PathBuf> = Vec::with_capacity(request.sources.len());
    for (number, source) in request.sources.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Canceled".into());
        }
        let section = sections.get(&source.section).ok_or("Print section is not in the pinned index")?;
        if section["ref"] != source.reference {
            return Err("Print section reference differs from pinned index".into());
        }
        let verses = selected_verses(source, section, &metadata, &mut bounded_fetch)?;
        let path = sources_dir.join(format!("section-{number}.json"));
        fs::write(&path, serde_json::to_vec(&verses).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        paths.push(path);
    }
    let snapshot = paginate(&paths, request.settings, &pages_dir, fonts, cancel)?;
    let (width, height) = snapshot.settings.dimensions();
    let prepared = RemotePrepared {
        metadata: PrintMetadata {
            pages: snapshot.pages,
            width,
            height,
            notices: snapshot.notices.clone(),
        },
        snapshot,
        mode: request.mode,
        pages: request.pages,
    };
    Ok(prepared)
}

pub fn pdf(
    snapshot: &Snapshot,
    selected_pages: Option<&[usize]>,
    fonts: &Fonts,
    cancel: &AtomicBool,
) -> Result<Vec<u8>> {
    let all_pages;
    let pages = if let Some(pages) = selected_pages {
        pages
    } else {
        all_pages = (1..=snapshot.pages).collect::<Vec<_>>();
        &all_pages
    };
    if pages.is_empty() || pages.len() > MAX_PAGES
        || pages.iter().any(|page| *page == 0 || *page > snapshot.pages)
        || pages.windows(2).any(|pair| pair[0] >= pair[1])
    {
        return Err("Invalid selected PDF page list".into());
    }
    let bytes = super::pdf_with_size_limit(snapshot, pages, fonts, cancel, Some(MAX_PDF_BYTES))?;
    if bytes.len() > MAX_PDF_BYTES {
        return Err("PDF exceeds the 12 MiB remote response limit; use local printing".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source() -> SourceRef {
        SourceRef {
            book: "Genesis".into(),
            reference: "Genesis 1".into(),
            section: 0,
            he: Some("11111111111111111111111111111111".into()),
            en: None,
            parts: vec![ObjectRef {
                id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
                sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa00000000000000000000000000000000".into(),
            }],
            from: 1,
            to: 0,
        }
    }

    #[test]
    fn render_input_budget_bounds_single_and_aggregate_fetches() {
        let mut budget = RenderInputBudget::default();
        budget.account(MAX_RENDER_FETCH_BYTES).unwrap();
        budget.account(MAX_RENDER_FETCH_BYTES).unwrap();
        budget
            .account(MAX_RENDER_INPUT_BYTES - 2 * MAX_RENDER_FETCH_BYTES)
            .unwrap();
        assert_eq!(budget.fetched, MAX_RENDER_INPUT_BYTES);
        assert!(budget.account(1).is_err());

        let mut budget = RenderInputBudget::default();
        assert!(budget.account(MAX_RENDER_FETCH_BYTES + 1).is_err());
        assert!(budget.account(usize::MAX).is_err());
    }

    #[test]
    fn transliteration_requires_a_capable_renderer_and_round_trips() {
        for limit in [Some(0), Some(23), Some(65), None] {
            let settings = Settings {
                compression_limit: Some(35),
                transliteration_compression_limit: limit,
                ..Settings::default()
            };
            for mode in [Mode::Metadata, Mode::Pdf] {
                let bytes = encode_request(mode, settings.clone(), vec![source()], None).unwrap();
                let decoded = parse_request(&bytes).unwrap();
                assert_eq!(decoded.format, "reader-print-v2");
                assert_eq!(decoded.settings.transliteration_compression_limit, limit);
                assert_eq!(decoded.settings.compression_limit, Some(35));
                let mut wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                wire["transliteration_compression_limit"] = serde_json::json!(12);
                assert!(parse_request(&serde_json::to_vec(&wire).unwrap()).is_err());
            }
        }
        let mut settings = Settings::default();
        settings.columns[1] = false;
        let bytes = encode_request(Mode::Metadata, settings, vec![source()], None).unwrap();
        assert_eq!(parse_request(&bytes).unwrap().format, "reader-print-v1");
        let mut legacy: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        legacy["settings"].as_object_mut().unwrap().remove("transliteration_compression_limit");
        assert_eq!(parse_request(&serde_json::to_vec(&legacy).unwrap()).unwrap()
            .settings.transliteration_compression_limit, None);
        legacy["format"] = serde_json::json!("reader-print-v999");
        assert!(parse_request(&serde_json::to_vec(&legacy).unwrap()).is_err());
    }

    #[test]
    fn remote_request_limits_ids_ranges_and_page_semantics() {
        let settings = Settings::default();
        let bytes = encode_request(Mode::Pdf, settings.clone(), vec![source()], None).unwrap();
        let request = parse_request(&bytes).unwrap();
        assert_eq!(request.mode, Mode::Pdf);
        assert_eq!(request.pages, None);
        assert_eq!(request.sources[0].to, 0);
        assert!(encode_request(Mode::Metadata, settings.clone(), vec![source()], Some(vec![1])).is_err());
        assert!(encode_request(Mode::Pdf, settings, vec![source()], Some(vec![2, 1])).is_err());
        assert!(parse_request(&vec![b' '; MAX_REQUEST_BYTES + 1]).is_err());
    }

    #[test]
    fn source_refs_are_built_from_public_metadata_without_text() {
        let metadata = serde_json::json!({
            "public": true,
            "title": "Genesis",
            "editions": [{"id":"11111111111111111111111111111111","slot":"he"}],
            "sections": [{
                "ref":"Genesis 1",
                "parts":[{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa00000000000000000000000000000000"}]
            }]
        }).to_string();
        let source = source_from_metadata_json(&metadata, 0, Some("11111111111111111111111111111111"), None, 1, 0).unwrap();
        assert_eq!(source.reference, "Genesis 1");
        assert_eq!(source.parts.len(), 1);
        assert!(source_from_metadata_json(&metadata, 0, Some("22222222222222222222222222222222"), None, 1, 0).is_err());
    }

    #[test]
    fn raw_print_responses_are_strictly_bounded_and_typed() {
        let metadata = br#"{"pages":2,"width":612.0,"height":792.0,"notices":[]}"#;
        let response = [
            format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", metadata.len()).as_bytes(),
            metadata,
        ].concat();
        match parse_http_response(&response, Mode::Metadata).unwrap() {
            RenderResponse::Metadata(metadata) => assert_eq!(metadata.pages, 2),
            _ => panic!("metadata response parsed as PDF"),
        }

        let pdf = b"%PDF-1.4\n%%EOF\n";
        let response = [
            format!("HTTP/1.1 200 OK\r\nContent-Type: application/pdf\r\nContent-Length: {}\r\n\r\n", pdf.len()).as_bytes(),
            pdf,
        ].concat();
        match parse_http_response(&response, Mode::Pdf).unwrap() {
            RenderResponse::Pdf(body) => assert_eq!(body, pdf),
            _ => panic!("PDF response parsed as metadata"),
        }

        assert!(parse_http_response(&response, Mode::Metadata).is_err());
        let mismatch = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}";
        assert!(parse_http_response(mismatch, Mode::Metadata).is_err());
        let chunked = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n{}";
        assert!(parse_http_response(chunked, Mode::Metadata).is_err());
    }
}
