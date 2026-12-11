use crate::{Reply, MAX_PATH};
use anyhow::{bail, ensure, Context, Result};
use percent_encoding::percent_decode_str;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};

const MAX_HEADERS: usize = MAX_PATH + 2048;
const MAX_BODY: usize = 256;

pub struct Request<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub body: &'a [u8],
}

fn head(bytes: &[u8]) -> Result<(&str, &str, usize, usize)> {
    let mut headers = [httparse::EMPTY_HEADER; 24];
    let mut request = httparse::Request::new(&mut headers);
    let offset = match request.parse(bytes)? {
        httparse::Status::Complete(offset) => offset,
        httparse::Status::Partial => bail!("incomplete request"),
    };
    ensure!(offset <= MAX_HEADERS, "request header is too large");
    let method = request.method.context("missing method")?;
    let path = request.path.context("missing path")?;
    ensure!(
        path.starts_with('/')
            && path.len() <= MAX_PATH
            && path.bytes().all(|b| b.is_ascii_graphic())
            && !path.contains(['#', '\\']),
        "invalid reader path"
    );
    let mut length = None;
    for field in request.headers {
        if field.name.eq_ignore_ascii_case("transfer-encoding") {
            bail!("unsupported request framing");
        }
        if field.name.eq_ignore_ascii_case("content-length") {
            ensure!(length.is_none(), "multiple content lengths");
            let value = std::str::from_utf8(field.value)?;
            ensure!(
                !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()),
                "invalid content length"
            );
            length = Some(value.parse::<usize>()?);
        }
    }
    let length = length.unwrap_or(0);
    ensure!(length <= MAX_BODY, "request body is too large");
    Ok((method, path, offset, length))
}

pub fn parse(bytes: &[u8]) -> Result<Request<'_>> {
    let (method, path, offset, size) = head(bytes)?;
    let body = &bytes[offset..];
    ensure!(body.len() == size, "invalid request body size");
    Ok(Request { method, path, body })
}

/// One request per local socket. The header and body limits apply before dialing the server.
pub async fn read_request(stream: impl AsyncRead + Unpin) -> Result<Vec<u8>> {
    let mut reader = BufReader::new(stream);
    let mut frame = Vec::new();
    loop {
        let limit = MAX_HEADERS
            .checked_sub(frame.len())
            .context("request header is too large")?;
        let n = (&mut reader)
            .take(limit as u64)
            .read_until(b'\n', &mut frame)
            .await?;
        ensure!(
            n > 0 && frame.ends_with(b"\r\n"),
            "invalid request line or header"
        );
        if frame.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let (_, _, header, body) = head(&frame)?;
    ensure!(header == frame.len(), "unexpected request bytes");
    frame.resize(header + body, 0);
    reader.read_exact(&mut frame[header..]).await?;
    Ok(frame)
}

pub fn response(reply: Reply<'_>) -> Vec<u8> {
    let reason = match reply.code {
        200 => "OK",
        400 => "Bad request",
        403 => "Reader approval required",
        404 => "Not found",
        405 => "Method not allowed",
        429 => "Too many requests",
        _ => "Reader unavailable",
    };
    let content_type = if reply
        .content_type
        .bytes()
        .all(|b| b.is_ascii_graphic() || b == b' ')
    {
        reply.content_type
    } else {
        "application/octet-stream"
    };
    let mut bytes = format!(
        "HTTP/1.0 {} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reply.code, reply.body.len(),
    ).into_bytes();
    bytes.extend_from_slice(reply.body);
    bytes
}

pub fn empty(code: u16) -> Vec<u8> {
    response(Reply {
        code,
        content_type: "text/plain",
        body: b"",
    })
}

fn object(path: &str, prefix: &str, digits: usize) -> bool {
    path.strip_prefix(prefix)
        .and_then(|tail| tail.strip_suffix(".json"))
        .is_some_and(|key| {
            key.len() == digits
                && key
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

#[derive(Debug, PartialEq, Eq)]
pub enum Resource<'a> {
    Object(&'a str),
    Text(std::borrow::Cow<'a, str>, &'a str),
    Related(std::borrow::Cow<'a, str>),
    Proofs(&'a str),
}

/// Map the application protocol's targets to a closed set of read operations.
pub fn resource(target: &str) -> Option<Resource<'_>> {
    if target.len() > MAX_PATH
        || !target.bytes().all(|b| b.is_ascii_graphic())
        || target.contains(['#', '\\'])
    {
        return None;
    }
    let (route, query) = target
        .split_once('?')
        .map_or((target, None), |(p, q)| (p, Some(q)));
    if query.is_none()
        && (route == "/api/catalog.json"
            || object(route, "/api/catalog/", 32)
            || object(route, "/api/passages/", 32)
            || route == "/library-data.js"
            || object(route, "/static/js/font-cantillation-data/", 64))
    {
        return Some(Resource::Object(route));
    }
    if route == "/api/private-reader/word-pairs" {
        return query.map(Resource::Proofs);
    }
    let (reference, text) = if let Some(encoded) = route.strip_prefix("/api/v3/texts/") {
        (encoded, true)
    } else {
        (route.strip_prefix("/api/related/")?, false)
    };
    let decoded = percent_decode_str(reference).decode_utf8().ok()?;
    if reference.len() > 1600
        || decoded.is_empty()
        || matches!(decoded.as_ref(), "." | "..")
        || decoded.contains(['/', '\\', '?', '#'])
        || decoded.chars().any(char::is_control)
    {
        return None;
    }
    if text {
        Some(Resource::Text(decoded, query.unwrap_or("")))
    } else {
        query.is_none().then_some(Resource::Related(decoded))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_only_reader_operations() {
        assert_eq!(
            resource("/api/catalog.json"),
            Some(Resource::Object("/api/catalog.json"))
        );
        assert!(matches!(
            resource("/api/catalog/3b0df749882245243180616298949bbf.json"),
            Some(Resource::Object(_))
        ));
        assert_eq!(
            resource("/api/v3/texts/Genesis%201%3A1?version=english"),
            Some(Resource::Text("Genesis 1:1".into(), "version=english"))
        );
        assert_eq!(
            resource("/api/private-reader/word-pairs?book=Genesis"),
            Some(Resource::Proofs("book=Genesis"))
        );
        for path in [
            "/",
            "/health",
            "/api/v3/texts/%2E%2E",
            "/api/related/%2Fadmin",
            "/api/catalog.json?data=anything",
            "/admin",
            "/api/v3/texts/Foo%0aBar",
        ] {
            assert_eq!(resource(path), None, "{path}");
        }
    }

    #[test]
    fn rejects_ambiguous_framing() {
        assert!(parse(b"GET /api/catalog.json HTTP/1.0\r\nContent-Length: 0\r\n\r\n").is_ok());
        assert!(
            parse(b"GET /api/catalog.json HTTP/1.0\r\nContent-Length: 0\r\n\r\nextra").is_err()
        );
        assert!(parse(
            b"GET /api/catalog.json HTTP/1.0\r\nContent-Length: 0\r\nContent-Length: 0\r\n\r\n"
        )
        .is_err());
    }
}
