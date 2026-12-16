use anyhow::{anyhow, ensure, Result};
use arti_client::{
    config::{BoolOrAuto, TorClientConfig, TorClientConfigBuilder},
    DormantMode, ErrorKind, HasKind, HsClientDescEncKey, HsId, KeystoreSelector, StreamPrefs,
    TorClient,
};
use control_proto::{relay, relay::Auth, Message, MAX_FRAME};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tor_hscrypto::pk::HsClientDescEncSecretKey;
use tor_llcrypto::pk::curve25519::StaticSecret;

// Only retry the establishment of a restricted stream. Once the caller
// receives a stream we must never re-send a registration or relay challenge.
#[derive(Clone, Copy)]
enum Opening {
    NewInvite,
    Registration,
    Relay,
}
impl Opening {
    // An HSDir may still serve the previous encrypted descriptor while Arti
    // waits for its 60 s publication interval. Only a new signed invitation
    // gets this grace period, before we have sent any registration bytes.
    // Absolute offsets from the first lookup. Slow HSDir replies count
    // towards propagation time instead of eating the entire outer budget.
    const PUBLICATION_OFFSETS: [u64; 4] = [4, 22, 46, 66];

    async fn connect<T, F, Fut>(self, mut dial: F) -> Result<T, String>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<T, ErrorKind>>,
    {
        // Preserve the registration budget. The relay worker has a separate
        // outer deadline covering bootstrap, stream setup and authorization.
        let (tries, seconds, expired) = match self {
            Self::NewInvite => (
                Self::PUBLICATION_OFFSETS.len() as u64 + 1,
                25,
                "Tor discovery timed out",
            ),
            Self::Registration => (4, 25, "Tor discovery timed out"),
            Self::Relay => (3, 25, "Tor WireGuard rendezvous timed out"),
        };
        let start = tokio::time::Instant::now();
        for attempt in 1..=tries {
            match tokio::time::timeout(Duration::from_secs(seconds), dial()).await {
                Ok(Ok(stream)) => return Ok(stream),
                Ok(Err(
                    ErrorKind::OnionServiceWrongClientAuth
                    | ErrorKind::OnionServiceMissingClientAuth,
                )) => {
                    if let (Self::NewInvite, Some(&wait)) =
                        (self, Self::PUBLICATION_OFFSETS.get((attempt - 1) as usize))
                    {
                        tokio::time::sleep_until(start + Duration::from_secs(wait)).await;
                        continue;
                    }
                    return Err("restricted discovery key rejected".into());
                }
                Ok(Err(kind)) if attempt == tries => {
                    return Err(format!("Tor rendezvous failed ({kind:?})"));
                }
                Ok(Err(_)) => tokio::time::sleep(Duration::from_secs(2 * attempt)).await,
                Err(_) if attempt == tries => return Err(expired.into()),
                Err(_) => continue,
            }
        }
        Err(expired.into())
    }
}

/// A bounded packet bridge to one authenticated, restricted onion stream.
pub(crate) struct PacketStream {
    outbound: tokio::sync::mpsc::Sender<Vec<u8>>,
    inbound: tokio::sync::mpsc::Receiver<Vec<u8>>,
    _cancel: tokio::sync::oneshot::Sender<()>,
}
impl PacketStream {
    pub(crate) async fn send(&self, packet: Vec<u8>) -> Result<()> {
        ensure!(
            relay::valid_wireguard_datagram(&packet),
            "invalid WireGuard packet"
        );
        tokio::time::timeout(Duration::from_secs(10), self.outbound.send(packet))
            .await
            .map_err(|_| anyhow!("Tor WireGuard relay backpressure timeout"))?
            .map_err(|_| anyhow!("Tor WireGuard relay closed"))
    }

    pub(crate) async fn receive(&mut self) -> Result<Vec<u8>> {
        self.inbound
            .recv()
            .await
            .ok_or_else(|| anyhow!("Tor WireGuard relay closed"))
    }
}

/// Open a long-lived Arti stream for signed WireGuard datagrams. Arti runs on
/// its own bounded runtime so dropping the packet session cancels its circuits.
pub(crate) async fn connect_relay(
    dir: &Path,
    hostname: &str,
    discovery_secret: [u8; 32],
    sign: [u8; 32],
    machine: [u8; 32],
    node: [u8; 32],
    hub: [u8; 32],
) -> Result<PacketStream> {
    let (config, cache_lock) = arti_config(dir).await?;
    let (outbound, outbound_rx) = tokio::sync::mpsc::channel(8);
    let (inbound_tx, inbound) = tokio::sync::mpsc::channel(8);
    let (cancel, cancel_rx) = tokio::sync::oneshot::channel();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<std::result::Result<(), String>>();
    let hostname = hostname.to_owned();
    std::thread::Builder::new()
        .name("reader-wireguard-onion".into())
        .spawn(move || {
            let _cache_lock = cache_lock;
            let worker = (|| -> Result<()> {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()?;
                let result = runtime.block_on(async {
                    tokio::select! {
                        _ = cancel_rx => Err(anyhow!("Tor WireGuard relay cancelled")),
                        result = run_relay_client(
                            config, &hostname, discovery_secret, sign, machine, node, hub,
                            outbound_rx, inbound_tx, ready_tx,
                        ) => result,
                    }
                });
                drop(runtime);
                result
            })();
            if let Err(error) = worker {
                // run_relay_client reports setup errors before returning; do not log
                // raw Arti errors or private app paths from this worker thread.
                let _ = error;
            }
        })?;
    match tokio::time::timeout(Duration::from_secs(110), ready_rx).await {
        Ok(Ok(Ok(()))) => Ok(PacketStream {
            outbound,
            inbound,
            _cancel: cancel,
        }),
        Ok(Ok(Err(reason))) => Err(anyhow!(reason)),
        Ok(Err(_)) => Err(anyhow!("Tor WireGuard relay worker stopped")),
        Err(_) => Err(anyhow!("Tor WireGuard relay timed out")),
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_relay_client(
    config: TorClientConfig,
    hostname: &str,
    discovery_secret: [u8; 32],
    sign: [u8; 32],
    machine: [u8; 32],
    node: [u8; 32],
    hub: [u8; 32],
    mut outbound: tokio::sync::mpsc::Receiver<Vec<u8>>,
    inbound: tokio::sync::mpsc::Sender<Vec<u8>>,
    ready: tokio::sync::oneshot::Sender<std::result::Result<(), String>>,
) -> Result<()> {
    let hsid: HsId = hostname
        .parse()
        .map_err(|_| anyhow!("invalid v3 onion hostname"))?;
    let client = match tokio::time::timeout(
        Duration::from_secs(65),
        TorClient::create_bootstrapped(config),
    )
    .await
    {
        Ok(Ok(client)) => client,
        Ok(Err(error)) => {
            let _ = ready.send(Err(format!("Tor bootstrap failed ({:?})", error.kind())));
            return Ok(());
        }
        Err(_) => {
            let _ = ready.send(Err("Tor bootstrap timed out".into()));
            return Ok(());
        }
    };

    let secret = HsClientDescEncSecretKey::from(StaticSecret::from(discovery_secret));
    let expected_public = HsClientDescEncKey::from(&secret);
    let existing = client
        .get_service_discovery_key(hsid)
        .map_err(|_| anyhow!("unable to inspect onion authorization key"))?;
    if existing.as_ref() != Some(&expected_public) {
        if existing.is_some() {
            client
                .remove_service_discovery_key(KeystoreSelector::Primary, hsid)
                .map_err(|_| anyhow!("unable to replace onion authorization key"))?;
        }
        let inserted = client
            .insert_service_discovery_key(KeystoreSelector::Primary, hsid, secret)
            .map_err(|_| anyhow!("unable to store onion authorization key"))?;
        ensure!(
            inserted == expected_public,
            "onion authorization key mismatch"
        );
    }
    let mut prefs = StreamPrefs::new();
    prefs.connect_to_onion_services(BoolOrAuto::Explicit(true));
    let mut stream = match Opening::Relay
        .connect(|| async {
            client
                .connect_with_prefs((hostname, 51820), &prefs)
                .await
                .map_err(|err| err.kind())
        })
        .await
    {
        Ok(stream) => stream,
        Err(reason) => {
            let _ = ready.send(Err(reason));
            return Ok(());
        }
    };

    let mut challenge = [0; 36];
    if !matches!(
        tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut challenge)).await,
        Ok(Ok(_))
    ) || challenge[..4] != relay::CHALLENGE
    {
        let _ = ready.send(Err("Tor WireGuard relay protocol rejected".into()));
        return Ok(());
    }
    let auth = Auth {
        machine,
        node,
        hub,
        nonce: challenge[4..]
            .try_into()
            .map_err(|_| anyhow!("bad relay challenge"))?,
    }
    .sign(&sign)
    .map_err(|_| anyhow!("unable to sign Tor relay authorization"))?;
    stream.write_all(&(auth.len() as u16).to_be_bytes()).await?;
    stream.write_all(&auth).await?;
    stream.flush().await?;
    let mut result = [0; 4];
    match tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut result)).await {
        Ok(Ok(_)) => {}
        Ok(Err(_)) => {
            let _ = ready.send(Err("Tor WireGuard relay protocol rejected".into()));
            return Ok(());
        }
        Err(_) => {
            let _ = ready.send(Err("Tor WireGuard relay authorization timed out".into()));
            return Ok(());
        }
    }
    if result == relay::DENIED {
        let _ = ready.send(Err("Tor WireGuard relay authorization rejected".into()));
        return Ok(());
    }
    if result == relay::UNAVAILABLE {
        let _ = ready.send(Err("Tor WireGuard relay unavailable".into()));
        return Ok(());
    }
    if result != relay::ACCEPTED {
        let _ = ready.send(Err("Tor WireGuard relay protocol rejected".into()));
        return Ok(());
    }
    ready
        .send(Ok(()))
        .map_err(|_| anyhow!("Tor WireGuard caller cancelled"))?;

    let (mut read, mut write) = tokio::io::split(stream);
    let from_onion = async {
        loop {
            let mut header = [0; 2];
            read.read_exact(&mut header).await?;
            let length = usize::from(u16::from_be_bytes(header));
            ensure!(
                (relay::MIN_WG_DATAGRAM..=relay::MAX_WG_DATAGRAM).contains(&length),
                "invalid Tor WireGuard frame length"
            );
            let mut packet = vec![0; length];
            read.read_exact(&mut packet).await?;
            ensure!(
                relay::valid_wireguard_datagram(&packet),
                "invalid Tor WireGuard packet"
            );
            if inbound.send(packet).await.is_err() {
                break;
            }
        }
        Ok::<(), anyhow::Error>(())
    };
    let to_onion = async {
        while let Some(packet) = outbound.recv().await {
            ensure!(
                relay::valid_wireguard_datagram(&packet),
                "invalid WireGuard packet"
            );
            let length = u16::try_from(packet.len())
                .map_err(|_| anyhow!("oversized WireGuard packet"))?
                .to_be_bytes();
            write.write_all(&length).await?;
            write.write_all(&packet).await?;
            write.flush().await?;
        }
        Ok::<(), anyhow::Error>(())
    };
    tokio::select! {
        _ = from_onion => {},
        _ = to_onion => {},
    }
    client.set_dormant(DormantMode::Soft);
    drop(client);
    Ok(())
}

/// Make one length-prefixed exchange with an authorized v3 onion service.
///
/// Arti state, including the imported authorization key, is stored below `dir`.
pub async fn exchange(
    dir: &Path,
    hostname: &str,
    discovery_secret: [u8; 32],
    request: &[u8],
) -> Result<Vec<u8>> {
    exchange_ready(dir, hostname, discovery_secret, false, async || {
        Ok(request.to_vec())
    })
    .await
}
type Ready = tokio::sync::oneshot::Sender<tokio::sync::oneshot::Sender<Vec<u8>>>;

/// Run the phone-side observation after Arti has a circuit. This avoids
/// publishing a mapping which already expired while Tor was bootstrapping.
/// The UDP sockets stay registered on the caller's runtime, outside Arti.
pub async fn exchange_ready(
    dir: &Path,
    hostname: &str,
    discovery_secret: [u8; 32],
    new_invite: bool,
    prepare: impl AsyncFnOnce() -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    exchange_ready_frames(dir, hostname, discovery_secret, new_invite, prepare)
        .await
        .map(|(reply, _)| reply)
}

/// Read the normal protocol response and an optional independent entitlement
/// frame. Older brokers close after the first frame, and older clients close
/// without consuming the trailer, so the original response remains compatible.
pub async fn exchange_ready_frames(
    dir: &Path,
    hostname: &str,
    discovery_secret: [u8; 32],
    new_invite: bool,
    prepare: impl AsyncFnOnce() -> Result<Vec<u8>>,
) -> Result<(Vec<u8>, Option<Vec<u8>>)> {
    let (config, cache_lock) = arti_config(dir).await?;
    let (ready, begin) = tokio::sync::oneshot::channel();
    let hostname = hostname.to_owned();

    // Arti's background tasks can retain the directory lock after TorClient drops.
    // Give this exchange its own runtime and hold the cache lock until all
    // Arti tasks have dropped. Cancellation also tears down this runtime.
    let (mut send, recv) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("reader-bootstrap".into())
        .spawn(move || {
            let _cache_lock = cache_lock;
            let result = (|| {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()?;
                let result = rt.block_on(async {
                    tokio::select! {
                        _=send.closed()=>Err(anyhow!("bootstrap cancelled")),
                        response=one_shot(config,&hostname,discovery_secret,new_invite,ready)=>response
                    }
                });
                drop(rt);
                result
            })();
            drop(_cache_lock);
            let _ = send.send(result);
        })?;
    if let Ok(submit) = begin.await {
        let request = prepare().await?;
        ensure!(request.len() <= MAX_FRAME, "request too large");
        submit
            .send(request)
            .map_err(|_| anyhow!("Tor stream closed before registration"))?;
    }
    recv.await
        .map_err(|_| anyhow!("bootstrap worker stopped"))?
}
async fn one_shot(
    config: TorClientConfig,
    hostname: &str,
    discovery_secret: [u8; 32],
    new_invite: bool,
    ready: Ready,
) -> Result<(Vec<u8>, Option<Vec<u8>>)> {
    let hsid: HsId = hostname
        .parse()
        .map_err(|_| anyhow!("invalid v3 onion hostname"))?;

    let client = TorClient::create_bootstrapped(config)
        .await
        .map_err(|e| anyhow!("Tor bootstrap failed ({:?})", e.kind()))?;

    let result = async {
        let secret = HsClientDescEncSecretKey::from(StaticSecret::from(discovery_secret));
        let expected_public = HsClientDescEncKey::from(&secret);
        let existing = client
            .get_service_discovery_key(hsid)
            .map_err(|_| anyhow!("unable to inspect onion authorization key"))?;
        if existing.as_ref() != Some(&expected_public) {
            // A higher signed profile can rotate just the descriptor key.
            // Remove a stale credential only for this exact onion identity.
            if existing.is_some() {
                client
                    .remove_service_discovery_key(KeystoreSelector::Primary, hsid)
                    .map_err(|_| anyhow!("unable to replace onion authorization key"))?;
            }
            let inserted = client
                .insert_service_discovery_key(KeystoreSelector::Primary, hsid, secret)
                .map_err(|_| anyhow!("unable to store onion authorization key"))?;
            ensure!(
                inserted == expected_public,
                "onion authorization key mismatch"
            );
        }

        let opening = if new_invite {
            Opening::NewInvite
        } else {
            Opening::Registration
        };
        let mut stream = opening
            .connect(|| async {
                let mut prefs = StreamPrefs::new();
                prefs.connect_to_onion_services(BoolOrAuto::Explicit(true));
                if new_invite {
                    // A stale HSDir response must not pin future attempts to
                    // a failed service connection in this client's pool.
                    prefs.new_isolation_group();
                }
                client
                    .connect_with_prefs((hostname, 80), &prefs)
                    .await
                    .map_err(|err| err.kind())
            })
            .await
            .map_err(anyhow::Error::msg)?;
        let (submit, prepared) = tokio::sync::oneshot::channel();
        ready
            .send(submit)
            .map_err(|_| anyhow!("registration cancelled"))?;
        let request = prepared
            .await
            .map_err(|_| anyhow!("registration cancelled"))?;
        let request_len = u16::try_from(request.len()).map_err(|_| anyhow!("request too large"))?;
        stream.write_all(&request_len.to_be_bytes()).await?;
        stream.write_all(&request).await?;
        stream.flush().await?;

        let mut length = [0u8; 2];
        stream.read_exact(&mut length).await?;
        let response_len = usize::from(u16::from_be_bytes(length));
        ensure!(
            (69..=MAX_FRAME).contains(&response_len),
            "onion response too large"
        );
        let mut response = vec![0u8; response_len];
        stream.read_exact(&mut response).await?;
        let entitlement = read_optional_frame(&mut stream).await;
        Ok((response, entitlement))
    }
    .await;
    client.set_dormant(DormantMode::Soft);
    drop(client);

    result
}

async fn read_optional_frame(stream: &mut arti_client::DataStream) -> Option<Vec<u8>> {
    let length = tokio::time::timeout(Duration::from_millis(500), stream.read_u16())
        .await
        .ok()?
        .ok()? as usize;
    if !(69..=MAX_FRAME).contains(&length) {
        return None;
    }
    let mut frame = vec![0u8; length];
    tokio::time::timeout(Duration::from_millis(500), stream.read_exact(&mut frame))
        .await
        .ok()?
        .ok()?;
    Some(frame)
}

async fn arti_config(dir: &Path) -> Result<(TorClientConfig, fs::File)> {
    let base = secure_base(dir)?;
    let state_dir = private_subdir(&base, "arti-state")?;
    let cache_dir = private_subdir(&base, "arti-cache")?;
    let cache_lock =
        fs::File::open(&cache_dir).map_err(|_| anyhow!("unable to lock private Arti cache"))?;
    // redb grants exclusive access to the directory cache. A cancelled
    // bootstrap or relay can still be shutting down as the next one starts.
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match cache_lock.try_lock() {
                Ok(()) => return Ok(()),
                Err(fs::TryLockError::WouldBlock) => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(_) => return Err(anyhow!("unable to lock private Arti cache")),
            }
        }
    })
    .await
    .map_err(|_| anyhow!("Tor directory cache is busy"))??;
    let config = TorClientConfigBuilder::from_directories(&state_dir, &cache_dir)
        .build()
        .map_err(|_| anyhow!("invalid Arti storage configuration"))?;
    Ok((config, cache_lock))
}

fn secure_base(dir: &Path) -> Result<PathBuf> {
    let metadata =
        fs::symlink_metadata(dir).map_err(|_| anyhow!("private state directory is unavailable"))?;
    ensure!(
        metadata.file_type().is_dir(),
        "private state path is not a directory"
    );
    ensure!(
        metadata.mode() & 0o077 == 0,
        "private state directory permissions are too broad"
    );
    let canonical =
        fs::canonicalize(dir).map_err(|_| anyhow!("private state directory is unavailable"))?;
    Ok(canonical)
}

fn private_subdir(base: &Path, name: &str) -> Result<PathBuf> {
    let path = base.join(name);
    match fs::DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(anyhow!("unable to create private Arti directory")),
    }
    let metadata = fs::symlink_metadata(&path)
        .map_err(|_| anyhow!("private Arti directory is unavailable"))?;
    ensure!(
        metadata.file_type().is_dir(),
        "private Arti path is not a directory"
    );
    ensure!(
        metadata.mode() & 0o077 == 0,
        "private Arti directory permissions are too broad"
    );
    Ok(path)
}

#[cfg(test)]
mod opening_tests {
    use super::*;
    use std::future::{pending, ready};

    #[tokio::test]
    async fn warm_directory_race_uses_the_second_stream_once() {
        let mut calls = 0;
        let stream = Opening::Relay
            .connect(|| {
                calls += 1;
                ready(if calls == 1 {
                    Err(ErrorKind::BootstrapRequired)
                } else {
                    Ok(11)
                })
            })
            .await;
        assert_eq!(stream, Ok(11));
        assert_eq!(calls, 2);
    }

    #[tokio::test]
    async fn established_readers_never_retry_invalid_discovery_keys_on_either_port() {
        for mode in [Opening::Registration, Opening::Relay] {
            for kind in [
                ErrorKind::OnionServiceWrongClientAuth,
                ErrorKind::OnionServiceMissingClientAuth,
            ] {
                let mut calls = 0;
                let result = mode
                    .connect(|| {
                        calls += 1;
                        ready(Err::<(), _>(kind))
                    })
                    .await;
                assert_eq!(result.unwrap_err(), "restricted discovery key rejected");
                assert_eq!(calls, 1);
            }
        }
    }

    #[tokio::test]
    async fn new_invite_can_wait_for_a_republished_descriptor_before_sending() {
        assert_eq!(Opening::PUBLICATION_OFFSETS.last(), Some(&66));
        let mut calls = 0;
        let stream = Opening::NewInvite
            .connect(|| {
                calls += 1;
                ready(if calls == 1 {
                    Err(ErrorKind::OnionServiceWrongClientAuth)
                } else {
                    Ok(7)
                })
            })
            .await;
        assert_eq!(stream, Ok(7));
        assert_eq!(calls, 2);
    }

    #[tokio::test]
    async fn relay_connect_is_bounded_and_cancel_safe() {
        let mut calls = 0;
        let result = tokio::time::timeout(
            Duration::from_millis(10),
            Opening::Relay.connect(|| {
                calls += 1;
                pending::<Result<(), ErrorKind>>()
            }),
        )
        .await;
        assert!(result.is_err());
        assert_eq!(calls, 1);
        let mut calls = 0;
        let failure = Opening::Relay
            .connect(|| {
                calls += 1;
                ready(Err::<(), _>(ErrorKind::BootstrapRequired))
            })
            .await;
        assert_eq!(
            failure.unwrap_err(),
            "Tor rendezvous failed (BootstrapRequired)"
        );
        assert_eq!(calls, 3);
    }
}
