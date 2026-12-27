//! All authority lives on the signed broker volume. Host-side names and
//! event history are descriptive and cannot grant or restore access.
mod browser;
mod invites;
mod store;
use crate::{
    disk::{Guest, save_json, sync},
    events::{self, Health, id, now},
    sign::{self, Config, command, read_hash},
};
use anyhow::{Context, Result, bail, ensure};
use invites::{Pending, VaultEntry};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    net::SocketAddr,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};
use store::Store;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Endpoints {
    v4: Option<SocketAddr>,
    v6: SocketAddr,
    reflectors: Vec<SocketAddr>,
}

#[derive(Clone, Deserialize)]
struct Record {
    serial: String,
    status: String,
    issued_at: Option<u64>,
    enrolled_at: Option<u64>,
    revoked_at: Option<u64>,
    device_id: Option<String>,
}
#[derive(Clone, Serialize, Deserialize, Default)]
struct Entry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vault: Option<VaultEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<Pending>,
    name: String,
    created_at: u64,
    device: Option<String>,
    enrolled: Option<u64>,
    revoked: Option<u64>,
    sha256: String,
    size: u64,
    events: Vec<(u64, String)>,
}
impl Entry {
    fn add(&mut self, at: u64, action: &str) {
        let event = (at, action.to_owned());
        if !self.events.contains(&event) {
            self.events.push(event);
            self.events.sort_unstable();
            if self.events.len() > 64 {
                self.events.remove(0);
            }
        }
    }
    fn issued(&self) -> bool {
        self.pending.is_none()
            && self.revoked.is_none()
            && self.enrolled.is_none()
            && !self.expired()
    }
    fn expired(&self) -> bool {
        self.created_at != 0 && now().saturating_sub(self.created_at) >= 365 * 86400
    }
    fn label(&self) -> &'static str {
        if self.pending.is_some() {
            return "pending";
        }
        if self.status() == "issued" && self.expired() {
            "expired"
        } else {
            self.status()
        }
    }
    fn status(&self) -> &'static str {
        if self.revoked.is_some() {
            "revoked"
        } else if self.enrolled.is_some() {
            "enrolled"
        } else {
            "issued"
        }
    }
}
type Index = BTreeMap<String, Entry>;

// The registry retains revoked serials for audit. Outstanding invitations also
// consume a potential address until revoked. Do not mint a ticket we cannot use.
fn capacity(map: &Index) -> bool {
    map.len() < 2048 && map.values().filter(|e| e.revoked.is_none()).count() < 253
}

pub struct Console {
    pub base: PathBuf,
    pub config: Config,
    pub csrf: String,
    store: Store,
    _lock: File,
}

/// Check both legacy file journals and the embedded Turso commit journal
/// before an offline to live transition.
pub fn has_pending_database_change(base: &Path) -> Result<bool> {
    if !base.join("reader-operator.db").try_exists()? {
        return Ok(false);
    }
    let store = Store::open(base, &Index::new(), 0)?;
    Ok(store.pending_snapshot()?.is_some())
}

pub struct Package {
    pub file: PathBuf,
    pub sha256: String,
    pub size: u64,
}
pub fn valid_name(value: &str) -> bool {
    value.encode_utf16().count() <= 80
        && !value
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}

fn registry(guest: &Guest) -> Result<Vec<Record>> {
    let raw = command(
        Command::new(&guest.admin)
            .arg("list-serials")
            .arg(&guest.reader),
    )?;
    let list: Vec<Record> = serde_json::from_slice(&raw)?;
    ensure!(
        list.iter().all(|r| id(&r.serial)
            && matches!(r.status.as_str(), "revoked" | "issued" | "enrolled")
            && r.device_id.as_deref().is_none_or(id)),
        "bad broker records"
    );
    Ok(list)
}
fn sync_records(list: &mut Index, records: &[Record]) -> Result<()> {
    for r in records {
        let e = list.entry(r.serial.clone()).or_default();
        e.created_at = r.issued_at.unwrap_or(e.created_at);
        e.enrolled = r.enrolled_at;
        e.revoked = r.revoked_at;
        e.device = r.device_id.clone();
        if let Some(t) = e.enrolled {
            e.add(t, "Device enrolled");
        }
        if let Some(t) = e.revoked {
            e.add(t, "Access revoked");
        }
        ensure!(e.status() == r.status, "inconsistent registry status");
    }
    ensure!(
        records.len() == list.len(),
        "operator index and registry differ"
    );
    Ok(())
}

fn recover_legacy(base: &Path, config: &Config) -> Result<()> {
    ensure!(
        !config.live,
        "legacy pending state needs an offline reconciliation"
    );
    let guest = Guest::open(base)?;
    let pending = base.join("change.pending");
    let mut proposed: Index = serde_json::from_reader(File::open(&pending)?)?;
    let records = registry(&guest)?;
    ensure!(
        proposed.keys().all(|serial| id(serial)),
        "bad pending index"
    );
    for serial in proposed
        .keys()
        .filter(|serial| !records.iter().any(|record| &record.serial == *serial))
    {
        let package = base
            .join("apks")
            .join(format!("Private-Reader-{serial}.apk"));
        if package.try_exists()? {
            fs::remove_file(package)?;
        }
    }
    proposed.retain(|serial, _| records.iter().any(|record| &record.serial == serial));
    sync_records(&mut proposed, &records)?;
    save_json(&base.join("names.json"), &proposed)?;
    fs::remove_file(pending)?;
    sync(base)?;
    drop(guest);
    Ok(())
}
// A renewal confirms the control exchange only. The next read can still
// travel over direct UDP. Normalize saved labels before de-duplicating logs.
const LEASE_RENEWED: &str = "WireGuard lease renewed via Tor";

fn apply_events(index: &mut Index, log: &[events::Event]) {
    let mut devices = BTreeMap::new();
    for (serial, entry) in index.iter_mut() {
        for (_, label) in &mut entry.events {
            if label == "Device reconnected through Tor" {
                *label = LEASE_RENEWED.into();
            }
        }
        if let Some(device) = &entry.device {
            devices.insert(device.clone(), serial.clone());
        }
    }
    for event in log {
        let Some(serial) = event
            .serial
            .as_ref()
            .or_else(|| event.device.as_ref().and_then(|k| devices.get(k)))
        else {
            continue;
        };
        let Some(e) = index.get_mut(serial) else {
            continue;
        };
        if event.at < e.created_at
            || e.revoked
                .is_some_and(|t| event.at > t && event.kind != "refused")
        {
            continue;
        }
        match event.kind.as_str() {
            "enrolled" | "renewed" => {
                if let Some(d) = &event.device {
                    e.device = Some(d.clone());
                    e.enrolled.get_or_insert(event.at);
                    devices.insert(d.clone(), serial.clone());
                }
                e.add(
                    event.at,
                    if event.kind == "enrolled" {
                        "Device enrolled"
                    } else {
                        LEASE_RENEWED
                    },
                );
            }
            "refused" => e.add(event.at, "Enrollment refused"),
            "activity" => e.add(event.at, "Authenticated WireGuard activity"),
            _ => {}
        }
    }
}

impl Console {
    pub fn load(base: &Path) -> Result<Self> {
        let base = base.canonicalize()?;
        ensure!(
            base.metadata()?.permissions().mode() & 0o077 == 0,
            "operator requires private storage"
        );
        let lock = File::open(base.join("apks"))?;
        lock.try_lock().context("operator already active")?;
        let config: Config = serde_json::from_reader(File::open(base.join("console.json"))?)?;
        ensure!(
            config
                .host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b))
                && !config.host.is_empty(),
            "bad console host"
        );
        let legacy_pending = base.join("change.pending");
        if legacy_pending.try_exists()? {
            recover_legacy(&base, &config)?;
        }
        let legacy_index = base.join("names.json");
        let legacy: Index = if legacy_index.try_exists()? {
            serde_json::from_reader(File::open(&legacy_index)?)?
        } else {
            Index::new()
        };
        ensure!(
            legacy.keys().all(|serial| id(serial)),
            "invalid legacy serial"
        );
        let legacy_epoch_path = base.join("invite-epoch.json");
        let legacy_epoch = if legacy_epoch_path.try_exists()? {
            serde_json::from_reader(File::open(&legacy_epoch_path)?)?
        } else {
            0
        };
        let store = Store::open(&base, &legacy, legacy_epoch)?;
        store.migrate_finished(&base)?;

        let mut csrf = [0; 32];
        getrandom::fill(&mut csrf).map_err(|_| anyhow::anyhow!("entropy unavailable"))?;
        let this = Self {
            base,
            config,
            csrf: hex::encode(csrf),
            store,
            _lock: lock,
        };
        if this.store.pending_snapshot()?.is_some() {
            this.recover_database()?;
        }
        Ok(this)
    }
    fn path(&self, serial: &str) -> PathBuf {
        self.base
            .join("apks")
            .join(format!("Private-Reader-{serial}.apk"))
    }
    fn index(&self) -> Result<Index> {
        if self.store.pending_snapshot()?.is_some() {
            self.recover_database()?;
        }
        let mut map = self.store.load_index()?;
        ensure!(map.keys().all(|k| id(k)), "invalid serial");
        apply_events(&mut map, &events::recent(&self.base)?);
        let mut purged = false;
        for entry in map.values_mut() {
            if entry.enrolled.is_some()
                || entry.revoked.is_some()
                || (entry.expired() && entry.pending.is_none())
            {
                purged |= entry.vault.take().is_some();
                if entry.pending == Some(Pending::Issue) {
                    entry.pending = None;
                }
            }
        }
        if purged {
            self.store.save_index(&map)?;
        }
        Ok(map)
    }
    fn offline_guest(&self) -> Result<Guest> {
        ensure!(
            !self.config.live,
            "offline recovery requires a stopped test guest"
        );
        Guest::open(&self.base)
    }
    fn recover_database(&self) -> Result<()> {
        // A crash can land between the two atomic renames. Reconcile only
        // from the unmounted guest. Never roll the grant state backwards.
        let guest = self.offline_guest()?;
        let mut proposed = self
            .store
            .pending_snapshot()?
            .context("missing pending database snapshot")?;
        let records = registry(&guest)?;
        ensure!(proposed.keys().all(|k| id(k)), "bad pending index");
        for serial in proposed
            .keys()
            .filter(|k| !records.iter().any(|r| &r.serial == *k))
        {
            if self.path(serial).try_exists()? {
                fs::remove_file(self.path(serial))?;
            }
        }
        proposed.retain(|k, _| records.iter().any(|r| &r.serial == k));
        sync_records(&mut proposed, &records)?;
        self.store.save_index_and_clear_pending(&proposed)?;
        drop(guest);
        Ok(())
    }
    fn commit(&self, guest: &Guest, map: &Index, new: Option<(&Path, &str)>) -> Result<()> {
        let disk = guest.prepare()?;
        self.store.save_pending_snapshot(map)?;
        if let Some((package, serial)) = new {
            fs::hard_link(package, self.path(serial))?;
            sync(&self.base.join("apks"))?;
        }
        guest.switch(&disk)?;
        self.store.save_index_and_clear_pending(map)?;
        Ok(())
    }
    pub fn state(&self) -> Result<Value> {
        let status = Health::current(&self.base);
        let healthy = status.as_ref().is_some_and(Health::ready);
        let registration = status.as_ref().is_some_and(Health::can_register_invite);
        let label = if !self.config.live {
            "Private test"
        } else if healthy {
            "Ready"
        } else if registration {
            "Tor publication unconfirmed"
        } else if status.is_some() {
            "Starting"
        } else {
            "Offline"
        };
        let index = self.index()?;
        let online = self.base.join("management.json").is_file();
        let can_issue =
            capacity(&index) && !index.values().any(|e| e.pending == Some(Pending::Issue));
        let items: Vec<_> = index
            .into_iter()
            .map(|(serial, e)| {
                let available = e.issued() && e.size > 0 && self.path(&serial).is_file();
                let events: Vec<_> = e
                    .events
                    .iter()
                    .rev()
                    .map(|(at, action)| json!({"at":at,"action":action}))
                    .collect();
                json!({"name":e.name,"serial":serial,"status":e.label(),"created_at":e.created_at,
                   "copyable":online && e.issued() && e.vault.is_some(),"pending":e.pending,
                   "size":e.size,"sha256":e.sha256,"downloadable":available,"events":events})
            })
            .collect();
        let (browser_invites, can_issue_browser) = self.browser_dashboard_state()?;
        Ok(json!({"csrf":self.csrf,"items":items,"health":label,
            "mode":if self.config.live{"live"}else{"lab"},
            "online_issuance":online, "can_mint":can_issue && if online { registration } else { !self.config.live && self.base.join("template.apk").is_file() },
            "tor_publication_confirmed":healthy,
            "browser_invites":browser_invites,
            "can_issue_browser":can_issue_browser}))
    }
    pub fn download(&self, serial: &str, record: bool) -> Result<Package> {
        ensure!(id(serial), "bad serial");
        let mut map = self.index()?;
        let e = map.get_mut(serial).context("unknown serial")?;
        ensure!(e.issued() && e.size > 0, "invitation not available");
        let path = self.path(serial);
        let meta = path.symlink_metadata()?;
        ensure!(
            meta.is_file() && meta.len() == e.size && read_hash(&path)? == e.sha256,
            "modified APK"
        );
        let p = Package {
            file: path,
            sha256: e.sha256.clone(),
            size: e.size,
        };
        if record {
            e.add(now(), "APK download requested");
            self.store.save_index(&map)?;
        }
        Ok(p)
    }
    pub fn change(&self, serial: Option<&str>, action: &str, name: &str) -> Result<Value> {
        ensure!(valid_name(name), "invalid name");
        let mut map = self.index()?;
        if action != "name" && (self.config.live || self.base.join("management.json").is_file()) {
            ensure!(
                self.base.join("management.json").is_file(),
                "live issuance is not provisioned"
            );
            let id = match serial {
                None if action == "mint" => {
                    ensure!(
                        Health::current(&self.base).is_some_and(|h| h.can_register_invite()),
                        "service not ready"
                    );
                    self.create_code(&mut map, name)?
                }
                Some(s) if id(s) && matches!(action, "copy" | "revoke" | "retry") => s.to_string(),
                _ => bail!("invalid live command"),
            };
            return self.live_change(&mut map, &id, action);
        }
        if let Some(s) = serial {
            ensure!(id(s) && map.contains_key(s), "unknown serial");
            if action == "name" {
                let e = map.get_mut(s).context("unknown serial")?;
                e.name = name.trim().to_owned();
                e.add(now(), "Display name changed");
                self.store.save_index(&map)?;
                return Ok(json!({"ok":true,"serial":s}));
            }
            ensure!(action == "revoke", "bad action");
        } else {
            ensure!(action == "mint", "bad action");
            ensure!(capacity(&map), "no free device slots");
            if self.config.live {
                ensure!(
                    Health::current(&self.base).is_some_and(|h| h.ready()),
                    "not ready to issue"
                );
            }
            ensure!(
                read_hash(&self.base.join("template.apk"))? == self.config.template_sha256,
                "template missing or altered"
            );
        }
        let guest = self.offline_guest()?;
        let records = registry(&guest)?;
        sync_records(&mut map, &records)?;
        let result = match (serial, action) {
            (Some(s), "revoke") => {
                command(
                    Command::new(&guest.admin)
                        .arg("revoke-serial")
                        .arg(&guest.reader)
                        .arg(s),
                )?;
                sync_records(&mut map, &registry(&guest)?)?;
                ensure!(
                    map.get(s).is_some_and(|e| e.revoked.is_some()),
                    "revocation not applied"
                );
                self.commit(&guest, &map, None)?;
                let path = self.path(s);
                if path.try_exists()? {
                    fs::remove_file(path)?;
                    sync(&self.base.join("apks"))?;
                }
                s.to_owned()
            }
            (None, "mint") => self.issue(&guest, &mut map, name)?,
            _ => bail!("unknown mutation"),
        };
        drop(guest);
        Ok(json!({"ok":true,"serial":result}))
    }
    fn issue(&self, guest: &Guest, map: &mut Index, name: &str) -> Result<String> {
        ensure!(capacity(map), "no free device slots");
        let hints: Endpoints =
            serde_json::from_reader(File::open(self.base.join("state/endpoints.json"))?)?;
        ensure!(
            hints.v6.is_ipv6() && hints.v4.is_none_or(|s| s.is_ipv4()),
            "invalid hub addresses"
        );
        let stun = hints
            .reflectors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let pack = guest.tmp.join("ticket");
        let mint = self.base.join("bin/mint");
        let mut issue = Command::new(&mint);
        issue
            .arg("issue")
            .arg(&guest.admin)
            .arg(&guest.reader)
            .arg(self.base.join("signing-root"))
            .arg(self.config.epoch.to_string())
            .arg(&pack)
            .arg(hints.v6.to_string());
        if let Some(v4) = hints.v4 {
            issue.arg(v4.to_string());
        }
        sign::run(&mut issue, Some(&stun))?;
        let bytes = fs::read(pack.join("bootstrap.json"))?;
        let bundle: Value = serde_json::from_slice(&bytes)?;
        let serial = bundle["serial"]
            .as_str()
            .context("missing serial")?
            .to_owned();
        ensure!(
            id(&serial)
                && bundle["max_uses"] == 1
                && !map.contains_key(&serial)
                && !self.path(&serial).try_exists()?,
            "invalid or duplicate enrollment"
        );
        command(
            Command::new(&mint)
                .arg("check")
                .arg(pack.join("bootstrap.json")),
        )?;
        let apk = sign::apk(&self.base, &self.config, &guest.tmp, &bytes)?;
        let mut e = Entry {
            name: name.trim().to_owned(),
            created_at: now(),
            sha256: read_hash(&apk)?,
            size: apk.metadata()?.len(),
            ..Entry::default()
        };
        e.add(now(), "One-use APK signed");
        map.insert(serial.clone(), e);
        sync_records(map, &registry(guest)?)?;
        ensure!(
            map.get(&serial).is_some_and(Entry::issued),
            "registration not created"
        );
        self.commit(guest, map, Some((&apk, &serial)))?;
        Ok(serial)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_registration_and_external_publication_are_independent() {
        let mut h = Health {
            signed: true,
            catalog: true,
            seccomp: true,
            tor: true,
            ..Health::default()
        };
        assert!(h.can_register_invite());
        assert!(!h.ready());
        h.onion = true;
        assert!(h.ready());
        for bad in [
            Health {
                signed: false,
                ..h.clone()
            },
            Health {
                catalog: false,
                ..h.clone()
            },
            Health {
                seccomp: false,
                ..h.clone()
            },
            Health { tor: false, ..h },
        ] {
            assert!(!bad.can_register_invite());
            assert!(!bad.ready());
        }
    }
    #[test]
    fn expired_passes_are_not_downloadable_and_active_devices_keep_their_lease() {
        let mut e = Entry {
            created_at: now().saturating_sub(365 * 86400),
            ..Entry::default()
        };
        assert!(!e.issued());
        assert_eq!(e.label(), "expired");
        e.enrolled = Some(now() - 10);
        assert_eq!(e.label(), "enrolled");
        let mut map: Index = (0..253).map(|i| (format!("{i:024X}"), e.clone())).collect();
        assert!(!capacity(&map));
        map.values_mut().next().unwrap().revoked = Some(now());
        assert!(capacity(&map));
    }
    #[test]
    fn names_and_serials() {
        assert!(valid_name("בן"));
        assert!(!valid_name("x\n"));
        assert!(!valid_name(&"z".repeat(81)));
        assert!(!id("../../../../../../etc/passwd"));
        assert!(id("AABB00112233445566778899"));
    }
    #[test]
    fn renewal_does_not_claim_a_data_relay_or_duplicate_saved_history() {
        let key = "AABB00112233445566778899".to_string();
        let mut entry = Entry {
            enrolled: Some(1),
            device: Some("one".into()),
            ..Entry::default()
        };
        entry.add(2, "Device reconnected through Tor");
        let mut m = Index::from([(key.clone(), entry)]);
        let event = |at| events::Event {
            at,
            kind: "renewed".into(),
            serial: Some(key.clone()),
            device: Some("one".into()),
        };
        apply_events(&mut m, &[event(2), event(3)]);
        assert_eq!(
            m[&key].events,
            vec![(2, LEASE_RENEWED.into()), (3, LEASE_RENEWED.into())]
        );
        assert_eq!(m[&key].enrolled, Some(1));
    }

    #[test]
    fn activity_joins_only_on_known_devices_and_never_reactivates() {
        let key = "AABB00112233445566778899".to_string();
        let mut m = Index::from([(key.clone(), Entry::default())]);
        let activity = |v: &str| events::Event {
            at: 2,
            kind: "activity".into(),
            serial: None,
            device: Some(v.into()),
        };
        let join = events::Event {
            at: 1,
            kind: "enrolled".into(),
            serial: Some(key.clone()),
            device: Some("one".into()),
        };
        apply_events(&mut m, &[join.clone(), activity("two"), activity("one")]);
        assert_eq!(m[&key].events.len(), 2);
        assert_eq!(m[&key].status(), "enrolled");
        m.get_mut(&key).unwrap().revoked = Some(3);
        apply_events(&mut m, &[join]);
        assert_eq!(m[&key].status(), "revoked");
    }
}
