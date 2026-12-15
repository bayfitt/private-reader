//! Bounded restricted-onion transport for normal, end-to-end WireGuard datagrams.
use crate::{control::Controller, state::node_key};
use anyhow::{ensure, Result};
use control_proto::relay::{self, Auth};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{split, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::UdpSocket,
    sync::Semaphore,
    time::timeout,
};

pub const MAX_SESSIONS: usize = 8;
const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const SESSION_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const FRAME_HEADER: usize = 2;

pub fn limit() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(MAX_SESSIONS))
}

/// Authenticate a registered device before binding its fixed private UDP hop.
/// After the challenge, only length-framed WireGuard packets are accepted.
pub async fn serve<S>(app: Arc<Controller>, mut stream: S) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let authenticated = timeout(AUTH_TIMEOUT, authenticate(&app, &mut stream)).await;
    let Ok(Ok(true)) = authenticated else {
        return Ok(());
    };

    let local = SocketAddr::new(app.config.sync_bind.ip(), 0);
    let socket = match UdpSocket::bind(local).await {
        Ok(socket) => socket,
        Err(_) => {
            let _ = stream.write_all(&relay::UNAVAILABLE).await;
            return Ok(());
        }
    };
    let address = socket.local_addr()?;
    if !(32768..=60999).contains(&address.port()) || address.ip() != app.config.sync_bind.ip() {
        let _ = stream.write_all(&relay::UNAVAILABLE).await;
        return Ok(());
    }
    if socket.connect(app.config.sync_hub).await.is_err() {
        let _ = stream.write_all(&relay::UNAVAILABLE).await;
        return Ok(());
    }
    stream.write_all(&relay::ACCEPTED).await?;
    stream.flush().await?;

    let (read, write) = split(stream);
    timeout(SESSION_TIMEOUT, bridge(read, write, socket)).await??;
    Ok(())
}

async fn authenticate<S>(app: &Controller, stream: &mut S) -> Result<bool>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let nonce = crate::state::random()?;
    stream.write_all(&relay::CHALLENGE).await?;
    stream.write_all(&nonce).await?;
    stream.flush().await?;

    let mut header = [0; FRAME_HEADER];
    if stream.read_exact(&mut header).await.is_err() {
        return Ok(false);
    }
    let length = usize::from(u16::from_be_bytes(header));
    if !(69..=control_proto::MAX_FRAME).contains(&length) {
        let _ = stream.write_all(&relay::DENIED).await;
        return Ok(false);
    }
    let mut frame = vec![0; length];
    if stream.read_exact(&mut frame).await.is_err() {
        return Ok(false);
    }
    let auth = match Auth::parse(&frame) {
        Ok(auth)
            if auth.nonce == nonce
                && auth.hub == node_key(&app.config.hub_key).unwrap_or([0; 32]) =>
        {
            auth
        }
        _ => {
            let _ = stream.write_all(&relay::DENIED).await;
            return Ok(false);
        }
    };
    match app.relay_authorized(auth.machine, auth.node) {
        Ok(true) => Ok(true),
        Ok(false) => {
            let _ = stream.write_all(&relay::DENIED).await;
            Ok(false)
        }
        Err(_) => {
            let _ = stream.write_all(&relay::UNAVAILABLE).await;
            Ok(false)
        }
    }
}

async fn bridge<R, W>(read: R, write: W, socket: UdpSocket) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let socket = Arc::new(socket);
    let from_udp = socket.clone();
    let to_udp = socket;

    let stream_to_udp = async {
        let mut read = read;
        let mut header = [0; FRAME_HEADER];
        loop {
            timeout(IDLE_TIMEOUT, read.read_exact(&mut header)).await??;
            let length = usize::from(u16::from_be_bytes(header));
            ensure!(
                (relay::MIN_WG_DATAGRAM..=relay::MAX_WG_DATAGRAM).contains(&length),
                "invalid WireGuard stream frame length"
            );
            let mut packet = vec![0; length];
            timeout(IDLE_TIMEOUT, read.read_exact(&mut packet)).await??;
            ensure!(
                relay::valid_wireguard_datagram(&packet),
                "invalid WireGuard stream packet"
            );
            timeout(IDLE_TIMEOUT, to_udp.send(&packet)).await??;
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };

    let udp_to_stream = async {
        let mut write = write;
        let mut packet = vec![0; relay::MAX_WG_DATAGRAM + 1];
        loop {
            let length = timeout(IDLE_TIMEOUT, from_udp.recv(&mut packet)).await??;
            if !relay::valid_wireguard_datagram(&packet[..length]) {
                continue;
            }
            let header = u16::try_from(length)
                .map_err(|_| anyhow::anyhow!("oversized WireGuard datagram"))?
                .to_be_bytes();
            timeout(IDLE_TIMEOUT, write.write_all(&header)).await??;
            timeout(IDLE_TIMEOUT, write.write_all(&packet[..length])).await??;
            timeout(IDLE_TIMEOUT, write.flush()).await??;
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };

    tokio::select! {
        result = stream_to_udp => result,
        result = udp_to_stream => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::duplex, net::UdpSocket};

    #[tokio::test]
    async fn bridge_preserves_wireguard_datagrams_in_both_directions() -> Result<()> {
        let hub = UdpSocket::bind("127.0.0.1:0").await?;
        let relay = UdpSocket::bind("127.0.0.1:0").await?;
        relay.connect(hub.local_addr()?).await?;
        let relay_address = relay.local_addr()?;
        let (client, server) = duplex(256 * 1024);
        let bridge = tokio::spawn(async move {
            let (read, write) = split(server);
            bridge(read, write, relay).await
        });

        let (mut client_read, mut client_write) = split(client);
        let mut outgoing = vec![0; 148];
        outgoing[..4].copy_from_slice(&1u32.to_le_bytes());
        client_write
            .write_all(&(outgoing.len() as u16).to_be_bytes())
            .await?;
        client_write.write_all(&outgoing).await?;
        client_write.flush().await?;
        let mut received = [0; 256];
        let n = timeout(Duration::from_secs(1), hub.recv(&mut received)).await??;
        assert_eq!(&received[..n], outgoing);

        let mut response = vec![0; 92];
        response[..4].copy_from_slice(&2u32.to_le_bytes());
        hub.send_to(&response, relay_address).await?;
        let mut header = [0; 2];
        timeout(Duration::from_secs(1), client_read.read_exact(&mut header)).await??;
        let size = usize::from(u16::from_be_bytes(header));
        let mut delivered = vec![0; size];
        client_read.read_exact(&mut delivered).await?;
        assert_eq!(delivered, response);

        drop(client_write);
        drop(client_read);
        let _ = timeout(Duration::from_secs(1), bridge).await;
        Ok(())
    }
}
