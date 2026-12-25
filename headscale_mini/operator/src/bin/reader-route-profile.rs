//! Offline signer for the optional, root-signed Reader Nostr/DERP route profile.
//! Keep the root seed outside the VM and pass it only from a private file.
#![forbid(unsafe_code)]

use anyhow::{Context, Result, ensure};
use control_proto::{
    Bootstrap, DerpRoute, Key, Message, NostrRoute, RouteConfig, public, routes::RelayConfig,
};
use std::{
    env,
    fs::{self, File},
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

const USAGE: &str = "Usage: reader-route-profile --root-key FILE --bootstrap FILE --out FILE --expires UNIX_SECONDS\n\
       [--nostr-peer HEX --nostr-relay WSS_URL ...]\n\
       [--derp-url HTTPS_URL/derp --derp-peer HEX ...] [--legacy-purpose-38] [--replace]\n\
\n\
Create a root-signed Reader route profile for the exact signed bootstrap.\n\
\n\
  --root-key FILE     Private offline root seed as 64 hex digits; file must be mode 0600.\n\
  --bootstrap FILE    Root-signed control-proto Bootstrap accepted by the Reader.\n\
  --out FILE          Output routes.bin path in the hub keys directory.\n\
  --expires SECONDS   Unix expiry; must be in the future and no later than bootstrap expiry.\n\
  --nostr-peer HEX    Broker NIP-59 recipient public key (32-byte hex).\n\
  --nostr-relay URL   NIP-59 WSS relay; repeat 1-4 times. URLs must be wss://.\n\
  --derp-url URL      DERP HTTPS endpoint; repeat with --derp-peer, up to 3 pairs.\n\
  --derp-peer HEX     DERP NodePublic identity (32-byte hex); pairs by order with --derp-url.\n\
  --legacy-purpose-38 Write the legacy purpose-38 format; it supports at most one DERP pair.\n\
  --replace           Atomically replace existing regular bundle files.\n\
  -h, --help          Show this help.\n\
\n\
At least one complete Nostr or DERP configuration is required. New profiles use purpose 39;\n\
purpose-38 output remains available explicitly. The command writes the exact signed bootstrap\n\
and its public signing pin beside routes.bin as bootstrap.bin and bootstrap-root.pub. The\n\
private root seed stays on Debian. This command does not contact relays; restart the Reader hub\n\
after installing the completed bundle.";

#[derive(Debug)]
struct Args {
    root_key: PathBuf,
    bootstrap: PathBuf,
    output: PathBuf,
    expires: u64,
    nostr_peer: Option<Key>,
    nostr_relays: Vec<String>,
    derp_urls: Vec<String>,
    derp_peers: Vec<Key>,
    legacy_purpose_38: bool,
    replace: bool,
}

fn main() -> Result<()> {
    let values = env::args().skip(1).collect::<Vec<_>>();
    if values
        .iter()
        .any(|value| value == "-h" || value == "--help")
    {
        println!("{USAGE}");
        return Ok(());
    }
    let args = parse_args(&values)?;
    let seed = Zeroizing::new(read_root_seed(&args.root_key)?);
    let root = public(&seed);
    let bootstrap_bytes = read_regular_bounded(&args.bootstrap, control_proto::MAX_FRAME)
        .context("read signed bootstrap")?;
    let bootstrap = Bootstrap::verify(&bootstrap_bytes, &root)
        .map_err(|_| anyhow::anyhow!("bootstrap signature or format rejected for this root key"))?;
    let now = unix_time()?;
    let nostr = args.nostr_peer.map(|peer| NostrRoute {
        peer,
        relays: args.nostr_relays,
    });
    let derp = args
        .derp_urls
        .into_iter()
        .zip(args.derp_peers)
        .map(|(url, peer)| DerpRoute { url, peer })
        .collect();
    let signed = sign_profile(
        &seed,
        &root,
        &bootstrap,
        args.expires,
        nostr,
        derp,
        args.legacy_purpose_38,
        now,
    )?;
    write_route_bundle(&args.output, &signed, &root, &bootstrap_bytes, args.replace)?;
    println!(
        "Wrote validated {}-byte route profile and bootstrap verification files beside {} (mode 0600)",
        signed.len(),
        args.output.display()
    );
    Ok(())
}

fn parse_args(values: &[String]) -> Result<Args> {
    let mut root_key = None;
    let mut bootstrap = None;
    let mut output = None;
    let mut expires = None;
    let mut nostr_peer = None;
    let mut nostr_relays = Vec::new();
    let mut derp_urls = Vec::new();
    let mut derp_peers = Vec::new();
    let mut legacy_purpose_38 = false;
    let mut replace = false;
    let mut index = 0;
    while index < values.len() {
        let flag = values[index].as_str();
        index += 1;
        match flag {
            "--root-key" => set_once(
                &mut root_key,
                PathBuf::from(next(values, &mut index, flag)?),
                flag,
            )?,
            "--bootstrap" => set_once(
                &mut bootstrap,
                PathBuf::from(next(values, &mut index, flag)?),
                flag,
            )?,
            "--out" => set_once(
                &mut output,
                PathBuf::from(next(values, &mut index, flag)?),
                flag,
            )?,
            "--expires" => {
                let parsed = next(values, &mut index, flag)?
                    .parse::<u64>()
                    .context("--expires must be Unix seconds")?;
                set_once(&mut expires, parsed, flag)?;
            }
            "--nostr-peer" => {
                let parsed = parse_key(&next(values, &mut index, flag)?)?;
                set_once(&mut nostr_peer, parsed, flag)?;
            }
            "--nostr-relay" => nostr_relays.push(next(values, &mut index, flag)?),
            "--derp-url" => derp_urls.push(next(values, &mut index, flag)?),
            "--derp-peer" => derp_peers.push(parse_key(&next(values, &mut index, flag)?)?),
            "--legacy-purpose-38" if !legacy_purpose_38 => legacy_purpose_38 = true,
            "--legacy-purpose-38" => {
                anyhow::bail!("--legacy-purpose-38 may be supplied only once")
            }
            "--replace" if !replace => replace = true,
            "--replace" => anyhow::bail!("--replace may be supplied only once"),
            _ => anyhow::bail!("unknown or incomplete option {flag:?}; use --help"),
        }
    }
    let root_key = root_key.context("missing --root-key; use --help")?;
    let bootstrap = bootstrap.context("missing --bootstrap; use --help")?;
    let output = output.context("missing --out; use --help")?;
    let expires = expires.context("missing --expires; use --help")?;
    ensure!(
        nostr_relays.len() <= control_proto::routes::MAX_NOSTR_RELAYS,
        "at most {} Nostr relays are allowed",
        control_proto::routes::MAX_NOSTR_RELAYS
    );
    ensure!(
        nostr_peer.is_some() == !nostr_relays.is_empty(),
        "Nostr requires --nostr-peer and 1-4 --nostr-relay values together"
    );
    ensure!(
        derp_urls.len() == derp_peers.len(),
        "each --derp-url requires a corresponding --derp-peer in the same order"
    );
    ensure!(
        derp_urls.len() <= control_proto::routes::MAX_DERP_RELAYS,
        "at most {} DERP relays are allowed",
        control_proto::routes::MAX_DERP_RELAYS
    );
    ensure!(
        !legacy_purpose_38 || derp_urls.len() <= 1,
        "purpose-38 profiles support at most one DERP pair"
    );
    ensure!(
        nostr_peer.is_some() || !derp_urls.is_empty(),
        "configure Nostr, DERP, or both"
    );
    Ok(Args {
        root_key,
        bootstrap,
        output,
        expires,
        nostr_peer,
        nostr_relays,
        derp_urls,
        derp_peers,
        legacy_purpose_38,
        replace,
    })
}

fn sign_profile(
    seed: &Key,
    root: &Key,
    bootstrap: &Bootstrap,
    expires: u64,
    nostr: Option<NostrRoute>,
    derp: Vec<DerpRoute>,
    legacy_purpose_38: bool,
    now: u64,
) -> Result<Vec<u8>> {
    ensure!(
        derp.len() <= control_proto::routes::MAX_DERP_RELAYS,
        "at most {} DERP relays are allowed",
        control_proto::routes::MAX_DERP_RELAYS
    );
    let config = RelayConfig {
        hub: bootstrap.hub,
        bootstrap_epoch: bootstrap.epoch,
        expires,
        nostr,
        derp,
    };
    let signed = if legacy_purpose_38 {
        ensure!(
            config.derp.len() <= 1,
            "purpose-38 profiles support at most one DERP pair"
        );
        RouteConfig {
            hub: config.hub,
            bootstrap_epoch: config.bootstrap_epoch,
            expires: config.expires,
            nostr: config.nostr,
            derp: config.derp.into_iter().next(),
        }
        .sign(seed)
    } else {
        config.sign(seed)
    }
    .map_err(|_| anyhow::anyhow!("could not encode route profile"))?;
    RelayConfig::verify_for(&signed, root, bootstrap, now).map_err(|_| {
        anyhow::anyhow!("route profile failed bootstrap, expiry, or relay validation")
    })?;
    Ok(signed)
}

fn next(values: &[String], index: &mut usize, flag: &str) -> Result<String> {
    let value = values
        .get(*index)
        .filter(|value| !value.starts_with('-'))
        .cloned()
        .with_context(|| format!("{flag} requires a value"))?;
    *index += 1;
    Ok(value)
}

fn set_once<T>(slot: &mut Option<T>, value: T, flag: &str) -> Result<()> {
    ensure!(slot.is_none(), "{flag} may be supplied only once");
    *slot = Some(value);
    Ok(())
}

fn parse_key(value: &str) -> Result<Key> {
    ensure!(
        value.len() == 64,
        "public keys must be exactly 64 hex digits"
    );
    let bytes = hex::decode(value).context("public key is not hexadecimal")?;
    bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("public key must contain exactly 32 bytes"))
}

fn read_root_seed(path: &Path) -> Result<Key> {
    let metadata = fs::symlink_metadata(path).context("inspect root-key file")?;
    ensure!(
        metadata.file_type().is_file(),
        "root-key path must be a regular file, not a symlink"
    );
    ensure!(
        metadata.permissions().mode() & 0o077 == 0,
        "root-key file must not be accessible by group or other users (chmod 600)"
    );
    ensure!(metadata.len() <= 256, "root-key file is unexpectedly large");
    let bytes = fs::read(path).context("read root-key file")?;
    let text = std::str::from_utf8(&bytes)
        .context("root-key file must contain 64 hex digits")?
        .trim();
    ensure!(
        text.len() == 64,
        "root-key file must contain exactly 64 hex digits"
    );
    let decoded = hex::decode(text).context("root-key file is not hexadecimal")?;
    decoded
        .try_into()
        .map_err(|_| anyhow::anyhow!("root-key file must contain exactly 32 bytes"))
}

fn read_regular_bounded(path: &Path, maximum: usize) -> Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path).context("inspect input file")?;
    ensure!(
        metadata.file_type().is_file(),
        "input path must be a regular file, not a symlink"
    );
    ensure!(
        metadata.len() <= maximum as u64,
        "input file exceeds its size limit"
    );
    let bytes = fs::read(path).context("read input file")?;
    ensure!(bytes.len() <= maximum, "input file exceeds its size limit");
    Ok(bytes)
}

fn write_profile_atomically(path: &Path, bytes: &[u8], replace: bool) -> Result<()> {
    ensure!(
        (69..=control_proto::MAX_FRAME).contains(&bytes.len()),
        "signed profile size is outside the protocol limit"
    );
    write_private_file_atomically(path, bytes, replace, false, "route profile")
}

fn write_route_bundle(
    route_path: &Path,
    signed_profile: &[u8],
    root_pin: &Key,
    signed_bootstrap: &[u8],
    replace: bool,
) -> Result<()> {
    let parent = route_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let root_pin_path = parent.join("bootstrap-root.pub");
    let bootstrap_path = parent.join("bootstrap.bin");
    ensure_private_file_installable(route_path, signed_profile, replace, false, "route profile")?;
    ensure_private_file_installable(
        &root_pin_path,
        root_pin,
        replace,
        true,
        "bootstrap signing pin",
    )?;
    ensure_private_file_installable(
        &bootstrap_path,
        signed_bootstrap,
        replace,
        true,
        "signed bootstrap",
    )?;
    write_private_auxiliary_atomically(&root_pin_path, root_pin, replace, "bootstrap signing pin")?;
    write_private_auxiliary_atomically(
        &bootstrap_path,
        signed_bootstrap,
        replace,
        "signed bootstrap",
    )?;
    write_profile_atomically(route_path, signed_profile, replace)?;
    Ok(())
}

fn write_private_auxiliary_atomically(
    path: &Path,
    bytes: &[u8],
    replace: bool,
    description: &str,
) -> Result<()> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= control_proto::MAX_FRAME,
        "{description} size is outside the protocol limit"
    );
    write_private_file_atomically(path, bytes, replace, true, description)
}

fn write_private_file_atomically(
    path: &Path,
    bytes: &[u8],
    replace: bool,
    allow_identical: bool,
    description: &str,
) -> Result<()> {
    if ensure_private_file_installable(path, bytes, replace, allow_identical, description)? {
        return Ok(());
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    ensure!(
        parent.is_dir(),
        "output parent directory must already exist"
    );
    let mut temporary =
        tempfile::NamedTempFile::new_in(parent).context("create temporary profile")?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    temporary
        .write_all(bytes)
        .context("write temporary profile")?;
    temporary
        .as_file()
        .sync_all()
        .context("sync temporary profile")?;
    if replace {
        temporary.persist(path).map_err(|error| {
            anyhow::anyhow!("atomically replace {description}: {}", error.error)
        })?;
    } else {
        temporary.persist_noclobber(path).map_err(|error| {
            anyhow::anyhow!(
                "atomically create {description} without overwriting: {}",
                error.error
            )
        })?;
    }
    let installed = fs::symlink_metadata(path).context("inspect installed profile")?;
    ensure!(
        installed.file_type().is_file(),
        "installed {description} is not a regular file"
    );
    ensure!(
        installed.permissions().mode() & 0o777 == 0o600,
        "installed {description} permissions are not 0600"
    );
    File::open(parent)?
        .sync_all()
        .context("sync output directory")?;
    Ok(())
}

fn ensure_private_file_installable(
    path: &Path,
    bytes: &[u8],
    replace: bool,
    allow_identical: bool,
    description: &str,
) -> Result<bool> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    ensure!(
        parent.is_dir(),
        "output parent directory must already exist"
    );
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(
                metadata.file_type().is_file(),
                "existing {description} must be a regular file"
            );
            if allow_identical && !replace {
                ensure!(
                    metadata.permissions().mode() & 0o777 == 0o600,
                    "existing {description} permissions are not 0600"
                );
                ensure!(
                    fs::read(path)? == bytes,
                    "existing {description} differs; pass --replace to update it"
                );
                Ok(true)
            } else {
                ensure!(replace, "{description} exists; pass --replace to update it");
                Ok(false)
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn unix_time() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before Unix epoch")?
        .as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use control_proto::Site;
    use std::os::unix::fs::PermissionsExt;

    fn test_bootstrap(root: &Key) -> (Bootstrap, Vec<u8>) {
        let bootstrap = Bootstrap {
            epoch: 9,
            expires: 20_000,
            hub: [0x44; 32],
            primary: Site {
                onion_id: [0x55; 32],
                lease_key: [0x66; 32],
            },
            standby: None,
        };
        let signed = bootstrap.sign(root).unwrap();
        (bootstrap, signed)
    }

    fn route_config() -> (Option<NostrRoute>, Vec<DerpRoute>) {
        (
            Some(NostrRoute {
                peer: [0x77; 32],
                relays: vec!["wss://relay.example".to_owned()],
            }),
            vec![
                DerpRoute {
                    url: "https://derp.example/derp".to_owned(),
                    peer: [0x88; 32],
                },
                DerpRoute {
                    url: "https://derp-backup.example/derp".to_owned(),
                    peer: [0x89; 32],
                },
            ],
        )
    }

    #[test]
    fn new_profile_uses_purpose_39_and_binds_multiple_relays_to_bootstrap() {
        let seed = [0x11; 32];
        let (bootstrap, signed_bootstrap) = test_bootstrap(&seed);
        let (nostr, derp) = route_config();
        let signed = sign_profile(
            &seed,
            &public(&seed),
            &bootstrap,
            10_000,
            nostr.clone(),
            derp.clone(),
            false,
            1_000,
        )
        .unwrap();
        assert_eq!(signed.get(4), Some(&RelayConfig::PURPOSE));
        let verified = RelayConfig::verify_for(&signed, &public(&seed), &bootstrap, 1_000).unwrap();
        assert!(
            RelayConfig::verify_for(&signed, &public(&[0x16; 32]), &bootstrap, 1_000).is_err(),
            "route profiles are verified against the supplied trusted root"
        );
        assert_eq!(
            verified,
            RelayConfig {
                hub: bootstrap.hub,
                bootstrap_epoch: bootstrap.epoch,
                expires: 10_000,
                nostr,
                derp,
            }
        );
        let verified_bootstrap = Bootstrap::verify(&signed_bootstrap, &public(&seed)).unwrap();
        assert_eq!(verified_bootstrap.hub, bootstrap.hub);
        assert_eq!(verified_bootstrap.epoch, bootstrap.epoch);
    }

    #[test]
    fn legacy_purpose_38_output_remains_readable_as_a_one_derp_relay_config() {
        let seed = [0x14; 32];
        let (bootstrap, _) = test_bootstrap(&seed);
        let (nostr, mut derp) = route_config();
        derp.truncate(1);
        let signed = sign_profile(
            &seed,
            &public(&seed),
            &bootstrap,
            10_000,
            nostr.clone(),
            derp.clone(),
            true,
            1_000,
        )
        .unwrap();
        assert_eq!(signed.get(4), Some(&RouteConfig::PURPOSE));
        assert_eq!(
            RelayConfig::verify_for(&signed, &public(&seed), &bootstrap, 1_000).unwrap(),
            RelayConfig {
                hub: bootstrap.hub,
                bootstrap_epoch: bootstrap.epoch,
                expires: 10_000,
                nostr,
                derp,
            }
        );
    }

    #[test]
    fn profile_rejects_wrong_root_epoch_expiry_and_expiry_at_now() {
        let seed = [0x12; 32];
        let wrong_root = [0x13; 32];
        let (bootstrap, signed_bootstrap) = test_bootstrap(&seed);
        assert!(Bootstrap::verify(&signed_bootstrap, &public(&wrong_root)).is_err());

        let (nostr, derp) = route_config();
        let wrong_epoch = RelayConfig {
            hub: bootstrap.hub,
            bootstrap_epoch: bootstrap.epoch + 1,
            expires: 10_000,
            nostr: nostr.clone(),
            derp: derp.clone(),
        }
        .sign(&seed)
        .unwrap();
        assert!(RelayConfig::verify_for(&wrong_epoch, &public(&seed), &bootstrap, 1_000).is_err());

        let too_late = RelayConfig {
            hub: bootstrap.hub,
            bootstrap_epoch: bootstrap.epoch,
            expires: bootstrap.expires + 1,
            nostr,
            derp,
        }
        .sign(&seed)
        .unwrap();
        assert!(RelayConfig::verify_for(&too_late, &public(&seed), &bootstrap, 1_000).is_err());

        let signed = sign_profile(
            &seed,
            &public(&seed),
            &bootstrap,
            1_000,
            Some(NostrRoute {
                peer: [0x77; 32],
                relays: vec!["wss://relay.example".to_owned()],
            }),
            vec![],
            false,
            1_000,
        );
        assert!(signed.is_err(), "expiry equal to now is rejected");
    }

    #[test]
    fn each_nostr_and_derp_entry_is_validated_before_signing() {
        let seed = [0x15; 32];
        let (bootstrap, _) = test_bootstrap(&seed);
        let nostr = Some(NostrRoute {
            peer: [0x77; 32],
            relays: vec!["wss://relay.example".to_owned()],
        });
        let valid_derp = DerpRoute {
            url: "https://derp.example/derp".to_owned(),
            peer: [0x88; 32],
        };
        let invalid_cases = [
            vec![
                valid_derp.clone(),
                DerpRoute {
                    url: "http://derp-bad.example/derp".to_owned(),
                    peer: [0x89; 32],
                },
            ],
            vec![
                valid_derp.clone(),
                DerpRoute {
                    url: valid_derp.url.clone(),
                    peer: [0x89; 32],
                },
            ],
            vec![
                valid_derp.clone(),
                DerpRoute {
                    url: "https://derp-zero.example/derp".to_owned(),
                    peer: [0; 32],
                },
            ],
            vec![
                valid_derp.clone(),
                DerpRoute {
                    url: "https://derp-hub.example/derp".to_owned(),
                    peer: bootstrap.hub,
                },
            ],
        ];
        for derp in invalid_cases {
            assert!(
                sign_profile(
                    &seed,
                    &public(&seed),
                    &bootstrap,
                    10_000,
                    nostr.clone(),
                    derp,
                    false,
                    1_000,
                )
                .is_err(),
                "invalid later DERP entry is rejected"
            );
        }
        assert!(
            sign_profile(
                &seed,
                &public(&seed),
                &bootstrap,
                10_000,
                Some(NostrRoute {
                    peer: [0x77; 32],
                    relays: vec![
                        "wss://relay.example".to_owned(),
                        "wss://relay.example".to_owned()
                    ],
                }),
                vec![valid_derp.clone()],
                false,
                1_000,
            )
            .is_err(),
            "duplicate Nostr entries are rejected"
        );
        assert!(
            sign_profile(
                &seed,
                &public(&seed),
                &bootstrap,
                10_000,
                Some(NostrRoute {
                    peer: [0x77; 32],
                    relays: vec!["ws://insecure.example".to_owned()],
                }),
                vec![valid_derp],
                false,
                1_000,
            )
            .is_err(),
            "invalid Nostr entries are rejected"
        );
    }

    #[test]
    fn parser_requires_complete_route_fields_and_bounds_relays() {
        let base = [
            "--root-key",
            "root.key",
            "--bootstrap",
            "bootstrap.bin",
            "--out",
            "routes.bin",
            "--expires",
            "1000",
        ];
        let values = base
            .iter()
            .map(|item| (*item).to_owned())
            .collect::<Vec<_>>();
        assert!(
            parse_args(&values).is_err(),
            "at least one relay route is required"
        );

        let mut partial = values.clone();
        partial.extend([
            "--derp-url".to_owned(),
            "https://derp.example/derp".to_owned(),
        ]);
        assert!(parse_args(&partial).is_err(), "DERP requires its peer key");

        let mut too_many_derp = values.clone();
        for index in 0..=control_proto::routes::MAX_DERP_RELAYS {
            too_many_derp.extend([
                "--derp-url".to_owned(),
                format!("https://derp-{index}.example/derp"),
                "--derp-peer".to_owned(),
                hex::encode([index as u8 + 1; 32]),
            ]);
        }
        assert!(
            parse_args(&too_many_derp).is_err(),
            "DERP fanout is bounded"
        );

        let mut mismatched = values.clone();
        mismatched.extend([
            "--derp-url".to_owned(),
            "https://derp.example/derp".to_owned(),
            "--derp-peer".to_owned(),
            hex::encode([1; 32]),
            "--derp-peer".to_owned(),
            hex::encode([2; 32]),
        ]);
        assert!(parse_args(&mismatched).is_err(), "DERP pairs must match");

        let mut legacy_multiple = values.clone();
        legacy_multiple.extend(["--legacy-purpose-38".to_owned()]);
        for index in 0..2 {
            legacy_multiple.extend([
                "--derp-url".to_owned(),
                format!("https://derp-{index}.example/derp"),
                "--derp-peer".to_owned(),
                hex::encode([index as u8 + 1; 32]),
            ]);
        }
        assert!(
            parse_args(&legacy_multiple).is_err(),
            "legacy profiles accept at most one DERP pair"
        );

        let mut too_many = values.clone();
        too_many.extend(["--nostr-peer".to_owned(), hex::encode([1; 32])]);
        for _ in 0..=control_proto::routes::MAX_NOSTR_RELAYS {
            too_many.extend(["--nostr-relay".to_owned(), "wss://relay.example".to_owned()]);
        }
        assert!(parse_args(&too_many).is_err(), "relay fanout is bounded");

        let mut max_nostr = values.clone();
        max_nostr.extend(["--nostr-peer".to_owned(), hex::encode([1; 32])]);
        for index in 0..control_proto::routes::MAX_NOSTR_RELAYS {
            max_nostr.extend([
                "--nostr-relay".to_owned(),
                format!("wss://relay-{index}.example"),
            ]);
        }
        assert!(
            parse_args(&max_nostr).is_ok(),
            "the Nostr maximum is accepted"
        );

        let mut max_derp = values;
        for index in 0..control_proto::routes::MAX_DERP_RELAYS {
            max_derp.extend([
                "--derp-url".to_owned(),
                format!("https://derp-{index}.example/derp"),
                "--derp-peer".to_owned(),
                hex::encode([index as u8 + 1; 32]),
            ]);
        }
        assert!(
            parse_args(&max_derp).is_ok(),
            "the DERP maximum is accepted"
        );
    }

    #[test]
    fn root_key_file_is_private_and_exactly_encoded() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("root.key");
        fs::write(&path, hex::encode([0x21; 32])).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_root_seed(&path).unwrap(), [0x21; 32]);

        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(
            read_root_seed(&path).is_err(),
            "group-readable signing seeds are rejected"
        );
    }

    #[test]
    fn profile_write_is_private_atomic_and_no_clobber_by_default() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("routes.bin");
        let first = [7; 69];
        let second = [8; 69];
        write_profile_atomically(&path, &first, false).unwrap();
        assert_eq!(fs::read(&path).unwrap(), first);
        assert_eq!(
            fs::symlink_metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(write_profile_atomically(&path, &second, false).is_err());
        assert_eq!(
            fs::read(&path).unwrap(),
            first,
            "failed create preserves old profile"
        );
        write_profile_atomically(&path, &second, true).unwrap();
        assert_eq!(fs::read(&path).unwrap(), second);
        assert_eq!(
            fs::symlink_metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn bootstrap_verification_files_are_private_and_repeatable() {
        let directory = tempfile::tempdir().unwrap();
        let root_path = directory.path().join("bootstrap-root.pub");
        let bootstrap_path = directory.path().join("bootstrap.bin");
        let root = [0x31; 32];
        let bootstrap = [0x42; 128];

        write_private_auxiliary_atomically(&root_path, &root, false, "bootstrap signing pin")
            .unwrap();
        write_private_auxiliary_atomically(&bootstrap_path, &bootstrap, false, "signed bootstrap")
            .unwrap();
        assert_eq!(fs::read(&root_path).unwrap(), root);
        assert_eq!(fs::read(&bootstrap_path).unwrap(), bootstrap);
        for path in [&root_path, &bootstrap_path] {
            assert_eq!(
                fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        write_private_auxiliary_atomically(&root_path, &root, false, "bootstrap signing pin")
            .unwrap();
        assert!(
            write_private_auxiliary_atomically(
                &root_path,
                &[0x51; 32],
                false,
                "bootstrap signing pin",
            )
            .is_err()
        );
        assert_eq!(fs::read(&root_path).unwrap(), root);

        let replacement = [0x53; 32];
        write_private_auxiliary_atomically(&root_path, &replacement, true, "bootstrap signing pin")
            .unwrap();
        assert_eq!(fs::read(&root_path).unwrap(), replacement);
    }

    #[test]
    fn route_bundle_binds_the_signed_bootstrap_and_root_pin() {
        let directory = tempfile::tempdir().unwrap();
        let route_path = directory.path().join("routes.bin");
        let seed = [0x11; 32];
        let root = public(&seed);
        let (bootstrap, signed_bootstrap) = test_bootstrap(&seed);
        let nostr = Some(NostrRoute {
            peer: [0x77; 32],
            relays: vec!["wss://relay.example".to_owned()],
        });
        let first = sign_profile(
            &seed,
            &root,
            &bootstrap,
            10_000,
            nostr.clone(),
            Vec::new(),
            false,
            1_000,
        )
        .unwrap();

        write_route_bundle(&route_path, &first, &root, &signed_bootstrap, false).unwrap();
        let root_pin_path = directory.path().join("bootstrap-root.pub");
        let bootstrap_path = directory.path().join("bootstrap.bin");
        assert_eq!(fs::read(&route_path).unwrap(), first);
        assert_eq!(fs::read(&root_pin_path).unwrap(), root);
        assert_eq!(fs::read(&bootstrap_path).unwrap(), signed_bootstrap);
        let verified_bootstrap =
            Bootstrap::verify(&fs::read(&bootstrap_path).unwrap(), &root).unwrap();
        assert_eq!(verified_bootstrap.hub, bootstrap.hub);
        assert_eq!(verified_bootstrap.epoch, bootstrap.epoch);
        for path in [&route_path, &root_pin_path, &bootstrap_path] {
            assert_eq!(
                fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        let replacement = sign_profile(
            &seed,
            &root,
            &bootstrap,
            9_000,
            nostr,
            Vec::new(),
            false,
            1_000,
        )
        .unwrap();
        assert!(
            write_route_bundle(&route_path, &replacement, &root, &signed_bootstrap, false).is_err()
        );
        assert_eq!(fs::read(&route_path).unwrap(), first);
        write_route_bundle(&route_path, &replacement, &root, &signed_bootstrap, true).unwrap();
        assert_eq!(fs::read(&route_path).unwrap(), replacement);
    }
}
