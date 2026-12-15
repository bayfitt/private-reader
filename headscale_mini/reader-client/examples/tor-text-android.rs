//! Restricted Arti text timing client for the isolated Android lab.
//! It uses one onion stream and writes a private transcript for host checks.

use anyhow::{ensure, Context, Result};
use arti_client::{
    config::{BoolOrAuto, TorClientConfigBuilder},
    DormantMode, HsClientDescEncKey, HsId, KeystoreSelector, StreamPrefs, TorClient,
};
use std::{
    env, fs,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time,
};
use tor_hscrypto::pk::HsClientDescEncSecretKey;
use tor_llcrypto::pk::curve25519::StaticSecret;

const MAX_CREDENTIAL_BYTES: u64 = 2048;
const MAX_FILE_BYTES: usize = 1024 * 1024;
const MAX_SESSION_BYTES: usize = 5_000_000;
const CLIENT_LIMIT: Duration = Duration::from_secs(370);

struct Credential {
    onion: String,
    secret: [u8; 32],
}

fn private_regular_file(path: &Path, maximum: u64) -> Result<Vec<u8>> {
    let link_metadata = fs::symlink_metadata(path).context("inspect private file")?;
    ensure!(
        link_metadata.file_type().is_file()
            && link_metadata.permissions().mode() & 0o077 == 0
            && link_metadata.len() <= maximum,
        "private regular file required"
    );
    let file = fs::File::open(path).context("open private file")?;
    let opened = file.metadata()?;
    ensure!(
        opened.is_file()
            && opened.dev() == link_metadata.dev()
            && opened.ino() == link_metadata.ino()
            && opened.len() <= maximum,
        "private file changed while opening"
    );
    let mut bytes = Vec::with_capacity(opened.len() as usize);
    file.take(maximum + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == opened.len() && bytes.len() as u64 <= maximum,
        "private file changed while reading"
    );
    Ok(bytes)
}

fn private_dir(path: &Path) -> Result<()> {
    if !path.exists() {
        fs::DirBuilder::new().mode(0o700).create(path)?;
    }
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.file_type().is_dir() && metadata.permissions().mode() & 0o077 == 0,
        "private app directory required"
    );
    let canonical = fs::canonicalize(path)?;
    ensure!(canonical == path, "app directory must not be a symlink");
    Ok(())
}

fn json_string<'a>(input: &'a str, key: &str) -> Result<&'a str> {
    let marker = format!("\"{key}\":\"");
    ensure!(
        input.matches(&marker).count() == 1,
        "invalid credential field"
    );
    let value = input
        .split_once(&marker)
        .context("missing credential field")?
        .1;
    let end = value.find('"').context("unterminated credential field")?;
    let result = &value[..end];
    ensure!(
        !result.is_empty() && !result.chars().any(|c| matches!(c, '\\' | '\n' | '\r')),
        "invalid credential field"
    );
    Ok(result)
}

fn parse_credential(path: &Path) -> Result<Credential> {
    let bytes = private_regular_file(path, MAX_CREDENTIAL_BYTES)?;
    let json = std::str::from_utf8(&bytes).context("credential is not UTF-8")?;
    ensure!(
        json.starts_with("{\"version\":1,"),
        "unsupported credential version"
    );
    let onion = json_string(json, "onion")?.to_owned();
    ensure!(
        onion.ends_with(".onion")
            && onion
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.'),
        "invalid onion service identity"
    );
    let secret_hex = json_string(json, "secret")?;
    ensure!(secret_hex.len() == 64, "invalid client secret");
    let mut secret = [0u8; 32];
    hex::decode_to_slice(secret_hex, &mut secret).context("invalid client secret")?;
    Ok(Credential { onion, secret })
}

fn open_transcript(app_dir: &Path) -> Result<fs::File> {
    Ok(fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(app_dir.join("received.bin"))?)
}

async fn receive_one(
    stream: &mut (impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin),
    transcript: &mut fs::File,
    index: u8,
    phase: &str,
    iteration: usize,
    total_bytes: &mut usize,
) -> Result<u128> {
    let start = time::Instant::now();
    stream.write_all(&[index]).await?;
    stream.flush().await?;
    let mut size = [0u8; 4];
    stream.read_exact(&mut size).await?;
    let length = u32::from_be_bytes(size) as usize;
    ensure!(length <= MAX_FILE_BYTES, "response exceeds per-file limit");
    *total_bytes = total_bytes
        .checked_add(length)
        .context("session size overflow")?;
    ensure!(
        *total_bytes <= MAX_SESSION_BYTES,
        "session exceeds byte limit"
    );
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body).await?;
    let elapsed = start.elapsed().as_millis();
    transcript.write_all(&[index])?;
    transcript.write_all(&(length as u32).to_be_bytes())?;
    transcript.write_all(&body)?;
    println!(
        "{{\"event\":\"sample\",\"phase\":\"{phase}\",\"index\":{index},\"iteration\":{iteration},\"bytes\":{length},\"elapsed_ms\":{elapsed}}}"
    );
    Ok(elapsed)
}

async fn run(credential_path: PathBuf) -> Result<()> {
    let run_started = time::Instant::now();
    let credential = parse_credential(&credential_path)?;
    let onion_id: HsId = credential
        .onion
        .parse()
        .context("invalid onion service identity")?;
    let parent = credential_path
        .parent()
        .context("credential has no parent")?;
    let app_dir = parent.join(".tor-text-android");
    private_dir(&app_dir)?;
    let mut transcript = open_transcript(&app_dir)?;
    println!(r#"{{"event":"stage","name":"private_files_ready"}}"#);

    let tor_config = TorClientConfigBuilder::from_directories(
        app_dir.join("arti-state"),
        app_dir.join("arti-cache"),
    )
    .build()?;
    println!(r#"{{"event":"stage","name":"bootstrap"}}"#);
    let client = TorClient::create_bootstrapped(tor_config)
        .await
        .map_err(|_| anyhow::anyhow!("Tor bootstrap failed"))?;
    println!(
        "{{\"event\":\"stage\",\"name\":\"client_bootstrapped\",\"elapsed_ms\":{}}}",
        run_started.elapsed().as_millis()
    );

    let secret = HsClientDescEncSecretKey::from(StaticSecret::from(credential.secret));
    let expected_public = HsClientDescEncKey::from(&secret);
    let existing = client
        .get_service_discovery_key(onion_id)
        .context("inspect restricted discovery key")?;
    if existing.as_ref() != Some(&expected_public) {
        if existing.is_some() {
            client
                .remove_service_discovery_key(KeystoreSelector::Primary, onion_id)
                .context("remove stale discovery key")?;
        }
        let inserted = client
            .insert_service_discovery_key(KeystoreSelector::Primary, onion_id, secret)
            .context("install restricted discovery key")?;
        ensure!(inserted == expected_public, "discovery key mismatch");
    }

    let mut prefs = StreamPrefs::new();
    prefs.connect_to_onion_services(BoolOrAuto::Explicit(true));
    // A fresh descriptor can take time to propagate. Match the Reader's
    // retry policy before sending the first byte of the test request.
    let mut attempt = 0;
    let mut stream = loop {
        attempt += 1;
        let dial = client.connect_with_prefs((credential.onion.as_str(), 80), &prefs);
        match time::timeout(Duration::from_secs(25), dial).await {
            Ok(Ok(stream)) => break stream,
            _ if attempt < 4 => {
                println!(r#"{{"event":"stage","name":"retry"}}"#);
                time::sleep(Duration::from_secs(attempt * 2)).await;
            }
            _ => anyhow::bail!("restricted onion connection failed"),
        }
    };
    println!(
        "{{\"event\":\"stage\",\"name\":\"client_connected\",\"elapsed_ms\":{}}}",
        run_started.elapsed().as_millis()
    );

    let mut total_bytes = 0usize;
    for index in 0..4u8 {
        receive_one(
            &mut stream,
            &mut transcript,
            index,
            "warmup",
            1,
            &mut total_bytes,
        )
        .await?;
        if index == 0 {
            println!(
                "{{\"event\":\"stage\",\"name\":\"first_read\",\"elapsed_ms\":{}}}",
                run_started.elapsed().as_millis()
            );
        }
    }
    for iteration in 1..=8 {
        for index in 0..4u8 {
            receive_one(
                &mut stream,
                &mut transcript,
                index,
                "warm",
                iteration,
                &mut total_bytes,
            )
            .await?;
        }
    }
    for index in 4..10u8 {
        receive_one(
            &mut stream,
            &mut transcript,
            index,
            "catalog",
            1,
            &mut total_bytes,
        )
        .await?;
    }
    println!(r#"{{"event":"stage","name":"sync_transcript"}}"#);
    transcript.sync_all()?;
    let framed_bytes = transcript.metadata()?.len();
    ensure!(
        framed_bytes == total_bytes as u64 + 42 * 5,
        "unexpected transcript size"
    );
    println!(r#"{{"event":"stage","name":"confirm_delivery"}}"#);
    stream.write_all(&[0xff]).await?;
    stream.flush().await?;
    let received = time::timeout(Duration::from_secs(20), stream.read_u64()).await??;
    ensure!(received == framed_bytes, "unexpected service byte count");
    drop(stream);
    client.set_dormant(DormantMode::Soft);
    println!(
        "{{\"event\":\"complete\",\"samples\":42,\"bytes\":{total_bytes},\"elapsed_ms\":{}}}",
        run_started.elapsed().as_millis()
    );
    Ok(())
}

#[tokio::main]
async fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let result = if args.len() == 1 {
        time::timeout(CLIENT_LIMIT, run(PathBuf::from(&args[0]))).await
    } else {
        return fail();
    };
    if !matches!(result, Ok(Ok(()))) {
        fail();
    }
}

fn fail() {
    println!("{{\"event\":\"error\",\"stage\":\"client\"}}");
    std::process::exit(1);
}
