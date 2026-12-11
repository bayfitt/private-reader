//! NIP-59 ephemeral request and reply exchange. The relay only forwards encrypted wraps.

use anyhow::{bail, ensure, Context, Result};
use futures_util::{stream::FuturesUnordered, SinkExt, StreamExt};
use iroh::{EndpointAddr, EndpointId, SecretKey};
use nostr::{
    nips::{nip44, nip59::GiftWrapSealBuilder},
    prelude::{
        ClientMessage, Event, EventBuilder, Filter, FinalizeEvent, FinalizeUnsignedEvent, Keys,
        Kind, PublicKey, RelayMessage, SubscriptionId, Tag, Timestamp, UnsignedEvent,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::str::FromStr;
use std::time::Duration;
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{protocol::WebSocketConfig, Message as Frame},
    MaybeTlsStream, WebSocketStream,
};
use url::{Host, Url};

pub const DEFAULT_RELAYS: &[&str] = &[
    "wss://nos.lol",
    "wss://relay.primal.net",
    "wss://relay.snort.social",
    "wss://relay.nostrcheck.me",
    "wss://relay.ditto.pub",
];
pub const MAX_RELAYS: usize = 8;
pub const MAX_AGE_SECONDS: u64 = 120;
const CLOCK_SKEW_SECONDS: u64 = 15;
// Keep the outer live event within the freshness windows enforced by relays.
// The encrypted seal retains NIP-59's longer timestamp randomization.
const WRAP_JITTER_SECONDS: u64 = 11;
const GIFT_KIND: Kind = Kind::from_u16(21059);
const RUMOR_KIND: Kind = Kind::from_u16(21060);
const MAX_FRAME: usize = 32 * 1024;
const MAX_RUMOR: usize = 8 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(7);
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(12);
const REQUEST_RETRY: Duration = Duration::from_secs(4);
const SEND_TIMEOUT: Duration = Duration::from_secs(4);
const RELAY_IDLE: Duration = Duration::from_secs(45);
const RELAY_PING_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Descriptor {
    pub iroh: EndpointId,
    pub nostr: PublicKey,
}

impl fmt::Display for Descriptor {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(output, "{} {}", self.iroh, self.nostr.to_hex())
    }
}

impl FromStr for Descriptor {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        let mut keys = value.split_whitespace();
        let iroh = keys.next().context("missing Iroh EndpointId")?;
        let nostr = keys.next().context("missing Nostr public key")?;
        ensure!(
            keys.next().is_none(),
            "expected an Iroh and a Nostr public key"
        );
        ensure!(
            [iroh, nostr]
                .iter()
                .all(|key| key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit())),
            "both public keys must be 64 hexadecimal characters"
        );
        Ok(Self {
            iroh: crate::server_id(iroh)?,
            nostr: PublicKey::from_hex(nostr)?,
        })
    }
}

/// Keep the same Nostr identity across restarts without using the Ed25519 seed as a secp256k1 key.
pub fn keys(secret: &SecretKey) -> Result<Keys> {
    for counter in 0u32..32 {
        let mut hash = Sha256::new();
        hash.update(b"iroh-uki appliance Nostr key v1\0");
        hash.update(secret.to_bytes());
        hash.update(counter.to_be_bytes());
        if let Ok(key) = nostr::key::SecretKey::from_slice(&hash.finalize()) {
            return Ok(Keys::new(key));
        }
    }
    bail!("could not derive the Nostr identity")
}

pub fn descriptor(secret: &SecretKey) -> Result<Descriptor> {
    Ok(Descriptor {
        iroh: secret.public(),
        nostr: keys(secret)?.public_key(),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub enum Message {
    Request {
        nonce: [u8; 32],
        client: EndpointId,
        server: EndpointId,
    },
    Reply {
        nonce: [u8; 32],
        client: EndpointId,
        server: EndpointAddr,
    },
}

pub fn wrap(sender: &Keys, recipient: PublicKey, payload: &Message) -> Result<Event> {
    let content = serde_json::to_string(payload)?;
    ensure!(content.len() <= MAX_RUMOR, "rendezvous message too large");
    let rumor = EventBuilder::new(RUMOR_KIND, content).finalize_unsigned(sender.public_key());
    let seal = GiftWrapSealBuilder::new(rumor, recipient).finalize(sender)?;

    // The library's gift wrap builder uses stored Kind 1059. Use its NIP-44 and
    // event builder for the same envelope with the ephemeral Kind 21059.
    let ephemeral = Keys::generate();
    let encrypted = nip44::encrypt(
        ephemeral.secret_key(),
        &recipient,
        seal.as_json(),
        nip44::Version::V2,
    )?;
    let created = Timestamp::now()
        .as_secs()
        .saturating_sub(rand::random_range(0..WRAP_JITTER_SECONDS));
    Ok(EventBuilder::new(GIFT_KIND, encrypted)
        .tags([Tag::public_key(recipient)])
        .custom_created_at(Timestamp::from_secs(created))
        .finalize(&ephemeral)?)
}

fn addressed_to(event: &Event, recipient: PublicKey) -> bool {
    let hex = recipient.to_hex();
    event.kind == GIFT_KIND
        && event
            .tags
            .iter()
            .any(|tag| matches!(tag.as_slice(), [name, key, ..] if name == "p" && key == &hex))
}

pub fn unwrap(recipient: &Keys, event: &Event) -> Result<(PublicKey, Message)> {
    ensure!(
        addressed_to(event, recipient.public_key()),
        "unexpected ephemeral gift wrap"
    );
    ensure!(
        event.content.len() <= MAX_FRAME,
        "rendezvous gift wrap too large"
    );
    event.verify()?;

    let seal = nip44::decrypt(recipient.secret_key(), &event.pubkey, &event.content)?;
    let seal = Event::from_json(seal)?;
    ensure!(
        seal.kind == Kind::Seal && seal.tags.is_empty(),
        "invalid NIP-59 seal"
    );
    seal.verify()?;

    let rumor = nip44::decrypt(recipient.secret_key(), &seal.pubkey, &seal.content)?;
    let json: serde_json::Value = serde_json::from_str(&rumor)?;
    ensure!(
        json.get("sig").is_none(),
        "a rendezvous rumor must be unsigned"
    );
    let rumor = UnsignedEvent::from_json(rumor)?;
    ensure!(
        rumor.kind == RUMOR_KIND && rumor.id.is_some(),
        "unexpected rendezvous rumor"
    );
    rumor.verify_id()?;
    ensure!(
        rumor.pubkey == seal.pubkey,
        "rumor author does not match the seal"
    );

    let now = Timestamp::now().as_secs();
    let created = rumor.created_at.as_secs();
    ensure!(
        created >= now.saturating_sub(MAX_AGE_SECONDS)
            && created <= now.saturating_add(CLOCK_SKEW_SECONDS),
        "rendezvous rumor timestamp is outside the freshness window"
    );
    ensure!(
        rumor.content.len() <= MAX_RUMOR,
        "rendezvous message too large"
    );
    Ok((seal.pubkey, serde_json::from_str(&rumor.content)?))
}

pub fn normalize_relay(uri: &str) -> Result<String> {
    ensure!(
        uri.len() <= 256 && !uri.chars().any(|c| c.is_whitespace() || c.is_control()),
        "enter a Nostr relay URL without spaces"
    );
    let relay = Url::parse(uri).context("enter a valid Nostr relay URL")?;
    ensure!(
        relay.has_host()
            && relay.username().is_empty()
            && relay.password().is_none()
            && relay.query().is_none()
            && relay.fragment().is_none(),
        "a Nostr relay needs a host and cannot contain credentials, a query, or a fragment"
    );
    let local_test = match relay.host() {
        Some(Host::Domain("localhost")) => true,
        Some(Host::Ipv4(ip)) => ip.is_loopback() || ip == std::net::Ipv4Addr::new(10, 0, 2, 2),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    ensure!(
        relay.scheme() == "wss" || (relay.scheme() == "ws" && local_test),
        "use wss for remote relays; ws is reserved for loopback and local QEMU testing"
    );
    let root = relay.path() == "/";
    let mut address = relay.to_string();
    if root {
        address.pop();
    }
    Ok(address)
}

pub fn normalize_relays<'a>(relays: impl IntoIterator<Item = &'a str>) -> Result<Vec<String>> {
    let mut normalized = Vec::new();
    for relay in relays {
        ensure!(
            normalized.len() < MAX_RELAYS,
            "use at most {MAX_RELAYS} Nostr relays"
        );
        let relay = normalize_relay(relay)?;
        ensure!(
            !normalized.contains(&relay),
            "that Nostr relay is already in the list"
        );
        normalized.push(relay);
    }
    ensure!(!normalized.is_empty(), "keep at least one Nostr relay");
    Ok(normalized)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelayStatus {
    Idle,
    Connecting,
    Waiting,
    Replied,
    Rejected,
    Unavailable,
    TimedOut,
    Skipped,
}

impl RelayStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Connecting => "Connecting…",
            Self::Waiting => "Connected · Waiting for server",
            Self::Replied => "Server verified",
            Self::Rejected => "Relay rejected discovery",
            Self::Unavailable => "Unavailable",
            Self::TimedOut => "Timed out",
            Self::Skipped => "Stopped after discovery",
        }
    }
}

#[derive(Debug)]
struct RelayRejected;

impl fmt::Display for RelayRejected {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str("Nostr relay rejected discovery")
    }
}

impl std::error::Error for RelayRejected {}

pub struct RelaySession {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    recipient: PublicKey,
    subscription: SubscriptionId,
}

impl RelaySession {
    pub async fn connect(url: &str, recipient: PublicKey) -> Result<Self> {
        let url = normalize_relay(url)?;
        timeout(HANDSHAKE_TIMEOUT, async {
            let config = WebSocketConfig::default()
                .max_message_size(Some(MAX_FRAME))
                .max_frame_size(Some(MAX_FRAME));
            let (socket, _) = connect_async_with_config(url, Some(config), false).await?;
            let mut session = Self {
                socket,
                recipient,
                subscription: SubscriptionId::generate(),
            };
            let filter = Filter::new().kind(GIFT_KIND).pubkey(recipient);
            let request = ClientMessage::req(session.subscription.clone(), filter);
            session
                .socket
                .send(Frame::Text(request.as_json().into()))
                .await?;
            loop {
                match session.next().await? {
                    RelayMessage::EndOfStoredEvents(id) if id.as_ref() == &session.subscription => {
                        return Ok(session)
                    }
                    RelayMessage::Closed {
                        subscription_id, ..
                    } if subscription_id.as_ref() == &session.subscription => {
                        return Err(RelayRejected.into());
                    }
                    _ => (),
                }
            }
        })
        .await
        .context("Nostr relay subscription timed out")?
    }

    async fn next(&mut self) -> Result<RelayMessage<'static>> {
        loop {
            let frame = match timeout(RELAY_IDLE, self.socket.next()).await {
                Ok(frame) => frame,
                Err(_) => {
                    timeout(
                        SEND_TIMEOUT,
                        self.socket.send(Frame::Ping(Vec::new().into())),
                    )
                    .await
                    .context("Nostr relay ping timed out")??;
                    timeout(RELAY_PING_TIMEOUT, self.socket.next())
                        .await
                        .context("Nostr relay stopped responding")?
                }
            };
            let Some(frame) = frame else { break };
            match frame? {
                Frame::Text(text) => {
                    if let Ok(message) = RelayMessage::from_json(text.as_str()) {
                        return Ok(message);
                    }
                }
                Frame::Ping(_) => self.socket.flush().await?,
                Frame::Close(_) => break,
                _ => (),
            }
        }
        bail!("Nostr relay closed its connection")
    }

    pub async fn send(&mut self, event: &Event) -> Result<()> {
        let frame = ClientMessage::event(event.clone()).as_json();
        ensure!(frame.len() <= MAX_FRAME, "rendezvous gift wrap too large");
        timeout(SEND_TIMEOUT, self.socket.send(Frame::Text(frame.into())))
            .await
            .context("Nostr relay publication timed out")??;
        Ok(())
    }

    pub async fn receive(&mut self) -> Result<Event> {
        loop {
            match self.next().await? {
                RelayMessage::Event {
                    subscription_id,
                    event,
                } if subscription_id.as_ref() == &self.subscription
                    && addressed_to(&event, self.recipient) =>
                {
                    return Ok(event.into_owned());
                }
                RelayMessage::Closed {
                    subscription_id, ..
                } if subscription_id.as_ref() == &self.subscription => {
                    return Err(RelayRejected.into());
                }
                RelayMessage::Ok { status: false, .. } => {
                    return Err(RelayRejected.into());
                }
                _ => (),
            }
        }
    }
}

/// Only the signed, fresh reply from the pinned server bearing this relay's nonce can supply an address.
pub async fn lookup(
    sender: &Keys,
    client: EndpointId,
    pinned: Descriptor,
    relays: &[String],
    update: impl Fn(&str, RelayStatus),
) -> Result<EndpointAddr> {
    let update = &update;
    let mut requests = FuturesUnordered::new();
    for relay in relays {
        update(relay, RelayStatus::Connecting);
        requests.push(async move {
            let outcome = timeout(LOOKUP_TIMEOUT, async {
                let mut session = RelaySession::connect(relay, sender.public_key()).await?;
                update(relay, RelayStatus::Waiting);
                let nonces: [[u8; 32]; 2] = rand::random();
                let request = Message::Request {
                    nonce: nonces[0],
                    client,
                    server: pinned.iroh,
                };
                session.send(&wrap(sender, pinned.nostr, &request)?).await?;
                let retry = tokio::time::sleep(REQUEST_RETRY);
                tokio::pin!(retry);
                let mut sent = 1;
                loop {
                    let event = tokio::select! {
                        event = session.receive() => event?,
                        _ = &mut retry, if sent == 1 => {
                            let request = Message::Request { nonce: nonces[1], client, server: pinned.iroh };
                            session.send(&wrap(sender, pinned.nostr, &request)?).await?;
                            sent += 1;
                            continue;
                        }
                    };
                    if let Ok((
                        author,
                        Message::Reply {
                            nonce: reply_nonce,
                            client: receiver,
                            server,
                        },
                    )) = unwrap(sender, &event)
                    {
                        if author == pinned.nostr
                            && nonces[..sent].contains(&reply_nonce)
                            && receiver == client
                            && server.id == pinned.iroh
                            && !server.is_empty()
                            && server.addrs.len() <= 32
                        {
                            return Ok::<_, anyhow::Error>(server);
                        }
                    }
                }
            })
            .await;
            let status = match &outcome {
                Ok(Ok(_)) => RelayStatus::Replied,
                Ok(Err(error)) if error.is::<RelayRejected>() => RelayStatus::Rejected,
                Ok(Err(error)) if error.is::<tokio::time::error::Elapsed>() => {
                    RelayStatus::TimedOut
                }
                Ok(Err(_)) => RelayStatus::Unavailable,
                Err(_) => RelayStatus::TimedOut,
            };
            update(relay, status);
            outcome
        });
    }
    let mut failure = None;
    while let Some(result) = requests.next().await {
        match result {
            Ok(Ok(address)) => return Ok(address),
            Ok(Err(error)) => failure = Some(error),
            Err(error) => failure = Some(anyhow::Error::new(error)),
        }
    }
    Err(failure
        .context("no configured relay")?
        .context("no Nostr relay supplied a verified endpoint reply"))
}
