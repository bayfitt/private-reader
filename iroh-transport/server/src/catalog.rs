use anyhow::{ensure, Context, Result};
use flate2::read::GzDecoder;
use reader_shared::http::{resource, Resource};
use reader_shared::MAX_BODY;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use std::io::Read;
use std::path::Path;
use url::Url;

use crate::{editions, proofs};

pub struct Response {
    pub code: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl Response {
    pub fn empty(code: u16) -> Self {
        Self {
            code,
            content_type: "text/plain",
            body: Vec::new(),
        }
    }

    pub fn json(value: Value) -> Result<Self> {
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

#[derive(Debug, Clone)]
pub struct Database {
    uri: Url,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        let mut uri = Url::from_file_path(path.canonicalize()?)
            .ok()
            .context("invalid database path")?;
        uri.set_query(Some("immutable=1"));
        let db = Self { uri };
        let conn = db.connect()?;
        ensure!(
            conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))? == 1,
            "unsupported reader database"
        );
        ensure!(
            conn.query_row(
                "SELECT count(*) FROM objects WHERE path='/api/catalog.json'",
                [],
                |row| row.get::<_, i64>(0)
            )? == 1,
            "missing reader catalog"
        );
        Ok(db)
    }

    fn connect(&self) -> Result<Connection> {
        let conn = Connection::open_with_flags(
            self.uri.as_str(),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )?;
        conn.execute_batch(
            "PRAGMA query_only=ON; PRAGMA temp_store=MEMORY; PRAGMA mmap_size=536870912;",
        )?;
        Ok(conn)
    }

    pub fn read(&self, target: &str) -> Result<Response> {
        let Some(resource) = resource(target) else {
            return Ok(Response::empty(404));
        };
        let db = self.connect()?;
        match resource {
            Resource::Object(path) => object(&db, path),
            Resource::Text(reference, query) => editions::text(&db, &reference, query),
            Resource::Related(reference) => editions::related(&db, &reference),
            Resource::Proofs(query) => proofs::read(&db, query),
        }
    }
}

fn object(db: &Connection, path: &str) -> Result<Response> {
    let data = db
        .query_row(
            "SELECT bytes,gzip FROM objects WHERE path=?1",
            [path],
            |row| Ok((row.get::<_, usize>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )
        .optional()?;
    let Some((size, gzip)) = data else {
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

pub fn inflate(payload: &[u8], limit: usize) -> Result<Vec<u8>> {
    let mut raw = Vec::new();
    GzDecoder::new(payload)
        .take((limit + 1) as u64)
        .read_to_end(&mut raw)?;
    ensure!(raw.len() <= limit, "snapshot entry exceeds its limit");
    Ok(raw)
}

pub fn arguments(query: &str) -> Option<Vec<(String, String)>> {
    let fields: Vec<_> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    (fields.len() <= 13
        && !fields
            .iter()
            .any(|(key, value)| key.chars().chain(value.chars()).any(char::is_control)))
    .then_some(fields)
}
