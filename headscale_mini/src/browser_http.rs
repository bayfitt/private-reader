//! Same-origin HTTP for the private Reader PWA. Tailscale Serve terminates
//! HTTPS on Debian and forwards only to this guest's isolated TAP address.
//! Browser access is checked here before any private snapshot object is read.

use crate::state;
use anyhow::{Context, Result, ensure};
use reader_hub::catalog::{self, Snapshot};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::timeout,
};

const SESSION_ROUTE: &str = "/api/private-reader/web/session";
const LOGOUT_ROUTE: &str = "/api/private-reader/web/session/logout";
const PRINT_ROUTE: &str = "/api/print/v1/render";
const COOKIE_NAME: &str = "private_reader_session";
const MAX_HEADER_BYTES: usize = 8 * 1024;
const MAX_BODY_BYTES: usize = 20 * 1024;
const MAX_SESSION_BODY_BYTES: usize = 4 * 1024;
const MAX_CONNECTIONS: usize = 32;
const READ_TIMEOUT: Duration = Duration::from_secs(8);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const BROWSER_SESSION_LIFETIME: u64 = 30 * 24 * 60 * 60;
pub const HTTP_PORT: u16 = 8081;

pub(crate) trait RegistryAccess: Send + Sync + 'static {
    fn registry(&self) -> &Mutex<state::Registry>;
}

#[derive(Debug)]
struct Request {
    method: String,
    target: String,
    content_type: Option<String>,
    cookie: Option<String>,
    body: Vec<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionExchange {
    invitation: String,
    session_id: String,
    session_secret: String,
}

/// Bind the PWA's private HTTP origin to the guest's isolated TAP address.
/// The host's Tailscale Serve proxy supplies HTTPS to browsers; this listener
/// is not a public Internet socket.
pub async fn run<App: RegistryAccess>(
    address: SocketAddr,
    controller: Arc<App>,
    snapshot: Arc<Snapshot>,
) -> Result<()> {
    let listener = TcpListener::bind(address)
        .await
        .with_context(|| format!("bind private Reader PWA listener at {address}"))?;
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let render_permits = Arc::new(Semaphore::new(1));
    eprintln!("reader-hermit: private browser HTTP ready at {address}");
    loop {
        let (stream, _) = listener.accept().await.context("accept PWA request")?;
        let Ok(permit) = permits.clone().try_acquire_owned() else {
            drop(stream);
            continue;
        };
        let app = controller.clone();
        let db = snapshot.clone();
        let render_permits = render_permits.clone();
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(error) = handle_connection(stream, app, db, render_permits).await {
                // Never include request headers or bodies: they carry bearer
                // credentials and may contain private invitation links.
                eprintln!("reader-hermit: PWA request failed: {error:#}");
            }
        });
    }
}

async fn handle_connection<App: RegistryAccess>(
    mut stream: TcpStream,
    controller: Arc<App>,
    snapshot: Arc<Snapshot>,
    render_permits: Arc<Semaphore>,
) -> Result<()> {
    let request = match read_request(&mut stream).await {
        Ok(request) => request,
        Err(_) => return write_response(&mut stream, 400, "text/plain", b"", "").await,
    };
    if request.method == "GET" && !request.body.is_empty() {
        return write_response(&mut stream, 400, "text/plain", b"", "").await;
    }
    if request.method == "GET" && request.target == "/" {
        return write_response(
            &mut stream,
            302,
            "text/plain",
            b"",
            "Location: /reader/\r\n",
        )
        .await;
    }
    if request.target == SESSION_ROUTE {
        return match request.method.as_str() {
            "GET" => session_status(&mut stream, &controller, request.cookie.as_deref()).await,
            "POST" => redeem_session(&mut stream, controller, request).await,
            _ => method_not_allowed(&mut stream, "GET, POST").await,
        };
    }
    if request.target == LOGOUT_ROUTE {
        return if request.method == "POST" {
            logout(&mut stream, controller, request.cookie.as_deref()).await
        } else {
            method_not_allowed(&mut stream, "POST").await
        };
    }
    if request.target == PRINT_ROUTE {
        if request.method != "POST" {
            return method_not_allowed(&mut stream, "POST").await;
        }
        if !is_json_content_type(request.content_type.as_deref()) {
            return write_response(&mut stream, 415, "text/plain", b"", "").await;
        }
        match session_status_code(&controller, request.cookie.as_deref()).await {
            Err(_) => return write_response(&mut stream, 503, "text/plain", b"", "").await,
            Ok(204) => (),
            Ok(401) => return write_response(&mut stream, 401, "text/plain", b"", "").await,
            Ok(403) => return write_response(&mut stream, 403, "text/plain", b"", "").await,
            Ok(_) => unreachable!("session gate only returns 204, 401, or 403"),
        }
        let Ok(render_permit) = render_permits.try_acquire_owned() else {
            return write_response(&mut stream, 503, "text/plain", b"", "Retry-After: 1\r\n").await;
        };
        let body = request.body;
        let response = match tokio::task::spawn_blocking(move || {
            let _render_permit = render_permit;
            catalog::render_browser_request(&snapshot, &body)
        })
        .await
        {
            Ok(response) => response,
            Err(_) => {
                return write_response(&mut stream, 503, "text/plain", b"", "").await;
            }
        };
        return write_response(
            &mut stream,
            response.code,
            response.content_type,
            &response.body,
            "",
        )
        .await;
    }
    if request.method != "GET" {
        return method_not_allowed(&mut stream, "GET").await;
    }
    let path = request
        .target
        .split_once('?')
        .map_or(request.target.as_str(), |(path, _)| path);
    if path.starts_with("/reader/") {
        return serve_snapshot(&mut stream, snapshot, &request.target).await;
    }
    if is_private_path(path) {
        match session_status_code(&controller, request.cookie.as_deref()).await {
            Err(_) => return write_response(&mut stream, 503, "text/plain", b"", "").await,
            Ok(204) => return serve_snapshot(&mut stream, snapshot, &request.target).await,
            Ok(401) => return write_response(&mut stream, 401, "text/plain", b"", "").await,
            Ok(403) => return write_response(&mut stream, 403, "text/plain", b"", "").await,
            Ok(_) => unreachable!("session gate only returns 204, 401, or 403"),
        }
    }
    write_response(&mut stream, 404, "text/plain", b"", "").await
}

fn is_private_path(path: &str) -> bool {
    path.starts_with("/api/")
        || path.starts_with("/reader-data/")
        || path.starts_with("/static/")
        || path == "/library-data.js"
}

async fn serve_snapshot(
    stream: &mut TcpStream,
    snapshot: Arc<Snapshot>,
    target: &str,
) -> Result<()> {
    let target = target.to_owned();
    let response = tokio::task::spawn_blocking(move || catalog::read(&snapshot, &target))
        .await
        .context("join PWA snapshot request")?
        .context("read PWA snapshot request")?;
    write_response(
        stream,
        response.code,
        response.content_type,
        &response.body,
        "",
    )
    .await
}

async fn session_status<App: RegistryAccess>(
    stream: &mut TcpStream,
    controller: &Arc<App>,
    cookie: Option<&str>,
) -> Result<()> {
    let code = match session_status_code(controller, cookie).await {
        Ok(code) => code,
        Err(_) => 503,
    };
    write_response(stream, code, "text/plain", b"", "").await
}

async fn session_status_code<App: RegistryAccess>(
    controller: &Arc<App>,
    cookie: Option<&str>,
) -> Result<u16> {
    let Some(token) = cookie.and_then(session_cookie) else {
        return Ok(401);
    };
    let app = controller.clone();
    let info = tokio::task::spawn_blocking(move || {
        let registry = app
            .registry()
            .lock()
            .map_err(|_| anyhow::anyhow!("registry unavailable"))?;
        registry.lookup_browser_session_status(&token)
    })
    .await
    .context("join browser-session lookup")??;
    Ok(match info.map(|info| info.status) {
        Some("active") => 204,
        Some("revoked") => 403,
        Some("expired") | None => 401,
        Some(_) => 401,
    })
}

async fn redeem_session<App: RegistryAccess>(
    stream: &mut TcpStream,
    controller: Arc<App>,
    request: Request,
) -> Result<()> {
    if request.body.len() > MAX_SESSION_BODY_BYTES {
        return write_response(stream, 413, "text/plain", b"", "").await;
    }
    let content_type = request.content_type.as_deref().unwrap_or("");
    if !content_type
        .split(';')
        .next()
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
    {
        return write_response(stream, 415, "text/plain", b"", "").await;
    }
    let exchange: SessionExchange = match serde_json::from_slice(&request.body) {
        Ok(exchange) => exchange,
        Err(_) => return write_response(stream, 400, "text/plain", b"", "").await,
    };
    if !valid_hex(&exchange.session_id, 32) || !valid_hex(&exchange.session_secret, 64) {
        return write_response(stream, 400, "text/plain", b"", "").await;
    }
    let session_token = derived_session_token(&exchange.session_id, &exchange.session_secret);
    let token_for_registry = session_token.clone();
    let app = controller.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut registry = app
            .registry()
            .lock()
            .map_err(|_| anyhow::anyhow!("registry unavailable"))?;
        registry.redeem_browser_invite(
            &exchange.invitation,
            &token_for_registry,
            BROWSER_SESSION_LIFETIME,
        )
    })
    .await
    .context("join browser invitation redemption")?;
    match result {
        Ok(info) => {
            let max_age = info.expires_at.saturating_sub(now_seconds()).max(1);
            let cookie = format!(
                "Set-Cookie: {COOKIE_NAME}={session_token}; Path=/; Max-Age={max_age}; Secure; HttpOnly; SameSite=Strict\r\n"
            );
            write_response(stream, 204, "text/plain", b"", &cookie).await
        }
        Err(error) if error.is::<state::InviteRejected>() => {
            write_response(stream, 401, "text/plain", b"", "").await
        }
        Err(_) => write_response(stream, 503, "text/plain", b"", "").await,
    }
}

fn is_json_content_type(content_type: Option<&str>) -> bool {
    content_type.is_some_and(|value| {
        value
            .split(';')
            .next()
            .is_some_and(|media_type| media_type.trim().eq_ignore_ascii_case("application/json"))
    })
}

async fn logout<App: RegistryAccess>(
    stream: &mut TcpStream,
    controller: Arc<App>,
    cookie: Option<&str>,
) -> Result<()> {
    if let Some(token) = cookie.and_then(session_cookie) {
        let app = controller.clone();
        let result = tokio::task::spawn_blocking(move || {
            let mut registry = app
                .registry()
                .lock()
                .map_err(|_| anyhow::anyhow!("registry unavailable"))?;
            if let Some(info) = registry.lookup_browser_session_status(&token)? {
                if info.status == "active" {
                    registry.revoke_browser_session(&info.id)?;
                }
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .context("join browser-session logout")?;
        if result.is_err() {
            return write_response(stream, 503, "text/plain", b"", "").await;
        }
    }
    write_response(
        stream,
        204,
        "text/plain",
        b"",
        &format!(
            "Set-Cookie: {COOKIE_NAME}=; Path=/; Max-Age=0; Secure; HttpOnly; SameSite=Strict\r\n"
        ),
    )
    .await
}

async fn method_not_allowed(stream: &mut TcpStream, allow: &str) -> Result<()> {
    write_response(
        stream,
        405,
        "text/plain",
        b"",
        &format!("Allow: {allow}\r\n"),
    )
    .await
}

async fn read_request(stream: &mut TcpStream) -> Result<Request> {
    let mut bytes = Vec::with_capacity(2048);
    let mut chunk = [0u8; 1024];
    let header_end = loop {
        ensure!(bytes.len() <= MAX_HEADER_BYTES, "HTTP header too large");
        let read = timeout(READ_TIMEOUT, stream.read(&mut chunk))
            .await
            .context("HTTP request header timed out")??;
        ensure!(read > 0, "HTTP client closed before request headers");
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(index) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            let end = index + 4;
            ensure!(end <= MAX_HEADER_BYTES, "HTTP header too large");
            break end;
        }
    };
    let headers = std::str::from_utf8(&bytes[..header_end - 4])
        .context("HTTP headers are not valid ASCII")?;
    ensure!(headers.is_ascii(), "HTTP headers are not ASCII");
    let mut lines = headers.split("\r\n");
    let request_line = lines.next().context("missing HTTP request line")?;
    let mut request_parts = request_line.split(' ');
    let method = request_parts.next().context("missing HTTP method")?;
    let target = request_parts.next().context("missing HTTP target")?;
    let version = request_parts.next().context("missing HTTP version")?;
    ensure!(
        request_parts.next().is_none()
            && version == "HTTP/1.1"
            && target.starts_with('/')
            && !target.contains(['#', '\\'])
            && target.len() <= 16_384,
        "invalid HTTP request line"
    );
    ensure!(
        method
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte == b'-'),
        "invalid HTTP method"
    );
    let mut content_type = None;
    let mut cookie_header = None;
    let mut content_length = None;
    let mut host_seen = false;
    for line in lines {
        let (name, value) = line.split_once(':').context("malformed HTTP header")?;
        let value = value.trim_matches([' ', '\t']);
        ensure!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && !value
                    .bytes()
                    .any(|byte| byte.is_ascii_control() && byte != b'\t'),
            "invalid HTTP header"
        );
        if name.eq_ignore_ascii_case("content-length") {
            ensure!(content_length.is_none(), "duplicate Content-Length");
            let length = value.parse::<usize>().context("invalid Content-Length")?;
            ensure!(length <= MAX_BODY_BYTES, "HTTP body too large");
            content_length = Some(length);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            anyhow::bail!("transfer encodings are unsupported");
        } else if name.eq_ignore_ascii_case("content-type") {
            ensure!(content_type.is_none(), "duplicate Content-Type");
            content_type = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case("cookie") {
            ensure!(cookie_header.is_none(), "duplicate Cookie header");
            cookie_header = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case("host") {
            ensure!(!host_seen && !value.is_empty(), "invalid Host header");
            host_seen = true;
        }
    }
    ensure!(host_seen, "missing Host header");
    let content_length = content_length.unwrap_or(0);
    let initial_body = &bytes[header_end..];
    ensure!(
        initial_body.len() <= content_length,
        "extra HTTP request bytes"
    );
    let mut body = initial_body.to_vec();
    if content_length > body.len() {
        body.resize(content_length, 0);
        timeout(
            READ_TIMEOUT,
            stream.read_exact(&mut body[initial_body.len()..]),
        )
        .await
        .context("HTTP request body timed out")??;
    }
    Ok(Request {
        method: method.to_owned(),
        target: target.to_owned(),
        content_type,
        cookie: cookie_header,
        body,
    })
}

fn session_cookie(cookie_header: &str) -> Option<String> {
    let mut found = None;
    for part in cookie_header.split(';') {
        let (name, value) = part.trim().split_once('=')?;
        if name == COOKIE_NAME {
            if found.is_some() || !valid_session_token(value) {
                return None;
            }
            found = Some(value.to_owned());
        }
    }
    found
}

fn valid_session_token(value: &str) -> bool {
    value
        .strip_prefix("browser-session-")
        .is_some_and(|secret| valid_hex(secret, 64))
}

fn derived_session_token(session_id: &str, session_secret: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"private-reader-browser-session-v1\0");
    digest.update(session_id.as_bytes());
    digest.update(b"\0");
    digest.update(session_secret.as_bytes());
    format!("browser-session-{}", hex::encode(digest.finalize()))
}

fn valid_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

async fn write_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
    extra_headers: &str,
) -> Result<()> {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        302 => "Found",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        415 => "Unsupported Media Type",
        413 => "Payload Too Large",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n{extra_headers}\r\n",
        body.len()
    );
    timeout(WRITE_TIMEOUT, stream.write_all(head.as_bytes()))
        .await
        .context("HTTP response header write timed out")??;
    if status != 204 && !body.is_empty() {
        timeout(WRITE_TIMEOUT, stream.write_all(body))
            .await
            .context("HTTP response body write timed out")??;
    }
    timeout(WRITE_TIMEOUT, stream.shutdown())
        .await
        .context("HTTP response shutdown timed out")??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        PRINT_ROUTE, derived_session_token, is_json_content_type, is_private_path, read_request,
        session_cookie, valid_hex, valid_session_token,
    };
    use tokio::{
        io::AsyncWriteExt,
        net::{TcpListener, TcpStream},
    };

    #[test]
    fn browser_private_paths_are_gated_but_shell_is_public() {
        for path in [
            "/api/catalog.json",
            "/api/v3/texts/Genesis.1",
            "/reader-data/library-pins.json",
            "/library-data.js",
            "/static/js/font-cantillation-data/abc.json",
        ] {
            assert!(is_private_path(path), "{path} must be gated");
        }
        assert!(!is_private_path("/reader/"));
        assert!(!is_private_path("/reader/app.js"));
        assert!(is_private_path(PRINT_ROUTE));
    }

    #[tokio::test]
    async fn browser_http_parser_accepts_a_complete_header_block() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let client = TcpStream::connect(address).await.unwrap();
        let (mut server, _) = listener.accept().await.unwrap();
        let writer = tokio::spawn(async move {
            let mut client = client;
            client
                .write_all(b"GET / HTTP/1.1\r\nHost: reader.test\r\n\r\n")
                .await
                .unwrap();
        });
        let request = read_request(&mut server).await.unwrap();
        writer.await.unwrap();
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, "/");
        assert!(request.body.is_empty());
    }

    #[test]
    fn browser_cookie_requires_one_canonical_session_bearer() {
        let token = format!("browser-session-{}", "a".repeat(64));
        assert!(valid_session_token(&token));
        assert_eq!(
            session_cookie(&format!("other=x; private_reader_session={token}")),
            Some(token)
        );
        assert!(session_cookie("private_reader_session=bad").is_none());
        assert!(
            session_cookie(&format!(
                "private_reader_session={}; private_reader_session={}",
                format!("browser-session-{}", "a".repeat(64)),
                format!("browser-session-{}", "b".repeat(64))
            ))
            .is_none()
        );
        assert!(valid_hex(&"f".repeat(32), 32));
        assert!(!valid_hex(&"F".repeat(32), 32));
    }

    #[test]
    fn browser_retry_token_binds_both_client_generated_values() {
        let id = "a".repeat(32);
        let secret = "b".repeat(64);
        let first = derived_session_token(&id, &secret);
        assert_eq!(first, derived_session_token(&id, &secret));
        assert!(valid_session_token(&first));
        assert_ne!(first, derived_session_token(&"c".repeat(32), &secret));
        assert_ne!(first, derived_session_token(&id, &"d".repeat(64)));
    }

    #[test]
    fn browser_pdf_route_accepts_json_only() {
        assert!(is_json_content_type(Some("application/json")));
        assert!(is_json_content_type(Some(
            "Application/JSON; charset=utf-8"
        )));
        assert!(!is_json_content_type(Some("text/plain")));
        assert!(!is_json_content_type(None));
    }
}
