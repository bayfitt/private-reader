//! STUN Binding discovery over a caller-owned, already-bound UDP socket.
//!
//! The caller supplies a numeric server address. This helper never resolves a
//! hostname, connects the socket, or binds a replacement socket.

use anyhow::{anyhow, Result};
use control_proto::stun::{
    decode_binding_success, encode_binding_request, StunError, TransactionId,
};
use std::{cmp::min, net::SocketAddr, time::Duration};
use tokio::{
    net::UdpSocket,
    time::{self, Instant},
};

const ATTEMPTS: usize = 3;
const ATTEMPT_WINDOW: Duration = Duration::from_millis(300);
const TOTAL_DEADLINE: Duration = Duration::from_millis(900);

/// Discover the mapped UDP address using the supplied, already-bound socket.
///
/// The remote source must exactly match `server`; responses with a different
/// transaction ID are ignored. I/O is bounded by one 900 ms total deadline.
/// The caller must serialize reads from `socket` while this operation runs.
pub async fn discover_mapped_addr(socket: &UdpSocket, server: SocketAddr) -> Result<SocketAddr> {
    let deadline = Instant::now() + TOTAL_DEADLINE;
    let mut transaction_id: TransactionId = [0; 12];
    getrandom::fill(&mut transaction_id).map_err(|_| anyhow!("secure randomness unavailable"))?;
    let request = encode_binding_request(&transaction_id);
    let mut buffer = [0u8; 2048];

    for _ in 0..ATTEMPTS {
        if Instant::now() >= deadline {
            break;
        }
        match time::timeout_at(deadline, socket.send_to(&request, server)).await {
            Ok(Ok(sent)) if sent == request.len() => {}
            Ok(Ok(_)) => return Err(anyhow!("short STUN request send")),
            Ok(Err(error)) => return Err(error.into()),
            Err(_) => break,
        }
        let attempt_deadline = min(deadline, Instant::now() + ATTEMPT_WINDOW);
        loop {
            let received = time::timeout_at(attempt_deadline, socket.recv_from(&mut buffer)).await;
            let (length, source) = match received {
                Ok(Ok(value)) => value,
                Ok(Err(error)) => return Err(error.into()),
                Err(_) => break,
            };
            if source != server {
                continue;
            }
            if length == buffer.len() {
                return Err(anyhow!("STUN response exceeds receive limit"));
            }
            match decode_binding_success(&buffer[..length], &transaction_id) {
                Ok(mapped) => return Ok(mapped),
                Err(StunError::Transaction) => continue,
                Err(error) => return Err(anyhow!("STUN response rejected: {error:?}")),
            }
        }
    }
    Err(anyhow!("STUN discovery timed out"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use control_proto::stun::{decode_binding_request, encode_binding_success};
    use std::net::{IpAddr, Ipv4Addr};

    #[tokio::test]
    async fn uses_the_supplied_socket_and_checks_server_source() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let attacker = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let original_local = client.local_addr().unwrap();
        assert!(client.peer_addr().is_err());
        let server_addr = server.local_addr().unwrap();
        let expected = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 42)), 51820);

        let server_task = tokio::spawn(async move {
            let mut packet = [0u8; 128];
            let (length, source) = server.recv_from(&mut packet).await.unwrap();
            let txid = decode_binding_request(&packet[..length]).unwrap();
            let response = encode_binding_success(txid, expected).unwrap();
            // Neither a correct packet from another source nor a wrong
            // transaction from the expected source can finish discovery.
            attacker.send_to(&response, source).await.unwrap();
            let wrong_txid = [0xabu8; 12];
            let unsolicited = encode_binding_success(wrong_txid, expected).unwrap();
            server.send_to(&unsolicited, source).await.unwrap();
            server.send_to(&response, source).await.unwrap();
        });

        let mapped = discover_mapped_addr(&client, server_addr).await.unwrap();
        server_task.await.unwrap();
        assert_eq!(mapped, expected);
        assert_eq!(client.local_addr().unwrap(), original_local);
        assert!(client.peer_addr().is_err());
    }
}
