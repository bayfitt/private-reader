use super::*;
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
    let offer = reader_kem::VerifiedOffer::parse(req).unwrap();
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
                endpoint: "127.0.0.1:51820".parse().unwrap(),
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
    assert!(
        reader
            .rotate(&profile([11; 32]).sign(&seed).unwrap())
            .is_err()
    );
    assert!(
        reader
            .rotate(
                &Bootstrap {
                    expires: now()?,
                    ..first
                }
                .sign(&seed)
                .unwrap()
            )
            .is_err()
    );
    assert!(
        reader
            .rotate(
                &Bootstrap {
                    standby: Some(first.primary),
                    ..first
                }
                .sign(&seed)
                .unwrap()
            )
            .is_err()
    );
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
    let path = dir.0.join("lease.bin");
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
            async |_, _, _, _, _| -> Result<(Vec<u8>, Sockets, Paths)> {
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
async fn cached_lease_uses_tor_when_refresh_is_unavailable() -> Result<()> {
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
    let mut refreshes = Vec::new();
    let mut fallbacks = 0;
    let mut stages = Vec::new();
    let (route, ()) = restored
        .connect_pinned(
            Pinned {
                invite: None,
                discovery,
                hints: &[],
                coordinate: true,
                force_tor: false,
            },
            async |_, site, _, _, _| {
                refreshes.push(site);
                anyhow::bail!("simulated rendezvous outage")
            },
            async |_, _, _, _, _| -> Result<()> { anyhow::bail!("cached UDP interrupted") },
            async |reader, site, lease, key| {
                fallbacks += 1;
                assert!(site == profile.primary);
                assert_eq!(lease.lease.node, reader.node_public());
                assert_eq!(key, reader.id.wireguard);
                Ok(())
            },
            |stage| stages.push(stage),
        )
        .await?;

    assert_eq!(route, Route::TorFallback);
    assert!(refreshes == [profile.primary, profile.standby.unwrap()]);
    assert_eq!(fallbacks, 1);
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
                    Sockets::default(),
                    Paths::default(),
                ))
            },
            async |_, _, _, _, _| Ok(()),
            async |_, _, _, _| -> Result<()> { anyhow::bail!("unexpected initial fallback") },
            |_| {},
        )
        .await?;

    let result = reader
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
                let verified = reader_kem::VerifiedOffer::parse(&request).unwrap();
                let request = verified.request();
                let rejection = control_proto::InviteRejected {
                    hub: request.hub,
                    machine: request.machine,
                    node: request.node,
                    nonce: request.nonce,
                }
                .sign(&[4; 32])
                .unwrap();
                Ok((rejection, Sockets::default(), Paths::default()))
            },
            async |_, _, _, _, _| -> Result<()> { anyhow::bail!("cached UDP interrupted") },
            async |_, _, _, _| -> Result<()> {
                anyhow::bail!("signed rejection must suppress cached Tor fallback")
            },
            |_| {},
        )
        .await;

    assert!(result.is_err());
    assert_eq!(
        result.unwrap_err().to_string(),
        "broker authorization rejected"
    );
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
                Ok((rejection, Sockets::default(), Paths::default()))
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
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("one-time invitation rejected")
    );
    assert_eq!(fallback_calls, 0);
    Ok(())
}

#[tokio::test]
async fn expired_signed_profile_never_starts_tor_fallback() -> Result<()> {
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

    let result = reader
        .connect_pinned(
            Pinned {
                invite: None,
                discovery: random()?,
                hints: &[],
                coordinate: false,
                force_tor: true,
            },
            async |_, _, _, _, _| -> Result<(Vec<u8>, Sockets, Paths)> {
                panic!("expired profile reached discovery")
            },
            async |_, _, _, _, _| -> Result<()> {
                panic!("expired profile reached direct transport")
            },
            async |_, _, _, _| -> Result<()> {
                fallback_calls += 1;
                anyhow::bail!("expired profile reached Tor fallback")
            },
            |_| {},
        )
        .await;
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().to_string(), "bootstrap expired");
    assert_eq!(fallback_calls, 0);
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
async fn coordinated_cache_uses_udp_first_then_refreshes_once_without_reusing_invite() -> Result<()>
{
    use control_proto::punch::{Routes, attach};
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
    let mut dial_count = 0;
    let mut tor_attempts = 0;
    let mut broker = async |_: &Reader, site: Site, request: Vec<u8>, _, _: &reader_kem::Offer| {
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
        Ok((attach(&reply, &proof).unwrap(), Sockets::default(), paths))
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
        (None, Route::Primary),
    ] {
        let (r, ()) = reader
            .connect_pinned(
                Pinned {
                    invite,
                    discovery: secret,
                    hints: &[hint],
                    coordinate: true,
                    force_tor: false,
                },
                &mut broker,
                &mut route,
                async |_, _, _, _| -> Result<()> {
                    tor_attempts += 1;
                    anyhow::bail!("simulated Tor path unavailable")
                },
                |s| events.push(s),
            )
            .await?;
        assert_eq!(r, expected);
    }
    assert_eq!(exchanges, 2);
    assert_eq!(dial_count, 4);
    assert_eq!(tor_attempts, 0);
    assert_eq!(
        events.iter().filter(|s| **s == Stage::Refreshing).count(),
        1
    );
    Ok(())
}
