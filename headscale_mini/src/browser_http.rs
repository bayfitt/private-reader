//! Same-origin HTTP for the private Reader PWA. Tailscale Serve terminates
//! HTTPS on Debian and forwards only to this guest's isolated TAP address.
//! Browser access is checked here before any private snapshot object is read.

use crate::state;
use anyhow::{ensure, Context, Result};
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
pub(crate) const DEFAULT_COOKIE_NAME: &str = "private_reader_session";
const SAME_ORIGIN_HEADER: &str = "x-private-reader-request";
const SAME_ORIGIN_VALUE: &str = "same-origin";
const MAX_HEADER_BYTES: usize = 8 * 1024;
const MAX_BODY_BYTES: usize = 20 * 1024;
const MAX_SESSION_BODY_BYTES: usize = 4 * 1024;
const MAX_CONNECTIONS: usize = 32;
const READ_TIMEOUT: Duration = Duration::from_secs(8);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const BROWSER_SESSION_LIFETIME: u64 = 30 * 24 * 60 * 60;
pub const HTTP_PORT: u16 = 8081;

pub(crate) fn parse_startup_args(
    args: impl IntoIterator<Item = String>,
) -> Result<(String, String)> {
    let mut args = args.into_iter();
    let pin = args
        .next()
        .context("manifest SHA-256 argument is required")?;
    ensure!(
        pin.len() == 64 && pin.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "expected one 64-character snapshot manifest SHA-256"
    );
    let cookie_name = match args.next() {
        None => DEFAULT_COOKIE_NAME.to_owned(),
        Some(option) if option == "--session-cookie-name" => args
            .next()
            .context("--session-cookie-name requires a cookie name")?,
        Some(option) => option
            .strip_prefix("--session-cookie-name=")
            .map(str::to_owned)
            .context("unexpected Reader backend argument")?,
    };
    ensure!(
        args.next().is_none(),
        "unexpected trailing Reader backend argument"
    );
    ensure!(
        valid_cookie_name(&cookie_name),
        "session cookie name is not a valid HTTP cookie token"
    );
    Ok((pin.to_ascii_lowercase(), cookie_name))
}

fn valid_cookie_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

pub(crate) trait RegistryAccess: Send + Sync + 'static {
    fn registry(&self) -> &Mutex<state::Registry>;
}

#[derive(Debug)]
struct Request {
    method: String,
    target: String,
    content_type: Option<String>,
    cookie: Option<String>,
    origin: Option<String>,
    sec_fetch_site: Option<String>,
    same_origin_marker: Option<String>,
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
    cookie_name: &str,
) -> Result<()> {
    ensure!(
        valid_cookie_name(cookie_name),
        "session cookie name is not a valid HTTP cookie token"
    );
    let cookie_name: Arc<str> = Arc::from(cookie_name);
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
        let cookie_name = cookie_name.clone();
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(error) =
                handle_connection(stream, app, db, render_permits, cookie_name).await
            {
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
    cookie_name: Arc<str>,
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
            "GET" => {
                session_status(
                    &mut stream,
                    &controller,
                    request.cookie.as_deref(),
                    &cookie_name,
                )
                .await
            }
            "POST" => handle_session_post(&mut stream, controller, request, &cookie_name).await,
            _ => method_not_allowed(&mut stream, "GET, POST").await,
        };
    }
    if request.target == LOGOUT_ROUTE {
        return handle_logout_post(&mut stream, controller, request, &cookie_name).await;
    }
    if request.target == PRINT_ROUTE {
        if request.method != "POST" {
            return method_not_allowed(&mut stream, "POST").await;
        }
        if !is_json_content_type(request.content_type.as_deref()) {
            return write_response(&mut stream, 415, "text/plain", b"", "").await;
        }
        match session_status_code(&controller, request.cookie.as_deref(), &cookie_name).await {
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
        match session_status_code(&controller, request.cookie.as_deref(), &cookie_name).await {
            Err(_) => return write_response(&mut stream, 503, "text/plain", b"", "").await,
            Ok(204) => return serve_snapshot(&mut stream, snapshot, &request.target).await,
            Ok(401) => return write_response(&mut stream, 401, "text/plain", b"", "").await,
            Ok(403) => return write_response(&mut stream, 403, "text/plain", b"", "").await,
            Ok(_) => unreachable!("session gate only returns 204, 401, or 403"),
        }
    }
    write_response(&mut stream, 404, "text/plain", b"", "").await
}

async fn handle_session_post<App: RegistryAccess>(
    stream: &mut TcpStream,
    controller: Arc<App>,
    request: Request,
    cookie_name: &str,
) -> Result<()> {
    if !has_same_origin_browser_provenance(&request) {
        return write_response(stream, 403, "text/plain", b"", "").await;
    }
    redeem_session(stream, controller, request, cookie_name).await
}

async fn handle_logout_post<App: RegistryAccess>(
    stream: &mut TcpStream,
    controller: Arc<App>,
    request: Request,
    cookie_name: &str,
) -> Result<()> {
    if request.method != "POST" {
        return method_not_allowed(stream, "POST").await;
    }
    if !has_same_origin_browser_provenance(&request) {
        return write_response(stream, 403, "text/plain", b"", "").await;
    }
    if request.body.len() > MAX_SESSION_BODY_BYTES {
        return write_response(stream, 413, "text/plain", b"", "").await;
    }
    if !is_json_content_type(request.content_type.as_deref()) {
        return write_response(stream, 415, "text/plain", b"", "").await;
    }
    if !is_empty_json_object(&request.body) {
        return write_response(stream, 400, "text/plain", b"", "").await;
    }
    logout(stream, controller, request.cookie.as_deref(), cookie_name).await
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
    cookie_name: &str,
) -> Result<()> {
    let code = match session_status_code(controller, cookie, cookie_name).await {
        Ok(code) => code,
        Err(_) => 503,
    };
    write_response(stream, code, "text/plain", b"", "").await
}

async fn session_status_code<App: RegistryAccess>(
    controller: &Arc<App>,
    cookie: Option<&str>,
    cookie_name: &str,
) -> Result<u16> {
    let Some(token) = cookie.and_then(|value| session_cookie(value, cookie_name)) else {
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
    cookie_name: &str,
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
                "Set-Cookie: {cookie_name}={session_token}; Path=/; Max-Age={max_age}; Secure; HttpOnly; SameSite=Strict\r\n"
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

/// State-changing browser routes require request provenance that ordinary
/// cross-origin forms cannot supply. The Origin must be an HTTPS origin and
/// the custom header forces browsers to perform a CORS preflight for a
/// cross-origin fetch. This guest deliberately enables no CORS policy. When
/// Fetch Metadata is available, only an exact same-origin request is accepted;
/// `same-site` is insufficient for sibling tailnet devices.
fn has_same_origin_browser_provenance(request: &Request) -> bool {
    request.origin.as_deref().is_some_and(is_https_origin)
        && request.same_origin_marker.as_deref() == Some(SAME_ORIGIN_VALUE)
        && request
            .sec_fetch_site
            .as_deref()
            .is_none_or(|site| site == "same-origin")
}

fn is_https_origin(value: &str) -> bool {
    let Some(authority) = value.strip_prefix("https://") else {
        return false;
    };
    if authority.is_empty()
        || authority
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        || authority.contains(['/', '\\', '?', '#', '@'])
    {
        return false;
    }

    let valid_port = |port: &str| {
        !port.is_empty()
            && port.bytes().all(|byte| byte.is_ascii_digit())
            && port.parse::<u16>().is_ok()
    };
    if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((address, suffix)) = bracketed.split_once(']') else {
            return false;
        };
        if address.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        return suffix.is_empty() || suffix.strip_prefix(':').is_some_and(valid_port);
    }

    let (host, port) = match authority.split_once(':') {
        Some((host, port)) if !port.contains(':') => (host, Some(port)),
        Some(_) => return false,
        None => (authority, None),
    };
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    let valid_ip = host.parse::<std::net::Ipv4Addr>().is_ok();
    let valid_dns = host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    });
    (valid_ip || valid_dns) && port.is_none_or(valid_port)
}

fn is_empty_json_object(body: &[u8]) -> bool {
    matches!(serde_json::from_slice::<serde_json::Value>(body), Ok(serde_json::Value::Object(map)) if map.is_empty())
}

async fn logout<App: RegistryAccess>(
    stream: &mut TcpStream,
    controller: Arc<App>,
    cookie: Option<&str>,
    cookie_name: &str,
) -> Result<()> {
    if let Some(token) = cookie.and_then(|value| session_cookie(value, cookie_name)) {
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
            "Set-Cookie: {cookie_name}=; Path=/; Max-Age=0; Secure; HttpOnly; SameSite=Strict\r\n"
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
    let mut origin = None;
    let mut sec_fetch_site = None;
    let mut same_origin_marker = None;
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
        } else if name.eq_ignore_ascii_case("origin") {
            ensure!(origin.is_none(), "duplicate Origin header");
            origin = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case("sec-fetch-site") {
            ensure!(sec_fetch_site.is_none(), "duplicate Sec-Fetch-Site header");
            sec_fetch_site = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case(SAME_ORIGIN_HEADER) {
            ensure!(
                same_origin_marker.is_none(),
                "duplicate same-origin request header"
            );
            same_origin_marker = Some(value.to_owned());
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
        origin,
        sec_fetch_site,
        same_origin_marker,
        body,
    })
}

fn session_cookie(cookie_header: &str, cookie_name: &str) -> Option<String> {
    let mut found = None;
    for part in cookie_header.split(';') {
        let (name, value) = part.trim().split_once('=')?;
        if name == cookie_name {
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
        derived_session_token, handle_logout_post, handle_session_post,
        has_same_origin_browser_provenance, is_empty_json_object, is_json_content_type,
        is_private_path, parse_startup_args, read_request, session_cookie, session_status_code,
        valid_cookie_name, valid_hex, valid_session_token, RegistryAccess, Request, PRINT_ROUTE,
    };
    use crate::state;
    use std::{
        os::unix::fs::PermissionsExt,
        path::PathBuf,
        sync::{Arc, Mutex},
        time::{SystemTime, UNIX_EPOCH},
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    struct TestApp(Mutex<state::Registry>);

    impl RegistryAccess for TestApp {
        fn registry(&self) -> &Mutex<state::Registry> {
            &self.0
        }
    }

    fn test_registry() -> (Arc<TestApp>, PathBuf) {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "reader-hermit-browser-http-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let registry = state::Registry::open(&path, true).unwrap();
        (Arc::new(TestApp(Mutex::new(registry))), path)
    }

    async fn invoke_session_post(app: Arc<TestApp>, request: Request) -> String {
        invoke_session_post_with_cookie_name(app, request, super::DEFAULT_COOKIE_NAME).await
    }

    async fn invoke_session_post_with_cookie_name(
        app: Arc<TestApp>,
        request: Request,
        cookie_name: &str,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut server, _) = listener.accept().await.unwrap();
        handle_session_post(&mut server, app, request, cookie_name)
            .await
            .unwrap();
        let mut response = Vec::new();
        let mut client = client;
        client.read_to_end(&mut response).await.unwrap();
        String::from_utf8(response).unwrap()
    }

    async fn invoke_logout_post(app: Arc<TestApp>, request: Request) -> String {
        invoke_logout_post_with_cookie_name(app, request, super::DEFAULT_COOKIE_NAME).await
    }

    async fn invoke_logout_post_with_cookie_name(
        app: Arc<TestApp>,
        request: Request,
        cookie_name: &str,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut server, _) = listener.accept().await.unwrap();
        handle_logout_post(&mut server, app, request, cookie_name)
            .await
            .unwrap();
        let mut response = Vec::new();
        let mut client = client;
        client.read_to_end(&mut response).await.unwrap();
        String::from_utf8(response).unwrap()
    }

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

    #[tokio::test]
    async fn browser_http_parser_rejects_duplicate_security_headers() {
        for duplicate in [
            "Origin: https://reader.tailnet.ts.net\r\nOrigin: https://other.tailnet.ts.net\r\n",
            "Sec-Fetch-Site: same-origin\r\nSec-Fetch-Site: same-site\r\n",
            "X-Private-Reader-Request: same-origin\r\nX-Private-Reader-Request: same-origin\r\n",
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let client = TcpStream::connect(address).await.unwrap();
            let (mut server, _) = listener.accept().await.unwrap();
            let writer = tokio::spawn(async move {
                let mut client = client;
                let request = format!("POST / HTTP/1.1\r\nHost: reader.test\r\n{duplicate}\r\n");
                client.write_all(request.as_bytes()).await.unwrap();
            });
            assert!(read_request(&mut server).await.is_err());
            writer.await.unwrap();
        }
    }

    #[test]
    fn browser_cookie_requires_one_canonical_session_bearer() {
        let token = format!("browser-session-{}", "a".repeat(64));
        assert!(valid_session_token(&token));
        assert_eq!(
            session_cookie(
                &format!("other=x; private_reader_session={token}"),
                super::DEFAULT_COOKIE_NAME
            ),
            Some(token)
        );
        assert!(session_cookie("private_reader_session=bad", super::DEFAULT_COOKIE_NAME).is_none());
        assert!(session_cookie(
            &format!(
                "private_reader_session={}; private_reader_session={}",
                format!("browser-session-{}", "a".repeat(64)),
                format!("browser-session-{}", "b".repeat(64))
            ),
            super::DEFAULT_COOKIE_NAME
        )
        .is_none());
        assert!(valid_hex(&"f".repeat(32), 32));
        assert!(!valid_hex(&"F".repeat(32), 32));
    }

    #[test]
    fn browser_cookie_names_keep_parallel_origins_independent() {
        let v19 = format!("browser-session-{}", "a".repeat(64));
        let v20 = format!("browser-session-{}", "b".repeat(64));
        let header = format!(
            "{}={v19}; private_reader_session_v20={v20}",
            super::DEFAULT_COOKIE_NAME
        );
        assert_eq!(
            session_cookie(&header, super::DEFAULT_COOKIE_NAME),
            Some(v19)
        );
        assert_eq!(
            session_cookie(&header, "private_reader_session_v20"),
            Some(v20)
        );
    }

    #[test]
    fn startup_cookie_name_is_optional_validated_and_explicit() {
        let pin = "A".repeat(64);
        assert_eq!(
            parse_startup_args([pin.clone()]).unwrap(),
            ("a".repeat(64), super::DEFAULT_COOKIE_NAME.to_owned())
        );
        assert_eq!(
            parse_startup_args([
                pin.clone(),
                "--session-cookie-name".to_owned(),
                "private_reader_session_v20".to_owned()
            ])
            .unwrap(),
            ("a".repeat(64), "private_reader_session_v20".to_owned())
        );
        assert_eq!(
            parse_startup_args([
                pin.clone(),
                "--session-cookie-name=reader_canary".to_owned()
            ])
            .unwrap(),
            ("a".repeat(64), "reader_canary".to_owned())
        );
        for arguments in [
            vec![pin.clone(), "--session-cookie-name".to_owned()],
            vec![
                pin.clone(),
                "--session-cookie-name".to_owned(),
                "bad; Secure".to_owned(),
            ],
            vec![pin.clone(), "--unknown".to_owned()],
            vec![pin.clone(), "unexpected".to_owned(), "extra".to_owned()],
            vec!["not-a-manifest-pin".to_owned()],
        ] {
            assert!(parse_startup_args(arguments).is_err());
        }
        assert!(valid_cookie_name("private_reader_session_v20"));
        assert!(!valid_cookie_name("reader; Path=/"));
        assert!(!valid_cookie_name("reader\r\nSet-Cookie: injected"));
        assert!(!valid_cookie_name(&"a".repeat(129)));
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

    fn request_with_provenance(
        origin: Option<&str>,
        marker: Option<&str>,
        site: Option<&str>,
    ) -> Request {
        Request {
            method: "POST".to_owned(),
            target: "/api/private-reader/web/session/logout".to_owned(),
            content_type: Some("application/json".to_owned()),
            cookie: None,
            origin: origin.map(str::to_owned),
            sec_fetch_site: site.map(str::to_owned),
            same_origin_marker: marker.map(str::to_owned),
            body: b"{}".to_vec(),
        }
    }

    fn session_exchange_request(invitation: &str, origin: &str, site: &str) -> Request {
        let session_id = "a".repeat(32);
        let session_secret = "b".repeat(64);
        Request {
            method: "POST".to_owned(),
            target: "/api/private-reader/web/session".to_owned(),
            content_type: Some("application/json".to_owned()),
            cookie: None,
            origin: Some(origin.to_owned()),
            sec_fetch_site: Some(site.to_owned()),
            same_origin_marker: Some("same-origin".to_owned()),
            body: serde_json::to_vec(&serde_json::json!({
                "invitation": invitation,
                "session_id": session_id,
                "session_secret": session_secret
            }))
            .unwrap(),
        }
    }

    #[test]
    fn browser_logout_guard_rejects_sibling_same_site_origin() {
        let sibling = request_with_provenance(
            Some("https://other-device.tailnet.ts.net"),
            Some("same-origin"),
            Some("same-site"),
        );
        assert!(!has_same_origin_browser_provenance(&sibling));
    }

    #[test]
    fn browser_state_change_guard_rejects_missing_or_malformed_provenance() {
        for request in [
            request_with_provenance(None, Some("same-origin"), Some("same-origin")),
            request_with_provenance(Some("null"), Some("same-origin"), Some("same-origin")),
            request_with_provenance(
                Some("http://reader.tailnet.ts.net"),
                Some("same-origin"),
                Some("same-origin"),
            ),
            request_with_provenance(
                Some("https://reader.tailnet.ts.net/path"),
                Some("same-origin"),
                Some("same-origin"),
            ),
            request_with_provenance(
                Some("https://reader.tailnet.ts.net"),
                None,
                Some("same-origin"),
            ),
            request_with_provenance(
                Some("https://reader.tailnet.ts.net"),
                Some("wrong"),
                Some("same-origin"),
            ),
            request_with_provenance(
                Some("https://reader.tailnet.ts.net"),
                Some("same-origin"),
                Some("cross-site"),
            ),
            request_with_provenance(
                Some("https://reader.tailnet.ts.net"),
                Some("same-origin"),
                Some("none"),
            ),
            request_with_provenance(
                Some("https://reader.tailnet.ts.net"),
                Some("same-origin"),
                Some("invalid"),
            ),
        ] {
            assert!(!has_same_origin_browser_provenance(&request));
        }
        assert!(!is_empty_json_object(b"not-json"));
        assert!(!is_empty_json_object(b"{\"other\":true}"));
        assert!(is_empty_json_object(b"{}"));
    }

    #[test]
    fn browser_logout_guard_accepts_same_origin_https_request() {
        let legitimate = request_with_provenance(
            Some("https://reader.tailnet.ts.net"),
            Some("same-origin"),
            Some("same-origin"),
        );
        assert!(has_same_origin_browser_provenance(&legitimate));
        assert!(is_empty_json_object(&legitimate.body));
        let without_fetch_metadata = request_with_provenance(
            Some("https://reader.tailnet.ts.net"),
            Some("same-origin"),
            None,
        );
        assert!(has_same_origin_browser_provenance(&without_fetch_metadata));
    }

    #[tokio::test]
    async fn browser_session_exchange_rejects_sibling_and_preserves_invite() {
        let (app, path) = test_registry();
        let invitation = app
            .registry()
            .lock()
            .unwrap()
            .issue_browser_invite(600)
            .unwrap();
        let denied = invoke_session_post(
            app.clone(),
            session_exchange_request(
                &invitation.token,
                "https://other-device.tailnet.ts.net",
                "same-site",
            ),
        )
        .await;
        assert!(denied.starts_with("HTTP/1.1 403"), "{denied}");

        let accepted = invoke_session_post(
            app.clone(),
            session_exchange_request(
                &invitation.token,
                "https://reader.tailnet.ts.net",
                "same-origin",
            ),
        )
        .await;
        assert!(accepted.starts_with("HTTP/1.1 204"), "{accepted}");
        let token = derived_session_token(&"a".repeat(32), &"b".repeat(64));
        let cookie = format!("{}={token}", super::DEFAULT_COOKIE_NAME);
        assert_eq!(
            session_status_code(&app, Some(&cookie), super::DEFAULT_COOKIE_NAME)
                .await
                .unwrap(),
            204
        );
        drop(app);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn browser_canary_cookie_does_not_replace_default_session_cookie() {
        let (app, path) = test_registry();
        let invitation = app
            .registry()
            .lock()
            .unwrap()
            .issue_browser_invite(600)
            .unwrap();
        let response = invoke_session_post_with_cookie_name(
            app.clone(),
            session_exchange_request(
                &invitation.token,
                "https://reader-canary.tailnet.ts.net",
                "same-origin",
            ),
            "private_reader_session_v20",
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 204"), "{response}");
        assert!(response.contains("Set-Cookie: private_reader_session_v20=browser-session-"));
        assert!(response.contains("; Path=/;"));
        assert!(response.contains("; Secure; HttpOnly; SameSite=Strict"));

        let canary_token = derived_session_token(&"a".repeat(32), &"b".repeat(64));
        let old_cookie = format!(
            "{}=browser-session-{}; private_reader_session_v20={canary_token}",
            super::DEFAULT_COOKIE_NAME,
            "f".repeat(64)
        );
        assert_eq!(
            session_status_code(&app, Some(&old_cookie), super::DEFAULT_COOKIE_NAME)
                .await
                .unwrap(),
            401
        );
        assert_eq!(
            session_status_code(&app, Some(&old_cookie), "private_reader_session_v20")
                .await
                .unwrap(),
            204
        );

        let mut logout = request_with_provenance(
            Some("https://reader-canary.tailnet.ts.net"),
            Some("same-origin"),
            Some("same-origin"),
        );
        logout.cookie = Some(old_cookie.clone());
        let logged_out =
            invoke_logout_post_with_cookie_name(app.clone(), logout, "private_reader_session_v20")
                .await;
        assert!(logged_out.starts_with("HTTP/1.1 204"), "{logged_out}");
        assert!(logged_out.contains("Set-Cookie: private_reader_session_v20=;"));
        assert_eq!(
            session_status_code(&app, Some(&old_cookie), "private_reader_session_v20")
                .await
                .unwrap(),
            403
        );
        drop(app);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn browser_logout_rejects_sibling_without_revoking_then_accepts_same_origin() {
        let (app, path) = test_registry();
        let invitation = app
            .registry()
            .lock()
            .unwrap()
            .issue_browser_invite(600)
            .unwrap();
        let token = derived_session_token(&"c".repeat(32), &"d".repeat(64));
        app.registry()
            .lock()
            .unwrap()
            .redeem_browser_invite(&invitation.token, &token, 600)
            .unwrap();
        let cookie = format!("{}={token}", super::DEFAULT_COOKIE_NAME);

        let mut sibling = request_with_provenance(
            Some("https://other-device.tailnet.ts.net"),
            Some("same-origin"),
            Some("same-site"),
        );
        sibling.cookie = Some(cookie.clone());
        let denied = invoke_logout_post(app.clone(), sibling).await;
        assert!(denied.starts_with("HTTP/1.1 403"), "{denied}");
        assert_eq!(
            session_status_code(&app, Some(&cookie), super::DEFAULT_COOKIE_NAME)
                .await
                .unwrap(),
            204
        );

        let mut same_origin = request_with_provenance(
            Some("https://reader.tailnet.ts.net"),
            Some("same-origin"),
            Some("same-origin"),
        );
        same_origin.cookie = Some(cookie.clone());
        let accepted = invoke_logout_post(app.clone(), same_origin).await;
        assert!(accepted.starts_with("HTTP/1.1 204"), "{accepted}");
        assert_eq!(
            session_status_code(&app, Some(&cookie), super::DEFAULT_COOKIE_NAME)
                .await
                .unwrap(),
            403
        );
        drop(app);
        std::fs::remove_dir_all(path).unwrap();
    }
}
