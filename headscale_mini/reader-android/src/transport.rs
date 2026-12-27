//! Private, one-hub reader transport. One owner serializes the in-memory TCP
//! stack. Progress snapshots and Android network callbacks never take that lock.
use crate::{
    bootstrap::{MAX_BUNDLE, Pairing},
    tcp,
};
use anyhow::{Context, Result, bail, ensure};
use reader_client::{CachedLeaseStatus, DirectSession, FallbackReason, Reader, Route, Stage};
use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

#[cfg(any(target_os = "android", test))]
pub(crate) mod enrollment;

static NETWORK: AtomicU64 = AtomicU64::new(0);
static PREFETCH_CANCEL: LazyLock<tokio::sync::watch::Sender<u64>> =
    LazyLock::new(|| tokio::sync::watch::channel(0).0);
const GET_OPERATION_BUDGET: Duration = Duration::from_secs(125);

#[cfg(any(target_os = "android", test))]
pub(crate) fn cancel_prefetch(id: u64) {
    PREFETCH_CANCEL.send_if_modified(|current| {
        if id <= *current {
            return false;
        }
        *current = id;
        true
    });
}

pub(crate) async fn prefetch_cancelled(id: u64) {
    let _ = PREFETCH_CANCEL.subscribe().wait_for(|latest| *latest >= id).await;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NetworkEpoch(u64);
impl NetworkEpoch {
    fn new(value: u64) -> Self {
        Self(value)
    }
    fn changed_since(self, current: u64) -> bool {
        self.0 != current
    }
    fn observe(&mut self, current: u64) {
        self.0 = current;
    }
}

// Application errors (e.g. malformed HTTP, unsupported inputs) must
// never invalidate an otherwise healthy tunnel or trigger Tor.
fn path_failure(error: &anyhow::Error) -> bool {
    error.downcast_ref::<std::io::Error>().is_some()
        || matches!(
            error.to_string().as_str(),
            "virtual TCP connection timed out"
                | "virtual TCP connection closed before a complete HTTP response"
                | "virtual TCP first response byte timed out"
                | "virtual TCP response body stalled"
                | "virtual WireGuard receive failed"
                | "WireGuard link check timed out"
                | "WireGuard key refresh timed out"
                | "Tor WireGuard relay closed"
                | "Tor WireGuard relay backpressure timeout"
                | "WireGuard handshake has not completed"
                | "WireGuard packet was rejected"
        )
}
#[test]
fn only_transport_failure_can_trigger_new_dial() {
    assert!(path_failure(&anyhow::anyhow!(
        "virtual TCP connection timed out"
    )));
    assert!(path_failure(&anyhow::anyhow!(
        "WireGuard link check timed out"
    )));
    assert!(!path_failure(&anyhow::anyhow!(
        "HTTP response is too large"
    )));
    assert!(!path_failure(&anyhow::anyhow!("bad media type")));
}
fn retry_after_transport_error(had_session: bool, is_read: bool, network_changed: bool) -> bool {
    is_read && (had_session || network_changed)
}

static LOG: LazyLock<Mutex<Log>> = LazyLock::new(|| {
    Mutex::new(Log {
        started: Instant::now(),
        status: "Waiting for a Reader invite".into(),
        enrollment: Enrollment::Unknown,
        events: VecDeque::new(),
        counts: Traffic::default(),
    })
});
struct Log {
    started: Instant,
    status: String,
    enrollment: Enrollment,
    events: VecDeque<String>,
    counts: Traffic,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Enrollment {
    Enrolled,
    NotEnrolled,
    Pending,
    Expired,
    Rejected,
    Unknown,
}
impl Enrollment {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Enrolled => "enrolled",
            Self::NotEnrolled => "not enrolled",
            Self::Pending => "pending",
            Self::Expired => "expired",
            Self::Rejected => "rejected",
            Self::Unknown => "unknown",
        }
    }
}
// Process lifetime totals survive the rolling trace. Never store a route URL,
// passage identifier, IP, key or response body in these counters.
#[derive(Default)]
struct Traffic {
    library: [u64; 6],
    http_errors: [u64; 6],
    tunnel: Option<(usize, Instant, u64)>,
    last_reply: Option<Instant>,
    last_problem: Option<(&'static str, Instant)>,
    read_errors: u64,
    reused: u64,
    dial: u64,
    connected: [u64; 4],
    retries: u64,
    rekeys: u64,
    authorizations: u64,
    recoveries: u64,
    probes: u64,
    failbacks: u64,
    repaired: u64,
    refresh: u64,
    network: u64,
    expiry: u64,
    failures: u64,
    responses: u64,
    bytes: u64,
}
impl Traffic {
    fn request(&mut self, target: &str, had_session: bool) -> usize {
        let category = if target == "/api/catalog.json" || target.starts_with("/api/catalog/") {
            0
        } else if target.starts_with("/api/passages/") || target.starts_with("/api/v3/texts/") {
            1
        } else if target.starts_with("/api/related/") {
            2
        } else if target == "/api/print/v1/render" {
            3
        } else if target.starts_with("/__reader_updates/") {
            4
        } else {
            5
        };
        self.library[category] += 1;
        self.reused += u64::from(had_session);
        category
    }
    fn read_failed(&mut self, error: &anyhow::Error) -> &'static str {
        // Match only our small, typed vocabulary. Never record the error
        // string, which can contain a path, an endpoint or user input.
        let why = match error.to_string().as_str() {
            "WireGuard link check timed out" => "encrypted link check timeout",
            "WireGuard key refresh timed out" => "WireGuard key refresh timeout",
            "Tor WireGuard relay closed" => "Tor relay closed",
            "Tor WireGuard relay backpressure timeout" => "Tor relay send timeout",
            "virtual TCP connection timed out" => "in-tunnel TCP connect timeout",
            "virtual TCP first response byte timed out" => "in-tunnel HTTP first-byte timeout",
            "virtual TCP response body stalled" => "in-tunnel HTTP body stalled",
            "virtual TCP connection closed before a complete HTTP response" => {
                "in-tunnel TCP closed early"
            }
            "HTTP request exceeded its total deadline" => "request deadline",
            _ if error.downcast_ref::<std::io::Error>().is_some() => "socket I/O",
            _ => "transport or HTTP framing",
        };
        self.read_errors += 1;
        self.last_problem = Some((why, Instant::now()));
        why
    }
    fn report(&self) -> String {
        let [catalog, texts, links, print, updates, other] = self.library;
        let [ipv6, ipv4, tor, derp] = self.connected;
        let mut out = format!(
            "WireGuard since transport start\n  App requests={} (catalog={catalog}, text={texts}, links={links}, print={print}, updates={updates}, other={other})\n  Started on existing tunnel={} · retries={}\n  In-place key refreshes={}\n  Tunnel connection attempts={} · established={} (IPv6={ipv6}, IPv4={ipv4}, Tor relay={tor}) · failed={}\n  Tor authorization attempts={} · legacy route refreshes={}\n  Tunnel discarded after network change={} · lease expiry={}\n  HTTP responses={} · payload bytes={}\n",
            self.library.iter().sum::<u64>(),
            self.reused,
            self.retries,
            self.rekeys,
            self.dial,
            self.connected.iter().sum::<u64>(),
            self.failures,
            self.authorizations,
            self.refresh,
            self.network,
            self.expiry,
            self.responses,
            self.bytes
        );
        if derp > 0 {
            out.push_str(&format!("  DERP relay connections={derp}\n"));
        }
        out.push_str(&format!("  Route-only Tor assists={} · same-socket recoveries={} · direct probes={} · returned from relay={}\n",
            self.recoveries,self.repaired,self.probes,self.failbacks));
        let [catalog, text, links, print, updates, other] = self.http_errors;
        out.push_str(&format!("  HTTP 4xx/5xx by purpose · catalog={catalog} text={text} links={links} print={print} updates={updates} other={other}\n"));
        match self.tunnel {
            Some((kind, start, expires)) => {
                let path = match kind {
                    0 => "IPv6 UDP",
                    1 => "IPv4 UDP",
                    3 => "DERP relay",
                    _ => "Tor relay",
                };
                let lease = if expires == u64::MAX {
                    "valid until revoked".to_owned()
                } else {
                    format!(
                        "legacy lease remaining={}s",
                        expires.saturating_sub(now().unwrap_or(expires))
                    )
                };
                out.push_str(&format!(
                    "  Current session={path} · age={}s · {lease}\n",
                    start.elapsed().as_secs()
                ));
            }
            None => out.push_str("  Current session=none\n"),
        }
        if let Some(at) = self.last_reply {
            out.push_str(&format!(
                "  Last HTTP reply={}s ago\n",
                at.elapsed().as_secs()
            ));
        }
        out.push_str(&format!("  Failed exchanges={}\n", self.read_errors));
        if let Some((label, at)) = self.last_problem {
            out.push_str(&format!(
                "  Last interruption={label} · {}s ago\n",
                at.elapsed().as_secs()
            ));
        }
        out
    }
}
fn count<T>(f: impl FnOnce(&mut Traffic) -> T) -> T {
    f(&mut LOG.lock().unwrap_or_else(|e| e.into_inner()).counts)
}
/// Record one successfully applied in-place WireGuard key refresh.
pub(crate) fn record_rekey() {
    count(|c| c.rekeys += 1);
}
pub fn traffic_summary() -> String {
    let mut report = LOG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .counts
        .report();
    report.push_str(&reader_client::path_diagnostics());
    report
}

#[test]
fn traffic_distinguishes_requests_from_handshakes_without_logging_targets() {
    let mut t = Traffic::default();
    t.request("/api/catalog.json", false);
    t.dial += 1;
    t.connected[0] += 1;
    t.rekeys += 1;
    for target in [
        "/api/catalog/secret",
        "/api/passages/secret",
        "/api/v3/texts/secret",
        "/api/related/secret",
        "/api/print/v1/render",
        "/__reader_updates/release",
        "/secret?token=secret",
    ] {
        t.request(target, true);
    }
    t.read_failed(&anyhow::anyhow!("secret?token=secret"));
    let report = t.report();
    assert!(report.contains("Last interruption=transport or HTTP framing"));
    assert!(
        report.contains("App requests=8 (catalog=2, text=2, links=1, print=1, updates=1, other=1)")
    );
    assert!(report.contains("Started on existing tunnel=7 · retries=0"));
    assert!(report.contains("In-place key refreshes=1"));
    assert!(report.contains("connection attempts=1 · established=1 (IPv6=1, IPv4=0, Tor relay=0)"));
    assert!(!report.contains("secret"));
}

#[test]
fn network_change_during_read_recovery_does_not_discard_reconnected_session() {
    let mut observed = NetworkEpoch::new(7);
    assert!(!observed.changed_since(7));

    // The GET began on generation 7; Android reports a Wi-Fi/cellular switch
    // while its recovery connection is being established.
    assert!(observed.changed_since(8));
    observed.observe(8);
    assert!(!observed.changed_since(8));
    assert!(observed.changed_since(9));
}

#[test]
fn transport_replays_reads_after_reuse_or_network_switch_only() {
    assert!(retry_after_transport_error(true, true, false));
    assert!(retry_after_transport_error(false, true, true));
    assert!(!retry_after_transport_error(true, false, true));
    assert!(!retry_after_transport_error(false, true, false));
}

#[test]
fn get_operation_budget_fits_the_phone_call_without_changing_post_budget() {
    assert_eq!(GET_OPERATION_BUDGET, Duration::from_secs(125));
    assert!(GET_OPERATION_BUDGET < Duration::from_secs(130));
}
fn push_event(log: &mut Log, message: &str) {
    if log.events.len() >= 72 {
        log.events.pop_front();
    }
    let ms = log.started.elapsed().as_millis();
    log.events.push_back(format!("+{ms}ms {message}"));
}
fn note(message: &str, change: bool) {
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    if change {
        log.status = message.into();
    }
    push_event(&mut log, message);
}
fn set_enrollment(enrollment: Enrollment) {
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    if log.enrollment == enrollment {
        return;
    }
    log.enrollment = enrollment;
    push_event(
        &mut log,
        &format!("Enrollment status · {}", enrollment.as_str()),
    );
}
pub fn status() -> String {
    LOG.lock().unwrap_or_else(|e| e.into_inner()).status.clone()
}
pub fn enrollment_status() -> String {
    LOG.lock()
        .unwrap_or_else(|e| e.into_inner())
        .enrollment
        .as_str()
        .to_owned()
}
pub fn diagnostics() -> String {
    let log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let mut events = log.events.iter().cloned().collect::<Vec<_>>();
    events.push(format!(
        "+{}ms Enrollment status · {}",
        log.started.elapsed().as_millis(),
        log.enrollment.as_str()
    ));
    events.join("\n")
}
pub fn network_change() {
    NETWORK.fetch_add(1, Ordering::AcqRel);
    note("Network changed. Reconnect on next request", false);
}
#[derive(Clone, Copy, Debug)]
enum TorWake {
    Enrollment,
    LeaseMissing,
    LeaseInvalid,
    LeaseExpired,
    LegacyRouteRefresh,
    DirectTimeout,
    DirectUnavailable,
    RelayAfterTimeout,
    RelayAfterFailure,
    ForcedForSmoke,
}
impl TorWake {
    fn discover(has_invite: bool, lease: CachedLeaseStatus) -> Self {
        if has_invite {
            return Self::Enrollment;
        }
        match lease {
            CachedLeaseStatus::Valid => Self::LegacyRouteRefresh,
            CachedLeaseStatus::Expired => Self::LeaseExpired,
            CachedLeaseStatus::Missing => Self::LeaseMissing,
            CachedLeaseStatus::Invalid => Self::LeaseInvalid,
        }
    }
}

fn stage(s: Stage, discovery_reason: TorWake) {
    let reason = match s {
        Stage::Discovering(_) => discovery_reason,
        Stage::Refreshing => TorWake::LegacyRouteRefresh,
        Stage::Recovering(FallbackReason::DirectTimeout) => TorWake::DirectTimeout,
        Stage::Recovering(_) => TorWake::DirectUnavailable,
        Stage::TorFallback(FallbackReason::DirectTimeout) => TorWake::RelayAfterTimeout,
        Stage::TorFallback(FallbackReason::DirectUnavailable) => TorWake::RelayAfterFailure,
        Stage::TorFallback(FallbackReason::ForcedForSmoke) => TorWake::ForcedForSmoke,
        _ => {
            stage_status(s);
            return;
        }
    };
    note(&format!("Tor wake · {reason:?}"), false);
    stage_status(s);
}

fn stage_status(s: Stage) {
    match &s {
        Stage::Discovering(_) => count(|c| c.authorizations += 1),
        Stage::Refreshing => count(|c| c.refresh += 1),
        _ => {}
    }
    match s {
        Stage::TryingNostr => note("Recovering the direct route over Nostr", true),
        Stage::NostrUnavailable => note("Nostr could not restore the direct route", false),
        Stage::TryingDerp => note("Connecting to an encrypted DERP relay", true),
        Stage::DerpUnavailable => note("DERP relay unavailable", false),
        Stage::Recovering(_) => {
            count(|c| c.recoveries += 1);
            note("Tor route refresh · device already enrolled", true);
        }
        Stage::Refreshing => note(
            "Cached UDP route unavailable · refreshing through Tor",
            true,
        ),
        Stage::TorFallback(FallbackReason::DirectTimeout) => note(
            "Direct UDP handshake timed out · switching to encrypted Tor WireGuard relay",
            true,
        ),
        Stage::TorFallback(FallbackReason::DirectUnavailable) => note(
            "Direct UDP unavailable · switching to encrypted Tor WireGuard relay",
            true,
        ),
        Stage::TorFallback(FallbackReason::ForcedForSmoke) => note(
            "Smoke mode · public UDP skipped · opening encrypted Tor WireGuard relay",
            true,
        ),
        Stage::Rendezvous { v4, v6, confirmed } => note(
            &format!("UDP rendezvous · phone IPv6={v6} IPv4={v4} · hub confirmed={confirmed}"),
            true,
        ),
        Stage::Discovering(_) => note("Starting Tor · signed authorization", true),
        Stage::Handshaking(Route::Cached) => {
            note("Cached lease · connecting WireGuard with Tor asleep", true)
        }
        Stage::Handshaking(_) => note(
            "Tor stopped · X-Wing lease verified · connecting WireGuard",
            true,
        ),
        Stage::Connected(Route::Cached) => note("Cached WireGuard handshake complete", false),
        Stage::Connected(Route::TorFallback) => {
            note("Encrypted Tor WireGuard relay handshake complete", false)
        }
        Stage::Connected(Route::Derp) => {
            note("Encrypted DERP WireGuard relay handshake complete", false)
        }
        Stage::Connected(_) => note("WireGuard handshake complete · sealed lease saved", false),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnectPhase {
    CachedUdp,
    Registration,
    Recovery,
    Nostr,
    Derp,
    DirectUdp,
    TorRelay,
}
#[derive(Clone, Copy)]
enum ConnectOutcome {
    Completed,
    TimedOut,
    Unavailable,
    Failed,
    AuthorizationRejected,
}
struct ConnectTiming {
    active: Option<(ConnectPhase, Instant)>,
}
impl ConnectTiming {
    fn new() -> Self {
        Self { active: None }
    }
    fn start(&mut self, phase: ConnectPhase, label: &'static str) {
        self.active = Some((phase, Instant::now()));
        connection_stage(label, None);
    }
    fn finish(&mut self, outcome: ConnectOutcome) {
        let Some((phase, since)) = self.active.take() else {
            return;
        };
        let label = match (phase, outcome) {
            (ConnectPhase::Nostr, ConnectOutcome::Completed) => "Nostr restored direct WireGuard",
            (ConnectPhase::Nostr, _) => "Nostr route recovery unavailable",
            (ConnectPhase::Derp, ConnectOutcome::Completed) => "DERP WireGuard handshake completed",
            (ConnectPhase::Derp, _) => "DERP WireGuard handshake unavailable",
            (ConnectPhase::CachedUdp, ConnectOutcome::Completed) => {
                "cached UDP handshake completed"
            }
            (ConnectPhase::CachedUdp, _) => "cached UDP handshake unavailable",
            (ConnectPhase::Recovery, ConnectOutcome::Completed) => "Tor route refresh completed",
            (ConnectPhase::Recovery, ConnectOutcome::Unavailable) => {
                "Tor route refresh unavailable"
            }
            (ConnectPhase::Recovery, _) => "Tor route refresh failed",
            (ConnectPhase::Registration, ConnectOutcome::Completed) => "Tor registration completed",
            (ConnectPhase::Registration, _) => "Tor registration failed",
            (ConnectPhase::DirectUdp, ConnectOutcome::Completed) => {
                "direct UDP handshake completed"
            }
            (ConnectPhase::DirectUdp, ConnectOutcome::TimedOut) => "direct UDP handshake timed out",
            (ConnectPhase::DirectUdp, _) => "direct UDP handshake unavailable",
            (ConnectPhase::TorRelay, ConnectOutcome::Completed) => "Tor relay connected",
            (ConnectPhase::TorRelay, ConnectOutcome::TimedOut) => "Tor relay timed out",
            (ConnectPhase::TorRelay, ConnectOutcome::AuthorizationRejected) => {
                "Tor relay authorization rejected"
            }
            (ConnectPhase::TorRelay, _) => "Tor relay unavailable",
        };
        connection_stage(label, Some(since.elapsed()));
    }
    fn observe(&mut self, stage: Stage) {
        match stage {
            Stage::TryingNostr => {
                self.finish(ConnectOutcome::Unavailable);
                self.start(ConnectPhase::Nostr, "Nostr route recovery started");
            }
            Stage::TryingDerp => {
                self.finish(ConnectOutcome::Unavailable);
                self.start(ConnectPhase::Derp, "DERP WireGuard handshake started");
            }
            Stage::NostrUnavailable | Stage::DerpUnavailable => {
                self.finish(ConnectOutcome::Unavailable);
            }
            Stage::Recovering(_) => {
                self.finish(ConnectOutcome::Unavailable);
                self.start(ConnectPhase::Recovery, "Tor route refresh started");
            }
            Stage::Handshaking(Route::Cached) => {
                if matches!(self.active, Some((ConnectPhase::Recovery, _))) {
                    self.finish(ConnectOutcome::Completed);
                }
                self.start(ConnectPhase::CachedUdp, "cached UDP handshake started");
            }
            Stage::Discovering(_) => {
                if self
                    .active
                    .as_ref()
                    .is_some_and(|(phase, _)| *phase == ConnectPhase::CachedUdp)
                {
                    self.finish(ConnectOutcome::Unavailable);
                } else if self.active.as_ref().is_some_and(|(phase, _)| {
                    matches!(phase, ConnectPhase::Registration | ConnectPhase::Recovery)
                }) {
                    self.finish(ConnectOutcome::Failed);
                }
                self.start(ConnectPhase::Registration, "Tor registration started");
            }
            Stage::Rendezvous { .. } => {
                if self.active.as_ref().is_some_and(|(phase, _)| {
                    matches!(phase, ConnectPhase::Registration | ConnectPhase::Recovery)
                }) {
                    self.finish(ConnectOutcome::Completed);
                }
            }
            Stage::Handshaking(_) => {
                if self.active.as_ref().is_some_and(|(phase, _)| {
                    matches!(phase, ConnectPhase::Registration | ConnectPhase::Recovery)
                }) {
                    self.finish(ConnectOutcome::Completed);
                }
                self.start(ConnectPhase::DirectUdp, "direct UDP handshake started");
            }
            Stage::Refreshing => {
                if self
                    .active
                    .as_ref()
                    .is_some_and(|(phase, _)| *phase == ConnectPhase::CachedUdp)
                {
                    self.finish(ConnectOutcome::Unavailable);
                }
            }
            Stage::TorFallback(reason) => {
                match self.active.as_ref().map(|(phase, _)| *phase) {
                    Some(ConnectPhase::CachedUdp | ConnectPhase::DirectUdp) => {
                        let outcome = match reason {
                            FallbackReason::DirectTimeout => ConnectOutcome::TimedOut,
                            FallbackReason::DirectUnavailable => ConnectOutcome::Unavailable,
                            FallbackReason::ForcedForSmoke => ConnectOutcome::Unavailable,
                        };
                        self.finish(outcome);
                    }
                    Some(ConnectPhase::Recovery) => {
                        self.finish(ConnectOutcome::Unavailable);
                    }
                    Some(ConnectPhase::Registration) => {
                        self.finish(ConnectOutcome::Completed);
                    }
                    _ => {}
                }
                self.start(ConnectPhase::TorRelay, "Tor relay authorization started");
            }
            Stage::Connected(Route::Cached) => {
                self.finish(ConnectOutcome::Completed);
            }
            Stage::Connected(Route::TorFallback) => {
                self.finish(ConnectOutcome::Completed);
            }
            Stage::Connected(Route::Derp) => {
                self.finish(ConnectOutcome::Completed);
            }
            Stage::Connected(_) => {
                self.finish(ConnectOutcome::Completed);
            }
        }
    }
    fn failed(&mut self, error: &anyhow::Error) {
        let outcome = match self.active.as_ref().map(|(phase, _)| *phase) {
            Some(ConnectPhase::TorRelay)
                if error.chain().any(|cause| {
                    cause.to_string() == "Tor WireGuard relay authorization rejected"
                }) =>
            {
                ConnectOutcome::AuthorizationRejected
            }
            Some(ConnectPhase::TorRelay)
                if error.chain().any(|cause| {
                    matches!(
                        cause.to_string().as_str(),
                        "Tor WireGuard fallback timed out"
                            | "Tor WireGuard relay timed out"
                            | "Tor WireGuard rendezvous timed out"
                    )
                }) =>
            {
                ConnectOutcome::TimedOut
            }
            Some(ConnectPhase::TorRelay) => ConnectOutcome::Unavailable,
            Some(ConnectPhase::Registration | ConnectPhase::Recovery) => ConnectOutcome::Failed,
            Some(ConnectPhase::CachedUdp | ConnectPhase::DirectUdp) => ConnectOutcome::Unavailable,
            Some(ConnectPhase::Nostr | ConnectPhase::Derp) => ConnectOutcome::Unavailable,
            None => return,
        };
        self.finish(outcome);
    }
}
pub(crate) fn connection_stage(label: &str, elapsed: Option<Duration>) {
    let message = if let Some(elapsed) = elapsed {
        let ms = elapsed.as_millis().min(86_400_000);
        format!("Connection stage · {label} · {ms} ms")
    } else {
        format!("Connection stage · {label}")
    };
    note(&message, false);
}
fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn save(dir: &Path, pair: &Pairing) -> Result<()> {
    let target = dir.join("active.json");
    let temp = dir.join("active.pending");
    // Held under the Reader identity lock. Never reopen a symlink or publish a
    // partial profile. Recovery completes an interrupted rotation on next open.
    if temp.try_exists()? {
        fs::remove_file(&temp)?;
    }
    let mut f = OpenOptions::new()
        .write(true)
        .mode(0o600)
        .create_new(true)
        .open(&temp)?;
    f.write_all(&Zeroizing::new(pair.json()?))?;
    f.sync_all()?;
    fs::rename(temp, target)?;
    File::open(dir)?.sync_all()?;
    Ok(())
}
fn load(dir: &Path) -> Result<Option<Pairing>> {
    let file = dir.join("active.json");
    if !file.try_exists()? {
        return Ok(None);
    }
    let meta = file.symlink_metadata()?;
    ensure!(
        meta.file_type().is_file()
            && meta.permissions().mode() & 0o077 == 0
            && meta.len() <= MAX_BUNDLE as u64,
        "invalid private profile"
    );
    Pairing::parse(&Zeroizing::new(fs::read_to_string(file)?)).map(Some)
}

pub struct Transport {
    dir: PathBuf,
    pair: Pairing,
    reader: Reader,
    session: Option<DirectSession>,
    active_route: Option<Route>,
    network: NetworkEpoch,
    next_probe: Option<Instant>,
}

impl Transport {
    #[cfg(target_os = "android")]
    pub(crate) fn install_routes(&self, signed: &[u8]) -> Result<()> {
        self.reader.install_route_config(signed)
    }

    pub fn configure(
        slot: &mut Option<Self>,
        dir: &Path,
        data: &str,
        explicit: bool,
    ) -> Result<String> {
        ensure!(dir.is_absolute(), "invalid state directory");
        if let Some(current) = slot.as_ref() {
            ensure!(current.dir == dir, "state directory changed");
            if !explicit {
                return Ok(current.id());
            }
        }
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let md = fs::symlink_metadata(dir)?;
        ensure!(
            md.is_dir() && md.permissions().mode() & 0o077 == 0,
            "app-private storage required"
        );
        let previous = load(dir)?;
        let (pair, commit) = match (previous, explicit) {
            (Some(stored), false) => {
                if !data.is_empty() {
                    let installed = Pairing::parse(data)?;
                    ensure!(
                        installed.root == stored.root
                            && installed.profile.hub == stored.profile.hub,
                        "APK hub mismatch"
                    );
                }
                (stored, false)
            }
            (None, false) if data.trim().is_empty() => {
                set_enrollment(Enrollment::NotEnrolled);
                return Ok(String::new());
            }
            (prior, _) => {
                let fresh = Pairing::parse(data)?;
                fresh.validate_new(prior.as_ref(), now()?)?;
                (fresh, true)
            }
        };
        if let Some(old) = slot.as_ref() {
            pair.validate_new(Some(&old.pair), now()?)?;
        }
        let reader = if let Some(old) = slot.take() {
            count(|c| c.tunnel = None);
            old.reader
        } else {
            Reader::open(dir, pair.root, pair.profile.hub)?
        };
        ensure!(
            pair.profile.epoch >= reader.profile_epoch(),
            "stale address"
        );
        if commit {
            save(dir, &pair)?;
        }
        let mut current = Self {
            dir: dir.to_owned(),
            pair,
            reader,
            session: None,
            active_route: None,
            network: NetworkEpoch::new(NETWORK.load(Ordering::Acquire)),
            next_probe: None,
        };
        if current.pair.profile.epoch > current.reader.profile_epoch() {
            current.reader.rotate(&current.pair.signed)?;
        } else {
            ensure!(
                fs::read(dir.join("bootstrap.bin"))? == current.pair.signed,
                "profile mismatch"
            );
        }
        let enrollment = if current.pair.token.is_some() {
            Enrollment::Pending
        } else {
            match current.reader.cached_lease_status() {
                CachedLeaseStatus::Valid => Enrollment::Enrolled,
                CachedLeaseStatus::Expired => Enrollment::Expired,
                CachedLeaseStatus::Missing | CachedLeaseStatus::Invalid => Enrollment::Unknown,
            }
        };
        set_enrollment(enrollment);
        let id = current.id();
        *slot = Some(current);
        note(
            if explicit {
                "Tor address changed · ready to register"
            } else {
                "Signed Reader profile loaded"
            },
            true,
        );
        Ok(id)
    }
    pub fn id(&self) -> String {
        hex::encode(self.pair.profile.hub)
    }
    async fn connect(&mut self, force_tor: bool) -> Result<()> {
        count(|c| c.dial += 1);
        let mut timing = ConnectTiming::new();
        let hint_count = self.pair.endpoints();
        note(
            &format!(
                "Signed routes · IPv6={} IPv4={}",
                hint_count.iter().any(|a| a.is_ipv6()),
                hint_count.iter().any(|a| a.is_ipv4())
            ),
            false,
        );
        let discovery_reason =
            TorWake::discover(self.pair.token.is_some(), self.reader.cached_lease_status());
        let attempt = if force_tor {
            self.reader
                .dial_rendezvous_tor_only(
                    self.pair.token,
                    self.pair.discovery,
                    self.pair.endpoints(),
                    self.pair.servers,
                    |s| {
                        stage(s, discovery_reason);
                        timing.observe(s);
                    },
                )
                .await
        } else {
            self.reader
                .dial_rendezvous(
                    self.pair.token,
                    self.pair.discovery,
                    self.pair.endpoints(),
                    self.pair.servers,
                    |s| {
                        stage(s, discovery_reason);
                        timing.observe(s);
                    },
                )
                .await
        };
        let (route, direct) = match attempt {
            Ok(ok) => ok,
            Err(e) => {
                count(|c| c.failures += 1);
                // Only a fixed error vocabulary crosses JNI. Errors may include
                // credentials, paths or information about the selected passage.
                let why = e.to_string();
                timing.failed(&e);
                if matches!(
                    why.as_str(),
                    "one-time invitation rejected"
                        | "broker authorization rejected"
                        | "Tor WireGuard relay authorization rejected"
                ) {
                    set_enrollment(Enrollment::Rejected);
                } else if why == "bootstrap expired" {
                    set_enrollment(Enrollment::Expired);
                }
                let safe = match why.as_str() {
                    "restricted discovery key rejected" => "Restricted Tor discovery key rejected",
                    value
                        if (value.starts_with("Tor bootstrap failed (")
                            || value.starts_with("Tor rendezvous failed ("))
                            && value.len() < 88
                            && value
                                .bytes()
                                .all(|c| c.is_ascii_alphabetic() || b" ()".contains(&c)) =>
                    {
                        value
                    }
                    "onion authorization key mismatch" => "Onion discovery key mismatch",
                    "Tor discovery timed out" => "Tor discovery timed out",
                    "one-time invitation rejected" => {
                        "This one-time invite has been used or rejected."
                    }
                    "invalid hybrid lease" => "X-Wing lease verification failed",
                    "bootstrap expired" => "Reader invite expired · change Tor address",
                    "verified hub did not complete a direct WireGuard handshake" => {
                        "Registration verified · WireGuard handshake timed out"
                    }
                    "broker authorization rejected"
                    | "Tor WireGuard relay authorization rejected" => {
                        "The Reader hub no longer recognizes this device."
                    }
                    "Tor WireGuard relay unavailable" => "Tor WireGuard relay unavailable",
                    "Tor WireGuard relay timed out" | "Tor WireGuard rendezvous timed out" => {
                        "Tor WireGuard relay timed out"
                    }
                    "Tor WireGuard fallback timed out" => "Tor WireGuard fallback timed out",
                    _ if status().contains("Tor asleep") => {
                        "Direct WireGuard unavailable · Tor stayed asleep"
                    }
                    _ => "Reader registration or direct connection failed",
                };
                note(safe, true);
                bail!("{safe}")
            }
        };
        self.next_probe =
            is_relay(route).then(|| Instant::now() + Duration::from_secs(3));
        self.active_route = Some(route);
        if self.pair.token.is_some() {
            self.pair.clear_token();
            save(&self.dir, &self.pair)?;
            note("Enrollment token removed from app state", false);
        }
        if route == Route::TorFallback {
            note(
                "Tor WireGuard relay · same signed hub membership · Tor active",
                true,
            );
        } else if route == Route::Derp {
            note("DERP WireGuard relay · cached hub membership · Tor off", true);
        } else {
            let family = if direct.endpoint().is_ipv6() {
                "IPv6"
            } else {
                "IPv4"
            };
            let origin = if route == Route::Cached {
                "cached lease"
            } else {
                "new lease"
            };
            note(
                &format!("Direct WireGuard · {family} UDP · {origin} · Tor off"),
                true,
            );
        }
        let transport = match route {
            Route::TorFallback => 2,
            Route::Derp => 3,
            _ => usize::from(direct.endpoint().is_ipv4()),
        };
        count(|c| {
            c.connected[transport] += 1;
            c.tunnel = Some((transport, Instant::now(), direct.expires()));
        });
        self.session = Some(direct);
        set_enrollment(Enrollment::Enrolled);
        Ok(())
    }

    // A direct probe lives only for this page read. A small grace period
    // avoids repeatedly cancelling it on very fast relay responses.
    async fn relayed_read(&mut self, target: &str) -> Result<tcp::Response> {
        self.next_probe = Some(Instant::now() + Duration::from_secs(15));
        count(|c| c.probes += 1);
        let (response, pending) = {
            let read = tcp::get_with_route(
                self.session.as_mut().context("no relay")?,
                target,
                self.active_route,
            );
            let probe = self.reader.probe_udp(self.pair.endpoints());
            tokio::pin!(read, probe);
            tokio::select! {
                result = &mut read => {
                    let route = tokio::time::timeout(Duration::from_millis(90), probe)
                        .await.ok().and_then(Result::ok);
                    (result, route)
                },
                route = &mut probe => (read.await, route.ok()),
            }
        };
        if let Some(candidate) = pending {
            let promoted =
                tokio::time::timeout(Duration::from_millis(1500), candidate.activate()).await;
            if let Ok(Ok(direct)) = promoted {
                self.promote_direct(direct);
            } else if let Some(relay) = self.session.as_mut() {
                // The hub may have seen the direct confirmation even if its
                // reply was lost. Reclaim the relay on the next real read.
                relay.mark_stale();
            }
        }
        response
    }

    fn promote_direct(&mut self, direct: DirectSession) {
        let v4 = direct.endpoint().is_ipv4();
        count(|c| {
            c.failbacks += 1;
            c.tunnel = Some((usize::from(v4), Instant::now(), direct.expires()));
        });
        self.session = Some(direct);
        self.active_route = Some(Route::Cached);
        self.next_probe = None;
        note(
            if v4 {
                "Direct WireGuard · IPv4 UDP · cached lease · Tor off"
            } else {
                "Direct WireGuard · IPv6 UDP · cached lease · Tor off"
            },
            true,
        );
    }

    pub fn active_route(&self) -> Option<Route> {
        self.active_route
    }

    pub async fn request(&mut self, hub: &str, target: &str) -> Result<Vec<u8>> {
        self.request_with_tor_policy(hub, target, None, false).await
    }

    /// Prefetch may reuse an authenticated UDP session. It must neither open
    /// a socket nor turn a speculative read into a connection retry.
    pub async fn prefetch(&mut self, hub: &str, target: &str, id: u64) -> Result<Vec<u8>> {
        ensure!(hub == self.id(), "unrecognized Reader hub");
        ensure!(id > *PREFETCH_CANCEL.borrow(), "prefetch canceled");
        ensure!(
            !self.network.changed_since(NETWORK.load(Ordering::Acquire)),
            "network changed"
        );
        let now = now()?;
        let session = self
            .session
            .as_mut()
            .filter(|s| s.expires() > now && s.warm_udp())
            .context("no warm direct WireGuard session")?;
        let category = count(|c| c.request(target, true));
        let started = Instant::now();
        let response = tcp::get_prefetch(session, target, id).await?;
        format_response(response, category, started)
    }

    /// Send a bounded JSON request through the active encrypted WireGuard path.
    pub async fn post_json(&mut self, hub: &str, target: &str, body: &[u8]) -> Result<Vec<u8>> {
        self.request_with_tor_policy(hub, target, Some(body), false)
            .await
    }

    /// Host smoke-test entry point: exercise the same encrypted relay without
    /// sending or coordinating any public UDP packets.
    #[doc(hidden)]
    pub async fn request_tor_for_smoke(&mut self, hub: &str, target: &str) -> Result<Vec<u8>> {
        self.request_with_tor_policy(hub, target, None, true).await
    }

    /// Host smoke-test entry point for a render POST over the Tor relay.
    #[doc(hidden)]
    pub async fn post_json_tor_for_smoke(
        &mut self,
        hub: &str,
        target: &str,
        body: &[u8],
    ) -> Result<Vec<u8>> {
        self.request_with_tor_policy(hub, target, Some(body), true)
            .await
    }

    async fn request_with_tor_policy(
        &mut self,
        hub: &str,
        target: &str,
        json_body: Option<&[u8]>,
        force_tor: bool,
    ) -> Result<Vec<u8>> {
        if json_body.is_some() {
            // Print has its separate longer operation budget in the caller and
            // retains the existing TCP deadline. Never replay this POST.
            return self
                .request_with_tor_policy_inner(hub, target, json_body, force_tor)
                .await;
        }
        let started = Instant::now();
        match tokio::time::timeout(
            GET_OPERATION_BUDGET,
            self.request_with_tor_policy_inner(hub, target, json_body, force_tor),
        )
        .await
        {
            Ok(result) => result,
            Err(_) => {
                let error = anyhow::anyhow!("HTTP request exceeded its total deadline");
                if self.session.is_some() {
                    count(|c| {
                        c.read_failed(&error);
                        c.tunnel = None;
                    });
                    connection_stage(
                        "HTTP request exceeded its end-to-end deadline",
                        Some(started.elapsed()),
                    );
                } else {
                    count(|c| {
                        c.failures += 1;
                        c.tunnel = None;
                    });
                    connection_stage(
                        "Reader connection exceeded its end-to-end deadline",
                        Some(started.elapsed()),
                    );
                }
                // Cancellation can leave a virtual TCP socket half-open. Drop
                // the whole session; the next request starts from its cache.
                self.session = None;
                self.active_route = None;
                note("Reader request exceeded its total deadline", true);
                Err(error)
            }
        }
    }

    async fn request_with_tor_policy_inner(
        &mut self,
        hub: &str,
        target: &str,
        json_body: Option<&[u8]>,
        force_tor: bool,
    ) -> Result<Vec<u8>> {
        ensure!(hub == self.id(), "unrecognized Reader hub");
        if force_tor {
            self.session = None;
            self.active_route = None;
        }
        let generation = NETWORK.load(Ordering::Acquire);
        let now = now()?;
        if self.session.as_ref().is_some_and(|s| s.expires() <= now) {
            set_enrollment(Enrollment::Expired);
        }
        let changed = self.network.changed_since(generation);
        if changed && self.active_route == Some(Route::TorFallback) {
            self.next_probe = None;
            self.network.observe(generation);
        }
        if self.network.changed_since(generation)
            || self.session.as_ref().is_some_and(|s| s.expires() <= now)
        {
            if self.session.is_some() {
                if self.network.changed_since(generation) {
                    count(|c| c.network += 1);
                } else {
                    count(|c| c.expiry += 1);
                }
            }
            self.session = None;
            self.active_route = None;
            self.network.observe(generation);
        }
        let had_session = self.session.is_some();
        let previous_route = self.active_route.filter(|_| had_session);
        let category = count(|c| {
            if !had_session {
                c.tunnel = None;
            }
            c.request(target, had_session)
        });
        if !had_session {
            self.connect(force_tor).await?;
            self.network.observe(generation);
        }
        let started = Instant::now();
        let mut response = match json_body {
            Some(body) => {
                tcp::post_json(
                    self.session.as_mut().context("no direct session")?,
                    target,
                    body,
                )
                .await
            }
            None if !force_tor
                && previous_route.is_some_and(is_relay)
                // The matching hub keeps the relay's endpoint until it sees
                // a UDP confirmation. Legacy hubs can migrate on initiation.
                && self.session.as_ref().is_some_and(|s| s.expires() == u64::MAX)
                && (category == 1 || changed)
                && self.next_probe.is_none_or(|t| Instant::now() >= t) =>
            {
                self.relayed_read(target).await
            }
            None => {
                tcp::get_with_route(
                    self.session.as_mut().context("no direct session")?,
                    target,
                    self.active_route,
                )
                .await
            }
        };
        // An Android sleep or NAT rebinding can leave a cached socket stale.
        // Retry idempotent reads once after a new authenticated handshake.
        // A print POST may already be rendering on the server. Never replay it.
        if let Err(error) = &response
            && path_failure(error)
            && retry_after_transport_error(
                had_session,
                json_body.is_none(),
                self.network.changed_since(NETWORK.load(Ordering::Acquire)),
            )
        {
            count(|c| {
                c.read_failed(error);
                c.tunnel = None;
                c.retries += 1;
            });
            // A failed key refresh already tried this socket. Retrying it
            // again here would only delay a new direct route.
            let attempted_rekey = error.to_string() == "WireGuard key refresh timed out"
                || error.to_string() == "WireGuard link check timed out";
            let mut repaired = false;
            if !attempted_rekey
                && !force_tor
                && !self.active_route.is_some_and(is_relay)
                && !self.network.changed_since(NETWORK.load(Ordering::Acquire))
                && let Some(direct) = self.session.as_mut()
                && direct
                    .recover_in_place(Duration::from_secs(3))
                    .await
                    .is_ok()
            {
                repaired = true;
                count(|c| {
                    c.repaired += 1;
                    c.tunnel = Some((
                        usize::from(direct.endpoint().is_ipv4()),
                        Instant::now(),
                        direct.expires(),
                    ));
                });
                note("Direct WireGuard recovered on the same socket", false);
            }
            if !repaired {
                self.session = None;
                note("Direct read interrupted · retrying the signed lease", true);
                self.active_route = None;
                let retry_generation = NETWORK.load(Ordering::Acquire);
                if let Err(error) = self.connect(force_tor).await {
                    connection_stage("HTTP request failed", Some(started.elapsed()));
                    return Err(error);
                }
                self.network.observe(retry_generation);
            }
            response = tcp::get_with_route(
                self.session.as_mut().context("no direct session")?,
                target,
                self.active_route,
            )
            .await;
        }
        let r = match response {
            Ok(response) => response,
            Err(error) => {
                let failed = path_failure(&error);
                let reason = count(|c| {
                    let reason = c.read_failed(&error);
                    if failed {
                        c.tunnel = None;
                    }
                    reason
                });
                if failed {
                    self.session = None;
                    self.active_route = None;
                }
                connection_stage("HTTP request failed", Some(started.elapsed()));
                let message = format!("Private read interrupted · {reason}");
                note(&message, true);
                bail!(message)
            }
        };
        format_response(r, category, started)
    }
}

#[tokio::test]
async fn prefetch_cancellation_releases_a_waiter_and_preserves_new_jobs() {
    let old = 2;
    let new = 3;
    let canceled = prefetch_cancelled(old);
    tokio::pin!(canceled);
    assert!(
        tokio::time::timeout(Duration::from_millis(1), &mut canceled)
            .await
            .is_err()
    );
    cancel_prefetch(old);
    tokio::time::timeout(Duration::from_millis(50), canceled)
        .await
        .unwrap();
    cancel_prefetch(1);
    assert_eq!(*PREFETCH_CANCEL.borrow(), old);
    assert!(
        tokio::time::timeout(Duration::from_millis(1), prefetch_cancelled(new))
            .await
            .is_err()
    );
}

fn format_response(r: tcp::Response, category: usize, started: Instant) -> Result<Vec<u8>> {
    ensure!(
        r.content_type.is_ascii() && !r.content_type.contains(['\r', '\n']),
        "bad media type"
    );
    count(|c| {
        c.last_reply = Some(Instant::now());
        if r.status >= 400 {
            c.http_errors[category] += 1;
        }
        c.responses += 1;
        c.bytes = c.bytes.saturating_add(r.body.len() as u64);
    });
    note(
        &format!(
            "WireGuard HTTP {} · {} bytes · {} ms",
            r.status,
            r.body.len(),
            started.elapsed().as_millis()
        ),
        false,
    );
    let reason = match r.status {
        200 => "OK",
        404 => "Not Found",
        400 => "Bad Request",
        _ => "Reader",
    };
    let mut raw=format!("HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",r.status,r.content_type,r.body.len()).into_bytes();
    raw.extend_from_slice(&r.body);
    Ok(raw)
}

fn is_relay(route: Route) -> bool {
    matches!(route, Route::Derp | Route::TorFallback)
}
