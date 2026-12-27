//! Optional broker-side NIP-59 route recovery shared by Asterinas and Hermit.

use crate::control::Controller;
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeSet, fs, path::Path, sync::Arc, time::Duration};
use tokio::sync::{mpsc, watch};

/// Public identity and ordered relay set used by the active NIP-59 subscriptions.
pub type NostrBinding = ([u8; 32], Vec<String>);

async fn run_relay(
    app: Arc<Controller>,
    keys: reader_nostr::Keys,
    endpoint: String,
    active: mpsc::UnboundedSender<(String, bool)>,
    route_ready: watch::Receiver<bool>,
) -> Result<()> {
    loop {
        let mut relay = match reader_nostr::Relay::connect(&endpoint, keys.public_key()).await {
            Ok(relay) => relay,
            Err(_) => {
                let _ = active.send((endpoint.clone(), false));
                eprintln!("reader: Nostr relay connect failed; retrying");
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };
        if active.send((endpoint.clone(), true)).is_err() {
            return Ok(());
        }
        loop {
            let event = match relay.receive(None).await {
                Ok(event) => event,
                Err(_) => break,
            };
            if !*route_ready.borrow() {
                continue;
            }
            let Ok((author, envelope)) = reader_nostr::open(&keys, &event) else {
                continue;
            };
            let reader_nostr::Envelope::Request { signed } = envelope else {
                continue;
            };
            let Ok((signed, _durable)) = app.recover(&signed).await else {
                continue;
            };
            let Ok(reply) =
                reader_nostr::seal(&keys, author, &reader_nostr::Envelope::Reply { signed })
            else {
                continue;
            };
            if relay.send(reply).await.is_err() {
                break;
            }
        }
        let _ = active.send((endpoint.clone(), false));
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

pub async fn run_with_binding(
    dir: &Path,
    app: Arc<Controller>,
    binding: watch::Sender<Option<NostrBinding>>,
    route_ready: watch::Sender<bool>,
) -> Result<()> {
    let key_path = dir.join("nostr.secret");
    if !key_path.try_exists()? {
        binding.send_replace(None);
        route_ready.send_replace(false);
        return std::future::pending().await;
    }
    let secret = crate::state::read_key(dir, "nostr.secret")?;
    let key_hex = hex::encode(secret);
    let relay_path = dir.join("nostr-relays.json");
    let relay_bytes = fs::read(&relay_path).context("read Nostr relay configuration")?;
    ensure!(
        relay_bytes.len() <= 16 * 1024,
        "Nostr relay configuration too large"
    );
    let relays: Vec<String> = serde_json::from_slice(&relay_bytes)?;
    ensure!(
        (1..=4).contains(&relays.len()),
        "one to four Nostr relays required"
    );
    for (index, endpoint) in relays.iter().enumerate() {
        reader_nostr::validate_endpoint(endpoint).context("invalid Nostr relay configuration")?;
        ensure!(
            !relays[..index].contains(endpoint),
            "duplicate Nostr relay configuration"
        );
    }
    let peer = reader_nostr::Keys::parse(&key_hex)?.public_key().to_bytes();
    let (active_tx, mut active_rx) = mpsc::unbounded_channel();
    let route_ready_rx = route_ready.subscribe();
    for endpoint in &relays {
        let app = app.clone();
        let keys = reader_nostr::Keys::parse(&key_hex)?;
        let endpoint = endpoint.clone();
        let active = active_tx.clone();
        let route_ready = route_ready_rx.clone();
        tokio::spawn(async move {
            let _ = run_relay(app, keys, endpoint, active, route_ready).await;
        });
    }
    drop(active_tx);
    let mut connected = BTreeSet::new();
    while let Some((endpoint, is_active)) = active_rx.recv().await {
        route_ready.send_replace(false);
        if is_active {
            connected.insert(endpoint);
        } else {
            connected.remove(&endpoint);
        }
        let current = relays
            .iter()
            .all(|endpoint| connected.contains(endpoint))
            .then(|| (peer, relays.clone()));
        binding.send_replace(current);
    }
    anyhow::bail!("all Nostr subscriber tasks stopped")
}

pub async fn run(dir: &Path, app: Arc<Controller>) -> Result<()> {
    let (binding, _active) = watch::channel(None);
    let (route_ready, _ready) = watch::channel(false);
    run_with_binding(dir, app, binding, route_ready).await
}
