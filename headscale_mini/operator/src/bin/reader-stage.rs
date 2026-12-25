//! Construct a private deployment in an unpublished directory. No network,
//! no overwrites, no shared user secrets, no root. Keep the registry and the
//! hub's permanent keys across upgrades.
#![forbid(unsafe_code)]
use anyhow::{Context, Result, ensure};
use reader_operator::{
    disk::{Guest, save_json, sync},
    package,
    sign::{command, read_hash},
};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

fn gate(path: &Path) -> Result<Value> {
    Ok(serde_json::from_reader(File::open(path)?)?)
}

fn checked(dir: &Path) -> Result<()> {
    command(Command::new("/usr/bin/sha256sum").current_dir(dir).args([
        "--strict",
        "-c",
        "SHA256SUMS",
    ]))?;
    Ok(())
}

fn install(file: &Path, dest: &Path, mode: u32) -> Result<()> {
    ensure!(file.metadata()?.is_file(), "missing release file");
    fs::copy(file, dest)?;
    fs::set_permissions(dest, fs::Permissions::from_mode(mode))?;
    File::open(dest)?.sync_all()?;
    ensure!(read_hash(dest)? == read_hash(file)?, "copy differed");
    Ok(())
}

fn hermit_network(tap: &str, address: &str, prefix: &str, gateway: &str) -> Result<()> {
    ensure!(
        (1..=15).contains(&tap.len())
            && tap
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')),
        "invalid Hermit TAP name"
    );
    let address: std::net::Ipv4Addr = address.parse().context("invalid Hermit IPv4 address")?;
    let gateway: std::net::Ipv4Addr = gateway.parse().context("invalid Hermit IPv4 gateway")?;
    let prefix: u8 = prefix.parse().context("invalid Hermit IPv4 prefix")?;
    ensure!(
        (1..=32).contains(&prefix)
            && (address.is_private() || address.is_loopback())
            && (gateway.is_private() || gateway.is_loopback())
            && address != gateway,
        "invalid private Hermit network"
    );
    Ok(())
}

fn stage_hermit(args: &[PathBuf]) -> Result<()> {
    let [
        dest,
        release,
        admin,
        arti_probe,
        mint,
        snapshot,
        manifest,
        initial,
        tap,
        ip,
        prefix,
        gateway,
    ] = args
    else {
        anyhow::bail!(
            "reader-stage --hermit-single-guest NEW_BASE HERMIt_RELEASE ADMIN ARTI_PROBE MINT SNAPSHOT SHA256 ENDPOINT TAP IP PREFIX GATEWAY"
        )
    };
    let endpoint: std::net::SocketAddr = initial.to_str().context("endpoint")?.parse()?;
    ensure!(endpoint.port() == 51820, "invalid initial port");
    hermit_network(
        tap.to_str().context("TAP name")?,
        ip.to_str().context("guest IP")?,
        prefix.to_str().context("guest prefix")?,
        gateway.to_str().context("guest gateway")?,
    )?;
    ensure!(
        !dest.try_exists()?,
        "refusing to replace an existing deployment"
    );
    checked(release)?;
    ensure!(
        read_hash(&snapshot.join("manifest.bin"))? == manifest.to_str().context("digest")?,
        "snapshot pin mismatch"
    );

    let stage = tempfile::Builder::new()
        .prefix(".install-hermit-")
        .tempdir_in(dest.parent().context("new base parent")?)?;
    let base = stage.path();
    fs::set_permissions(base, fs::Permissions::from_mode(0o700))?;
    let bin = base.join("bin");
    fs::create_dir(&bin)?;
    fs::create_dir(base.join("apks"))?;
    let state = base.join("hermit-state");
    fs::create_dir(&state)?;
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700))?;
    let reader = state.join("reader");
    fs::create_dir(&reader)?;
    fs::set_permissions(&reader, fs::Permissions::from_mode(0o700))?;

    for leaf in package::binaries_for(package::Mode::HermitSingleGuest) {
        let dest = bin.join(leaf);
        match leaf {
            "reader-runtime" | "reader-operator" => {
                install(&std::env::current_exe()?.with_file_name(leaf), &dest, 0o500)?;
            }
            "mint" => install(mint, &dest, 0o500)?,
            _ => install(&release.join(leaf), &dest, 0o500)?,
        }
    }

    let hub_keys = reader.join("hub");
    let node = String::from_utf8(command(Command::new(admin).arg("hub-init").arg(&hub_keys))?)?;
    command(Command::new(admin).arg("init").arg(&reader))?;
    let mint_bin = bin.join("mint");
    command(
        Command::new(&mint_bin)
            .arg("new-root")
            .arg(base.join("signing-root")),
    )?;
    // The test anchor has no private half and remains present after the final
    // invitation/device is revoked, so restricted discovery cannot become open.
    let transient = base.join("transient-discovery-key");
    let discovery = String::from_utf8(command(
        Command::new(&mint_bin).arg("new-discovery").arg(&transient),
    )?)?;
    fs::remove_file(transient)?;
    let sync_bind = format!("{}:9000", ip.to_str().context("guest IP")?);
    let sync_hub = format!("{}:51820", ip.to_str().context("guest IP")?);
    let config = json!({
        "hub_key": node.trim(),
        "endpoint": endpoint,
        "sync_bind": sync_bind,
        "sync_hub": sync_hub,
        "discovery": [discovery.trim()]
    });
    reader_operator::disk::save_json(&reader.join("config.json"), &config)?;
    command(
        Command::new(admin)
            .arg("pair-hub")
            .arg(&reader)
            .arg(&hub_keys),
    )?;
    command(
        Command::new(&arti_probe)
            .arg("provision-onion")
            .arg(&reader),
    )?;
    command(Command::new(admin).arg("check").arg(&reader))?;
    command(
        Command::new(admin)
            .arg("check-pair")
            .arg(&reader)
            .arg(&hub_keys),
    )?;
    let slots = state.join("reader.slots");
    command(Command::new(admin).arg("pack-raw").arg(&reader).arg(&slots))?;
    ensure!(
        slots.metadata()?.len() == 64 * 1024 * 1024,
        "invalid Hermit recovery image"
    );
    File::open(&state)?.sync_all()?;

    let mut files = serde_json::Map::new();
    for leaf in package::binaries_for(package::Mode::HermitSingleGuest) {
        files.insert(leaf.to_owned(), Value::String(read_hash(&bin.join(leaf))?));
    }
    save_json(
        &base.join("runtime.json"),
        &json!({
            "device": "br0",
            "reflectors": [],
            "snapshot": snapshot.canonicalize()?,
            "corpus_pin": manifest,
            "manifest_pin": manifest,
            "files": files,
            "hermit": true,
            "single_guest": true,
            "hermit_state": "hermit-state",
            "tap": tap,
            "hermit_ip": ip,
            "hermit_prefix": prefix,
            "hermit_gateway": gateway
        }),
    )?;
    sync(base)?;
    ensure!(!dest.try_exists()?, "destination concurrently created");
    fs::rename(base, dest)?;
    sync(dest.parent().context("missing parent")?)?;
    println!(
        "Verified one Hermit ELF, private state, restricted onion identity and read-only snapshot pin"
    );
    Ok(())
}

fn stage_asterinas(args: &[PathBuf]) -> Result<()> {
    let [
        dest,
        candidate,
        build,
        hub,
        mint,
        snapshot,
        manifest,
        initial,
    ] = args.as_slice()
    else {
        anyhow::bail!(
            "reader-stage NEW_BASE CANDIDATE BUILD HUB_RELEASE MINT SNAPSHOT SHA256 INITIAL_IP:51820"
        )
    };
    let endpoint: std::net::SocketAddr = initial.to_str().context("endpoint")?.parse()?;
    ensure!(endpoint.port() == 51820, "invalid initial port");
    ensure!(
        !dest.try_exists()?,
        "refusing to replace an existing deployment"
    );
    let release = candidate.join("release-test");
    let image = candidate.join("image");
    let root = release.join("rootfs.pzfs");
    let pin = fs::read_to_string(release.join("manifest.sha256"))?;
    let corpus_pin = manifest.to_str().context("digest")?;
    let g = gate(&release.join("root-checks.json"))?;
    let offline = gate(&candidate.join("probe/boots/offline-boot.json"))?;
    checked(&image)?;
    checked(build)?;
    checked(hub)?;
    ensure!(
        g["boots"] == 7
            && offline["boots"] == 2
            && g["ext2_check"] == true
            && offline["ext2_check"] == true
            && g["snapshot_bytes_preserved"] == true
            && g["replacement_rejected"] == true
            && g["manifest_tamper_rejected"] == true
            && g["manifest_sha256"] == pin.trim()
            && g["root_sha256"] == read_hash(&root)?
            && g["kernel_sha256"] == read_hash(&image.join("vmlinux"))?
            && g["kernel_sha256"] == offline["kernel_sha256"]
            && g["broker_sha256"] == read_hash(&build.join("asterinas"))?
            && g["broker_sha256"] == read_hash(&image.join("bin/headscale_mini"))?,
        "incomplete Asterinas gates"
    );
    ensure!(
        read_hash(&snapshot.join("manifest.bin"))? == corpus_pin,
        "snapshot pin mismatch"
    );
    let stage = tempfile::Builder::new()
        .prefix(".install-")
        .tempdir_in(dest.parent().context("new base parent")?)?;
    let base = stage.path();
    fs::set_permissions(base, fs::Permissions::from_mode(0o700))?;
    let bin = base.join("bin");
    fs::create_dir(&bin)?;
    fs::create_dir(base.join("apks"))?;
    let hermit = hub.join("reader-hermit-wg-hub").is_file();
    for (src, name) in [
        (image.join("bin/firecracker"), "firecracker"),
        (build.join("asterinas"), "asterinas"),
        (mint.clone(), "mint"),
    ] {
        install(&src, &bin.join(name), 0o500)?;
    }
    install(&root, &base.join("rootfs.pzfs"), 0o400)?;
    install(&image.join("vmlinux"), &base.join("vmlinux"), 0o400)?;
    let mut files = json!({"rootfs.pzfs":g["root_sha256"],"vmlinux":g["kernel_sha256"]});
    for leaf in package::binaries(hermit) {
        let dest = bin.join(leaf);
        match leaf {
            "firecracker" | "asterinas" | "mint" => {}
            "reader-runtime" | "reader-operator" => {
                install(&std::env::current_exe()?.with_file_name(leaf), &dest, 0o500)?;
            }
            _ => install(&hub.join(leaf), &dest, 0o500)?,
        }
        files[leaf] = Value::String(read_hash(&dest)?);
    }
    save_json(
        &base.join("runtime.json"),
        &json!({
            "device":"br0", "reflectors":["162.159.207.0:3478","[2606:4700:49::]:3478"],
            "snapshot": snapshot.canonicalize()?, "corpus_pin":corpus_pin, "manifest_pin":pin.trim(),
            "files":files,"hermit":hermit
        }),
    )?;
    {
        let guest = Guest::fresh(base)?;
        let keys = base.join("keys");
        let admin = &guest.admin;
        let root = &guest.reader;
        let mint = bin.join("mint");
        let node = String::from_utf8(command(Command::new(admin).arg("hub-init").arg(&keys))?)?;
        command(Command::new(admin).arg("init").arg(root))?;
        command(
            Command::new(&mint)
                .arg("new-root")
                .arg(base.join("signing-root")),
        )?;
        // Arti requires at least one authorized discovery key. This anchor
        // has no surviving private half or invite, including after revocation
        // of the last reader. Discovery therefore never becomes unrestricted.
        let dummy = guest.tmp.join("transient");
        let desc = String::from_utf8(command(
            Command::new(&mint).arg("new-discovery").arg(&dummy),
        )?)?;
        fs::remove_file(dummy)?;
        let cfg = json!({"hub_key":node.trim(),"endpoint":endpoint,"sync_bind":"10.0.2.15:9000",
                        "sync_hub":"10.0.2.2:51820","discovery":[desc.trim()]});
        save_json(&root.join("config.json"), &cfg)?;
        for action in ["pair-hub", "check-pair"] {
            command(Command::new(admin).arg(action).arg(root).arg(&keys))?;
        }
        command(
            Command::new(build.join("arti-probe"))
                .arg("provision-onion")
                .arg(root),
        )?;
        command(Command::new(admin).arg("check").arg(root))?;
        reader_operator::live::provision(&guest)?;
        let disk = guest.prepare()?;
        guest.switch(&disk)?;
    }
    {
        let check = Guest::open(base)?;
        let list = command(
            Command::new(check.admin)
                .arg("list-serials")
                .arg(check.reader),
        )?;
        ensure!(
            serde_json::from_slice::<Value>(&list)? == json!([]),
            "unexpected devices"
        );
    }
    sync(base)?;
    ensure!(!dest.try_exists()?, "destination concurrently created");
    fs::rename(base, dest)?;
    sync(dest.parent().context("missing parent")?)?;
    println!("Verified pinned guest, fresh hub pairing, restricted discovery and empty registry");
    Ok(())
}

fn main() -> Result<()> {
    let args = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    if args
        .first()
        .is_some_and(|arg| arg == "--hermit-single-guest")
    {
        stage_hermit(&args[1..])
    } else {
        stage_asterinas(&args)
    }
}

#[cfg(test)]
mod hermit_stage_tests {
    use super::*;

    #[test]
    fn hermit_network_requires_private_ipv4_and_valid_tap() {
        assert!(hermit_network("reader-hermit0", "10.0.5.3", "24", "10.0.5.1").is_ok());
        assert!(hermit_network("reader-hermit0", "203.0.113.2", "24", "10.0.5.1").is_err());
        assert!(hermit_network("reader-hermit0", "10.0.5.3", "33", "10.0.5.1").is_err());
        assert!(hermit_network("reader-hermit0-too-long", "10.0.5.3", "24", "10.0.5.1").is_err());
        assert!(hermit_network("reader/hermit", "10.0.5.3", "24", "10.0.5.1").is_err());
    }
}
