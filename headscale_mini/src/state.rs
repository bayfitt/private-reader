//! Only the controller owns this file. Readers receive authenticated public keys.
mod management;
use anyhow::{bail, ensure, Context, Result};
use peer_wire::Peer;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    net::SocketAddr,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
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
// Match the signed Reader profile. A cached node is authenticated separately
// and can reconnect after its one-use enrollment ticket has expired.
const INVITE_LIFETIME: u64 = 365 * 86400;
const MAX_DISCOVERY_KEY_BYTES: usize = 256;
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
}

// HSM1 is the pre-serial state layout. Keep its exact schema for a one-time,
// checkpointed migration instead of making new readers guess at old bytes.
#[derive(Deserialize)]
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
    let tmp = path.with_extension("new");
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    fs::rename(&tmp, path)?;
    File::open(path.parent().context("no directory")?)?.sync_all()?;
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

pub fn device_id(key: &Key) -> String {
    let digest = Sha256::digest(key);
    hex::encode_upper(&digest[..12])
}

fn unix_seconds() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn validate_records(records: &Records) -> Result<()> {
    ensure!(
        records.magic == *b"HSM2"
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
    Ok(())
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
    if serial
        .issued_at
        .is_some_and(|issued| at.saturating_sub(issued) >= INVITE_LIFETIME)
    {
        return Err(InviteRejected.into());
    }
    records.invites.swap_remove(invite_index);
    serial.enrolled_at = Some(at);
    serial.device_key = Some(key);
    Ok(())
}

impl Registry {
    pub fn open(dir: &Path, init: bool) -> Result<Self> {
        let path = dir.join("registry.postcard");
        let lock = File::open(dir)?;
        ensure!(
            lock.metadata()?.permissions().mode() & 0o077 == 0,
            "private state directory must have mode 0700"
        );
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
                magic: *b"HSM2",
                generation: 1,
                devices: Vec::new(),
                invites: Vec::new(),
                serials: Vec::new(),
                revoked_nodes: Vec::new(),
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
            if bytes.starts_with(b"HSM2") {
                let (records, rest) = postcard::take_from_bytes::<Records>(&bytes)?;
                ensure!(rest.is_empty(), "invalid state");
                validate_records(&records)?;
                records
            } else {
                let (legacy, rest) = postcard::take_from_bytes::<Hsm1Records>(&bytes)?;
                ensure!(rest.is_empty() && legacy.magic == *b"HSM1", "invalid state");
                let records = Records {
                    magic: *b"HSM2",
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
                };
                validate_records(&records)?;
                let migrated = postcard::to_allocvec(&records)?;
                ensure!(migrated.len() <= MAX_STATE_BYTES, "invalid state size");
                atomic_write(&path, &migrated).context("migrating HSM1 registry")?;
                crate::raw::checkpoint()
                    .context("HSM1 migration checkpoint outcome is uncertain; restart required")?;
                records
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
    fn expired_unused_ticket_cannot_enroll_even_without_client_validation() -> Result<()> {
        let dir = private_dir()?;
        let mut registry = Registry::open(&dir, true)?;
        let token = registry.issue()?;
        let digest: Key = Sha256::digest(token.as_bytes()).into();
        let at = registry.db.serials[0].issued_at.unwrap();
        let mut on_time = registry.db.clone();
        bind_invite(&mut on_time, digest, [7; 32], at + INVITE_LIFETIME - 1)?;
        assert!(on_time.invites.is_empty());
        let mut late = registry.db.clone();
        let err = bind_invite(&mut late, digest, [7; 32], at + INVITE_LIFETIME).unwrap_err();
        assert!(err.is::<InviteRejected>());
        assert_eq!(late.invites.len(), 1);
        assert_eq!(late.serials[0].enrolled_at, None);
        registry.db.serials[0].issued_at = Some(at.saturating_sub(INVITE_LIFETIME));
        assert!(registry.register([6; 32], [7; 32], &token).is_err());
        assert!(registry.db.devices.is_empty());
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
    fn hsm1_migration_preserves_issued_invite_and_checkpoints_hsm2() -> Result<()> {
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
        assert!(fs::read(dir.join("registry.postcard"))?.starts_with(b"HSM2"));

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
