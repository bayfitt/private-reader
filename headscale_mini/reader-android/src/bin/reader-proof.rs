//! Native parity check using the exact state machine called by the Android JNI.
use anyhow::{Context, Result, ensure};
use reader_wire::transport::{Transport, diagnostics};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
#[tokio::main(worker_threads = 2)]
async fn main() -> Result<()> {
    if let Err(e) = exercise().await {
        eprintln!("{}", diagnostics());
        return Err(e);
    }
    println!("{}", diagnostics());
    Ok(())
}
async fn exercise() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    ensure!(
        args.len() == 4,
        "usage: reader-proof APP_DIR INVITATION GOLDEN MODE"
    );
    let dir = Path::new(&args[0]);
    let mut slot = None;
    let mode = &args[3];
    let id = Transport::configure(
        &mut slot,
        dir,
        &fs::read_to_string(&args[1])?,
        mode == "rotate",
    )?;
    let mut transport = slot.context("not configured")?;
    let data: serde_json::Value = serde_json::from_slice(&fs::read(&args[2])?)?;
    let rows = data["results"].as_array().context("no results")?;
    ensure!(rows.len() == 13, "contract count");
    for (n, row) in rows.iter().enumerate() {
        if mode != "first" && ![0, 2, 5, 7].contains(&n) {
            continue;
        }
        let raw = transport
            .request(&id, row["target"].as_str().context("no target")?)
            .await?;
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .context("no response")?;
        let head = std::str::from_utf8(&raw[..split])?;
        let body = &raw[split + 4..];
        ensure!(
            head.starts_with(&format!("HTTP/1.1 {} ", row["status"])),
            "status on {n}"
        );
        ensure!(
            head.contains(&format!(
                "Content-Type: {}\r\n",
                row["content_type"].as_str().context("mime")?
            )),
            "type on {n}"
        );
        ensure!(
            row["body_bytes"] == body.len()
                && row["body_sha256"] == hex::encode(Sha256::digest(body)),
            "body on {n}"
        );
        println!("verified {n}: {} bytes", body.len());
    }
    let log = diagnostics();
    if mode == "cached" {
        ensure!(
            log.contains("cached lease") && !log.contains("Starting Tor"),
            "cold cache"
        );
    } else {
        ensure!(
            log.contains("X-Wing lease verified") && log.contains("Tor stopped"),
            "no bootstrap"
        );
    }
    ensure!(log.contains("Direct WireGuard"), "no tunnel");
    Ok(())
}
