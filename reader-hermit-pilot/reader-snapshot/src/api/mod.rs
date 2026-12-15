//! Read routes from the MIT-licensed Private Reader transport.
//!
//! Edition selection and response encoding follow the released reader.
//! The guest handles the same records through a read-only snapshot.

mod editions;
mod proofs;
mod route;

use crate::Snapshot;
use anyhow::{ensure, Result};
use flate2::read::GzDecoder;
use serde_json::Value;
use std::io::Read;

use route::{resource, Resource};

const MAX_BODY: usize = 12_000_000;

pub struct Response {
    pub code: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl Response {
    pub(crate) fn empty(code: u16) -> Self {
        Self {
            code,
            content_type: "text/plain",
            body: Vec::new(),
        }
    }

    fn json(value: Value) -> Result<Self> {
        let body = serde_json::to_vec(&value)?;
        if body.len() > MAX_BODY {
            return Ok(Self::empty(503));
        }
        Ok(Self {
            code: 200,
            content_type: "application/json",
            body,
        })
    }
}

pub fn read(db: &Snapshot, target: &str) -> Result<Response> {
    let Some(resource) = resource(target) else {
        return Ok(Response::empty(404));
    };
    match resource {
        Resource::Object(path) => object(db, path),
        Resource::Text(reference, query) => editions::text(db, &reference, query),
        Resource::Related(reference) => editions::related(db, &reference),
        Resource::Proofs(query) => proofs::read(db, query),
    }
}

fn object(db: &Snapshot, path: &str) -> Result<Response> {
    let Some((size, gzip)) = db.object(path)? else {
        return Ok(Response::empty(404));
    };
    let body = inflate(&gzip, size.min(MAX_BODY))?;
    ensure!(body.len() == size, "snapshot object length differs");
    let content_type = if path == "/library-data.js" {
        "application/javascript"
    } else {
        "application/json"
    };
    Ok(Response {
        code: 200,
        content_type,
        body,
    })
}

fn inflate(payload: &[u8], limit: usize) -> Result<Vec<u8>> {
    let mut raw = Vec::new();
    GzDecoder::new(payload)
        .take((limit + 1) as u64)
        .read_to_end(&mut raw)?;
    ensure!(raw.len() <= limit, "snapshot entry exceeds its limit");
    Ok(raw)
}

fn arguments(query: &str) -> Option<Vec<(String, String)>> {
    let fields: Vec<_> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    (fields.len() <= 13
        && !fields
            .iter()
            .any(|(key, value)| key.chars().chain(value.chars()).any(char::is_control)))
    .then_some(fields)
}
