use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use iroh::protocol::{AcceptError, ProtocolHandler};
use iroh::{endpoint::Connection, EndpointId};
use nostr::prelude::PublicKey;
use reader_shared::enrollment::{self, APPROVED, DENIED, MAX_CERTIFICATES, UNAVAILABLE};
use reader_shared::pairing::Role;
use reader_shared::rendezvous::Descriptor;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::rendezvous::Allowlist;

pub struct Verifier {
    addr: SocketAddr,
    token: String,
}

impl std::fmt::Debug for Verifier {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output
            .debug_struct("Verifier")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl Verifier {
    pub fn load(path: &Path) -> Result<Option<Self>> {
        let value = match std::fs::read_to_string(path) {
            Ok(value) => value,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("read Android verifier settings"),
        };
        let (address, token) = value
            .trim()
            .split_once(' ')
            .context("missing Android verifier address or token")?;
        let addr: SocketAddr = address.parse()?;
        ensure!(
            addr.ip().is_loopback() || addr.ip() == IpAddr::V4(Ipv4Addr::new(10, 0, 2, 2)),
            "Android verifier must use the private host interface"
        );
        ensure!(
            token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "invalid Android verifier token"
        );
        Ok(Some(Self {
            addr,
            token: token.to_owned(),
        }))
    }

    async fn verify(&self, peer: Descriptor, challenge: [u8; 32], bytes: &[u8]) -> Result<u8> {
        let chain: Vec<String> = serde_json::from_slice(bytes)?;
        if !(2..=8).contains(&chain.len())
            || chain.iter().any(|part| {
                !(128..=8192).contains(&part.len())
                    || !part.bytes().all(|byte| byte.is_ascii_graphic())
            })
        {
            return Ok(DENIED);
        }
        let request = serde_json::to_vec(&serde_json::json!({
            "token": self.token,
            "device": Role::Device.encode(peer),
            "challenge": URL_SAFE_NO_PAD.encode(challenge),
            "chain": chain,
        }))?;
        let mut stream = TcpStream::connect(self.addr).await?;
        stream.write_u32(request.len().try_into()?).await?;
        stream.write_all(&request).await?;
        let status = stream.read_u8().await?;
        Ok(match status {
            APPROVED | DENIED => status,
            _ => UNAVAILABLE,
        })
    }
}

#[derive(Debug)]
pub struct Enrollment {
    pub server: EndpointId,
    pub allowed: Allowlist,
    pub verifier: Verifier,
    pub pending: Semaphore,
}

impl Enrollment {
    async fn enroll(&self, connection: Connection) -> Result<()> {
        let Ok(_permit) = self.pending.try_acquire() else {
            connection.close(2u32.into(), b"busy");
            return Ok(());
        };
        let (mut send, mut recv) =
            timeout(Duration::from_secs(4), connection.accept_bi()).await??;
        let mut public = [0; 32];
        timeout(Duration::from_secs(4), recv.read_exact(&mut public)).await??;
        let peer = Descriptor {
            iroh: connection.remote_id(),
            nostr: PublicKey::from_slice(&public)?,
        };
        let already_approved = self
            .allowed
            .read()
            .is_ok_and(|allowed| allowed.get(&peer.iroh) == Some(&peer));
        let nonce = rand::random::<[u8; 32]>();
        send.write_all(&nonce).await?;
        let bytes = timeout(Duration::from_secs(30), recv.read_to_end(MAX_CERTIFICATES)).await??;
        let mut status = if already_approved {
            APPROVED
        } else {
            timeout(
                Duration::from_secs(15),
                self.verifier.verify(
                    peer,
                    enrollment::challenge(nonce, self.server, peer.iroh, peer.nostr),
                    &bytes,
                ),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(UNAVAILABLE)
        };
        if status == APPROVED {
            status = match self.allowed.write() {
                Ok(mut allowed) => {
                    allowed.insert(peer.iroh, peer);
                    APPROVED
                }
                Err(_) => UNAVAILABLE,
            };
        }
        send.write_all(&[status]).await?;
        send.finish()?;
        let _ = timeout(Duration::from_secs(2), send.stopped()).await;
        Ok(())
    }
}

impl ProtocolHandler for Enrollment {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        if self.enroll(connection).await.is_err() {
            eprintln!("Android enrollment stream closed before verification");
        }
        Ok(())
    }
}
