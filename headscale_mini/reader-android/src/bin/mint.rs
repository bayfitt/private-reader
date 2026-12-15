//! Private operator tool. Secret inputs are files. "prepare" sends its result
//! exclusively to the owning console's pipe, never to a terminal or journal.
use anyhow::{Context, Result, bail, ensure};
use control_proto::{Bootstrap, Key, Site};
use reader_wire::bootstrap::{Pairing, check_endpoints, key};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::Write,
    net::SocketAddr,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};
use tor_hscrypto::pk::HsId;
use zeroize::Zeroizing;

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}
fn private(path: &Path) -> Result<Zeroizing<Key>> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() == 32 && meta.mode() & 0o077 == 0,
        "expected private 32-byte key file"
    );
    Ok(Zeroizing::new(
        fs::read(path)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("key length"))?,
    ))
}
fn descriptor(k: Key) -> String {
    let pk = x25519_dalek::x25519(k, x25519_dalek::X25519_BASEPOINT_BYTES);
    format!(
        "descriptor:x25519:{}",
        data_encoding::BASE32_NOPAD.encode(&pk).to_lowercase()
    )
}
fn admin(bin: &str, action: &str, dir: &Path) -> Result<Zeroizing<String>> {
    let result = Command::new(bin).arg(action).arg(dir).output()?;
    ensure!(result.status.success(), "offline broker {action} failed");
    Ok(Zeroizing::new(
        String::from_utf8(result.stdout).map_err(|_| anyhow::anyhow!("invalid broker response"))?,
    ))
}

fn paths() -> Result<control_proto::punch::Paths> {
    let mut servers = control_proto::punch::Paths::default();
    if let Some(raw) = std::env::var_os("READER_STUN_SERVERS") {
        for target in raw.to_str().context("invalid STUN setting")?.split(',') {
            servers
                .add(target.trim().parse()?)
                .map_err(|_| anyhow::anyhow!("expected one public STUN endpoint per family"))?;
        }
    }
    Ok(servers)
}

#[derive(serde::Deserialize)]
struct SiteIdentity {
    hub: String,
    onion: String,
    lease_key: String,
}

#[derive(serde::Serialize)]
struct Prepared<'a> {
    digest: [u8; 32],
    descriptor: String,
    code: &'a str,
}

fn prepare(site: &Path, root: &Path, epoch: u64, addresses: &[String], now: u64) -> Result<()> {
    use std::io::IsTerminal;
    ensure!(
        !std::io::stdout().is_terminal(),
        "private output pipe required"
    );
    let identity: SiteIdentity = serde_json::from_slice(&fs::read(site)?)?;
    let onion: HsId = identity.onion.parse()?;
    let profile = Bootstrap {
        epoch,
        expires: now.checked_add(365 * 86400).context("clock overflow")?,
        hub: key(&identity.hub)?,
        primary: Site {
            onion_id: onion.into(),
            lease_key: key(&identity.lease_key)?,
        },
        standby: None,
    };
    let seed = private(root)?;
    let mut token = Zeroizing::new([0u8; 32]);
    let mut discovery = Zeroizing::new([0u8; 32]);
    for dst in [&mut token, &mut discovery] {
        getrandom::fill(&mut **dst).map_err(|_| anyhow::anyhow!("OS randomness"))?;
    }
    let endpoints = addresses
        .iter()
        .map(|s| s.parse())
        .collect::<Result<Vec<_>, _>>()?;
    let pair =
        Pairing::issue_with_servers(&seed, profile, *discovery, *token, endpoints, paths()?)?;
    pair.validate_new(None, now)?;
    let encoded = Zeroizing::new(hex::encode(*token));
    let digest = Sha256::new()
        .chain_update(b"reader-")
        .chain_update(encoded.as_bytes())
        .finalize()
        .into();
    let code = Zeroizing::new(pair.uri()?);
    let verified = Pairing::parse(&code)?;
    ensure!(
        verified.serial() == pair.serial(),
        "failed invitation verification"
    );
    serde_json::to_writer(
        std::io::stdout().lock(),
        &Prepared {
            digest,
            descriptor: descriptor(*discovery),
            code: &code,
        },
    )?;
    Ok(())
}
fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    match args.as_slice() {
        [cmd, site, root, epoch, addresses @ ..] if cmd == "prepare" => {
            prepare(
                Path::new(site),
                Path::new(root),
                epoch.parse()?,
                addresses,
                now,
            )?;
        }
        [cmd, file] if cmd == "new-root" || cmd == "new-discovery" => {
            let mut k = Zeroizing::new([0u8; 32]);
            getrandom::fill(&mut *k).map_err(|_| anyhow::anyhow!("OS randomness"))?;
            write_new(Path::new(file), &*k)?;
            if cmd == "new-discovery" {
                println!("{}", descriptor(*k));
            }
        }
        [cmd, file] if cmd == "public-root" => {
            let seed = private(Path::new(file))?;
            println!("{}", hex::encode(control_proto::public(&seed)));
        }
        [cmd, file] if cmd == "check" => {
            let bundle = Zeroizing::new(fs::read_to_string(file)?);
            let p = Pairing::parse(&bundle)?;
            p.validate_new(None, now)?;
        }
        [cmd, bin, broker, root, epoch, output, addresses @ ..] if cmd == "issue" => {
            let dir = Path::new(broker);
            let dest = Path::new(output);
            let seed = private(Path::new(root))?;
            // The restricted-discovery private key belongs only to this
            // install. It is never shared with a previous or subsequent APK.
            let mut discovery = Zeroizing::new([0u8; 32]);
            getrandom::fill(&mut *discovery).map_err(|_| anyhow::anyhow!("OS randomness"))?;
            let epoch = epoch.parse::<u64>()?;
            ensure!(epoch > 0, "epoch starts at 1");
            let endpoints = addresses
                .iter()
                .map(|s| s.parse::<SocketAddr>())
                .collect::<Result<Vec<_>, _>>()?;
            check_endpoints(&endpoints)?;
            let servers = paths()?;
            let cfg: serde_json::Value =
                serde_json::from_slice(&fs::read(dir.join("config.json"))?)?;
            let hub = key(cfg["hub_key"]
                .as_str()
                .and_then(|s| s.strip_prefix("nodekey:"))
                .context("hub_key")?)?;
            let onion: HsId = fs::read_to_string(dir.join("hostname"))?
                .trim()
                .parse()
                .map_err(|_| anyhow::anyhow!("invalid onion hostname"))?;
            let lease_key = key(admin(bin, "public", dir)?.trim())?;
            let profile = Bootstrap {
                epoch,
                expires: now + 365 * 86400,
                hub,
                primary: Site {
                    onion_id: onion.into(),
                    lease_key,
                },
                standby: None,
            };
            // Refuse existing destinations before consuming an invitation slot.
            DirBuilder::new().mode(0o700).create(dest)?;
            let issued = Command::new(bin)
                .arg("issue-reader")
                .arg(dir)
                .arg(descriptor(*discovery))
                .output()?;
            ensure!(
                issued.status.success(),
                "broker declined one-time enrollment"
            );
            let raw = Zeroizing::new(
                String::from_utf8(issued.stdout)
                    .map_err(|_| anyhow::anyhow!("bad broker response"))?,
            );
            let token = key(raw
                .trim()
                .strip_prefix("reader-")
                .context("bad broker token")?)?;
            let pairing =
                Pairing::issue_with_servers(&seed, profile, *discovery, token, endpoints, servers)?;
            pairing.validate_new(None, now)?;
            write_new(
                &dest.join("bootstrap.json"),
                &Zeroizing::new(pairing.json()?),
            )?;
            write_new(
                &dest.join("invite.uri"),
                Zeroizing::new(pairing.uri()?).as_bytes(),
            )?;
            fs::File::open(dest)?.sync_all()?;
        }
        _ => bail!(
            "usage: mint new-root FILE | new-discovery FILE | check BUNDLE | prepare SITE ROOT_FILE EPOCH ENDPOINT... | issue ADMIN BROKER ROOT_FILE EPOCH NEW_OUTPUT_DIR [V6]:51820 V4:51820"
        ),
    }
    Ok(())
}
