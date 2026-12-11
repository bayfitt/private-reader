use crate::limits::{Limiter, Rate};
use anyhow::{ensure, Context, Result};
use iroh::{Endpoint, EndpointAddr, EndpointId, TransportAddr};
use nostr::prelude::{Event, Keys, PublicKey};
use reader_shared::rendezvous::{
    normalize_relays, unwrap, wrap, Descriptor, Message, RelaySession, DEFAULT_RELAYS,
    MAX_AGE_SECONDS,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

pub type Allowlist = Arc<RwLock<HashMap<EndpointId, Descriptor>>>;

const MAX_RECENT_REQUESTS: usize = 4096;
const REPLAY_WINDOW: Duration = Duration::from_secs(MAX_AGE_SECONDS + 60);

fn config_lines(config: &str) -> impl Iterator<Item = (usize, &str)> {
    config.lines().enumerate().filter_map(|(index, line)| {
        let line = line.split('#').next().unwrap_or_default().trim();
        (!line.is_empty()).then_some((index + 1, line))
    })
}

pub fn load_allowlist(path: &Path) -> Result<Allowlist> {
    let config =
        std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    Ok(Arc::new(RwLock::new(parse_allowlist(&config)?)))
}

pub fn parse_allowlist(config: &str) -> Result<HashMap<EndpointId, Descriptor>> {
    let mut allowed = HashMap::new();
    let mut signing_keys = HashSet::new();
    for (index, line) in config_lines(config) {
        let descriptor: Descriptor = line
            .parse()
            .with_context(|| format!("invalid Iroh and Nostr pair on allowlist line {index}"))?;
        ensure!(
            signing_keys.insert(descriptor.nostr),
            "duplicate Nostr identity on allowlist line {index}"
        );
        ensure!(
            allowed.insert(descriptor.iroh, descriptor).is_none(),
            "duplicate Iroh identity on allowlist line {index}"
        );
    }
    Ok(allowed)
}

pub fn load_relays(key_path: &Path) -> Result<Vec<String>> {
    let path = key_path.with_file_name("nostr-relays");
    let relays: Vec<String> = match std::fs::read_to_string(&path) {
        Ok(contents) => config_lines(&contents)
            .map(|(_, url)| url.to_owned())
            .collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            DEFAULT_RELAYS.iter().map(|url| (*url).to_owned()).collect()
        }
        Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
    };
    normalize_relays(relays.iter().map(String::as_str)).context("invalid server Nostr relay list")
}

struct DiscoveryRequests {
    seen: HashMap<(PublicKey, [u8; 32]), Instant>,
    replies: Limiter<PublicKey>,
}

struct Rendezvous {
    endpoint: Endpoint,
    keys: Keys,
    approval: Option<Allowlist>,
    can_enroll: bool,
    requests: Mutex<DiscoveryRequests>,
}

impl Rendezvous {
    fn handle_request(&self, event: &Event) -> Result<Option<Event>> {
        let Ok((
            sender,
            Message::Request {
                nonce,
                client,
                server,
            },
        )) = unwrap(&self.keys, event)
        else {
            return Ok(None);
        };
        if server != self.endpoint.id() {
            return Ok(None);
        }
        let address = match &self.approval {
            None => self.endpoint.addr(),
            Some(approval) => {
                let allowed = approval
                    .read()
                    .map_err(|_| anyhow::anyhow!("reader allowlist unavailable"))?;
                match allowed.get(&client) {
                    Some(peer) if peer.nostr == sender => self.endpoint.addr(),
                    None if self.can_enroll => {
                        // First-time clients can reach attestation through the relay.
                        let current = self.endpoint.addr();
                        EndpointAddr::from_parts(
                            current.id,
                            current.relay_urls().cloned().map(TransportAddr::Relay),
                        )
                    }
                    _ => return Ok(None),
                }
            }
        };
        if address.is_empty() || !self.permit_reply(sender, nonce) {
            return Ok(None);
        }
        let message = Message::Reply {
            nonce,
            client,
            server: address,
        };
        let reply = wrap(&self.keys, sender, &message)?;
        println!("Reader discovery nostr_key={}", sender.to_hex());
        Ok(Some(reply))
    }

    fn permit_reply(&self, sender: PublicKey, nonce: [u8; 32]) -> bool {
        let Ok(mut requests) = self.requests.lock() else {
            return false;
        };
        let now = Instant::now();
        let key = (sender, nonce);
        if requests.seen.get(&key).is_some_and(|expiry| *expiry > now) {
            return false;
        }
        if requests.seen.len() >= MAX_RECENT_REQUESTS {
            requests.seen.retain(|_, expiry| *expiry > now);
            if requests.seen.len() >= MAX_RECENT_REQUESTS {
                return false;
            }
        }
        if !requests.replies.take(sender, None, now) {
            return false;
        }
        requests.seen.insert(key, now + REPLAY_WINDOW);
        true
    }

    async fn listen(&self, url: &str, origin: &str) -> Result<()> {
        let mut session = timeout(
            Duration::from_secs(10),
            RelaySession::connect(url, self.keys.public_key()),
        )
        .await??;
        println!("Nostr rendezvous subscription active on {origin}");
        loop {
            let event = session.receive().await?;
            if let Some(reply) = self.handle_request(&event)? {
                timeout(Duration::from_secs(8), session.send(&reply)).await??;
            }
        }
    }
}

pub fn start(
    endpoint: Endpoint,
    keys: Keys,
    approval: Option<Allowlist>,
    relays: Vec<String>,
    can_enroll: bool,
) -> JoinSet<()> {
    let rendezvous = Arc::new(Rendezvous {
        endpoint,
        keys,
        approval,
        can_enroll,
        requests: Mutex::new(DiscoveryRequests {
            seen: HashMap::new(),
            replies: Limiter::new(Rate::per_minute(120, 30), Rate::per_minute(12, 6), None),
        }),
    });
    let mut workers = JoinSet::new();
    for url in relays {
        let rendezvous = rendezvous.clone();
        let origin = url::Url::parse(&url)
            .map(|url| url.origin().ascii_serialization())
            .unwrap_or_else(|_| "configured relay".into());
        workers.spawn(async move {
            let mut backoff = Duration::from_secs(1);
            loop {
                let started = Instant::now();
                if let Err(error) = rendezvous.listen(&url, &origin).await {
                    eprintln!("Nostr rendezvous relay {origin} disconnected: {error:#}");
                }
                if started.elapsed() >= Duration::from_secs(30) {
                    backoff = Duration::from_secs(1);
                }
                sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        });
    }
    workers
}
