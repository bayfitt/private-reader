//! One durable device identity, one trusted hub, up to two signed bootstrap locations.
//! A signed cached lease is saved after a successful WireGuard session.
mod diagnostics;
mod direct;
mod onion;
mod paths;
mod stun;
use anyhow::{anyhow, ensure, Result};
use control_proto::punch::Paths;
use control_proto::routes::RelayConfig;
use control_proto::{public, Bootstrap, InviteRejected, Key, Message, RegisterRequest, Site};
pub use diagnostics::path_diagnostics;
pub use direct::DirectSession;
use paths::Sockets;
use safelog::DisplayRedacted;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    net::SocketAddr,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tor_hscrypto::pk::HsId;

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}
fn random() -> Result<Key> {
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|_| anyhow!("no system entropy"))?;
    Ok(key)
}
fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!("{}.part", hex::encode(random()?)));
    let mut f = fs::OpenOptions::new()
        .mode(0o600)
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(tmp, path)?;
    fs::File::open(path.parent().unwrap())?.sync_all()?;
    Ok(())
}
#[derive(Serialize, Deserialize)]
struct Identity {
    sign: Key,
    wireguard: Key,
    discovery: Key,
}
#[derive(Serialize, Deserialize)]
struct CachedSession {
    version: u8,
    lease: Vec<u8>,
    entitlement: Option<Vec<u8>>,
}
const CACHED_SESSION_VERSION: u8 = 1;
const CACHED_SESSION_MAX: u64 = 2 * control_proto::MAX_FRAME as u64 + 256;

struct Pinned<'a> {
    invite: Option<Key>,
    discovery: Key,
    hints: &'a [SocketAddr],
    coordinate: bool,
    force_tor: bool,
}

const SESSION_SETUP_BUDGET: Duration = Duration::from_secs(120);
#[cfg(feature = "nostr")]
const NOSTR_RECOVERY_BUDGET: Duration = Duration::from_secs(6);
#[cfg(feature = "derp")]
const DERP_RECOVERY_BUDGET: Duration = Duration::from_secs(4);
const RECOVERY_PATH_BUDGET: Duration = Duration::from_secs(10);
#[cfg(feature = "nostr")]
struct NostrDenied;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecoveryPath {
    Nostr,
    Derp,
}

/// Attempt optional recovery paths in the user's documented order. Keeping
/// the order here lets the cached-lease path use the same sequence as a local
/// mock test without opening sockets or contacting relays.
async fn try_ordered_recovery<T>(
    nostr_enabled: bool,
    derp_enabled: bool,
    mut attempt: impl AsyncFnMut(RecoveryPath) -> Result<Option<(Route, T)>>,
) -> Result<Option<(Route, T)>> {
    if nostr_enabled {
        if let Some(recovered) = attempt(RecoveryPath::Nostr).await? {
            return Ok(Some(recovered));
        }
    }
    if derp_enabled {
        if let Some(recovered) = attempt(RecoveryPath::Derp).await? {
            return Ok(Some(recovered));
        }
    }
    Ok(None)
}

fn phase_budget(remaining: Duration, phase: Duration) -> Duration {
    remaining.min(phase)
}

fn broker_refused(data: &[u8], signer: &Key, request: RegisterRequest) -> bool {
    let Ok((message, _)) = control_proto::punch::split(data) else {
        return false;
    };
    let Ok(rejected) = InviteRejected::verify(message, signer) else {
        return false;
    };
    rejected.hub == request.hub
        && rejected.machine == request.machine
        && rejected.node == request.node
        && rejected.nonce == request.nonce
}

fn recovery_denied(
    data: &[u8],
    signer: &Key,
    request: control_proto::entitlement::PathRecoveryRequest,
) -> bool {
    let Ok(denied) = control_proto::entitlement::ControlDenied::verify(data, signer) else {
        return false;
    };
    denied.machine == request.machine
        && denied.node == request.node
        && denied.hub == request.hub
        && denied.nonce == request.nonce
}

fn recovery_unavailable(
    data: &[u8],
    signer: &Key,
    request: control_proto::entitlement::PathRecoveryRequest,
) -> bool {
    let Ok(unavailable) = control_proto::entitlement::RecoveryUnavailable::verify(data, signer)
    else {
        return false;
    };
    unavailable.machine == request.machine
        && unavailable.node == request.node
        && unavailable.hub == request.hub
        && unavailable.nonce == request.nonce
}

pub struct Reader {
    dir: PathBuf,
    id: Identity,
    root: Key,
    hub: Key,
    config: Option<Bootstrap>,
    _lock: fs::File,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Route {
    Cached,
    Primary,
    Standby,
    Derp,
    TorFallback,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FallbackReason {
    DirectTimeout,
    DirectUnavailable,
    ForcedForSmoke,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CachedLeaseStatus {
    Valid,
    Expired,
    Missing,
    Invalid,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Discovering(Route),
    Handshaking(Route),
    Connected(Route),
    Rendezvous { v6: bool, v4: bool, confirmed: bool },
    Refreshing,
    Recovering(FallbackReason),
    TryingNostr,
    NostrUnavailable,
    TryingDerp,
    DerpUnavailable,
    TorFallback(FallbackReason),
}
impl Reader {
    pub fn open(dir: &Path, root: Key, hub: Key) -> Result<Self> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let metadata = fs::symlink_metadata(dir)?;
        ensure!(
            metadata.is_dir() && metadata.permissions().mode() & 0o077 == 0,
            "private state directory required"
        );
        ensure!(
            x25519_dalek::x25519([1; 32], hub) != [0; 32] && hub[31] & 128 == 0,
            "invalid fixed hub key"
        );
        let lock = fs::File::open(dir)?;
        lock.try_lock()?;
        let path = dir.join("device.bin");
        let id = if path.try_exists()? {
            postcard::from_bytes(&fs::read(path)?)?
        } else {
            let id = Identity {
                sign: random()?,
                wireguard: random()?,
                discovery: random()?,
            };
            save(&path, &postcard::to_allocvec(&id)?)?;
            id
        };
        let path = dir.join("bootstrap.bin");
        let config = if path.try_exists()? {
            // Preserve the high-water mark even for an expired profile.
            let b =
                Bootstrap::verify(&fs::read(path)?, &root).map_err(|_| anyhow!("bad profile"))?;
            ensure!(b.hub == hub, "different hub");
            Some(b)
        } else {
            None
        };
        Ok(Self {
            dir: dir.into(),
            id,
            root,
            hub,
            config,
            _lock: lock,
        })
    }
    pub fn discovery_public(&self) -> Key {
        x25519_dalek::x25519(self.id.discovery, x25519_dalek::X25519_BASEPOINT_BYTES)
    }
    /// Only this public string belongs in the controller's discovery list.
    pub fn discovery_descriptor(&self) -> String {
        let key = tor_llcrypto::pk::curve25519::PublicKey::from(self.discovery_public());
        tor_hscrypto::pk::HsClientDescEncKey::from(key).to_string()
    }
    pub fn node_public(&self) -> Key {
        x25519_dalek::x25519(self.id.wireguard, x25519_dalek::X25519_BASEPOINT_BYTES)
    }
    pub fn rotate(&mut self, signed: &[u8]) -> Result<()> {
        let epoch = self.config.map_or(0, |c| c.epoch);
        let next = Bootstrap::rotate(signed, &self.root, &self.hub, epoch, now()?)
            .map_err(|_| anyhow!("rotation rejected"))?;
        ensure!(next.epoch > epoch, "rotation did not advance profile epoch");
        for name in ["lease.bin", "durable.bin", "session.bin"] {
            match fs::remove_file(self.dir.join(name)) {
                Ok(()) => fs::File::open(&self.dir)?.sync_all()?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        save(&self.dir.join("bootstrap.bin"), signed)?;
        self.config = Some(next);
        Ok(())
    }

    /// Install separately signed route hints for the current bootstrap.
    pub fn install_route_config(&self, signed: &[u8]) -> Result<()> {
        ensure!(
            !signed.is_empty() && signed.len() <= 64 * 1024,
            "signed relay configuration exceeds its size limit"
        );
        self.verify_route_config(signed)?;
        save(&self.dir.join("routes.bin"), signed)
    }

    /// Read the routing profile only while its signature and binding are valid.
    pub fn route_config(&self) -> Option<RelayConfig> {
        let mut signed = Vec::new();
        fs::File::open(self.dir.join("routes.bin"))
            .ok()?
            .take(control_proto::MAX_FRAME as u64 + 1)
            .read_to_end(&mut signed)
            .ok()?;
        self.verify_route_config(&signed).ok()
    }

    fn verify_route_config(&self, signed: &[u8]) -> Result<RelayConfig> {
        let bootstrap = self.config.ok_or_else(|| anyhow!("no signed bootstrap"))?;
        RelayConfig::verify_for(signed, &self.root, &bootstrap, now()?)
            .map_err(|_| anyhow!("invalid signed route config"))
    }

    fn request(&self, nonce: Key, invite: Option<Key>) -> RegisterRequest {
        RegisterRequest {
            machine: public(&self.id.sign),
            node: self.node_public(),
            hub: self.hub,
            nonce,
            invite,
        }
    }
    fn cached(&self, config: Bootstrap) -> Option<reader_kem::Session> {
        self.cached_with_status(config).1
    }
    fn cached_with_status(
        &self,
        config: Bootstrap,
    ) -> (CachedLeaseStatus, Option<reader_kem::Session>) {
        let (status, cached) = self.cached_with_site_status(config);
        (status, cached.map(|(session, _)| session))
    }
    fn cached_with_site(&self, config: Bootstrap) -> Option<(reader_kem::Session, Site)> {
        self.cached_with_site_status(config).1
    }
    fn cached_with_site_status(
        &self,
        config: Bootstrap,
    ) -> (CachedLeaseStatus, Option<(reader_kem::Session, Site)>) {
        let (bytes, entitlement) = match self.read_cached_session() {
            Ok(Some(session)) => session,
            Ok(None) => return (CachedLeaseStatus::Missing, None),
            Err(()) => return (CachedLeaseStatus::Invalid, None),
        };
        let Ok(now) = now() else {
            return (CachedLeaseStatus::Invalid, None);
        };
        let mut expired = false;
        for site in [Some(config.primary), config.standby].into_iter().flatten() {
            match reader_kem::Session::restore_with_entitlement(
                &bytes,
                entitlement.as_deref(),
                &site.lease_key,
                &self.id.wireguard,
                self.request([0; 32], None),
                now,
            ) {
                Ok(session) => return (CachedLeaseStatus::Valid, Some((session, site))),
                Err(control_proto::Error::Expired) => expired = true,
                Err(_) => {}
            }
            if entitlement.is_some() {
                match reader_kem::Session::restore(
                    &bytes,
                    &site.lease_key,
                    &self.id.wireguard,
                    self.request([0; 32], None),
                    now,
                ) {
                    Ok(session) => return (CachedLeaseStatus::Valid, Some((session, site))),
                    Err(control_proto::Error::Expired) => expired = true,
                    Err(_) => {}
                }
            }
        }
        (
            if expired {
                CachedLeaseStatus::Expired
            } else {
                CachedLeaseStatus::Invalid
            },
            None,
        )
    }

    fn read_cached_session(&self) -> Result<Option<(Vec<u8>, Option<Vec<u8>>)>, ()> {
        let session_path = self.dir.join("session.bin");
        match fs::metadata(&session_path) {
            Ok(metadata) => {
                if metadata.len() > CACHED_SESSION_MAX {
                    return Err(());
                }
                let bytes = fs::read(&session_path).map_err(|_| ())?;
                let session: CachedSession = postcard::from_bytes(&bytes).map_err(|_| ())?;
                if session.version != CACHED_SESSION_VERSION
                    || session.lease.len() > control_proto::MAX_FRAME
                    || session
                        .entitlement
                        .as_ref()
                        .is_some_and(|grant| grant.len() > control_proto::MAX_FRAME)
                {
                    return Err(());
                }
                return Ok(Some((session.lease, session.entitlement)));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(()),
        }

        let lease_path = self.dir.join("lease.bin");
        let lease = match fs::metadata(&lease_path) {
            Ok(metadata) if metadata.len() <= control_proto::MAX_FRAME as u64 => {
                fs::read(lease_path).map_err(|_| ())?
            }
            Ok(_) => return Err(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(()),
        };
        let entitlement_path = self.dir.join("durable.bin");
        let entitlement = match fs::metadata(&entitlement_path) {
            Ok(metadata) if metadata.len() <= control_proto::MAX_FRAME as u64 => {
                fs::read(entitlement_path).ok()
            }
            _ => None,
        };
        Ok(Some((lease, entitlement)))
    }

    fn save_session(&self, cache: &[u8], entitlement: Option<&[u8]>) -> Result<()> {
        ensure!(
            cache.len() <= control_proto::MAX_FRAME,
            "cached lease too large"
        );
        ensure!(
            entitlement.is_none_or(|grant| grant.len() <= control_proto::MAX_FRAME),
            "cached entitlement too large"
        );
        let session = CachedSession {
            version: CACHED_SESSION_VERSION,
            lease: cache.to_vec(),
            entitlement: entitlement.map(ToOwned::to_owned),
        };
        // Commit lease and durable grant together; a crash can never pair a
        // refreshed legacy cache with a stale entitlement sidecar.
        save(
            &self.dir.join("session.bin"),
            &postcard::to_allocvec(&session)?,
        )?;

        // Keep the legacy files as compatibility mirrors for older clients.
        // The current client always reads the atomic session bundle first.
        let _ = save(&self.dir.join("lease.bin"), cache);
        if let Some(entitlement) = entitlement {
            let _ = save(&self.dir.join("durable.bin"), entitlement);
        } else {
            match fs::remove_file(self.dir.join("durable.bin")) {
                Ok(()) => {
                    let _ = fs::File::open(&self.dir).and_then(|dir| dir.sync_all());
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => {}
            }
        }
        Ok(())
    }
    async fn exchange(&self, site: Site, bytes: Vec<u8>) -> Result<Vec<u8>> {
        self.exchange_with_discovery(site, bytes, self.id.discovery)
            .await
    }

    async fn exchange_with_discovery(
        &self,
        site: Site,
        bytes: Vec<u8>,
        discovery: Key,
    ) -> Result<Vec<u8>> {
        let name = HsId::from(site.onion_id).display_unredacted().to_string();
        onion::exchange(&self.dir, &name, discovery, &bytes).await
    }

    /// Only an authenticated direct handshake can promote a new cached address.
    pub async fn dial(&mut self, invite: Option<Key>) -> Result<(Route, DirectSession)> {
        self.dial_with_status(invite, |_| {}).await
    }

    pub async fn dial_with_status(
        &mut self,
        invite: Option<Key>,
        status: impl FnMut(Stage),
    ) -> Result<(Route, DirectSession)> {
        self.connect(invite, Self::exchange, DirectSession::dial, status)
            .await
    }

    /// Dials using the signed discovery key for this invite and signed endpoint hints.
    /// The caller must verify the invite signature before passing its key or hints.
    /// Legacy profiles keep the original cached-only policy.
    pub async fn dial_pinned(
        &mut self,
        invite: Option<Key>,
        discovery: Key,
        hints: &[SocketAddr],
        status: impl FnMut(Stage),
    ) -> Result<(Route, DirectSession)> {
        self.dial_rendezvous(invite, discovery, hints, None, status)
            .await
    }

    /// Numeric reflectors come only from the signed offline profile. An empty
    /// configured set enables native IPv6 without any third-party STUN traffic.
    pub async fn dial_rendezvous(
        &mut self,
        invite: Option<Key>,
        discovery: Key,
        hints: &[SocketAddr],
        servers: Option<Paths>,
        status: impl FnMut(Stage),
    ) -> Result<(Route, DirectSession)> {
        self.dial_rendezvous_mode(invite, discovery, hints, servers, false, status)
            .await
    }

    /// Host smoke-test entry point. It still performs normal signed discovery
    /// and broker authorization, but deliberately skips public UDP probing.
    #[doc(hidden)]
    pub async fn dial_rendezvous_tor_only(
        &mut self,
        invite: Option<Key>,
        discovery: Key,
        hints: &[SocketAddr],
        servers: Option<Paths>,
        status: impl FnMut(Stage),
    ) -> Result<(Route, DirectSession)> {
        self.dial_rendezvous_mode(invite, discovery, hints, servers, true, status)
            .await
    }

    async fn dial_rendezvous_mode(
        &mut self,
        invite: Option<Key>,
        discovery: Key,
        hints: &[SocketAddr],
        servers: Option<Paths>,
        force_tor: bool,
        status: impl FnMut(Stage),
    ) -> Result<(Route, DirectSession)> {
        ensure!(
            servers.is_none_or(|p| p.valid()),
            "invalid discovery addresses"
        );
        self.connect_pinned_with_recovery(
            Pinned {
                invite,
                discovery,
                hints,
                coordinate: servers.is_some() && !force_tor,
                force_tor,
            },
            async |reader, site, request, key, (offer, nonce)| {
                let name = HsId::from(site.onion_id).display_unredacted().to_string();
                let mut sockets = Sockets::default();
                let mut sent = Paths::default();
                let (data, entitlement) = onion::exchange_ready_frames(
                    &reader.dir,
                    &name,
                    key,
                    invite.is_some(),
                    async || {
                        if let Some(servers) = servers.filter(|_| !force_tor) {
                            (sockets, sent) = Sockets::gather(servers, hints, &nonce).await;
                            offer
                                .with_paths(&request, &reader.id.sign, sent, now()?)
                                .map_err(|_| anyhow!("invalid path claim"))
                        } else {
                            Ok(request)
                        }
                    },
                )
                .await?;
                Ok((data, entitlement, sockets, sent))
            },
            async |reader, site, discovery, session| {
                let servers = servers.ok_or_else(|| anyhow!("route recovery unavailable"))?;
                let name = HsId::from(site.onion_id).display_unredacted().to_string();
                let mut sockets = Sockets::default();
                let mut request = None;
                let (data, entitlement) = onion::exchange_ready_frames(
                    &reader.dir,
                    &name,
                    discovery,
                    false,
                    async || {
                        let (opened, sent) =
                            Sockets::gather(servers, hints, &session.lease.nonce).await;
                        sockets = opened;
                        let (signed, bytes) = session
                            .recovery_request(&reader.id.sign, sent, now()?)
                            .map_err(|_| anyhow!("route recovery request failed"))?;
                        request = Some(signed);
                        Ok(bytes)
                    },
                )
                .await?;
                Ok((
                    data,
                    entitlement,
                    sockets,
                    request.ok_or_else(|| anyhow!("route recovery did not start"))?,
                ))
            },
            async |session, secret, candidates, sockets, _site| {
                DirectSession::dial_candidates(session, secret, candidates, sockets).await
            },
            (
                async |reader, lease, broker, budget, status| {
                    reader
                        .dial_alternatives(lease, broker, (hints, servers), budget, status)
                        .await
                },
                async |reader, site, session, secret| {
                    DirectSession::dial_onion(
                        session,
                        secret,
                        &reader.dir,
                        site.onion_id,
                        discovery,
                        reader.id.sign,
                    )
                    .await
                },
            ),
            status,
        )
        .await
    }

    async fn dial_alternatives(
        &self,
        lease: &mut reader_kem::Session,
        broker: Site,
        discovery: (&[SocketAddr], Option<Paths>),
        budget: Duration,
        status: &mut dyn FnMut(Stage),
    ) -> Result<Option<(Route, DirectSession)>> {
        let Some(config) = self.route_config() else {
            return Ok(None);
        };
        let deadline = tokio::time::Instant::now() + budget;
        let nostr_enabled = cfg!(feature = "nostr") && config.nostr.is_some();
        let derp_enabled = cfg!(feature = "derp") && !config.derp.is_empty();
        let recovered =
            try_ordered_recovery(nostr_enabled, derp_enabled, async |path| match path {
                RecoveryPath::Nostr => {
                    #[cfg(feature = "nostr")]
                    {
                        let route = config.nostr.as_ref().expect("enabled Nostr route");
                        status(Stage::TryingNostr);
                        let attempt_budget = phase_budget(budget, NOSTR_RECOVERY_BUDGET);
                        match tokio::time::timeout(
                            attempt_budget,
                            self.recover_nostr(lease, broker, discovery, route),
                        )
                        .await
                        {
                            Ok(Ok(Ok(session))) => {
                                let cache = lease
                                    .cache(&self.id.wireguard)
                                    .map_err(|_| anyhow!("lease sealing failed"))?;
                                self.save_session(&cache, lease.entitlement_bytes())?;
                                Ok(Some((Route::Cached, session)))
                            }
                            Ok(Ok(Err(NostrDenied))) => {
                                Err(anyhow!("broker authorization rejected"))
                            }
                            _ => {
                                status(Stage::NostrUnavailable);
                                Ok(None)
                            }
                        }
                    }
                    #[cfg(not(feature = "nostr"))]
                    {
                        Ok(None)
                    }
                }
                RecoveryPath::Derp => {
                    #[cfg(feature = "derp")]
                    {
                        let attempt_budget = phase_budget(
                            deadline.saturating_duration_since(tokio::time::Instant::now()),
                            DERP_RECOVERY_BUDGET,
                        );
                        status(Stage::TryingDerp);
                        let derp_deadline = tokio::time::Instant::now() + attempt_budget;
                        let mut recovered = None;
                        for (index, route) in config.derp.iter().enumerate() {
                            let remaining = derp_deadline
                                .saturating_duration_since(tokio::time::Instant::now());
                            let routes_left = (config.derp.len() - index) as u32;
                            let route_budget = remaining / routes_left;
                            if route_budget.is_zero() {
                                break;
                            }
                            if let Ok(Ok(session)) = tokio::time::timeout(
                                route_budget,
                                DirectSession::dial_derp(
                                    lease,
                                    self.id.wireguard,
                                    route,
                                    route_budget,
                                ),
                            )
                            .await
                            {
                                recovered = Some((Route::Derp, session));
                                break;
                            }
                        }
                        if recovered.is_none() {
                            status(Stage::DerpUnavailable);
                        }
                        Ok(recovered)
                    }
                    #[cfg(not(feature = "derp"))]
                    {
                        Ok(None)
                    }
                }
            })
            .await?;
        let _ = (lease, broker, discovery, deadline, status, config, budget);
        Ok(recovered)
    }

    #[cfg(feature = "nostr")]
    async fn recover_nostr(
        &self,
        lease: &mut reader_kem::Session,
        broker: Site,
        (hints, servers): (&[SocketAddr], Option<Paths>),
        route: &control_proto::routes::NostrRoute,
    ) -> Result<Result<DirectSession, NostrDenied>> {
        let (sockets, paths) =
            Sockets::gather(servers.unwrap_or_default(), hints, &lease.lease.nonce).await;
        let issued = now()?;
        let signed = route
            .relays
            .iter()
            .map(|_| {
                lease
                    .recovery_request(&self.id.sign, paths, issued)
                    .map(|(_, bytes)| bytes)
                    .map_err(|_| anyhow!("Nostr route recovery needs a local UDP candidate"))
            })
            .collect::<Result<Vec<_>>>()?;
        match reader_nostr::recover(&route.relays, route.peer, &broker.lease_key, signed).await? {
            reader_nostr::Recovery::Denied => Ok(Err(NostrDenied)),
            reader_nostr::Recovery::Grant {
                signed,
                request,
                paths,
            } => {
                let candidates = Self::candidates_for(hints, lease.lease.endpoint, paths)?;
                let session =
                    DirectSession::dial_candidates(lease, self.id.wireguard, candidates, sockets)
                        .await?;
                lease
                    .apply_path_grant(&signed, &broker.lease_key, &request, now()?)
                    .map_err(|_| anyhow!("Nostr route grant expired during the UDP probe"))?;
                Ok(Ok(session))
            }
        }
    }

    fn candidates(hints: &[SocketAddr], lease: &reader_kem::Session) -> Result<Vec<SocketAddr>> {
        Self::candidates_for(hints, lease.lease.endpoint, lease.observed_paths())
    }

    fn candidates_for(
        hints: &[SocketAddr],
        endpoint: SocketAddr,
        paths: Paths,
    ) -> Result<Vec<SocketAddr>> {
        let mut result: Vec<_> = paths.iter().collect();
        for ep in DirectSession::authenticated_endpoints(hints, endpoint)? {
            if !result.contains(&ep) {
                result.push(ep);
            }
        }
        // Each reserved socket must be consumed by the current signed mapping
        // first, even when the APK still contains yesterday's address.
        result.sort_by_key(SocketAddr::is_ipv4);
        Ok(result)
    }

    pub fn profile_epoch(&self) -> u64 {
        self.config.map_or(0, |config| config.epoch)
    }

    /// Inspect the saved lease once with the same signature, device-key,
    /// profile, and expiry checks used before a cached route is attempted.
    /// Expired includes a stale time-bound rendezvous proof in the cache.
    pub fn cached_lease_status(&self) -> CachedLeaseStatus {
        self.config.map_or(CachedLeaseStatus::Missing, |config| {
            self.cached_with_status(config).0
        })
    }

    async fn connect<T>(
        &self,
        invite: Option<Key>,
        mut exchange: impl AsyncFnMut(&Self, Site, Vec<u8>) -> Result<Vec<u8>>,
        mut direct: impl AsyncFnMut(reader_kem::Session, Key) -> Result<T>,
        mut status: impl FnMut(Stage),
    ) -> Result<(Route, T)> {
        use tokio::time::timeout;
        let cfg = self.config.ok_or_else(|| anyhow!("no signed bootstrap"))?;
        let mut failure = anyhow!("no available broker");
        if let Some(cached) = self.cached(cfg) {
            status(Stage::Handshaking(Route::Cached));
            if let Ok(Ok(session)) =
                timeout(Duration::from_secs(5), direct(cached, self.id.wireguard)).await
            {
                status(Stage::Connected(Route::Cached));
                return Ok((Route::Cached, session));
            }
        }
        for (route, site) in [
            (Route::Primary, Some(cfg.primary)),
            (Route::Standby, cfg.standby),
        ] {
            let Some(site) = site else { continue };
            status(Stage::Discovering(route));
            let request = self.request([0; 32], invite);
            let (offer, bytes) = reader_kem::Offer::start(request, &self.id.sign)
                .map_err(|_| anyhow!("hybrid registration failed"))?;
            let authenticated_request = reader_kem::VerifiedOffer::parse(&bytes)
                .map_err(|_| anyhow!("hybrid registration failed"))?
                .request();
            let data = match timeout(Duration::from_secs(45), exchange(self, site, bytes)).await {
                Ok(Ok(data)) => data,
                Ok(Err(e)) => {
                    failure = e;
                    continue;
                }
                Err(_) => {
                    failure = anyhow!("Tor discovery timed out");
                    continue;
                }
            };
            if offer.invite_rejected(&data, &site.lease_key, request) {
                return Err(anyhow!("one-time invitation rejected"));
            }
            if broker_refused(&data, &site.lease_key, authenticated_request) {
                return Err(anyhow!("broker authorization rejected"));
            }
            let Ok(lease) = offer.finish(&data, &site.lease_key, request, now()?) else {
                failure = anyhow!("invalid hybrid lease");
                continue;
            };
            let cache = lease
                .cache(&self.id.wireguard)
                .map_err(|_| anyhow!("lease sealing failed"))?;
            let entitlement = lease.entitlement_bytes().map(ToOwned::to_owned);
            status(Stage::Handshaking(route));
            if let Ok(Ok(session)) =
                timeout(Duration::from_secs(8), direct(lease, self.id.wireguard)).await
            {
                self.save_session(&cache, entitlement.as_deref())?;
                status(Stage::Connected(route));
                return Ok((route, session));
            }
            failure = anyhow!("verified hub did not complete a direct WireGuard handshake");
        }
        Err(failure)
    }

    #[cfg(test)]
    async fn connect_pinned<T>(
        &self,
        profile: Pinned<'_>,
        exchange: impl AsyncFnMut(
            &Self,
            Site,
            Vec<u8>,
            Key,
            (&reader_kem::Offer, Key),
        ) -> Result<(Vec<u8>, Option<Vec<u8>>, Sockets, Paths)>,
        direct: impl AsyncFnMut(&reader_kem::Session, Key, Vec<SocketAddr>, Sockets, Site) -> Result<T>,
        fallback: impl AsyncFnMut(&Self, Site, reader_kem::Session, Key) -> Result<T>,
        status: impl FnMut(Stage),
    ) -> Result<(Route, T)> {
        self.connect_pinned_with_recovery(
            profile,
            exchange,
            async |_, _, _, _| Err(anyhow!("route recovery unavailable")),
            direct,
            (async |_, _, _, _, _| Ok(None), fallback),
            status,
        )
        .await
    }

    async fn connect_pinned_with_recovery<T>(
        &self,
        profile: Pinned<'_>,
        mut exchange: impl AsyncFnMut(
            &Self,
            Site,
            Vec<u8>,
            Key,
            (&reader_kem::Offer, Key),
        ) -> Result<(Vec<u8>, Option<Vec<u8>>, Sockets, Paths)>,
        mut recovery: impl AsyncFnMut(
            &Self,
            Site,
            Key,
            &reader_kem::Session,
        ) -> Result<(
            Vec<u8>,
            Option<Vec<u8>>,
            Sockets,
            control_proto::entitlement::PathRecoveryRequest,
        )>,
        mut direct: impl AsyncFnMut(
            &reader_kem::Session,
            Key,
            Vec<SocketAddr>,
            Sockets,
            Site,
        ) -> Result<T>,
        fallbacks: (
            impl AsyncFnMut(
                &Self,
                &mut reader_kem::Session,
                Site,
                Duration,
                &mut dyn FnMut(Stage),
            ) -> Result<Option<(Route, T)>>,
            impl AsyncFnMut(&Self, Site, reader_kem::Session, Key) -> Result<T>,
        ),
        mut status: impl FnMut(Stage),
    ) -> Result<(Route, T)> {
        use tokio::time::{timeout, Instant};
        let (mut alternatives, mut fallback) = fallbacks;
        let deadline = Instant::now() + SESSION_SETUP_BUDGET;
        let Pinned {
            invite,
            discovery,
            hints,
            coordinate,
            force_tor,
        } = profile;
        let cfg = self.config.ok_or_else(|| anyhow!("no signed bootstrap"))?;
        let mut failure = anyhow!("no available broker");
        if let Some((mut cached, broker)) = self.cached_with_site(cfg) {
            status(Stage::Handshaking(Route::Cached));
            let mut reason = FallbackReason::ForcedForSmoke;
            if !force_tor {
                let candidates = Self::candidates(hints, &cached)?;
                let direct_result = timeout(
                    phase_budget(
                        deadline.saturating_duration_since(Instant::now()),
                        Duration::from_secs(if coordinate { 3 } else { 5 }),
                    ),
                    direct(
                        &cached,
                        self.id.wireguard,
                        candidates,
                        Sockets::default(),
                        broker,
                    ),
                )
                .await;
                match direct_result {
                    Ok(Ok(session)) => {
                        status(Stage::Connected(Route::Cached));
                        return Ok((Route::Cached, session));
                    }
                    Ok(Err(error)) => {
                        reason = FallbackReason::DirectUnavailable;
                        failure = error;
                    }
                    Err(_) => {
                        reason = FallbackReason::DirectTimeout;
                        failure = anyhow!("cached direct handshake timed out");
                    }
                }
                let budget = phase_budget(
                    deadline.saturating_duration_since(Instant::now()),
                    RECOVERY_PATH_BUDGET,
                );
                if let Some((route, session)) = timeout(
                    budget,
                    alternatives(self, &mut cached, broker, budget, &mut status),
                )
                .await
                .unwrap_or(Ok(None))?
                {
                    status(Stage::Connected(route));
                    return Ok((route, session));
                }
            }

            // A cached lease remains the authority for this device. If its
            // UDP route failed, use one signed punch recovery attempt and then
            // retain the same PSK for Tor fallback. Do not re-register on a
            // standby broker merely because a route or broker is unavailable.
            if coordinate && !force_tor {
                status(Stage::Recovering(reason));
                if let Ok(Ok((reply, entitlement, sockets, request))) = timeout(
                    phase_budget(
                        deadline.saturating_duration_since(Instant::now()),
                        Duration::from_secs(85),
                    ),
                    recovery(self, broker, discovery, &cached),
                )
                .await
                {
                    if recovery_denied(&reply, &broker.lease_key, request) {
                        return Err(anyhow!("broker authorization rejected"));
                    }
                    if let Some(entitlement) = entitlement.as_deref() {
                        let _ = cached.apply_entitlement(
                            entitlement,
                            &broker.lease_key,
                            &request.nonce,
                            now()?,
                        );
                    }
                    let recovered = !recovery_unavailable(&reply, &broker.lease_key, request)
                        && cached
                            .apply_path_grant(&reply, &broker.lease_key, &request, now()?)
                            .is_ok();
                    if recovered {
                        let candidates = Self::candidates(hints, &cached)?;
                        status(Stage::Rendezvous {
                            v4: request.paths.v4.is_some(),
                            v6: request.paths.v6.is_some(),
                            confirmed: !cached.observed_paths().empty(),
                        });
                        status(Stage::Handshaking(Route::Cached));
                        match timeout(
                            phase_budget(
                                deadline.saturating_duration_since(Instant::now()),
                                Duration::from_secs(8),
                            ),
                            direct(&cached, self.id.wireguard, candidates, sockets, broker),
                        )
                        .await
                        {
                            Ok(Ok(session)) => {
                                let cache = cached
                                    .cache(&self.id.wireguard)
                                    .map_err(|_| anyhow!("lease sealing failed"))?;
                                let durable = cached.entitlement_bytes();
                                self.save_session(&cache, durable)?;
                                status(Stage::Connected(Route::Cached));
                                return Ok((Route::Cached, session));
                            }
                            Ok(Err(error)) => failure = error,
                            Err(_) => failure = anyhow!("recovered direct handshake timed out"),
                        }
                    }
                }
            }

            if cached.valid_until() <= now()? {
                return Err(failure.context("cached endpoint lease expired"));
            }
            let cache = cached
                .cache(&self.id.wireguard)
                .map_err(|_| anyhow!("lease sealing failed"))?;
            let durable = cached.entitlement_bytes().map(ToOwned::to_owned);
            status(Stage::TorFallback(reason));
            match timeout(
                phase_budget(
                    deadline.saturating_duration_since(Instant::now()),
                    Duration::from_secs(120),
                ),
                fallback(self, broker, cached, self.id.wireguard),
            )
            .await
            {
                Ok(Ok(session)) => {
                    self.save_session(&cache, durable.as_deref())?;
                    status(Stage::Connected(Route::TorFallback));
                    return Ok((Route::TorFallback, session));
                }
                Ok(Err(error))
                    if error.to_string() == "Tor WireGuard relay authorization rejected" =>
                {
                    return Err(error);
                }
                Ok(Err(error)) => return Err(error),
                Err(_) => return Err(anyhow!("Tor WireGuard fallback timed out")),
            }
        }
        for (route, site) in [
            (Route::Primary, Some(cfg.primary)),
            (Route::Standby, cfg.standby),
        ] {
            let Some(site) = site else { continue };
            status(Stage::Discovering(route));
            let request = self.request([0; 32], invite);
            let (offer, bytes) = reader_kem::Offer::start(request, &self.id.sign)
                .map_err(|_| anyhow!("hybrid registration failed"))?;
            // A brand-new restricted service may still be propagating its
            // descriptor. Bound cold setup separately from a cached UDP dial.
            let authenticated_request = reader_kem::VerifiedOffer::parse(&bytes)
                .map_err(|_| anyhow!("hybrid registration failed"))?
                .request();
            let (data, entitlement, sockets, sent) = match timeout(
                phase_budget(
                    deadline.saturating_duration_since(Instant::now()),
                    // First-use keys can wait through a 60 s descriptor
                    // publication cycle. The overall bound remains 120 s.
                    Duration::from_secs(if invite.is_some() { 103 } else { 85 }),
                ),
                exchange(
                    self,
                    site,
                    bytes,
                    discovery,
                    (&offer, authenticated_request.nonce),
                ),
            )
            .await
            {
                Ok(Ok(data)) => data,
                Ok(Err(error)) => {
                    failure = error;
                    continue;
                }
                Err(_) => {
                    failure = anyhow!("Tor discovery timed out");
                    continue;
                }
            };
            if offer.invite_rejected(&data, &site.lease_key, request) {
                return Err(anyhow!("one-time invitation rejected"));
            }
            if broker_refused(&data, &site.lease_key, authenticated_request) {
                return Err(anyhow!("broker authorization rejected"));
            }
            let mut lease = match offer.finish(&data, &site.lease_key, request, now()?) {
                Ok(lease) => lease,
                Err(_) => {
                    failure = anyhow!("invalid hybrid lease");
                    continue;
                }
            };
            if let Some(entitlement) = entitlement.as_deref() {
                // An old broker closes immediately after the compatible lease
                // frame; a new broker sends this independently signed trailer.
                let nonce = lease.lease.nonce;
                if lease
                    .apply_entitlement(entitlement, &site.lease_key, &nonce, now()?)
                    .is_err()
                {
                    failure = anyhow!("invalid durable entitlement");
                    continue;
                }
            }
            let cache = lease
                .cache(&self.id.wireguard)
                .map_err(|_| anyhow!("lease sealing failed"))?;
            let durable_bytes = lease.entitlement_bytes().map(ToOwned::to_owned);
            let candidates = if force_tor {
                Vec::new()
            } else {
                Self::candidates(hints, &lease)?
            };
            if coordinate {
                status(Stage::Rendezvous {
                    v4: sent.v4.is_some(),
                    v6: sent.v6.is_some(),
                    confirmed: lease.coordinated(),
                });
            }
            status(Stage::Handshaking(route));
            let mut reason = FallbackReason::ForcedForSmoke;
            if !force_tor {
                let direct_result = timeout(
                    phase_budget(
                        deadline.saturating_duration_since(Instant::now()),
                        Duration::from_secs(8),
                    ),
                    direct(&lease, self.id.wireguard, candidates, sockets, site),
                )
                .await;
                match direct_result {
                    Ok(Ok(session)) => {
                        self.save_session(&cache, durable_bytes.as_deref())?;
                        status(Stage::Connected(route));
                        return Ok((route, session));
                    }
                    result => {
                        reason = if result.is_err() {
                            FallbackReason::DirectTimeout
                        } else {
                            FallbackReason::DirectUnavailable
                        };
                    }
                }
                let budget = phase_budget(
                    deadline.saturating_duration_since(Instant::now()),
                    RECOVERY_PATH_BUDGET,
                );
                if let Some((route, session)) = timeout(
                    budget,
                    alternatives(self, &mut lease, site, budget, &mut status),
                )
                .await
                .unwrap_or(Ok(None))?
                {
                    self.save_session(&cache, durable_bytes.as_deref())?;
                    status(Stage::Connected(route));
                    return Ok((route, session));
                }
            }
            status(Stage::TorFallback(reason));
            match timeout(
                phase_budget(
                    deadline.saturating_duration_since(Instant::now()),
                    Duration::from_secs(120),
                ),
                fallback(self, site, lease, self.id.wireguard),
            )
            .await
            {
                Ok(Ok(session)) => {
                    self.save_session(&cache, durable_bytes.as_deref())?;
                    status(Stage::Connected(Route::TorFallback));
                    return Ok((Route::TorFallback, session));
                }
                Ok(Err(error))
                    if error.to_string() == "Tor WireGuard relay authorization rejected" =>
                {
                    return Err(error);
                }
                Ok(Err(error)) => failure = error,
                Err(_) => failure = anyhow!("Tor WireGuard fallback timed out"),
            }
            if force_tor {
                return Err(failure);
            }
        }
        Err(failure)
    }
}

#[cfg(test)]
mod tests;
