//! Reduce the two service logs to an allowlisted vocabulary. Markers are for
//! health and display only. Registry writes require a signed management request.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Write, pipe},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn id(value: &str) -> bool {
    value.len() == 24
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'A'..=b'F'))
}
#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub struct Health {
    pub at: u64,
    pub catalog: bool,
    pub signed: bool,
    pub tor: bool,
    pub onion: bool,
    pub seccomp: bool,
}
impl Health {
    /// Issuance uses the signed local control link. Arti can report partial
    /// publication during key rotation even while restricted streams work.
    /// This is a readiness check only. The broker must still sign a receipt.
    pub fn can_register_invite(&self) -> bool {
        self.signed && self.catalog && self.seccomp && self.tor
    }
    pub fn ready(&self) -> bool {
        self.can_register_invite() && self.onion
    }
    pub fn current(base: &Path) -> Option<Self> {
        let h: Self =
            serde_json::from_reader(File::open(base.join("state/health.json")).ok()?).ok()?;
        (h.at.abs_diff(now()) < 24).then_some(h)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Event {
    pub at: u64,
    pub kind: String,
    pub serial: Option<String>,
    pub device: Option<String>,
}
fn tag(s: &str, prefix: &str) -> Option<String> {
    s.strip_prefix(prefix)
        .filter(|raw| id(raw))
        .map(String::from)
}
fn parse(line: &str, broker: bool) -> Option<Event> {
    let parts = line.split_ascii_whitespace().collect::<Vec<_>>();
    let (kind, epoch, serial, device) = match (broker, parts.as_slice()) {
        (
            true,
            [
                "headscale_mini:",
                kind @ ("enrolled" | "renewed"),
                epoch,
                serial,
                device,
            ],
        ) => (
            *kind,
            *epoch,
            Some(tag(serial, "serial=")?),
            Some(tag(device, "device=")?),
        ),
        (true, ["headscale_mini:", "refused", epoch, serial]) => {
            ("refused", *epoch, Some(tag(serial, "serial=")?), None)
        }
        (false, ["reader-hub:", "activity", epoch, device]) => {
            ("activity", *epoch, None, Some(tag(device, "device=")?))
        }
        _ => return None,
    };
    let at = epoch.strip_prefix("at=")?.parse().ok()?;
    Some(Event {
        at,
        kind: kind.to_owned(),
        serial,
        device,
    })
}

struct Inner {
    path: PathBuf,
    health: Health,
    broker_active: bool,
    single_guest: bool,
    last_ack: Option<Instant>,
}
impl Inner {
    fn clear_broker_health(&mut self) {
        self.last_ack = None;
        self.health = Health {
            catalog: self.health.catalog && !self.single_guest,
            ..Health::default()
        };
    }

    fn expire_ack(&mut self, at: Instant) {
        if self
            .last_ack
            .is_some_and(|last| at.saturating_duration_since(last) >= Duration::from_secs(75))
        {
            self.health.signed = false;
            self.last_ack = None;
        }
    }

    fn observe(&mut self, broker: bool, line: &str) -> Result<()> {
        let h = &mut self.health;
        if broker {
            // Never forward a raw serial line. In particular, kernel diagnostics
            // and the onion service can contain addresses or private material.
            let failure = if line.starts_with("headscale_mini: startup or service failure:") {
                Some("broker exited with an error")
            } else if line.contains("panicked at")
                || line.contains("kernel panic")
                || line.contains("Uncaught panic:")
                || line.contains("Halting the machine...")
            {
                Some("guest panic")
            } else if line.contains("SIGSYS") {
                Some("guest syscall violation")
            } else if line.contains("out of memory") || line.contains("allocation failed") {
                Some("guest allocation failure")
            } else {
                None
            };
            if let Some(reason) = failure {
                eprintln!("Reader control guest reported {reason}");
                h.onion = false;
                h.signed = false;
            }
            if line == "headscale_mini: guest seccomp active before Tokio" {
                h.seccomp = true;
            }
            if line == "headscale_mini: Tor bootstrap complete" {
                h.tor = true;
            }
            if line.starts_with("headscale_mini: hub acknowledged generation ") {
                h.signed = true;
                self.last_ack = Some(Instant::now());
            }
            if line.starts_with("headscale_mini: onion status ") {
                h.onion = line.ends_with("reachable=true");
            }
        }
        if !broker || self.single_guest {
            if line.starts_with("reader-hub: verified snapshot shards=") {
                h.catalog = true;
            }
            if line.starts_with("reader-hub: peer grants expired") {
                h.signed = false;
            }
        }
        let event = parse(line, broker).or_else(|| {
            if broker && self.single_guest {
                parse(line, false)
            } else {
                None
            }
        });
        if let Some(event) = event {
            let dst = self.path.join("activity.ndjson");
            if fs::metadata(&dst).is_ok_and(|f| f.len() >= 4 * 1024 * 1024) {
                fs::rename(&dst, self.path.join("previous.ndjson"))?;
            }
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(dst)?;
            let mut line = serde_json::to_vec(&event)?;
            line.push(b'\n');
            file.write_all(&line)?;
            if event.kind != "activity" {
                file.sync_data()?;
            }
        }
        Ok(())
    }
}
pub struct Watch {
    inner: Arc<Mutex<Inner>>,
    threads: Vec<thread::JoinHandle<Result<()>>>,
    broker: Option<thread::JoinHandle<Result<()>>>,
}
impl Watch {
    pub fn new(base: &Path, single_guest: bool) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                path: base.join("state"),
                health: Health::default(),
                broker_active: false,
                single_guest,
                last_ack: None,
            })),
            threads: Vec::new(),
            broker: None,
        }
    }
    pub fn attach(&mut self, cmd: &mut Command, broker: bool) -> Result<()> {
        ensure!(
            !broker || self.broker.is_none(),
            "broker monitor already attached"
        );
        let (reader, writer) = pipe()?;
        cmd.stdout(writer.try_clone()?).stderr(writer);
        let inner = Arc::clone(&self.inner);
        if broker {
            inner
                .lock()
                .map_err(|_| anyhow::anyhow!("log monitor failed"))?
                .broker_active = true;
        }
        let task = thread::spawn(move || {
            let mut input = BufReader::new(reader);
            let mut line = Vec::with_capacity(512);
            let mut truncated = false;
            loop {
                line.clear();
                if input.by_ref().take(2048).read_until(b'\n', &mut line)? == 0 {
                    return Ok(());
                }
                if !line.ends_with(b"\n") {
                    truncated = true;
                    continue;
                }
                if std::mem::take(&mut truncated) {
                    continue;
                }
                let Ok(text) = std::str::from_utf8(&line) else {
                    continue;
                };
                let mut inner = inner
                    .lock()
                    .map_err(|_| anyhow::anyhow!("log monitor failed"))?;
                if broker && !inner.broker_active {
                    continue;
                }
                inner.observe(broker, text.trim_end())?;
            }
        });
        if broker {
            self.broker = Some(task);
        } else {
            self.threads.push(task);
        }
        Ok(())
    }
    /// The broker has stopped. Drain the previous serial pipe before another
    /// guest can touch the disk or contribute any health markers.
    pub fn retire_broker(&mut self) -> Result<()> {
        let task = self
            .broker
            .take()
            .ok_or_else(|| anyhow::anyhow!("missing broker monitor"))?;
        self.inner
            .lock()
            .map_err(|_| anyhow::anyhow!("log monitor failed"))?
            .broker_active = false;
        let start = std::time::Instant::now();
        while !task.is_finished() && start.elapsed() < Duration::from_secs(8) {
            thread::sleep(Duration::from_millis(50));
        }
        if !task.is_finished() {
            self.broker = Some(task);
            self.reset_broker_health()?;
            anyhow::bail!("broker did not release serial pipe");
        }
        let result = task.join();
        self.reset_broker_health()?;
        match result {
            Ok(Ok(())) => {}
            _ => anyhow::bail!("broker monitor failed"),
        }
        Ok(())
    }
    pub fn suspend_broker(&self) -> Result<()> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| anyhow::anyhow!("log monitor failed"))?;
        inner.broker_active = false;
        drop(inner);
        self.reset_broker_health()
    }
    fn reset_broker_health(&self) -> Result<()> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| anyhow::anyhow!("log monitor failed"))?;
        inner.clear_broker_health();
        inner.health.at = now();
        crate::disk::save_json(&inner.path.join("health.json"), &inner.health)
    }
    pub fn broker_monitor_failed(&self) -> Result<bool> {
        let inner = self
            .inner
            .lock()
            .map_err(|_| anyhow::anyhow!("log monitor failed"))?;
        Ok(inner.broker_active && self.broker.as_ref().is_none_or(|task| task.is_finished()))
    }
    pub fn authorized(&self) -> Result<bool> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| anyhow::anyhow!("log monitor failed"))?;
        inner.expire_ack(Instant::now());
        Ok(inner.health.signed)
    }
    pub fn heartbeat(&self) -> Result<()> {
        let mut lock = self
            .inner
            .lock()
            .map_err(|_| anyhow::anyhow!("log monitor failed"))?;
        ensure!(
            !self.threads.iter().any(|h| h.is_finished()),
            "data monitor stopped"
        );
        // The serial pipe can close after the supervisor has checked the
        // child but before this heartbeat. Report it as offline here and let
        // the broker supervisor reap it without exiting the entire runtime.
        if lock.broker_active && self.broker.as_ref().is_none_or(|h| h.is_finished()) {
            lock.clear_broker_health();
        }
        lock.expire_ack(Instant::now());
        let h = &mut lock.health;
        let previous = h.at;
        h.at = now();
        if previous == 0 || h.at.abs_diff(previous) > Duration::from_secs(35).as_secs() {
            eprintln!("Reader status monitor active");
        }
        crate::disk::save_json(&lock.path.join("health.json"), &lock.health)
    }
}

pub fn recent(base: &Path) -> Result<Vec<Event>> {
    let mut events = Vec::new();
    for file in ["previous.ndjson", "activity.ndjson"] {
        let path = base.join("state").join(file);
        if !path.try_exists()? {
            continue;
        }
        let input = File::open(path)?;
        ensure!(
            input.metadata()?.len() < 5 * 1024 * 1024,
            "activity file over limit"
        );
        for line in BufReader::new(input).split(b'\n') {
            // An interrupted last append can always be discarded.
            if let Ok(event) = serde_json::from_slice::<Event>(&line?) {
                events.push(event);
            }
        }
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;
    #[test]
    fn tor_traffic_cannot_mask_a_lost_grant() -> Result<()> {
        let base = tempfile::tempdir()?;
        let watch = Watch::new(base.path(), false);
        let mut inner = watch.inner.lock().unwrap();
        inner.observe(
            true,
            "headscale_mini: hub acknowledged generation 3, peers=1",
        )?;
        let last = inner.last_ack.unwrap();
        inner.expire_ack(last + Duration::from_secs(74));
        assert!(inner.health.signed);
        inner.observe(true, "headscale_mini: onion status Running reachable=true")?;
        inner.expire_ack(last + Duration::from_secs(75));
        assert!(inner.health.onion && !inner.health.signed);
        inner.observe(
            true,
            "headscale_mini: hub acknowledged generation 3, peers=1",
        )?;
        assert!(inner.health.signed);
        Ok(())
    }
    #[test]
    fn replacement_keeps_catalog_but_requires_fresh_grants() -> Result<()> {
        let base = tempfile::tempdir()?;
        fs::create_dir(base.path().join("state"))?;
        let mut watch = Watch::new(base.path(), false);
        {
            let mut inner = watch.inner.lock().unwrap();
            inner.observe(false, "reader-hub: verified snapshot shards=1")?;
            inner.observe(
                true,
                "headscale_mini: hub acknowledged generation 3, peers=1",
            )?;
            inner.observe(true, "headscale_mini: onion status Running reachable=true")?;
            assert!(inner.health.signed && inner.health.onion && inner.health.catalog);
        }
        for _ in 0..2 {
            let mut cmd = Command::new("/usr/bin/true");
            watch.attach(&mut cmd, true)?;
            ensure!(cmd.status()?.success());
            drop(cmd);
            watch.retire_broker()?;
            watch.heartbeat()?;
            let state = Health::current(base.path()).unwrap();
            assert!(!state.signed && !state.tor && !state.onion && !state.ready());
            assert!(state.catalog);
        }
        Ok(())
    }
    #[test]
    fn suspended_broker_logs_cannot_restore_readiness() -> Result<()> {
        let base = tempfile::tempdir()?;
        fs::create_dir(base.path().join("state"))?;
        let mut watch = Watch::new(base.path(), false);
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "printf 'headscale_mini: hub acknowledged generation 3, peers=1\\n'",
        ]);
        watch.attach(&mut command, true)?;
        watch.suspend_broker()?;
        ensure!(command.status()?.success(), "broker fixture failed");
        drop(command);
        watch.retire_broker()?;
        let health = Health::current(base.path()).context("missing health record")?;
        assert!(!health.signed && !health.onion && !health.tor && !health.seccomp);
        Ok(())
    }
    #[test]
    fn exit_between_checks_clears_broker_only() -> Result<()> {
        let base = tempfile::tempdir()?;
        fs::create_dir(base.path().join("state"))?;
        let mut watch = Watch::new(base.path(), false);
        let mut command = Command::new("/usr/bin/true");
        watch.attach(&mut command, true)?;
        {
            let mut state = watch.inner.lock().unwrap();
            state.health.catalog = true;
            state.health.signed = true;
        }
        ensure!(command.status()?.success());
        drop(command);
        let start = std::time::Instant::now();
        while !watch.broker_monitor_failed()? {
            ensure!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(5));
        }
        watch.heartbeat()?;
        let state = Health::current(base.path()).context("missing status")?;
        assert!(state.catalog && !state.signed && !state.ready());
        watch.retire_broker()?;
        Ok(())
    }
    #[test]
    fn combined_guest_reports_catalog_and_activity_until_its_monitor_stops() -> Result<()> {
        let base = tempfile::tempdir()?;
        fs::create_dir(base.path().join("state"))?;
        let mut watch = Watch::new(base.path(), true);
        {
            let mut inner = watch.inner.lock().unwrap();
            for line in [
                "reader-hub: verified snapshot shards=1",
                "reader-hub: activity at=57 device=333333333333333333333333",
                "headscale_mini: hub acknowledged generation 3, peers=1",
                "headscale_mini: guest seccomp active before Tokio",
                "headscale_mini: Tor bootstrap complete",
                "headscale_mini: onion status Running reachable=true",
            ] {
                inner.observe(true, line)?;
            }
            assert!(inner.health.ready());
        }
        assert_eq!(recent(base.path())?[0].kind, "activity");
        let mut command = Command::new("/usr/bin/true");
        watch.attach(&mut command, true)?;
        ensure!(command.status()?.success());
        drop(command);
        watch.retire_broker()?;
        let health = Health::current(base.path()).context("missing status")?;
        assert!(!health.catalog && !health.ready());
        Ok(())
    }
    #[test]
    fn activity_never_records_passages_or_arbitrary_guest_text() {
        let line = "headscale_mini: enrolled at=9 serial=ABCDEF0123456789ABCDEF01 device=333333333333333333333333";
        assert_eq!(parse(line, true).unwrap().at, 9);
        assert!(parse(line, false).is_none());
        assert!(parse(&format!("{line} /chapter?q=private"), true).is_none());
        assert!(parse(&line.replace("ABCDEF", "abcdef"), true).is_none());
        assert!(
            parse(
                "reader-hub: activity at=57 device=333333333333333333333333",
                true
            )
            .is_none()
        );
    }
}
