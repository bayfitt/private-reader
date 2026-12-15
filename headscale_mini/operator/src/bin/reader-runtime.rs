//! Unprivileged supervisor. Two prebound UDP sockets are transferred into a
//! separate network namespace. Only this outer process sees the physical LAN.
//! No host network device, route, resolver, packet filter or NAT rule changes.
#![forbid(unsafe_code)]
#[path = "reader-runtime/data.rs"]
mod data;
use anyhow::{Context, Result, bail, ensure};
use control_proto::{punch::permitted, stun};
use rustix::net::{
    AddressFamily, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketFlags, SocketType,
    bind, ipproto, sendmsg, socket_with, sockopt::set_ipv6_v6only,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, IoSlice, Write},
    mem::MaybeUninit,
    net::{IpAddr, SocketAddr, UdpSocket},
    os::{
        fd::AsFd,
        unix::{
            fs::{MetadataExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::{Builder, NamedTempFile};

const PORT: u16 = 51820;
const BRIDGE: &str = "10.0.2.2";
const RULES: &str = include_str!("../../deploy/isolated.nft");
const BROKER_RETRY_BACKOFF: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(10),
    Duration::from_secs(30),
];
const BROKER_STABLE_PERIOD: Duration = Duration::from_secs(300);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    hermit: bool,
    device: String,
    reflectors: Vec<SocketAddr>,
    snapshot: PathBuf,
    corpus_pin: String,
    manifest_pin: String,
    files: std::collections::BTreeMap<String, String>,
}

fn verify(base: &Path, cfg: &Config) -> Result<()> {
    ensure!(cfg.device == "br0", "unexpected network device");
    let root = ["vmlinux", "rootfs.pzfs"]
        .into_iter()
        .map(|leaf| (leaf, leaf.to_string()));
    let binaries = reader_operator::package::binaries(cfg.hermit).map(|s| (s, format!("bin/{s}")));
    for (leaf, name) in root.chain(binaries) {
        let mut h = Sha256::new();
        io::copy(&mut File::open(base.join(&name))?, &mut h)?;
        ensure!(
            cfg.files.get(leaf) == Some(&hex::encode(h.finalize())),
            "integrity check failed for {name}"
        );
    }
    for s in [&cfg.manifest_pin, &cfg.corpus_pin] {
        ensure!(
            s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid content pin"
        );
    }
    ensure!(
        cfg.reflectors.len() <= 2 && cfg.reflectors.iter().all(|s| permitted(*s)),
        "invalid public STUN endpoints"
    );
    ensure!(
        base.join("state/active.ext2").metadata()?.len() == 80 * 1024 * 1024,
        "bad guest disk"
    );
    Ok(())
}

fn checked(cmd: &mut Command) -> Result<()> {
    ensure!(cmd.status()?.success(), "{:?} failed", cmd.get_program());
    Ok(())
}

struct Process(Child);
impl Process {
    fn spawn(cmd: &mut Command) -> Result<Self> {
        Ok(Self(cmd.stdin(Stdio::null()).spawn().with_context(
            || format!("cannot start {:?}", cmd.get_program()),
        )?))
    }
    fn check(&mut self, role: &str) -> Result<()> {
        if let Some(status) = self.try_exit()? {
            bail!("{role} exited ({status})");
        }
        Ok(())
    }
    fn try_exit(&mut self) -> Result<Option<ExitStatus>> {
        // Firecracker runs with --no-api. Its process exit is the notification
        // that the control guest stopped; try_wait also reaps and caches it.
        Ok(self.0.try_wait()?)
    }
    fn stop(&mut self) -> Result<()> {
        match self.0.kill() {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
                ) => {}
            Err(error) => return Err(error.into()),
        }
        self.0.wait()?;
        Ok(())
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DiskIdentity {
    device: u64,
    inode: u64,
    size: u64,
}
impl DiskIdentity {
    fn read(path: &Path) -> Result<Self> {
        let metadata = fs::symlink_metadata(path)?;
        ensure!(
            metadata.file_type().is_file(),
            "state disk is not a regular file"
        );
        Ok(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.len(),
        })
    }
}

#[derive(Default)]
struct BrokerRecovery {
    attempts: usize,
    retry_at: Option<Instant>,
    running_since: Option<Instant>,
    disabled: bool,
}
impl BrokerRecovery {
    fn launched(&mut self, at: Instant) {
        self.retry_at = None;
        self.running_since = Some(at);
    }
    fn observe_running(&mut self, at: Instant) {
        if self
            .running_since
            .is_some_and(|started| at.saturating_duration_since(started) >= BROKER_STABLE_PERIOD)
        {
            self.attempts = 0;
        }
    }
    fn failed(&mut self, at: Instant) -> bool {
        if self.disabled {
            return false;
        }
        self.observe_running(at);
        self.running_since = None;
        let Some(delay) = BROKER_RETRY_BACKOFF.get(self.attempts).copied() else {
            self.disable();
            return false;
        };
        self.attempts += 1;
        self.retry_at = Some(at + delay);
        true
    }
    fn due(&self, at: Instant) -> bool {
        !self.disabled && self.retry_at.is_some_and(|retry| at >= retry)
    }
    fn take_due(&mut self, at: Instant) -> bool {
        if !self.due(at) {
            return false;
        }
        self.retry_at = None;
        true
    }
    fn disable(&mut self) {
        self.disabled = true;
        self.retry_at = None;
        self.running_since = None;
    }
}

fn revalidate_broker_disk(base: &Path, expected: DiskIdentity) -> bool {
    let disk = base.join("state/active.ext2");
    if DiskIdentity::read(&disk).ok() != Some(expected) {
        return false;
    }
    Command::new("/usr/sbin/e2fsck")
        .args(["-fn"])
        .arg(disk)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn retire_broker(
    broker: &mut Option<Process>,
    watch: &mut reader_operator::events::Watch,
) -> Result<()> {
    drop(broker.take().context("missing broker process")?);
    watch.retire_broker()
}

enum BrokerStartFailure {
    Launch,
    Monitor,
}

fn wait(f: &mut impl FnMut() -> Result<bool>, seconds: u64, name: &str) -> Result<()> {
    let started = Instant::now();
    loop {
        if f()? {
            return Ok(());
        }
        ensure!(
            started.elapsed() < Duration::from_secs(seconds),
            "timeout waiting for {name}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

fn save_json(path: &Path, data: &impl Serialize) -> Result<()> {
    let mut f = NamedTempFile::new_in(path.parent().context("no parent")?)?;
    serde_json::to_writer(&mut f, data)?;
    f.as_file().sync_all()?;
    f.persist(path)?;
    Ok(())
}

fn select_addresses(devices: &Value) -> Result<[SocketAddr; 2]> {
    let list = devices[0]["addr_info"]
        .as_array()
        .context("missing bridge")?;
    let choose = |v6: bool| {
        list.iter()
            .filter_map(|item| {
                let ip: IpAddr = item.get("local")?.as_str()?.parse().ok()?;
                if v6 != ip.is_ipv6()
                    || item["scope"] != "global"
                    || ["temporary", "tentative", "dadfailed", "deprecated"]
                        .iter()
                        .any(|k| item[*k] == true)
                    || (v6 && !permitted(SocketAddr::new(ip, PORT)))
                {
                    return None;
                }
                let remaining = item["preferred_life_time"].as_u64().unwrap_or(1);
                (remaining > 0).then_some((remaining, SocketAddr::new(ip, PORT)))
            })
            .max()
            .map(|v| v.1)
    };
    Ok([
        choose(false).context("missing IPv4 address")?,
        choose(true).context("missing stable global IPv6")?,
    ])
}

fn local_addresses(cfg: &Config) -> Result<[SocketAddr; 2]> {
    let output = Command::new("/usr/sbin/ip")
        .args(["-j", "addr", "show", "dev", &cfg.device])
        .output()?;
    ensure!(output.status.success(), "bridge inspection failed");
    select_addresses(&serde_json::from_slice(&output.stdout)?)
}

fn bind_pair([a, b]: [SocketAddr; 2]) -> Result<[UdpSocket; 2]> {
    let v4 = UdpSocket::bind(a).context("Reader IPv4 UDP port unavailable")?;
    let fd = socket_with(
        AddressFamily::INET6,
        SocketType::DGRAM,
        SocketFlags::CLOEXEC,
        Some(ipproto::UDP),
    )?;
    set_ipv6_v6only(&fd, true)?;
    bind(&fd, &b).context("Reader IPv6 UDP port unavailable")?;
    Ok([v4, UdpSocket::from(fd)])
}

fn reflector_hint(sock: &UdpSocket, target: SocketAddr) -> Option<SocketAddr> {
    sock.set_read_timeout(Some(Duration::from_millis(350)))
        .ok()?;
    let mut id = [0; 12];
    getrandom::fill(&mut id).ok()?;
    let mut buf = [0; 1024];
    let packet = stun::encode_binding_request(&id);
    for _ in 0..3 {
        sock.send_to(&packet, target).ok()?;
        for _ in 0..4 {
            let Ok((n, from)) = sock.recv_from(&mut buf) else {
                break;
            };
            if from == target
                && let Ok(addr) = stun::decode_binding_success(&buf[..n], &id)
                && addr.is_ipv4()
                && addr.port() == PORT
                && permitted(addr)
            {
                return Some(addr);
            }
        }
    }
    None
}

fn handoff(stream: UnixStream, pair: &[UdpSocket; 2]) -> Result<()> {
    let fds = [pair[0].as_fd(), pair[1].as_fd()];
    let mut storage = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut buf = SendAncillaryBuffer::new(&mut storage);
    ensure!(
        buf.push(SendAncillaryMessage::ScmRights(&fds)),
        "no ancillary space"
    );
    ensure!(
        sendmsg(
            &stream,
            &[IoSlice::new(b"RWG1")],
            &mut buf,
            SendFlags::NOSIGNAL
        )? == 4,
        "short listener handoff"
    );
    Ok(())
}

fn run(base: &Path, cfg: &Config, lab: bool) -> Result<()> {
    ensure!(
        !rustix::process::getuid().is_root(),
        "run as an unprivileged user"
    );
    let lock = File::open(base.join("state"))?;
    lock.try_lock().context("Reader state already in use")?;
    verify(base, cfg)?;
    checked(
        Command::new("/usr/sbin/e2fsck")
            .args(["-fn"])
            .arg(base.join("state/active.ext2"))
            .stdout(Stdio::null()),
    )?;
    let run = Builder::new()
        .prefix("rw-")
        .tempdir_in(std::env::var_os("XDG_RUNTIME_DIR").context("user runtime directory")?)?;
    let dir = run.path();
    let ns = fs::read_link("/proc/self/ns/net")?;
    let listener = UnixListener::bind(dir.join("pass"))?;
    listener.set_nonblocking(true)?;
    let mut child = Process::spawn(
        Command::new("/usr/bin/unshare")
            .args(["--user", "--map-root-user", "--net", "--"])
            .arg(std::env::current_exe()?)
            .arg(if lab { "lab-guest" } else { "guest" })
            .arg(base)
            .arg(dir)
            .arg(&ns),
    )?;
    let pid = child.0.id().to_string();
    wait(
        &mut || {
            child.check("namespace")?;
            Ok(dir.join("isolated").is_file())
        },
        10,
        "new network namespace",
    )?;
    ensure!(
        fs::read_link(format!("/proc/{pid}/ns/net"))? != ns,
        "network namespace unchanged"
    );
    let mut uplink = Process::spawn(
        Command::new("/usr/bin/slirp4netns")
            .args([
                "--configure",
                "--mtu",
                "1500",
                "--cidr",
                "10.0.3.0/24",
                "--disable-host-loopback",
                "--disable-dns",
                "--enable-seccomp",
                "--ready-fd",
                "1",
                &pid,
                "uplink",
            ])
            .stdout(File::create(dir.join("up"))?),
    )?;
    wait(
        &mut || {
            uplink.check("private uplink")?;
            Ok(fs::metadata(dir.join("up"))?.len() > 0)
        },
        10,
        "private uplink",
    )?;
    let mut bound = None;
    if !lab {
        let addresses = local_addresses(cfg)?;
        let pair = bind_pair(addresses)?;
        let hint = cfg
            .reflectors
            .iter()
            .filter(|s| s.is_ipv4())
            .find_map(|s| reflector_hint(&pair[0], *s));
        pair[0].set_read_timeout(None)?;
        save_json(
            &base.join("state/endpoints.json"),
            &json!({"v4":hint, "v6":addresses[1], "reflectors":cfg.reflectors}),
        )?;
        eprintln!(
            "Reader host sockets ready, IPv6 and IPv4, verified IPv4 mapping={}",
            hint.is_some()
        );
        bound = Some((addresses, pair));
    }
    File::create_new(dir.join("ready"))?;
    if let Some((_, pair)) = &bound {
        wait(
            &mut || {
                child.check("hub and broker")?;
                match listener.accept() {
                    Ok((stream, _)) => {
                        handoff(stream, pair)?;
                        Ok(true)
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(false),
                    Err(e) => Err(e.into()),
                }
            },
            240,
            "private listener handoff",
        )?;
    }
    drop(listener);
    let mut last_check = Instant::now();
    loop {
        child.check("hub and broker")?;
        uplink.check("private uplink")?;
        if let Some((addresses, _)) = &bound
            && last_check.elapsed() > Duration::from_secs(120)
        {
            ensure!(
                addresses == &local_addresses(cfg)?,
                "Reader WAN addresses changed, requesting supervised rebind"
            );
            last_check = Instant::now();
        }
        thread::sleep(Duration::from_secs(1));
    }
}

fn sandbox(base: &Path, program: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/bwrap");
    cmd.args([
        "--die-with-parent",
        "--new-session",
        "--unshare-pid",
        "--clearenv",
        "--cap-drop",
        "ALL",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--size",
        "134217728",
        "--tmpfs",
        "/tmp",
        "--chdir",
        "/tmp",
        "--setenv",
        "HOME",
        "/tmp",
    ]);
    cmd.arg("--ro-bind")
        .arg(base.join("bin").join(program))
        .arg(format!("/{program}"));
    cmd
}

// The broker sends its signed sync every 15s even without clients. A VM
// stuck in a guest halt can keep both the VMM and its serial pipe alive.
// This counter is liveness evidence only. It cannot authorize a reader.
fn guest_packets(devices: &str) -> Result<u64> {
    let fields = devices
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find_map(|(name, fields)| (name.trim() == "guest").then_some(fields))
        .context("private broker interface missing")?;
    // TAP RX is traffic sent by the guest. Host TX includes unanswered probes.
    Ok(fields
        .split_whitespace()
        .nth(1)
        .context("guest RX missing")?
        .parse()?)
}

struct BrokerProgress {
    packets: u64,
    changed: Instant,
    launched: Instant,
    acknowledged: bool,
}
impl BrokerProgress {
    fn begin() -> Result<Self> {
        Ok(Self {
            packets: guest_packets(&fs::read_to_string("/proc/net/dev")?)?,
            changed: Instant::now(),
            launched: Instant::now(),
            acknowledged: false,
        })
    }
    fn stale(&mut self, packets: u64, signed: bool, at: Instant) -> bool {
        if !signed
            && (self.acknowledged
                || at.saturating_duration_since(self.launched) >= Duration::from_secs(90))
        {
            return true;
        }
        self.acknowledged |= signed;
        if packets != self.packets {
            self.packets = packets;
            self.changed = at;
        }
        at.saturating_duration_since(self.changed) >= Duration::from_secs(75)
    }
}

fn guest(base: &Path, cfg: &Config, lab: bool, dir: &Path, parent: &Path) -> Result<()> {
    // Never make the following changes in the host namespace, even if the
    // internal command is invoked manually.
    ensure!(
        rustix::process::getuid().is_root() && fs::read_link("/proc/self/ns/net")? != parent,
        "requires private netns"
    );
    let uidmap = fs::read_to_string("/proc/self/uid_map")?;
    let mapping = uidmap.split_whitespace().collect::<Vec<_>>();
    ensure!(
        matches!(mapping.as_slice(),["0",uid,"1"] if *uid!="0"),
        "requires unprivileged isolated user namespace"
    );
    let state_disk = DiskIdentity::read(&base.join("state/active.ext2"))?;
    File::create_new(dir.join("isolated"))?;
    wait(&mut || Ok(dir.join("ready").is_file()), 30, "supervisor")?;
    let ip = |args: &[&str]| checked(Command::new("/usr/sbin/ip").args(args));
    ip(&["link", "show", "uplink"])?;
    ip(&["link", "set", "lo", "up"])?;
    ip(&["tuntap", "add", "dev", "guest", "mode", "tap", "user", "0"])?;
    ip(&["address", "add", "10.0.2.2/24", "dev", "guest"])?;
    ip(&["link", "set", "guest", "up"])?;
    if cfg.hermit {
        ip(&["tuntap", "add", "dev", "wgtest", "mode", "tap", "user", "0"])?;
        ip(&["addr", "add", "10.0.4.1/30", "dev", "wgtest"])?;
        ip(&["link", "set", "wgtest", "up"])?;
    }
    let mut nft = Command::new("/usr/sbin/nft")
        .args(["-f", "-"])
        .stdin(Stdio::piped())
        .spawn()?;
    nft.stdin
        .take()
        .context("nft stdin")?
        .write_all(RULES.as_bytes())?;
    ensure!(nft.wait()?.success(), "private guest egress policy failed");
    if reader_operator::live::start_relay(base).is_err() {
        eprintln!("Reader management unavailable. Keeping the data plane online.");
    }
    fs::write("/proc/sys/net/ipv4/ip_forward", b"1\n")?;

    let mut watch = reader_operator::events::Watch::new(base);
    let mut data = data::start(base, cfg, lab, dir, &mut watch)?;
    let config = json!({
        "boot-source":{"kernel_image_path":"/vmlinux","boot_args": format!("console=ttyS0 earlycon panic=-1 loglevel=error i8042.exist root=/dev/vda rootfstype=puzzlefs ro init=/init puzzlefs_sha256={} hsm.raw=1 hsm.state=/dev/reader-slots hsm.smoke=0 hsm.iface=eth0 hsm.ip=10.0.2.15 hsm.netmask=255.255.255.0 hsm.gateway=10.0.2.2",cfg.manifest_pin)},
        "drives":[{"drive_id":"state","path_on_host":"/state.ext2","is_root_device":false,"is_read_only":false,"cache_type":"Writeback"},
                  {"drive_id":"root","path_on_host":"/rootfs.pzfs","is_root_device":false,"is_read_only":true}],
        "machine-config":{"vcpu_count":2,"mem_size_mib":1024},
        "network-interfaces":[{"iface_id":"eth0","host_dev_name":"guest","guest_mac":"06:00:ac:10:00:0f"}]
    });
    save_json(&dir.join("vm.json"), &config)?;
    let mut recovery = BrokerRecovery::default();
    let mut broker = match start_broker(base, dir, &mut watch) {
        Ok(process) => {
            recovery.launched(Instant::now());
            Some(process)
        }
        Err(BrokerStartFailure::Launch) => {
            eprintln!("Reader Asterinas guest could not start; retaining the hub and renderer.");
            recovery.failed(Instant::now());
            None
        }
        Err(BrokerStartFailure::Monitor) => {
            eprintln!("Reader Asterinas monitor failed; automatic recovery is paused.");
            recovery.disable();
            None
        }
    };
    let mut progress = if broker.is_some() {
        match BrokerProgress::begin() {
            Ok(progress) => Some(progress),
            Err(_) => {
                eprintln!("Reader Asterinas progress check failed; automatic recovery is paused.");
                recovery.disable();
                let _ = watch.suspend_broker();
                None
            }
        }
    } else {
        None
    };
    let mut last = None;
    let mut broker_supervision_suspended = false;
    loop {
        data.check(base, cfg, dir)?;
        let now = Instant::now();
        let check_progress = last
            .is_none_or(|at: Instant| now.saturating_duration_since(at) >= Duration::from_secs(5));

        if let Some(process) = broker.as_mut()
            && !broker_supervision_suspended
        {
            let mut failure = None;
            let mut stop_before_retire = false;
            match process.try_exit() {
                Ok(Some(status)) => {
                    eprintln!(
                        "Reader Asterinas guest exited ({}); preserving the hub and renderer.",
                        if status.success() {
                            "cleanly"
                        } else {
                            "with error"
                        }
                    );
                    failure = Some("exit");
                }
                Err(_) => {
                    eprintln!("Reader Asterinas status check failed; recovery is paused.");
                    failure = Some("status");
                    stop_before_retire = true;
                    recovery.disable();
                }
                Ok(None) => match watch.broker_monitor_failed() {
                    Ok(true) => {
                        // EOF can win the race with try_wait(). Require the
                        // child to be reaped and the monitor joined below.
                        eprintln!("Reader control guest serial stream closed.");
                        failure = Some("EOF");
                        stop_before_retire = true;
                    }
                    Err(_) => {
                        eprintln!("Reader Asterinas monitor failed; recovery is paused.");
                        failure = Some("monitor");
                        stop_before_retire = true;
                        recovery.disable();
                    }
                    Ok(false) if check_progress && progress.is_some() => {
                        let packets = fs::read_to_string("/proc/net/dev")
                            .ok()
                            .and_then(|devices| guest_packets(&devices).ok());
                        let authorized = watch.authorized().ok();
                        match (packets, authorized, progress.as_mut()) {
                            (Some(packets), Some(authorized), Some(progress)) => {
                                if progress.stale(packets, authorized, now) {
                                    eprintln!("Reader Asterinas guest stopped making progress.");
                                    failure = Some("stalled");
                                    stop_before_retire = true;
                                }
                            }
                            _ => {
                                eprintln!(
                                    "Reader Asterinas progress check failed; recovery is paused."
                                );
                                recovery.disable();
                                let _ = watch.suspend_broker();
                                progress = None;
                            }
                        }
                    }
                    Ok(false) => {}
                },
            }

            if let Some(reason) = failure {
                let stopped = if stop_before_retire {
                    process.stop().is_ok()
                } else {
                    true
                };
                if stopped {
                    match retire_broker(&mut broker, &mut watch) {
                        Ok(()) => {
                            progress = None;
                            last = None;
                            if reason != "status" && reason != "monitor" {
                                if recovery.failed(now) {
                                    eprintln!("Asterinas broker recovery scheduled.");
                                } else {
                                    eprintln!("Asterinas broker recovery limit reached.");
                                }
                            }
                        }
                        Err(_) => {
                            eprintln!("Reader Asterinas log drain failed; recovery is paused.");
                            recovery.disable();
                        }
                    }
                } else {
                    eprintln!("Reader Asterinas stop failed; recovery is paused.");
                    let _ = watch.suspend_broker();
                    recovery.disable();
                    broker_supervision_suspended = true;
                }
            }
        }

        if check_progress {
            watch.heartbeat()?;
            last = Some(now);
            if broker.is_some() {
                recovery.observe_running(now);
            }
        }

        if broker.is_none() && recovery.take_due(now) {
            if !revalidate_broker_disk(base, state_disk) {
                eprintln!(
                    "Reader state disk changed or failed its read-only check; broker recovery is paused."
                );
                recovery.disable();
            } else {
                match start_broker(base, dir, &mut watch) {
                    Ok(process) => {
                        eprintln!(
                            "Reader Asterinas guest restarted; hub and renderer stayed online."
                        );
                        recovery.launched(now);
                        broker = Some(process);
                        progress = match BrokerProgress::begin() {
                            Ok(progress) => Some(progress),
                            Err(_) => {
                                eprintln!(
                                    "Reader Asterinas progress check failed; recovery is paused."
                                );
                                recovery.disable();
                                let _ = watch.suspend_broker();
                                None
                            }
                        };
                        last = None;
                    }
                    Err(BrokerStartFailure::Launch) => {
                        eprintln!(
                            "Reader Asterinas guest could not start; keeping data services online."
                        );
                        if recovery.failed(now) {
                            eprintln!("Asterinas broker recovery scheduled.");
                        } else {
                            eprintln!("Asterinas broker recovery limit reached.");
                        }
                    }
                    Err(BrokerStartFailure::Monitor) => {
                        eprintln!(
                            "Reader Asterinas monitor could not be retired; recovery is paused."
                        );
                        recovery.disable();
                    }
                }
            }
        }
        thread::sleep(Duration::from_secs(1));
    }
}

fn start_broker(
    base: &Path,
    dir: &Path,
    watch: &mut reader_operator::events::Watch,
) -> std::result::Result<Process, BrokerStartFailure> {
    let mut vm = sandbox(base, "firecracker");
    for leaf in ["vmlinux", "rootfs.pzfs"] {
        vm.arg("--ro-bind")
            .arg(base.join(leaf))
            .arg(format!("/{leaf}"));
    }
    vm.arg("--ro-bind")
        .arg(dir.join("vm.json"))
        .arg("/vm.json")
        .arg("--bind")
        .arg(base.join("state/active.ext2"))
        .arg("/state.ext2")
        .args([
            "--dev-bind",
            "/dev/kvm",
            "/dev/kvm",
            "--dev-bind",
            "/dev/net/tun",
            "/dev/net/tun",
        ]);
    watch
        .attach(&mut vm, true)
        .map_err(|_| BrokerStartFailure::Monitor)?;
    let started = Process::spawn(vm.args([
        "--",
        "/firecracker",
        "--no-api",
        "--config-file",
        "/vm.json",
    ]));
    // Command retains the parent's copies of the serial pipe, even if spawn
    // fails. Drop them before waiting on the monitor to see EOF.
    drop(vm);
    match started {
        Ok(process) => Ok(process),
        Err(_) => {
            if watch.retire_broker().is_err() {
                Err(BrokerStartFailure::Monitor)
            } else {
                Err(BrokerStartFailure::Launch)
            }
        }
    }
}

fn main() -> Result<()> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let base =
        Path::new(args.get(1).context("reader-runtime run|lab DIRECTORY")?).canonicalize()?;
    ensure!(
        base.metadata()?.permissions().mode() & 0o077 == 0,
        "private service directory required"
    );
    let cfg: Config = serde_json::from_reader(File::open(base.join("runtime.json"))?)?;
    match args.first().and_then(|v| v.to_str()) {
        Some("run" | "lab") if args.len() == 2 => run(&base, &cfg, args[0] == "lab"),
        Some("guest" | "lab-guest") if args.len() == 4 => guest(
            &base,
            &cfg,
            args[0] == "lab-guest",
            Path::new(&args[2]),
            Path::new(&args[3]),
        ),
        _ => bail!("invalid runtime arguments"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_outbound_guest_progress_counts() -> Result<()> {
        let at = Instant::now();
        let mut watchdog = BrokerProgress {
            packets: 5,
            changed: at,
            launched: at,
            acknowledged: false,
        };
        let s = " notguest: 777 888\n guest: 800 5 0 0 0 0 0 0 1700 99\n";
        assert!(guest_packets("br0: 1 2 3").is_err());
        assert!(guest_packets("guest: 123 ?").is_err());
        assert!(!watchdog.stale(guest_packets(s)?, true, at + Duration::from_secs(74)));
        assert!(watchdog.stale(guest_packets(s)?, true, at + Duration::from_secs(75)));
        assert!(!watchdog.stale(6, true, at + Duration::from_secs(76)));
        assert!(watchdog.stale(7, false, at + Duration::from_secs(77)));
        watchdog.acknowledged = false;
        assert!(!watchdog.stale(8, false, at + Duration::from_secs(89)));
        assert!(watchdog.stale(9, false, at + Duration::from_secs(90)));
        Ok(())
    }
    #[test]
    fn broker_recovery_uses_bounded_backoff_and_stops() {
        let start = Instant::now();
        let mut recovery = BrokerRecovery::default();

        assert!(recovery.failed(start));
        assert_eq!(recovery.retry_at, Some(start + Duration::from_secs(2)));
        assert!(!recovery.take_due(start + Duration::from_secs(1)));
        assert!(recovery.take_due(start + Duration::from_secs(2)));

        let second = start + Duration::from_secs(2);
        assert!(recovery.failed(second));
        assert_eq!(recovery.retry_at, Some(second + Duration::from_secs(10)));
        assert!(recovery.take_due(second + Duration::from_secs(10)));

        let third = second + Duration::from_secs(10);
        assert!(recovery.failed(third));
        assert_eq!(recovery.retry_at, Some(third + Duration::from_secs(30)));
        assert!(recovery.take_due(third + Duration::from_secs(30)));

        assert!(!recovery.failed(third + Duration::from_secs(30)));
        assert!(recovery.disabled);
        assert_eq!(recovery.retry_at, None);
    }
    #[test]
    fn stable_broker_resets_the_retry_budget() {
        let start = Instant::now();
        let mut recovery = BrokerRecovery::default();
        assert!(recovery.failed(start));
        assert!(recovery.take_due(start + Duration::from_secs(2)));
        let launched = start + Duration::from_secs(2);
        recovery.launched(launched);
        let stable = launched + BROKER_STABLE_PERIOD;
        recovery.observe_running(stable);
        assert_eq!(recovery.attempts, 0);
        assert!(recovery.failed(stable));
        assert_eq!(recovery.retry_at, Some(stable + BROKER_RETRY_BACKOFF[0]));
    }
    #[test]
    fn disk_identity_detects_replacement() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let disk = dir.path().join("active.ext2");
        let replacement = dir.path().join("replacement.ext2");
        fs::write(&disk, b"state")?;
        fs::write(&replacement, b"state")?;
        let before = DiskIdentity::read(&disk)?;
        fs::rename(replacement, &disk)?;
        assert_ne!(DiskIdentity::read(&disk)?, before);
        Ok(())
    }
    #[test]
    fn process_exit_is_observable_without_an_api_notification() -> Result<()> {
        let mut command = Command::new("/usr/bin/true");
        let mut process = Process::spawn(&mut command)?;
        let start = Instant::now();
        let status = loop {
            if let Some(status) = process.try_exit()? {
                break status;
            }
            ensure!(
                start.elapsed() < Duration::from_secs(2),
                "child did not exit"
            );
            thread::sleep(Duration::from_millis(10));
        };
        assert!(status.success());
        Ok(())
    }
    #[test]
    fn address_selection_ignores_temporary_and_expired() -> Result<()> {
        let v = json!([{"addr_info":[
            {"scope":"global","local":"192.168.1.7"},
            {"scope":"global","local":"2601::1","preferred_life_time":10},
            {"scope":"global","local":"2601::2","temporary":true,"preferred_life_time":80000},
            {"scope":"global","local":"2601::3","preferred_life_time":0},
            {"scope":"global","local":"2601::4","tentative":true}
        ]}]);
        let [v4, v6] = select_addresses(&v)?;
        assert!(v4.is_ipv4());
        assert_eq!(v6, "[2601::1]:51820".parse()?);
        Ok(())
    }
}
