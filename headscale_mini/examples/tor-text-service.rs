//! Disposable restricted onion service for the Android Arti timing probe.
//! Run only from the isolated lab runner with a private directory of fixtures.

use anyhow::{ensure, Context, Result};
use arti_client::{config::TorClientConfigBuilder, TorClient};
use futures_util::StreamExt;
use safelog::DisplayRedacted;
use std::{
    env, fs,
    io::{Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tor_cell::relaycell::msg::Connected;
use tor_hsservice::{handle_rend_requests, OnionServiceConfig};
use tor_proto::stream::IncomingStreamRequest;
use x25519_dalek::{PublicKey, StaticSecret};

const FILES: usize = 10;
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_INPUT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SESSION_BYTES: u64 = 5_000_000;
const REQUESTS: usize = 42;
const STARTUP_LIMIT: Duration = Duration::from_secs(20 * 60);
const WAIT_LIMIT: Duration = Duration::from_secs(20 * 60);
const SESSION_LIMIT: Duration = Duration::from_secs(15 * 60);

fn private_dir(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path).context("inspect private run directory")?;
    ensure!(
        metadata.file_type().is_dir() && metadata.permissions().mode() & 0o077 == 0,
        "private run directory required"
    );
    Ok(())
}

fn load_files(dir: &Path) -> Result<Vec<Vec<u8>>> {
    let mut files = Vec::with_capacity(FILES);
    let mut total = 0u64;
    for index in 0..FILES {
        let path = dir.join(format!("{index}.bin"));
        let mut file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
            .with_context(|| format!("open fixture {index}"))?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file() && metadata.len() <= MAX_FILE_BYTES,
            "invalid fixture"
        );
        total = total
            .checked_add(metadata.len())
            .context("fixture size overflow")?;
        ensure!(total <= MAX_INPUT_BYTES, "fixture set exceeds limit");
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        file.read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 == metadata.len(),
            "fixture changed while reading"
        );
        files.push(bytes);
    }
    Ok(files)
}

fn base32(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = String::with_capacity(bytes.len() * 8 / 5 + 1);
    let mut accumulator = 0u32;
    let mut bits = 0u8;
    for byte in bytes {
        accumulator = (accumulator << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((accumulator >> bits) & 31) as usize] as char);
        }
    }
    if bits != 0 {
        out.push(ALPHABET[((accumulator << (5 - bits)) & 31) as usize] as char);
    }
    out
}

fn write_credential(dir: &Path, onion: &str, secret: &[u8; 32]) -> Result<()> {
    let path = dir.join("credential.json");
    ensure!(!path.exists(), "credential already exists");
    let temporary = dir.join(".credential.json.tmp");
    let json = format!(
        "{{\"version\":1,\"onion\":\"{onion}\",\"secret\":\"{}\"}}\n",
        hex::encode(secret)
    );
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(json.as_bytes())?;
    file.sync_all()?;
    fs::rename(&temporary, &path)?;
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

fn expected_index(request: usize) -> u8 {
    match request {
        0..=3 => request as u8,
        4..=35 => ((request - 4) % 4) as u8,
        36..=41 => (request - 32) as u8,
        _ => u8::MAX,
    }
}

async fn serve_session(
    mut stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    files: &[Vec<u8>],
) -> Result<u64> {
    let mut sent = 0u64;
    for request_number in 0..REQUESTS {
        let mut request = [0u8; 1];
        stream.read_exact(&mut request).await?;
        let index = expected_index(request_number);
        ensure!(
            request[0] == index && usize::from(index) < FILES,
            "invalid request sequence"
        );
        let body = &files[usize::from(index)];
        sent = sent
            .checked_add(body.len() as u64 + 5)
            .context("session size overflow")?;
        ensure!(sent <= MAX_SESSION_BYTES, "session exceeds byte limit");
        stream.write_all(&(body.len() as u32).to_be_bytes()).await?;
        stream.write_all(body).await?;
        stream.flush().await?;
    }
    // Bound the final flight. Dropping the Tor runtime immediately after
    // send may otherwise discard a tail of queued cells.
    ensure!(
        stream.read_u8().await? == 0xff,
        "completion acknowledgement missing"
    );
    // Return the exact framed length as an application-level receipt. A
    // transport close by itself cannot distinguish truncation from success.
    stream.write_u64(sent).await?;
    stream.flush().await?;
    Ok(sent)
}

async fn run(dir: PathBuf) -> Result<()> {
    private_dir(&dir)?;
    #[allow(deprecated, reason = "match the pinned Arti broker TLS provider")]
    rustls::crypto::ring::default_provider()
        .install_default()
        .map_err(|_| anyhow::anyhow!("unexpected TLS provider"))?;
    ensure!(
        !dir.join("credential.json").exists(),
        "credential already exists"
    );
    let files = load_files(&dir)?;
    let mut secret = [0u8; 32];
    getrandom::fill(&mut secret).context("entropy unavailable")?;
    let public = PublicKey::from(&StaticSecret::from(secret)).to_bytes();
    let client_key = format!("descriptor:x25519:{}", base32(&public));
    let mut service = OnionServiceConfig::builder();
    service.nickname("tor-text".parse()?);
    let restricted = service.restricted_discovery();
    restricted.enabled(true);
    restricted
        .static_keys()
        .access()
        .push(("android".parse()?, client_key.parse()?));
    let service = service.build()?;

    let tor_config =
        TorClientConfigBuilder::from_directories(dir.join("arti-state"), dir.join("arti-cache"))
            .build()?;
    println!(r#"{{"event":"stage","name":"bootstrap"}}"#);
    let client = TorClient::create_bootstrapped(tor_config)
        .await
        .map_err(|_| anyhow::anyhow!("Tor bootstrap failed"))?;
    println!(r#"{{"event":"stage","name":"publishing"}}"#);
    let (running, requests) = client
        .launch_onion_service(service)
        .context("launch restricted service")?
        .context("onion service disabled")?;
    let address = running
        .onion_address()
        .context("onion service identity unavailable")?
        .display_unredacted()
        .to_string();

    let mut statuses = running.status_events();
    let reachable = tokio::time::timeout(STARTUP_LIMIT, async {
        while let Some(status) = statuses.next().await {
            if status.state().is_fully_reachable() {
                return true;
            }
        }
        false
    })
    .await
    .context("reachability deadline")?;
    ensure!(reachable, "service status stream stopped");
    write_credential(&dir, &address, &secret)?;
    secret.fill(0);
    println!("{{\"event\":\"stage\",\"name\":\"service_ready\"}}");

    let mut incoming = handle_rend_requests(requests);
    let request = tokio::time::timeout(WAIT_LIMIT, async {
        loop {
            let Some(request) = incoming.next().await else {
                anyhow::bail!("service request stream stopped");
            };
            if matches!(request.request(), IncomingStreamRequest::Begin(begin) if begin.port().get() == 80) {
                return Ok(request);
            }
            let _ = request.shutdown_circuit();
        }
    })
    .await
    .context("session wait deadline")??;
    let mut stream = request.accept(Connected::new_empty()).await?;
    let started = tokio::time::Instant::now();
    let bytes = tokio::time::timeout(SESSION_LIMIT, serve_session(&mut stream, &files))
        .await
        .context("session deadline")??;
    // Retain the open stream until the driver observes Android's successful
    // receipt check and transcript sync. Neither side needs to infer an ACK
    // from a transport EOF or guess how long the last cells take to arrive.
    let closed = dir.join("client-closed");
    tokio::time::timeout(Duration::from_secs(30), async {
        while !closed.is_file() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("client close deadline")?;
    drop(stream);
    println!(
        "{{\"event\":\"complete\",\"requests\":{REQUESTS},\"bytes\":{bytes},\"elapsed_ms\":{}}}",
        started.elapsed().as_millis()
    );
    Ok(())
}

#[tokio::main]
async fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let result = if args.len() == 1 {
        run(PathBuf::from(&args[0])).await
    } else {
        Err(anyhow::anyhow!("one private run directory is required"))
    };
    if result.is_err() {
        println!("{{\"event\":\"error\",\"stage\":\"service\"}}");
        std::process::exit(1);
    }
}
