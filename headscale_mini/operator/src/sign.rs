//! The only package input accepted here is an installed, digest-pinned
//! template. No HTTP parameters supply filenames, APK content or commands.
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub host: String,
    pub live: bool,
    pub epoch: u64,
    pub template_sha256: String,
    pub cert_sha256: String,
    pub build_tools: PathBuf,
    pub signing: PathBuf,
}

pub fn read_hash(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut digest = Sha256::new();
    io::copy(&mut file, &mut digest)?;
    Ok(hex::encode(digest.finalize()))
}

pub fn command(cmd: &mut Command) -> Result<Vec<u8>> {
    run(cmd, None)
}

pub fn run(cmd: &mut Command, reflectors: Option<&str>) -> Result<Vec<u8>> {
    // No inherited command-line customization. stdout can contain a new
    // enrollment credential; never put stdout/stderr in the journal or HTTP.
    cmd.env_clear();
    if let Some(list) = reflectors.filter(|list| !list.is_empty()) {
        cmd.env("READER_STUN_SERVERS", list);
    }
    let result = cmd
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::null())
        .output()
        .context("could not start local tool")?;
    ensure!(
        result.status.success(),
        "{:?} failed with {}",
        cmd.get_program(),
        result.status
    );
    Ok(result.stdout)
}

pub fn apk(home: &Path, cfg: &Config, work: &Path, issued: &[u8]) -> Result<PathBuf> {
    let template = home.join("template.apk");
    let input = work.join("unsigned.apk");
    let aligned = work.join("aligned.apk");
    let signed = work.join("signed.apk");
    fs::copy(&template, &input)?;
    // The installed template is read-only. zip updates only this private copy.
    fs::set_permissions(&input, fs::Permissions::from_mode(0o600))?;
    ensure!(
        read_hash(&input)? == cfg.template_sha256,
        "template integrity"
    );
    fs::create_dir(work.join("assets"))?;
    fs::write(work.join("assets/bootstrap.json"), issued)?;
    command(Command::new("/usr/bin/zip").current_dir(work).args([
        "-X",
        "-q",
        "unsigned.apk",
        "assets/bootstrap.json",
    ]))?;
    let align = cfg.build_tools.join("zipalign");
    let signer = cfg.build_tools.join("apksigner");
    command(
        Command::new(&align)
            .args(["-P", "16", "4"])
            .arg(&input)
            .arg(&aligned),
    )?;
    command(
        Command::new(&signer)
            .arg("sign")
            .arg("--ks")
            .arg(cfg.signing.join("release.p12"))
            .args(["--ks-key-alias", "sefaria-private-release", "--ks-pass"])
            .arg(format!(
                "file:{}",
                cfg.signing.join("release.password").display()
            ))
            .arg("--out")
            .arg(&signed)
            .arg(aligned),
    )?;
    let check = String::from_utf8(command(
        Command::new(signer)
            .args(["verify", "--print-certs"])
            .arg(&signed),
    )?)?;
    let hashes: Vec<_> = check
        .lines()
        .filter_map(|s| s.split_once(" certificate SHA-256 digest: ").map(|x| x.1))
        .collect();
    ensure!(
        hashes == [cfg.cert_sha256.as_str()],
        "unexpected signing certificate"
    );
    command(
        Command::new(align)
            .args(["-c", "-P", "16", "4"])
            .arg(&signed),
    )?;
    ensure!(
        command(
            Command::new("/usr/bin/unzip")
                .arg("-p")
                .arg(&signed)
                .arg("assets/bootstrap.json")
        )? == issued,
        "bootstrap verification failed"
    );
    fs::File::open(&signed)?.sync_all()?;
    Ok(signed)
}
