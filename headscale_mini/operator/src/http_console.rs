//! Owner identity is verified by Site before dispatch. The owner-only Unix
//! socket is mounted at /private-reader-download by Tailscale Serve.
use super::{
    Archive, Body, CONTENT_SECURITY_POLICY, CONTENT_TYPE, FileIdentity, HeaderValue, Incoming,
    Method, PREFIX, REFERRER_POLICY, Request, Response, StatusCode, full, response,
};
use anyhow::{Result, ensure};
use http_body_util::{BodyExt, Limited};
use hyper::body::Bytes;
use reader_operator::{
    console::{Console, Package, valid_name},
    events::id,
};
use serde::Deserialize;
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use subtle::ConstantTimeEq;

type Reply = Result<Response<Body>, StatusCode>;
pub(super) struct Dashboard {
    api: Console,
    // Serialize mutations, including a mutation whose HTTP request disconnected.
    write: Mutex<()>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    #[serde(default)]
    name: String,
}

fn output(code: StatusCode, mime: &'static str, data: Bytes, head: bool) -> Reply {
    response(code,data.len() as u64).header(CONTENT_TYPE,mime)
        .header("Cache-Control", "no-store")
        .header(CONTENT_SECURITY_POLICY,"default-src 'none'; style-src 'self'; script-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'")
        .header(REFERRER_POLICY,"no-referrer")
        .header("Cross-Origin-Resource-Policy","same-origin")
        .body(full(if head {Bytes::new()}else{data})).map_err(|_|StatusCode::INTERNAL_SERVER_ERROR)
}

fn json(value: serde_json::Value) -> Reply {
    output(
        StatusCode::OK,
        "application/json",
        Bytes::from(value.to_string()),
        false,
    )
}

fn archive(p: Package, serial: &str) -> Result<Archive> {
    let identity = FileIdentity::from(p.file.metadata()?);
    ensure!(identity.size == p.size, "size changed");
    Ok(Archive {
        identity,
        path: p.file,
        etag: HeaderValue::from_str(&format!("\"{}\"", p.sha256))?,
        disposition: HeaderValue::from_str(&format!(
            "attachment; filename=\"Private-Reader-{serial}.apk\""
        ))?,
        content_type: "application/vnd.android.package-archive",
    })
}

fn authenticated_origin(headers: &hyper::HeaderMap, host: &str, token: &str) -> bool {
    let expected = format!("https://{host}");
    let one = |name: &'static str| {
        let mut values = headers.get_all(name).iter();
        let value = values.next()?.to_str().ok()?;
        if values.next().is_some() {
            return None;
        }
        Some(value)
    };
    one("origin") == Some(expected.as_str())
        && one("x-reader-csrf").is_some_and(|s| bool::from(s.as_bytes().ct_eq(token.as_bytes())))
        && one("content-type").is_some_and(|s| {
            s.split(';')
                .next()
                .is_some_and(|m| m.trim().eq_ignore_ascii_case("application/json"))
        })
}

fn valid_browser_id(value: &str) -> bool {
    value.len() == 35
        && value.starts_with("bi-")
        && value.as_bytes()[3..]
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(byte))
        && value.as_bytes()[3..].iter().any(|byte| *byte != b'0')
}

fn browser_route(path: &str) -> Option<(Option<&str>, &str)> {
    if path == "/console/api/browser-invites" {
        return Some((None, "issue"));
    }
    let (id, action) = path
        .strip_prefix("/console/api/browser-invites/")?
        .split_once('/')?;
    (valid_browser_id(id) && matches!(action, "copy" | "retry" | "revoke"))
        .then_some((Some(id), action))
}

impl Dashboard {
    pub fn load(path: &Path) -> Result<Self> {
        Ok(Self {
            api: Console::load(path)?,
            write: Mutex::new(()),
        })
    }

    async fn run<T: Send + 'static>(
        self: Arc<Self>,
        op: impl FnOnce(&Console) -> Result<T> + Send + 'static,
    ) -> Result<T, StatusCode> {
        tokio::task::spawn_blocking(move || {
            let _lock = self.write.try_lock().map_err(|_| StatusCode::CONFLICT)?;
            op(&self.api).map_err(|e| {
                // The admin command wrapper never includes stdout, args or credentials.
                eprintln!("Reader console operation failed ({e})");
                StatusCode::SERVICE_UNAVAILABLE
            })
        })
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    }

    pub async fn respond(self: Arc<Self>, req: Request<Incoming>) -> Reply {
        let method = req.method();
        let head = method == Method::HEAD;
        let uri = req.uri();
        let path = uri.path().strip_prefix(PREFIX).unwrap_or(uri.path());
        if uri.query().is_some() {
            return Err(StatusCode::BAD_REQUEST);
        }
        if method == Method::GET || head {
            let (mime, body): (&str, &'static [u8]) = match path {
                "/console" => {
                    return response(StatusCode::PERMANENT_REDIRECT, 0)
                        .header("location", format!("{PREFIX}/console/"))
                        .body(full(Bytes::new()))
                        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR);
                }
                "/console/" => (
                    "text/html; charset=utf-8",
                    include_bytes!("../static/index.html"),
                ),
                "/console/app.css" => (
                    "text/css; charset=utf-8",
                    include_bytes!("../static/app.css"),
                ),
                "/console/app.js" => (
                    "text/javascript; charset=utf-8",
                    include_bytes!("../static/app.js"),
                ),
                "/console/api/state" if !head => return json(self.run(Console::state).await?),
                _ => {
                    let serial = path
                        .strip_prefix("/console/api/serials/")
                        .and_then(|s| s.strip_suffix("/apk"))
                        .filter(|s| id(s))
                        .ok_or(StatusCode::NOT_FOUND)?
                        .to_owned();
                    let a = self
                        .run(move |api| archive(api.download(&serial, !head)?, &serial))
                        .await
                        .map_err(|_| StatusCode::NOT_FOUND)?;
                    return a.respond(&req, head).await;
                }
            };
            return output(StatusCode::OK, mime, Bytes::from_static(body), head);
        }
        if method != Method::POST {
            return Err(StatusCode::METHOD_NOT_ALLOWED);
        }
        if !authenticated_origin(req.headers(), &self.api.config.host, &self.api.csrf) {
            return Err(StatusCode::FORBIDDEN);
        }
        let browser = browser_route(path);
        let is_browser_route = browser.is_some();
        let (serial, action) = if let Some((id, action)) = browser {
            (id.map(str::to_owned), action.to_owned())
        } else if path == "/console/api/mint" {
            (None, "mint".to_owned())
        } else {
            let (k, a) = path
                .strip_prefix("/console/api/serials/")
                .and_then(|s| s.split_once('/'))
                .filter(|(k, a)| id(k) && matches!(*a, "name" | "revoke" | "copy" | "retry"))
                .ok_or(StatusCode::NOT_FOUND)?;
            (Some(k.to_owned()), a.to_owned())
        };
        let body = tokio::time::timeout(
            Duration::from_secs(5),
            Limited::new(req.into_body(), 1024).collect(),
        )
        .await
        .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?
        .to_bytes();
        let input: Input = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
        if !valid_name(&input.name)
            || (is_browser_route && !input.name.is_empty())
            || (!is_browser_route
                && !matches!(action.as_str(), "name" | "mint")
                && !input.name.is_empty())
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        match self
            .run(move |api| {
                if is_browser_route {
                    api.change_browser(serial.as_deref(), &action)
                } else {
                    api.change(serial.as_deref(), &action, &input.name)
                }
            })
            .await
        {
            Ok(data) => json(data),
            Err(code) => output(
                code,
                "application/json",
                Bytes::from_static(if code == StatusCode::CONFLICT {
                    br#"{"error":"Another change is in progress. Refresh in a moment."}"#
                } else {
                    br#"{"error":"The operation could not be confirmed. Refresh to check the latest status."}"#
                }),
                false,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn browser_writes_require_matching_origin_and_csrf() {
        let mut h = hyper::HeaderMap::new();
        h.insert("origin", "https://mine.example".parse().unwrap());
        h.insert(CONTENT_TYPE, "application/json".parse().unwrap());
        assert!(!authenticated_origin(&h, "mine.example", "nonce"));
        h.insert("x-reader-csrf", "nonce".parse().unwrap());
        assert!(authenticated_origin(&h, "mine.example", "nonce"));
        assert!(!authenticated_origin(&h, "other.example", "nonce"));
        assert!(!authenticated_origin(&h, "mine.example", "wrong"));
        h.append("origin", "https://mine.example".parse().unwrap());
        assert!(!authenticated_origin(&h, "mine.example", "nonce"));
    }

    #[test]
    fn browser_routes_accept_only_private_console_actions() {
        let id = "bi-00112233445566778899AABBCCDDEEFF";
        assert_eq!(
            browser_route("/console/api/browser-invites"),
            Some((None, "issue"))
        );
        assert_eq!(
            browser_route(&format!("/console/api/browser-invites/{id}/copy")),
            Some((Some(id), "copy"))
        );
        assert!(browser_route("/console/api/browser-invites/bi-bad/copy").is_none());
        assert!(browser_route(&format!("/console/api/browser-invites/{id}/delete")).is_none());
        assert!(browser_route(&format!("/console/api/browser-invites/{id}/copy/extra")).is_none());
    }
}
