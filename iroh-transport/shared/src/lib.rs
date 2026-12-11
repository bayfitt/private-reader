#![deny(unsafe_op_in_unsafe_fn)]

use anyhow::Result;
use iroh::endpoint::{presets, PortmapperConfig, RelayMode};
use iroh::{Endpoint, EndpointId, SecretKey};
use serde::{Deserialize, Serialize};

pub mod enrollment;
pub mod http;
pub mod identity;
pub mod pairing;
pub mod rendezvous;
pub mod updates;

pub const ALPN: &[u8] = b"app/sqlite-ro/1";
pub const MAX_PATH: usize = 16_384;
pub const MAX_REQUEST: usize = MAX_PATH + 32;
pub const MAX_BODY: usize = 12_000_000;
pub const MAX_REPLY: usize = MAX_BODY + 2048;

/// Pin the server identity supplied by the signed APK's configuration.
pub fn server_id(text: &str) -> Result<EndpointId> {
    Ok(text.trim().parse()?)
}

#[derive(Serialize, Deserialize)]
pub struct Read<'a> {
    #[serde(borrow)]
    pub target: &'a str,
}

#[derive(Serialize, Deserialize)]
pub struct Reply<'a> {
    pub code: u16,
    #[serde(borrow)]
    pub content_type: &'a str,
    #[serde(borrow, with = "serde_bytes")]
    pub body: &'a [u8],
}

pub async fn endpoint(key: SecretKey, relayless: bool) -> Result<Endpoint> {
    let builder = Endpoint::builder(presets::Minimal)
        .secret_key(key)
        .portmapper_config(PortmapperConfig::Disabled);
    let relay_mode = if relayless {
        RelayMode::Disabled
    } else {
        RelayMode::Default
    };
    Ok(builder.relay_mode(relay_mode).bind().await?)
}
