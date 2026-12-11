use sefaria_transliteration::Schema;
use serde_json::{json, Value};
use std::{
    io::Write,
    process::{Command, Stdio},
};

fn schema() -> Schema {
    Schema::from_json(include_str!("../examples/mirrored-cantillation.json")).unwrap()
}
fn marks(s: &str) -> Vec<char> {
    s.chars()
        .filter(|c| matches!(c, '\u{0591}'..='\u{05ae}' | '\u{05bd}'))
        .collect()
}
fn call(args: &[&str], input: &Value) -> std::process::Output {
    let mut p = Command::new(env!("CARGO_BIN_EXE_sefaria-transliteration"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(p.stdin.take().unwrap(), "{input}").unwrap();
    p.wait_with_output().unwrap()
}

#[test]
fn source_order_is_retained_even_when_canonical_order_differs() {
    let source = "בָּ\u{0599}\u{0591}\u{0599}רָא";
    let r = schema().transliterate_annotated(source).unwrap();
    assert_eq!(r["holds"], json!([]));
    assert_eq!(marks(r["latin"].as_str().unwrap()), marks(source));
    let entries: Vec<_> = r["segments"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["marks"].as_array().unwrap())
        .collect();
    assert_eq!(entries.len(), 3);
    for e in entries {
        let i = e["source_byte"].as_u64().unwrap() as usize;
        assert!(source[i..].starts_with(e["character"].as_str().unwrap()));
        let i = e["output_byte"].as_u64().unwrap() as usize;
        assert!(r["latin"].as_str().unwrap()[i..].starts_with(e["character"].as_str().unwrap()));
    }
}

#[test]
fn unpointed_and_ordinary_english_are_not_accented() {
    for s in [
        "Ordinary English stays readable.",
        "בראשית ברא",
        "בָּרָא",
        "",
        "same same",
    ] {
        let r = schema().transliterate_annotated(s).unwrap();
        assert_eq!(r["plain"], r["latin"]);
        assert!(marks(r["latin"].as_str().unwrap()).is_empty());
    }
    assert_eq!(
        schema()
            .transliterate("Ordinary English stays readable.")
            .unwrap()
            .to_utf8()
            .unwrap(),
        "Ordinary English stays readable."
    );
}

#[test]
fn maqaf_and_repeated_token_identity_are_preserved() {
    let source = "אֵ֥ת־כׇּל־עֵ֖שֶׂב אֵ֥ת אֵ֖ת";
    let r = schema().transliterate_annotated(source).unwrap();
    assert_eq!(r["holds"], json!([]), "{r}");
    assert_eq!(r["latin"].as_str().unwrap().matches('־').count(), 2);
    assert_eq!(marks(r["latin"].as_str().unwrap()), marks(source));
    let groups: Vec<_> = r["segments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["maqaf_group"].as_u64().unwrap())
        .collect();
    assert!(groups.contains(&0) && groups.contains(&1) && groups.contains(&2));
}

#[test]
fn divine_names_and_ambiguous_nuclei_are_explicit_holds() {
    let s = schema();
    let r = s.transliterate_annotated("יְהוָ֖ה").unwrap();
    assert_eq!(r["holds"].as_array().unwrap().len(), 1);
    assert_eq!(r["holds"][0]["marks"][0]["character"], "֖");
    assert!(s.transliterate("יְהוָ֖ה").is_err());
    assert!(s.transliterate_raw("בָּרָ֑א").is_err());
    let r = s.transliterate_annotated("עֲבָדִ֑\u{034f}ֽים").unwrap();
    assert_eq!(r["holds"].as_array().unwrap().len(), 1);
    assert!(r["holds"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("mark-barrier"));
    assert_eq!(r["source"], "עֲבָדִ֑\u{034f}ֽים");
}

#[test]
fn verified_name_readings_and_initial_telisha_keep_exact_anchors() {
    for (source, expected) in [
        ("יְהֹוָ֑ה", "adōno֑i"),
        ("לַֽיהֹוָ֑ה", "laֽ-adōno֑i"),
        ("יְהֹוָֽה׃", "adōnoֽi"),
        ("לַֽיהֹוָֽה׃", "laֽ-adōnoֽi"),
        ("וְ֠הִקְרִ֠יבוּ", "ṿ֠hiḳri֠vu"),
        ("וְ֠נָתְנ֠וּ", "ṿ֠noṣnu֠"),
    ] {
        let row = schema().transliterate_annotated(source).unwrap();
        assert_eq!(row["holds"], json!([]), "{source}");
        assert_eq!(row["latin"], expected, "{source}");
        assert_eq!(marks(expected), marks(source));
        for mark in row["segments"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|s| s["marks"].as_array().unwrap())
        {
            let byte = mark["source_byte"].as_u64().unwrap() as usize;
            let output = mark["output_byte"].as_u64().unwrap() as usize;
            assert!(source[byte..].starts_with(mark["character"].as_str().unwrap()));
            assert!(expected[output..].starts_with(mark["character"].as_str().unwrap()));
        }
    }
    let row = schema().transliterate_annotated("יֱהֹוִ֑ה").unwrap();
    assert_eq!(row["holds"].as_array().unwrap().len(), 1);
    assert_eq!(row["latin"], row["plain"]);
}

#[test]
fn whole_word_cleanup_keeps_labels_across_elided_sheva() {
    let r = schema().transliterate_annotated("וְהָאָ֗רֶץ").unwrap();
    assert_eq!(r["holds"], json!([]));
    assert_eq!(r["plain"], "ṿhooretz");
    assert_eq!(marks(r["latin"].as_str().unwrap()), vec!['֗']);
}

#[test]
fn only_cantillation_and_unclassified_meteg_are_transferred() {
    let s = "בָּֽרָ֑א";
    let r = schema().transliterate_annotated(s).unwrap();
    assert_eq!(marks(r["latin"].as_str().unwrap()), marks(s));
    let entries: Vec<_> = r["segments"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["marks"].as_array().unwrap())
        .collect();
    assert!(entries
        .iter()
        .any(|m| m["kind"] == "meteg-or-silluq-unclassified"));
    for c in ['\u{05af}', '\u{05bf}', '\u{05c4}', '\u{05c5}'] {
        let source = format!("בָּ{c}רָא");
        let r = schema().transliterate_annotated(&source).unwrap();
        assert_eq!(r["source_annotations"].as_array().unwrap().len(), 1);
        assert!(marks(r["latin"].as_str().unwrap()).is_empty());
    }
}

#[test]
fn schema_and_real_jsonl_cli_fail_closed_and_do_not_relabel_reader() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/mirrored-cantillation.json"
    );
    let out = call(
        &["--schema", path, "--annotated"],
        &json!(["בָּרָ֑א", null, "Ordinary English."]),
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r[0]["holds"], json!([]));
    assert!(r[1].is_null());
    assert_eq!(r[2]["latin"], "Ordinary English.");
    for extra in ["--reader-stream", "--raw"] {
        let out = call(&["--schema", path, extra], &json!(["בָּרָ֑א"]));
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
    }
    for text in [
        r#"{"mapping":{"MAQAF":"־"},"cantillation":{"mode":"guess"}}"#,
        r#"{"mapping":{},"cantillation":{"mode":"source-syllable-v1"}}"#,
        r#"{"mapping":{"MAQAF":"־","BET":"B"},"cantillation":{"mode":"source-syllable-v1"}}"#,
        r#"{"mapping":{"MAQAF":"־"},"cantillation":{"mode":"source-syllable-v1","mode":"source-syllable-v1"}}"#,
    ] {
        assert!(Schema::from_json(text).is_err(), "{text}");
    }
}
