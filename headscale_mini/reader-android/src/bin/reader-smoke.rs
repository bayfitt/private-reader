//! Host-only live smoke client for the same Rust transport used by the APK.
use anyhow::{Context, Result, ensure};
use reader_wire::{Route, transport::Transport};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    fs::OpenOptions,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::Path,
    time::Instant,
};

const PASSAGE: &str = "/api/v3/texts/Genesis%201%3A1?version=hebrew&version=english";
const CATALOG: &str = "/api/catalog.json";
const PRINT_ROUTE: &str = "/api/print/v1/render";
const MAX_PRINT_REQUEST_BYTES: u64 = 20 * 1024;
const MAX_PRINT_RESPONSE_BYTES: usize = 12_000_000;
const REPLAY_DENIED: &str = "This one-time invite has been used or rejected.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Direct,
    Tor,
    /// Use the normal Reader selection path and require an automatic fallback.
    ExpectFallback,
    Replay,
    PrintDirect,
    PrintTor,
}

impl Mode {
    fn parse(value: &str) -> Result<Self> {
        match value {
            "direct" => Ok(Self::Direct),
            "tor" => Ok(Self::Tor),
            "expect-fallback" => Ok(Self::ExpectFallback),
            "replay" => Ok(Self::Replay),
            "print-direct" => Ok(Self::PrintDirect),
            "print-tor" => Ok(Self::PrintTor),
            _ => anyhow::bail!(
                "mode must be direct, tor, expect-fallback, replay, print-direct, or print-tor"
            ),
        }
    }

    fn is_print(self) -> bool {
        matches!(self, Self::PrintDirect | Self::PrintTor)
    }
}

fn private_bootstrap(path: &Path) -> Result<String> {
    let metadata = fs::symlink_metadata(path).context("cannot inspect bootstrap.json")?;
    ensure!(
        metadata.file_type().is_file()
            && metadata.permissions().mode() & 0o777 == 0o600
            && metadata.len() <= reader_wire::bootstrap::MAX_BUNDLE as u64,
        "bootstrap.json must be a regular 0600 file within the signed bundle limit"
    );
    String::from_utf8(fs::read(path).context("cannot read bootstrap.json")?)
        .context("bootstrap.json is not UTF-8")
}

fn private_print_request(path: &Path) -> Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path).context("cannot inspect print request JSON")?;
    ensure!(
        metadata.file_type().is_file()
            && metadata.permissions().mode() & 0o777 == 0o600
            && (1..=MAX_PRINT_REQUEST_BYTES).contains(&metadata.len()),
        "print request JSON must be a regular 0600 file no larger than 20 KiB"
    );
    let bytes = fs::read(path).context("cannot read print request JSON")?;
    ensure!(
        bytes.len() as u64 == metadata.len(),
        "print request changed while being read"
    );
    Ok(bytes)
}

fn private_state(path: &Path, mode: Mode) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(
                metadata.file_type().is_dir(),
                "state path must be a real directory, not a symlink"
            );
            if mode == Mode::Replay {
                ensure!(
                    fs::read_dir(path)
                        .context("cannot inspect replay state directory")?
                        .next()
                        .is_none(),
                    "replay mode requires a fresh empty state directory"
                );
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(path)
                .context("cannot create private state directory")?;
        }
        Err(error) => return Err(error.into()),
    }
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.file_type().is_dir() && metadata.permissions().mode() & 0o777 == 0o700,
        "state directory must be a private 0700 directory"
    );
    Ok(())
}

fn verify_state_files(path: &Path) -> Result<()> {
    for name in ["device.bin", "bootstrap.bin", "lease.bin", "active.json"] {
        let file = path.join(name);
        let metadata = match fs::symlink_metadata(&file) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        ensure!(
            metadata.file_type().is_file() && metadata.permissions().mode() & 0o777 == 0o600,
            "Reader state files must be regular 0600 files"
        );
    }
    Ok(())
}

fn parse_response(bytes: &[u8]) -> Result<(u16, &str, &[u8])> {
    let split = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .context("incomplete HTTP response")?;
    let headers = std::str::from_utf8(&bytes[..split]).context("invalid HTTP response headers")?;
    let status = headers
        .lines()
        .next()
        .and_then(|line| line.split_ascii_whitespace().nth(1))
        .context("missing HTTP status")?
        .parse::<u16>()
        .context("invalid HTTP status")?;
    let content_type = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-type")
                .then(|| value.trim())
        })
        .context("missing HTTP content type")?;
    let body = &bytes[split + 4..];
    let declared = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .context("missing HTTP content length")?;
    ensure!(declared == body.len(), "HTTP body length mismatch");
    Ok((status, content_type, body))
}

fn expected_body_sha256() -> Result<Option<String>> {
    let value = match env::var("READER_SMOKE_EXPECTED_SHA256") {
        Ok(value) => value,
        Err(env::VarError::NotPresent) => return Ok(None),
        Err(env::VarError::NotUnicode(_)) => {
            anyhow::bail!("expected response digest is not UTF-8")
        }
    };
    ensure!(
        value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "expected response digest must be 64 hexadecimal characters"
    );
    Ok(Some(value.to_ascii_lowercase()))
}

fn read_target() -> Result<&'static str> {
    match env::var("READER_SMOKE_RESOURCE") {
        Err(env::VarError::NotPresent) => Ok(PASSAGE),
        Ok(resource) if resource == "catalog" => Ok(CATALOG),
        _ => anyhow::bail!("READER_SMOKE_RESOURCE must be catalog or unset"),
    }
}

fn diagnostic_offset_ms(line: &str) -> Option<u128> {
    line.strip_prefix('+')?.split_once("ms ")?.0.parse().ok()
}

fn enrollment_elapsed_ms(diagnostics: &str) -> Option<u128> {
    let events = diagnostics
        .lines()
        .filter_map(|line| diagnostic_offset_ms(line).map(|offset| (offset, line)))
        .collect::<Vec<_>>();
    let started = events
        .iter()
        .rev()
        .find(|(_, line)| line.contains("Tor registration started"))
        .map(|(offset, _)| *offset)?;
    events.iter().find_map(|(offset, line)| {
        (*offset >= started && line.contains("Enrollment status · enrolled"))
            .then(|| offset.checked_sub(started))
            .flatten()
    })
}

fn connection_stage_ms(diagnostics: &str, stage: &str) -> Option<u128> {
    let marker = format!("Connection stage · {stage} · ");
    diagnostics
        .lines()
        .filter_map(|line| line.split_once(&marker).map(|(_, elapsed)| elapsed))
        .last()?
        .strip_suffix(" ms")?
        .parse()
        .ok()
}

fn lease_kind(enrollment_before: &str, route: Route, diagnostics: &str) -> &'static str {
    if enrollment_before == "pending"
        || diagnostics.contains("X-Wing lease verified")
        || diagnostics.contains("sealed lease saved")
    {
        "fresh"
    } else if route == Route::Cached || diagnostics.contains("Cached lease") {
        "cached"
    } else {
        "unknown"
    }
}

fn write_private_output(path: &Path, body: &[u8]) -> Result<()> {
    ensure!(
        (1..=MAX_PRINT_RESPONSE_BYTES).contains(&body.len()),
        "print response is empty or exceeds 12 MB"
    );
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .context("cannot create private print output")?;
    file.write_all(body)
        .context("cannot write private print output")?;
    file.sync_all()
        .context("cannot flush private print output")?;
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.file_type().is_file() && metadata.permissions().mode() & 0o777 == 0o600,
        "print output is not a private regular file"
    );
    Ok(())
}

fn print_safe_diagnostics() {
    let diagnostics = reader_wire::transport::diagnostics();
    if !diagnostics.is_empty() {
        eprintln!("{diagnostics}");
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().collect();
    ensure!(
        args.len() == 4 || args.len() == 6,
        "usage: reader-smoke <direct|tor|replay> <bootstrap.json> <private-state-dir>\n       reader-smoke <print-direct|print-tor> <bootstrap.json> <private-state-dir> <request.json> <private-output>"
    );
    let mode = Mode::parse(args[1].to_str().context("mode is not UTF-8")?)?;
    ensure!(
        args.len() == if mode.is_print() { 6 } else { 4 },
        "print modes require request.json and private-output; other modes take three paths"
    );
    let bootstrap_path = Path::new(&args[2]);
    let state_path = Path::new(&args[3]);
    let bootstrap = private_bootstrap(bootstrap_path)?;
    let expected_sha256 = expected_body_sha256()?;
    private_state(state_path, mode)?;
    let print_request = if mode.is_print() {
        Some(private_print_request(Path::new(&args[4]))?)
    } else {
        None
    };

    let mut transport = None;
    let hub = Transport::configure(&mut transport, state_path, &bootstrap, false)?;
    verify_state_files(state_path)?;
    let transport = transport
        .as_mut()
        .context("Reader transport was not configured")?;

    if mode == Mode::Replay {
        let result = transport.request(&hub, PASSAGE).await;
        match result {
            Err(error) if error.to_string() == REPLAY_DENIED => {
                print_safe_diagnostics();
                verify_state_files(state_path)?;
                println!("mode=replay result=refused-by-broker");
                return Ok(());
            }
            Err(_) => {
                print_safe_diagnostics();
                anyhow::bail!("replay check did not reach the expected broker refusal")
            }
            Ok(_) => anyhow::bail!("broker accepted a previously consumed invitation"),
        }
    }

    let enrollment_before = reader_wire::transport::enrollment_status();
    let first_read_started = Instant::now();
    let result = if let Some(body) = print_request.as_deref() {
        if mode == Mode::PrintTor {
            transport
                .post_json_tor_for_smoke(&hub, PRINT_ROUTE, body)
                .await
        } else {
            transport.post_json(&hub, PRINT_ROUTE, body).await
        }
    } else if mode == Mode::Tor {
        transport.request_tor_for_smoke(&hub, read_target()?).await
    } else {
        transport.request(&hub, read_target()?).await
    };
    let response = match result {
        Ok(response) => response,
        Err(error) => {
            print_safe_diagnostics();
            return Err(error);
        }
    };
    let client_diagnostics = reader_wire::transport::diagnostics();
    let verified = (|| -> Result<_> {
        let (status, content_type, body) = parse_response(&response)?;
        ensure!(
            status == 200 && !body.is_empty(),
            "Reader request was not successful"
        );
        if mode.is_print() {
            match content_type.split(';').next().unwrap_or_default().trim() {
                "application/pdf" => {
                    ensure!(body.starts_with(b"%PDF-"), "render response is not PDF")
                }
                "application/json" => {
                    let _: serde_json::Value = serde_json::from_slice(body)
                        .context("render metadata response is not JSON")?;
                }
                _ => anyhow::bail!("render response has an unexpected media type"),
            }
            write_private_output(Path::new(&args[5]), body)?;
        } else {
            ensure!(
                content_type.split(';').next().unwrap_or_default().trim() == "application/json",
                "passage response is not JSON"
            );
            let _: serde_json::Value =
                serde_json::from_slice(body).context("passage response is not JSON")?;
        }
        let digest = hex::encode(Sha256::digest(body));
        if let Some(expected) = expected_sha256.as_deref() {
            ensure!(
                digest == expected,
                "response digest did not match expected value"
            );
        }
        let route = transport
            .active_route()
            .context("transport did not report an active route")?;
        match mode {
            Mode::Direct | Mode::PrintDirect => ensure!(
                route != Route::TorFallback,
                "direct mode used the Tor fallback"
            ),
            Mode::Tor | Mode::PrintTor | Mode::ExpectFallback => ensure!(
                route == Route::TorFallback,
                "Tor mode did not use the relay"
            ),
            Mode::Replay => unreachable!(),
        }
        if enrollment_before == "pending" {
            ensure!(
                reader_wire::transport::enrollment_status() == "enrolled",
                "one-time enrollment did not complete"
            );
        }
        verify_state_files(state_path)?;
        let first_read_ms = first_read_started.elapsed().as_millis();
        Ok((
            status,
            content_type
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_owned(),
            body.len(),
            digest,
            route,
            first_read_ms,
        ))
    })();
    print_safe_diagnostics();
    let (status, content_type, body_bytes, digest, route, first_read_ms) = verified?;
    let enrollment_ms = if enrollment_before == "pending" {
        Some(
            enrollment_elapsed_ms(&client_diagnostics)
                .context("invitation enrollment timing was not recorded")?,
        )
    } else {
        enrollment_elapsed_ms(&client_diagnostics)
    };
    let registration_ms = connection_stage_ms(&client_diagnostics, "Tor registration completed");
    let lease = lease_kind(&enrollment_before, route, &client_diagnostics);
    let mode_name = match mode {
        Mode::Direct => "direct",
        Mode::Tor => "tor",
        Mode::ExpectFallback => "expect-fallback",
        Mode::Replay => "replay",
        Mode::PrintDirect => "print-direct",
        Mode::PrintTor => "print-tor",
    };
    println!(
        "mode={} route={} status={} content_type={} body_bytes={} sha256={}",
        mode_name,
        if route == Route::TorFallback {
            "tor-wireguard"
        } else {
            "direct-wireguard"
        },
        status,
        content_type,
        body_bytes,
        digest
    );
    println!(
        "timing lease={} registration_ms={} enrollment_ms={} first_read_ms={} digest_asserted={}",
        lease,
        registration_ms.map_or_else(|| "not-performed".to_owned(), |ms| ms.to_string()),
        enrollment_ms.map_or_else(|| "not-performed".to_owned(), |ms| ms.to_string()),
        first_read_ms,
        expected_sha256.is_some()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pdf_and_metadata_media_types_without_printing_bodies() {
        let pdf = b"HTTP/1.1 200 OK\r\nContent-Type: application/pdf\r\nContent-Length: 8\r\n\r\n%PDF-1.7";
        let (status, media, body) = parse_response(pdf).unwrap();
        assert_eq!(status, 200);
        assert_eq!(media, "application/pdf");
        assert_eq!(body, b"%PDF-1.7");

        let metadata = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"pages\":1}";
        let (status, media, body) = parse_response(metadata).unwrap();
        assert_eq!(status, 200);
        assert_eq!(media, "application/json");
        assert!(serde_json::from_slice::<serde_json::Value>(body).is_ok());
    }

    #[test]
    fn output_files_are_private_and_never_overwritten() {
        let path = env::temp_dir().join(format!(
            "reader-print-{}-{}",
            std::process::id(),
            getrandom::u64().unwrap()
        ));
        write_private_output(&path, b"%PDF-1.7 fixture").unwrap();
        let metadata = fs::symlink_metadata(&path).unwrap();
        assert!(metadata.file_type().is_file());
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        assert!(write_private_output(&path, b"replacement").is_err());
        fs::remove_file(path).unwrap();
    }
}
