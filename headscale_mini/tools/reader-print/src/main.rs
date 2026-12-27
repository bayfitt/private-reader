//! A single-purpose sidecar. It receives only authenticated reference requests,
//! never arbitrary text, filenames, URLs, font bytes or credentials. Each job
//! runs in a disposable process and a new scratch directory. An unavailable or
//! crashed renderer must leave ordinary passage reads unaffected.
#![forbid(unsafe_code)]
use anyhow::{Context, Result, ensure};
use reader_gpu::{Fonts, print::remote};
use reader_snapshot::{Snapshot, api};
use rustix::{
    fs::{StatVfsMountFlags, statvfs},
    process::{Resource, Rlimit, getrlimit, setrlimit},
};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener},
    os::{
        fd::OwnedFd,
        unix::{fs::PermissionsExt, net::UnixListener},
    },
    path::Path,
    process::{Command, Stdio},
    sync::atomic::AtomicBool,
    thread,
    time::{Duration, Instant},
};
const CORPUS: &str = "/corpus";
const MAX_FRAME: usize = 4 + 20 * 1024;
const MAX_PDF: usize = 12_000_000;
const MAX_SOURCE: usize = 64 * 1024 * 1024;
const JOB_TIME: Duration = Duration::from_secs(80);
const READ_TIME: Duration = Duration::from_secs(8);

fn open_corpus(path: &Path, pin: &str) -> Result<Snapshot> {
    let manifest = path.join("manifest.bin");
    let meta = fs::symlink_metadata(&manifest)?;
    ensure!(meta.is_file() && meta.len() <= 8 * 1024 * 1024, "manifest");
    ensure!(
        format!("{:x}", Sha256::digest(fs::read(&manifest)?)) == pin,
        "corpus pin"
    );
    // Snapshot::read_shard checks the size and SHA-256 of each touched shard.
    Snapshot::open(path)
}

fn request(mut reader: impl Read) -> Result<Vec<u8>> {
    let mut header = [0; 8];
    reader.read_exact(&mut header)?;
    let len = u32::from_be_bytes(header[..4].try_into()?) as usize;
    ensure!((5..=MAX_FRAME).contains(&len), "length");
    ensure!(
        header[4..7] == [100, 64, 0] && (2..=254).contains(&header[7]),
        "peer"
    );
    let mut body = vec![0; len - 4];
    reader.read_exact(&mut body)?;
    Ok(body)
}

fn render(corpus: &Snapshot, workspace: &Path, body: &[u8]) -> Result<(u8, Vec<u8>)> {
    let fonts = Fonts::load().map_err(anyhow::Error::msg)?;
    let cancel = AtomicBool::new(false);
    let mut budget = MAX_SOURCE;
    let prepared = remote::prepare(body, workspace, &fonts, &cancel, |path| {
        if !(path == "/api/catalog.json"
            || path.starts_with("/api/catalog/")
            || path.starts_with("/api/passages/"))
            || path.contains("..")
            || !path.ends_with(".json")
            || path.len() > 128
        {
            return Err("unrecognized print object".into());
        }
        let reply = api::read(corpus, path).map_err(|_| "invalid print object")?;
        if reply.code != 200 || reply.content_type != "application/json" {
            return Err("print source unavailable".into());
        }
        budget = budget
            .checked_sub(reply.body.len())
            .ok_or("source budget")?;
        String::from_utf8(reply.body).map_err(|_| "source encoding".into())
    })
    .map_err(anyhow::Error::msg)?;
    if prepared.mode == remote::Mode::Pdf {
        let bytes = remote::pdf(
            &prepared.snapshot,
            prepared.pages.as_deref(),
            &fonts,
            &cancel,
        )
        .map_err(anyhow::Error::msg)?;
        ensure!(bytes.starts_with(b"%PDF-") && bytes.len() <= MAX_PDF, "pdf");
        Ok((2, bytes))
    } else {
        let bytes = serde_json::to_vec(&prepared.metadata)?;
        ensure!((1..=65536).contains(&bytes.len()), "metadata");
        Ok((1, bytes))
    }
}

fn limit(resource: Resource, n: u64) -> Result<()> {
    let n = n.min(getrlimit(resource).maximum.unwrap_or(n));
    setrlimit(
        resource,
        Rlimit {
            current: Some(n),
            maximum: Some(n),
        },
    )?;
    Ok(())
}
fn one(pin: &str) -> Result<(u8, Vec<u8>)> {
    limit(Resource::Core, 0)?;
    limit(Resource::As, 768 * 1024 * 1024)?;
    limit(Resource::Fsize, 32 * 1024 * 1024)?;
    limit(Resource::Cpu, 70)?;
    let body = request(io::stdin().lock())?;
    render(&open_corpus(Path::new(CORPUS), pin)?, Path::new("."), &body)
}

fn dispatch(socket: impl Into<OwnedFd>, pin: &str) -> Result<()> {
    let tmp = tempfile::Builder::new().prefix("page-").tempdir()?;
    let fd: OwnedFd = socket.into();
    let mut job = Command::new(env::current_exe()?)
        .args(["job", pin])
        .env_clear()
        .current_dir(tmp.path())
        .stdin(Stdio::from(fd.try_clone()?))
        .stdout(Stdio::from(fd))
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = job.try_wait()? {
            ensure!(status.success(), "job");
            return Ok(());
        }
        if start.elapsed() >= JOB_TIME {
            let _ = job.kill();
            job.wait()?;
            anyhow::bail!("timeout");
        }
        thread::sleep(Duration::from_millis(10));
    }
}
fn serve(mode: &str, pin: &str) -> Result<()> {
    let src = Path::new(CORPUS);
    ensure!(
        statvfs(src)?.f_flag.contains(StatVfsMountFlags::RDONLY),
        "immutable corpus required"
    );
    open_corpus(src, pin)?;
    if mode == "unix" {
        let path = "/ipc/print.sock";
        let listener = UnixListener::bind(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        eprintln!("print worker ready on private socket");
        for s in listener.incoming() {
            let s = s?;
            s.set_read_timeout(Some(READ_TIME))?;
            s.set_write_timeout(Some(READ_TIME))?;
            if dispatch(s, pin).is_err() {
                eprintln!("print worker job unavailable");
            }
        }
    } else {
        let (host, guest) = match mode {
            "hermit" => (Ipv4Addr::new(10, 0, 4, 1), Ipv4Addr::new(10, 0, 4, 2)),
            "asterinas" => (Ipv4Addr::new(10, 0, 2, 2), Ipv4Addr::new(10, 0, 2, 15)),
            _ => anyhow::bail!("invalid print listener mode"),
        };
        // This listener is reachable only from the matching guest on the isolated link.
        let listener = TcpListener::bind((host, 51821))?;
        eprintln!("print worker ready on private link");
        for s in listener.incoming() {
            let s = s?;
            if s.peer_addr()?.ip() != guest {
                continue;
            }
            s.set_read_timeout(Some(READ_TIME))?;
            s.set_write_timeout(Some(READ_TIME))?;
            if dispatch(s, pin).is_err() {
                eprintln!("print worker job unavailable");
            }
        }
    }
    Ok(())
}
fn main() -> Result<()> {
    let mut a = env::args().skip(1);
    let mode = a.next().context("reader-print unix|hermit|asterinas PIN")?;
    let pin = a.next().context("manifest pin")?;
    ensure!(
        a.next().is_none() && pin.len() == 64 && pin.bytes().all(|b| b.is_ascii_hexdigit()),
        "arguments"
    );
    if mode != "job" {
        return serve(&mode, &pin);
    }
    let start = Instant::now();
    let (kind, data) = one(&pin).unwrap_or_default();
    let mut out = io::stdout().lock();
    out.write_all(&[kind])?;
    out.write_all(&u32::try_from(data.len())?.to_be_bytes())?;
    out.write_all(&data)?;
    out.flush()?;
    eprintln!(
        "print result={kind} bytes={} elapsed_ms={}",
        data.len(),
        start.elapsed().as_millis()
    );
    Ok(())
}

#[cfg(test)]
mod tests;
