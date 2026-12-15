//! Android x86_64 lab-only command. Compile beside a copy of control-proto/src/stun.rs.
//! Print only comparisons, never external addresses. No APK hooks or listeners.
#![forbid(unsafe_code)]
extern crate alloc;
#[allow(dead_code)]
mod stun;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

fn reflect(socket: &UdpSocket, server: SocketAddr) -> io::Result<SocketAddr> {
    let mut id = [0; 12];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut id)?;
    let packet = stun::encode_binding_request(&id);
    let mut buffer = [0; 1024];
    for _ in 0..2 {
        socket.send_to(&packet, server)?;
        let deadline = Instant::now() + Duration::from_millis(1200);
        while Instant::now() < deadline {
            socket.set_read_timeout(Some(
                deadline
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1)),
            ))?;
            match socket.recv_from(&mut buffer) {
                Ok((len, from)) if from == server => {
                    if let Ok(addr) = stun::decode_binding_success(&buffer[..len], &id) {
                        return Ok(addr);
                    }
                }
                Ok(_) => continue,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    break
                }
                Err(e) => return Err(e),
            }
        }
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "STUN"))
}

fn ipv4(domain: &str, port: u16) -> io::Result<SocketAddr> {
    (domain, port)
        .to_socket_addrs()?
        .find(SocketAddr::is_ipv4)
        .ok_or(io::ErrorKind::AddrNotAvailable.into())
}

fn http() -> io::Result<bool> {
    let timeout = Duration::from_secs(4);
    let target = ipv4("connectivitycheck.gstatic.com", 80)?;
    let mut stream = TcpStream::connect_timeout(&target, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    stream.write_all(b"GET /generate_204 HTTP/1.1\r\nHost: connectivitycheck.gstatic.com\r\nConnection: close\r\nCache-Control: no-cache\r\n\r\n")?;
    let mut status = String::new();
    BufReader::new(stream.take(256)).read_line(&mut status)?;
    Ok(status.split_whitespace().nth(1) == Some("204"))
}

fn main() -> io::Result<()> {
    if std::env::args().nth(1).as_deref() == Some("--exchange") {
        let sock = UdpSocket::bind("0.0.0.0:0")?;
        let first = reflect(&sock, SocketAddr::from(([162, 159, 207, 0], 3478)))?;
        let second = reflect(&sock, SocketAddr::from(([192, 0, 2, 5], 3478)))?;
        // Fail closed if Android did not follow both private exchange routes.
        if [first, second]
            .iter()
            .any(|s| s.ip() != std::net::Ipv4Addr::new(203, 0, 113, 2))
        {
            return Err(io::Error::other("mapping outside simulated ISP"));
        }
        println!(
            "{{\"simulated\":true,\"http_204\":{},\"same_mapping\":{},\"ports\":[{},{}]}}",
            http().unwrap_or(false),
            first == second,
            first.port(),
            second.port()
        );
        return Ok(());
    }
    // An optional comparison address is supplied on stdin, never on the command line.
    let mut line = String::new();
    io::stdin().lock().take(96).read_line(&mut line)?;
    let reference = line.trim().parse::<SocketAddr>().ok();
    let http = http().unwrap_or(false);
    let sock = UdpSocket::bind("0.0.0.0:0")?;
    let first = reflect(&sock, SocketAddr::from(([162, 159, 207, 0], 3478))).ok();
    let second = ipv4("stun.l.google.com", 19302)
        .and_then(|server| reflect(&sock, server))
        .ok();
    let same = match (first, second) {
        (Some(a), Some(b)) => {
            if a == b {
                "true"
            } else {
                "false"
            }
        }
        _ => "null",
    };
    let shared = match (reference, first.or(second)) {
        (Some(a), Some(b)) => {
            if a.ip() == b.ip() {
                "true"
            } else {
                "false"
            }
        }
        _ => "null",
    };
    println!("{{\"http_204\":{http},\"udp_a\":{},\"udp_b\":{},\"same_mapping\":{same},\"same_wan_as_hub\":{shared}}}",first.is_some(),second.is_some());
    if !http || first.is_none() && second.is_none() {
        std::process::exit(1)
    }
    Ok(())
}
