//! Signed, per-install offline bootstrap. Never display or log this object.
//! The APK signature pins the initial root. A rotation must authenticate under
//! that SAME root, name the same WireGuard hub, and advance its signed epoch.
use anyhow::{Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as URL};
use control_proto::punch::Paths;
use control_proto::{Bootstrap, Key, Message, public};
use safelog::DisplayRedacted;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use tor_hscrypto::pk::HsId;
use zeroize::Zeroize;

const URI: &str = "private-reader:4:invite:";
pub const MAX_BUNDLE: usize = 8192;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    version: u8,
    max_uses: u8,
    serial: String,
    root: String,
    hub: String,
    onion: String,
    discovery_key: String,
    token: Option<String>,
    endpoints: Vec<SocketAddr>,
    bootstrap: String,
    proof: String,
}
impl Drop for Bundle {
    fn drop(&mut self) {
        self.discovery_key.zeroize();
        self.token.zeroize();
    }
}

#[derive(Serialize, Deserialize)]
struct Authorization {
    max_uses: u8,
    serial: String,
    bootstrap_hash: Key,
    discovery_hash: Key,
    token_hash: Key,
    endpoints: Vec<SocketAddr>,
}
impl Message for Authorization {
    const PURPOSE: u8 = 20;
}

/// New credential purpose inside the unchanged v4 invitation container.
/// No unsigned URL, DNS override, or phone-provided STUN server is accepted.
#[derive(Serialize, Deserialize)]
struct Coordinated {
    auth: Authorization,
    servers: Paths,
}
impl Message for Coordinated {
    const PURPOSE: u8 = 26;
}

pub struct Pairing {
    pub servers: Option<Paths>,
    bundle: Bundle,
    pub root: Key,
    pub profile: Bootstrap,
    pub signed: Vec<u8>,
    pub discovery: Key,
    pub token: Option<Key>,
}
impl Drop for Pairing {
    fn drop(&mut self) {
        self.discovery.zeroize();
        self.token.zeroize();
    }
}

pub fn key(s: &str) -> Result<Key> {
    let mut bytes = [0; 32];
    hex::decode_to_slice(s, &mut bytes).map_err(|_| anyhow!("invalid key"))?;
    Ok(bytes)
}

fn hash(data: &[u8]) -> Key {
    Sha256::digest(data).into()
}

// Match the broker's public serial: hash the ASCII token spelling, including
// its prefix, and expose the first 12 digest bytes as uppercase hex.
fn apk_serial(token: &Key) -> String {
    let encoded = zeroize::Zeroizing::new(hex::encode(token));
    let credential = zeroize::Zeroizing::new(format!("reader-{}", &*encoded));
    let digest = Sha256::digest(credential.as_bytes());
    hex::encode_upper(&digest[..12])
}

pub fn check_endpoints(addresses: &[SocketAddr]) -> Result<()> {
    ensure!(
        !addresses.is_empty() && addresses.len() <= 2,
        "expected one or two endpoints"
    );
    let mut v4 = false;
    let mut v6 = false;
    for a in addresses {
        ensure!(
            a.port() == 51820 && !a.ip().is_multicast() && !a.ip().is_unspecified(),
            "invalid hub endpoint"
        );
        match a {
            SocketAddr::V4(ip) => {
                ensure!(!v4 && !ip.ip().is_broadcast(), "invalid IPv4 endpoint");
                v4 = true;
            }
            SocketAddr::V6(ip) => {
                ensure!(
                    !v6 && ip.scope_id() == 0
                        && ip.flowinfo() == 0
                        && ip.ip().to_ipv4_mapped().is_none()
                        && !ip.ip().is_unicast_link_local(),
                    "invalid IPv6 endpoint"
                );
                v6 = true;
            }
        }
    }
    Ok(())
}

impl Pairing {
    // Used solely by the offline minting tool. No signing seed goes into the APK.
    pub fn issue(
        seed: &Key,
        profile: Bootstrap,
        discovery: Key,
        token: Key,
        endpoints: Vec<SocketAddr>,
    ) -> Result<Self> {
        Self::issue_with_servers(seed, profile, discovery, token, endpoints, Paths::default())
    }
    pub fn issue_with_servers(
        seed: &Key,
        profile: Bootstrap,
        discovery: Key,
        token: Key,
        mut endpoints: Vec<SocketAddr>,
        servers: Paths,
    ) -> Result<Self> {
        ensure!(servers.valid(), "invalid STUN address");
        endpoints.sort_by_key(|ip| ip.is_ipv4());
        let signed = profile
            .sign(seed)
            .map_err(|_| anyhow!("bootstrap signing failed"))?;
        // The broker's registry consumes its digest in the device transaction.
        // This signed field declares that fixed policy, it cannot override it.
        let auth = Authorization {
            max_uses: 1,
            serial: apk_serial(&token),
            bootstrap_hash: hash(&signed),
            discovery_hash: hash(&discovery),
            token_hash: hash(&token),
            endpoints: endpoints.clone(),
        };
        let bundle = Bundle {
            version: 4,
            max_uses: auth.max_uses,
            serial: auth.serial.clone(),
            root: hex::encode(public(seed)),
            hub: hex::encode(profile.hub),
            onion: HsId::from(profile.primary.onion_id)
                .display_unredacted()
                .to_string(),
            discovery_key: hex::encode(discovery),
            token: Some(hex::encode(token)),
            endpoints,
            bootstrap: URL.encode(&signed),
            proof: URL.encode(
                Coordinated { auth, servers }
                    .sign(seed)
                    .map_err(|_| anyhow!("authorization signing failed"))?,
            ),
        };
        Self::verify(bundle)
    }
    pub fn parse(input: &str) -> Result<Self> {
        ensure!(input.len() <= MAX_BUNDLE, "invite too long");
        let input = input.trim();
        let data = zeroize::Zeroizing::new(if let Some(uri) = input.strip_prefix(URI) {
            URL.decode(uri).map_err(|_| anyhow!("invalid invite URI"))?
        } else {
            input.as_bytes().to_vec()
        });
        // Avoid serde errors that may quote private input.
        Self::verify(serde_json::from_slice(&data).map_err(|_| anyhow!("invalid invite bundle"))?)
    }
    fn verify(bundle: Bundle) -> Result<Self> {
        ensure!(bundle.version == 4, "unsupported invite format");
        let root = key(&bundle.root)?;
        let signed = URL.decode(&bundle.bootstrap)?;
        let profile =
            Bootstrap::verify(&signed, &root).map_err(|_| anyhow!("bad bootstrap signature"))?;
        let bytes = URL.decode(&bundle.proof)?;
        let (proof, servers) = if bytes.get(4) == Some(&Coordinated::PURPOSE) {
            let signed = Coordinated::verify(&bytes, &root)
                .map_err(|_| anyhow!("bad invitation signature"))?;
            ensure!(signed.servers.valid(), "invalid signed STUN address");
            (signed.auth, Some(signed.servers))
        } else {
            (
                Authorization::verify(&bytes, &root)
                    .map_err(|_| anyhow!("bad invitation signature"))?,
                None,
            )
        };
        let discovery = key(&bundle.discovery_key)?;
        let token = bundle.token.as_deref().map(key).transpose()?;
        let onion: HsId = bundle
            .onion
            .parse()
            .map_err(|_| anyhow!("invalid v3 onion"))?;
        check_endpoints(&bundle.endpoints)?;
        ensure!(
            bundle.max_uses == 1
                && proof.max_uses == 1
                && profile.epoch > 0
                && profile.standby.is_none()
                && Key::from(onion) == profile.primary.onion_id
                && profile.hub == key(&bundle.hub)?
                && proof.bootstrap_hash == hash(&signed)
                && proof.discovery_hash == hash(&discovery)
                && proof.serial == bundle.serial
                && token.is_none_or(|t| {
                    proof.token_hash == hash(&t) && bundle.serial == apk_serial(&t)
                })
                && bundle.endpoints == proof.endpoints,
            "invite data was altered"
        );
        Ok(Self {
            servers,
            bundle,
            root,
            profile,
            signed,
            discovery,
            token,
        })
    }
    pub fn validate_new(&self, previous: Option<&Self>, now: u64) -> Result<()> {
        ensure!(
            self.token.is_some() && self.profile.expires > now,
            "expired or incomplete invitation"
        );
        if let Some(prev) = previous {
            ensure!(
                prev.root == self.root && prev.profile.hub == self.profile.hub,
                "different Reader hub"
            );
            ensure!(
                self.profile.epoch > prev.profile.epoch,
                "older or replayed invitation"
            );
        }
        Ok(())
    }
    pub fn endpoints(&self) -> &[SocketAddr] {
        &self.bundle.endpoints
    }
    pub fn serial(&self) -> &str {
        &self.bundle.serial
    }
    pub fn json(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&self.bundle)?)
    }
    pub fn uri(&self) -> Result<String> {
        Ok(format!("{URI}{}", URL.encode(self.json()?)))
    }
    pub fn clear_token(&mut self) {
        self.token.zeroize();
        self.bundle.token.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(seed: u8, epoch: u64) -> Pairing {
        Pairing::issue(
            &[seed; 32],
            Bootstrap {
                epoch,
                expires: 42,
                hub: [6; 32],
                primary: control_proto::Site {
                    onion_id: public(&[5; 32]),
                    lease_key: public(&[11; 32]),
                },
                standby: None,
            },
            [12; 32],
            [13; 32],
            vec![
                "192.0.2.1:51820".parse().unwrap(),
                "[2001:db8::1]:51820".parse().unwrap(),
            ],
        )
        .unwrap()
    }
    #[test]
    fn coordinated_proof_pins_numeric_servers_across_enrollment_and_rejects_edits() {
        let sample = sample(7, 1);
        let mut servers = Paths::default();
        servers.add("192.0.2.5:3478".parse().unwrap()).unwrap();
        servers.add("[2001:db8::5]:3478".parse().unwrap()).unwrap();
        let mut issued = Pairing::issue_with_servers(
            &[7; 32],
            sample.profile,
            sample.discovery,
            sample.token.unwrap(),
            sample.endpoints().to_vec(),
            servers,
        )
        .unwrap();
        issued.clear_token();
        let encoded = issued.bundle.proof.clone();
        let saved = Pairing::parse(&issued.uri().unwrap()).unwrap();
        assert_eq!(saved.servers, Some(servers));
        assert!(saved.token.is_none());
        let mut raw = URL.decode(&encoded).unwrap();
        let at = raw.len() - 65;
        raw[at] ^= 1;
        issued.bundle.proof = URL.encode(raw);
        assert!(Pairing::parse(&issued.uri().unwrap()).is_err());
        issued.bundle.proof = encoded;
        let mut invalid = servers;
        invalid.v4 = Some("127.0.0.1:3478".parse().unwrap());
        assert!(
            Pairing::issue_with_servers(
                &[7; 32],
                sample.profile,
                sample.discovery,
                sample.token.unwrap(),
                sample.endpoints().to_vec(),
                invalid,
            )
            .is_err()
        );
        let proof = Coordinated::verify(
            &URL.decode(issued.bundle.proof.as_bytes()).unwrap(),
            &public(&[7; 32]),
        )
        .unwrap();
        // The previously minted purpose remains usable but cannot inject
        // unsigned measurement addresses into this control exchange.
        issued.bundle.proof = URL.encode(proof.auth.sign(&[7; 32]).unwrap());
        let legacy = Pairing::parse(&issued.uri().unwrap()).unwrap();
        assert_eq!(legacy.servers, None);
    }

    #[test]
    fn signed_rotation_keeps_the_original_hub() {
        let first = sample(7, 1);
        assert!(first.endpoints()[0].is_ipv6());
        let mut rotated = Pairing::parse(&sample(7, 2).uri().unwrap()).unwrap();
        rotated.validate_new(Some(&first), 41).unwrap();
        assert!(first.validate_new(Some(&first), 41).is_err());
        assert!(first.validate_new(Some(&rotated), 41).is_err());
        assert!(sample(9, 3).validate_new(Some(&first), 41).is_err());
        assert!(rotated.validate_new(Some(&first), 42).is_err());
        rotated.clear_token();
        let read = Pairing::parse(&String::from_utf8(rotated.json().unwrap()).unwrap()).unwrap();
        assert!(read.token.is_none() && read.validate_new(None, 1).is_err());
    }
    #[test]
    fn serial_is_token_bound_and_survives_clearing() {
        let pairing = sample(7, 1);
        let credential = format!("reader-{}", hex::encode([13; 32]));
        let expected = hex::encode_upper(&Sha256::digest(credential.as_bytes())[..12]);
        assert_eq!(pairing.serial(), expected);
        assert_eq!(pairing.serial().len(), 24);
        assert!(
            pairing
                .serial()
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
        );
        assert_eq!(pairing.serial(), sample(7, 2).serial());
        assert_ne!(pairing.serial(), apk_serial(&[14; 32]));

        let mut parsed = Pairing::parse(&pairing.uri().unwrap()).unwrap();
        let serial = parsed.serial().to_owned();
        parsed.clear_token();
        assert_eq!(parsed.serial(), serial);
        let restored = Pairing::parse(&String::from_utf8(parsed.json().unwrap()).unwrap()).unwrap();
        assert_eq!(restored.serial(), serial);
        assert!(restored.token.is_none());
    }
    #[test]
    fn edits_are_rejected_before_rotation() {
        let json = sample(7, 1).json().unwrap();
        for limit in [0, 2, u8::MAX] {
            let mut bad: serde_json::Value = serde_json::from_slice(&json).unwrap();
            bad["max_uses"] = limit.into();
            assert!(Pairing::parse(&bad.to_string()).is_err());
        }
        for field in [
            "serial",
            "discovery_key",
            "token",
            "onion",
            "root",
            "hub",
            "bootstrap",
            "proof",
        ] {
            let mut bad: serde_json::Value = serde_json::from_slice(&json).unwrap();
            bad[field] = hex::encode([9; 32]).into();
            assert!(Pairing::parse(&bad.to_string()).is_err());
        }
        assert!(
            Pairing::parse(
                &String::from_utf8(json)
                    .unwrap()
                    .replace("192.0.2.1", "192.0.2.2")
            )
            .is_err()
        );
        assert!(Pairing::parse(&"a".repeat(MAX_BUNDLE + 1)).is_err());
    }
}
