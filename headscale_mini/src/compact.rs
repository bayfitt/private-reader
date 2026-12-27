//! One authenticated request and reply per onion stream. No HTTP, public socket,
//! endpoint gossip or persistent mobile control stream.
use crate::state::{Config, Key, Registry, node_key};
use anyhow::{Result, ensure};
#[cfg(test)]
use control_proto::RegisterRequest;
use control_proto::entitlement::{
    self as access, ControlDenied, DurableLease, PathGrant, PathRecoveryRequest,
};
use control_proto::punch::{self, Claim, Routes};
use control_proto::{EndpointLease, InviteRejected, MAX_FRAME, MAX_LEASE, Message};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{Semaphore, watch},
    time::{Instant, timeout_at},
};

const MAX_RENDEZVOUS_FRAME: usize = 2 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REPLY_WORKERS: usize = 32;
static LAST_REFUSAL_LOG_MINUTE: AtomicU64 = AtomicU64::new(0);

fn allow_refusal_log(at: u64) -> bool {
    let minute = at / 60;
    loop {
        let previous = LAST_REFUSAL_LOG_MINUTE.load(Ordering::Relaxed);
        if previous == minute {
            return false;
        }
        if LAST_REFUSAL_LOG_MINUTE
            .compare_exchange(previous, minute, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return true;
        }
    }
}

// A timeout can cancel the async wait for spawn_blocking, but it cannot stop a
// blocking closure that has already started. Keep those closures bounded too.
static REPLY_LIMIT: Semaphore = Semaphore::const_new(MAX_REPLY_WORKERS);

async fn read_bounded_frame_until<S>(io: &mut S, deadline: Instant) -> Result<Vec<u8>>
where
    S: AsyncRead + Unpin,
{
    timeout_at(deadline, async {
        let n = io.read_u16().await? as usize;
        ensure!(
            (1..=MAX_RENDEZVOUS_FRAME.min(MAX_FRAME)).contains(&n),
            "frame too large"
        );
        // Validate the untrusted length before allocating the request body.
        let mut body = vec![0; n];
        io.read_exact(&mut body).await?;
        Ok(body)
    })
    .await
    .map_err(|_| anyhow::anyhow!("handshake timeout"))?
}

async fn write_frame<S>(io: &mut S, frame: &[u8]) -> Result<()>
where
    S: AsyncWrite + Unpin,
{
    ensure!(
        (1..=MAX_FRAME).contains(&frame.len()),
        "invalid reply frame"
    );
    io.write_u16(u16::try_from(frame.len())?).await?;
    io.write_all(frame).await?;
    io.flush().await?;
    Ok(())
}

#[cfg(test)]
async fn read_bounded_frame<S>(io: &mut S) -> Result<Vec<u8>>
where
    S: AsyncRead + Unpin,
{
    read_bounded_frame_until(io, Instant::now() + HANDSHAKE_TIMEOUT).await
}

pub struct Controller {
    pub psk_root: Key,
    pub traversal: tokio::sync::mpsc::Sender<crate::rendezvous::Job>,
    pub config: Config,
    pub secret: Key,
    pub db: Mutex<Registry>,
    pub updates: watch::Sender<(u64, Vec<peer_wire::Peer>)>,
}

type RegistrationReply = (Vec<u8>, Option<(Claim, EndpointLease)>, Option<Vec<u8>>);

static RECENT_CONTROL_NONCES: std::sync::OnceLock<Mutex<HashMap<(u8, [u8; 32]), u64>>> =
    std::sync::OnceLock::new();

fn accept_control_nonce(purpose: u8, nonce: Key, expires: u64, now: u64) -> bool {
    let replay = RECENT_CONTROL_NONCES.get_or_init(|| Mutex::new(HashMap::new()));
    let Ok(mut replay) = replay.lock() else {
        return false;
    };
    replay.retain(|_, until| *until > now);
    let key = (purpose, nonce);
    if replay.contains_key(&key) || replay.len() >= 4096 {
        return false;
    }
    replay.insert(key, expires);
    true
}

impl Controller {
    pub(crate) fn relay_authorized(&self, machine: Key, node: Key) -> Result<bool> {
        let db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("registry unavailable"))?;
        db.contains_device(machine, node)
    }

    #[cfg(test)]
    fn reply(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        self.register(bytes).map(|(raw, _, _)| raw)
    }
    fn register(&self, bytes: &[u8]) -> Result<RegistrationReply> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let (offer, claim) = reader_kem::VerifiedOffer::parse_with_paths(bytes, now)
            .map_err(|_| anyhow::anyhow!("unauthenticated"))?;
        let req = offer.request();
        ensure!(req.hub == node_key(&self.config.hub_key)?, "wrong hub");
        node_key(&format!("nodekey:{}", hex::encode(req.node)))?;
        let invite = req
            .invite
            .map(|t| format!("reader-{}", hex::encode(t)))
            .unwrap_or_default();
        let mut db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("registry unavailable"))?;
        let log_context = db.registration_log_context(&req.machine, &req.node, &invite);
        let assigned = match db.register(req.machine, req.node, &invite) {
            Ok(assigned) => assigned,
            Err(error) if error.is::<crate::state::InviteRejected>() => {
                if let Some(token) = req.invite {
                    let invite = format!("reader-{}", hex::encode(token));
                    let digest = Sha256::digest(invite.as_bytes());
                    let serial = hex::encode_upper(&digest[..12]);
                    let at = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|duration| duration.as_secs())
                        .unwrap_or(0);
                    if allow_refusal_log(at) {
                        eprintln!("headscale_mini: refused at={at} serial={serial}");
                    }
                }
                return InviteRejected {
                    hub: req.hub,
                    machine: req.machine,
                    node: req.node,
                    nonce: req.nonce,
                }
                .sign(&self.secret)
                .map(|r| (r, None, None))
                .map_err(|_| anyhow::anyhow!("invite rejection signing failed"));
            }
            Err(error) => return Err(error),
        };
        if let Some((serial, event)) = log_context {
            let at = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_secs())
                .unwrap_or(0);
            let device = crate::state::device_id(&req.node);
            eprintln!("headscale_mini: {event} at={at} serial={serial} device={device}");
        }
        let table = db.table();
        self.updates.send_if_modified(|old| {
            if old.0 == table.0 {
                return false;
            }
            *old = table;
            true
        });
        drop(db);
        let issued = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let lease = EndpointLease {
            machine: req.machine,
            node: req.node,
            hub: req.hub,
            nonce: req.nonce,
            assigned,
            endpoint: self.config.endpoint,
            issued,
            expires: issued
                .checked_add(MAX_LEASE)
                .ok_or_else(|| anyhow::anyhow!("clock overflow"))?,
        };
        let signed_lease = lease
            .sign(&self.secret)
            .map_err(|_| anyhow::anyhow!("lease signing failed"))?;
        let durable = DurableLease {
            machine: req.machine,
            node: req.node,
            hub: req.hub,
            lease_hash: access::lease_hash(&signed_lease),
            nonce: req.nonce,
            issued,
        }
        .sign(&self.secret)
        .map_err(|_| anyhow::anyhow!("durable entitlement signing failed"))?;
        let signed = offer
            .respond(lease, &self.secret, &self.psk_root)
            .map_err(|_| anyhow::anyhow!("lease signing failed"))?;
        Ok((signed, claim.map(|c| (c, lease)), Some(durable)))
    }

    pub(crate) async fn recover(&self, bytes: &[u8]) -> Result<(Vec<u8>, Option<Vec<u8>>)> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let request =
            PathRecoveryRequest::parse(bytes).map_err(|_| anyhow::anyhow!("unauthenticated"))?;
        request
            .check(now)
            .map_err(|_| anyhow::anyhow!("stale route recovery request"))?;
        ensure!(request.hub == node_key(&self.config.hub_key)?, "wrong hub");
        let enrolled = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("registry unavailable"))?
            .contains_device(request.machine, request.node)?;
        if !enrolled {
            let denied = ControlDenied {
                machine: request.machine,
                node: request.node,
                hub: request.hub,
                nonce: request.nonce,
            }
            .sign(&self.secret)
            .map_err(|_| anyhow::anyhow!("recovery refusal signing failed"))?;
            return Ok((denied, None));
        }
        ensure!(
            accept_control_nonce(
                <PathRecoveryRequest as Message>::PURPOSE,
                request.nonce,
                request.expires,
                now,
            ),
            "replayed route recovery request"
        );
        let (tx, rx) = tokio::sync::oneshot::channel();
        let job = crate::rendezvous::Job {
            node: request.node,
            claim: Claim {
                nonce: request.nonce,
                expires: request.expires,
                paths: request.paths,
            },
            reply: tx,
        };
        let routes = if self.traversal.try_send(job).is_ok() {
            match tokio::time::timeout(Duration::from_millis(1400), rx).await {
                Ok(Ok(paths)) => Some(paths),
                _ => None,
            }
        } else {
            None
        };
        let Some(paths) = routes else {
            // A registered device may retain its signed lease and use the
            // restricted relay while the hub is temporarily unavailable.
            let issued = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            let durable = DurableLease {
                machine: request.machine,
                node: request.node,
                hub: request.hub,
                lease_hash: request.lease_hash,
                nonce: request.nonce,
                issued,
            }
            .sign(&self.secret)
            .map_err(|_| anyhow::anyhow!("durable entitlement signing failed"))?;
            return Ok((
                control_proto::entitlement::RecoveryUnavailable {
                    machine: request.machine,
                    node: request.node,
                    hub: request.hub,
                    nonce: request.nonce,
                }
                .sign(&self.secret)
                .map_err(|_| anyhow::anyhow!("route recovery status signing failed"))?,
                Some(durable),
            ));
        };
        let issued = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let grant = PathGrant {
            machine: request.machine,
            node: request.node,
            hub: request.hub,
            lease_hash: request.lease_hash,
            nonce: request.nonce,
            issued,
            expires: request.expires.min(
                issued
                    .checked_add(access::PATH_LIFETIME)
                    .ok_or_else(|| anyhow::anyhow!("clock overflow"))?,
            ),
            paths,
        }
        .sign(&self.secret)
        .map_err(|_| anyhow::anyhow!("route grant signing failed"))?;
        let durable = DurableLease {
            machine: request.machine,
            node: request.node,
            hub: request.hub,
            lease_hash: request.lease_hash,
            nonce: request.nonce,
            issued,
        }
        .sign(&self.secret)
        .map_err(|_| anyhow::anyhow!("durable entitlement signing failed"))?;
        Ok((grant, Some(durable)))
    }

    pub async fn serve<S>(self: Arc<Self>, mut io: S) -> Result<()>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        timeout_at(deadline, async move {
            let body = read_bounded_frame_until(&mut io, deadline).await?;
            let reply_permit = REPLY_LIMIT.acquire().await?;
            let app=self.clone();
            let purpose = body.get(4).copied();
            if purpose == Some(<PathRecoveryRequest as Message>::PURPOSE) {
                let (response, durable) = self.recover(&body).await?;
                write_frame(&mut io, &response).await?;
                if let Some(durable) = durable {
                    write_frame(&mut io, &durable).await?;
                }
                return Ok::<(), anyhow::Error>(());
            }
            let (mut out, request, durable) = tokio::task::spawn_blocking(move || {
                let _reply_permit = reply_permit;
                app.register(&body)
            })
            .await??;
            if let Some((claim,lease)) = request {
                let (tx,rx) = tokio::sync::oneshot::channel();
                let job = crate::rendezvous::Job { node:lease.node,claim,reply:tx };
                if self.traversal.try_send(job).is_ok() {
                    // If the control link is down the original signed lease
                    // can still reach a publicly accessible hub.
                    if let Ok(Ok(paths)) = tokio::time::timeout(Duration::from_millis(1400),rx).await {
                        let routes = Routes {hub:lease.hub,node:lease.node,nonce:lease.nonce,expires:lease.expires,paths};
                        let proof=routes.sign(&self.secret).map_err(|_|anyhow::anyhow!("routes signing failed"))?;
                        out = punch::attach(&out,&proof).map_err(|_|anyhow::anyhow!("oversized route response"))?;
                        eprintln!("headscale_mini: signed UDP rendezvous confirmed phone_v4={} phone_v6={} hub_v4={} hub_v6={}",
                            claim.paths.v4.is_some(),claim.paths.v6.is_some(),paths.v4.is_some(),paths.v6.is_some());
                    }
                }
            }
            io.write_u16(out.len() as u16).await?;
            io.write_all(&out).await?;
            if let Some(durable) = durable {
                io.write_u16(durable.len() as u16).await?;
                io.write_all(&durable).await?;
            }
            io.flush().await?;
            Ok::<(), anyhow::Error>(())
        })
        .await
        .map_err(|_| anyhow::anyhow!("handshake timeout"))??;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::state::{random, read_key};
    use control_proto::public;
    use std::{fs, os::unix::fs::DirBuilderExt};

    #[tokio::test]
    async fn bounded_frame_rejects_zero_and_oversized_lengths() -> Result<()> {
        for n in [0, MAX_FRAME + 1] {
            let (mut client, mut server) = tokio::io::duplex(2);
            client.write_u16(n as u16).await?;
            assert!(read_bounded_frame(&mut server).await.is_err());
        }
        Ok(())
    }

    #[tokio::test]
    async fn slow_trickle_cannot_extend_the_combined_read_deadline() -> Result<()> {
        let (mut client, mut server) = tokio::io::duplex(32);
        client.write_u16(10).await?;
        let trickle = tokio::spawn(async move {
            for _ in 0..10 {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if client.write_all(&[0]).await.is_err() {
                    break;
                }
            }
        });

        let started = Instant::now();
        assert!(read_bounded_frame(&mut server).await.is_err());
        let elapsed = started.elapsed();
        drop(server);
        trickle.await?;

        assert!(
            elapsed >= Duration::from_secs(4),
            "timed out too early: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(8),
            "slow trickle extended the deadline: {elapsed:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn single_framed_registration_refresh_and_recovery() -> Result<()> {
        let dir = std::env::temp_dir().join(hex::encode(random()?));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let mut db = Registry::open(&dir, true)?;
        let auth = db.issue()?;
        let secret = read_key(&dir, "lease.key")?;
        let hub = x25519_dalek::x25519([8; 32], x25519_dalek::X25519_BASEPOINT_BYTES);
        let config = Config {
            hub_key: format!("nodekey:{}", hex::encode(hub)),
            endpoint: "203.0.113.2:51820".parse()?,
            sync_bind: "127.0.0.1:9001".parse()?,
            sync_hub: "127.0.0.1:51820".parse()?,
            discovery: vec![],
            nickname: None,
        };
        let (updates, mut rx) = watch::channel(db.table());
        let app = Arc::new(Controller {
            traversal: crate::rendezvous::channel().0,
            psk_root: read_key(&dir, "psk-root.key")?,
            config,
            secret,
            db: Mutex::new(db),
            updates,
        });
        let machine = random()?;
        let mut request = RegisterRequest {
            machine: public(&machine),
            node: x25519_dalek::x25519([5; 32], x25519_dalek::X25519_BASEPOINT_BYTES),
            hub,
            nonce: random()?,
            invite: None,
        };
        assert!(app.reply(&request.sign(&machine).unwrap()).is_err());
        request.invite = Some(hex::decode(&auth[7..])?.try_into().unwrap());
        let (offer, signed) = reader_kem::Offer::start(request, &machine).unwrap();
        let mut tamper = signed.clone();
        tamper[51] ^= 1;
        assert!(app.reply(&tamper).is_err());
        let (mut client, server) = tokio::io::duplex(4096);
        let task = tokio::spawn(app.clone().serve(server));
        client.write_u16(signed.len() as u16).await?;
        client.write_all(&signed).await?;
        let mut frame = vec![0; client.read_u16().await? as usize];
        client.read_exact(&mut frame).await?;
        task.await??;
        rx.changed().await?;
        assert_eq!(rx.borrow().1.len(), 1);
        let session = offer
            .finish(
                &frame,
                &public(&secret),
                request,
                std::time::SystemTime::now()
                    .duration_since(UNIX_EPOCH)?
                    .as_secs(),
            )
            .unwrap();
        let lease = session.lease;
        request.nonce = lease.nonce;
        assert_eq!(
            *session.psk,
            peer_wire::device_psk(&app.psk_root, &hub, &request.node).unwrap()
        );
        lease.check(&request, lease.issued).unwrap();
        assert_eq!(lease.assigned, [100, 64, 0, 2]);
        assert!(lease.check(&request, lease.expires).is_err());
        request.invite = None;
        request.nonce = random()?;
        assert!(lease.check(&request, lease.issued).is_err());
        assert!(
            app.reply(&reader_kem::Offer::start(request, &machine).unwrap().1)
                .is_ok()
        );
        assert!(!rx.has_changed()?);

        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let mut paths = punch::Paths::default();
        paths
            .add("203.0.113.8:53000".parse()?)
            .map_err(|_| anyhow::anyhow!("invalid test recovery path"))?;
        let recovery = PathRecoveryRequest {
            machine: request.machine,
            node: request.node,
            hub,
            lease_hash: [19; 32],
            nonce: random()?,
            issued: now,
            expires: now + access::PATH_LIFETIME,
            paths,
        };
        let signed_recovery = recovery
            .sign(&machine)
            .map_err(|_| anyhow::anyhow!("recovery request signing failed"))?;
        let (reply, entitlement) = app.recover(&signed_recovery).await?;
        let unavailable =
            control_proto::entitlement::RecoveryUnavailable::verify(&reply, &public(&secret))
                .map_err(|_| anyhow::anyhow!("invalid recovery-unavailable signature"))?;
        assert_eq!(unavailable.machine, request.machine);
        assert_eq!(unavailable.node, request.node);
        assert_eq!(unavailable.hub, hub);
        assert_eq!(unavailable.nonce, recovery.nonce);
        let durable = DurableLease::verify(
            entitlement
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("missing entitlement"))?,
            &public(&secret),
        )
        .map_err(|_| anyhow::anyhow!("invalid durable grant signature"))?;
        assert_eq!(durable.machine, recovery.machine);
        assert_eq!(durable.node, recovery.node);
        assert_eq!(durable.hub, recovery.hub);
        assert_eq!(durable.lease_hash, recovery.lease_hash);
        assert_eq!(durable.nonce, recovery.nonce);
        assert!(app.recover(&signed_recovery).await.is_err());
        assert!(!rx.has_changed()?);

        let serial = app.db.lock().unwrap().list_serials()?[0].serial.clone();
        app.db.lock().unwrap().revoke_serial(&serial)?;
        let revoked_now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let revoked_recovery = PathRecoveryRequest {
            nonce: random()?,
            issued: revoked_now,
            expires: revoked_now + access::PATH_LIFETIME,
            ..recovery
        }
        .sign(&machine)
        .map_err(|_| anyhow::anyhow!("revoked recovery request signing failed"))?;
        let (reply, entitlement) = app.recover(&revoked_recovery).await?;
        let denied = ControlDenied::verify(&reply, &public(&secret))
            .map_err(|_| anyhow::anyhow!("invalid recovery refusal signature"))?;
        assert_eq!(denied.machine, recovery.machine);
        assert_eq!(denied.node, recovery.node);
        assert_eq!(denied.hub, recovery.hub);
        assert!(entitlement.is_none());
        request.invite = Some(hex::decode(&auth[7..])?.try_into().unwrap());
        request.nonce = random()?;
        let (revoked_offer, revoked_request) = reader_kem::Offer::start(request, &machine).unwrap();
        let signed_rejection = app.reply(&revoked_request)?;
        assert!(revoked_offer.invite_rejected(&signed_rejection, &public(&secret), request));
        drop(app);
        let mut restored = Registry::open(&dir, false)?;
        assert!(restored.table().1.is_empty());
        assert!(restored.register([8; 32], [7; 32], &auth).is_err());
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
