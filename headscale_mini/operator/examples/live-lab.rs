//! Exercise a disposable console through the production command path.
//! Produces no credentials on stdout. Not packaged or run in production.
#![forbid(unsafe_code)]
use anyhow::{Context, Result, bail, ensure};
use control_proto::admin::{Change, Status};
use reader_operator::{console::Console, live};
use std::{fs, io::Write, os::unix::fs::OpenOptionsExt, path::Path};

fn main() -> Result<()> {
    let argv = std::env::args().collect::<Vec<_>>();
    ensure!(
        argv.len() == 4,
        "live-lab BASE issue|retry|inspect|revoke LABEL"
    );
    let base = Path::new(&argv[1]).canonicalize()?;
    let label = &argv[3];
    ensure!(
        base.join("lab-only").is_file()
            && serde_json::from_slice::<serde_json::Value>(&fs::read(base.join("console.json"))?)?
                ["live"]
                == false
            && !label.is_empty()
            && label.len() < 40
            && label
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-'),
        "require a disposable lab and an alphanumeric label"
    );
    let dashboard = Console::load(&base)?;
    let state = dashboard.state()?;
    let found = state["items"]
        .as_array()
        .context("serials")?
        .iter()
        .find(|v| v["name"] == *label);
    let action = argv[2].as_str();
    let issued;
    let serial = if action == "issue" {
        ensure!(found.is_none(), "existing pending request, use retry");
        issued = dashboard.change(None, "mint", label)?;
        issued["serial"].as_str().context("issued serial")?
    } else {
        found.context("unknown lab label")?["serial"]
            .as_str()
            .context("missing lab serial")?
    };
    let mut id = [0; 12];
    hex::decode_to_slice(serial, &mut id)?;
    match action {
        "issue" | "retry" => {
            if action == "retry" && found.is_some_and(|f| !f["pending"].is_null()) {
                dashboard.change(Some(serial), "retry", "")?;
            }
            let result = dashboard.change(Some(serial), "copy", "")?;
            let code = result["code"].as_str().context("no unused code")?;
            ensure!(
                code.starts_with("private-reader:4:invite:") && code.len() <= 8192,
                "invalid code"
            );
            let path = base.join(format!("{label}.invite"));
            if path.try_exists()? {
                ensure!(
                    fs::read_to_string(&path)? == code,
                    "unexpected replacement code"
                );
            } else {
                let mut file = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(path)?;
                file.write_all(code.as_bytes())?;
                file.sync_all()?;
            }
            for suffix in ["", "-wal", "-shm", "-journal"] {
                let path = base.join(format!("reader-operator.db{suffix}"));
                if path.try_exists()? {
                    let persisted = fs::read(path)?;
                    ensure!(
                        !persisted
                            .windows(code.len())
                            .any(|window| window == code.as_bytes()),
                        "cleartext invite in Turso storage"
                    );
                }
            }
            println!("issued single-use signed invitation, encrypted at rest");
        }
        "inspect" => {}
        "revoke" => {
            let response = dashboard.change(Some(serial), "revoke", "")?;
            if response["pending"] == true {
                for _ in 0..15 {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    if dashboard.change(Some(serial), "retry", "")?["pending"] == false {
                        break;
                    }
                }
            }
        }
        _ => bail!("unknown action"),
    }
    let ack = live::call(&base, Change::Inspect(id))?;
    if action == "revoke" {
        ensure!(
            ack.status == Status::Revoked && ack.hub_applied,
            "revocation not confirmed"
        );
    }
    if ack.status != Status::Issued {
        ensure!(
            dashboard.change(Some(serial), "copy", "").is_err(),
            "spent invite retrieval succeeded"
        );
    }
    println!(
        "status={:?} generation={} hub_applied={}",
        ack.status, ack.generation, ack.hub_applied
    );
    Ok(())
}
