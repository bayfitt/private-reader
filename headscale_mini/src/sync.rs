//! Only outbound, connected UDP to the pinned hub. A signed solicitation
//! refreshes the NAT state. The hub's signed response acts as the ACK and
//! binds updates to its current, random boot nonce.
use crate::state::{self, Key};
use anyhow::{ensure, Result};
use control_proto::{
    update::{self, Entry, Hello, HubStatus, Renewal, CLOCK_MARGIN, TTL},
    Message,
};
use peer_wire::{Peer, MAX_DATAGRAM};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    net::UdpSocket,
    sync::watch,
    time::{sleep_until, Instant},
};

// One hub per process. A receipt must never promise revocation merely because
// the registry was saved. Only signed hub acknowledgements advance this value.
static LAST_APPLIED: std::sync::Mutex<Option<(u64, Instant)>> = std::sync::Mutex::new(None);

pub(crate) fn acknowledged(generation: u64) -> bool {
    LAST_APPLIED.lock().ok().is_some_and(|last| {
        last.is_some_and(|(seq, when)| {
            seq == generation && when.elapsed() < Duration::from_secs(75)
        })
    })
}

pub struct Keys {
    #[cfg(not(feature = "ts2021"))]
    pub psk_root: Key,
    pub signer: Key,
    pub hub_pin: Key,
    pub hub: Key,
    // Static hints are operator-provisioned. Short-lived device claims
    // use separately signed tickets and never enter this persistent map.
    pub hints: BTreeMap<Key, SocketAddr>,
}
impl Keys {
    pub fn load(dir: &Path, config: &state::Config) -> Result<Self> {
        let signer = state::read_key(dir, "update.key")?;
        let hub_pin = state::read_key(dir, "hub-update.pub")?;
        update::validate_pin(&hub_pin).map_err(|_| anyhow::anyhow!("invalid hub signing pin"))?;
        ensure!(
            control_proto::public(&signer) != hub_pin
                && signer != state::read_key(dir, "lease.key")?
                && signer != state::read_key(dir, "noise.key")?,
            "use independent signing keys"
        );
        #[cfg(not(feature = "ts2021"))]
        let psk_root = {
            let root = state::read_key(dir, "psk-root.key")?;
            ensure!(
                root != signer
                    && root != state::read_key(dir, "lease.key")?
                    && root != state::read_key(dir, "noise.key")?
                    && root != hub_pin,
                "use separate PSK provisioning key"
            );
            root
        };
        let mut hints = BTreeMap::new();
        let file = dir.join("endpoints.json");
        if file.try_exists()? {
            ensure!(file.metadata()?.len() < 65536, "oversized endpoint file");
            let data: BTreeMap<String, SocketAddr> = serde_json::from_slice(&std::fs::read(file)?)?;
            for (node, endpoint) in data {
                ensure!(update::valid_hint(endpoint), "invalid peer endpoint");
                hints.insert(state::node_key(&node)?, endpoint);
            }
        }
        Ok(Self {
            #[cfg(not(feature = "ts2021"))]
            psk_root,
            signer,
            hub_pin,
            hub: state::node_key(&config.hub_key)?,
            hints,
        })
    }
}
fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn grant_deadline(at: u64) -> Result<u64> {
    at.checked_add(TTL - CLOCK_MARGIN)
        .ok_or_else(|| anyhow::anyhow!("clock overflow"))
}

// The deployed hub stamps status replies with its exact now + TTL. Only a
// signed reply to our outstanding, single-use random challenge can use this
// tolerance. Status replies grant no access and cannot extend a table.
fn matches_challenge(ack: &HubStatus, hub: Key, nonce: Key, at: u64) -> bool {
    ack.hub == hub
        && ack.nonce == nonce
        && ack.boot != [0; 32]
        && ack.expires_unix > at
        && ack.expires_unix.checked_sub(TTL).is_some_and(|issued| {
            issued <= at.saturating_add(CLOCK_MARGIN)
                && issued >= at.saturating_sub(CLOCK_MARGIN + 15)
        })
}
#[cfg(all(test, feature = "ts2021"))]
pub async fn run(
    sock: UdpSocket,
    keys: Keys,
    updates: watch::Receiver<(u64, Vec<Peer>)>,
) -> Result<()> {
    let (_tx, rx) = crate::rendezvous::channel();
    run_with_jobs(sock, keys, updates, rx).await
}
pub async fn run_with_jobs(
    sock: UdpSocket,
    keys: Keys,
    mut updates: watch::Receiver<(u64, Vec<Peer>)>,
    mut jobs: tokio::sync::mpsc::Receiver<crate::rendezvous::Job>,
) -> Result<()> {
    let mut buf = [0u8; MAX_DATAGRAM + 1];
    let mut outstanding = None;
    let mut next = Instant::now();
    let mut delay = 1;
    let mut boot = None;
    let mut pending = crate::rendezvous::Queue::default();
    loop {
        tokio::select! {
            read=sock.recv(&mut buf)=>{
                let n=match read { Ok(n) if n<=MAX_DATAGRAM=>n, _=>continue };
                if pending.receive(&buf[..n],&keys) { continue; }
                let Some(nonce)=outstanding else{continue};
                let Ok(ack)=HubStatus::verify(&buf[..n],&keys.hub_pin) else{continue};
                let at=now()?;
                if !matches_challenge(&ack,keys.hub,nonce,at){continue}
                outstanding=None;
                boot = Some(ack.boot);
                let (seq,peers)=updates.borrow_and_update().clone();
                if ack.seq==seq {
                    let frame = Renewal {
                        hub:keys.hub,boot:ack.boot,seq,table:update::table_id(&peers),
                        expires_unix: grant_deadline(at)?,
                    }.sign(&keys.signer).map_err(|_| anyhow::anyhow!("cannot sign peer renewal"))?;
                    if sock.send(&frame).await.is_err(){continue;}
                    *LAST_APPLIED.lock().map_err(|_| anyhow::anyhow!("acknowledgement state unavailable"))? = Some((seq, Instant::now()));
                    // This is also the supervisor's liveness marker. It uses
                    // the existing renewal traffic, even on a quiet server.
                    eprintln!("headscale_mini: hub acknowledged generation {seq}, peers={}",peers.len());
                    next=Instant::now()+Duration::from_secs(15);
                    delay=1;
                    continue;
                }
                *LAST_APPLIED.lock().map_err(|_| anyhow::anyhow!("acknowledgement state unavailable"))? = None;
                if ack.seq>seq {eprintln!("hub sequence ahead of registry, refusing rollback");continue;}
                let entries:Vec<_>=peers.into_iter().map(|peer|Entry{client_endpoint:keys.hints.get(&peer.key).copied(),peer}).collect();
                for frame in update::pages(&keys.signer,keys.hub,ack.boot,seq,grant_deadline(at)?,&entries).map_err(|_|anyhow::anyhow!("invalid signed snapshot"))?{
                    if sock.send(&frame).await.is_err(){break;}
                }
                next=Instant::now()+Duration::from_secs(1);
            }
            Some(request)=jobs.recv()=>{pending.push(request);}
            _=sleep_until(pending.deadline())=>{
                let table=updates.borrow().clone();
                pending.flush(&sock,&keys,boot,&table,now()?).await;
            }
            changed=updates.changed()=>{changed?;next=Instant::now();delay=1;}
            _=sleep_until(next)=>{
                let nonce=state::random()?;
                let hello=Hello{nonce,hub:keys.hub,expires_unix:grant_deadline(now()?)?}.sign(&keys.signer).map_err(|_|anyhow::anyhow!("cannot sign hub solicitation"))?;
                if sock.send(&hello).await.is_ok(){outstanding=Some(nonce);}
                next=Instant::now()+Duration::from_secs(delay);
                delay=(delay*2).min(15);
            }
        }
    }
}

#[cfg(test)]
mod clock_tests {
    use super::*;

    #[test]
    fn skew_never_increases_receiver_grant_limit() -> Result<()> {
        let broker = 10000;
        let expires = grant_deadline(broker)?;
        for hub in broker - CLOCK_MARGIN..=broker + CLOCK_MARGIN {
            assert!(update::fresh(expires, hub).is_ok());
            assert!(expires - hub <= TTL);
            let ack = HubStatus {
                seq: 7,
                nonce: [1; 32],
                boot: [2; 32],
                hub: [3; 32],
                expires_unix: hub + TTL,
            };
            assert!(matches_challenge(&ack, ack.hub, ack.nonce, broker));
            assert!(matches_challenge(&ack, ack.hub, ack.nonce, broker + 14));
            assert!(!matches_challenge(&ack, ack.hub, [4; 32], broker));
            assert!(!matches_challenge(&ack, [4; 32], ack.nonce, broker));
            assert!(!matches_challenge(
                &ack,
                ack.hub,
                ack.nonce,
                ack.expires_unix
            ));
            assert!(!matches_challenge(
                &ack,
                ack.hub,
                ack.nonce,
                hub - CLOCK_MARGIN - 1
            ));
            assert!(!matches_challenge(
                &ack,
                ack.hub,
                ack.nonce,
                hub + CLOCK_MARGIN + 16
            ));
        }
        assert!(update::fresh(expires, broker - CLOCK_MARGIN - 1).is_err());
        assert!(update::fresh(expires, expires).is_err());
        assert!(grant_deadline(u64::MAX).is_err());
        Ok(())
    }
}
