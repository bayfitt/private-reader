//! Only the existing immutable server snapshot format is accepted here. The
//! manifest SHA-256 is an operator pin, never read from the corpus volume.
use anyhow::{Result, ensure};
use reader_snapshot::{Snapshot, api};
#[cfg(not(target_os = "hermit"))]
use rustix::fs::{StatVfsMountFlags, statvfs};
use sha2::{Digest, Sha256};
#[cfg(target_os = "hermit")]
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
#[cfg(not(target_os = "hermit"))]
use std::os::unix::net::UnixStream;
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    sync::mpsc::{self, Receiver, SyncSender},
    time::{Duration, Instant},
};

use crate::web::QueryRequest;

const PRINT_ROUTE: &str = "/api/print/v1/render";
const MAX_RENDER_REQUEST_BYTES: usize = 20 * 1024;
const MAX_RENDER_METADATA_BYTES: usize = 64 * 1024;
const MAX_RENDER_PDF_BYTES: usize = 12_000_000;
const RENDER_QUEUE_DEPTH: usize = 1;
const RESULT_QUEUE_DEPTH: usize = 4;
#[cfg(target_os = "hermit")]
const RENDER_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const RENDER_IO_TIMEOUT: Duration = Duration::from_secs(90);

#[cfg(not(target_os = "hermit"))]
fn read_only(path: &Path) -> Result<()> {
    ensure!(
        statvfs(path)?.f_flag.contains(StatVfsMountFlags::RDONLY),
        "serve requires a read-only snapshot mount"
    );
    Ok(())
}

// Hermit cannot inspect the host mount flags for Uhyve file mappings. The
// Hermit launch runner verifies every mapped corpus file on a read-only mount.
#[cfg(target_os = "hermit")]
fn read_only(_path: &Path) -> Result<()> {
    anyhow::bail!("Hermit snapshot mount must be verified by the Uhyve runner")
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
    let db = Snapshot::open(path)?;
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
    db.verify_all_shards()?;
    manifest(&manifest_file, &expected)?;
    let root = api::read(&db, "/api/catalog.json")?;
    ensure!(
        root.code == 200 && root.content_type == "application/json" && !root.body.is_empty(),
        "no readable catalog"
    );
    eprintln!(
        "reader-hub: verified snapshot shards={} catalog_bytes={}",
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
impl Queries {
    pub(crate) fn start(db: Snapshot) -> Result<Self> {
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
                    let reply = render_request(peer, &body);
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

fn is_authenticated_peer(peer: [u8; 4]) -> bool {
    peer[..3] == [100, 64, 0] && (2..=254).contains(&peer[3])
}

fn render_request(peer: [u8; 4], body: &[u8]) -> api::Response {
    let Some(frame) = render_request_frame(peer, body) else {
        return render_unavailable();
    };
    let deadline = Instant::now() + RENDER_IO_TIMEOUT;
    let Ok(mut stream) = connect_render_worker() else {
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

#[cfg(not(target_os = "hermit"))]
fn connect_render_worker() -> io::Result<Box<dyn WorkerStream>> {
    UnixStream::connect("/print.sock").map(|stream| Box::new(stream) as Box<dyn WorkerStream>)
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

#[cfg(target_os = "hermit")]
fn connect_render_worker() -> io::Result<Box<dyn WorkerStream>> {
    let address = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(10, 0, 4, 1), 51821));
    let stream = TcpStream::connect_timeout(&address, RENDER_CONNECT_TIMEOUT)?;
    stream.set_nonblocking(true)?;
    Ok(Box::new(stream))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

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
