//! One durable device identity, one trusted hub, up to two signed bootstrap locations.
//! A successful direct handshake is required before writing a new lease.
mod diagnostics;
mod direct;
mod onion;
mod paths;
mod stun;
use anyhow::{anyhow, ensure, Result};
use control_proto::punch::Paths;
use control_proto::{public, Bootstrap, InviteRejected, Key, Message, RegisterRequest, Site};
pub use diagnostics::path_diagnostics;
pub use direct::DirectSession;
use paths::Sockets;
use safelog::DisplayRedacted;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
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
struct Pinned<'a> {
    invite: Option<Key>,
    discovery: Key,
    hints: &'a [SocketAddr],
    coordinate: bool,
    force_tor: bool,
}

const SESSION_SETUP_BUDGET: Duration = Duration::from_secs(120);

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
        match fs::remove_file(self.dir.join("lease.bin")) {
            Ok(()) => fs::File::open(&self.dir)?.sync_all()?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        save(&self.dir.join("bootstrap.bin"), signed)?;
        self.config = Some(next);
        Ok(())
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
        let path = self.dir.join("lease.bin");
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return (CachedLeaseStatus::Missing, None);
            }
            Err(_) => return (CachedLeaseStatus::Invalid, None),
        };
        if metadata.len() > control_proto::MAX_FRAME as u64 {
            return (CachedLeaseStatus::Invalid, None);
        }
        let Ok(bytes) = fs::read(path) else {
            return (CachedLeaseStatus::Invalid, None);
        };
        let Ok(now) = now() else {
            return (CachedLeaseStatus::Invalid, None);
        };
        let mut expired = false;
        for site in [Some(config.primary), config.standby].into_iter().flatten() {
            match reader_kem::Session::restore(
                &bytes,
                &site.lease_key,
                &self.id.wireguard,
                self.request([0; 32], None),
                now,
            ) {
                Ok(session) => return (CachedLeaseStatus::Valid, Some(session)),
                Err(control_proto::Error::Expired) => expired = true,
                Err(_) => {}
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
        self.connect_pinned(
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
                let data =
                    onion::exchange_ready(&reader.dir, &name, key, invite.is_some(), async || {
                        if let Some(servers) = servers.filter(|_| !force_tor) {
                            (sockets, sent) = Sockets::gather(servers, hints, &nonce).await;
                            offer
                                .with_paths(&request, &reader.id.sign, sent, now()?)
                                .map_err(|_| anyhow!("invalid path claim"))
                        } else {
                            Ok(request)
                        }
                    })
                    .await?;
                Ok((data, sockets, sent))
            },
            async |session, secret, candidates, sockets, _site| {
                DirectSession::dial_candidates(session, secret, candidates, sockets).await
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
            status,
        )
        .await
    }

    fn candidates(hints: &[SocketAddr], lease: &reader_kem::Session) -> Result<Vec<SocketAddr>> {
        let mut result: Vec<_> = lease.observed_paths().iter().collect();
        for ep in DirectSession::authenticated_endpoints(hints, lease.lease.endpoint)? {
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
        ensure!(cfg.expires > now()?, "bootstrap expired");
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
            if cfg.expires <= now()? {
                return Err(anyhow!("bootstrap expired"));
            }
            let cache = lease
                .cache(&self.id.wireguard)
                .map_err(|_| anyhow!("lease sealing failed"))?;
            status(Stage::Handshaking(route));
            if let Ok(Ok(session)) =
                timeout(Duration::from_secs(8), direct(lease, self.id.wireguard)).await
            {
                save(&self.dir.join("lease.bin"), &cache)?;
                status(Stage::Connected(route));
                return Ok((route, session));
            }
            failure = anyhow!("verified hub did not complete a direct WireGuard handshake");
        }
        Err(failure)
    }

    async fn connect_pinned<T>(
        &self,
        profile: Pinned<'_>,
        mut exchange: impl AsyncFnMut(
            &Self,
            Site,
            Vec<u8>,
            Key,
            (&reader_kem::Offer, Key),
        ) -> Result<(Vec<u8>, Sockets, Paths)>,
        mut direct: impl AsyncFnMut(
            &reader_kem::Session,
            Key,
            Vec<SocketAddr>,
            Sockets,
            Site,
        ) -> Result<T>,
        mut fallback: impl AsyncFnMut(&Self, Site, reader_kem::Session, Key) -> Result<T>,
        mut status: impl FnMut(Stage),
    ) -> Result<(Route, T)> {
        use tokio::time::{timeout, Instant};
        let deadline = Instant::now() + SESSION_SETUP_BUDGET;
        let Pinned {
            invite,
            discovery,
            hints,
            coordinate,
            force_tor,
        } = profile;
        let cfg = self.config.ok_or_else(|| anyhow!("no signed bootstrap"))?;
        ensure!(cfg.expires > now()?, "bootstrap expired");
        let mut failure = anyhow!("no available broker");
        let mut cached_fallback = None;
        if let Some(cached) = self.cached(cfg) {
            status(Stage::Handshaking(Route::Cached));
            let mut use_cached_tor = force_tor;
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
                        cfg.primary,
                    ),
                )
                .await;
                match direct_result {
                    Ok(Ok(session)) => {
                        status(Stage::Connected(Route::Cached));
                        return Ok((Route::Cached, session));
                    }
                    result => {
                        reason = if result.is_err() {
                            FallbackReason::DirectTimeout
                        } else {
                            FallbackReason::DirectUnavailable
                        };
                        if coordinate {
                            // An expired NAT mapping should be refreshed first.
                            // The new signed offer gathers fresh observations and
                            // still gets the first chance to complete direct UDP.
                            status(Stage::Refreshing);
                        } else {
                            use_cached_tor = true;
                        }
                    }
                }
            }
            if use_cached_tor {
                status(Stage::TorFallback(reason));
                match timeout(
                    phase_budget(
                        deadline.saturating_duration_since(Instant::now()),
                        Duration::from_secs(120),
                    ),
                    fallback(self, cfg.primary, cached, self.id.wireguard),
                )
                .await
                {
                    Ok(Ok(session)) => {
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
                return Err(failure.context("direct UDP and Tor WireGuard fallback unavailable"));
            }
            if force_tor {
                return Err(failure);
            }
            if coordinate {
                cached_fallback = Some((cached, reason));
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
            let (data, sockets, sent) = match timeout(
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
            let Ok(lease) = offer.finish(&data, &site.lease_key, request, now()?) else {
                failure = anyhow!("invalid hybrid lease");
                continue;
            };
            if cfg.expires <= now()? {
                return Err(anyhow!("bootstrap expired"));
            }
            let cache = lease
                .cache(&self.id.wireguard)
                .map_err(|_| anyhow!("lease sealing failed"))?;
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
                        save(&self.dir.join("lease.bin"), &cache)?;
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
                    save(&self.dir.join("lease.bin"), &cache)?;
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
        if let Some((cached, reason)) = cached_fallback {
            if cached.lease.expires > now()? {
                // A failed refresh does not invalidate a still-live signed lease.
                // Preserve service through its authorized Tor relay during broker
                // or rendezvous outages; signed refusals above remain terminal.
                status(Stage::TorFallback(reason));
                match timeout(
                    phase_budget(
                        deadline.saturating_duration_since(Instant::now()),
                        Duration::from_secs(120),
                    ),
                    fallback(self, cfg.primary, cached, self.id.wireguard),
                )
                .await
                {
                    Ok(Ok(session)) => {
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
            }
        }
        Err(failure)
    }
}

#[cfg(test)]
mod tests;
