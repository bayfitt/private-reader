//! Native Reader client and user-space hub for the isolated live Asterinas test.
//!
//! The test owns its temporary broker, Reader identity, invite, hub keys and
//! fixture chapter below a fresh 0700 WORKDIR. It does not install routes or
//! change host networking; the caller supplies the isolated network namespace.
use anyhow::{ensure, Context, Result};
use arti_client::{
    config::{BoolOrAuto, TorClientConfigBuilder},
    ErrorKind, HasKind, StreamPrefs, TorClient,
};
use control_proto::{peer_wire::HUB_IP, public, Bootstrap, Key, Message, Site};
use reader_client::{Reader, Route, Stage};
use std::{
    env, fs,
    io::Write,
    net::{Ipv4Addr, SocketAddr},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    net::UdpSocket,
    time::{sleep, timeout},
};
use tor_hscrypto::pk::HsId;
use wg_link::{hub::Hub, managed::ManagedHub};

const HUB_ENDPOINT: &str = "10.0.2.2:51820";
const BROKER_SYNC: &str = "10.0.2.15:9000";
const FIXTURE_PORT: u16 = 40123;
const FIXTURE_REQUEST: &[u8] = b"GET /e2e/fixture-chapter-001\n";
const FIXTURE_CHAPTER: &[u8] = include_bytes!("fixtures/fixed-chapter-001.txt");
const OPEN_TIMEOUT: Duration = Duration::from_secs(4 * 60);
const HOSTNAME_TIMEOUT: Duration = Duration::from_secs(6 * 60);
static MARKER_TEMP_ID: AtomicU64 = AtomicU64::new(0);

struct Paths {
    work: PathBuf,
    broker_state: PathBuf,
    mobile: PathBuf,
    hub: PathBuf,
    slots: PathBuf,
}

fn random_key() -> Result<Key> {
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).context("secure random unavailable")?;
    Ok(key)
}

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)?;
    let md = fs::symlink_metadata(path)?;
    ensure!(
        md.is_dir() && md.permissions().mode() & 0o077 == 0,
        "private directory required"
    );
    Ok(())
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    if let Some(parent) = path.parent() {
        fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}

fn write_marker_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("marker has no parent directory")?;
    let name = path
        .file_name()
        .context("marker has no filename")?
        .to_string_lossy();
    let temp = parent.join(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        MARKER_TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    write_private(&temp, bytes)?;
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error).context("atomically publish marker");
    }
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

fn read_key(path: &Path) -> Result<Key> {
    let bytes = fs::read(path)?;
    let key: Key = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid key file"))?;
    ensure!(key != [0; 32], "invalid key file");
    Ok(key)
}

fn paths(work: &Path) -> Result<Paths> {
    let metadata = fs::symlink_metadata(work).context("WORKDIR must already exist")?;
    ensure!(
        metadata.is_dir() && metadata.permissions().mode() & 0o077 == 0,
        "WORKDIR must be a private 0700 directory"
    );
    for marker in [
        "ready",
        "opened",
        "denied",
        "completed",
        "hostname",
        "stopped",
    ] {
        ensure!(!work.join(marker).exists(), "stale live-test marker exists");
    }
    let state = work.join("state");
    private_dir(&state)?;
    let broker_state = state.join("reader");
    let mobile = work.join("mobile");
    let hub = work.join("hub");
    let slots = work.join("reader.slots");
    Ok(Paths {
        work: work.to_owned(),
        broker_state,
        mobile,
        hub,
        slots,
    })
}

fn broker_output(broker: &Path, args: &[&str]) -> Result<String> {
    let stage = args.first().copied().unwrap_or("unknown");
    let output = Command::new(broker)
        .args(args)
        .output()
        .with_context(|| format!("broker stage: {stage}"))?;
    ensure!(output.status.success(), "broker stage failed: {stage}");
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn broker_run(broker: &Path, args: &[&str]) -> Result<()> {
    broker_output(broker, args).map(drop)
}

fn parse_node_key(text: &str) -> Result<Key> {
    let encoded = text
        .strip_prefix("nodekey:")
        .context("invalid hub-init output")?;
    let mut key = [0u8; 32];
    hex::decode_to_slice(encoded, &mut key).context("invalid hub-init output")?;
    Ok(key)
}

fn parse_invite(text: &str) -> Result<Key> {
    let encoded = text
        .strip_prefix("reader-")
        .context("invalid invite output")?;
    let mut key = [0u8; 32];
    hex::decode_to_slice(encoded, &mut key).context("invalid invite output")?;
    Ok(key)
}

fn parse_hex_key(text: &str) -> Result<Key> {
    let mut key = [0u8; 32];
    hex::decode_to_slice(text, &mut key).context("invalid public key output")?;
    Ok(key)
}

fn create_config(path: &Path, hub: &Key, discovery: &str) -> Result<()> {
    ensure!(
        discovery
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b':' || b == b'-'),
        "invalid discovery descriptor"
    );
    let config = format!(
        r#"{{"hub_key":"nodekey:{}","endpoint":"{}","sync_bind":"{}","sync_hub":"{}","discovery":["{}"]}}"#,
        hex::encode(hub),
        HUB_ENDPOINT,
        BROKER_SYNC,
        HUB_ENDPOINT,
        discovery
    );
    write_private(path, config.as_bytes())
}

fn prepare(work: &Path, broker: &Path) -> Result<(Paths, Key, Key, Key, Key)> {
    let paths = paths(work)?;
    let root = random_key()?;

    let hub_public_text = broker_output(
        broker,
        &["hub-init", paths.hub.to_str().context("invalid hub path")?],
    )?;
    let hub_key = parse_node_key(&hub_public_text)?;

    private_dir(&paths.mobile)?;
    let reader = Reader::open(&paths.mobile, public(&root), hub_key)?;
    let descriptor = reader.discovery_descriptor();
    drop(reader);

    broker_run(
        broker,
        &[
            "init",
            paths.broker_state.to_str().context("invalid state path")?,
        ],
    )?;
    write_private(
        &paths.broker_state.join("hub-update.pub"),
        &fs::read(paths.hub.join("hub-update.pub"))?,
    )?;
    write_private(
        &paths.hub.join("broker-update.pub"),
        &fs::read(paths.broker_state.join("broker-update.pub"))?,
    )?;
    create_config(
        &paths.broker_state.join("config.json"),
        &hub_key,
        &descriptor,
    )?;
    broker_run(
        broker,
        &[
            "check",
            paths.broker_state.to_str().context("invalid state path")?,
        ],
    )?;

    let invite = parse_invite(&broker_output(
        broker,
        &[
            "issue",
            paths.broker_state.to_str().context("invalid state path")?,
        ],
    )?)?;
    let lease_key = parse_hex_key(&broker_output(
        broker,
        &[
            "public",
            paths.broker_state.to_str().context("invalid state path")?,
        ],
    )?)?;

    // The guest image contains the preprovisioned Arti onion-service keys and
    // hostname, while the native reader keeps a separate authorization key.
    broker_run(
        broker,
        &[
            "provision-onion",
            paths.broker_state.to_str().context("invalid state path")?,
        ],
    )?;
    let service_name = fs::read_to_string(paths.broker_state.join("hostname"))?;
    let service_name = service_name.trim().to_owned();
    ensure!(
        !service_name.is_empty(),
        "onion provisioning did not write a hostname"
    );
    let _: HsId = service_name
        .parse()
        .context("invalid provisioned onion hostname")?;

    // Share only the disposable test PSK root with this test's in-process hub.
    let psk_root = read_key(&paths.broker_state.join("psk-root.key"))?;
    write_private(&paths.hub.join("psk-root.key"), &psk_root)?;

    // All broker CLI handles have exited before raw state is packed.
    broker_run(
        broker,
        &[
            "pack-raw",
            paths.broker_state.to_str().context("invalid state path")?,
            paths.slots.to_str().context("invalid slots path")?,
        ],
    )?;
    write_marker_atomic(&paths.work.join("ready"), b"provisioned\n")?;

    Ok((paths, root, hub_key, invite, lease_key))
}

fn build_hub(paths: &Paths) -> Result<ManagedHub> {
    let endpoint: SocketAddr = HUB_ENDPOINT.parse()?;
    let broker_ip = BROKER_SYNC.parse::<SocketAddr>()?.ip();
    let wireguard = read_key(&paths.hub.join("wireguard.key"))?;
    let psk_root = read_key(&paths.hub.join("psk-root.key"))?;
    let broker_pin = read_key(&paths.hub.join("broker-update.pub"))?;
    let signer = read_key(&paths.hub.join("hub-update.key"))?;
    let hub = Hub::new(wireguard, psk_root)?;
    let managed = ManagedHub::new(hub, broker_ip, broker_pin, signer, random_key()?)?;
    ensure!(endpoint.port() == 51820, "invalid hub endpoint");
    Ok(managed)
}

fn checksum(bytes: &[u8]) -> u16 {
    let mut sum = 0u32;
    for pair in bytes.chunks(2) {
        let word = if pair.len() == 2 {
            u16::from_be_bytes([pair[0], pair[1]])
        } else {
            u16::from_be_bytes([pair[0], 0])
        };
        sum += u32::from(word);
    }
    while sum > u32::from(u16::MAX) {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn udp_packet(
    source: Ipv4Addr,
    destination: Ipv4Addr,
    source_port: u16,
    destination_port: u16,
    payload: &[u8],
) -> Vec<u8> {
    let udp_len = 8 + payload.len();
    let total_len = 20 + udp_len;
    let mut packet = vec![0u8; total_len];
    packet[0] = 0x45;
    packet[2..4].copy_from_slice(&(total_len as u16).to_be_bytes());
    packet[8] = 64;
    packet[9] = 17;
    packet[12..16].copy_from_slice(&source.octets());
    packet[16..20].copy_from_slice(&destination.octets());
    let ip_sum = checksum(&packet[..20]);
    packet[10..12].copy_from_slice(&ip_sum.to_be_bytes());

    let udp = &mut packet[20..];
    udp[..2].copy_from_slice(&source_port.to_be_bytes());
    udp[2..4].copy_from_slice(&destination_port.to_be_bytes());
    udp[4..6].copy_from_slice(&(udp_len as u16).to_be_bytes());
    udp[8..].copy_from_slice(payload);
    let mut pseudo = Vec::with_capacity(12 + udp.len() + 1);
    pseudo.extend_from_slice(&source.octets());
    pseudo.extend_from_slice(&destination.octets());
    pseudo.extend_from_slice(&[0, 17]);
    pseudo.extend_from_slice(&(udp_len as u16).to_be_bytes());
    pseudo.extend_from_slice(udp);
    let sum = checksum(&pseudo);
    udp[6..8].copy_from_slice(&(if sum == 0 { u16::MAX } else { sum }).to_be_bytes());
    packet
}

fn udp_payload(packet: &[u8]) -> Option<(Ipv4Addr, Ipv4Addr, u16, u16, &[u8])> {
    if packet.len() < 28 || packet[0] >> 4 != 4 || packet[9] != 17 {
        return None;
    }
    let header_len = usize::from(packet[0] & 0x0f) * 4;
    let total_len = usize::from(u16::from_be_bytes([packet[2], packet[3]]));
    let fragment = u16::from_be_bytes([packet[6], packet[7]]);
    if header_len < 20
        || total_len != packet.len()
        || total_len < header_len + 8
        || fragment & 0x3fff != 0
        || checksum(&packet[..header_len]) != 0
    {
        return None;
    }
    let udp = &packet[header_len..total_len];
    let udp_len = usize::from(u16::from_be_bytes([udp[4], udp[5]]));
    if udp_len != udp.len() || udp_len < 8 {
        return None;
    }
    let source = Ipv4Addr::new(packet[12], packet[13], packet[14], packet[15]);
    let destination = Ipv4Addr::new(packet[16], packet[17], packet[18], packet[19]);
    let udp_sum = u16::from_be_bytes([udp[6], udp[7]]);
    if udp_sum != 0 {
        let mut pseudo = Vec::with_capacity(12 + udp.len());
        pseudo.extend_from_slice(&source.octets());
        pseudo.extend_from_slice(&destination.octets());
        pseudo.extend_from_slice(&[0, 17]);
        pseudo.extend_from_slice(&(udp_len as u16).to_be_bytes());
        pseudo.extend_from_slice(udp);
        if checksum(&pseudo) != 0 {
            return None;
        }
    }
    Some((
        source,
        destination,
        u16::from_be_bytes([udp[0], udp[1]]),
        u16::from_be_bytes([udp[2], udp[3]]),
        &udp[8..],
    ))
}

fn hub_response(packet: &[u8]) -> Option<Vec<u8>> {
    let (source, destination, source_port, destination_port, payload) = udp_payload(packet)?;
    if destination != Ipv4Addr::from(HUB_IP)
        || destination_port != FIXTURE_PORT
        || payload != FIXTURE_REQUEST
    {
        return None;
    }
    Some(udp_packet(
        Ipv4Addr::from(HUB_IP),
        source,
        FIXTURE_PORT,
        source_port,
        FIXTURE_CHAPTER,
    ))
}

async fn serve_hub(mut hub: ManagedHub, socket: UdpSocket) -> Result<()> {
    let mut packet = vec![0u8; 65536];
    let mut outgoing = Vec::new();
    let mut last_generation = 0;
    loop {
        let (len, from) = socket.recv_from(&mut packet).await?;
        let now = now()?;
        outgoing.clear();
        if let Ok(Some(ip)) = hub.receive(from, &packet[..len], now, |d| outgoing.push(d)) {
            if let Some(response) = hub_response(&ip) {
                if let Ok(datagram) = hub.send_ipv4(&response) {
                    outgoing.push(datagram);
                }
            } else if ip.len() == 32 && ip[0] == 0x45 && ip[9] == 253 && ip[16..20] == HUB_IP {
                let mut response = ip;
                {
                    let (header, tail) = response.split_at_mut(16);
                    header[12..16].swap_with_slice(&mut tail[..4]);
                }
                response[10..12].fill(0);
                let sum = checksum(&response[..20]);
                response[10..12].copy_from_slice(&sum.to_be_bytes());
                if let Ok(datagram) = hub.send_ipv4(&response) {
                    outgoing.push(datagram);
                }
            }
        }
        if hub.sequence() != last_generation {
            last_generation = hub.sequence();
            eprintln!(
                "hub sync installed generation {last_generation}, peers {}",
                hub.peers().len()
            );
        }
        for datagram in outgoing.drain(..) {
            socket.send_to(&datagram.bytes, datagram.endpoint).await?;
        }
    }
}

async fn wait_for_text_file(path: &Path, duration: Duration, description: &str) -> Result<String> {
    let deadline = tokio::time::Instant::now() + duration;
    loop {
        if let Ok(contents) = fs::read_to_string(path) {
            let contents = contents.trim().to_owned();
            if !contents.is_empty() {
                return Ok(contents);
            }
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {description}"
        );
        sleep(Duration::from_secs(1)).await;
    }
}

async fn wait_for_file(path: &Path, description: &str) -> Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        if path.is_file() {
            return Ok(());
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "missing {description}"
        );
        sleep(Duration::from_millis(50)).await;
    }
}

// A fresh Tor client with neither the Reader's state nor its discovery key
// must receive this precise error. An absent descriptor or timeout never
// counts as a successful authorization check. Run it in its own process so
// that no Tor background tasks can survive into the brokerless reopen.
async fn require_client_auth(work: &Path) -> Result<()> {
    let isolated = work.join("without-auth");
    private_dir(&isolated)?;
    let name = fs::read_to_string(work.join("hostname"))?;
    let _: HsId = name.parse().context("invalid control address")?;
    let settings =
        TorClientConfigBuilder::from_directories(isolated.join("state"), isolated.join("cache"))
            .build()?;
    let client = TorClient::create_bootstrapped(settings)
        .await
        .map_err(|e| anyhow::anyhow!("negative test bootstrap failed ({:?})", e.kind()))?;
    let mut prefs = StreamPrefs::new();
    prefs.connect_to_onion_services(BoolOrAuto::Explicit(true));
    for attempt in 1..=5 {
        match client.connect_with_prefs((name.as_str(), 80), &prefs).await {
            Ok(_) => anyhow::bail!("onion accepted an unauthorized client"),
            Err(e) if e.kind() == ErrorKind::OnionServiceMissingClientAuth => return Ok(()),
            Err(e) => {
                eprintln!(
                    "negative test attempt {attempt} inconclusive ({:?})",
                    e.kind()
                );
                sleep(Duration::from_secs(2)).await;
            }
        }
    }
    anyhow::bail!("missing explicit onion authorization rejection")
}

async fn link_check(session: &mut reader_client::DirectSession) -> Result<()> {
    let mut ip = vec![0u8; 32];
    ip[0] = 0x45;
    ip[2..4].copy_from_slice(&32u16.to_be_bytes());
    ip[8] = 64;
    ip[9] = 253;
    ip[12..16].copy_from_slice(&session.assigned_ip().octets());
    ip[16..20].copy_from_slice(&HUB_IP);
    let sum = checksum(&ip[..20]);
    ip[10..12].copy_from_slice(&sum.to_be_bytes());
    getrandom::fill(&mut ip[20..])?;
    session.send_ipv4(&ip).await?;
    let response = timeout(Duration::from_secs(10), session.receive_ipv4()).await??;
    ensure!(
        response.len() == 32,
        "invalid WireGuard link-check response"
    );
    ensure!(
        response[0] == 0x45
            && usize::from(u16::from_be_bytes([response[2], response[3]])) == response.len()
            && checksum(&response[..20]) == 0
            && response[9] == 253
            && response[12..16] == HUB_IP
            && response[16..20] == session.assigned_ip().octets()
            && response[20..] == ip[20..],
        "WireGuard link check failed"
    );
    Ok(())
}

async fn fixed_chapter(session: &mut reader_client::DirectSession) -> Result<()> {
    let source = session.assigned_ip();
    let request = udp_packet(
        source,
        Ipv4Addr::from(HUB_IP),
        41000,
        FIXTURE_PORT,
        FIXTURE_REQUEST,
    );
    session.send_ipv4(&request).await?;
    let response = timeout(Duration::from_secs(10), session.receive_ipv4()).await??;
    let (src, dst, src_port, dst_port, body) =
        udp_payload(&response).context("invalid fixture response packet")?;
    ensure!(
        src == Ipv4Addr::from(HUB_IP)
            && dst == source
            && src_port == FIXTURE_PORT
            && dst_port == 41000
            && body == FIXTURE_CHAPTER,
        "fixed chapter response did not match fixture"
    );
    Ok(())
}

async fn dial_primary(
    reader: &mut Reader,
    invite: Option<Key>,
) -> Result<reader_client::DirectSession> {
    let deadline = tokio::time::Instant::now() + OPEN_TIMEOUT;
    loop {
        match reader
            .dial_with_status(invite, |stage| eprintln!("reader stage: {stage:?}"))
            .await
        {
            Ok((Route::Primary, session)) => return Ok(session),
            Ok((route, _)) => anyhow::bail!("unexpected initial Reader route: {route:?}"),
            Err(_) if tokio::time::Instant::now() < deadline => {
                eprintln!("onion registration or direct handshake failed; retrying");
                sleep(Duration::from_secs(5)).await;
            }
            Err(_) => anyhow::bail!("Reader did not connect through the primary onion site"),
        }
    }
}

async fn run(work: &Path, broker: &Path, provision_only: bool) -> Result<()> {
    let (paths, root, hub_key, invite, lease_key) = prepare(work, broker)?;
    eprintln!("provisioned isolated broker, Reader identity and raw state slot");
    if provision_only {
        eprintln!("provision-only check complete; client launch skipped");
        return Ok(());
    }

    let expected_hostname = fs::read_to_string(paths.broker_state.join("hostname"))?;
    let hostname = wait_for_text_file(
        &paths.work.join("hostname"),
        HOSTNAME_TIMEOUT,
        "guest hostname-ready signal",
    )
    .await?;
    ensure!(
        hostname == expected_hostname.trim(),
        "guest hostname differs from provisioned onion service"
    );
    let onion: HsId = hostname.parse().context("invalid guest onion hostname")?;
    let profile = Bootstrap {
        epoch: 1,
        expires: now()? + 4 * 60 * 60,
        hub: hub_key,
        primary: Site {
            onion_id: onion.into(),
            lease_key,
        },
        standby: None,
    };
    let mut reader = Reader::open(&paths.mobile, public(&root), hub_key)?;
    let signed = profile
        .sign(&root)
        .map_err(|_| anyhow::anyhow!("could not sign test profile"))?;
    reader.rotate(&signed)?;

    let endpoint: SocketAddr = HUB_ENDPOINT.parse()?;
    let socket = UdpSocket::bind(endpoint)
        .await
        .context("bind isolated test hub")?;
    let hub = build_hub(&paths)?;
    let hub_task = tokio::spawn(serve_hub(hub, socket));

    let node = reader.node_public();
    let mut session = dial_primary(&mut reader, Some(invite)).await?;
    let assigned = session.assigned_ip();
    link_check(&mut session).await?;
    fixed_chapter(&mut session).await?;
    eprintln!("primary registration, X-Wing PSK and fixed chapter over WireGuard verified");
    write_marker_atomic(
        &paths.work.join("opened"),
        b"primary-route-and-chapter-verified\n",
    )?;

    let rejected = Command::new(env::current_exe()?)
        .arg(work)
        .arg("--check-restricted")
        .status()?;
    ensure!(rejected.success(), "restricted discovery gate failed");
    eprintln!("unauthorized onion client explicitly rejected");
    write_marker_atomic(&paths.work.join("denied"), b"missing-client-auth\n")?;

    wait_for_file(&paths.work.join("stopped"), "guest-stopped signal").await?;
    drop((session, reader));

    let mut reopened = Reader::open(&paths.mobile, public(&root), hub_key)?;
    let (route, mut cached) = reopened
        .dial_with_status(None, |stage: Stage| eprintln!("reader stage: {stage:?}"))
        .await?;
    ensure!(
        route == Route::Cached,
        "reopen did not use the cached lease"
    );
    link_check(&mut cached).await?;
    fixed_chapter(&mut cached).await?;
    write_marker_atomic(
        &paths.work.join("completed"),
        b"cached-route-and-chapter-verified\n",
    )?;
    eprintln!("brokerless cached reopen and fixed chapter over WireGuard verified");
    if work.join("test-restart").exists() {
        drop((cached, reopened));
        // Force a fresh X-Wing exchange, and require the restored guest to
        // populate an empty hub with a brand-new boot nonce.
        fs::remove_file(paths.mobile.join("lease.bin"))?;
        hub_task.abort();
        ensure!(
            matches!(hub_task.await, Err(e) if e.is_cancelled()),
            "hub stopped early"
        );
        let hub = build_hub(&paths)?;
        ensure!(hub.peers().is_empty(), "new hub was not empty");
        let socket = UdpSocket::bind(endpoint).await?;
        let _fresh = tokio::spawn(serve_hub(hub, socket));
        write_marker_atomic(&work.join("fresh-hub"), b"ready\n")?;
        wait_for_text_file(&work.join("renew"), HOSTNAME_TIMEOUT, "guest restart").await?;
        let mut restored = Reader::open(&paths.mobile, public(&root), hub_key)?;
        ensure!(restored.node_public() == node, "Reader identity changed");
        let mut session = dial_primary(&mut restored, None).await?;
        ensure!(
            session.assigned_ip() == assigned,
            "restored lease reassigned address"
        );
        link_check(&mut session).await?;
        fixed_chapter(&mut session).await?;
        write_marker_atomic(&work.join("renewed"), b"same-device-and-chapter-verified\n")?;
        eprintln!("new hub, same Reader and chapter after reboot without invite or cache");
    }
    Ok(())
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let work = PathBuf::from(
        args.next()
            .context("usage: live_guest WORKDIR BROKER [--provision-only]")?,
    );
    let broker = PathBuf::from(
        args.next()
            .context("usage: live_guest WORKDIR BROKER [--provision-only]")?,
    );
    if broker == Path::new("--check-restricted") && args.len() == 0 {
        return timeout(Duration::from_secs(120), require_client_auth(&work)).await?;
    }
    let provision_only = match args.next() {
        Some(arg) if arg == "--provision-only" => true,
        None => false,
        _ => anyhow::bail!("unexpected live lab option"),
    };
    ensure!(
        args.next().is_none(),
        "usage: live_guest WORKDIR BROKER [--provision-only]"
    );
    let metadata = fs::metadata(&broker).context("BROKER executable does not exist")?;
    ensure!(
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0,
        "BROKER must be executable"
    );
    let broker = fs::canonicalize(broker)?;
    run(&work, &broker, provision_only).await
}
