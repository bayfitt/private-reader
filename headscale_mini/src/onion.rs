//! Incoming v3 onion streams feed the handshake in memory. No local TCP proxy.
use crate::control::Controller;
use anyhow::{Context, Result};
use arti_client::{config::TorClientConfigBuilder, TorClient};
use futures_util::StreamExt;
use safelog::DisplayRedacted;
use std::{path::Path, sync::Arc, time::Duration};
use tokio::sync::Semaphore;
use tor_cell::relaycell::msg::Connected;
use tor_hsservice::{handle_rend_requests, OnionServiceConfig};
use tor_proto::stream::IncomingStreamRequest;

const MAX_RENDEZVOUS_TASKS: usize = 32;

pub fn config(keys: &[String], nickname: Option<&str>) -> Result<OnionServiceConfig> {
    let mut service = OnionServiceConfig::builder();
    service.nickname(nickname.unwrap_or("reader").parse()?);
    let auth = service.restricted_discovery();
    auth.enabled(true);
    for (i, key) in keys.iter().enumerate() {
        auth.static_keys()
            .access()
            .push((format!("device-{i}").parse()?, key.parse()?));
    }
    Ok(service.build()?)
}

pub async fn run(
    dir: &Path,
    app: Arc<Controller>,
    mut keys: tokio::sync::watch::Receiver<Vec<String>>,
) -> Result<()> {
    let settings =
        TorClientConfigBuilder::from_directories(dir.join("arti"), dir.join("cache")).build()?;
    eprintln!("headscale_mini: starting Tor bootstrap");
    // A temporary Internet outage must not bring down peer grants or the VM.
    let mut delay = 2;
    let client = loop {
        match TorClient::create_bootstrapped(settings.clone()).await {
            Ok(c) => break c,
            Err(_) => {
                eprintln!("headscale_mini: Tor bootstrap interrupted, retrying in {delay}s");
                tokio::time::sleep(Duration::from_secs(delay)).await;
                delay = (2 * delay).min(60);
            }
        }
    };
    eprintln!("headscale_mini: Tor bootstrap complete");
    let service = config(&keys.borrow_and_update(), app.config.nickname.as_deref())?;
    let (running, requests) = client
        .launch_onion_service(service)
        .context("starting restricted service")?
        .context("onion disabled")?;
    {
        let address = running
            .onion_address()
            .context("onion service identity unavailable")?;
        let host = dir.join("hostname");
        if host.try_exists()? {
            anyhow::ensure!(
                std::fs::read_to_string(&host)?.trim() == address.display_unredacted().to_string(),
                "stored onion identity mismatch"
            );
        }
        crate::state::atomic_write(
            &dir.join("hostname"),
            address.display_unredacted().to_string().as_bytes(),
        )?;
        crate::raw::checkpoint().context("persisting service identity")?;
        eprintln!("headscale_mini: restricted service launched");
    }
    // A launch alone does not establish that descriptors have been uploaded.
    let mut statuses = running.status_events();
    tokio::spawn(async move {
        let mut last = None;
        while let Some(status) = statuses.next().await {
            let state = status.state();
            if last != Some(state) {
                eprintln!(
                    "headscale_mini: onion status {state:?} reachable={}",
                    state.is_fully_reachable()
                );
                last = Some(state);
            }
        }
    });
    let streams = handle_rend_requests(requests);
    futures_util::pin_mut!(streams);
    let limit = Arc::new(Semaphore::new(MAX_RENDEZVOUS_TASKS));
    let relay_limit = crate::tor_relay::limit();
    loop {
        let request = tokio::select! {
            next = streams.next() => next.context("onion service stopped")?,
            change = keys.changed() => {
                change.context("management task stopped")?;
                let next = config(&keys.borrow_and_update(), app.config.nickname.as_deref())?;
                running.reconfigure(next, arti_client::config::Reconfigure::AllOrNothing)?;
                eprintln!("headscale_mini: authorized keys updated, descriptor publication scheduled");
                continue;
            }
        };
        let port = match request.request() {
            IncomingStreamRequest::Begin(begin) if begin.port().get() == 80 => 80,
            IncomingStreamRequest::Begin(begin) if begin.port().get() == 51820 => 51820,
            _ => 0,
        };
        if port == 0 {
            let _ = request.shutdown_circuit();
            continue;
        }
        let semaphore = if port == 80 {
            limit.clone()
        } else {
            relay_limit.clone()
        };
        let Ok(slot) = semaphore.try_acquire_owned() else {
            continue;
        };
        let control = app.clone();
        // Acquire before spawning and hold the permit until the bounded stream
        // handler exits, so accepted requests cannot create an unbounded task set.
        tokio::spawn(async move {
            let _slot = slot;
            let _ = tokio::time::timeout(
                Duration::from_secs(if port == 51820 {
                    30 * 60
                } else if cfg!(feature = "ts2021") {
                    90
                } else {
                    5
                }),
                async {
                    if let Ok(io) = request.accept(Connected::new_empty()).await {
                        if port == 80 {
                            let _ = control.serve(io).await;
                        } else {
                            let _ = crate::tor_relay::serve(control, io).await;
                        }
                    }
                },
            )
            .await;
        });
    }
}
