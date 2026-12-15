//! Private, two-destination reflection and a simultaneous UDP test. No
//! credentials or packet payloads are written to the report.
use crate::{netns::Namespace, stun};
use anyhow::{bail, ensure, Result};
use serde_json::{json, Value};
use std::{
    io::{self, Read},
    net::{SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

const REFLECTORS: [&str; 2] = ["162.159.207.0:3478", "192.0.2.5:3478"];
const PEERS: [&str; 2] = ["203.0.113.2", "198.51.100.1"];

pub struct Exchange {
    stop: Arc<AtomicBool>,
    workers: Vec<thread::JoinHandle<()>>,
}
impl Exchange {
    pub fn new(ix: &Namespace) -> Result<Self> {
        let mut exchange = Self {
            stop: Arc::new(AtomicBool::new(false)),
            workers: vec![],
        };
        for addr in REFLECTORS {
            let socket = ix.run(|| Ok(UdpSocket::bind(addr)?))?;
            socket.set_read_timeout(Some(Duration::from_millis(250)))?;
            let stop = exchange.stop.clone();
            // Sockets retain the netns in which they were bound.
            exchange
                .workers
                .push(
                    thread::Builder::new()
                        .name("ix-stun".into())
                        .spawn(move || {
                            let mut packet = [0u8; 512];
                            while !stop.load(Ordering::Relaxed) {
                                match socket.recv_from(&mut packet) {
                                    Ok((n, src))
                                        if PEERS.contains(&src.ip().to_string().as_str())
                                            && n < packet.len() =>
                                    {
                                        if let Ok(out) = stun::decode_binding_request(&packet[..n])
                                            .and_then(|transaction| {
                                                stun::encode_binding_success(transaction, src)
                                            })
                                        {
                                            let _ = socket.send_to(&out, src);
                                        }
                                    }
                                    Err(e)
                                        if !matches!(
                                            e.kind(),
                                            io::ErrorKind::WouldBlock
                                                | io::ErrorKind::TimedOut
                                                | io::ErrorKind::Interrupted
                                        ) =>
                                    {
                                        break
                                    }
                                    _ => {}
                                }
                            }
                        })?,
                );
        }
        Ok(exchange)
    }
}
impl Drop for Exchange {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for h in self.workers.drain(..) {
            let _ = h.join();
        }
    }
}

fn reflected(sock: &UdpSocket, target: &str, expected_ip: &str) -> Result<SocketAddr> {
    let mut tx = [0; 12];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut tx)?;
    let target: SocketAddr = target.parse()?;
    let mut packet = [0; 512];
    sock.set_read_timeout(Some(Duration::from_millis(350)))?;
    for _ in 0..3 {
        sock.send_to(&stun::encode_binding_request(&tx), target)?;
        if let Ok((n, src)) = sock.recv_from(&mut packet) {
            if src == target {
                if let Ok(mapped) = stun::decode_binding_success(&packet[..n], &tx) {
                    ensure!(
                        mapped.ip().to_string() == expected_ip,
                        "unexpected mapping outside lab"
                    );
                    return Ok(mapped);
                }
            }
        }
    }
    bail!("no response from lab STUN {target} for {expected_ip}")
}

fn mapping(s: &UdpSocket, expected: &str) -> Result<[SocketAddr; 2]> {
    Ok([
        reflected(s, REFLECTORS[0], expected)?,
        reflected(s, REFLECTORS[1], expected)?,
    ])
}

fn received(s: &UdpSocket, source: SocketAddr, payload: &[u8]) -> bool {
    let mut data = [0; 64];
    matches!(s.recv_from(&mut data),Ok((n,src)) if src==source && &data[..n]==payload)
}

pub fn run(server: &Namespace, modes: &[String; 2]) -> Result<Value> {
    let phone = UdpSocket::bind("10.77.0.2:0")?;
    let public = modes[1] == "public_hub";
    let hub = server.run(|| {
        Ok(UdpSocket::bind(if public {
            "10.76.0.2:51820"
        } else {
            "10.76.0.2:0"
        })?)
    })?;
    let a = mapping(&phone, PEERS[0])?;
    let b = mapping(&hub, PEERS[1])?;
    let expected = if public {
        modes[0] != "udp_block"
    } else {
        modes.iter().all(|s| s == "direct_eim")
    };
    let mut to_hub = false;
    let mut to_phone = false;
    let mut token = [0; 24];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut token)?;
    for sock in [&phone, &hub] {
        sock.set_read_timeout(Some(Duration::from_millis(65)))?;
    }
    for _ in 0..4 {
        // A first unsolicited inbound datagram may be discarded on either side.
        phone.send_to(&token, b[0])?;
        if public {
            // The forwarded hub answers the source of the received packet.
            // A symmetric client can reach a server with a one-way mapping.
            let mut data = [0; 64];
            if let Ok((n, addr)) = hub.recv_from(&mut data) {
                if addr.ip() == a[0].ip() && data[..n] == token {
                    to_hub = true;
                    hub.send_to(&token, addr)?;
                }
            }
        } else {
            hub.send_to(&token, a[0])?;
            to_hub |= received(&hub, a[0], &token);
        }
        to_phone |= received(&phone, b[0], &token);
        if to_hub && to_phone {
            break;
        }
    }
    let mapping_ok = (a[0] == a[1]) == (modes[0] != "strict_sym")
        && (b[0] == b[1]) == (modes[1] != "strict_sym");
    Ok(json!({"ok":mapping_ok && (to_hub && to_phone)==expected,
        "modes":modes,"phone":a,"server":b,"mapping_ok":mapping_ok,
        "phone_to_server":to_hub,"server_to_phone":to_phone,"expected_direct":expected}))
}
