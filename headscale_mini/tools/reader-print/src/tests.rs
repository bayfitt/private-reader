use super::*;
use serde_json::{Value, json};

fn frame(len: u32, peer: [u8; 4], payload: &[u8]) -> Vec<u8> {
    [len.to_be_bytes().as_slice(), &peer, payload].concat()
}
#[test]
fn length_and_owner_are_checked_before_allocating() {
    let valid = [100, 64, 0, 2];
    assert_eq!(request(frame(6, valid, b"{}").as_slice()).unwrap(), b"{}");
    assert_eq!(
        request(frame(6, [100, 64, 0, 254], b"{}").as_slice()).unwrap(),
        b"{}"
    );
    for peer in [
        [100, 64, 0, 0],
        [100, 64, 0, 1],
        [100, 64, 0, 255],
        [10, 0, 4, 2],
        [100, 64, 1, 2],
    ] {
        assert!(request(frame(6, peer, b"{}").as_slice()).is_err());
    }
    for len in [0, 1, 3, 4, 7, MAX_FRAME as u32 + 1, u32::MAX] {
        assert!(request(frame(len, valid, b"{}").as_slice()).is_err());
    }
    assert!(request(&[0u8; 7][..]).is_err());
    assert!(request(frame(MAX_FRAME as u32, valid, &vec![1; MAX_FRAME - 4]).as_slice()).is_ok());
}
fn load(db: &Snapshot, path: &str) -> Result<Value> {
    let r = api::read(db, path)?;
    ensure!(
        r.code == 200 && r.content_type == "application/json",
        "missing reference"
    );
    Ok(serde_json::from_slice(&r.body)?)
}
fn read(db: &Snapshot, h: &Value) -> Result<Value> {
    load(
        db,
        &format!("/api/catalog/{}.json", h["id"].as_str().context("handle")?),
    )
}
fn job(db: &Snapshot, title: &str) -> Result<Value> {
    let root = load(db, "/api/catalog.json")?;
    for h in root["catalog"].as_array().context("catalog")? {
        let page = read(db, h)?;
        let Some(entry) = page["works"]
            .as_array()
            .context("works")?
            .iter()
            .find(|v| v["title"] == title)
        else {
            continue;
        };
        let work = read(db, &entry["work"])?;
        let sections = read(db, &work["index"][0])?;
        let metadata = json!({"title":title,"public":true,"editions":work["editions"],"sections":sections["sections"]});
        let source = remote::source_from_metadata_json(&metadata.to_string(), 0, None, None, 1, 0)
            .map_err(anyhow::Error::msg)?;
        let settings = reader_gpu::print::Settings {
            title: title.into(),
            size: 13.,
            ..Default::default()
        };
        let msg = remote::encode_request(remote::Mode::Metadata, settings, vec![source], None)
            .map_err(anyhow::Error::msg)?;
        return Ok(serde_json::from_slice(&msg)?);
    }
    anyhow::bail!("missing book")
}
#[test]
#[ignore = "requires pinned Reader snapshot"]
fn all_milchamot_readings_use_the_standard_projection_and_keep_footnotes() -> Result<()> {
    let root = std::path::PathBuf::from(env::var_os("SNAP").context("SNAP")?);
    let db = open_corpus(&root, &env::var("PIN")?)?;
    let title = "Sefer Milchamot Hashem";
    let catalog = load(&db, "/api/catalog.json")?;
    let mut totals = [0usize; 6];
    for h in catalog["catalog"].as_array().context("catalog")? {
        let page = read(&db, h)?;
        for entry in page["works"]
            .as_array()
            .context("works")?
            .iter()
            .filter(|v| v["title"] == title)
        {
            let work = read(&db, &entry["work"])?;
            for idx in work["index"].as_array().context("work index")? {
                let sections = read(&db, idx)?;
                for section in sections["sections"].as_array().context("sections")? {
                    let mut parts = vec![];
                    for handle in section["parts"].as_array().context("passage parts")? {
                        let path = reader_gpu::public_api::object_path("passages", handle)
                            .map_err(anyhow::Error::msg)?;
                        let raw = reader_snapshot::api::read(&db, &path)?;
                        ensure!(raw.code == 200, "missing part");
                        parts.push(json!({"handle":handle,"body":String::from_utf8(raw.body)?}));
                    }
                    let packet = serde_json::to_vec(&json!({"format":"public-v1","book":title,
                        "ref": section["ref"], "section":totals[0],"parts":parts,"editions":work["editions"]}))?;
                    let chapter =
                        reader_gpu::library::parse_packet(&packet).map_err(anyhow::Error::msg)?;
                    let checked =
                        reader_gpu::library::verify_packet(&packet).map_err(anyhow::Error::msg)?;
                    assert_eq!(chapter.verses.len(), checked.verses.len());
                    totals[0] += 1;
                    for (v, other) in chapter.verses.iter().zip(checked.verses) {
                        assert!(!v.h_words.is_empty(), "no word map at {}", v.reference);
                        assert_eq!(v.h_words.len(), v.l_plain.len());
                        assert_eq!(v.h_words.len(), v.l_display.len());
                        assert_eq!(v.hebrew, other.hebrew);
                        assert_eq!(v.english, other.english);
                        assert!(
                            v.h_words
                                .iter()
                                .map(String::as_str)
                                .eq(v.hebrew.split_whitespace())
                        );
                        assert!(
                            v.l_plain
                                .iter()
                                .flat_map(|s| s.split_whitespace())
                                .eq(v.plain.split_whitespace())
                        );
                        // Check the published, unprojected strings independently
                        // of the display. Unresolved numerals retain a word slot.
                        assert_eq!(v.plain, other.plain, "{}", v.reference);
                        assert_eq!(v.display, other.display, "{}", v.reference);
                        for (source, reading) in v.h_words.iter().zip(&v.l_plain) {
                            if reading.is_empty() {
                                assert_eq!(source, "א");
                            }
                        }
                        totals[1] += 1;
                        totals[2] += v.h_words.len();
                        totals[3] += v.hebrew.split_whitespace().count();
                        totals[4] += v.plain.split_whitespace().count();
                        totals[5] += v.footnotes.iter().map(Vec::len).sum::<usize>();
                    }
                }
            }
        }
    }
    assert_eq!(totals, [10, 645, 87034, 87034, 87033, 100]);
    println!(
        "Verified sections, paragraphs, word slots, Hebrew words, Latin words and notes: {totals:?}"
    );
    Ok(())
}

#[test]
#[ignore = "requires pinned Reader snapshot"]
fn real_catalog_metadata_pdf_selection_and_rejection() -> Result<()> {
    let root = std::path::PathBuf::from(env::var_os("SNAP").context("SNAP")?);
    let db = open_corpus(&root, &env::var("PIN")?)?;
    assert!(open_corpus(&root, &"0".repeat(64)).is_err());
    let run = |body: &Value| -> Result<_> {
        let tmp = tempfile::tempdir()?;
        render(&db, tmp.path(), &serde_json::to_vec(body)?)
    };
    for (name, title) in [
        ("letter", "Iggeres HaShmad"),
        ("book", "Sefer Milchamot Hashem"),
        ("torah", "Genesis"),
        ("commentary", "Ibn Ezra on Exodus"),
    ] {
        let mut body = job(&db, title)?;
        let (kind, bytes) = run(&body)?;
        assert_eq!(kind, 1);
        let meta: Value = serde_json::from_slice(&bytes)?;
        let count = meta["pages"].as_u64().context("page count")?;
        assert!((1..=2048).contains(&count));
        assert_eq!(meta["width"].as_f64(), Some(612.0));
        let saved = env::var_os("READER_PRINT_EVIDENCE").map(std::path::PathBuf::from);
        if let Some(dir) = &saved {
            fs::write(
                dir.join(format!("{name}-metadata.json")),
                serde_json::to_vec(&body)?,
            )?;
        }
        body["mode"] = json!("pdf");
        let (kind, bytes) = run(&body)?;
        assert_eq!(kind, 2);
        assert!(bytes.starts_with(b"%PDF-") && bytes.windows(5).any(|p| p == b"%%EOF"));
        eprintln!("{title} {count} pages, {} PDF bytes", bytes.len());
        if let Some(dir) = &saved {
            fs::write(dir.join(format!("{name}.pdf")), bytes)?;
            fs::write(
                dir.join(format!("{name}-all.json")),
                serde_json::to_vec(&body)?,
            )?;
        }
        body["pages"] = json!([1]);
        let (kind, selected) = run(&body)?;
        assert!(kind == 2 && selected.starts_with(b"%PDF-"));
        if let Some(dir) = &saved {
            fs::write(
                dir.join(format!("{name}-first.json")),
                serde_json::to_vec(&body)?,
            )?;
            fs::write(dir.join(format!("{name}-first.pdf")), selected)?;
        }
        if name == "letter" {
            for invalid in [
                json!([]),
                json!([0]),
                json!([1, 1]),
                json!([count + 1]),
                json!([2, 1]),
            ] {
                let mut bad = body.clone();
                bad["pages"] = invalid;
                assert!(run(&bad).is_err());
            }
            for (key, value) in [
                ("ref", json!("Genesis 1")),
                ("section", json!(1)),
                ("en", json!("unlisted")),
                ("text", json!("injection")),
            ] {
                let mut bad = body.clone();
                bad["sources"][0][key] = value;
                assert!(run(&bad).is_err(), "accepted altered {key}");
            }
            body["sources"][0]["parts"][0]["sha256"] = json!("a".repeat(64));
            assert!(run(&body).is_err());
        }
    }
    Ok(())
}
