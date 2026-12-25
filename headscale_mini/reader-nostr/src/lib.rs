// SPDX-License-Identifier: 0BSD
//! Reader route recovery using Castcorder's NIP-59 message and WebSocket stack.
//! Only signed recovery frames travel here. WireGuard authenticates the route.

use anyhow::{Context, Result, bail, ensure};
use control_proto::{
    Key, Message,
    entitlement::{ControlDenied, PathGrant, PathRecoveryRequest, RecoveryUnavailable},
    routes::MAX_NOSTR_RELAYS,
};
use futures_util::{SinkExt, StreamExt, stream::FuturesUnordered};
pub use nostr::prelude::{Keys, PublicKey};
use nostr::{
    nips::nip59::{GiftWrapBuilder, UnwrappedGift},
    prelude::{
        ClientMessage, Event, EventBuilder, EventId, Filter, FinalizeEvent, FinalizeUnsignedEvent,
        Kind, RelayMessage, SubscriptionId, Timestamp,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message as Frame, protocol::WebSocketConfig},
};

const RUMOR_KIND: Kind = Kind::from_u16(21060);
const MAX_EVENT: usize = 32 * 1024;
const MAX_ENVELOPE: usize = 8 * 1024;
const MAX_PENDING_EVENTS: usize = 8;
const MAX_AGE: u64 = 120;
const CLOCK_SKEW: u64 = 15;

#[derive(Deserialize, Serialize)]
pub enum Envelope {
    Request { signed: Vec<u8> },
    Reply { signed: Vec<u8> },
}

pub enum Recovery {
    Grant {
        signed: Vec<u8>,
        request: PathRecoveryRequest,
        paths: control_proto::punch::Paths,
    },
    Denied,
}

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn addressed_to(event: &Event, recipient: PublicKey) -> bool {
    let expected = recipient.to_hex();
    event.kind == Kind::GiftWrap
        && event.tags.iter().any(|tag| {
            let parts = tag.as_slice();
            parts.first().is_some_and(|kind| kind == "p") && parts.get(1) == Some(&expected)
        })
}

pub fn seal(keys: &Keys, recipient: PublicKey, envelope: &Envelope) -> Result<Event> {
    let content = serde_json::to_string(envelope)?;
    ensure!(
        content.len() <= MAX_ENVELOPE,
        "Nostr recovery envelope too large"
    );
    let rumor = EventBuilder::new(RUMOR_KIND, content)
        .custom_created_at(Timestamp::now())
        .finalize_unsigned(keys.public_key());
    Ok(GiftWrapBuilder::new(recipient, rumor).finalize(keys)?)
}

pub fn open(keys: &Keys, event: &Event) -> Result<(PublicKey, Envelope)> {
    ensure!(
        addressed_to(event, keys.public_key()),
        "unexpected Nostr recipient"
    );
    event.verify()?;
    let gift = UnwrappedGift::from_gift_wrap(keys, event)?;
    let created = gift.rumor.created_at.as_secs();
    let now = now()?;
    ensure!(
        gift.rumor.kind == RUMOR_KIND
            && created.saturating_add(MAX_AGE) >= now
            && created <= now.saturating_add(CLOCK_SKEW)
            && gift.rumor.content.len() <= MAX_ENVELOPE,
        "invalid Nostr recovery rumor"
    );
    Ok((gift.sender, serde_json::from_str(&gift.rumor.content)?))
}

pub struct Relay {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    recipient: PublicKey,
    subscription: SubscriptionId,
    pending: VecDeque<Event>,
}

fn queue_pending(pending: &mut VecDeque<Event>, event: Event) {
    if pending.len() == MAX_PENDING_EVENTS {
        // Stored requests can expire while a relay is replaying its history.
        // Keep the newest bounded window so a stale backlog cannot starve it.
        pending.pop_front();
    }
    pending.push_back(event);
}

fn parse_endpoint(endpoint: &str) -> Result<url::Url> {
    let url = url::Url::parse(endpoint)?;
    #[cfg(any(test, feature = "lab"))]
    let local = url.scheme() == "ws"
        && matches!(url.host_str(), Some("127.0.0.1" | "::1" | "localhost"))
        && url.port().is_some();
    #[cfg(not(any(test, feature = "lab")))]
    let local = false;
    ensure!(
        (url.scheme() == "wss" || local)
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "invalid Nostr relay URL"
    );
    Ok(url)
}

/// Validate configured relay URLs before starting background retry loops.
pub fn validate_endpoint(endpoint: &str) -> Result<()> {
    parse_endpoint(endpoint).map(|_| ())
}

impl Relay {
    pub async fn connect(endpoint: &str, recipient: PublicKey) -> Result<Self> {
        let url = parse_endpoint(endpoint)?;
        timeout(Duration::from_millis(2500), async {
            let config = WebSocketConfig::default()
                .read_buffer_size(4 * 1024)
                .write_buffer_size(4 * 1024)
                .max_message_size(Some(MAX_EVENT))
                .max_frame_size(Some(MAX_EVENT));
            let (socket, _) = connect_async_with_config(url.as_str(), Some(config), false).await?;
            let mut relay = Self {
                socket,
                recipient,
                subscription: SubscriptionId::generate(),
                pending: VecDeque::with_capacity(MAX_PENDING_EVENTS),
            };
            let filter = Filter::new().kind(Kind::GiftWrap).pubkey(recipient);
            let request = ClientMessage::req(relay.subscription.clone(), filter);
            relay
                .socket
                .send(Frame::Text(request.as_json().into()))
                .await?;
            loop {
                match relay.next().await? {
                    RelayMessage::EndOfStoredEvents(id) if id.as_ref() == &relay.subscription => {
                        return Ok(relay);
                    }
                    RelayMessage::Event {
                        subscription_id,
                        event,
                    } if subscription_id.as_ref() == &relay.subscription
                        && addressed_to(&event, recipient) =>
                    {
                        queue_pending(&mut relay.pending, event.into_owned());
                    }
                    RelayMessage::Closed {
                        subscription_id, ..
                    } if subscription_id.as_ref() == &relay.subscription => {
                        bail!("Nostr relay rejected the recovery subscription");
                    }
                    _ => {}
                }
            }
        })
        .await
        .context("Nostr recovery subscription timed out")?
    }

    async fn next(&mut self) -> Result<RelayMessage<'static>> {
        while let Some(frame) = self.socket.next().await {
            match frame? {
                Frame::Text(text) => {
                    if let Ok(message) = RelayMessage::from_json(text.as_str()) {
                        return Ok(message);
                    }
                }
                Frame::Ping(_) => self.socket.flush().await?,
                Frame::Close(_) => break,
                _ => {}
            }
        }
        bail!("Nostr recovery WebSocket closed")
    }

    pub async fn send(&mut self, event: Event) -> Result<EventId> {
        let id = event.id;
        let frame = ClientMessage::event(event).as_json();
        ensure!(frame.len() <= MAX_EVENT, "Nostr recovery event too large");
        timeout(
            Duration::from_secs(2),
            self.socket.send(Frame::Text(frame.into())),
        )
        .await
        .context("Nostr recovery publish timed out")??;
        Ok(id)
    }

    pub async fn receive(&mut self, sent: Option<EventId>) -> Result<Event> {
        if let Some(event) = self.pending.pop_front() {
            return Ok(event);
        }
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
                    bail!("Nostr relay closed the recovery subscription");
                }
                RelayMessage::Ok {
                    event_id,
                    status: false,
                    ..
                } if sent == Some(event_id) => {
                    bail!("Nostr relay rejected the recovery event");
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nip59_gift_wrap_round_trips_only_to_the_intended_reader() {
        let sender = Keys::generate();
        let recipient = Keys::generate();
        let event = seal(
            &sender,
            recipient.public_key(),
            &Envelope::Request {
                signed: vec![1, 2, 3, 4],
            },
        )
        .unwrap();

        let (author, envelope) = open(&recipient, &event).unwrap();
        assert_eq!(author, sender.public_key());
        assert!(matches!(envelope, Envelope::Request { signed } if signed == [1, 2, 3, 4]));

        let other_reader = Keys::generate();
        assert!(open(&other_reader, &event).is_err());
    }

    #[test]
    fn nip59_open_rejects_modified_signed_event() {
        let sender = Keys::generate();
        let recipient = Keys::generate();
        let mut event = seal(
            &sender,
            recipient.public_key(),
            &Envelope::Reply { signed: vec![9] },
        )
        .unwrap();
        event.content.push('x');
        assert!(open(&recipient, &event).is_err());
    }

    #[test]
    fn oversized_recovery_envelope_is_rejected_before_publish() {
        let sender = Keys::generate();
        let recipient = Keys::generate();
        let error = seal(
            &sender,
            recipient.public_key(),
            &Envelope::Request {
                signed: vec![0; MAX_ENVELOPE],
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("too large"));
    }

    #[test]
    fn subscription_backlog_keeps_only_the_newest_bounded_events() {
        let sender = Keys::generate();
        let recipient = Keys::generate();
        let events: Vec<_> = (0..=MAX_PENDING_EVENTS)
            .map(|index| {
                seal(
                    &sender,
                    recipient.public_key(),
                    &Envelope::Request {
                        signed: vec![index as u8],
                    },
                )
                .unwrap()
            })
            .collect();
        let expected_first = events[1].id;
        let mut pending = VecDeque::with_capacity(MAX_PENDING_EVENTS);
        for event in events {
            queue_pending(&mut pending, event);
        }
        assert_eq!(pending.len(), MAX_PENDING_EVENTS);
        assert_eq!(pending.front().unwrap().id, expected_first);
    }

    #[test]
    fn relay_endpoint_policy_rejects_credentials_queries_and_plaintext_remote_relays() {
        assert!(validate_endpoint("wss://relay.example/reader").is_ok());
        assert!(validate_endpoint("wss://user:secret@relay.example").is_err());
        assert!(validate_endpoint("wss://relay.example/?token=secret").is_err());
        assert!(validate_endpoint("ws://relay.example").is_err());
        assert!(validate_endpoint("ws://localhost:8080").is_ok());
    }
}

/// The caller supplies an independently signed request and nonce per relay.
/// The signed reply must match the exact request in addition to the Nostr pin.
pub async fn recover(
    relays: &[String],
    broker_nostr: Key,
    broker_signer: &Key,
    signed_requests: Vec<Vec<u8>>,
) -> Result<Recovery> {
    ensure!(
        (1..=MAX_NOSTR_RELAYS).contains(&relays.len()) && relays.len() == signed_requests.len(),
        "invalid Nostr recovery fanout"
    );
    let broker = PublicKey::from_slice(&broker_nostr)?;
    let keys = Keys::generate();
    let now = now()?;
    let mut pending = FuturesUnordered::new();
    for (relay, signed) in relays.iter().zip(signed_requests) {
        let request = PathRecoveryRequest::parse(&signed)
            .map_err(|_| anyhow::anyhow!("invalid signed Reader recovery request"))?;
        request
            .check(now)
            .map_err(|_| anyhow::anyhow!("stale Reader recovery request"))?;
        pending.push(exchange(
            relay,
            &keys,
            broker,
            broker_signer,
            request,
            signed,
        ));
    }
    while let Some(reply) = pending.next().await {
        if let Ok(recovery) = reply {
            return Ok(recovery);
        }
    }
    bail!("no verified Nostr recovery reply")
}

async fn exchange(
    relay: &str,
    keys: &Keys,
    broker: PublicKey,
    broker_signer: &Key,
    request: PathRecoveryRequest,
    signed: Vec<u8>,
) -> Result<Recovery> {
    let mut relay = Relay::connect(relay, keys.public_key()).await?;
    let sent = relay
        .send(seal(keys, broker, &Envelope::Request { signed })?)
        .await?;
    loop {
        let event = relay.receive(Some(sent)).await?;
        if let Ok((author, Envelope::Reply { signed })) = open(keys, &event) {
            if author != broker {
                continue;
            }
            if let Ok(grant) = PathGrant::verify(&signed, broker_signer) {
                if grant.check(&request, now()?).is_ok() {
                    return Ok(Recovery::Grant {
                        signed,
                        request,
                        paths: grant.paths,
                    });
                }
            }
            if let Ok(denied) = ControlDenied::verify(&signed, broker_signer) {
                if denied.machine == request.machine
                    && denied.node == request.node
                    && denied.hub == request.hub
                    && denied.nonce == request.nonce
                {
                    return Ok(Recovery::Denied);
                }
            }
            if let Ok(unavailable) = RecoveryUnavailable::verify(&signed, broker_signer) {
                if unavailable.machine == request.machine
                    && unavailable.node == request.node
                    && unavailable.hub == request.hub
                    && unavailable.nonce == request.nonce
                {
                    bail!("broker could not confirm a Nostr-proposed path");
                }
            }
        }
    }
}
