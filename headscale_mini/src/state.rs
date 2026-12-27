//! Only the controller owns this file. Readers receive authenticated public keys.
#[path = "state/management.rs"]
mod management;
use anyhow::{bail, ensure, Context, Result};
use control_proto::admin::BrowserId;
use peer_wire::Peer;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
#[cfg(not(target_os = "hermit"))]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    net::SocketAddr,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;

pub type Key = [u8; 32];
type Serial = [u8; 12];
const MAX_STATE_BYTES: usize = 512 * 1024;
const MAX_SERIALS: usize = 2048;
const MAX_REVOKED_NODES: usize = 2048;
const MAX_INVITES: usize = 253;
const MAX_BROWSER_CREDENTIALS: usize = 1024;
const MAX_BROWSER_INVITE_LIFETIME: u64 = 90 * 24 * 60 * 60;
const MAX_BROWSER_SESSION_LIFETIME: u64 = 365 * 24 * 60 * 60;
const MAX_DISCOVERY_KEY_BYTES: usize = 256;
const BROWSER_INVITE_PREFIX: &str = "browser-invite-";
const BROWSER_SESSION_PREFIX: &str = "browser-session-";
/// Distinguish a rejected bearer from an uncertain storage/transport outcome.
#[derive(Debug)]
pub struct InviteRejected;
impl std::fmt::Display for InviteRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid invite")
    }
}
impl std::error::Error for InviteRejected {}
pub fn random() -> Result<Key> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("secure randomness unavailable"))?;
    Ok(bytes)
}

pub fn node_key(s: &str) -> Result<Key> {
    let mut k = [0; 32];
    hex::decode_to_slice(
        s.strip_prefix("nodekey:").context("invalid node key")?,
        &mut k,
    )?;
    ensure!(
        k[31] & 128 == 0 && x25519_dalek::x25519([1; 32], k) != [0; 32],
        "invalid public key"
    );
    Ok(k)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub hub_key: String,
    pub endpoint: SocketAddr,
    pub sync_bind: SocketAddr,
    pub sync_hub: SocketAddr,
    pub discovery: Vec<String>,
    #[serde(default)]
    pub nickname: Option<String>,
}
impl Config {
    pub fn read(dir: &Path) -> Result<Self> {
        let c: Self = serde_json::from_slice(&fs::read(dir.join("config.json"))?)?;
        ensure!(
            format!("nodekey:{}", hex::encode(node_key(&c.hub_key)?)) == c.hub_key,
            "canonical lowercase hub key required"
        );
        ensure!(
            !c.discovery.is_empty()
                && c.endpoint.port() == 51820
                && !c.endpoint.ip().is_unspecified()
                && !c.endpoint.ip().is_multicast(),
            "check discovery keys and hub endpoint"
        );
        for addr in [c.sync_bind, c.sync_hub] {
            ensure!(
                addr.port() != 0
                    && matches!(addr.ip(),std::net::IpAddr::V4(v) if v.is_private() || v.is_loopback()),
                "sync requires private IPv4 addresses"
            );
        }
        ensure!(
            c.sync_hub.port() == 51820 && c.sync_bind != c.sync_hub,
            "invalid hub address"
        );
        Ok(c)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Device {
    pub machine: Key,
    pub key: Key,
    pub ip: [u8; 4],
    pub endpoints: Vec<SocketAddr>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Records {
    magic: [u8; 4],
    pub generation: u64,
    pub devices: Vec<Device>,
    invites: Vec<Key>,
    serials: Vec<SerialRecord>,
    revoked_nodes: Vec<Key>,
    browser_credentials: Vec<BrowserCredentialRecord>,
}

// Keep each legacy layout exact. Postcard encodes structs positionally, so
// adding fields to Records must use an explicit migration rather than asking a
// new decoder to infer the shape of old bytes.
#[derive(Serialize, Deserialize)]
struct Hsm2Records {
    magic: [u8; 4],
    generation: u64,
    devices: Vec<Device>,
    invites: Vec<Key>,
    serials: Vec<SerialRecord>,
    revoked_nodes: Vec<Key>,
}

#[derive(Serialize, Deserialize)]
struct Hsm1Records {
    magic: [u8; 4],
    generation: u64,
    devices: Vec<Device>,
    invites: Vec<Key>,
}

#[derive(Clone, Serialize, Deserialize)]
struct SerialRecord {
    // Keep the complete digest privately so an enrollment retry can be bound
    // to the exact token even though the public serial is intentionally short.
    digest: Key,
    issued_at: Option<u64>,
    enrolled_at: Option<u64>,
    revoked_at: Option<u64>,
    // The public device ID is derived from this raw public WG key. Keeping the
    // full key internally avoids revoking a different node on a 96-bit prefix
    // collision.
    device_key: Option<Key>,
    discovery_key: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct BrowserCredentialRecord {
    invite_id: BrowserId,
    invite_digest: Key,
    issued_at: u64,
    expires_at: u64,
    redeemed_at: Option<u64>,
    revoked_at: Option<u64>,
    session: Option<BrowserSessionRecord>,
}

#[derive(Clone, Serialize, Deserialize)]
struct BrowserSessionRecord {
    id: BrowserId,
    digest: Key,
    issued_at: u64,
    expires_at: u64,
    revoked_at: Option<u64>,
}

/// A newly issued PWA invitation. The token is returned only at issuance; the
/// Registry persists only its SHA-256 digest.
#[derive(Debug, Serialize)]
pub struct BrowserInvite {
    pub id: String,
    pub token: String,
    pub issued_at: u64,
    pub expires_at: u64,
}

/// Public browser-invite metadata. It never contains the invite digest.
#[derive(Debug, Serialize)]
pub struct BrowserInviteInfo {
    pub id: String,
    pub status: &'static str,
    pub issued_at: u64,
    pub expires_at: u64,
    pub redeemed_at: Option<u64>,
    pub revoked_at: Option<u64>,
    pub session_id: Option<String>,
}

/// Public browser-session metadata. It never contains the session digest.
#[derive(Debug, Serialize)]
pub struct BrowserSessionInfo {
    pub id: String,
    pub status: &'static str,
    pub invite_id: String,
    pub issued_at: u64,
    pub expires_at: u64,
    pub revoked_at: Option<u64>,
}

#[derive(Serialize)]
pub struct SerialInfo {
    pub serial: String,
    pub status: &'static str,
    pub issued_at: Option<u64>,
    pub enrolled_at: Option<u64>,
    pub revoked_at: Option<u64>,
    pub device_id: Option<String>,
}

pub struct Registry {
    path: PathBuf,
    _writer: File,
    db: Records,
    poisoned: bool,
    recovery: Option<tokio::sync::oneshot::Sender<()>>,
}

pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    #[cfg(target_os = "hermit")]
    {
        // Hermit's current Uhyve filesystem does not implement rename. Write
        // the mapped file in place; callers that persist mutable state must
        // commit it through raw::checkpoint before acknowledging the change.
        // Uhyve opens the production state mapping with host=sync, and attach
        // restores the last committed slot before this file is read again.
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        f.write_all(data)?;
    }
    #[cfg(not(target_os = "hermit"))]
    {
        let tmp = path.with_extension("new");
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        let mut f = options.open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        fs::rename(&tmp, path)?;
        File::open(path.parent().context("no directory")?)?.sync_all()?;
    }
    Ok(())
}

fn serial_for_digest(digest: &Key) -> Serial {
    digest[..12].try_into().expect("fixed digest prefix")
}

fn serial_text(serial: &Serial) -> String {
    hex::encode_upper(serial)
}

fn serial_from_text(value: &str) -> Result<Serial> {
    ensure!(
        value.len() == 24
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte)),
        "serial must be 24 uppercase hexadecimal characters"
    );
    let mut serial = [0; 12];
    hex::decode_to_slice(value, &mut serial).context("invalid serial")?;
    Ok(serial)
}

const BROWSER_INVITE_ID_PREFIX: &str = "bi-";
const BROWSER_SESSION_ID_PREFIX: &str = "bs-";

fn browser_id_text(prefix: &str, id: &BrowserId) -> String {
    format!("{prefix}{}", hex::encode_upper(id))
}

fn browser_id_from_text(value: &str, prefix: &str) -> Result<BrowserId> {
    ensure!(
        value.len() == prefix.len() + 32
            && value.starts_with(prefix)
            && value[prefix.len()..]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte)),
        "invalid browser credential id"
    );
    let mut id = [0; 16];
    hex::decode_to_slice(&value[prefix.len()..], &mut id)
        .context("invalid browser credential id")?;
    Ok(id)
}

fn browser_token_digest(value: &str, prefix: &str) -> Result<Key> {
    ensure!(
        value.len() == prefix.len() + 64
            && value.starts_with(prefix)
            && value[prefix.len()..]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "invalid browser credential"
    );
    Ok(Sha256::digest(value.as_bytes()).into())
}

fn random_browser_id() -> Result<BrowserId> {
    let value = random()?;
    Ok(value[..16].try_into().expect("fixed browser id prefix"))
}

fn browser_invite_info(record: &BrowserCredentialRecord, now: u64) -> BrowserInviteInfo {
    BrowserInviteInfo {
        id: browser_id_text(BROWSER_INVITE_ID_PREFIX, &record.invite_id),
        status: if record.revoked_at.is_some() {
            "revoked"
        } else if record.session.is_some() {
            "redeemed"
        } else if now >= record.expires_at {
            "expired"
        } else {
            "issued"
        },
        issued_at: record.issued_at,
        expires_at: record.expires_at,
        redeemed_at: record.redeemed_at,
        revoked_at: record.revoked_at,
        session_id: record
            .session
            .as_ref()
            .map(|session| browser_id_text(BROWSER_SESSION_ID_PREFIX, &session.id)),
    }
}

fn browser_session_info(
    credential: &BrowserCredentialRecord,
    session: &BrowserSessionRecord,
    now: u64,
) -> BrowserSessionInfo {
    BrowserSessionInfo {
        id: browser_id_text(BROWSER_SESSION_ID_PREFIX, &session.id),
        status: if credential.revoked_at.is_some() || session.revoked_at.is_some() {
            "revoked"
        } else if now >= session.expires_at {
            "expired"
        } else {
            "active"
        },
        invite_id: browser_id_text(BROWSER_INVITE_ID_PREFIX, &credential.invite_id),
        issued_at: session.issued_at,
        expires_at: session.expires_at,
        revoked_at: session.revoked_at.or(credential.revoked_at),
    }
}

pub fn device_id(key: &Key) -> String {
    let digest = Sha256::digest(key);
    hex::encode_upper(&digest[..12])
}

fn unix_seconds() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn validate_records(records: &Records) -> Result<()> {
    ensure!(
        records.magic == *b"HSM3"
            && records.generation > 0
            && records.devices.len() <= 253
            && records.invites.len() <= MAX_INVITES
            && records.serials.len() <= MAX_SERIALS
            && records.revoked_nodes.len() <= MAX_REVOKED_NODES,
        "invalid state"
    );
    for (i, key) in records.revoked_nodes.iter().enumerate() {
        ensure!(
            !records.revoked_nodes[..i].contains(key),
            "duplicate revoked node"
        );
    }
    for (i, device) in records.devices.iter().enumerate() {
        ensure!(
            device.ip[..3] == [100, 64, 0]
                && (2..=254).contains(&device.ip[3])
                && device.endpoints.len() <= 16
                && !records.devices[..i].iter().any(|other| {
                    device.ip == other.ip
                        || device.key == other.key
                        || device.machine == other.machine
                })
                && !records.revoked_nodes.contains(&device.key)
                && !records.serials.iter().any(|serial| {
                    serial.revoked_at.is_some() && serial.device_key == Some(device.key)
                }),
            "invalid device table"
        );
    }
    for (i, serial) in records.serials.iter().enumerate() {
        let is_enrolled = serial.enrolled_at.is_some();
        let has_device = serial.device_key.is_some();
        let is_issued = !is_enrolled && serial.revoked_at.is_none();
        let discovery_key_valid = serial.discovery_key.as_ref().map_or(true, |value| {
            !value.is_empty()
                && value.len() <= MAX_DISCOVERY_KEY_BYTES
                && !value.chars().any(char::is_control)
        });
        ensure!(
            is_enrolled == has_device
                && discovery_key_valid
                && !records.serials[..i].iter().any(|other| {
                    other.digest == serial.digest
                        || serial_for_digest(&other.digest) == serial_for_digest(&serial.digest)
                })
                && records
                    .invites
                    .iter()
                    .filter(|invite| **invite == serial.digest)
                    .count()
                    == usize::from(is_issued)
                && (serial.revoked_at.is_some()
                    || serial.device_key.is_none()
                    || records
                        .devices
                        .iter()
                        .any(|device| Some(device.key) == serial.device_key))
                && (serial.revoked_at.is_none()
                    || serial.device_key.is_none()
                    || records.revoked_nodes.contains(&serial.device_key.unwrap())),
            "invalid invitation serial table"
        );
    }
    for (i, invite) in records.invites.iter().enumerate() {
        ensure!(
            !records.invites[..i].contains(invite)
                && records.serials.iter().any(|serial| {
                    serial.digest == *invite
                        && serial.enrolled_at.is_none()
                        && serial.revoked_at.is_none()
                }),
            "invalid invitation table"
        );
    }
    ensure!(
        records.browser_credentials.len() <= MAX_BROWSER_CREDENTIALS,
        "browser credential table is full"
    );
    for (i, credential) in records.browser_credentials.iter().enumerate() {
        let has_session = credential.session.is_some();
        ensure!(
            credential.invite_id != [0; 16]
                && credential.invite_digest != [0; 32]
                && credential.expires_at > credential.issued_at
                && credential.expires_at - credential.issued_at <= MAX_BROWSER_INVITE_LIFETIME
                && credential.redeemed_at.is_some() == has_session
                && credential.redeemed_at.map_or(true, |redeemed| {
                    redeemed >= credential.issued_at && redeemed < credential.expires_at
                })
                && credential.revoked_at.map_or(true, |revoked| {
                    revoked >= credential.issued_at
                        && credential
                            .redeemed_at
                            .map_or(true, |redeemed| revoked >= redeemed)
                })
                && !records.browser_credentials[..i].iter().any(|other| {
                    other.invite_id == credential.invite_id
                        || other
                            .session
                            .as_ref()
                            .is_some_and(|session| session.id == credential.invite_id)
                        || other.invite_digest == credential.invite_digest
                        || other
                            .session
                            .as_ref()
                            .is_some_and(|session| session.digest == credential.invite_digest)
                })
                && !records.invites.contains(&credential.invite_digest)
                && !records
                    .serials
                    .iter()
                    .any(|serial| serial.digest == credential.invite_digest),
            "invalid browser invitation table"
        );
        if let Some(session) = &credential.session {
            ensure!(
                session.id != [0; 16]
                    && session.id != credential.invite_id
                    && session.digest != [0; 32]
                    && session.digest != credential.invite_digest
                    && session.issued_at == credential.redeemed_at.unwrap()
                    && session.expires_at > session.issued_at
                    && session.expires_at - session.issued_at <= MAX_BROWSER_SESSION_LIFETIME
                    && session
                        .revoked_at
                        .map_or(true, |revoked| revoked >= session.issued_at)
                    && credential.revoked_at == session.revoked_at
                    && !records.browser_credentials[..i].iter().any(|other| {
                        other.invite_id == session.id
                            || other.invite_digest == session.digest
                            || other.session.as_ref().is_some_and(|other_session| {
                                other_session.digest == session.digest
                                    || other_session.id == session.id
                            })
                    })
                    && !records.invites.contains(&session.digest)
                    && !records
                        .serials
                        .iter()
                        .any(|serial| serial.digest == session.digest),
                "invalid browser session table"
            );
        }
    }
    Ok(())
}

fn checkpoint_migration(path: &Path, records: Records, from: &str) -> Result<Records> {
    validate_records(&records)?;
    let migrated = postcard::to_allocvec(&records)?;
    ensure!(migrated.len() <= MAX_STATE_BYTES, "invalid state size");
    atomic_write(path, &migrated).with_context(|| format!("migrating {from} registry"))?;
    crate::raw::checkpoint().with_context(|| {
        format!("{from} migration checkpoint outcome is uncertain; restart required")
    })?;
    Ok(records)
}

fn revoke_node(records: &mut Records, key: Key, at: u64) -> Result<()> {
    if !records.revoked_nodes.contains(&key) {
        ensure!(
            records.revoked_nodes.len() < MAX_REVOKED_NODES,
            "revoked node metadata is full"
        );
        records.revoked_nodes.push(key);
    }
    for serial in &mut records.serials {
        if serial.device_key == Some(key) && serial.revoked_at.is_none() {
            serial.revoked_at = Some(at);
        }
    }
    Ok(())
}

fn push_discovery_key(out: &mut Vec<String>, key: Option<&str>) {
    if let Some(key) = key {
        if !out
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(key))
        {
            out.push(key.to_owned());
        }
    }
}

fn discovery_keys_for_serial(records: &Records, key: Option<Key>, digest: Key) -> Vec<String> {
    let mut out = Vec::new();
    for record in &records.serials {
        if key.map_or(record.digest == digest, |key| {
            record.device_key == Some(key)
        }) {
            push_discovery_key(&mut out, record.discovery_key.as_deref());
        }
    }
    out
}

fn revoked_discovery_keys(records: &Records) -> Vec<String> {
    let mut out = Vec::new();
    for record in &records.serials {
        if record.revoked_at.is_some() {
            push_discovery_key(&mut out, record.discovery_key.as_deref());
        }
    }
    out
}

fn bind_invite(records: &mut Records, digest: Key, key: Key, at: u64) -> Result<()> {
    let invite_index = records
        .invites
        .iter()
        .position(|candidate| bool::from(candidate.ct_eq(&digest)))
        .ok_or(InviteRejected)?;
    let serial = records
        .serials
        .iter_mut()
        .find(|record| bool::from(record.digest.ct_eq(&digest)))
        .context("invitation serial metadata missing")?;
    ensure!(
        serial.enrolled_at.is_none() && serial.device_key.is_none() && serial.revoked_at.is_none(),
        "invitation serial is unavailable"
    );
    records.invites.swap_remove(invite_index);
    serial.enrolled_at = Some(at);
    serial.device_key = Some(key);
    Ok(())
}

impl Registry {
    pub fn open(dir: &Path, init: bool) -> Result<Self> {
        let path = dir.join("registry.postcard");
        #[cfg(not(target_os = "hermit"))]
        let lock = File::open(dir)?;
        #[cfg(target_os = "hermit")]
        let lock = File::open(&path)?;
        #[cfg(not(target_os = "hermit"))]
        ensure!(
            lock.metadata()?.permissions().mode() & 0o077 == 0,
            "private state directory must have mode 0700"
        );
        #[cfg(not(target_os = "hermit"))]
        lock.try_lock().context("state already in use")?;
        let db = if init {
            ensure!(
                !path.try_exists()?
                    && !dir.join("psk-root.key").try_exists()?
                    && !dir.join("noise.key").try_exists()?
                    && !dir.join("lease.key").try_exists()?
                    && !dir.join("update.key").try_exists()?,
                "state exists"
            );
            let records = Records {
                magic: *b"HSM3",
                generation: 1,
                devices: Vec::new(),
                invites: Vec::new(),
                serials: Vec::new(),
                revoked_nodes: Vec::new(),
                browser_credentials: Vec::new(),
            };
            validate_records(&records)?;
            atomic_write(&dir.join("noise.key"), &random()?)?;
            atomic_write(&dir.join("psk-root.key"), &random()?)?;
            atomic_write(&dir.join("lease.key"), &random()?)?;
            update_keys(dir)?;
            atomic_write(&path, &postcard::to_allocvec(&records)?)?;
            records
        } else {
            ensure!(
                path.metadata()?.len() <= MAX_STATE_BYTES as u64,
                "invalid state size"
            );
            let bytes = fs::read(&path)?;
            if bytes.starts_with(b"HSM3") {
                let (records, rest) = postcard::take_from_bytes::<Records>(&bytes)?;
                ensure!(rest.is_empty(), "invalid state");
                validate_records(&records)?;
                records
            } else if bytes.starts_with(b"HSM2") {
                let (legacy, rest) = postcard::take_from_bytes::<Hsm2Records>(&bytes)?;
                ensure!(rest.is_empty() && legacy.magic == *b"HSM2", "invalid state");
                checkpoint_migration(
                    &path,
                    Records {
                        magic: *b"HSM3",
                        generation: legacy.generation,
                        devices: legacy.devices,
                        invites: legacy.invites,
                        serials: legacy.serials,
                        revoked_nodes: legacy.revoked_nodes,
                        browser_credentials: Vec::new(),
                    },
                    "HSM2",
                )?
            } else {
                let (legacy, rest) = postcard::take_from_bytes::<Hsm1Records>(&bytes)?;
                ensure!(rest.is_empty() && legacy.magic == *b"HSM1", "invalid state");
                let records = Records {
                    magic: *b"HSM3",
                    generation: legacy.generation,
                    devices: legacy.devices,
                    invites: legacy.invites.clone(),
                    // HSM1 did not retain issue times for outstanding tokens.
                    // Preserve those tokens with an unknown timestamp.
                    serials: legacy
                        .invites
                        .into_iter()
                        .map(|digest| SerialRecord {
                            digest,
                            issued_at: None,
                            enrolled_at: None,
                            revoked_at: None,
                            device_key: None,
                            discovery_key: None,
                        })
                        .collect(),
                    revoked_nodes: Vec::new(),
                    browser_credentials: Vec::new(),
                };
                checkpoint_migration(&path, records, "HSM1")?
            }
        };
        Ok(Self {
            path,
            _writer: lock,
            db,
            poisoned: false,
            recovery: None,
        })
    }

    pub fn monitor_writes(&mut self) -> tokio::sync::oneshot::Receiver<()> {
        let (send, receive) = tokio::sync::oneshot::channel();
        self.recovery = Some(send);
        receive
    }

    fn uncertain(&mut self) {
        self.poisoned = true;
        // The disk is the authority after an ambiguous commit. Stop renewing
        // the old peer table and let the supervisor reopen a checked image.
        if let Some(recover) = self.recovery.take() {
            let _ = recover.send(());
        }
    }

    fn ensure_healthy(&self) -> Result<()> {
        ensure!(
            !self.poisoned,
            "registry commit outcome is uncertain; restart from durable state before continuing"
        );
        Ok(())
    }

    fn commit(&mut self, mut next: Records, peers_changed: bool) -> Result<()> {
        self.ensure_healthy()?;
        if peers_changed {
            next.generation = next
                .generation
                .checked_add(1)
                .context("generation exhausted")?;
        }
        validate_records(&next)?;
        let bytes = postcard::to_allocvec(&next)?;
        ensure!(
            bytes.len() <= MAX_STATE_BYTES,
            "registry metadata limit reached"
        );
        if let Err(error) = atomic_write(&self.path, &bytes) {
            self.uncertain();
            return Err(error).context("registry write outcome is uncertain; restart required");
        }
        if let Err(error) = crate::raw::checkpoint() {
            self.uncertain();
            return Err(error).context("state checkpoint outcome is uncertain; restart required");
        }
        self.db = next;
        Ok(())
    }

    pub fn issue(&mut self) -> Result<String> {
        self.issue_with_discovery(None)
    }

    pub fn issue_for_discovery(&mut self, discovery_key: &str) -> Result<String> {
        self.issue_with_discovery(Some(discovery_key))
    }

    fn issue_with_discovery(&mut self, discovery_key: Option<&str>) -> Result<String> {
        self.ensure_healthy()?;
        if let Some(discovery_key) = discovery_key {
            ensure!(
                !discovery_key.is_empty()
                    && discovery_key.len() <= MAX_DISCOVERY_KEY_BYTES
                    && !discovery_key.chars().any(char::is_control),
                "invalid discovery key"
            );
        }
        ensure!(
            self.db.invites.len() < MAX_INVITES,
            "too many unused invitations"
        );
        ensure!(
            self.db.serials.len() < MAX_SERIALS,
            "invitation serial metadata is full"
        );
        let mut unique = None;
        for _ in 0..8 {
            let candidate = format!("reader-{}", hex::encode(random()?));
            let digest: Key = Sha256::digest(candidate.as_bytes()).into();
            if !self
                .db
                .serials
                .iter()
                .any(|record| serial_for_digest(&record.digest) == serial_for_digest(&digest))
            {
                unique = Some((candidate, digest));
                break;
            }
        }
        let (key, digest) = unique.context("could not allocate a unique invitation serial")?;
        self.insert_invitation(digest, discovery_key)?;
        Ok(key)
    }

    fn insert_invitation(&mut self, digest: Key, discovery_key: Option<&str>) -> Result<()> {
        let issued_at = unix_seconds()?;
        let mut next = self.db.clone();
        next.invites.push(digest);
        next.serials.push(SerialRecord {
            digest,
            issued_at: Some(issued_at),
            enrolled_at: None,
            revoked_at: None,
            device_key: None,
            discovery_key: discovery_key.map(str::to_owned),
        });
        self.commit(next, false)
    }

    /// Issue a purpose-separated PWA invite. The caller chooses a lifetime up
    /// to 90 days. Its random bearer is returned once; only a digest is stored.
    pub fn issue_browser_invite(&mut self, lifetime_seconds: u64) -> Result<BrowserInvite> {
        self.issue_browser_invite_at(lifetime_seconds, unix_seconds()?)
    }

    fn issue_browser_invite_at(
        &mut self,
        lifetime_seconds: u64,
        now: u64,
    ) -> Result<BrowserInvite> {
        self.ensure_healthy()?;
        ensure!(
            (1..=MAX_BROWSER_INVITE_LIFETIME).contains(&lifetime_seconds),
            "invalid browser invitation lifetime"
        );
        ensure!(
            self.db.browser_credentials.len() < MAX_BROWSER_CREDENTIALS,
            "browser credential metadata is full"
        );
        let expires_at = now
            .checked_add(lifetime_seconds)
            .context("browser invitation expiry exhausted")?;
        let mut unique = None;
        for _ in 0..8 {
            let token = format!("{BROWSER_INVITE_PREFIX}{}", hex::encode(random()?));
            let digest: Key = Sha256::digest(token.as_bytes()).into();
            let id = random_browser_id()?;
            if self.db.browser_credentials.iter().any(|record| {
                record.invite_id == id
                    || record
                        .session
                        .as_ref()
                        .is_some_and(|session| session.id == id)
                    || record.invite_digest == digest
                    || record
                        .session
                        .as_ref()
                        .is_some_and(|session| session.digest == digest)
            }) || self.db.invites.contains(&digest)
                || self.db.serials.iter().any(|record| record.digest == digest)
            {
                continue;
            }
            unique = Some((id, token, digest));
            break;
        }
        let (id, token, digest) =
            unique.context("could not allocate a unique browser invitation")?;
        let mut next = self.db.clone();
        next.browser_credentials.push(BrowserCredentialRecord {
            invite_id: id,
            invite_digest: digest,
            issued_at: now,
            expires_at,
            redeemed_at: None,
            revoked_at: None,
            session: None,
        });
        // Browser credential changes persist with the registry but do not
        // change the WireGuard peer-table generation.
        self.commit(next, false)?;
        Ok(BrowserInvite {
            id: browser_id_text(BROWSER_INVITE_ID_PREFIX, &id),
            token,
            issued_at: now,
            expires_at,
        })
    }

    /// Atomically spend a browser invite and bind it to a client-generated
    /// session token. The session token doubles as a stable retry identity: a
    /// repeated exchange with the same invite and token returns the same
    /// session, while a different token cannot claim a spent invite.
    pub fn redeem_browser_invite(
        &mut self,
        invite_token: &str,
        session_token: &str,
        session_lifetime_seconds: u64,
    ) -> Result<BrowserSessionInfo> {
        self.redeem_browser_invite_at(
            invite_token,
            session_token,
            session_lifetime_seconds,
            unix_seconds()?,
        )
    }

    fn redeem_browser_invite_at(
        &mut self,
        invite_token: &str,
        session_token: &str,
        session_lifetime_seconds: u64,
        now: u64,
    ) -> Result<BrowserSessionInfo> {
        self.ensure_healthy()?;
        let invite_digest = browser_token_digest(invite_token, BROWSER_INVITE_PREFIX)
            .map_err(|_| anyhow::Error::new(InviteRejected))?;
        let session_digest = browser_token_digest(session_token, BROWSER_SESSION_PREFIX)
            .map_err(|_| anyhow::Error::new(InviteRejected))?;
        let index = self
            .db
            .browser_credentials
            .iter()
            .position(|record| bool::from(record.invite_digest.ct_eq(&invite_digest)))
            .ok_or(InviteRejected)?;
        let credential = &self.db.browser_credentials[index];
        if let Some(session) = &credential.session {
            if bool::from(session.digest.ct_eq(&session_digest))
                && credential.revoked_at.is_none()
                && session.revoked_at.is_none()
                && now < session.expires_at
            {
                return Ok(browser_session_info(credential, session, now));
            }
            return Err(InviteRejected.into());
        }
        if credential.revoked_at.is_some() || now >= credential.expires_at {
            return Err(InviteRejected.into());
        }
        ensure!(
            (1..=MAX_BROWSER_SESSION_LIFETIME).contains(&session_lifetime_seconds),
            "invalid browser session lifetime"
        );
        if self.db.browser_credentials.iter().any(|record| {
            bool::from(record.invite_digest.ct_eq(&session_digest))
                || record
                    .session
                    .as_ref()
                    .is_some_and(|session| bool::from(session.digest.ct_eq(&session_digest)))
        }) || self
            .db
            .invites
            .iter()
            .any(|digest| bool::from(digest.ct_eq(&session_digest)))
            || self
                .db
                .serials
                .iter()
                .any(|record| bool::from(record.digest.ct_eq(&session_digest)))
        {
            return Err(InviteRejected.into());
        }
        let expires_at = now
            .checked_add(session_lifetime_seconds)
            .context("browser session expiry exhausted")?;
        let mut session_id = None;
        for _ in 0..8 {
            let candidate = random_browser_id()?;
            if !self.db.browser_credentials.iter().any(|record| {
                record.invite_id == candidate
                    || record
                        .session
                        .as_ref()
                        .is_some_and(|session| session.id == candidate)
            }) {
                session_id = Some(candidate);
                break;
            }
        }
        let session_id = session_id.context("could not allocate a unique browser session id")?;
        let mut next = self.db.clone();
        let credential = &mut next.browser_credentials[index];
        credential.redeemed_at = Some(now);
        credential.session = Some(BrowserSessionRecord {
            id: session_id,
            digest: session_digest,
            issued_at: now,
            expires_at,
            revoked_at: None,
        });
        self.commit(next, false)?;
        let credential = &self.db.browser_credentials[index];
        Ok(browser_session_info(
            credential,
            credential
                .session
                .as_ref()
                .context("browser session missing after commit")?,
            now,
        ))
    }

    /// Return active session metadata for a bearer, without exposing its digest.
    pub fn lookup_browser_session(&self, token: &str) -> Result<Option<BrowserSessionInfo>> {
        self.lookup_browser_session_at(token, unix_seconds()?)
    }

    /// Return the durable state of a known session bearer. This lets an HTTP
    /// adapter distinguish an expired credential from one explicitly revoked.
    pub fn lookup_browser_session_status(&self, token: &str) -> Result<Option<BrowserSessionInfo>> {
        self.lookup_browser_session_status_at(token, unix_seconds()?)
    }

    fn lookup_browser_session_at(
        &self,
        token: &str,
        now: u64,
    ) -> Result<Option<BrowserSessionInfo>> {
        Ok(self
            .lookup_browser_session_status_at(token, now)?
            .filter(|session| session.status == "active"))
    }

    fn lookup_browser_session_status_at(
        &self,
        token: &str,
        now: u64,
    ) -> Result<Option<BrowserSessionInfo>> {
        self.ensure_healthy()?;
        let Ok(digest) = browser_token_digest(token, BROWSER_SESSION_PREFIX) else {
            return Ok(None);
        };
        Ok(self
            .db
            .browser_credentials
            .iter()
            .find(|credential| {
                credential
                    .session
                    .as_ref()
                    .is_some_and(|session| bool::from(session.digest.ct_eq(&digest)))
            })
            .and_then(|credential| {
                let session = credential.session.as_ref()?;
                Some(browser_session_info(credential, session, now))
            }))
    }

    pub fn list_browser_invites(&self) -> Result<Vec<BrowserInviteInfo>> {
        self.ensure_healthy()?;
        let now = unix_seconds()?;
        let mut invites: Vec<_> = self
            .db
            .browser_credentials
            .iter()
            .map(|record| browser_invite_info(record, now))
            .collect();
        invites.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        Ok(invites)
    }

    pub fn list_browser_sessions(&self) -> Result<Vec<BrowserSessionInfo>> {
        self.ensure_healthy()?;
        let now = unix_seconds()?;
        let mut sessions: Vec<_> = self
            .db
            .browser_credentials
            .iter()
            .filter_map(|credential| {
                credential
                    .session
                    .as_ref()
                    .map(|session| browser_session_info(credential, session, now))
            })
            .collect();
        sessions.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        Ok(sessions)
    }

    /// Revoke the invite and, if redeemed, the browser session it created.
    pub fn revoke_browser_invite(&mut self, value: &str) -> Result<()> {
        self.ensure_healthy()?;
        let id = browser_id_from_text(value, BROWSER_INVITE_ID_PREFIX)?;
        let index = self
            .db
            .browser_credentials
            .iter()
            .position(|record| record.invite_id == id)
            .context("unknown browser invitation")?;
        if self.db.browser_credentials[index].revoked_at.is_some() {
            return Ok(());
        }
        let revoked_at = unix_seconds()?;
        let mut next = self.db.clone();
        let credential = &mut next.browser_credentials[index];
        credential.revoked_at = Some(revoked_at);
        if let Some(session) = &mut credential.session {
            session.revoked_at = Some(revoked_at);
        }
        self.commit(next, false)
    }

    /// Revoke a browser session and its spent invite so the same exchange
    /// cannot be retried to restore the revoked cookie.
    pub fn revoke_browser_session(&mut self, value: &str) -> Result<()> {
        self.ensure_healthy()?;
        let id = browser_id_from_text(value, BROWSER_SESSION_ID_PREFIX)?;
        let index = self
            .db
            .browser_credentials
            .iter()
            .position(|record| {
                record
                    .session
                    .as_ref()
                    .is_some_and(|session| session.id == id)
            })
            .context("unknown browser session")?;
        if self.db.browser_credentials[index].revoked_at.is_some() {
            return Ok(());
        }
        let revoked_at = unix_seconds()?;
        let mut next = self.db.clone();
        let credential = &mut next.browser_credentials[index];
        credential.revoked_at = Some(revoked_at);
        credential
            .session
            .as_mut()
            .context("browser session missing")?
            .revoked_at = Some(revoked_at);
        self.commit(next, false)
    }

    /// Invalidate every unused one-time invitation without changing devices.
    pub fn abort_invites(&mut self) -> Result<(usize, Vec<String>)> {
        self.ensure_healthy()?;
        let count = self.db.invites.len();
        if count == 0 {
            return Ok((0, revoked_discovery_keys(&self.db)));
        }
        let revoked_at = unix_seconds()?;
        let mut next = self.db.clone();
        for serial in &mut next.serials {
            if next.invites.iter().any(|digest| digest == &serial.digest) {
                serial.revoked_at = Some(revoked_at);
            }
        }
        next.invites.clear();
        self.commit(next, false)?;
        Ok((count, revoked_discovery_keys(&self.db)))
    }

    pub fn revoke(&mut self, key: Key) -> Result<Vec<String>> {
        self.ensure_healthy()?;
        let discovery_keys = discovery_keys_for_serial(&self.db, Some(key), [0; 32]);
        if self.db.revoked_nodes.contains(&key) {
            return Ok(discovery_keys);
        }
        let mut db = self.db.clone();
        db.devices.retain(|x| x.key != key);
        ensure!(db.devices.len() < self.db.devices.len(), "unknown node");
        revoke_node(&mut db, key, unix_seconds()?)?;
        self.commit(db, true)?;
        Ok(discovery_keys)
    }

    /// Revoke an outstanding invitation or its enrolled node and every other
    /// invitation credential bound to that exact public node key.
    pub fn revoke_serial(&mut self, value: &str) -> Result<Vec<String>> {
        self.ensure_healthy()?;
        let serial = serial_from_text(value)?;
        let target = self
            .db
            .serials
            .iter()
            .find(|record| serial_for_digest(&record.digest) == serial)
            .context("unknown invitation serial")?;
        let discovery_keys = discovery_keys_for_serial(&self.db, target.device_key, target.digest);
        if target.revoked_at.is_some() {
            return Ok(discovery_keys);
        }
        let digest = target.digest;
        let node_key = target.device_key;
        let revoked_at = unix_seconds()?;
        let mut next = self.db.clone();
        next.invites.retain(|invite| *invite != digest);
        let peers_changed = if let Some(key) = node_key {
            let before = next.devices.len();
            next.devices.retain(|device| device.key != key);
            revoke_node(&mut next, key, revoked_at)?;
            next.devices.len() != before
        } else {
            let record = next
                .serials
                .iter_mut()
                .find(|record| record.digest == digest)
                .context("invitation serial metadata missing")?;
            record.revoked_at = Some(revoked_at);
            false
        };
        self.commit(next, peers_changed)?;
        Ok(discovery_keys)
    }

    /// Return only public serial metadata; token digests, node keys and IPs
    /// never leave the registry through this interface.
    pub fn list_serials(&self) -> Result<Vec<SerialInfo>> {
        self.ensure_healthy()?;
        let mut out: Vec<_> = self
            .db
            .serials
            .iter()
            .map(|record| SerialInfo {
                serial: serial_text(&serial_for_digest(&record.digest)),
                status: if record.revoked_at.is_some() {
                    "revoked"
                } else if record.enrolled_at.is_some() {
                    "enrolled"
                } else {
                    "issued"
                },
                issued_at: record.issued_at,
                enrolled_at: record.enrolled_at,
                revoked_at: record.revoked_at,
                device_id: record.device_key.as_ref().map(device_id),
            })
            .collect();
        out.sort_unstable_by(|a, b| a.serial.cmp(&b.serial));
        Ok(out)
    }

    /// Pick the serial and event kind to log before registration mutates the
    /// snapshot. The caller emits it only after `register` commits successfully.
    pub fn registration_log_context(
        &self,
        machine: &Key,
        key: &Key,
        invite: &str,
    ) -> Option<(String, &'static str)> {
        let existing_device = self
            .db
            .devices
            .iter()
            .any(|device| device.key == *key || device.machine == *machine);
        if !invite.is_empty() {
            let digest: Key = Sha256::digest(invite.as_bytes()).into();
            if let Some(record) = self
                .db
                .serials
                .iter()
                .find(|record| record.digest == digest)
            {
                if record.revoked_at.is_none() {
                    return Some((
                        serial_text(&serial_for_digest(&record.digest)),
                        if record.enrolled_at.is_some() || existing_device {
                            "renewed"
                        } else {
                            "enrolled"
                        },
                    ));
                }
            }
        }
        self.db
            .serials
            .iter()
            .filter(|record| record.device_key == Some(*key) && record.revoked_at.is_none())
            .max_by_key(|record| record.enrolled_at.unwrap_or(0))
            .map(|record| (serial_text(&serial_for_digest(&record.digest)), "renewed"))
    }

    pub fn register(&mut self, machine: Key, key: Key, invite: &str) -> Result<[u8; 4]> {
        self.ensure_healthy()?;
        if self.db.revoked_nodes.contains(&key)
            || self
                .db
                .serials
                .iter()
                .any(|serial| serial.device_key == Some(key) && serial.revoked_at.is_some())
        {
            return Err(InviteRejected.into());
        }
        // The remote static Noise key authenticates retries, never a JSON MachineKey.
        if let Some(d) = self
            .db
            .devices
            .iter()
            .find(|d| d.machine == machine && d.key == key)
        {
            let ip = d.ip;
            // A valid new invite is bound to this node even on a refresh.
            // A retry with the already-consumed token remains idempotent.
            if !invite.is_empty() {
                let digest: Key = Sha256::digest(invite.as_bytes()).into();
                let already_bound = self.db.serials.iter().any(|serial| {
                    serial.digest == digest
                        && serial.device_key == Some(key)
                        && serial.enrolled_at.is_some()
                        && serial.revoked_at.is_none()
                });
                if already_bound {
                    return Ok(ip);
                }
                if self.db.invites.iter().any(|k| bool::from(k.ct_eq(&digest))) {
                    let enrolled_at = unix_seconds()?;
                    let mut next = self.db.clone();
                    bind_invite(&mut next, digest, key, enrolled_at)?;
                    self.commit(next, false)?;
                } else {
                    // A signed renewal may omit the token. If a device does
                    // present one, never let its old membership make another
                    // reader's spent or revoked serial look bound to it.
                    return Err(InviteRejected.into());
                }
            }
            return Ok(ip);
        }
        ensure!(!invite.is_empty(), "invite required");
        let digest: Key = Sha256::digest(invite.as_bytes()).into();
        let available = self
            .db
            .invites
            .iter()
            .any(|candidate| bool::from(candidate.ct_eq(&digest)));
        if !available {
            return Err(InviteRejected.into());
        }
        ensure!(
            self.db
                .serials
                .iter()
                .any(|serial| serial.digest == digest && serial.revoked_at.is_none()),
            "invitation serial metadata missing"
        );
        let mut next = self.db.clone();
        ensure!(!next.devices.iter().any(|d| d.key == key), "duplicate key");
        let enrolled_at = unix_seconds()?;
        let ip = if let Some(index) = next.devices.iter().position(|d| d.machine == machine) {
            let previous_key = next.devices[index].key;
            revoke_node(&mut next, previous_key, enrolled_at)?;
            let d = &mut next.devices[index];
            d.key = key;
            d.endpoints.clear();
            d.ip
        } else {
            let Some(host) = (2..=254).find(|h| !next.devices.iter().any(|d| d.ip[3] == *h)) else {
                bail!("address pool full")
            };
            let ip = [100, 64, 0, host];
            next.devices.push(Device {
                machine,
                key,
                ip,
                endpoints: Vec::new(),
            });
            ip
        };
        bind_invite(&mut next, digest, key, enrolled_at)?;
        self.commit(next, true)?;
        Ok(ip)
    }

    #[cfg(feature = "ts2021")]
    pub fn lookup(
        &mut self,
        machine: Key,
        key: Key,
        updates: Option<Vec<SocketAddr>>,
    ) -> Result<[u8; 4]> {
        self.ensure_healthy()?;
        let index = self
            .db
            .devices
            .iter()
            .position(|d| d.machine == machine && d.key == key)
            .context("not registered")?;
        if let Some(endpoints) = updates {
            ensure!(
                endpoints.len() <= 16
                    && endpoints.iter().all(|e| e.port() != 0
                        && !e.ip().is_multicast()
                        && !e.ip().is_unspecified()),
                "invalid endpoints"
            );
            if self.db.devices[index].endpoints != endpoints {
                let mut next = self.db.clone();
                next.devices[index].endpoints = endpoints;
                self.commit(next, false)?;
            }
        }
        Ok(self.db.devices[index].ip)
    }

    // Endpoint hints can change while the broker is stopped. Allocate a
    // new persisted generation before publishing the startup snapshot.
    pub fn new_session(&mut self) -> Result<()> {
        self.commit(self.db.clone(), true)
    }
    pub fn table(&self) -> (u64, Vec<Peer>) {
        (
            self.db.generation,
            self.db
                .devices
                .iter()
                .map(|d| Peer {
                    key: d.key,
                    ip: d.ip,
                })
                .collect(),
        )
    }

    /// Whether this exact signed machine and WireGuard node pair is still active.
    pub fn contains_device(&self, machine: Key, key: Key) -> Result<bool> {
        self.ensure_healthy()?;
        Ok(self
            .db
            .devices
            .iter()
            .any(|device| device.machine == machine && device.key == key))
    }
}

pub fn read_key(dir: &Path, name: &str) -> Result<Key> {
    let bytes = fs::read(dir.join(name))?;
    let key: Key = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("expected 32 byte key"))?;
    ensure!(key != [0; 32], "empty key");
    Ok(key)
}

pub fn update_keys(dir: &Path) -> Result<()> {
    ensure!(
        !dir.join("update.key").try_exists()? && !dir.join("broker-update.pub").try_exists()?,
        "update identity already exists"
    );
    let seed = random()?;
    atomic_write(&dir.join("update.key"), &seed)?;
    atomic_write(
        &dir.join("broker-update.pub"),
        &control_proto::public(&seed),
    )
}

#[cfg(not(target_os = "hermit"))]
pub fn init_hub(dir: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(dir)?;
    let signing = random()?;
    let wg = random()?;
    atomic_write(&dir.join("hub-update.key"), &signing)?;
    atomic_write(
        &dir.join("hub-update.pub"),
        &control_proto::public(&signing),
    )?;
    atomic_write(&dir.join("wireguard.key"), &wg)?;
    let pk = x25519_dalek::x25519(wg, x25519_dalek::X25519_BASEPOINT_BYTES);
    println!("nodekey:{}", hex::encode(pk));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::DirBuilderExt};

    fn private_dir() -> Result<PathBuf> {
        let dir = std::env::temp_dir().join(hex::encode(random()?));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(dir)
    }

    #[test]
    fn old_unused_invite_remains_valid_and_is_still_single_use() -> Result<()> {
        let dir = private_dir()?;
        let mut registry = Registry::open(&dir, true)?;
        let token = registry.issue()?;
        let digest: Key = Sha256::digest(token.as_bytes()).into();
        let at = registry.db.serials[0].issued_at.unwrap();
        registry.db.serials[0].issued_at = Some(at.saturating_sub(10 * 365 * 86400));
        assert_eq!(
            registry.register([6; 32], [7; 32], &token)?,
            [100, 64, 0, 2]
        );
        assert!(registry.db.invites.is_empty());
        let err = bind_invite(&mut registry.db.clone(), digest, [8; 32], at).unwrap_err();
        assert!(err.is::<InviteRejected>());
        drop(registry);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn address_rotation_consumes_invite_and_preserves_authenticated_retry() -> Result<()> {
        let dir = private_dir()?;
        let mut registry = Registry::open(&dir, true)?;
        let first = registry.issue()?;
        let ip = registry.register([1; 32], [2; 32], &first)?;
        let rotation = registry.issue()?;
        assert_eq!(registry.register([1; 32], [2; 32], &rotation)?, ip);
        drop(registry);
        let mut registry = Registry::open(&dir, false)?;
        assert!(registry.register([3; 32], [4; 32], &rotation).is_err());
        assert_eq!(registry.register([1; 32], [2; 32], &rotation)?, ip);
        assert_eq!(registry.register([1; 32], [2; 32], "")?, ip);
        drop(registry);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn relay_authorization_tracks_only_the_current_nonrevoked_pair() -> Result<()> {
        let dir = private_dir()?;
        let mut registry = Registry::open(&dir, true)?;
        let machine = [31; 32];
        let old_node = [32; 32];
        let current_node = [33; 32];
        let first = registry.issue()?;
        registry.register(machine, old_node, &first)?;
        assert!(registry.contains_device(machine, old_node)?);
        assert!(!registry.contains_device([30; 32], old_node)?);

        let rotation = registry.issue()?;
        registry.register(machine, current_node, &rotation)?;
        assert!(!registry.contains_device(machine, old_node)?);
        assert!(registry.contains_device(machine, current_node)?);
        registry.revoke(current_node)?;
        assert!(!registry.contains_device(machine, current_node)?);
        drop(registry);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn abort_invites_persists_without_removing_devices() -> Result<()> {
        let dir = private_dir()?;
        let mut registry = Registry::open(&dir, true)?;
        let enrollment = registry.issue()?;
        registry.register([1; 32], [2; 32], &enrollment)?;
        let abandoned = [registry.issue()?, registry.issue()?];
        let active = registry.table();

        assert_eq!(registry.abort_invites()?.0, 2);
        assert_eq!(registry.abort_invites()?.0, 0);
        assert!(registry.table() == active);
        drop(registry);

        let mut reopened = Registry::open(&dir, false)?;
        assert!(reopened.table() == active);
        assert!(reopened.register([3; 32], [4; 32], &abandoned[0]).is_err());
        assert!(reopened.register([5; 32], [6; 32], &abandoned[1]).is_err());
        drop(reopened);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn browser_redemption_is_purpose_separated_durable_and_retry_safe() -> Result<()> {
        let dir = private_dir()?;
        let mut registry = Registry::open(&dir, true)?;
        let wireguard_invite = registry.issue()?;
        registry.register([71; 32], [72; 32], &wireguard_invite)?;
        let generation = registry.table().0;
        let now = unix_seconds()?;
        let invite = registry.issue_browser_invite_at(600, now)?;
        let session_token = format!("{BROWSER_SESSION_PREFIX}{}", "a".repeat(64));

        assert_eq!(registry.table().0, generation);
        let wrong_purpose = registry
            .redeem_browser_invite_at(&wireguard_invite, &session_token, 3600, now + 1)
            .unwrap_err();
        assert!(wrong_purpose.is::<InviteRejected>());
        let wrong_purpose = registry
            .register([73; 32], [74; 32], &invite.token)
            .unwrap_err();
        assert!(wrong_purpose.is::<InviteRejected>());
        let first =
            registry.redeem_browser_invite_at(&invite.token, &session_token, 3600, now + 1)?;
        assert_eq!(first.status, "active");
        assert_eq!(registry.table().0, generation);
        let retry =
            registry.redeem_browser_invite_at(&invite.token, &session_token, 3600, now + 2)?;
        assert_eq!(retry.id, first.id);
        assert_eq!(retry.expires_at, first.expires_at);
        assert_eq!(registry.list_browser_sessions()?.len(), 1);

        let different_retry = format!("{BROWSER_SESSION_PREFIX}{}", "b".repeat(64));
        let replay = registry
            .redeem_browser_invite_at(&invite.token, &different_retry, 3600, now + 2)
            .unwrap_err();
        assert!(replay.is::<InviteRejected>());
        assert!(registry
            .lookup_browser_session_at(&session_token, now + 2)?
            .is_some());
        assert!(registry
            .lookup_browser_session_at(&different_retry, now + 2)?
            .is_none());

        let bytes = fs::read(dir.join("registry.postcard"))?;
        assert!(!bytes
            .windows(invite.token.len())
            .any(|window| window == invite.token.as_bytes()));
        assert!(!bytes
            .windows(session_token.len())
            .any(|window| window == session_token.as_bytes()));
        assert!(bytes.starts_with(b"HSM3"));
        drop(registry);

        let mut restored = Registry::open(&dir, false)?;
        let recovered = restored
            .lookup_browser_session_at(&session_token, now + 3)?
            .unwrap();
        assert_eq!(recovered.id, first.id);
        let retry_after_restart =
            restored.redeem_browser_invite_at(&invite.token, &session_token, 3600, now + 3)?;
        assert_eq!(retry_after_restart.id, first.id);
        assert_eq!(restored.table().0, generation);
        drop(restored);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn browser_invite_and_session_expiry_and_revocation_persist() -> Result<()> {
        let dir = private_dir()?;
        let mut registry = Registry::open(&dir, true)?;
        let now = unix_seconds()?.saturating_sub(60);
        let expired = registry.issue_browser_invite_at(10, now)?;
        let expired_session = format!("{BROWSER_SESSION_PREFIX}{}", "c".repeat(64));
        assert!(registry
            .redeem_browser_invite_at(&expired.token, &expired_session, 30, now + 10)
            .unwrap_err()
            .is::<InviteRejected>());
        assert!(registry.list_browser_sessions()?.is_empty());
        let expired_info = registry
            .list_browser_invites()?
            .into_iter()
            .find(|item| item.id == expired.id)
            .unwrap();
        assert_eq!(expired_info.status, "expired");

        let generation = registry.table().0;
        let invite = registry.issue_browser_invite_at(600, now)?;
        let session_token = format!("{BROWSER_SESSION_PREFIX}{}", "d".repeat(64));
        let session =
            registry.redeem_browser_invite_at(&invite.token, &session_token, 20, now + 1)?;
        assert_eq!(
            registry
                .lookup_browser_session_status_at(&session_token, now + 20)?
                .unwrap()
                .status,
            "active"
        );
        assert!(registry
            .lookup_browser_session_at(&session_token, now + 20)?
            .is_some());
        assert_eq!(
            registry
                .lookup_browser_session_status_at(&session_token, now + 21)?
                .unwrap()
                .status,
            "expired"
        );
        assert!(registry
            .lookup_browser_session_at(&session_token, now + 21)?
            .is_none());

        registry.revoke_browser_session(&session.id)?;
        assert!(registry.lookup_browser_session(&session_token)?.is_none());
        assert_eq!(
            registry
                .lookup_browser_session_status(&session_token)?
                .unwrap()
                .status,
            "revoked"
        );
        assert_eq!(registry.table().0, generation);
        assert!(registry
            .redeem_browser_invite_at(&invite.token, &session_token, 20, now + 2)
            .unwrap_err()
            .is::<InviteRejected>());
        let revoked = registry.list_browser_sessions()?.remove(0);
        assert_eq!(revoked.status, "revoked");
        drop(registry);

        let mut restored = Registry::open(&dir, false)?;
        assert!(restored.lookup_browser_session(&session_token)?.is_none());
        assert_eq!(
            restored
                .lookup_browser_session_status(&session_token)?
                .unwrap()
                .status,
            "revoked"
        );
        assert_eq!(
            restored.list_browser_sessions()?.remove(0).status,
            "revoked"
        );
        let invite_info = restored
            .list_browser_invites()?
            .into_iter()
            .find(|item| item.id == invite.id)
            .unwrap();
        assert_eq!(invite_info.status, "revoked");
        assert!(restored.revoke_browser_session(&session.id).is_ok());
        drop(restored);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn revoking_browser_invite_revokes_its_session_and_blocks_retry() -> Result<()> {
        let dir = private_dir()?;
        let mut registry = Registry::open(&dir, true)?;
        let now = unix_seconds()?.saturating_sub(60);
        let invite = registry.issue_browser_invite_at(600, now)?;
        let session_token = format!("{BROWSER_SESSION_PREFIX}{}", "e".repeat(64));
        let session =
            registry.redeem_browser_invite_at(&invite.token, &session_token, 3600, now + 1)?;
        registry.revoke_browser_invite(&invite.id)?;
        assert!(registry.lookup_browser_session(&session_token)?.is_none());
        assert_eq!(registry.list_browser_invites()?[0].status, "revoked");
        assert_eq!(registry.list_browser_sessions()?[0].status, "revoked");
        assert!(registry
            .redeem_browser_invite_at(&invite.token, &session_token, 3600, now + 2)
            .unwrap_err()
            .is::<InviteRejected>());
        drop(registry);

        let mut restored = Registry::open(&dir, false)?;
        assert!(restored.lookup_browser_session(&session_token)?.is_none());
        assert_eq!(restored.list_browser_sessions()?[0].status, "revoked");
        assert!(restored.revoke_browser_invite(&invite.id).is_ok());
        assert!(restored.revoke_browser_session(&session.id).is_ok());
        drop(restored);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn uncertain_browser_redemption_is_poisoned_then_retryable_after_reopen() -> Result<()> {
        let dir = private_dir()?;
        let mut registry = Registry::open(&dir, true)?;
        let now = unix_seconds()?;
        let invite = registry.issue_browser_invite_at(600, now)?;
        let session_token = format!("{BROWSER_SESSION_PREFIX}{}", "f".repeat(64));

        let mut recovery = registry.monitor_writes();
        crate::raw::fail_next_checkpoint_for_test();
        assert!(registry
            .redeem_browser_invite_at(&invite.token, &session_token, 3600, now + 1)
            .is_err());
        assert_eq!(recovery.try_recv(), Ok(()));
        assert!(registry
            .redeem_browser_invite_at(&invite.token, &session_token, 3600, now + 2)
            .is_err());
        drop(registry);

        let mut restored = Registry::open(&dir, false)?;
        let recovered =
            restored.redeem_browser_invite_at(&invite.token, &session_token, 3600, now + 2)?;
        assert_eq!(restored.list_browser_sessions()?.len(), 1);
        assert_eq!(restored.list_browser_sessions()?[0].id, recovered.id);
        assert_eq!(restored.table().0, 1);
        drop(restored);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn hsm1_migration_preserves_issued_invite_and_checkpoints_hsm3() -> Result<()> {
        #[derive(Serialize)]
        struct LegacyRecords {
            magic: [u8; 4],
            generation: u64,
            devices: Vec<Device>,
            invites: Vec<Key>,
        }

        let dir = private_dir()?;
        let invite = "reader-0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let digest: Key = Sha256::digest(invite.as_bytes()).into();
        let legacy = LegacyRecords {
            magic: *b"HSM1",
            generation: 7,
            devices: Vec::new(),
            invites: vec![digest],
        };
        fs::write(
            dir.join("registry.postcard"),
            postcard::to_allocvec(&legacy)?,
        )?;

        let mut registry = Registry::open(&dir, false)?;
        let issued = registry.list_serials()?;
        assert_eq!(issued.len(), 1);
        assert_eq!(issued[0].serial, serial_text(&serial_for_digest(&digest)));
        assert_eq!(issued[0].status, "issued");
        assert_eq!(issued[0].issued_at, None);
        assert!(fs::read(dir.join("registry.postcard"))?.starts_with(b"HSM3"));

        let machine = [41; 32];
        let node = [42; 32];
        assert_eq!(registry.register(machine, node, invite)?, [100, 64, 0, 2]);
        assert_eq!(registry.list_serials()?[0].status, "enrolled");
        drop(registry);
        let restored = Registry::open(&dir, false)?;
        assert_eq!(restored.table().1[0].key, node);
        assert_eq!(restored.list_serials()?[0].enrolled_at.is_some(), true);
        drop(restored);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn hsm2_migration_preserves_wireguard_state_and_checkpoints_hsm3() -> Result<()> {
        let dir = private_dir()?;
        let mut registry = Registry::open(&dir, true)?;
        let enrolled = registry.issue()?;
        let machine = [81; 32];
        let node = [82; 32];
        registry.register(machine, node, &enrolled)?;
        let outstanding = registry.issue()?;
        let revoked_invite = registry.issue()?;
        let revoked_node = [83; 32];
        registry.register([84; 32], revoked_node, &revoked_invite)?;
        registry.revoke(revoked_node)?;
        let generation = registry.table().0;
        let legacy = Hsm2Records {
            magic: *b"HSM2",
            generation,
            devices: registry.db.devices.clone(),
            invites: registry.db.invites.clone(),
            serials: registry.db.serials.clone(),
            revoked_nodes: registry.db.revoked_nodes.clone(),
        };
        fs::write(
            dir.join("registry.postcard"),
            postcard::to_allocvec(&legacy)?,
        )?;
        drop(registry);

        let mut restored = Registry::open(&dir, false)?;
        assert!(fs::read(dir.join("registry.postcard"))?.starts_with(b"HSM3"));
        assert_eq!(restored.table().0, generation);
        assert_eq!(restored.table().1.len(), 1);
        assert_eq!(restored.table().1[0].key, node);
        let serials = restored.list_serials()?;
        assert_eq!(serials.len(), 3);
        assert!(serials.iter().any(|serial| serial.status == "enrolled"));
        assert!(serials.iter().any(|serial| serial.status == "revoked"));
        assert!(serials.iter().any(|serial| serial.status == "issued"));
        assert_eq!(
            restored.register([85; 32], [86; 32], &outstanding)?,
            [100, 64, 0, 3]
        );
        drop(restored);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn serial_lifecycle_is_private_durable_and_replay_safe() -> Result<()> {
        let dir = private_dir()?;
        let mut registry = Registry::open(&dir, true)?;
        let invite = registry.issue()?;
        let serial = registry.list_serials()?[0].serial.clone();
        assert_eq!(serial.len(), 24);
        assert!(serial
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)));
        let issued = registry.list_serials()?.remove(0);
        assert_eq!(issued.status, "issued");
        assert!(issued.issued_at.is_some());
        assert_eq!(issued.enrolled_at, None);
        assert_eq!(issued.revoked_at, None);
        assert_eq!(issued.device_id, None);
        let json = serde_json::to_string(&issued)?;
        assert!(json.contains("\"serial\""));
        assert!(json.contains("\"status\":\"issued\""));
        assert!(!json.contains(&invite));
        assert!(!json.contains("100.64."));

        let machine = [51; 32];
        let node = [52; 32];
        assert_eq!(
            registry
                .registration_log_context(&machine, &node, &invite)
                .unwrap()
                .1,
            "enrolled"
        );
        let ip = registry.register(machine, node, &invite)?;
        assert_eq!(
            registry
                .registration_log_context(&machine, &node, &invite)
                .unwrap()
                .1,
            "renewed"
        );
        assert_eq!(registry.register(machine, node, &invite)?, ip);
        let enrolled = registry.list_serials()?.remove(0);
        assert_eq!(enrolled.status, "enrolled");
        assert!(enrolled.enrolled_at.is_some());
        assert_eq!(enrolled.device_id, Some(device_id(&node)));
        assert_eq!(registry.table().1.len(), 1);

        let refresh = registry.issue()?;
        assert_eq!(
            registry
                .registration_log_context(&machine, &node, &refresh)
                .unwrap()
                .1,
            "renewed"
        );
        registry.register(machine, node, &refresh)?;
        let refresh_serial = registry
            .list_serials()?
            .into_iter()
            .find(|entry| entry.serial != serial)
            .unwrap()
            .serial;
        let other_invite = registry.issue()?;
        let other_node = [53; 32];
        registry.register([54; 32], other_node, &other_invite)?;
        assert!(registry
            .register(machine, node, &other_invite)
            .unwrap_err()
            .is::<InviteRejected>());
        assert_eq!(registry.register(machine, node, "")?, ip);
        let other_serial = registry
            .list_serials()?
            .into_iter()
            .find(|entry| entry.device_id == Some(device_id(&other_node)))
            .unwrap()
            .serial;

        registry.revoke_serial(&serial)?;
        let serials = registry.list_serials()?;
        assert_eq!(serials.len(), 3);
        assert_eq!(
            serials
                .iter()
                .find(|entry| entry.serial == serial)
                .unwrap()
                .status,
            "revoked"
        );
        assert_eq!(
            serials
                .iter()
                .find(|entry| entry.serial == refresh_serial)
                .unwrap()
                .status,
            "revoked"
        );
        assert_eq!(
            serials
                .iter()
                .find(|entry| entry.serial == other_serial)
                .unwrap()
                .status,
            "enrolled"
        );
        assert_eq!(registry.table().1.len(), 1);
        assert_eq!(registry.table().1[0].key, other_node);
        let revoked_at = serials
            .iter()
            .find(|entry| entry.serial == serial)
            .unwrap()
            .revoked_at;
        assert!(revoked_at.is_some());
        registry.revoke_serial(&serial)?;
        assert_eq!(
            registry
                .list_serials()?
                .iter()
                .find(|entry| entry.serial == serial)
                .unwrap()
                .revoked_at,
            revoked_at
        );

        let old_token = registry.register(machine, node, &refresh).unwrap_err();
        assert!(old_token.is::<InviteRejected>());
        let new_invite = registry.issue()?;
        let replay = registry.register(machine, node, &new_invite).unwrap_err();
        assert!(replay.is::<InviteRejected>());
        assert_eq!(
            registry.register([54; 32], other_node, "")?,
            [100, 64, 0, 3]
        );
        drop(registry);

        let mut restored = Registry::open(&dir, false)?;
        assert_eq!(restored.table().1.len(), 1);
        assert_eq!(
            restored
                .list_serials()?
                .iter()
                .find(|entry| entry.serial == serial)
                .unwrap()
                .status,
            "revoked"
        );
        assert_eq!(restored.revoke_serial(&serial)?, Vec::<String>::new());
        drop(restored);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn revoking_an_unspent_serial_marks_it_and_rejects_replay() -> Result<()> {
        let dir = private_dir()?;
        let mut registry = Registry::open(&dir, true)?;
        let invite = registry.issue_for_discovery("client-onion.example")?;
        let serial = registry.list_serials()?[0].serial.clone();
        assert_eq!(
            registry.revoke_serial(&serial)?,
            vec!["client-onion.example"]
        );
        let revoked = registry.list_serials()?.remove(0);
        assert_eq!(revoked.status, "revoked");
        assert!(revoked.revoked_at.is_some());
        assert_eq!(revoked.device_id, None);
        let err = registry.register([61; 32], [62; 32], &invite).unwrap_err();
        assert!(err.is::<InviteRejected>());
        assert!(registry.revoke_serial(&serial).is_ok());
        drop(registry);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn uncertain_checkpoint_poison_blocks_changed_registration_until_reopen() -> Result<()> {
        let dir = private_dir()?;
        let mut registry = Registry::open(&dir, true)?;
        let invite = registry.issue()?;
        let machine = [11; 32];
        let node = [12; 32];

        let mut recovery = registry.monitor_writes();
        crate::raw::fail_next_checkpoint_for_test();
        assert!(registry.register(machine, node, &invite).is_err());
        assert_eq!(recovery.try_recv(), Ok(()));
        assert!(registry.register(machine, [13; 32], &invite).is_err());
        assert!(registry.issue().is_err());
        drop(registry);

        // The write reached the registry file before the injected checkpoint
        // error. Reopening resolves the completed snapshot; the same binding
        // can retry idempotently, while a different key cannot reuse its invite.
        let mut reopened = Registry::open(&dir, false)?;
        let assigned = reopened.register(machine, node, "")?;
        assert_eq!(assigned, [100, 64, 0, 2]);
        assert!(reopened.register(machine, [13; 32], &invite).is_err());
        drop(reopened);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
