use iroh::EndpointId;
use nostr::prelude::PublicKey;
use sha2::{Digest, Sha256};

pub const ALPN: &[u8] = b"app/sqlite-ro/enroll/1";
pub const MAX_CERTIFICATES: usize = 20 * 1024;
pub const APPROVED: u8 = 1;
pub const DENIED: u8 = 2;
pub const UNAVAILABLE: u8 = 3;

/// Bind the attestation to this session and to both of its pinned identities.
pub fn challenge(
    nonce: [u8; 32],
    server: EndpointId,
    client: EndpointId,
    nostr: PublicKey,
) -> [u8; 32] {
    let mut input = Sha256::new();
    input.update(b"Private Reader Android enrollment v1\0");
    input.update(nonce);
    input.update(server.as_bytes());
    input.update(client.as_bytes());
    input.update(nostr.to_bytes());
    input.finalize().into()
}
