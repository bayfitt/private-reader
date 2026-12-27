use super::*;
use control_proto::routes::RouteConfig;
use std::fs;

#[test]
fn session_setup_phases_share_the_remaining_budget() {
    assert_eq!(
        phase_budget(Duration::from_secs(120), Duration::from_secs(85)),
        Duration::from_secs(85)
    );
    assert_eq!(
        phase_budget(Duration::from_secs(35), Duration::from_secs(120)),
        Duration::from_secs(35)
    );
    assert_eq!(
        phase_budget(Duration::ZERO, Duration::from_secs(120)),
        Duration::ZERO
    );
}

struct TestDir(PathBuf);
impl TestDir {
    fn new() -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("reader-{}", hex::encode(random()?)));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(Self(dir))
    }
}
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn profile(hub: Key) -> Bootstrap {
    Bootstrap {
        epoch: 1,
        expires: now().unwrap() + 3600,
        hub,
        primary: Site {
            onion_id: public(&[3; 32]),
            lease_key: public(&[4; 32]),
        },
        standby: Some(Site {
            onion_id: public(&[5; 32]),
            lease_key: public(&[6; 32]),
        }),
    }
}
fn respond(req: &[u8], seed: &Key) -> Vec<u8> {
    respond_at(req, seed, "127.0.0.1:51820".parse().unwrap())
}
fn respond_at(req: &[u8], seed: &Key, endpoint: SocketAddr) -> Vec<u8> {
    let (offer, _) = reader_kem::VerifiedOffer::parse_with_paths(req, now().unwrap()).unwrap();
    let r = offer.request();
    let t = now().unwrap();
    offer
        .respond(
            control_proto::EndpointLease {
                machine: r.machine,
                node: r.node,
                hub: r.hub,
                nonce: r.nonce,
                assigned: [100, 64, 0, 2],
                endpoint,
                issued: t,
                expires: t + 3600,
            },
            seed,
            &[7; 32],
        )
        .unwrap()
}
#[test]
fn profile_rotation_rejects_wrong_site_downgrade_and_identity_change() -> Result<()> {
    let dir = TestDir::new()?;
    let seed = random()?;
    let hub = x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES);
    let mut reader = Reader::open(&dir.0, public(&seed), hub)?;
    let first = profile(hub);
    let signed = first.sign(&seed).unwrap();
    assert!(reader.rotate(&first.sign(&random()?).unwrap()).is_err());
    assert!(reader
        .rotate(&profile([11; 32]).sign(&seed).unwrap())
        .is_err());
    assert!(reader
        .rotate(
            &Bootstrap {
                expires: now()?,
                ..first
            }
            .sign(&seed)
            .unwrap()
        )
        .is_err());
    assert!(reader
        .rotate(
            &Bootstrap {
                standby: Some(first.primary),
                ..first
            }
            .sign(&seed)
            .unwrap()
        )
        .is_err());
    reader.rotate(&signed)?;
    let node = reader.node_public();
    let descriptor = reader.discovery_descriptor();
    assert_eq!(reader.profile_epoch(), 1);
    assert!(descriptor.starts_with("descriptor:x25519:"));
    assert!(Reader::open(&dir.0, public(&seed), hub).is_err());
    drop(reader);
    let mut restored = Reader::open(&dir.0, public(&seed), hub)?;
    assert!(restored.rotate(&signed).is_err());
    restored.rotate(
        &Bootstrap {
            epoch: 2,
            primary: first.standby.unwrap(),
            standby: None,
            ..first
        }
        .sign(&seed)
        .unwrap(),
    )?;
    assert_eq!(restored.profile_epoch(), 2);
    assert_eq!(node, restored.node_public());
    assert_eq!(descriptor, restored.discovery_descriptor());
    assert!(restored.rotate(&signed).is_err());
    Ok(())
}

#[tokio::test]
async fn root_signed_routes_preserve_the_cached_wireguard_lease() -> Result<()> {
    let dir = TestDir::new()?;
    let root = random()?;
    let pin = public(&root);
    let hub = x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES);
    let first = profile(hub);
    let mut reader = Reader::open(&dir.0, pin, hub)?;
    reader.rotate(&first.sign(&root).unwrap())?;
    reader
        .connect(
            None,
            async |_, _, request| Ok(respond(&request, &[4; 32])),
            async |_, _| Ok(()),
            |_| {},
        )
        .await?;
    let cached = reader.cached(first).unwrap();
    let routes = RouteConfig {
        hub,
        bootstrap_epoch: first.epoch,
        expires: first.expires,
        nostr: None,
        derp: Some(control_proto::routes::DerpRoute {
            url: "https://relay.example/derp".to_owned(),
            peer: x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES),
        }),
    };
    assert!(reader.route_config().is_none());
    reader.install_route_config(&routes.sign(&root).unwrap())?;
    assert!(reader
        .install_route_config(&routes.sign(&random()?).unwrap())
        .is_err());
    drop(reader);
    let mut restored = Reader::open(&dir.0, pin, hub)?;
    assert_eq!(
        restored.route_config(),
        Some(RelayConfig::from(routes.clone()))
    );
    let restored_lease = restored.cached(first).unwrap();
    assert!(cached.lease == restored_lease.lease);
    assert!(*cached.psk == *restored_lease.psk);

    restored.rotate(&Bootstrap { epoch: 2, ..first }.sign(&root).unwrap())?;
    assert!(restored.route_config().is_none());
    Ok(())
}

#[test]
fn relay_config_v39_accepts_multiple_derp_relays_and_legacy_v38_remains_readable() -> Result<()> {
    let dir = TestDir::new()?;
    let root = random()?;
    let hub = x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES);
    let bootstrap = profile(hub);
    let mut reader = Reader::open(&dir.0, public(&root), hub)?;
    reader.rotate(&bootstrap.sign(&root).unwrap())?;

    let routes = RelayConfig {
        hub,
        bootstrap_epoch: bootstrap.epoch,
        expires: bootstrap.expires,
        nostr: None,
        derp: vec![
            control_proto::routes::DerpRoute {
                url: "https://relay-a.example/derp".to_owned(),
                peer: x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES),
            },
            control_proto::routes::DerpRoute {
                url: "https://relay-b.example/derp".to_owned(),
                peer: x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES),
            },
        ],
    };
    let signed = routes.sign(&root).unwrap();
    assert_eq!(signed.get(4), Some(&RelayConfig::PURPOSE));
    reader.install_route_config(&signed)?;
    assert_eq!(reader.route_config(), Some(routes.clone()));

    let legacy = RouteConfig {
        hub,
        bootstrap_epoch: bootstrap.epoch,
        expires: bootstrap.expires,
        nostr: None,
        derp: Some(control_proto::routes::DerpRoute {
            url: "https://legacy.example/derp".to_owned(),
            peer: x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES),
        }),
    };
    let legacy_signed = legacy.sign(&root).unwrap();
    assert_eq!(legacy_signed.get(4), Some(&RouteConfig::PURPOSE));
    reader.install_route_config(&legacy_signed)?;
    assert_eq!(reader.route_config(), Some(RelayConfig::from(legacy)));

    let mut invalid = signed;
    *invalid.last_mut().unwrap() ^= 1;
    assert!(reader.install_route_config(&invalid).is_err());
    Ok(())
}

#[test]
fn route_install_rejects_http_frame_and_accepts_the_extracted_signed_body() -> Result<()> {
    let dir = TestDir::new()?;
    let root = random()?;
    let hub = x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES);
    let bootstrap = profile(hub);
    let mut reader = Reader::open(&dir.0, public(&root), hub)?;
    reader.rotate(&bootstrap.sign(&root).unwrap())?;
    let routes = RouteConfig {
        hub,
        bootstrap_epoch: bootstrap.epoch,
        expires: bootstrap.expires,
        nostr: None,
        derp: Some(control_proto::routes::DerpRoute {
            url: "https://relay.example/derp".to_owned(),
            peer: x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES),
        }),
    };
    let signed = routes.sign(&root).unwrap();
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        signed.len()
    );
    let mut http_frame = header.into_bytes();
    http_frame.extend_from_slice(&signed);

    assert!(reader.install_route_config(&http_frame).is_err());
    let body_start = http_frame
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .expect("HTTP header terminator")
        + 4;
    let extracted_body = &http_frame[body_start..];
    assert_eq!(extracted_body, signed);
    reader.install_route_config(extracted_body)?;
    assert_eq!(reader.route_config(), Some(RelayConfig::from(routes)));
    Ok(())
}

#[tokio::test]
async fn cached_routes_precede_relay_and_tor_without_reenrollment() -> Result<()> {
    let dir = TestDir::new()?;
    let root = random()?;
    let hub = x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES);
    let cfg = profile(hub);
    let mut reader = Reader::open(&dir.0, public(&root), hub)?;
    reader.rotate(&cfg.sign(&root).unwrap())?;
    reader
        .connect(
            None,
            async |_, _, request| Ok(respond(&request, &[4; 32])),
            async |_, _| Ok(()),
            |_| {},
        )
        .await?;
    let cached = reader.cached(cfg).unwrap();
    for (udp, derp, expected, order) in [
        (true, true, Route::Cached, &["udp"][..]),
        (false, true, Route::Derp, &["udp", "derp"][..]),
        (
            false,
            false,
            Route::TorFallback,
            &["udp", "derp", "tor"][..],
        ),
    ] {
        let attempts = std::cell::RefCell::new(Vec::new());
        let (actual, ()) = reader
            .connect_pinned_with_recovery(
                Pinned {
                    invite: None,
                    discovery: reader.id.discovery,
                    hints: &[],
                    coordinate: false,
                    force_tor: false,
                },
                async |_, _, _, _, _| panic!("cached reader attempted to reenroll"),
                async |_, _, _, _| panic!("coordination disabled"),
                async |lease, _, _, _, _| {
                    attempts.borrow_mut().push("udp");
                    assert!(*lease.psk == *cached.psk);
                    ensure!(udp, "simulated direct outage");
                    Ok(())
                },
                (
                    async |_, lease, _, budget, _| {
                        attempts.borrow_mut().push("derp");
                        assert!(budget <= RECOVERY_PATH_BUDGET);
                        assert!(*lease.psk == *cached.psk);
                        Ok(derp.then_some((Route::Derp, ())))
                    },
                    async |_, _, lease, _| {
                        attempts.borrow_mut().push("tor");
                        assert!(*lease.psk == *cached.psk);
                        Ok(())
                    },
                ),
                |_| {},
            )
            .await?;
        assert_eq!(actual, expected);
        assert_eq!(*attempts.borrow(), order);
    }
    Ok(())
}

#[tokio::test]
async fn cached_lease_tries_nostr_before_derp_and_tor_fallback() -> Result<()> {
    let dir = TestDir::new()?;
    let root = random()?;
    let hub = x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES);
    let cfg = profile(hub);
    let mut reader = Reader::open(&dir.0, public(&root), hub)?;
    reader.rotate(&cfg.sign(&root).unwrap())?;
    reader
        .connect(
            None,
            async |_, _, request| Ok(respond(&request, &[4; 32])),
            async |_, _| Ok(()),
            |_| {},
        )
        .await?;
    let cached = reader.cached(cfg).unwrap();

    let attempts = std::cell::RefCell::new(Vec::new());
    let (route, ()) = reader
        .connect_pinned_with_recovery(
            Pinned {
                invite: None,
                discovery: reader.id.discovery,
                hints: &[],
                coordinate: false,
                force_tor: false,
            },
            async |_, _, _, _, _| panic!("cached reader attempted to reenroll"),
            async |_, _, _, _| panic!("coordination disabled"),
            async |lease, _, _, _, _| {
                attempts.borrow_mut().push("cached-udp");
                assert!(*lease.psk == *cached.psk);
                anyhow::bail!("simulated direct route outage")
            },
            (
                async |_, lease, _, _, _| {
                    let recovered = try_ordered_recovery(true, true, async |path| {
                        match path {
                            RecoveryPath::Nostr => attempts.borrow_mut().push("nostr"),
                            RecoveryPath::Derp => attempts.borrow_mut().push("derp"),
                        }
                        assert!(*lease.psk == *cached.psk);
                        Ok(None::<(Route, ())>)
                    })
                    .await?;
                    Ok(recovered)
                },
                async |_, _, lease, _| {
                    attempts.borrow_mut().push("tor-relay");
                    assert!(*lease.psk == *cached.psk);
                    Ok(())
                },
            ),
            |_| {},
        )
        .await?;

    assert_eq!(route, Route::TorFallback);
    assert_eq!(
        *attempts.borrow(),
        ["cached-udp", "nostr", "derp", "tor-relay"]
    );
    Ok(())
}

#[tokio::test]
async fn higher_profile_epoch_invalidates_cached_lease_before_rotation() -> Result<()> {
    let dir = TestDir::new()?;
    let root = random()?;
    let hub = x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES);
    let mut reader = Reader::open(&dir.0, public(&root), hub)?;
    let first = profile(hub);
    reader.rotate(&first.sign(&root).unwrap())?;
    let node = reader.node_public();
    let descriptor = reader.discovery_descriptor();

    // Produce a genuine signed and sealed lease under the current profile.
    let (_, ()) = reader
        .connect(
            None,
            async |_, _, request| Ok(respond(&request, &[4; 32])),
            async |_, _| Ok(()),
            |_| {},
        )
        .await?;
    let lease_path = dir.0.join("lease.bin");
    assert!(lease_path.is_file());
    assert!(reader.cached(first).is_some());

    // The lease key is unchanged; only the signed profile epoch advances.
    let next = Bootstrap { epoch: 2, ..first };
    reader.rotate(&next.sign(&root).unwrap())?;
    assert!(!lease_path.exists());
    assert_eq!(reader.profile_epoch(), 2);
    assert_eq!(node, reader.node_public());
    assert_eq!(descriptor, reader.discovery_descriptor());
    assert!(reader.cached(next).is_none());
    Ok(())
}

#[tokio::test]
async fn failover_validates_signatures_and_never_caches_a_failed_dial() -> Result<()> {
    let dir = TestDir::new()?;
    let root = random()?;
    let hub = x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES);
    let mut reader = Reader::open(&dir.0, public(&root), hub)?;
    let profile = profile(hub);
    reader.rotate(&profile.sign(&root).unwrap())?;
    let mut stages = Vec::new();
    // The first broker impersonates the standby. Only the latter's own reply is valid.
    let (route, ()) = reader
        .connect(
            Some(random()?),
            async |_, _, req| Ok(respond(&req, &[6; 32])),
            async |lease, key| {
                assert_eq!(
                    lease.lease.node,
                    x25519_dalek::x25519(key, x25519_dalek::X25519_BASEPOINT_BYTES)
                );
                Ok(())
            },
            |stage| stages.push(stage),
        )
        .await?;
    assert_eq!(route, Route::Standby);
    assert_eq!(
        stages,
        [
            Stage::Discovering(Route::Primary),
            Stage::Discovering(Route::Standby),
            Stage::Handshaking(Route::Standby),
            Stage::Connected(Route::Standby)
        ]
    );
    let path = dir.0.join("session.bin");
    let before = fs::read(&path)?;
    drop(reader);
    let restored = Reader::open(&dir.0, public(&root), hub)?;
    let (route, ()) = restored
        .connect(
            None,
            async |_, _, _| panic!("cached session woke Tor"),
            async |_, _| Ok(()),
            |_| {},
        )
        .await?;
    assert_eq!(route, Route::Cached);
    let failure: Result<(Route, ())> = restored
        .connect(
            None,
            async |_, site, req| {
                Ok(respond(
                    &req,
                    if site == profile.primary {
                        &[4; 32]
                    } else {
                        &[6; 32]
                    },
                ))
            },
            async |_, _| anyhow::bail!("no UDP path"),
            |_| {},
        )
        .await;
    assert!(failure.is_err());
    assert_eq!(fs::read(&path)?, before);
    let mut bad = before;
    bad[5] ^= 1;
    fs::write(path, bad)?;
    assert!(restored.cached(profile).is_none());
    Ok(())
}

#[tokio::test]
async fn pinned_dial_uses_signed_endpoints_and_never_wakes_onion_for_cached_lease() -> Result<()> {
    let dir = TestDir::new()?;
    let root = random()?;
    let hub = x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES);
    let mut reader = Reader::open(&dir.0, public(&root), hub)?;
    let profile = profile(hub);
    reader.rotate(&profile.sign(&root).unwrap())?;
    let invite = Some(random()?);
    let discovery = random()?;
    let ipv6: SocketAddr = "[2001:db8::18]:51820".parse().unwrap();
    let ipv4: SocketAddr = "192.0.2.18:51820".parse().unwrap();
    let lease_endpoint: SocketAddr = "127.0.0.1:51820".parse().unwrap();

    let mut saw_discovery = false;
    let mut saw_endpoints = false;
    let (route, ()) = reader
        .connect_pinned(
            Pinned {
                invite,
                discovery,
                hints: &[ipv4, ipv6, ipv4],
                coordinate: false,
                force_tor: false,
            },
            async |_, site, request, supplied_discovery, _| {
                assert!(site == profile.primary);
                assert_eq!(supplied_discovery, discovery);
                saw_discovery = true;
                Ok((
                    respond(&request, &[4; 32]),
                    None,
                    Sockets::default(),
                    Paths::default(),
                ))
            },
            async |lease, key, endpoints, _, _site| -> Result<()> {
                assert_eq!(
                    lease.lease.node,
                    x25519_dalek::x25519(key, x25519_dalek::X25519_BASEPOINT_BYTES)
                );
                assert_eq!(endpoints, [ipv6, ipv4, lease_endpoint]);
                saw_endpoints = true;
                Ok(())
            },
            async |_, _, _, _| -> Result<()> { anyhow::bail!("unexpected Tor fallback") },
            |_| {},
        )
        .await?;
    assert_eq!(route, Route::Primary);
    assert!(saw_discovery && saw_endpoints);
    assert!(reader.cached(profile).is_some());

    // 0.7.9 stored only the legacy lease cache. Its signed 24-hour lease
    // remains readable when no v0.7.10 atomic sidecar bundle exists.
    fs::remove_file(dir.0.join("session.bin"))?;

    drop(reader);
    let restored = Reader::open(&dir.0, public(&root), hub)?;
    let mut stages = Vec::new();
    let (route, ()) = restored
        .connect_pinned(
            Pinned {
                invite,
                discovery,
                hints: &[ipv4, ipv6],
                coordinate: false,
                force_tor: false,
            },
            async |_, _, _, _, _| -> Result<(Vec<u8>, Option<Vec<u8>>, Sockets, Paths)> {
                panic!("valid cached lease unexpectedly woke onion discovery")
            },
            async |lease, key, endpoints, _, _site| -> Result<()> {
                assert_eq!(
                    lease.lease.node,
                    x25519_dalek::x25519(key, x25519_dalek::X25519_BASEPOINT_BYTES)
                );
                assert_eq!(endpoints, [ipv6, ipv4, lease_endpoint]);
                anyhow::bail!("simulated direct UDP timeout")
            },
            async |reader, site, lease, key| -> Result<()> {
                assert!(site == profile.primary);
                assert_eq!(lease.lease.node, reader.node_public());
                assert_eq!(key, reader.id.wireguard);
                Ok(())
            },
            |stage| stages.push(stage),
        )
        .await?;
    assert_eq!(route, Route::TorFallback);
    assert!(stages.contains(&Stage::TorFallback(FallbackReason::DirectUnavailable)));
    assert!(stages.contains(&Stage::Connected(Route::TorFallback)));
    Ok(())
}

#[tokio::test]
async fn tor_only_smoke_path_skips_udp_but_still_verifies_and_caches_the_lease() -> Result<()> {
    let dir = TestDir::new()?;
    let root = random()?;
    let hub = x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES);
    let mut reader = Reader::open(&dir.0, public(&root), hub)?;
    let profile = profile(hub);
    reader.rotate(&profile.sign(&root).unwrap())?;
    let mut direct_calls = 0;
    let mut fallback_calls = 0;
    let mut stages = Vec::new();

    let (route, ()) = reader
        .connect_pinned(
            Pinned {
                invite: Some(random()?),
                discovery: random()?,
                hints: &[],
                coordinate: false,
                force_tor: true,
            },
            async |_, _, request, _, _| {
                Ok((
                    respond(&request, &[4; 32]),
                    None,
                    Sockets::default(),
                    Paths::default(),
                ))
            },
            async |_, _, _, _, _| -> Result<()> {
                direct_calls += 1;
                anyhow::bail!("Tor-only smoke mode sent direct UDP")
            },
            async |_, site, lease, key| -> Result<()> {
                fallback_calls += 1;
                assert!(site == profile.primary);
                assert_eq!(
                    lease.lease.node,
                    x25519_dalek::x25519(key, x25519_dalek::X25519_BASEPOINT_BYTES)
                );
                Ok(())
            },
            |stage| stages.push(stage),
        )
        .await?;

    assert_eq!(route, Route::TorFallback);
    assert_eq!(direct_calls, 0);
    assert_eq!(fallback_calls, 1);
    assert!(stages.contains(&Stage::TorFallback(FallbackReason::ForcedForSmoke)));
    assert!(reader.cached(profile).is_some());
    Ok(())
}

#[tokio::test]
async fn cached_route_loss_uses_tor_without_reregistering() -> Result<()> {
    let dir = TestDir::new()?;
    let root = random()?;
    let hub = x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES);
    let mut reader = Reader::open(&dir.0, public(&root), hub)?;
    let profile = profile(hub);
    reader.rotate(&profile.sign(&root).unwrap())?;
    let discovery = random()?;

    let (route, ()) = reader
        .connect_pinned(
            Pinned {
                invite: None,
                discovery,
                hints: &[],
                coordinate: true,
                force_tor: false,
            },
            async |_, site, request, _, _| {
                assert!(site == profile.primary);
                Ok((
                    respond(&request, &[4; 32]),
                    None,
                    Sockets::default(),
                    Paths::default(),
                ))
            },
            async |_, _, _, _, _| Ok(()),
            async |_, _, _, _| -> Result<()> { anyhow::bail!("unexpected initial fallback") },
            |_| {},
        )
        .await?;
    assert_eq!(route, Route::Primary);
    drop(reader);

    let restored = Reader::open(&dir.0, public(&root), hub)?;
    let mut recoveries = 0;
    let mut fallbacks = 0;
    let mut stages = Vec::new();
    let (route, ()) = restored
        .connect_pinned_with_recovery(
            Pinned {
                invite: None,
                discovery,
                hints: &[],
                coordinate: true,
                force_tor: false,
            },
            async |_, _, _, _, _| -> Result<(Vec<u8>, Option<Vec<u8>>, Sockets, Paths)> {
                panic!("cached route loss must not start registration")
            },
            async |_, site, _, _| {
                assert!(site == profile.primary);
                recoveries += 1;
                anyhow::bail!("simulated rendezvous outage")
            },
            async |_, _, _, _, _| -> Result<()> { anyhow::bail!("cached UDP interrupted") },
            (
                async |_, _, _, _, _| Ok(None),
                async |reader, site, lease, key| {
                    fallbacks += 1;
                    assert!(site == profile.primary);
                    assert_eq!(lease.lease.node, reader.node_public());
                    assert_eq!(key, reader.id.wireguard);
                    Ok(())
                },
            ),
            |stage| stages.push(stage),
        )
        .await?;

    assert_eq!(route, Route::TorFallback);
    assert_eq!(recoveries, 1);
    assert_eq!(fallbacks, 1);
    assert!(stages.contains(&Stage::Recovering(FallbackReason::DirectUnavailable)));
    assert!(stages.contains(&Stage::TorFallback(FallbackReason::DirectUnavailable)));
    assert!(stages.contains(&Stage::Connected(Route::TorFallback)));
    Ok(())
}

#[tokio::test]
async fn signed_revocation_refusal_does_not_fall_back_to_cached_lease() -> Result<()> {
    let dir = TestDir::new()?;
    let root = random()?;
    let hub = x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES);
    let mut reader = Reader::open(&dir.0, public(&root), hub)?;
    let profile = profile(hub);
    reader.rotate(&profile.sign(&root).unwrap())?;
    let discovery = random()?;
    reader
        .connect_pinned(
            Pinned {
                invite: None,
                discovery,
                hints: &[],
                coordinate: true,
                force_tor: false,
            },
            async |_, _, request, _, _| {
                Ok((
                    respond(&request, &[4; 32]),
                    None,
                    Sockets::default(),
                    Paths::default(),
                ))
            },
            async |_, _, _, _, _| Ok(()),
            async |_, _, _, _| -> Result<()> { anyhow::bail!("unexpected initial fallback") },
            |_| {},
        )
        .await?;

    let mut fallback_calls = 0;
    let result = reader
        .connect_pinned_with_recovery(
            Pinned {
                invite: None,
                discovery,
                hints: &[],
                coordinate: true,
                force_tor: false,
            },
            async |_, _, _, _, _| -> Result<(Vec<u8>, Option<Vec<u8>>, Sockets, Paths)> {
                panic!("cached route loss must not start registration")
            },
            async |reader, site, _, session| {
                assert!(site == profile.primary);
                let mut paths = Paths::default();
                paths.add("192.0.2.1:3478".parse().unwrap()).unwrap();
                let (request, _) = session
                    .recovery_request(&reader.id.sign, paths, now()?)
                    .map_err(|_| anyhow::anyhow!("recovery request failed"))?;
                let rejection = control_proto::entitlement::ControlDenied {
                    hub: request.hub,
                    machine: request.machine,
                    node: request.node,
                    nonce: request.nonce,
                }
                .sign(&[4; 32])
                .unwrap();
                Ok((rejection, None, Sockets::default(), request))
            },
            async |_, _, _, _, _| -> Result<()> { anyhow::bail!("cached UDP interrupted") },
            (
                async |_, _, _, _, _| Ok(None),
                async |_, _, _, _| -> Result<()> {
                    fallback_calls += 1;
                    anyhow::bail!("signed rejection must suppress cached Tor fallback")
                },
            ),
            |_| {},
        )
        .await;

    assert!(result.is_err());
    assert_eq!(
        result.unwrap_err().to_string(),
        "broker authorization rejected"
    );
    assert_eq!(fallback_calls, 0);
    Ok(())
}

#[tokio::test]
async fn invalid_signed_lease_never_starts_tor_fallback() -> Result<()> {
    let dir = TestDir::new()?;
    let root = random()?;
    let hub = x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES);
    let mut reader = Reader::open(&dir.0, public(&root), hub)?;
    let profile = profile(hub);
    reader.rotate(&profile.sign(&root).unwrap())?;
    let mut fallback_calls = 0;

    let result = reader
        .connect_pinned(
            Pinned {
                invite: None,
                discovery: random()?,
                hints: &[],
                coordinate: false,
                force_tor: false,
            },
            async |_, _, request, _, _| {
                // Neither signed site's response verifies against its pinned lease key.
                Ok((
                    respond(&request, &[99; 32]),
                    None,
                    Sockets::default(),
                    Paths::default(),
                ))
            },
            async |_, _, _, _, _| -> Result<()> {
                panic!("invalid lease reached the direct handshake")
            },
            async |_, _, _, _| -> Result<()> {
                fallback_calls += 1;
                anyhow::bail!("invalid lease reached Tor fallback")
            },
            |_| {},
        )
        .await;

    assert!(result.is_err());
    assert_eq!(fallback_calls, 0);
    assert!(!dir.0.join("lease.bin").exists());
    Ok(())
}

#[tokio::test]
async fn rejected_invitation_never_starts_tor_fallback() -> Result<()> {
    use control_proto::Message as _;

    let dir = TestDir::new()?;
    let root = random()?;
    let hub = x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES);
    let mut reader = Reader::open(&dir.0, public(&root), hub)?;
    let profile = profile(hub);
    reader.rotate(&profile.sign(&root).unwrap())?;
    let mut fallback_calls = 0;

    let result = reader
        .connect_pinned(
            Pinned {
                invite: Some(random()?),
                discovery: random()?,
                hints: &[],
                coordinate: false,
                force_tor: false,
            },
            async |_, site, request, _, _| {
                let verified = reader_kem::VerifiedOffer::parse(&request).unwrap();
                let request = verified.request();
                let signer = if site == profile.primary {
                    [4; 32]
                } else {
                    [6; 32]
                };
                let rejection = control_proto::InviteRejected {
                    hub: request.hub,
                    machine: request.machine,
                    node: request.node,
                    nonce: request.nonce,
                }
                .sign(&signer)
                .unwrap();
                Ok((rejection, None, Sockets::default(), Paths::default()))
            },
            async |_, _, _, _, _| -> Result<()> {
                panic!("rejected invite reached the direct handshake")
            },
            async |_, _, _, _| -> Result<()> {
                fallback_calls += 1;
                anyhow::bail!("rejected invite reached Tor fallback")
            },
            |_| {},
        )
        .await;

    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("one-time invitation rejected"));
    assert_eq!(fallback_calls, 0);
    Ok(())
}

#[tokio::test]
async fn expired_signed_profile_does_not_block_a_new_signed_lease() -> Result<()> {
    let dir = TestDir::new()?;
    let root = random()?;
    let hub = x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES);
    let reader = Reader::open(&dir.0, public(&root), hub)?;
    let expired = Bootstrap {
        expires: now()?,
        ..profile(hub)
    };
    fs::write(dir.0.join("bootstrap.bin"), expired.sign(&root).unwrap())?;
    drop(reader);
    let reader = Reader::open(&dir.0, public(&root), hub)?;
    let mut fallback_calls = 0;

    let (route, ()) = reader
        .connect_pinned(
            Pinned {
                invite: Some(random()?),
                discovery: random()?,
                hints: &[],
                coordinate: false,
                force_tor: false,
            },
            async |_, site, request, _, _| {
                assert!(site == expired.primary);
                Ok((
                    respond(&request, &[4; 32]),
                    None,
                    Sockets::default(),
                    Paths::default(),
                ))
            },
            async |_, _, _, _, _| -> Result<()> { Ok(()) },
            async |_, _, _, _| -> Result<()> {
                fallback_calls += 1;
                anyhow::bail!("signed lease unexpectedly used Tor fallback")
            },
            |_| {},
        )
        .await?;
    assert_eq!(route, Route::Primary);
    assert_eq!(fallback_calls, 0);
    assert!(reader.cached(expired).is_some());
    Ok(())
}

#[test]
fn endpoint_validation_deduplicates_and_rejects_unsafe_addresses() -> Result<()> {
    let v6: SocketAddr = "[2001:db8::10]:51820".parse().unwrap();
    let v4: SocketAddr = "192.0.2.10:51820".parse().unwrap();
    let endpoints = DirectSession::authenticated_endpoints(&[v4, v6, v4], v4)?;
    assert_eq!(endpoints, [v6, v4]);
    assert!(DirectSession::authenticated_endpoints(&[], "0.0.0.0:51820".parse()?).is_err());
    assert!(DirectSession::authenticated_endpoints(&[], "192.0.2.1:53".parse()?).is_err());
    assert!(DirectSession::authenticated_endpoints(&[], "[ff02::1]:51820".parse()?).is_err());
    Ok(())
}

#[tokio::test]
async fn coordinated_cache_recovers_the_route_without_reregistering() -> Result<()> {
    use control_proto::punch::{attach, Routes};
    let dir = TestDir::new()?;
    let root = random()?;
    let hub = x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES);
    let mut reader = Reader::open(&dir.0, public(&root), hub)?;
    let cfg = profile(hub);
    reader.rotate(&cfg.sign(&root).unwrap())?;
    let secret = random()?;
    let hint = "192.0.2.20:51820".parse()?;
    let reflected = "192.0.2.20:52777".parse()?;
    let mut paths = Paths::default();
    paths.add(reflected).unwrap();
    let mut exchanges = 0;
    let mut recovery_attempts = 0;
    let mut dial_count = 0;
    let mut tor_attempts = 0;
    use reader_kem::Offer;
    let mut broker = async |_: &Reader, site: Site, request: Vec<u8>, _, _: (&Offer, Key)| {
        let offer = reader_kem::VerifiedOffer::parse(&request).unwrap();
        let r = offer.request();
        assert_eq!(r.invite.is_some(), exchanges == 0);
        exchanges += 1;
        assert!(site == cfg.primary);
        let issued = now()?;
        let lease = control_proto::EndpointLease {
            machine: r.machine,
            node: r.node,
            hub: r.hub,
            nonce: r.nonce,
            assigned: [100, 64, 0, 2],
            endpoint: hint,
            issued,
            expires: issued + 120,
        };
        let reply = offer.respond(lease, &[4; 32], &[7; 32]).unwrap();
        let proof = Routes {
            hub: r.hub,
            node: r.node,
            nonce: r.nonce,
            expires: lease.expires,
            paths,
        }
        .sign(&[4; 32])
        .unwrap();
        Ok((
            attach(&reply, &proof).unwrap(),
            None,
            Sockets::default(),
            paths,
        ))
    };
    let mut recovery =
        async |reader: &Reader, site: Site, _: Key, session: &reader_kem::Session| {
            assert!(site == cfg.primary);
            recovery_attempts += 1;
            let (request, signed_request) = session
                .recovery_request(&reader.id.sign, paths, now()?)
                .map_err(|_| anyhow::anyhow!("route recovery request failed"))?;
            control_proto::entitlement::PathRecoveryRequest::parse(&signed_request).unwrap();
            let issued = now()?;
            let grant = control_proto::entitlement::PathGrant {
                machine: request.machine,
                node: request.node,
                hub: request.hub,
                lease_hash: request.lease_hash,
                nonce: request.nonce,
                issued,
                expires: request.expires,
                paths,
            }
            .sign(&[4; 32])
            .unwrap();
            let durable = control_proto::entitlement::DurableLease {
                machine: request.machine,
                node: request.node,
                hub: request.hub,
                lease_hash: request.lease_hash,
                nonce: request.nonce,
                issued,
            }
            .sign(&[4; 32])
            .unwrap();
            Ok((grant, Some(durable), Sockets::default(), request))
        };
    let mut route =
        async |_: &reader_kem::Session, _, endpoints: Vec<SocketAddr>, _: Sockets, _| {
            assert_eq!(&endpoints[..2], &[reflected, hint]);
            dial_count += 1;
            if dial_count == 3 {
                anyhow::bail!("changed Wi-Fi")
            }
            Ok(())
        };
    let mut events = vec![];
    for (invite, expected) in [
        (Some(random()?), Route::Primary),
        (None, Route::Cached),
        (None, Route::Cached),
    ] {
        let (r, ()) = reader
            .connect_pinned_with_recovery(
                Pinned {
                    invite,
                    discovery: secret,
                    hints: &[hint],
                    coordinate: true,
                    force_tor: false,
                },
                &mut broker,
                &mut recovery,
                &mut route,
                (
                    async |_, _, _, _, _| Ok(None),
                    async |_, _, _, _| -> Result<()> {
                        tor_attempts += 1;
                        anyhow::bail!("simulated Tor path unavailable")
                    },
                ),
                |s| events.push(s),
            )
            .await?;
        assert_eq!(r, expected);
    }
    assert_eq!(exchanges, 1);
    assert_eq!(recovery_attempts, 1);
    assert_eq!(dial_count, 4);
    assert_eq!(tor_attempts, 0);
    assert_eq!(
        events
            .iter()
            .filter(|s| **s == Stage::Recovering(FallbackReason::DirectUnavailable))
            .count(),
        1
    );
    drop(reader);
    let reopened = Reader::open(&dir.0, public(&root), hub)?;
    assert!(reopened.cached(cfg).is_some_and(|lease| lease.is_durable()));
    Ok(())
}

#[tokio::test]
async fn cached_recovery_uses_the_site_that_signed_the_lease() -> Result<()> {
    let dir = TestDir::new()?;
    let root = random()?;
    let hub = x25519_dalek::x25519(random()?, x25519_dalek::X25519_BASEPOINT_BYTES);
    let mut reader = Reader::open(&dir.0, public(&root), hub)?;
    let cfg = profile(hub);
    let standby = cfg.standby.unwrap();
    reader.rotate(&cfg.sign(&root).unwrap())?;
    let discovery = random()?;

    let (route, ()) = reader
        .connect_pinned(
            Pinned {
                invite: Some(random()?),
                discovery,
                hints: &[],
                coordinate: false,
                force_tor: false,
            },
            async |_, site, request, _, _| {
                let signer = if site == cfg.primary {
                    [99; 32]
                } else {
                    [6; 32]
                };
                Ok((
                    respond(&request, &signer),
                    None,
                    Sockets::default(),
                    Paths::default(),
                ))
            },
            async |_, _, _, _, site| {
                assert_eq!(site, standby);
                Ok(())
            },
            async |_, _, _, _| -> Result<()> { panic!("unexpected Tor fallback") },
            |_| {},
        )
        .await?;
    assert_eq!(route, Route::Standby);
    drop(reader);

    let restored = Reader::open(&dir.0, public(&root), hub)?;
    let mut recovery_calls = 0;
    let mut direct_calls = 0;
    let (route, ()) = restored
        .connect_pinned_with_recovery(
            Pinned {
                invite: None,
                discovery,
                hints: &[],
                coordinate: true,
                force_tor: false,
            },
            async |_, _, _, _, _| -> Result<(Vec<u8>, Option<Vec<u8>>, Sockets, Paths)> {
                panic!("cached recovery must not re-register")
            },
            async |reader, site, _, session| {
                assert_eq!(site, standby);
                recovery_calls += 1;
                let mut paths = Paths::default();
                paths.add("198.51.100.7:53000".parse().unwrap()).unwrap();
                let (request, _) = session
                    .recovery_request(&reader.id.sign, paths, now()?)
                    .map_err(|_| anyhow::anyhow!("route recovery request failed"))?;
                let issued = now()?;
                let grant = control_proto::entitlement::PathGrant {
                    machine: request.machine,
                    node: request.node,
                    hub: request.hub,
                    lease_hash: request.lease_hash,
                    nonce: request.nonce,
                    issued,
                    expires: request.expires,
                    paths,
                }
                .sign(&[6; 32])
                .unwrap();
                let durable = control_proto::entitlement::DurableLease {
                    machine: request.machine,
                    node: request.node,
                    hub: request.hub,
                    lease_hash: request.lease_hash,
                    nonce: request.nonce,
                    issued,
                }
                .sign(&[6; 32])
                .unwrap();
                Ok((grant, Some(durable), Sockets::default(), request))
            },
            async |_, _, _, _, site| {
                assert_eq!(site, standby);
                direct_calls += 1;
                if direct_calls == 1 {
                    anyhow::bail!("cached UDP interrupted")
                }
                Ok(())
            },
            (
                async |_, _, _, _, _| Ok(None),
                async |_, _, _, _| -> Result<()> { panic!("route recovery should succeed") },
            ),
            |_| {},
        )
        .await?;

    assert_eq!(route, Route::Cached);
    assert_eq!(recovery_calls, 1);
    assert_eq!(direct_calls, 2);
    Ok(())
}

// This uses the actual hub port on loopback. Run in a private network
// namespace with only lo up. No live broker, public address or site key.
#[tokio::test]
#[ignore = "requires isolated IPv4 and IPv6 loopback on port 51820"]
async fn reopened_lease_reuses_the_authenticated_udp_path() -> Result<()> {
    use control_proto::peer_wire::Peer;
    use tokio::{net::UdpSocket, time::timeout};
    use wg_link::{hub::Hub, Action};

    async fn probe(conn: &mut DirectSession, payload: &[u8; 4]) -> Result<()> {
        // 24-byte IPv4 packet, protocol 253, from the test peer to the hub.
        // Swapping the addresses preserves the header checksum.
        let mut packet = [
            0x45, 0, 0, 24, 0, 0, 0, 0, 64, 253, 0xb1, 0x66, 100, 64, 0, 2, 100, 64, 0, 1, 0, 0, 0,
            0,
        ];
        packet[20..].copy_from_slice(payload);
        conn.send_ipv4(&packet).await?;
        packet[12..20].rotate_left(4);
        assert_eq!(conn.receive_ipv4().await?, packet);
        Ok(())
    }

    for endpoint in ["127.0.0.1:51820", "[::1]:51820"] {
        let addr: SocketAddr = endpoint.parse()?;
        let socket = UdpSocket::bind(addr).await?;
        let stun = UdpSocket::bind(SocketAddr::new(addr.ip(), 3478)).await?;
        let mut servers = Paths::default();
        match stun.local_addr()? {
            SocketAddr::V4(a) => servers.v4 = Some(a),
            SocketAddr::V6(a) => servers.v6 = Some(a),
        }
        let observed: SocketAddr = if addr.is_ipv6() {
            "[2001:db8::72]:52345"
        } else {
            "198.51.100.72:52345"
        }
        .parse()?;
        let mut hub = Hub::new(random()?, [7; 32])?;
        let dir = TestDir::new()?;
        let root = random()?;
        let hub_key = hub.public_key();
        let bootstrap = profile(hub_key);
        let mut r = Reader::open(&dir.0, public(&root), hub.public_key())?;
        r.rotate(&bootstrap.sign(&root).unwrap())?;
        let peers = [Peer {
            key: r.node_public(),
            ip: [100, 64, 0, 2],
        }];
        let serve = async {
            use control_proto::stun::{decode_binding_request, encode_binding_success};
            let mut buf = [0; 1500];
            let (n, probe) = stun.recv_from(&mut buf).await?;
            let tx = decode_binding_request(&buf[..n]).unwrap();
            let reply = encode_binding_success(tx, observed).unwrap();
            stun.send_to(&reply, probe).await?;
            let mut echoes = 0;
            let mut dropped_rekey = false;
            while echoes < 5 {
                let (n, from) = socket.recv_from(&mut buf).await?;
                assert_eq!(
                    from, probe,
                    "wire path changed between STUN and the cached dial"
                );
                if echoes == 2 && !dropped_rekey && buf[..n].starts_with(&[1, 0, 0, 0]) {
                    dropped_rekey = true;
                    continue;
                }
                let packet = match hub.receive_datagram(from, &buf[..n], &peers)? {
                    Action::SendToNetwork(response) => response,
                    Action::DeliverIpv4(mut ip) => {
                        ip[12..20].rotate_left(4);
                        if ip.len() == 24 {
                            echoes += 1;
                        }
                        hub.send_ipv4(&ip, &peers)?
                    }
                    Action::Done => continue,
                };
                assert_eq!(packet.endpoint, from);
                socket.send_to(&packet.bytes, from).await?;
            }
            assert!(
                dropped_rekey,
                "the first same-socket rekey packet must be dropped"
            );
            Ok::<_, anyhow::Error>(())
        };
        let pinned = || Pinned {
            invite: None,
            discovery: [8; 32],
            hints: &[],
            coordinate: true,
            force_tor: false,
        };
        let client = async {
            let mut dial = async |session: &reader_kem::Session, key, candidates, sockets, _| {
                DirectSession::dial_candidates(session, key, candidates, sockets).await
            };
            let (route, mut connection) = r
                .connect_pinned(
                    pinned(),
                    async |reader, _, request, _, (offer, nonce)| {
                        let (sockets, sent) = Sockets::gather(servers, &[], &nonce).await;
                        assert_eq!(sent.iter().next(), Some(observed));
                        let request = offer
                            .with_paths(&request, &reader.id.sign, sent, now()?)
                            .unwrap();
                        Ok((respond_at(&request, &[4; 32], addr), None, sockets, sent))
                    },
                    &mut dial,
                    async |_, _, _, _| panic!("unexpected relay"),
                    |_| {},
                )
                .await?;
            assert_eq!(route, Route::Primary);
            probe(&mut connection, b"open").await?;
            drop(connection);
            drop(r);
            let reopened = Reader::open(&dir.0, public(&root), hub_key)?;
            let (route, mut resumed) = reopened
                .connect_pinned(
                    pinned(),
                    async |_, _, _, _, _| panic!("cached handshake woke Tor"),
                    &mut dial,
                    async |_, _, _, _| panic!("cached handshake used a relay"),
                    |_| {},
                )
                .await?;
            assert_eq!(route, Route::Cached);
            probe(&mut resumed, b"back").await?;
            resumed
                .recover_in_place(Duration::from_millis(1800))
                .await?;
            probe(&mut resumed, b"same").await?;
            drop(resumed);
            // Cancelling an unconfirmed probe must leave the next request
            // able to take the signed port and complete a fresh handshake.
            let pending = reopened.probe_udp(&[]).await?;
            drop(pending);
            let mut promoted = reopened.probe_udp(&[]).await?.activate().await?;
            probe(&mut promoted, b"prom").await?;
            probe(&mut promoted, b"oted").await
        };
        // This fixture polls both ends inside a libtest thread. Keep the
        // independent async state machines off the shared polling stack.
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(Box::pin(serve), Box::pin(client))
        })
        .await??;
    }
    Ok(())
}
