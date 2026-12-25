// SPDX-License-Identifier: 0BSD
//! Narrow Tailscale DERP packet transport for the Reader control/data path.
//!
//! TLS server identity is authenticated with normal WebPKI roots and the URL
//! hostname. The DERP client identity is a Tailscale `NodeKeyPair`; its public
//! `NodePublicKey` is the source identity reported by DERP. A deployment may
//! intentionally reuse its WireGuard node keypair for this identity, as
//! Tailscale does. If it provisions a separate DERP keypair, signed bootstrap
//! configuration must bind that DERP public key to the corresponding
//! WireGuard node. This crate does not create a WireGuard tunnel or change its
//! identity or PSK: callers pass encrypted WireGuard packets unchanged.
//!
//! The caller supplies the current authorized peer membership at each send or
//! receive operation so a broker can use a fresh active-peer snapshot, while a
//! Reader can use a singleton set containing only its hub.

#![forbid(unsafe_code)]

use std::{collections::HashSet, future::Future, time::Duration};

use thiserror::Error;
use tokio::time;
use ts_derp::{Client, DefaultClient};
use url::Url;
use zeroize::Zeroize;

pub use ts_keys::{NodeKeyPair, NodePublicKey};

/// Construct a Tailscale NodeKeyPair from its 32-byte X25519 private key.
///
/// This supports deliberate reuse of the BoringTun node identity. The input
/// copy is zeroized before return; the returned key type zeroizes its private
/// material when dropped.
pub fn node_key_pair_from_private_bytes(mut private_bytes: [u8; 32]) -> NodeKeyPair {
    let key_pair = ts_keys::Export::<NodeKeyPair>::from_bytes(private_bytes).import();
    private_bytes.zeroize();
    key_pair
}

/// Construct a DERP/Tailscale public node identity from its 32-byte encoding.
pub fn node_public_key_from_bytes(public_bytes: [u8; 32]) -> NodePublicKey {
    NodePublicKey::from_bytes(public_bytes)
}

/// Maximum encrypted packet payload allowed by a DERP `SendPacket` frame.
/// DERP limits the complete frame body to 64 KiB; the body also carries the
/// 32-byte destination `NodePublicKey`.
pub const MAX_ENCRYPTED_PACKET_BYTES: usize =
    ts_derp::frame::MAX_PACKET_SIZE - std::mem::size_of::<NodePublicKey>();

/// Maximum accepted peer count for one membership snapshot.
pub const MAX_MEMBERSHIP_PEERS: usize = 4096;

const MIN_BUDGET: Duration = Duration::from_millis(1);
const MAX_BUDGET: Duration = Duration::from_secs(60);

/// Errors from validating or using the DERP packet transport.
#[derive(Debug, Error)]
pub enum Error {
    /// URL must be an HTTPS URL to the DERP endpoint without credentials,
    /// query, or fragment.
    #[error("DERP URL must be https://host[:port]/derp without credentials, query, or fragment")]
    InvalidUrl,
    /// Operation budget must be between one millisecond and sixty seconds.
    #[error("DERP operation budget must be between 1 ms and 60 s")]
    InvalidBudget,
    /// The bounded operation did not finish before its deadline.
    #[error("DERP operation timed out")]
    Timeout,
    /// HTTP server did not return a valid DERP protocol upgrade.
    #[error("DERP HTTP upgrade was rejected")]
    UpgradeRejected,
    /// A peer membership set is empty, too large, or contains duplicate keys.
    #[error("invalid DERP peer membership")]
    InvalidMembership,
    /// The destination is absent from the current signed peer membership.
    #[error("DERP destination is not in the authorized peer membership")]
    UnauthorizedDestination,
    /// The DERP-reported source is absent from the current signed membership.
    #[error("DERP source is not in the authorized peer membership")]
    UnauthorizedSource,
    /// The expected pinned source was not present in the current signed set.
    #[error("pinned DERP peer is not in the authorized peer membership")]
    PinnedPeerNotMember,
    /// The DERP-reported source does not match the expected pinned peer.
    #[error("DERP source did not match the pinned peer")]
    WrongSource,
    /// Packet is empty or exceeds the DERP frame limit.
    #[error("encrypted WireGuard packet is empty or exceeds the DERP frame limit")]
    InvalidPacketLength,
    /// HTTP/TLS connection, request, or upgrade failed.
    #[error("DERP HTTPS transport failed: {0}")]
    Http(#[from] ts_http_util::Error),
    /// DERP protocol handshake or packet framing failed.
    #[error("DERP protocol failed: {0}")]
    Protocol(#[from] ts_derp::Error),
}

/// Snapshot of authorized DERP peer identities from signed configuration or
/// the broker's active peer table.
#[derive(Clone, Debug)]
pub struct PeerSet {
    members: HashSet<NodePublicKey>,
}

impl PeerSet {
    /// Build a nonempty, bounded set of distinct peer identities.
    pub fn new(members: impl IntoIterator<Item = NodePublicKey>) -> Result<Self, Error> {
        let mut set = HashSet::new();
        for member in members {
            if set.len() >= MAX_MEMBERSHIP_PEERS || !set.insert(member) {
                return Err(Error::InvalidMembership);
            }
        }
        if set.is_empty() {
            return Err(Error::InvalidMembership);
        }
        Ok(Self { members: set })
    }

    /// Create a singleton peer set, suitable for a Reader pinned to its hub.
    pub fn single(member: NodePublicKey) -> Self {
        Self {
            members: HashSet::from([member]),
        }
    }

    /// Return whether this snapshot authorizes a node identity.
    pub fn contains(&self, member: &NodePublicKey) -> bool {
        self.members.contains(member)
    }

    /// Number of authorized node identities in this snapshot.
    pub fn len(&self) -> usize {
        self.members.len()
    }

    /// Whether this peer snapshot contains no identities.
    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }
}

/// One encrypted packet delivered by a DERP peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceivedPacket {
    /// DERP's source NodePublic identity. WireGuard authentication remains
    /// mandatory before a caller accepts or delivers the packet.
    pub source: NodePublicKey,
    /// Opaque encrypted WireGuard datagram bytes.
    pub encrypted_bytes: Vec<u8>,
}

/// Connected DERP client with bounded packet operations.
pub struct DerpTransport {
    client: DefaultClient,
    identity: NodePublicKey,
    budget: Duration,
}

impl DerpTransport {
    /// Connect to an HTTPS DERP endpoint using production WebPKI validation.
    ///
    /// The URL must use `/derp`; `budget` applies to TLS, HTTP upgrade, and
    /// DERP's authenticated ClientInfo handshake as one bounded operation.
    /// No insecure TLS mode is compiled or available from this crate.
    pub async fn connect(
        identity: NodeKeyPair,
        endpoint: &str,
        budget: Duration,
    ) -> Result<Self, Error> {
        let budget = checked_budget(budget)?;
        let endpoint = parse_endpoint(endpoint)?;
        let public = identity.public;

        let connected = with_budget(budget, async {
            let http =
                ts_http_util::http1::connect_tls::<ts_http_util::EmptyBody>(&endpoint).await?;
            let request = ts_http_util::make_upgrade_req(
                &endpoint,
                "DERP",
                std::iter::empty::<(ts_http_util::HeaderName, ts_http_util::HeaderValue)>(),
            )?;
            let response = ts_http_util::Client::send(&http, request).await?;
            if !is_derp_upgrade(response.status(), response.headers()) {
                return Err(Error::UpgradeRejected);
            }
            let upgraded = ts_http_util::do_upgrade(response)
                .await
                .map_err(ts_http_util::Error::from)?;
            let client = Client::handshake(upgraded, &identity).await?;
            Ok::<DefaultClient, Error>(client)
        })
        .await?;

        Ok(Self {
            client: connected,
            identity: public,
            budget,
        })
    }

    /// The DERP NodePublic identity used for this connection.
    pub fn identity(&self) -> NodePublicKey {
        self.identity
    }

    /// Send an opaque encrypted WireGuard packet to an authorized member.
    pub async fn send(
        &self,
        peer: NodePublicKey,
        membership: &PeerSet,
        encrypted_bytes: &[u8],
    ) -> Result<(), Error> {
        check_packet(encrypted_bytes)?;
        if !membership.contains(&peer) {
            return Err(Error::UnauthorizedDestination);
        }
        with_budget(self.budget, async {
            self.client
                .send_one(peer, encrypted_bytes)
                .await
                .map_err(Error::from)
        })
        .await?;
        Ok(())
    }

    /// Receive one packet from any currently authorized member.
    ///
    /// This is intended for the broker, whose signed active membership set can
    /// contain multiple clients. The returned source still must pass the
    /// BoringTun/WireGuard authenticator before its plaintext is trusted.
    pub async fn recv_member(&self, membership: &PeerSet) -> Result<ReceivedPacket, Error> {
        let (source, encrypted_bytes) = self.recv_bounded().await?;
        if !membership.contains(&source) {
            return Err(Error::UnauthorizedSource);
        }
        Ok(ReceivedPacket {
            source,
            encrypted_bytes,
        })
    }

    /// Receive one packet only from `pinned_peer`, suitable for the Reader's
    /// single-hub topology.
    pub async fn recv_from(
        &self,
        pinned_peer: NodePublicKey,
        membership: &PeerSet,
    ) -> Result<Vec<u8>, Error> {
        if !membership.contains(&pinned_peer) {
            return Err(Error::PinnedPeerNotMember);
        }
        let (source, encrypted_bytes) = self.recv_bounded().await?;
        if source != pinned_peer {
            return Err(Error::WrongSource);
        }
        Ok(encrypted_bytes)
    }

    async fn recv_bounded(&self) -> Result<(NodePublicKey, Vec<u8>), Error> {
        let (source, packet) = with_budget(self.budget, async {
            self.client.recv_one().await.map_err(Error::from)
        })
        .await?;
        let encrypted_bytes = packet.as_ref();
        check_packet(encrypted_bytes)?;
        Ok((source, encrypted_bytes.to_vec()))
    }
}

fn checked_budget(budget: Duration) -> Result<Duration, Error> {
    if !(MIN_BUDGET..=MAX_BUDGET).contains(&budget) {
        return Err(Error::InvalidBudget);
    }
    Ok(budget)
}

fn parse_endpoint(endpoint: &str) -> Result<Url, Error> {
    let url = Url::parse(endpoint).map_err(|_| Error::InvalidUrl)?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || url.path() != "/derp"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
    {
        return Err(Error::InvalidUrl);
    }
    Ok(url)
}

fn is_derp_upgrade(status: ts_http_util::StatusCode, headers: &ts_http_util::HeaderMap) -> bool {
    status == ts_http_util::StatusCode::SWITCHING_PROTOCOLS
        && header_has_token(headers.get("upgrade"), "derp")
        && header_has_token(headers.get("connection"), "upgrade")
}

fn header_has_token(value: Option<&ts_http_util::HeaderValue>, expected: &str) -> bool {
    value
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(',')
                .map(str::trim)
                .any(|token| token.eq_ignore_ascii_case(expected))
        })
}

async fn with_budget<T>(
    budget: Duration,
    operation: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    time::timeout(checked_budget(budget)?, operation)
        .await
        .map_err(|_| Error::Timeout)?
}

fn check_packet(encrypted_bytes: &[u8]) -> Result<(), Error> {
    if encrypted_bytes.is_empty() || encrypted_bytes.len() > MAX_ENCRYPTED_PACKET_BYTES {
        return Err(Error::InvalidPacketLength);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_requires_https_derp_path_without_ambient_url_data() {
        assert!(parse_endpoint("https://derp.example.net/derp").is_ok());
        assert!(parse_endpoint("https://derp.example.net:8443/derp").is_ok());
        for invalid in [
            "http://derp.example.net/derp",
            "https://user@derp.example.net/derp",
            "https://derp.example.net/",
            "https://derp.example.net/derp?token=x",
            "https://derp.example.net/derp#fragment",
            "https://derp.example.net:0/derp",
        ] {
            assert!(parse_endpoint(invalid).is_err(), "accepted {invalid}");
        }
    }

    #[test]
    fn operation_budget_is_nonzero_and_bounded() {
        assert_eq!(
            checked_budget(Duration::from_millis(1)).unwrap(),
            Duration::from_millis(1)
        );
        assert_eq!(
            checked_budget(Duration::from_secs(60)).unwrap(),
            Duration::from_secs(60)
        );
        assert!(checked_budget(Duration::ZERO).is_err());
        assert!(checked_budget(Duration::from_micros(999)).is_err());
        assert!(checked_budget(Duration::from_secs(61)).is_err());
    }

    #[tokio::test]
    async fn bounded_operations_return_timeout() {
        let result = with_budget(Duration::from_millis(1), async {
            time::sleep(Duration::from_millis(25)).await;
            Ok::<(), Error>(())
        })
        .await;
        assert!(matches!(result, Err(Error::Timeout)));
    }

    #[test]
    fn membership_is_nonempty_unique_and_bounded() {
        assert!(PeerSet::new(std::iter::empty::<NodePublicKey>()).is_err());
        let peer = NodePublicKey::random();
        assert!(PeerSet::new([peer, peer]).is_err());
        let one = PeerSet::single(peer);
        assert!(one.contains(&peer));
        assert_eq!(one.len(), 1);
        assert!(!one.is_empty());
    }

    #[test]
    fn packet_length_is_checked_before_derp_io() {
        assert!(check_packet(b"encrypted-wireguard").is_ok());
        assert!(check_packet(&[]).is_err());
        let too_large = vec![0; MAX_ENCRYPTED_PACKET_BYTES + 1];
        assert!(check_packet(&too_large).is_err());
    }

    #[test]
    fn upgrade_accepts_only_status_and_both_required_tokens() {
        use ts_http_util::{HeaderMap, HeaderValue, StatusCode};

        let mut headers = HeaderMap::new();
        headers.insert("upgrade", HeaderValue::from_static("h2, DERP"));
        headers.insert(
            "connection",
            HeaderValue::from_static("keep-alive, Upgrade"),
        );
        assert!(is_derp_upgrade(StatusCode::SWITCHING_PROTOCOLS, &headers));
        assert!(!is_derp_upgrade(StatusCode::OK, &headers));
        headers.insert("upgrade", HeaderValue::from_static("websocket"));
        assert!(!is_derp_upgrade(StatusCode::SWITCHING_PROTOCOLS, &headers));
    }
}
