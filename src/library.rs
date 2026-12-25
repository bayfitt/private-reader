//! Native, fail-closed adapter for the existing structured private library API.
//! Compiled pins contain metadata and hashes only, never source text.
use crate::*;
use serde::Deserialize;
use serde_json::Value;
use std::{collections::{HashMap, HashSet}, sync::OnceLock};

pub const MAX_LIBRARY_BODY: usize = 12_000_000;

#[derive(Deserialize)]
struct OrderPath {
    categories: Vec<String>,
    #[serde(rename = "heCategories")]
    he_categories: Vec<String>,
}

#[derive(Deserialize)]
struct OrderSnapshot {
    source: String,
    captured: String,
    source_sha256: String,
    snapshot_manifest_sha256: String,
    catalog_works: usize,
    common_works: usize,
    private_extra_works: usize,
    paths: Vec<OrderPath>,
    works: Vec<(String, usize)>,
}

fn order_snapshot() -> &'static OrderSnapshot {
    static ORDER: OnceLock<OrderSnapshot> = OnceLock::new();
    ORDER.get_or_init(|| {
        let data: OrderSnapshot = serde_json::from_str(include_str!("../assets/sefaria-catalog-order.json"))
            .expect("compiled Sefaria catalog order");
        assert_eq!(data.source, "https://www.sefaria.org/api/index");
        assert_eq!(data.captured, "2026-12-14");
        assert_eq!(data.source_sha256, "aea5caa3841916694687316bc4f67334524c4881b0428eb362d1e76cf83097f1");
        assert_eq!(data.snapshot_manifest_sha256, "523a18edcc8d83e3d44cd31bcdf8a27476c326b563446c5816026fb49b694b9c");
        assert_eq!(data.catalog_works, 6_618);
        assert_eq!(data.common_works, 6_606);
        assert_eq!(data.private_extra_works, 12);
        assert_eq!(data.works.len(), data.common_works);
        let mut titles = HashSet::with_capacity(data.works.len());
        for (title, path) in &data.works {
            assert!(!title.is_empty());
            assert!(*path < data.paths.len());
            assert!(titles.insert(title.as_str()), "duplicate title in catalog order: {title}");
            let path = &data.paths[*path];
            assert!(!path.categories.is_empty());
            assert_eq!(path.categories.len(), path.he_categories.len());
        }
        data
    })
}

fn order_ranks() -> &'static HashMap<&'static str, usize> {
    static RANKS: OnceLock<HashMap<&'static str, usize>> = OnceLock::new();
    RANKS.get_or_init(|| {
        order_snapshot().works.iter().enumerate()
            .map(|(rank, (title, _))| (title.as_str(), rank))
            .collect()
    })
}

struct OrderedWork {
    rank: usize,
    value: Value,
    categories: Vec<String>,
    he_categories: Vec<String>,
}

fn string_array(value: &Value, field: &str) -> Result<Vec<String>> {
    value.as_array().ok_or_else(|| format!("Missing catalog {field}"))?
        .iter().map(|item| item.as_str().map(str::to_owned)
            .ok_or_else(|| format!("Invalid catalog {field}")))
        .collect()
}

fn category_contents<'a>(
    contents: &'a mut Vec<Value>,
    category: &str,
    he_category: &str,
) -> Result<&'a mut Vec<Value>> {
    let index = if let Some(index) = contents.iter().position(|item| item["category"].as_str() == Some(category)) {
        index
    } else {
        contents.push(serde_json::json!({
            "category": category,
            "heCategory": he_category,
            "contents": []
        }));
        contents.len() - 1
    };
    let node = &mut contents[index];
    if node["heCategory"].as_str().unwrap_or("").is_empty() && !he_category.is_empty() {
        node["heCategory"] = Value::String(he_category.to_owned());
    }
    node["contents"].as_array_mut().ok_or_else(|| "Invalid catalog category node".into())
}

fn append_catalog_work(
    toc: &mut Vec<Value>,
    work: &Value,
    categories: &[String],
    he_categories: &[String],
) -> Result<()> {
    if categories.is_empty() || categories.len() > 24 || categories.iter().any(String::is_empty) {
        return Err("Invalid catalog category path".into());
    }
    let mut contents = toc;
    for (level, category) in categories.iter().enumerate() {
        contents = category_contents(
            contents,
            category,
            he_categories.get(level).map_or("", String::as_str),
        )?;
    }
    contents.push(work.clone());
    Ok(())
}

/// Reorder PublicLibrary's assembled objects using the pinned Sefaria website
/// index. Known titles take the exact upstream path and order; unmatched
/// private titles keep their source order after known titles in their category.
pub fn order_public_catalog(bytes: &[u8]) -> Result<Value> {
    if bytes.is_empty() || bytes.len() > MAX_LIBRARY_BODY {
        return Err("Public catalog exceeds reader limits".into());
    }
    let mut envelope: Value = serde_json::from_slice(bytes).map_err(|_| "Invalid assembled public catalog")?;
    if envelope["kind"] != "sefaria-order-v1" || !envelope["toc"].is_array() {
        return Err("Missing assembled public catalog".into());
    }
    let input = envelope["publicWorks"].take().as_array()
        .cloned().ok_or("Missing public catalog works")?;
    if input.is_empty() || input.len() > 20_000 {
        return Err("Public catalog work count rejected".into());
    }
    let snapshot = order_snapshot();
    let ranks = order_ranks();
    let mut seen = HashSet::with_capacity(input.len());
    let mut ordered = Vec::with_capacity(input.len());
    for (source_position, mut work) in input.into_iter().enumerate() {
        if !work.is_object() {
            return Err("Invalid public catalog work".into());
        }
        let title = work["title"].as_str().filter(|title| !title.is_empty())
            .ok_or("Missing public catalog title")?;
        if !seen.insert(title.to_owned()) {
            return Err("Duplicate public catalog title".into());
        }
        let canonical_rank = ranks.get(title).copied();
        let (categories, he_categories, rank) = if let Some(rank) = canonical_rank {
            let path = &snapshot.paths[snapshot.works[rank].1];
            work["categories"] = serde_json::json!(path.categories);
            work["heCategories"] = serde_json::json!(path.he_categories);
            (path.categories.clone(), path.he_categories.clone(), rank)
        } else {
            let categories = string_array(&work["categories"], "categories")?;
            let he_categories = work.get("heCategories").and_then(Value::as_array)
                .map(|items| items.iter().map(|item| item.as_str().unwrap_or("").to_owned()).collect())
                .unwrap_or_default();
            (categories, he_categories, snapshot.works.len() + source_position)
        };
        ordered.push(OrderedWork { rank, value: work, categories, he_categories });
    }
    ordered.sort_by_key(|work| work.rank);

    let mut toc = Vec::new();
    let mut public_works = Vec::with_capacity(ordered.len());
    for work in ordered {
        append_catalog_work(&mut toc, &work.value, &work.categories, &work.he_categories)?;
        public_works.push(work.value);
    }
    let object = envelope.as_object_mut().ok_or("Invalid assembled public catalog")?;
    object.remove("kind");
    object.insert("toc".into(), Value::Array(toc));
    object.insert("publicWorks".into(), Value::Array(public_works));
    Ok(envelope)
}

fn pins() -> &'static Value {
    static P: OnceLock<Value> = OnceLock::new();
    P.get_or_init(|| {
        let mut catalog: Value = serde_json::from_str(include_str!("../assets/library-pins.json"))
            .expect("library pins");
        // Shard ordinals are hints. The client validates against the current
        // hub's root and checks the content hash before using a record.
        catalog["catalogShards"] = serde_json::from_str(include_str!("../assets/catalog-shards.json"))
            .expect("catalog shard hints");
        catalog
    })
}
pub fn root() -> &'static Value { pins() }
pub fn metadata(bytes: &[u8]) -> Result<Value> {
    if bytes.is_empty() || bytes.len()>MAX_LIBRARY_BODY {return Err("Library metadata size rejected".into());}
    let value: Value=serde_json::from_slice(bytes).map_err(|_|"Invalid library metadata")?;
    let title=value["title"].as_str().ok_or("Missing library title")?;
    let pin=pins()["works"].as_array().unwrap().iter().find(|x| x["title"]==title).ok_or("Work is outside the verified server catalog")?;
    let expected=if let Some(id)=value["edition_id"].as_str(){pin["editions"].as_array().and_then(|a|a.iter().find(|e|e["key"]==id)).and_then(|e|e["sha256"].as_str()).ok_or("Edition is outside the verified database inventory")?}else{pin["sha256"].as_str().unwrap_or("")};
    if digest(bytes)!=expected {return Err("Library metadata digest mismatch".into());}
    Ok(value)
}
fn pointing_rank(name: &str) -> u8 {
    let title=name.to_lowercase();
    if title.contains("text only")||title.contains("unvocalized")||title.contains("unpointed") { return 0; }
    if ["ta'amei","masorah","lower accents","upper accents"].iter().any(|s|title.contains(s)) { return 3; }
    if ["kaufmann manuscript","vocalized","with nikkud","with niqqud","pointed","מנוקד"].iter().any(|s|title.contains(s)) { return 2; }
    0
}

/// Highest ranked explicitly identified pointed edition for this work.
pub fn preferred_pointed(metadata: &Value, section: usize) -> Option<&'static str> {
    let selected=metadata["sections"].get(section)?["versions"].as_array()?;
    let rank=selected.iter().filter_map(|v|metadata["versions"].get(v["v"].as_u64()? as usize))
        .filter(|v|v["slot"]=="he")
        .filter_map(|v|v["edition"].as_str()).map(pointing_rank).max().unwrap_or(0);
    let work=root()["works"].as_array()?.iter().find(|w|w["title"]==metadata["title"])?;
    work["editions"].as_array()?.iter().filter(|e|e["slot"]=="he"&&e["actual"]=="he"&&e["status"]=="routable")
        .filter_map(|e|Some((pointing_rank(e["edition"].as_str()?),e["key"].as_str()?)))
        .filter(|(r,_)|*r>rank).max_by_key(|(r,_)|*r).map(|(_,key)|key)
}
pub fn links(reference:&str,bytes:&[u8])->Result<Value> {
    if bytes.len()>MAX_LIBRARY_BODY||reference.len()>360{return Err("Linked-source response size rejected".into());}
    let data:Value=serde_json::from_slice(bytes).map_err(|_|"Invalid structured linked sources")?;
    let links=data["links"].as_array().ok_or("Missing structured links")?;if links.len()>2000{return Err("Too many linked sources".into());}
    let pins:Value=serde_json::from_str(include_str!("../assets/library-links.json")).unwrap();
    for link in links {
        let anchor=link["anchorRef"].as_str().ok_or("Missing link anchor")?;let source=link["sourceRef"].as_str().ok_or("Missing linked reference")?;
        if !(anchor==reference||anchor.starts_with(&format!("{reference}:"))){return Err("Linked source has another passage anchor".into());}
        if !pins.as_array().unwrap().iter().any(|p|p["type"]==link["type"]&&p["refs"].as_array().is_some_and(|refs|refs.len()==2&&((refs[0]==anchor&&refs[1]==source)||(refs[1]==anchor&&refs[0]==source)))){return Err("Linked source differs from the verified snapshot".into());}
        let title=link["index_title"].as_str().ok_or("Missing linked work")?;
        if !root()["works"].as_array().unwrap().iter().any(|w|w["title"]==title&&(source.starts_with(&format!("{title} "))||source.starts_with(&format!("{title}, ")))){return Err("Linked work/reference identity differs".into());}
    }Ok(data)
}
pub fn commentary(base:&Chapter,bytes:&[u8])->Result<Vec<reading::Comment>> {
    if bytes.len()>MAX_LIBRARY_BODY{return Err("Commentary snapshot exceeds reader bounds".into());}
    let rows:Value=serde_json::from_slice(bytes).map_err(|_|"Invalid commentary snapshot")?;let rows=rows.as_array().ok_or("Missing commentary entries")?;
    if rows.len()>192{return Err("Too many commentary links in one section".into());}
    let mut result=vec![];let mut total=0;
    for row in rows {let link=&row["link"];let anchor=link["anchorRef"].as_str().ok_or("Missing commentary anchor")?;
        links(anchor,&serde_json::to_vec(&serde_json::json!({"links":[link]})).unwrap())?;
        if link["type"]!="commentary"||!base.verses.iter().any(|v|v.reference==anchor){continue;}
        let source=link["sourceRef"].as_str().ok_or("Missing commentary source")?;let source_chapter=parse_packet(row["packet"].as_str().ok_or("Missing verified commentary packet")?.as_bytes())?;
        if source_chapter.entry.book!=link["index_title"].as_str().unwrap_or(""){return Err("Commentary work differs from link".into());}
        let verses:Vec<_>=source_chapter.verses.into_iter().filter(|v|v.reference==source||v.reference.starts_with(&format!("{source}:"))).collect();
        total+=verses.len();if total>2000{return Err("Commentary section exceeds paragraph bounds".into());}
        if !verses.is_empty(){result.push(reading::Comment{anchor:anchor.into(),label:source_chapter.entry.book,verses});}
    }Ok(result)
}
pub fn catalog(bytes: &[u8]) -> Result<Value> {
    if bytes.len()>3_000_000 || digest(bytes)!=pins()["catalog_sha256"].as_str().unwrap_or("") {return Err("Server library catalog digest mismatch; no catalog accepted".into());}
    let s=std::str::from_utf8(bytes).map_err(|_|"Invalid catalog encoding")?;
    let s=s.strip_prefix("var DJANGO_DATA_VARS = ").ok_or("Unsupported structured library catalog")?.trim();
    let s=s.strip_suffix(';').ok_or("Invalid catalog wrapper")?;
    let mut value: Value=serde_json::from_str(s).map_err(|_|"Invalid catalog JSON")?;
    let contents = value["toc"].as_array_mut().ok_or("Missing library categories")?;
    // The original catalog pins did not include Hebrew display labels.
    // Fill them only after verifying the original bytes.
    let categories = serde_json::from_str::<HashMap<String, String>>(include_str!("../assets/hebrew-category-titles.json"))
        .expect("Hebrew category titles");
    let works = pins()["works"].as_array().unwrap().iter()
        .filter_map(|work| Some((work["title"].as_str()?, work["heTitle"].as_str()?)))
        .collect();
    add_hebrew_labels(contents, "", &categories, &works);
    Ok(value)
}

fn add_hebrew_labels(
    contents: &mut [Value],
    prefix: &str,
    categories: &HashMap<String, String>,
    works: &HashMap<&str, &str>,
) {
    for item in contents {
        if let Some(category) = item["category"].as_str() {
            let path = if prefix.is_empty() { category.to_owned() } else { format!("{prefix}\n{category}") };
            if let Some(title) = categories.get(&path) {
                item["heCategory"] = Value::String(title.clone());
            }
            if let Some(children) = item["contents"].as_array_mut() {
                add_hebrew_labels(children, &path, categories, works);
            }
        } else if let Some(title) = item["title"].as_str().and_then(|name| works.get(name)) {
            item["heTitle"] = Value::String((*title).to_owned());
        }
    }
}
pub fn tree_digest(x: &Value) -> Result<[u8;32]> {
    let mut h=Sha256::new();
    match x {
        Value::String(s)=>{h.update(b"S");h.update((s.len() as u64).to_be_bytes());h.update(s.as_bytes());},
        Value::Array(a)=>{h.update(b"A");h.update((a.len() as u64).to_be_bytes());for v in a {h.update(tree_digest(v)?);}},
        Value::Null=>h.update(b"N"),
        Value::Number(_) | Value::Bool(_)=>{h.update(b"J");h.update(serde_json::to_vec(x).map_err(|_|"Invalid source scalar")?);},
        _=>return Err("Non-text source tree rejected".into()),
    }
    Ok(h.finalize().into())
}
fn hex(a: &[u8])->String {a.iter().map(|v|format!("{v:02x}")).collect()}
fn flatten(x:&Value, reference:&str, out:&mut BTreeMap<String,String>, count:&mut usize)->Result<()> {
    match x {
        Value::String(s)=>{*count+=1;if *count>20000 || s.len()>1_000_000 {return Err("Source section exceeds reader limits; open a smaller section".into());}out.insert(reference.into(),s.clone());},
        Value::Array(a)=>for (n,v) in a.iter().enumerate(){flatten(v,&format!("{reference}:{}",n+1),out,count)?;},
        Value::Number(_) | Value::Bool(_)=>{*count+=1;if *count>20000{return Err("Source section exceeds reader limits".into());}out.insert(reference.into(),x.to_string());},
        Value::Null=>{}, _=>return Err("Invalid source tree".into()),
    };Ok(())
}
/// Packet is also used, unchanged, by the production print JNI entry point.
pub fn parse_packet(bytes:&[u8])->Result<Chapter> {
    parse_packet_internal(bytes,true)
}
pub fn verify_packet(bytes:&[u8])->Result<Chapter> {
    parse_packet_internal(bytes,false)
}
fn parse_packet_internal(bytes:&[u8],project:bool)->Result<Chapter> {
    if bytes.is_empty()||bytes.len()>2*MAX_LIBRARY_BODY {return Err("Library packet size rejected".into());}
    let p:Value=serde_json::from_slice(bytes).map_err(|_|"Invalid library packet")?;
    if p["format"]=="edition-pair"{return parse_edition_pair(p,bytes,project);}
    if p["format"]=="public-v1"{return crate::public_api::parse_packet(p,bytes,project);}
    if bytes.len()>MAX_LIBRARY_BODY{return Err("Library packet size rejected".into());}
    parse_single(&p,project).map(|(chapter,_)|chapter)
}

fn parse_edition_pair(p:Value,bytes:&[u8],project:bool)->Result<Chapter> {
    let book=p["book"].as_str().ok_or("Missing selected book")?;
    let reference=p["ref"].as_str().ok_or("Missing selected section")?;
    let ordinal=p["section"].as_u64().filter(|n|*n<1_000_000).ok_or("Invalid selected section position")? as u32+1;
    let mut aligned=BTreeMap::<String,Verse>::new();
    let mut editions=Vec::new();
    for slot in ["he","en"] {
        let Some(raw)=p[slot].as_str() else{continue;};
        if raw.len()>MAX_LIBRARY_BODY{return Err("Single edition packet too large".into());}
        let single:Value=serde_json::from_str(raw).map_err(|_|"Invalid edition source packet")?;
        let (source,source_reference)=parse_single(&single,project&&slot=="he")?;
        if source.entry.book!=book||source_reference!=reference{return Err("Selected editions refer to different passages".into());}
        if !source.entry.edition.is_empty(){editions.push(source.entry.edition.clone());}
        for mut verse in source.verses {
            if slot=="he" {
                if verse.hebrew.trim().is_empty(){continue;}
                verse.english=None;
                verse.english_edition=None;
                verse.bold[2].clear();
                verse.footnotes[2].clear();
                aligned.insert(verse.reference.clone(),verse);
            }else if verse.english.as_ref().is_some_and(|s|!s.trim().is_empty()) {
                if let Some(hebrew)=aligned.get_mut(&verse.reference){
                    hebrew.english=verse.english;
                    hebrew.english_edition=verse.english_edition;
                    hebrew.bold[2]=std::mem::take(&mut verse.bold[2]);
                    hebrew.footnotes[2]=std::mem::take(&mut verse.footnotes[2]);
                }else{
                    verse.hebrew.clear();
                    verse.bold[0].clear();
                    verse.footnotes[0].clear();
                    verse.plain.clear();
                    verse.display.clear();
                    verse.h_words.clear();
                    verse.l_plain.clear();
                    verse.l_display.clear();
                    verse.section_label=None;
                    verse.unavailable=Some("No Hebrew in the selected edition".into());
                    aligned.insert(verse.reference.clone(),verse);
                }
            }
        }
    }
    let mut verses:Vec<Verse>=aligned.into_values().collect();
    verses.sort_by_key(|v|v.reference.strip_prefix(reference).unwrap_or("").split(':').filter_map(|n|n.parse::<usize>().ok()).collect::<Vec<_>>());
    if verses.is_empty(){return Err("This section has no text in the selected editions".into());}
    let checksum=digest(bytes);
    Ok(Chapter{entry:Entry{book:book.into(),edition:editions.join(" / "),chapter:ordinal,file:String::new(),sha256:checksum.clone()},verses,body_sha256:checksum})
}

fn parse_single(p:&Value,project:bool)->Result<(Chapter,String)> {
    let m=metadata(p["metadata"].as_str().ok_or("Missing pinned metadata")?.as_bytes())?;
    let index=p["section"].as_u64().ok_or("Missing section index")? as usize;
    let section=m[if p["sample_leaf"]==true{"samples"}else{"sections"}].get(index).ok_or("Section outside verified catalog")?;
    let reference=section["ref"].as_str().ok_or("Missing section reference")?;
    let body=p["body"].as_str().ok_or("Missing source body")?;
    if body.len()>MAX_LIBRARY_BODY {return Err("Source response too large".into());}
    let data:Value=serde_json::from_str(body).map_err(|_|"Invalid structured source JSON")?;
    if data["ref"]!=reference || data["indexTitle"]!=m["title"] || data["isSpanning"]!=false || data.get("error").is_some() {return Err("Source response reference/identity mismatch".into());}
    let vv=data["versions"].as_array().ok_or("Missing source versions")?;
    let expected=section["versions"].as_array().ok_or("Missing version pins")?;
    if vv.len()!=expected.len() {return Err("Source version count mismatch".into());}
    let mut he=BTreeMap::new();let mut en=BTreeMap::new();let mut h_edition=None;let mut e_edition=None;
    for section_pin in expected {
        let identity=&m["versions"][section_pin["v"].as_u64().ok_or("Missing edition index")? as usize];
        let mut pin=identity.clone();pin["sha256"]=section_pin["sha256"].clone();
        let versions:Vec<_>=vv.iter().filter(|v|v["versionTitle"]==pin["edition"]&&v["language"]==pin["language"]&&v["actualLanguage"].as_str().or_else(||v["language"].as_str())==pin["actual"].as_str()).collect();
        if versions.len()!=1 {return Err("Exact source edition missing".into());}
        let text=&versions[0]["text"];
        if hex(&tree_digest(text)?)!=pin["sha256"].as_str().unwrap_or("") {return Err("Source text digest mismatch; no text accepted".into());}
        let mut count=0;
        if pin["slot"]=="he" {flatten(text,reference,&mut he,&mut count)?;h_edition=pin["edition"].as_str().map(str::to_owned);}
        else {flatten(text,reference,&mut en,&mut count)?;e_edition=Some(format!("{} [{}]",pin["edition"].as_str().unwrap_or(""),pin["actual"].as_str().unwrap_or("")));}
    }
    let mut proof_records=BTreeMap::new();
    if let Some(responses)=p["proofs"].as_array() {
        if responses.len()>640 {return Err("Too many proof responses".into());}
        for response in responses {
            let proof:Value=serde_json::from_str(response.as_str().ok_or("Invalid word proof response")?).map_err(|_|"Invalid word proof JSON")?;
            if proof["available"]==false {continue;}
            if proof["book"]!=m["title"] || proof["edition"].as_str()!=h_edition.as_deref(){return Err("Word proof source identity mismatch".into());}
            let records=proof["records"].as_object().ok_or("Missing word proof records")?;
            for (r,row) in records {
                let edition=h_edition.as_deref().unwrap_or("");
                let hash=m["proofs"][edition][r].as_str().ok_or("Unregistered source word proof")?;
                if digest(&serde_json::to_vec(row).map_err(|_|"Invalid word proof")?)!=hash {return Err("Source word proof digest mismatch".into());}
                if proof_records.insert(r.clone(),row.clone()).is_some(){return Err("Duplicate word proof".into());}
            }
        }
    }
    // Address components sort numerically, including nested comments, rather
    // than lexical 1,10,11,2. Empty slots retain their original references.
    let mut refs:Vec<String>=he.keys().chain(en.keys()).cloned().collect();refs.sort();refs.dedup();
    refs.sort_by_key(|r|r.strip_prefix(reference).unwrap_or("").split(':').filter_map(|s|s.parse::<usize>().ok()).collect::<Vec<_>>());
    let mut verses=Vec::new();
    for r in refs {
        let raw=he.get(&r).map(String::as_str).unwrap_or("");let (hebrew,hebrew_bold,h_notes)=footnotes::parse(raw)?;
        let (english,english_bold,e_notes)=en.get(&r).map(|s|footnotes::parse(s)).transpose()?.unwrap_or_default();
        let english=(!english.is_empty()).then_some(english);
        if hebrew.is_empty()&&english.is_none(){continue;}
        let legacy_marker=crate::vowel_eligibility::legacy_eligibility(&hebrew).marker();
        let mut verse=Verse {library_source:true,reference:r.clone(),hebrew,plain:String::new(),display:String::new(),english,english_edition:e_edition.clone(),h_words:vec![],section_label:None,l_plain:vec![],l_display:vec![],unavailable:Some("No source-matched word proof".into()),vowel_eligibility:Some(legacy_marker),bold:[hebrew_bold,vec![],english_bold],embedded_notes:vec![],footnotes:[h_notes,vec![],e_notes]};
        let proof_ref=section["proof_ref"].as_str().map(|prefix|format!("{prefix}{}",r.strip_prefix(reference).unwrap_or(""))).unwrap_or_else(||r.clone());
        if let Some(row)=proof_records.get(&proof_ref) {
            let hs:Vec<String>=serde_json::from_value(row["h"].clone()).map_err(|_|"Invalid Hebrew word proof")?;
            let ls:Vec<String>=serde_json::from_value(row["l"].clone()).map_err(|_|"Invalid Latin word proof")?;
            // The API sanitizes markup (for example strong/b tags). Its pinned
            // text tree and this separately pinned, ref/edition-bound proof
            // must agree on every visible source byte. An old HTML-raw hash
            // need not equal the sanitized API HTML hash. Stale/unmatched
            // proofs contribute no Latin and cannot suppress verified source.
            if row["ref"]==proof_ref && row["input"]==digest(verse.hebrew.as_bytes()) && hs.join(" ")==verse.hebrew && hs.len()==ls.len() && row["n"].as_u64()==Some(hs.len() as u64) && row["latin_SHA256"]==digest(ls.join(" ").as_bytes()) {
                verse.plain=ls.join(" ");verse.display=verse.plain.clone();verse.h_words=hs;verse.l_plain=ls.clone();verse.l_display=ls;verse.unavailable=None;
            }
        }
        if project { crate::transliteration::fill(&mut verse); }
        crate::transliteration::clear_if_uneligible(&mut verse);
        verses.push(verse);
    }
    if verses.is_empty(){return Err("This server section has no existing text in the selected versions".into());}
    Ok((Chapter {entry:Entry {book:m["title"].as_str().unwrap().into(),edition:h_edition.or(e_edition).unwrap_or_default(),chapter:(index+1) as u32,file:String::new(),sha256:digest(body.as_bytes())},verses,body_sha256:digest(body.as_bytes())},reference.to_owned()))
}

#[cfg(test)]
mod catalog_order_tests {
    use super::*;

    #[test]
    fn catalog_hints_cover_each_bundled_title_once_without_exporting_content() {
        let catalog = pins();
        let mut seen = vec![false; catalog["works"].as_array().unwrap().len()];
        let mut digests = std::collections::HashSet::new();
        for part in catalog["catalogShards"].as_array().unwrap() {
            assert_eq!(part.as_object().unwrap().len(), 3);
            let hash = part["sha256"].as_str().unwrap();
            assert!(hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()));
            assert!(digests.insert(hash));
            assert!(part["extra"].is_boolean());
            for ordinal in part["works"].as_array().unwrap() {
                let index = usize::try_from(ordinal.as_u64().unwrap()).unwrap();
                assert!(!std::mem::replace(&mut seen[index], true));
            }
        }
        assert!(seen.iter().all(|v| *v));
    }

    const PRIVATE_EXTRAS: &[(&str, &[&str], &[&str])] = &[
        ("Historical Events on The Wars of God", &["Kabbalah", "Other Kabbalah Works"], &[]),
        ("Iggeret HaShmad", &["Jewish Thought", "Rishonim", "Rambam"], &["מחשבת ישראל", "ראשונים", "רמב״ם"]),
        ("Mordechai on Shabbat", &["Talmud", "Bavli", "Rishonim on Talmud", "Mordechai"], &[]),
        ("People on The Wars of God", &["Kabbalah", "Other Kabbalah Works"], &[]),
        ("Places on The Wars of God", &["Kabbalah", "Other Kabbalah Works"], &[]),
        ("Rules of Coercion in Gittin", &["Halakhah", "Modern", "Jewish Divorce"], &[]),
        ("Source Allusions on The Wars of God", &["Kabbalah", "Other Kabbalah Works"], &[]),
        ("Sources and Textual Variants on Berakhot", &["Talmud", "Bavli", "Seder Zeraim"], &[]),
        ("Technical Terms on The Wars of God", &["Kabbalah", "Other Kabbalah Works"], &[]),
        ("The Rashab’s Letter on Zionism", &["Jewish Thought", "Anti-Zionist"], &["מחשבת ישראל", "התנגדות לציונות"]),
        ("Torat HaMelech (Shapira and Elitzur, Volume 1 Working Draft)", &["Halakhah", "Modern"], &[]),
        ("Works and Editions on The Wars of God", &["Kabbalah", "Other Kabbalah Works"], &[]),
    ];

    fn toc_path(nodes: &[Value], title: &str, path: &mut Vec<String>) -> Option<Vec<String>> {
        for node in nodes {
            if let Some(category) = node["category"].as_str() {
                path.push(category.to_owned());
                if let Some(children) = node["contents"].as_array() {
                    if let Some(found) = toc_path(children, title, path) {
                        return Some(found);
                    }
                }
                path.pop();
            } else if node["title"] == title {
                return Some(path.clone());
            }
        }
        None
    }

    fn toc_work_count(nodes: &[Value]) -> usize {
        nodes.iter().map(|node| {
            node["contents"].as_array().map_or(1, |children| toc_work_count(children))
        }).sum()
    }

    #[test]
    fn public_catalog_matches_current_index_and_keeps_private_extras() {
        let snapshot = order_snapshot();
        let mut works = Vec::with_capacity(6_618);
        // The upstream shard assembly can arrive in a different order. This
        // reversed input also makes private-extra tie preservation observable.
        for (title, path) in snapshot.works.iter().rev() {
            let order_path = &snapshot.paths[*path];
            let mut value = serde_json::json!({
                "title": title,
                "categories": order_path.categories,
                "heCategories": order_path.he_categories,
                "work": {"id": "00000000000000000000000000000000"}
            });
            if title == "The Wars of God" {
                value["categories"] = serde_json::json!(["Jewish Thought", "Anti-Kabbalah"]);
            }
            works.push(value);
        }
        for (title, categories, he_categories) in PRIVATE_EXTRAS {
            works.push(serde_json::json!({
                "title": title,
                "categories": categories,
                "heCategories": he_categories,
                "work": {"id": "11111111111111111111111111111111"}
            }));
        }
        let request = serde_json::json!({
            "kind": "sefaria-order-v1",
            "toc": [],
            "publicWorks": works
        });
        let ordered = order_public_catalog(&serde_json::to_vec(&request).unwrap()).unwrap();
        let rows = ordered["publicWorks"].as_array().unwrap();
        assert_eq!(rows.len(), 6_618);
        assert!(ordered.get("kind").is_none());
        for (index, (title, _)) in snapshot.works.iter().enumerate() {
            assert_eq!(rows[index]["title"], *title);
        }
        for (offset, (title, categories, _)) in PRIVATE_EXTRAS.iter().enumerate() {
            let row = &rows[6_606 + offset];
            assert_eq!(row["title"], *title);
            assert_eq!(row["categories"], serde_json::json!(categories));
        }
        let wars = rows.iter().find(|row| row["title"] == "The Wars of God").unwrap();
        assert_eq!(wars["categories"], serde_json::json!(["Kabbalah", "Other Kabbalah Works"]));
        let toc = ordered["toc"].as_array().unwrap();
        assert_eq!(toc_work_count(toc), 6_618);
        assert_eq!(
            toc_path(toc, "The Wars of God", &mut Vec::new()).unwrap(),
            ["Kabbalah", "Other Kabbalah Works"]
        );
        assert_eq!(
            toc_path(toc, "Torat HaMelech (Shapira and Elitzur, Volume 1 Working Draft)", &mut Vec::new()).unwrap(),
            ["Halakhah", "Modern"]
        );
    }

    #[test]
    fn public_catalog_rejects_duplicate_or_malformed_work_rows() {
        let request = serde_json::json!({
            "kind": "sefaria-order-v1",
            "toc": [],
            "publicWorks": [
                {"title": "Genesis", "categories": [], "heCategories": []},
                {"title": "Genesis", "categories": [], "heCategories": []}
            ]
        });
        assert!(order_public_catalog(&serde_json::to_vec(&request).unwrap()).is_err());
    }
}
