#![forbid(unsafe_code)]
use anyhow::{Context, Result, ensure};
mod http_console;
use futures_util::TryStreamExt;
use http_body_util::{BodyExt, Full, StreamBody, combinators::UnsyncBoxBody};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Frame, Incoming},
    header::{
        ACCEPT_RANGES, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE,
        CONTENT_SECURITY_POLICY, CONTENT_TYPE, ETAG, HeaderValue, IF_RANGE, RANGE, REFERRER_POLICY,
        X_CONTENT_TYPE_OPTIONS,
    },
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    convert::Infallible,
    fs::{self, Metadata},
    io::{self, Read},
    ops::Range,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, SeekFrom},
    net::{UnixListener, UnixStream},
};
use tokio_util::io::ReaderStream;

const PREFIX: &str = "/private-reader-download";
type Body = UnsyncBoxBody<Bytes, io::Error>;

#[derive(Deserialize)]
struct Release {
    file: PathBuf,
    sha256: String,
}

#[derive(Deserialize)]
struct Config {
    owner_sha256: String,
    #[serde(flatten)]
    current: Release,
    #[serde(default)]
    previous: Vec<Release>,
    #[serde(default)]
    windows: Vec<Release>,
}

#[derive(PartialEq, Eq)]
struct FileIdentity {
    device: u64,
    inode: u64,
    size: u64,
    mtime: (i64, i64),
}

impl From<Metadata> for FileIdentity {
    fn from(stat: Metadata) -> Self {
        Self {
            device: stat.dev(),
            inode: stat.ino(),
            size: stat.size(),
            mtime: (stat.mtime(), stat.mtime_nsec()),
        }
    }
}

struct Archive {
    path: PathBuf,
    identity: FileIdentity,
    etag: HeaderValue,
    disposition: HeaderValue,
    content_type: &'static str,
}

struct Site {
    owner_sha256: String,
    console: Option<Arc<http_console::Dashboard>>,
    page: Bytes,
    archives: HashMap<String, Archive>,
}

impl Site {
    fn load(directory: &Path) -> Result<Self> {
        let config: Config =
            serde_json::from_reader(fs::File::open(directory.join("settings.json"))?)?;
        ensure!(
            config.owner_sha256.len() == 64
                && config.owner_sha256.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid owner digest"
        );
        let mut archives = HashMap::new();
        for release in config
            .previous
            .into_iter()
            .chain(config.windows)
            .chain([config.current])
        {
            let name = release
                .file
                .file_name()
                .and_then(|name| name.to_str())
                .context("invalid archive filename")?
                .to_owned();
            ensure!(!name.contains(['"', '\\']), "invalid archive filename");
            let mut file =
                fs::File::open(&release.file).with_context(|| format!("opening release {name}"))?;
            let meta = file.metadata()?;
            ensure!(meta.is_file(), "release {name} is not a regular file");
            let identity = FileIdentity::from(meta);
            let mut hash = Sha256::new();
            let mut buffer = vec![0; 256 * 1024];
            loop {
                let count = file.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                hash.update(&buffer[..count]);
            }
            ensure!(
                format!("{:x}", hash.finalize()) == release.sha256,
                "checksum differs for {name}"
            );
            ensure!(
                identity == FileIdentity::from(file.metadata()?),
                "release {name} changed during verification"
            );
            let content_type = if name.ends_with(".apk") {
                "application/vnd.android.package-archive"
            } else {
                "application/octet-stream"
            };
            let archive = Archive {
                path: release.file,
                identity,
                etag: HeaderValue::from_str(&format!("\"{}\"", release.sha256))?,
                disposition: HeaderValue::from_str(&format!("attachment; filename=\"{name}\""))?,
                content_type,
            };
            archives.insert(name, archive);
        }
        Ok(Self {
            owner_sha256: config.owner_sha256,
            console: None,
            page: fs::read(directory.join("index.html"))?.into(),
            archives,
        })
    }

    async fn respond(&self, req: Request<Incoming>) -> Result<Response<Body>, StatusCode> {
        let login = req
            .headers()
            .get("tailscale-user-login")
            .map_or(b"".as_slice(), HeaderValue::as_bytes);
        let identity = format!("{:x}", Sha256::digest(login));
        if login.is_empty()
            || req.headers().get_all("tailscale-user-login").iter().count() != 1
            || !bool::from(identity.as_bytes().ct_eq(self.owner_sha256.as_bytes()))
        {
            return Err(StatusCode::FORBIDDEN);
        }
        if let Some(console) = &self.console {
            let path = req
                .uri()
                .path()
                .strip_prefix(PREFIX)
                .unwrap_or(req.uri().path());
            if path == "/console" || path.starts_with("/console/") {
                return Arc::clone(console).respond(req).await;
            }
        }
        let head = req.method() == Method::HEAD;
        if !head && req.method() != Method::GET {
            return Err(StatusCode::METHOD_NOT_ALLOWED);
        }
        let path = req.uri().path();
        if path == "/" || path == PREFIX || path.strip_suffix('/') == Some(PREFIX) {
            return Ok(response(StatusCode::OK, self.page.len() as u64)
                .header(CONTENT_TYPE, "text/html; charset=utf-8")
                .header(REFERRER_POLICY, "no-referrer")
                .header(
                    CONTENT_SECURITY_POLICY,
                    "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'",
                )
                .body(full(if head {
                    Bytes::new()
                } else {
                    self.page.clone()
                }))
                .expect("constant page headers"));
        }
        let name = path
            .strip_prefix(PREFIX)
            .unwrap_or(path)
            .strip_prefix('/')
            .ok_or(StatusCode::NOT_FOUND)?;
        let archive = self.archives.get(name).ok_or(StatusCode::NOT_FOUND)?;
        archive.respond(&req, head).await
    }
}

impl Archive {
    async fn respond(
        &self,
        req: &Request<Incoming>,
        head: bool,
    ) -> Result<Response<Body>, StatusCode> {
        let unavailable = StatusCode::SERVICE_UNAVAILABLE;
        let mut file = File::open(&self.path).await.map_err(|_| unavailable)?;
        let identity = FileIdentity::from(file.metadata().await.map_err(|_| unavailable)?);
        if identity != self.identity {
            return Err(unavailable);
        }
        let size = identity.size;
        let requested = req.headers().get(RANGE).filter(|_| {
            req.headers()
                .get(IF_RANGE)
                .is_none_or(|value| value == self.etag)
        });
        let (span, status) = if let Some(value) = requested {
            match value
                .to_str()
                .ok()
                .and_then(|raw| download_range(raw, size))
            {
                Some(span) => (span, StatusCode::PARTIAL_CONTENT),
                None => {
                    return Ok(response(StatusCode::RANGE_NOT_SATISFIABLE, 0)
                        .header(CONTENT_RANGE, format!("bytes */{size}"))
                        .body(full(Bytes::new()))
                        .expect("validated archive length"));
                }
            }
        } else {
            (0..size, StatusCode::OK)
        };
        let length = span.end - span.start;
        let mut response = response(status, length)
            .header(CONTENT_TYPE, self.content_type)
            .header(CONTENT_DISPOSITION, self.disposition.clone())
            .header(ACCEPT_RANGES, "bytes")
            .header(ETAG, self.etag.clone());
        if status == StatusCode::PARTIAL_CONTENT {
            response = response.header(
                CONTENT_RANGE,
                format!("bytes {}-{}/{size}", span.start, span.end - 1),
            );
        }
        let body = if head {
            full(Bytes::new())
        } else {
            file.seek(SeekFrom::Start(span.start))
                .await
                .map_err(|_| unavailable)?;
            let chunks = ReaderStream::with_capacity(file.take(length), 256 * 1024);
            StreamBody::new(chunks.map_ok(Frame::data)).boxed_unsync()
        };
        Ok(response.body(body).expect("validated download headers"))
    }
}

fn response(status: StatusCode, size: u64) -> hyper::http::response::Builder {
    Response::builder()
        .status(status)
        .header(CONTENT_LENGTH, size)
        .header(CACHE_CONTROL, "private, no-store")
        .header(X_CONTENT_TYPE_OPTIONS, "nosniff")
}

fn full(bytes: Bytes) -> Body {
    Full::new(bytes)
        .map_err(|never| match never {})
        .boxed_unsync()
}

fn number(raw: &str) -> Option<u64> {
    if raw.is_empty() || raw.len() > 20 || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u128>()
        .ok()
        .map(|value| value.min(u64::MAX as u128) as u64)
}

fn download_range(raw: &str, size: u64) -> Option<Range<u64>> {
    let (first, last) = raw.trim().strip_prefix("bytes=")?.split_once('-')?;
    let (start, end) = if first.is_empty() {
        (size.saturating_sub(number(last)?), size)
    } else {
        let end = if last.is_empty() {
            size
        } else {
            size.min(number(last)?.saturating_add(1))
        };
        (number(first)?, end)
    };
    (start < end).then_some(start..end)
}

async fn listen(path: &Path) -> Result<UnixListener> {
    if let Ok(metadata) = fs::symlink_metadata(path) {
        ensure!(
            metadata.file_type().is_socket(),
            "download socket path is occupied"
        );
        match UnixStream::connect(path).await {
            Ok(_) => anyhow::bail!("download socket already in use"),
            Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                fs::remove_file(path)?
            }
            Err(error) => return Err(error.into()),
        }
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let directory = args
        .next()
        .context("usage: reader-operator <site directory> <socket> [private service directory]")?;
    let socket = args.next().context("missing download socket path")?;
    let console = args.next();
    ensure!(args.next().is_none(), "unexpected arguments");
    let mut site = Site::load(Path::new(&directory))?;
    if let Some(base) = console {
        site.console = Some(Arc::new(http_console::Dashboard::load(Path::new(&base))?));
    }
    let site = Arc::new(site);
    let listener = listen(Path::new(&socket)).await?;
    let budget = Arc::new(tokio::sync::Semaphore::new(24));
    loop {
        let (stream, _) = listener.accept().await?;
        let Ok(permit) = Arc::clone(&budget).try_acquire_owned() else {
            continue;
        };
        let site = Arc::clone(&site);
        tokio::spawn(async move {
            let _permit = permit;
            let service = service_fn(move |request| {
                let site = Arc::clone(&site);
                async move {
                    let reply = match site.respond(request).await {
                        Ok(reply) => reply,
                        Err(code) => response(code, 0)
                            .body(full(Bytes::new()))
                            .expect("status response"),
                    };
                    Ok::<_, Infallible>(reply)
                }
            });
            let _ = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(10))
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::download_range;

    #[test]
    fn single_download_range() {
        assert_eq!(download_range("bytes=0-3", 8), Some(0..4));
        assert_eq!(download_range("bytes=-3", 8), Some(5..8));
        assert_eq!(download_range("bytes=5-", 8), Some(5..8));
        assert_eq!(download_range("bytes=7-20", 8), Some(7..8));
        assert_eq!(download_range("bytes=-20", 8), Some(0..8));
        assert_eq!(download_range("bytes=-99999999999999999999", 8), Some(0..8));
        for invalid in [
            "bytes=8-",
            "bytes=5-2",
            "bytes=-0",
            "bytes=-",
            "bytes=+0-7",
            "bytes=0-1,4-5",
        ] {
            assert_eq!(download_range(invalid, 8), None);
        }
    }
}
