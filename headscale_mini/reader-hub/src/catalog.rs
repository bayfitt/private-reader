//! Only the existing immutable server snapshot format is accepted here. The
//! manifest SHA-256 is an operator pin, never read from the corpus volume.
use anyhow::{Result, ensure};
pub use reader_snapshot::Snapshot;
use reader_snapshot::api;
#[cfg(not(target_os = "hermit"))]
use rustix::fs::{StatVfsMountFlags, statvfs};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream},
    path::Path,
    sync::{
        Arc,
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant},
};

#[cfg(not(target_os = "hermit"))]
use std::os::unix::net::UnixStream;

const PRINT_ROUTE: &str = "/api/print/v1/render";
const MAX_RENDER_REQUEST_BYTES: usize = 20 * 1024;
const MAX_RENDER_METADATA_BYTES: usize = 64 * 1024;
const MAX_RENDER_PDF_BYTES: usize = 12_000_000;
const RENDER_QUEUE_DEPTH: usize = 1;
// A queued PDF may be as large as MAX_RENDER_PDF_BYTES. Keep one completed
// response buffered so the single render worker cannot retain four large
// PDFs while the network loop is busy.
const RESULT_QUEUE_DEPTH: usize = 1;
const RENDER_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const RENDER_IO_TIMEOUT: Duration = Duration::from_secs(90);

/// A bounded request from an authenticated WireGuard peer. `peer` is copied
/// from the decrypted TCP endpoint, not from HTTP headers or request JSON.
pub struct QueryRequest {
    pub(crate) peer: [u8; 4],
    pub(crate) target: String,
    pub(crate) body: Option<Vec<u8>>,
}

#[cfg(not(target_os = "hermit"))]
fn read_only(path: &Path) -> Result<()> {
    ensure!(
        statvfs(path)?.f_flag.contains(StatVfsMountFlags::RDONLY),
        "serve requires a read-only snapshot mount"
    );
    Ok(())
}

// Hermit cannot inspect host mount flags for Uhyve file mappings. The Uhyve
// launch runner verifies every mapped corpus entry is non-writable by DAC or
// resides on a read-only mount before starting the guest. Refusing this check
// here would make the loader fail despite the runner's verified mapping.
#[cfg(target_os = "hermit")]
fn read_only(_path: &Path) -> Result<()> {
    Ok(())
}

fn manifest(path: &Path, pin: &[u8; 32]) -> Result<()> {
    const LIMIT: u64 = 8 * 1024 * 1024;
    let info = path.symlink_metadata()?;
    ensure!(info.is_file() && info.len() <= LIMIT, "bad manifest file");
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == info.len() && <[u8; 32]>::from(Sha256::digest(bytes)) == *pin,
        "snapshot manifest pin mismatch"
    );
    Ok(())
}

pub fn load(path: &Path, pin: &str, serving: bool) -> Result<Snapshot> {
    load_snapshot(path, pin, serving, true)
}

#[cfg(not(target_os = "hermit"))]
pub fn load_for_adapter(path: &Path, pin: &str) -> Result<Snapshot> {
    // The host verifies the complete corpus when preparing the sealed image.
    // Snapshot::read_shard checks each shard's length and digest before serving.
    load_snapshot(path, pin, true, false)
}

fn load_snapshot(path: &Path, pin: &str, serving: bool, verify_all: bool) -> Result<Snapshot> {
    let mut expected = [0; 32];
    hex::decode_to_slice(pin, &mut expected)?;
    ensure!(path.symlink_metadata()?.is_dir(), "bad snapshot directory");
    if serving {
        read_only(path)?;
    }
    let manifest_file = path.join("manifest.bin");
    manifest(&manifest_file, &expected)?;
    if serving {
        read_only(&manifest_file)?;
    }
    let db = if serving && !verify_all {
        const VERIFIED_SHARD_CACHE_BYTES: usize = 64 * 1024 * 1024;
        Snapshot::open_with_cache_budget(path, VERIFIED_SHARD_CACHE_BYTES)?
    } else {
        Snapshot::open(path)?
    };
    for index in 0..db.shard_count() {
        let file = path.join(format!("shard-{index:06}.rkyv"));
        ensure!(
            file.symlink_metadata()?.is_file(),
            "snapshot shards must be regular files"
        );
        if serving {
            read_only(&file)?;
        }
    }
    if verify_all {
        db.verify_all_shards()?;
    }
    manifest(&manifest_file, &expected)?;
    let root = api::read(&db, "/api/catalog.json")?;
    ensure!(
        root.code == 200 && root.content_type == "application/json" && !root.body.is_empty(),
        "no readable catalog"
    );
    eprintln!(
        "reader-hub: verified snapshot shards={} catalog_bytes={} eager_all={verify_all}",
        db.shard_count(),
        root.body.len()
    );
    Ok(db)
}

// Bounded queueing keeps disk work out of the UDP and WireGuard timer loop.
pub(crate) struct Queries {
    request: SyncSender<(u64, String)>,
    render: SyncSender<(u64, [u8; 4], Vec<u8>)>,
    result: Receiver<(u64, api::Response)>,
}

enum RenderWorker {
    #[cfg(not(target_os = "hermit"))]
    Unix,
    Tcp(SocketAddr),
    #[cfg(target_os = "hermit")]
    InProcess(Arc<Snapshot>),
}

impl Queries {
    pub(crate) fn start(db: Snapshot) -> Result<Self> {
        Self::start_shared(Arc::new(db))
    }

    pub(crate) fn start_shared(db: Arc<Snapshot>) -> Result<Self> {
        #[cfg(target_os = "hermit")]
        let worker = RenderWorker::InProcess(db.clone());
        #[cfg(not(target_os = "hermit"))]
        let worker = RenderWorker::Unix;
        Self::start_with_worker(db, worker)
    }

    #[cfg(not(target_os = "hermit"))]
    pub(crate) fn start_tcp(db: Snapshot, address: SocketAddr) -> Result<Self> {
        Self::start_tcp_shared(Arc::new(db), address)
    }

    #[cfg(not(target_os = "hermit"))]
    pub(crate) fn start_tcp_shared(db: Arc<Snapshot>, address: SocketAddr) -> Result<Self> {
        Self::start_with_worker(db, RenderWorker::Tcp(address))
    }

    fn start_with_worker(db: Arc<Snapshot>, worker: RenderWorker) -> Result<Self> {
        let (request, work) = mpsc::sync_channel::<(u64, String)>(2);
        let (render, render_work) =
            mpsc::sync_channel::<(u64, [u8; 4], Vec<u8>)>(RENDER_QUEUE_DEPTH);
        let (output, result) = mpsc::sync_channel(RESULT_QUEUE_DEPTH);
        let snapshot_output = output.clone();
        std::thread::Builder::new()
            .name("snapshot".into())
            .spawn(move || {
                while let Ok((id, target)) = work.recv() {
                    let reply = api::read(&db, &target).unwrap_or(api::Response {
                        code: 503,
                        content_type: "text/plain",
                        body: Vec::new(),
                    });
                    if snapshot_output.send((id, reply)).is_err() {
                        break;
                    }
                }
            })?;
        std::thread::Builder::new()
            .name("print-render".into())
            .spawn(move || {
                while let Ok((id, peer, body)) = render_work.recv() {
                    let reply = render_request(peer, &body, &worker);
                    if output.send((id, reply)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            request,
            render,
            result,
        })
    }
    pub(crate) fn submit(&self, id: u64, query: QueryRequest) -> bool {
        if let Some(body) = query.body {
            if query.target != PRINT_ROUTE
                || body.is_empty()
                || body.len() > MAX_RENDER_REQUEST_BYTES
                || !is_authenticated_peer(query.peer)
            {
                return false;
            }
            self.render.try_send((id, query.peer, body)).is_ok()
        } else {
            if query.target == PRINT_ROUTE {
                return false;
            }
            self.request.try_send((id, query.target)).is_ok()
        }
    }
    pub(crate) fn collect(&self, mut complete: impl FnMut(u64, api::Response)) -> Result<()> {
        loop {
            match self.result.try_recv() {
                Ok((ticket, response)) => complete(ticket, response),
                Err(std::sync::mpsc::TryRecvError::Empty) => return Ok(()),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    anyhow::bail!("snapshot worker unavailable")
                }
            }
        }
    }
}

/// Read one public Reader API route from the immutable snapshot.
pub fn read(db: &Snapshot, target: &str) -> Result<api::Response> {
    api::read(db, target)
}

fn is_authenticated_peer(peer: [u8; 4]) -> bool {
    peer[..3] == [100, 64, 0] && (2..=254).contains(&peer[3])
}

fn render_request(peer: [u8; 4], body: &[u8], worker: &RenderWorker) -> api::Response {
    let Some(frame) = render_request_frame(peer, body) else {
        return render_unavailable();
    };
    #[cfg(target_os = "hermit")]
    if let RenderWorker::InProcess(db) = worker {
        return render_request_in_process(db, peer, body);
    }
    let deadline = Instant::now() + RENDER_IO_TIMEOUT;
    let Ok(mut stream) = connect_render_worker(worker) else {
        return render_unavailable();
    };
    if write_all_until(&mut *stream, &frame, deadline).is_err() {
        return render_unavailable();
    }

    let mut response_header = [0u8; 5];
    if read_exact_until(&mut *stream, &mut response_header, deadline).is_err() {
        return render_unavailable();
    }
    let kind = response_header[0];
    let length = u32::from_be_bytes([
        response_header[1],
        response_header[2],
        response_header[3],
        response_header[4],
    ]) as usize;
    if kind == 0 {
        // Worker diagnostics stay private. Dropping the stream also discards
        // any bounded diagnostic body without forwarding its contents.
        return render_unavailable();
    }
    let Some(content_type) = render_response_type(kind, length) else {
        return render_unavailable();
    };
    let mut body = vec![0; length];
    if read_exact_until(&mut *stream, &mut body, deadline).is_err() {
        return render_unavailable();
    }
    if kind == 2 && !body.starts_with(b"%PDF-") {
        return render_unavailable();
    }
    api::Response {
        code: 200,
        content_type,
        body,
    }
}

/// Render one browser-authenticated HTTP print request inside the Hermit guest.
/// Authentication and concurrency limits are enforced by `browser_http` before
/// this function is called.
pub fn render_browser_request(db: &Snapshot, body: &[u8]) -> api::Response {
    if body.is_empty() || body.len() > MAX_RENDER_REQUEST_BYTES {
        return api::Response {
            code: 400,
            content_type: "text/plain",
            body: Vec::new(),
        };
    }
    #[cfg(target_os = "hermit")]
    {
        if reader_gpu::print::remote::parse_request(body).is_err() {
            return api::Response {
                code: 400,
                content_type: "text/plain",
                body: Vec::new(),
            };
        }
        return render_request_in_process(db, [0; 4], body);
    }
    #[cfg(not(target_os = "hermit"))]
    {
        let _ = db;
        render_unavailable()
    }
}

#[cfg(target_os = "hermit")]
fn render_request_in_process(db: &Snapshot, _peer: [u8; 4], body: &[u8]) -> api::Response {
    use reader_gpu::print::remote::{self, Mode};
    use std::sync::OnceLock;

    static FONTS: OnceLock<Option<reader_gpu::Fonts>> = OnceLock::new();
    let Some(fonts) = FONTS
        .get_or_init(|| reader_gpu::Fonts::load().ok())
        .as_ref()
    else {
        return render_unavailable();
    };
    if remote::parse_request(body).is_err() {
        return render_unavailable();
    }
    let Ok(workspace) = RenderWorkspace::create() else {
        return render_unavailable();
    };
    let Some(response) = with_render_deadline(RENDER_IO_TIMEOUT, |cancel| {
        let Ok(prepared) = remote::prepare(body, &workspace.0, fonts, cancel, |path| {
            let response = api::read(db, path).map_err(|error| error.to_string())?;
            if response.code != 200 || response.content_type != "application/json" {
                return Err("pinned print source is unavailable".into());
            }
            String::from_utf8(response.body).map_err(|error| error.to_string())
        }) else {
            return render_unavailable();
        };
        let (content_type, body) = match prepared.mode {
            Mode::Metadata => match serde_json::to_vec(&prepared.metadata) {
                Ok(bytes) if (1..=MAX_RENDER_METADATA_BYTES).contains(&bytes.len()) => {
                    ("application/json", bytes)
                }
                _ => return render_unavailable(),
            },
            Mode::Pdf => {
                match remote::pdf(&prepared.snapshot, prepared.pages.as_deref(), fonts, cancel) {
                    Ok(bytes)
                        if (5..=MAX_RENDER_PDF_BYTES).contains(&bytes.len())
                            && bytes.starts_with(b"%PDF-") =>
                    {
                        ("application/pdf", bytes)
                    }
                    _ => return render_unavailable(),
                }
            }
        };
        api::Response {
            code: 200,
            content_type,
            body,
        }
    }) else {
        return render_unavailable();
    };
    response
}

#[cfg(any(target_os = "hermit", test))]
struct RenderWorkspace(std::path::PathBuf);

#[cfg(any(target_os = "hermit", test))]
impl RenderWorkspace {
    fn create() -> io::Result<Self> {
        for _ in 0..8 {
            let nonce = getrandom::u64().map_err(|error| io::Error::other(error.to_string()))?;
            let path = Path::new("/tmp").join(format!("reader-render-{nonce:016x}"));
            match create_render_directory(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate an isolated render workspace",
        ))
    }
}

#[cfg(target_os = "hermit")]
fn create_render_directory(path: &Path) -> io::Result<()> {
    // Hermit exposes no public directory-mode extension. This single-server
    // guest uses a cryptographically random name for each render workspace.
    fs::create_dir(path)
}

#[cfg(all(not(target_os = "hermit"), test))]
fn create_render_directory(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;

    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700).create(path)
}

#[cfg(any(target_os = "hermit", test))]
impl Drop for RenderWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(any(target_os = "hermit", test))]
fn with_render_deadline<T>(
    timeout: Duration,
    render: impl FnOnce(&std::sync::atomic::AtomicBool) -> T,
) -> Option<T> {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let canceled = Arc::new(AtomicBool::new(false));
    let watchdog_canceled = Arc::clone(&canceled);
    let (finished, wait) = std::sync::mpsc::sync_channel(0);
    let watchdog = std::thread::Builder::new()
        .name("print-deadline".into())
        .spawn(move || {
            if matches!(
                wait.recv_timeout(timeout),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ) {
                watchdog_canceled.store(true, Ordering::Relaxed);
            }
        })
        .ok()?;
    let result = render(&canceled);
    let _ = finished.send(());
    if watchdog.join().is_err() || canceled.load(Ordering::Relaxed) {
        None
    } else {
        Some(result)
    }
}

fn render_request_frame(peer: [u8; 4], body: &[u8]) -> Option<Vec<u8>> {
    if body.is_empty() || body.len() > MAX_RENDER_REQUEST_BYTES || !is_authenticated_peer(peer) {
        return None;
    }
    let length = u32::try_from(body.len().checked_add(4)?).ok()?;
    let mut frame = Vec::with_capacity(8 + body.len());
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(&peer);
    frame.extend_from_slice(body);
    Some(frame)
}

fn render_response_type(kind: u8, length: usize) -> Option<&'static str> {
    match kind {
        1 if (1..=MAX_RENDER_METADATA_BYTES).contains(&length) => Some("application/json"),
        2 if (5..=MAX_RENDER_PDF_BYTES).contains(&length) => Some("application/pdf"),
        _ => None,
    }
}

fn render_unavailable() -> api::Response {
    api::Response {
        code: 503,
        content_type: "text/plain",
        body: Vec::new(),
    }
}

trait WorkerStream: Read + Write {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
}

#[cfg(not(target_os = "hermit"))]
impl WorkerStream for UnixStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        UnixStream::set_read_timeout(self, timeout)
    }
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        UnixStream::set_write_timeout(self, timeout)
    }
}

#[cfg(not(target_os = "hermit"))]
impl WorkerStream for TcpStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_read_timeout(self, timeout)
    }
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_write_timeout(self, timeout)
    }
}

#[cfg(target_os = "hermit")]
impl WorkerStream for TcpStream {
    fn set_read_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
        // Hermit TCP currently rejects SO_RCVTIMEO. Its stream is nonblocking
        // and the read loop below enforces the shared wall-clock deadline.
        Ok(())
    }
    fn set_write_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
        // Hermit TCP currently rejects SO_SNDTIMEO as well.
        Ok(())
    }
}

fn read_exact_until(
    stream: &mut dyn WorkerStream,
    buffer: &mut [u8],
    deadline: Instant,
) -> io::Result<()> {
    let mut offset = 0;
    while offset < buffer.len() {
        let timeout = deadline.saturating_duration_since(Instant::now());
        if timeout.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "render worker timeout",
            ));
        }
        stream.set_read_timeout(Some(timeout))?;
        match stream.read(&mut buffer[offset..]) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(length) => offset += length,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "render worker timeout",
                    ));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn write_all_until(
    stream: &mut dyn WorkerStream,
    buffer: &[u8],
    deadline: Instant,
) -> io::Result<()> {
    let mut offset = 0;
    while offset < buffer.len() {
        let timeout = deadline.saturating_duration_since(Instant::now());
        if timeout.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "render worker timeout",
            ));
        }
        stream.set_write_timeout(Some(timeout))?;
        match stream.write(&buffer[offset..]) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(length) => offset += length,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "render worker timeout",
                    ));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn connect_render_worker(worker: &RenderWorker) -> io::Result<Box<dyn WorkerStream>> {
    match worker {
        #[cfg(not(target_os = "hermit"))]
        RenderWorker::Unix => UnixStream::connect("/print.sock")
            .map(|stream| Box::new(stream) as Box<dyn WorkerStream>),
        RenderWorker::Tcp(address) => {
            let stream = TcpStream::connect_timeout(&address, RENDER_CONNECT_TIMEOUT)?;
            #[cfg(target_os = "hermit")]
            stream.set_nonblocking(true)?;
            Ok(Box::new(stream))
        }
        #[cfg(target_os = "hermit")]
        RenderWorker::InProcess(_) => Err(io::Error::other("in-process renderer has no stream")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        io::{self, Cursor},
        time::{Duration, Instant},
    };

    struct TestStream {
        input: Cursor<Vec<u8>>,
        output: Vec<u8>,
        blocked: bool,
    }

    impl Read for TestStream {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            if self.blocked {
                Err(io::ErrorKind::WouldBlock.into())
            } else {
                self.input.read(bytes)
            }
        }
    }

    impl Write for TestStream {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.blocked {
                Err(io::ErrorKind::WouldBlock.into())
            } else {
                self.output.extend_from_slice(bytes);
                Ok(bytes.len())
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl WorkerStream for TestStream {
        fn set_read_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
            Ok(())
        }
        fn set_write_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn render_queues_allow_one_waiting_job_and_one_completed_response() {
        // start_with_worker spawns one print-render thread, so this one-slot
        // queue permits one active plus one waiting render request.
        let (request, work) = mpsc::sync_channel::<usize>(RENDER_QUEUE_DEPTH);
        request.try_send(1).unwrap();
        assert!(matches!(
            request.try_send(2),
            Err(mpsc::TrySendError::Full(2))
        ));
        assert_eq!(work.try_recv().unwrap(), 1);

        // At most one completed PDF is retained in the result channel. If
        // that fills, the single render worker waits with only one further
        // response in hand; it cannot start another render until collection.
        let (result, completed) = mpsc::sync_channel::<usize>(RESULT_QUEUE_DEPTH);
        result.try_send(3).unwrap();
        assert!(matches!(
            result.try_send(4),
            Err(mpsc::TrySendError::Full(4))
        ));
        assert_eq!(completed.try_recv().unwrap(), 3);
    }

    #[test]
    fn worker_stream_helpers_handle_partial_io_and_deadlines() {
        let mut stream = TestStream {
            input: Cursor::new(b"response".to_vec()),
            output: Vec::new(),
            blocked: false,
        };
        let deadline = Instant::now() + Duration::from_secs(1);
        write_all_until(&mut stream, b"request", deadline).unwrap();
        let mut reply = [0; 8];
        read_exact_until(&mut stream, &mut reply, deadline).unwrap();
        assert_eq!(stream.output, b"request");
        assert_eq!(&reply, b"response");

        let mut blocked = TestStream {
            input: Cursor::new(Vec::new()),
            output: Vec::new(),
            blocked: true,
        };
        let deadline = Instant::now() + Duration::from_millis(12);
        let error = read_exact_until(&mut blocked, &mut reply, deadline).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn render_worker_request_is_framed_with_authenticated_peer_out_of_band() {
        let peer = [100, 64, 0, 22];
        let body = br#"{"format":"reader-print-v1","mode":"pdf"}"#;
        let frame = render_request_frame(peer, body).unwrap();
        assert_eq!(
            u32::from_be_bytes(frame[..4].try_into().unwrap()) as usize,
            body.len() + 4
        );
        assert_eq!(&frame[4..8], &peer);
        assert_eq!(&frame[8..], body);
        assert!(render_request_frame([192, 0, 2, 4], body).is_none());
        assert!(render_request_frame(peer, &[]).is_none());
        assert!(render_request_frame(peer, &vec![b'x'; MAX_RENDER_REQUEST_BYTES + 1]).is_none());
    }

    #[test]
    fn render_worker_responses_have_distinct_bounded_media_types() {
        assert_eq!(render_response_type(1, 20), Some("application/json"));
        assert_eq!(render_response_type(1, MAX_RENDER_METADATA_BYTES + 1), None);
        assert_eq!(render_response_type(2, 5), Some("application/pdf"));
        assert_eq!(render_response_type(2, MAX_RENDER_PDF_BYTES + 1), None);
        assert_eq!(render_response_type(2, 4), None);
        assert_eq!(render_response_type(0, 8), None);
        assert_eq!(render_response_type(3, 8), None);
    }

    #[test]
    fn render_deadline_cancels_cooperative_work_and_keeps_fast_results() {
        assert_eq!(
            with_render_deadline(Duration::from_secs(1), |_| 42),
            Some(42)
        );

        let result = with_render_deadline(Duration::from_millis(10), |cancel| {
            while !cancel.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::yield_now();
            }
            "cancelled"
        });
        assert!(result.is_none());
    }

    #[test]
    fn render_workspaces_are_unique_and_removed_on_drop() {
        use std::os::unix::fs::PermissionsExt;

        let first = RenderWorkspace::create().unwrap();
        let second = RenderWorkspace::create().unwrap();
        assert_ne!(first.0, second.0);
        assert!(first.0.is_dir());
        assert!(second.0.is_dir());
        assert_eq!(
            fs::metadata(&first.0).unwrap().permissions().mode() & 0o777,
            0o700
        );

        let first_path = first.0.clone();
        drop(first);
        assert!(!first_path.exists());
        drop(second);
    }

    #[test]
    fn manifest_rejects_wrong_pin_and_symlink() {
        let tmp = std::env::temp_dir().join(format!(
            "manifest-{}-{}",
            std::process::id(),
            getrandom::u64().unwrap()
        ));
        fs::create_dir(&tmp).unwrap();
        let file = tmp.join("manifest");
        fs::write(&file, b"checked").unwrap();
        let pin = Sha256::digest(b"checked").into();
        manifest(&file, &pin).unwrap();
        assert!(manifest(&file, &[0; 32]).is_err());
        let link = tmp.join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(manifest(&link, &pin).is_err());
        fs::remove_dir_all(tmp).unwrap();
    }
}
