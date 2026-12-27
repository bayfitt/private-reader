//! Process-local counters only. There is no periodic sampler, socket reader,
//! destination history or string field in this module. A losing address in
//! a successful race can be cancelled, so attempts minus successes is NOT
//! a count of failures. Count only observed errors and elapsed reply windows.
use std::{
    fmt::Write,
    io,
    net::SocketAddr,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

#[derive(Default)]
pub(crate) struct Counters {
    pub(crate) candidates: AtomicU64,
    pub(crate) observed: AtomicU64,
    pub(crate) probes: AtomicU64,
    pub(crate) reserved: AtomicU64,
    pub(crate) preferred: AtomicU64,
    pub(crate) ephemeral: AtomicU64,
    pub(crate) initiations: AtomicU64,
    pub(crate) handshakes: AtomicU64,
    pub(crate) verified: AtomicU64,
    pub(crate) unverified: AtomicU64,
    pub(crate) challenges: AtomicU64,
    pub(crate) stale: AtomicU64,
    pub(crate) windows: AtomicU64,
    pub(crate) dropped: AtomicU64,
    pub(crate) sent: AtomicU64,
    pub(crate) sent_bytes: AtomicU64,
    pub(crate) received: AtomicU64,
    pub(crate) received_bytes: AtomicU64,
    no_route: AtomicU64,
    refused: AtomicU64,
    other_io: AtomicU64,
    last_errno: AtomicU64,
}
static STATS: std::sync::LazyLock<[Counters; 4]> = std::sync::LazyLock::new(Default::default);
pub(crate) fn udp(address: SocketAddr) -> &'static Counters {
    &STATS[usize::from(address.is_ipv4())]
}
pub(crate) fn relay() -> &'static Counters {
    &STATS[2]
}
#[cfg(feature = "derp")]
pub(crate) fn derp() -> &'static Counters {
    &STATS[3]
}
impl Counters {
    pub(crate) fn io_error(&self, error: &io::Error) {
        let counter = match error.kind() {
            io::ErrorKind::NetworkUnreachable
            | io::ErrorKind::HostUnreachable
            | io::ErrorKind::AddrNotAvailable => &self.no_route,
            io::ErrorKind::ConnectionRefused => &self.refused,
            _ => &self.other_io,
        };
        counter.fetch_add(1, Relaxed);
        self.last_errno.store(
            error.raw_os_error().unwrap_or(0).unsigned_abs().into(),
            Relaxed,
        );
    }

    fn append(&self, out: &mut String, name: &'static str, direct: bool) {
        let n = |c: &AtomicU64| c.load(Relaxed);
        if direct {
            let _ = writeln!(
                out,
                "  {name} · STUN mappings={}/{} · candidates tried={} · reserved sockets used={}",
                n(&self.observed),
                n(&self.probes),
                n(&self.candidates),
                n(&self.reserved)
            );
            let _ = writeln!(
                out,
                "    UDP binds · lease port={} OS fallback={}",
                n(&self.preferred),
                n(&self.ephemeral)
            );
            let _ = writeln!(
                out,
                "    Socket errors · no route/address={} refused={} other={} last errno={}",
                n(&self.no_route),
                n(&self.refused),
                n(&self.other_io),
                n(&self.last_errno)
            );
        } else {
            let _ = writeln!(out, "  {name}");
        }
        let _ = writeln!(
            out,
            "    Handshake initiations={} authenticated={} unanswered retry windows={}",
            n(&self.initiations),
            n(&self.handshakes),
            n(&self.windows)
        );
        let _ = writeln!(
            out,
            "    Link checks · verified={} timed out={} · challenges sent={} · old datagrams discarded={}",
            n(&self.verified),n(&self.unverified),n(&self.challenges),n(&self.stale)
        );
        let _ = writeln!(
            out,
            "    WireGuard sent={} packets / {} B · received={} packets / {} B · rejected={}",
            n(&self.sent),
            n(&self.sent_bytes),
            n(&self.received),
            n(&self.received_bytes),
            n(&self.dropped)
        );
    }
}

/// Always available while the transport is busy. The counts measure encrypted
/// WireGuard frames only. IP headers and outer transport overhead are excluded.
pub fn path_diagnostics() -> String {
    let mut out = String::from(
        "WireGuard paths since process start (includes handshake retries and key refreshes)\n",
    );
    STATS[0].append(&mut out, "IPv6 UDP", true);
    STATS[1].append(&mut out, "IPv4 UDP", true);
    relay().append(&mut out, "Tor relay", false);
    #[cfg(feature = "derp")]
    derp().append(&mut out, "DERP relay", false);
    out
}

#[test]
fn socket_diagnostics_classify_errors_without_recording_context() {
    let c = Counters::default();
    c.io_error(&io::Error::new(io::ErrorKind::NetworkUnreachable, "secret"));
    c.io_error(&io::Error::new(io::ErrorKind::ConnectionRefused, "secret"));
    c.io_error(&io::Error::from_raw_os_error(13));
    c.candidates.store(2, Relaxed);
    c.preferred.store(1, Relaxed);
    c.ephemeral.store(2, Relaxed);
    c.handshakes.store(1, Relaxed);
    let mut out = String::new();
    c.append(&mut out, "IPv6 UDP", true);
    assert!(out.contains("no route/address=1 refused=1 other=1 last errno=13"));
    assert!(out.contains("authenticated=1 unanswered retry windows=0"));
    assert!(out.contains("lease port=1 OS fallback=2"));
    assert!(!out.contains("secret"));
}
