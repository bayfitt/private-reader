use reader_snapshot::{api, Snapshot};
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

const MAX_REQUEST_LINE: usize = 16 * 1024;
const MAX_HEADER_BYTES: usize = 32 * 1024;
const SNAPSHOT_ENV: &str = "READER_SHABBAT_TEST_SNAPSHOT_DIR";
const PORT_ENV: &str = "READER_SHABBAT_TEST_PORT";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let snapshot_dir = std::env::var_os(SNAPSHOT_ENV)
        .ok_or("READER_SHABBAT_TEST_SNAPSHOT_DIR must name an existing snapshot directory")?;
    let snapshot = Arc::new(Snapshot::open_with_cache_budget(snapshot_dir, 16 * 1024 * 1024)?);
    // Keep the default ephemeral port for isolated tests. A supervised canary
    // may pin a loopback port so its reverse SSH tunnel survives restarts.
    let port = match std::env::var(PORT_ENV) {
        Ok(value) => value.parse::<u16>()?,
        Err(std::env::VarError::NotPresent) => 0,
        Err(error) => return Err(Box::new(error)),
    };
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    println!("PORT={}", listener.local_addr()?.port());
    std::io::stdout().flush()?;

    for incoming in listener.incoming() {
        let Ok(stream) = incoming else { continue };
        let snapshot = Arc::clone(&snapshot);
        std::thread::spawn(move || serve_one(stream, snapshot));
    }
    Ok(())
}

fn serve_one(mut stream: TcpStream, snapshot: Arc<Snapshot>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let Ok(reader_stream) = stream.try_clone() else { return };
    let mut reader = BufReader::new(reader_stream);
    let mut request_line = String::new();
    let Ok(line_bytes) = reader.read_line(&mut request_line) else { return };
    if line_bytes == 0 || line_bytes > MAX_REQUEST_LINE {
        let _ = response(&mut stream, 414, "text/plain", &[], None);
        return;
    }
    let mut parts = request_line.split_ascii_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("");
    if method != "GET" || version != "HTTP/1.1" || target.is_empty() {
        let _ = response(&mut stream, 405, "text/plain", &[], None);
        return;
    }
    let mut header_bytes = line_bytes;
    loop {
        let mut line = String::new();
        let Ok(bytes) = reader.read_line(&mut line) else { return };
        header_bytes = header_bytes.saturating_add(bytes);
        if header_bytes > MAX_HEADER_BYTES {
            let _ = response(&mut stream, 431, "text/plain", &[], None);
            return;
        }
        if bytes == 0 || line == "\r\n" || line == "\n" {
            break;
        }
    }
    drop(reader);

    if target == "/__health" {
        let _ = response(&mut stream, 200, "application/json", br#"{"ok":true}"#, None);
        return;
    }
    if target == "/api/private-reader/web/session" {
        let _ = response(
            &mut stream,
            204,
            "text/plain",
            &[],
            Some(("X-Private-Reader-Access-Mode", "public")),
        );
        return;
    }

    match api::read(&snapshot, target) {
        Ok(result) => {
            let _ = response(&mut stream, result.code, result.content_type, &result.body, None);
        }
        Err(_) => {
            let _ = response(&mut stream, 500, "text/plain", &[], None);
        }
    }
}

fn response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
    extra_header: Option<(&str, &str)>,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        404 => "Not Found",
        405 => "Method Not Allowed",
        414 => "URI Too Long",
        431 => "Request Header Fields Too Large",
        _ => "Internal Server Error",
    };
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        body.len()
    )?;
    if let Some((name, value)) = extra_header {
        write!(stream, "{name}: {value}\r\n")?;
    }
    stream.write_all(b"\r\n")?;
    stream.write_all(body)
}
