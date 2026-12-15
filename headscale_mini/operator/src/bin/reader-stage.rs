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

fn main() -> Result<()> {
    let args = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .collect::<Vec<_>>();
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
