use crate::rendezvous::Descriptor;
use anyhow::{ensure, Context, Result};
use iroh::{RelayUrl, TransportAddr};
use std::net::SocketAddr;

#[derive(Clone, Copy)]
pub enum Role {
    Server,
    Device,
}

impl Role {
    fn prefix(self) -> &'static str {
        match self {
            Self::Server => "private-reader:1:server:",
            Self::Device => "private-reader:1:device:",
        }
    }

    pub fn encode(self, keys: Descriptor) -> String {
        format!("{}{}:{}", self.prefix(), keys.iroh, keys.nostr.to_hex())
    }

    pub fn decode(self, code: &str) -> Result<Descriptor> {
        let keys = code
            .trim()
            .strip_prefix(self.prefix())
            .with_context(|| match self {
                Self::Server => "expected a Private Reader server pairing code",
                Self::Device => "expected a Private Reader device pairing code",
            })?;
        let (iroh, nostr) = keys
            .split_once(':')
            .context("pairing code needs two public keys")?;
        ensure!(
            [iroh, nostr]
                .iter()
                .all(|key| key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit())),
            "pairing code contains an invalid public key"
        );
        let keys: Descriptor = format!("{iroh} {nostr}").parse()?;
        keys.nostr.xonly().context("invalid Nostr public key")?;
        Ok(keys)
    }
}

/// Existing apps can still pass the configured two-key descriptor.
pub fn server_pin(value: &str) -> Result<Descriptor> {
    if value.trim_start().starts_with("private-reader:") {
        Role::Server.decode(value)
    } else {
        value.parse()
    }
}

pub fn manual_transport(value: &str) -> Result<TransportAddr> {
    let value = value.trim();
    let help = "Enter an IP address with a port, or an HTTPS Iroh relay URL.";
    if let Ok(address) = value.parse::<SocketAddr>() {
        ensure!(
            !address.ip().is_unspecified() && address.port() != 0,
            "{help}"
        );
        return Ok(TransportAddr::Ip(address));
    }
    let relay: RelayUrl = value.parse().context(help)?;
    ensure!(
        relay.scheme() == "https"
            && relay.has_host()
            && relay.username().is_empty()
            && relay.password().is_none()
            && relay.query().is_none()
            && relay.fragment().is_none(),
        "{help}"
    );
    Ok(TransportAddr::Relay(relay))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rendezvous::descriptor;
    use iroh::SecretKey;

    #[test]
    fn role_and_version_are_checked_before_accepting_keys() -> Result<()> {
        let keys = descriptor(&SecretKey::from_bytes(&[42; 32]))?;
        let server = Role::Server.encode(keys);
        let device = Role::Device.encode(keys);
        assert_eq!(server_pin(&keys.to_string())?, keys);
        assert_eq!(server_pin(&format!(" {server}\r\n"))?, keys);
        assert_eq!(Role::Device.decode(&device)?, keys);
        assert!(server_pin(&device).is_err());
        assert!(Role::Device.decode(&server).is_err());
        assert!(Role::Server.decode(&server.replace(":1:", ":2:")).is_err());
        assert!(Role::Server.decode(&format!("{server}:extra")).is_err());
        assert!(Role::Server.decode(&server[..server.len() - 1]).is_err());
        let invalid_x = format!("{}{}:{}", Role::Server.prefix(), keys.iroh, "f".repeat(64));
        assert!(Role::Server.decode(&invalid_x).is_err());
        Ok(())
    }
}
