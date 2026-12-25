//! Root-signed, hub-bound rendezvous and relay configuration.
//!
//! This record is separate from `Bootstrap` so its fields do not alter the
//! positional postcard encoding of existing invites or endpoint leases.
use alloc::{string::String, vec::Vec};
use core::net::Ipv6Addr;
use serde::{Deserialize, Serialize};

use crate::{Bootstrap, Error, Key, Message};

pub const MAX_NOSTR_RELAYS: usize = 4;
pub const MAX_DERP_RELAYS: usize = 3;
pub const MAX_ROUTE_URL_BYTES: usize = 256;

/// Signed Nostr rendezvous peer and its bounded public WebSocket relay list.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct NostrRoute {
    pub peer: Key,
    pub relays: Vec<String>,
}

/// Public DERP transport identity of the hub side of the relay adapter.
/// This is intentionally separate from the WireGuard `Bootstrap::hub` key.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DerpRoute {
    pub url: String,
    pub peer: Key,
}

/// Signed optional route fallbacks for one exact hub/bootstrap generation.
/// The caller verifies with its already-pinned bootstrap root key.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RouteConfig {
    pub hub: Key,
    pub bootstrap_epoch: u64,
    pub expires: u64,
    pub nostr: Option<NostrRoute>,
    pub derp: Option<DerpRoute>,
}

impl Message for RouteConfig {
    const PURPOSE: u8 = 38;
}

impl RouteConfig {
    /// Verify the root signature and ensure this record belongs to the
    /// currently accepted bootstrap and has not expired.
    pub fn verify_for(
        data: &[u8],
        signer: &Key,
        bootstrap: &Bootstrap,
        now: u64,
    ) -> Result<Self, Error> {
        let config = Self::verify(data, signer)?;
        config.check_for(bootstrap, now)?;
        Ok(config)
    }

    pub fn check_for(&self, bootstrap: &Bootstrap, now: u64) -> Result<(), Error> {
        check_routes(
            self.hub,
            self.bootstrap_epoch,
            self.expires,
            self.nostr.as_ref(),
            self.derp.as_slice(),
            bootstrap,
            now,
        )
    }
}

/// Bounded relay list for the same root and bootstrap trust scope.
/// Purpose 38 remains readable so earlier signed profiles keep working.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RelayConfig {
    pub hub: Key,
    pub bootstrap_epoch: u64,
    pub expires: u64,
    pub nostr: Option<NostrRoute>,
    pub derp: Vec<DerpRoute>,
}

impl Message for RelayConfig {
    const PURPOSE: u8 = 39;
}

impl From<RouteConfig> for RelayConfig {
    fn from(config: RouteConfig) -> Self {
        Self {
            hub: config.hub,
            bootstrap_epoch: config.bootstrap_epoch,
            expires: config.expires,
            nostr: config.nostr,
            derp: config.derp.into_iter().collect(),
        }
    }
}

impl RelayConfig {
    pub fn verify_for(
        data: &[u8],
        signer: &Key,
        bootstrap: &Bootstrap,
        now: u64,
    ) -> Result<Self, Error> {
        if data.get(4) == Some(&RouteConfig::PURPOSE) {
            return RouteConfig::verify_for(data, signer, bootstrap, now).map(Into::into);
        }
        let config = Self::verify(data, signer)?;
        config.check_for(bootstrap, now)?;
        Ok(config)
    }

    pub fn check_for(&self, bootstrap: &Bootstrap, now: u64) -> Result<(), Error> {
        check_routes(
            self.hub,
            self.bootstrap_epoch,
            self.expires,
            self.nostr.as_ref(),
            &self.derp,
            bootstrap,
            now,
        )
    }
}

fn check_routes(
    hub: Key,
    bootstrap_epoch: u64,
    expires: u64,
    nostr: Option<&NostrRoute>,
    derp: &[DerpRoute],
    bootstrap: &Bootstrap,
    now: u64,
) -> Result<(), Error> {
    if hub == [0; 32] || hub != bootstrap.hub || bootstrap_epoch != bootstrap.epoch {
        return Err(Error::Identity);
    }
    if expires <= now || expires > bootstrap.expires {
        return Err(Error::Expired);
    }
    if derp.len() > MAX_DERP_RELAYS || (nostr.is_none() && derp.is_empty()) {
        return Err(Error::Format);
    }
    if let Some(nostr) = nostr {
        if nostr.peer == [0; 32] {
            return Err(Error::Identity);
        }
        if !(1..=MAX_NOSTR_RELAYS).contains(&nostr.relays.len()) {
            return Err(Error::Format);
        }
        for (i, relay) in nostr.relays.iter().enumerate() {
            if !valid_url(relay, "wss://", None) || nostr.relays[..i].contains(relay) {
                return Err(Error::Format);
            }
        }
    }
    for (i, relay) in derp.iter().enumerate() {
        if relay.peer == [0; 32] || relay.peer == hub {
            return Err(Error::Identity);
        }
        if !valid_url(&relay.url, "https://", Some("/derp"))
            || derp[..i].iter().any(|earlier| earlier.url == relay.url)
        {
            return Err(Error::Format);
        }
    }
    Ok(())
}

/// Validate a deliberately small URL subset without a `std` URL parser.
/// Credentials, query strings, fragments, percent escapes and non-ASCII bytes
/// are excluded so signed routing strings have a single, auditable shape.
fn valid_url(url: &str, scheme: &str, exact_path: Option<&str>) -> bool {
    if url.len() > MAX_ROUTE_URL_BYTES
        || url.is_empty()
        || !url.is_ascii()
        || url
            .bytes()
            .any(|b| b <= b' ' || b >= 0x7f || matches!(b, b'@' | b'?' | b'#' | b'%' | b'\\'))
    {
        return false;
    }
    let Some(rest) = url.strip_prefix(scheme) else {
        return false;
    };
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, Some(alloc::format!("/{path}"))),
        None => (rest, None),
    };
    if !valid_authority(authority) {
        return false;
    }
    match exact_path {
        Some(expected) => path.as_deref() == Some(expected),
        None => path
            .as_ref()
            .is_none_or(|path| path.starts_with('/') && !path.contains('?') && !path.contains('#')),
    }
}

fn valid_authority(authority: &str) -> bool {
    if authority.is_empty() || authority.contains(['@', '?', '#', '%', '\\']) {
        return false;
    }
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((address, suffix)) = bracketed.split_once(']') else {
            return false;
        };
        if address.parse::<Ipv6Addr>().is_err() {
            return false;
        }
        match suffix {
            "" => (None, None),
            suffix => match suffix.strip_prefix(':') {
                Some(port) => (None, Some(port)),
                None => return false,
            },
        }
    } else if let Some((host, port)) = authority.split_once(':') {
        if host.contains(':') {
            return false;
        }
        (Some(host), Some(port))
    } else {
        (Some(authority), None)
    };
    if let Some(host) = host {
        if host.is_empty()
            || host.len() > 253
            || host.starts_with('.')
            || host.ends_with('.')
            || host.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return false;
        }
    }
    if let Some(port) = port {
        if port.is_empty()
            || !port.bytes().all(|b| b.is_ascii_digit())
            || port.parse::<u16>().map_or(true, |port| port == 0)
        {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{public, Message};

    fn make_bootstrap(hub: Key, epoch: u64, expires: u64) -> Bootstrap {
        Bootstrap {
            epoch,
            expires,
            hub,
            primary: crate::Site {
                onion_id: [7; 32],
                lease_key: [8; 32],
            },
            standby: None,
        }
    }

    fn config(hub: Key, epoch: u64) -> RouteConfig {
        RouteConfig {
            hub,
            bootstrap_epoch: epoch,
            expires: 400,
            nostr: Some(NostrRoute {
                peer: [5; 32],
                relays: alloc::vec![
                    "wss://relay.example".into(),
                    "wss://relay.example:8443/reader".into(),
                ],
            }),
            derp: Some(DerpRoute {
                url: "https://derp.example:443/derp".into(),
                peer: [6; 32],
            }),
        }
    }

    #[test]
    fn signed_route_config_is_domain_separated_and_bootstrap_bound() {
        let seed = [9; 32];
        let hub = [3; 32];
        let bootstrap = make_bootstrap(hub, 12, 500);
        let config = config(hub, 12);
        let signed = config.sign(&seed).unwrap();
        assert_eq!(signed[4], RouteConfig::PURPOSE);
        assert_eq!(
            RouteConfig::verify_for(&signed, &public(&seed), &bootstrap, 200).unwrap(),
            config
        );

        let wrong_hub = make_bootstrap([4; 32], 12, 500);
        assert_eq!(
            RouteConfig::verify_for(&signed, &public(&seed), &wrong_hub, 200),
            Err(Error::Identity)
        );
        let wrong_epoch = make_bootstrap(hub, 13, 500);
        assert_eq!(
            RouteConfig::verify_for(&signed, &public(&seed), &wrong_epoch, 200),
            Err(Error::Identity)
        );

        let mut tampered = signed;
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert_eq!(
            RouteConfig::verify_for(&tampered, &public(&seed), &bootstrap, 200),
            Err(Error::Signature)
        );
    }

    #[test]
    fn route_config_rejects_expiry_and_unbounded_routes() {
        let hub = [3; 32];
        let bootstrap = make_bootstrap(hub, 12, 500);
        let mut value = config(hub, 12);
        value.expires = 200;
        assert_eq!(value.check_for(&bootstrap, 200), Err(Error::Expired));
        value.expires = 501;
        assert_eq!(value.check_for(&bootstrap, 200), Err(Error::Expired));

        value = config(hub, 12);
        value.nostr.as_mut().unwrap().relays = (0..=MAX_NOSTR_RELAYS)
            .map(|n| alloc::format!("wss://r{n}.example"))
            .collect();
        assert_eq!(value.check_for(&bootstrap, 200), Err(Error::Format));

        value = config(hub, 12);
        value.nostr.as_mut().unwrap().relays =
            alloc::vec!["wss://relay.example".into(), "wss://relay.example".into(),];
        assert_eq!(value.check_for(&bootstrap, 200), Err(Error::Format));

        value = config(hub, 12);
        value.nostr.as_mut().unwrap().relays = alloc::vec![alloc::format!(
            "wss://relay.example/{}",
            "x".repeat(MAX_ROUTE_URL_BYTES)
        )];
        assert_eq!(value.check_for(&bootstrap, 200), Err(Error::Format));
    }

    #[test]
    fn route_url_validation_requires_tls_canonical_path_and_safe_authority() {
        assert!(valid_url(
            "https://derp.example:443/derp",
            "https://",
            Some("/derp")
        ));
        assert!(valid_url(
            "https://[2001:db8::1]:443/derp",
            "https://",
            Some("/derp")
        ));
        assert!(valid_url("wss://relay.example/path", "wss://", None));
        for bad in [
            "http://derp.example/derp",
            "https://user@derp.example/derp",
            "https://derp.example/derp?token=x",
            "https://derp.example/derp#fragment",
            "https://derp.example/other",
            "https://derp.example:0/derp",
            "https://derp.example:abc/derp",
            "https://[not-ipv6]/derp",
            "wss://relay.example/#fragment",
        ] {
            let (scheme, path) = if bad.starts_with("wss://") {
                ("wss://", None)
            } else {
                ("https://", Some("/derp"))
            };
            assert!(!valid_url(bad, scheme, path), "accepted {bad}");
        }
    }

    #[test]
    fn route_config_requires_a_route_and_distinct_nonzero_derp_identity() {
        let hub = [3; 32];
        let bootstrap = make_bootstrap(hub, 12, 500);
        let mut value = config(hub, 12);
        value.nostr = None;
        value.derp = None;
        assert_eq!(value.check_for(&bootstrap, 200), Err(Error::Format));

        value = config(hub, 12);
        value.derp.as_mut().unwrap().peer = [0; 32];
        assert_eq!(value.check_for(&bootstrap, 200), Err(Error::Identity));
        value.derp.as_mut().unwrap().peer = hub;
        assert_eq!(value.check_for(&bootstrap, 200), Err(Error::Identity));
    }
}
