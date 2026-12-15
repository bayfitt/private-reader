//! Replay the real APK issuance, registry persistence and crash recovery
//! against an explicitly supplied disposable, offline lab seed.
#![forbid(unsafe_code)]
use anyhow::{Context, Result, ensure};
use reader_operator::{
    console::Console,
    disk::save_json,
    sign::{Config, command},
};
use serde_json::Value;
use std::{env, fs, path::Path, process::Command};

fn fixture(input: &Path, dir: &Path) -> Result<()> {
    let cfg: Config = serde_json::from_slice(&fs::read(input.join("console.json"))?)?;
    ensure!(!cfg.live, "a lab fixture is required");
    for d in ["apks", "bin", "keys", "state"] {
        fs::create_dir(dir.join(d))?;
    }
    for name in [
        "console.json",
        "signing-root",
        "template.apk",
        "state/active.ext2",
        "state/endpoints.json",
        "bin/mint",
        "bin/asterinas",
    ] {
        fs::copy(input.join(name), dir.join(name))?;
    }
    if input.join("names.json").exists() {
        fs::copy(input.join("names.json"), dir.join("names.json"))?;
    }
    for e in fs::read_dir(input.join("keys"))? {
        let e = e?;
        ensure!(e.file_type()?.is_file(), "unexpected key layout");
        fs::copy(e.path(), dir.join("keys").join(e.file_name()))?;
    }
    Ok(())
}

fn issue(api: &Console, name: &str) -> Result<(String, Value)> {
    let serial = api.change(None, "mint", name)?["serial"]
        .as_str()
        .context("missing serial")?
        .to_owned();
    let apk = api.download(&serial, true)?;
    let bytes = command(
        Command::new("/usr/bin/unzip")
            .arg("-p")
            .arg(apk.file)
            .arg("assets/bootstrap.json"),
    )?;
    let bundle: Value = serde_json::from_slice(&bytes)?;
    ensure!(
        bundle["max_uses"] == 1 && bundle["serial"] == serial,
        "bad signed bundle"
    );
    ensure!(
        bundle["token"].is_string() && bundle["discovery_key"].is_string(),
        "missing enrollment"
    );
    Ok((serial, bundle))
}

#[test]
#[ignore = "requires READER_OPERATOR_LAB and the Android release tools"]
fn isolated_issuance_and_interrupted_commit() -> Result<()> {
    let seed = env::var_os("READER_OPERATOR_LAB").context("missing offline lab seed")?;
    let dir = tempfile::Builder::new()
        .prefix(".issuer-")
        .tempdir_in(Path::new(&seed).parent().context("lab directory")?)?;
    let base = dir.path();
    fixture(Path::new(&seed), base)?;
    let api = Console::load(base)?;
    ensure!(Console::load(base).is_err(), "exclusive lock lost");
    let (one, a) = issue(&api, "First")?;
    let (two, b) = issue(&api, "Second")?;
    ensure!(
        one != two && a["discovery_key"] != b["discovery_key"] && a["token"] != b["token"],
        "duplicate credentials"
    );
    api.change(Some(&one), "name", "Renamed")?;
    let original = fs::read(base.join("names.json"))?;
    api.change(Some(&one), "revoke", "")?;
    ensure!(
        api.download(&one, true).is_err(),
        "revoked download available"
    );
    let _ = api.download(&two, false)?;
    drop(api);

    // Simulate a crash after the disk swap but before names.json was renamed.
    fs::rename(base.join("names.json"), base.join("change.pending"))?;
    fs::write(base.join("names.json"), &original)?;
    let api = Console::load(base)?;
    let state = api.state()?;
    let items = state["items"].as_array().context("missing items")?;
    ensure!(
        items.iter().any(|r| r["serial"] == one
            && r["name"] == "Renamed"
            && r["status"] == "revoked"
            && r["downloadable"] == false),
        "lost revocation"
    );
    for v in [&a, &b] {
        for k in ["token", "discovery_key"] {
            ensure!(
                !state
                    .to_string()
                    .contains(v[k].as_str().context("bad credential")?),
                "secret in state"
            );
        }
    }
    let package = api.download(&two, false)?;
    drop(api);

    // An interrupted revoke before the disk swap cannot revoke a live record.
    let mut proposed: Value = serde_json::from_slice(&fs::read(base.join("names.json"))?)?;
    proposed[&two]["revoked"] = Value::from(1u64);
    save_json(&base.join("change.pending"), &proposed)?;
    let api = Console::load(base)?;
    let _ = api.download(&two, false)?;
    fs::write(&package.file, b"corrupted")?;
    ensure!(api.download(&two, true).is_err(), "modified APK was served");
    Ok(())
}
