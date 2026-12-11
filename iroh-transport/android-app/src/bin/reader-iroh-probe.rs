use anyhow::{bail, Context, Result};
use reader_iroh::client::{device_code, Client};
use reader_shared::pairing::{manual_transport, server_pin};
use reader_shared::rendezvous::{normalize_relays, DEFAULT_RELAYS};
use std::path::Path;
use std::time::Instant;

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let [action, state] = args.as_slice() {
        if action == "init" {
            println!("{}", device_code(Path::new(state))?);
            return Ok(());
        }
    }
    let [state, server, mode, readouts @ ..] = args.as_slice() else {
        bail!("usage: reader-iroh-probe STATE SERVER_CODE auto|ENDPOINT [TARGET OUTPUT]...");
    };
    anyhow::ensure!(readouts.len() % 2 == 0, "target and output pairs required");
    let manual = (mode != "auto")
        .then(|| manual_transport(mode))
        .transpose()?;
    let relays = if let Ok(configured) = std::env::var("READER_NOSTR_RELAYS") {
        normalize_relays(configured.lines())?
    } else {
        normalize_relays(DEFAULT_RELAYS.iter().copied())?
    };
    let client =
        Client::start(Path::new(state), server_pin(server)?, manual, relays, false).await?;
    for request in readouts.chunks_exact(2) {
        let started = Instant::now();
        let bytes = client.fetch(&request[0]).await?;
        let body_at = bytes
            .windows(4)
            .position(|b| b == b"\r\n\r\n")
            .context("response has no headers")?;
        let status = std::str::from_utf8(&bytes[..body_at])?
            .lines()
            .next()
            .unwrap_or_default();
        let body = &bytes[body_at + 4..];
        println!(
            "{status} · {} bytes · {} ms",
            body.len(),
            started.elapsed().as_millis()
        );
        std::fs::write(&request[1], body)?;
    }
    for path in client.selected_paths().await {
        println!("Selected path: {path}");
    }
    client.endpoint.close().await;
    Ok(())
}
