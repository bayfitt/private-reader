//! Lab-only native renderer iteration. The template is a signed x86_64
//! build. Keep its exact transport, Java and resources. No invite is copied
//! into either the template or the update APK.
use crate::{device::private_dir, PACKAGE};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};
const GPU: &str = "lib/x86_64/libreader_gpu.so";
const WIRE: &str = "lib/x86_64/libreader_wire.so";
const SIZES: &str = "assets/text-sizes.bin";

struct Build {
    dir: PathBuf,
    tools: PathBuf,
    signer: PathBuf,
}
impl Build {
    fn new() -> Result<Self> {
        let home = PathBuf::from(env::var_os("HOME").context("no home")?);
        let dir = env::var_os("READER_LAB_TARGET")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".cache/reader-lab/android-iter"));
        ensure!(dir.is_absolute(), "use an absolute cache path");
        private_dir(&dir)?;
        ensure!(
            dir.symlink_metadata()?.is_dir() && dir.metadata()?.mode() & 0o077 == 0,
            "private cache required"
        );
        ensure!(
            Path::new("src/retained.rs").is_file(),
            "run in the Reader GPU crate"
        );
        let sdk = env::var_os("GPU_READER_SDK")
            .map(PathBuf::from)
            .context("Set GPU_READER_SDK")?;
        Ok(Self {
            dir,
            tools: sdk.canonicalize()?.join("build-tools/36.0.0"),
            signer: env::var_os("GPU_READER_SIGNING_DIR")
                .map(PathBuf::from)
                .context("Set GPU_READER_SIGNING_DIR")?,
        })
    }
    fn cert(&self, apk: &Path) -> Result<String> {
        let output = checked(
            Command::new(self.tools.join("apksigner"))
                .args(["verify", "--print-certs"])
                .arg(apk),
        )?;
        let text = String::from_utf8(output)?;
        let digest = text
            .lines()
            .find_map(|l| l.strip_prefix("Signer #1 certificate SHA-256 digest: "))
            .context("missing certificate")?;
        ensure!(
            digest.len() == 64
                && digest.bytes().all(|c| c.is_ascii_hexdigit())
                && !text.contains("Signer #2 "),
            "unexpected signer"
        );
        Ok(digest.to_owned())
    }
}

fn checked(command: &mut Command) -> Result<Vec<u8>> {
    let tool = command.get_program().to_string_lossy().into_owned();
    let out = command.output().with_context(|| tool.clone())?;
    ensure!(
        out.status.success(),
        "{tool} exited with {} (arguments and output withheld)",
        out.status
    );
    Ok(out.stdout)
}
fn digest(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}
fn add_input(path: &Path, hash: &mut Sha256) -> Result<()> {
    let mut meta = path.symlink_metadata()?;
    if meta.is_symlink() {
        // The fallback Hebrew face aliases the other face in this directory.
        let resolved = path.canonicalize()?;
        ensure!(
            path.starts_with("assets/fonts")
                && resolved.parent() == Some(Path::new("assets/fonts").canonicalize()?.as_path())
                && resolved.is_file(),
            "unexpected symlink in APK inputs"
        );
        meta = resolved.metadata()?;
    }
    if meta.is_dir() {
        let mut children = fs::read_dir(path)?
            .map(|e| e.map(|e| e.path()))
            .collect::<io::Result<Vec<_>>>()?;
        children.sort();
        for child in children {
            add_input(&child, hash)?;
        }
    } else {
        ensure!(meta.is_file(), "regular file required");
        let name = path.as_os_str().as_encoded_bytes();
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name);
        hash.update(digest(path)?);
    }
    Ok(())
}
fn inputs() -> Result<String> {
    let mut h = Sha256::new();
    for input in [
        "AndroidManifest.xml",
        "android",
        "res",
        "assets/fonts",
        "assets/fonts.json",
        SIZES,
        "LICENSE",
        "NOTICES.txt",
        "FONT-LICENSES.txt",
        "Cargo.lock",
        "Cargo.toml",
        "build.sh",
        "scripts/wire-notices.py",
    ] {
        add_input(Path::new(input), &mut h)?;
    }
    Ok(format!("{:x}", h.finalize()))
}
fn contents(apk: &Path) -> Result<Vec<String>> {
    Ok(
        String::from_utf8(checked(Command::new("unzip").arg("-Z1").arg(apk))?)?
            .lines()
            .map(str::to_owned)
            .collect(),
    )
}
fn verify_members(names: &[String], has_gpu: bool) -> Result<()> {
    let unique = names.iter().collect::<std::collections::BTreeSet<_>>();
    ensure!(names.len() == unique.len(), "duplicate APK entries");
    for required in [WIRE, "classes.dex", "AndroidManifest.xml", SIZES] {
        ensure!(names.iter().any(|n| n == required), "missing {required}");
    }
    ensure!(
        names.iter().all(|name| name != "assets/bootstrap.json"
            && (!name.ends_with(".so") || name == WIRE || name == GPU))
            && names.iter().any(|name| name == GPU) == has_gpu,
        "unexpected enrollment or native ABI"
    );
    Ok(())
}
pub fn prepare(apk: &Path) -> Result<Value> {
    let b = Build::new()?;
    let source = apk.canonicalize()?;
    let cert = b.cert(&source)?;
    let public = checked(
        Command::new("keytool")
            .arg("-exportcert")
            .arg("-keystore")
            .arg(b.signer.join("release.p12"))
            .args(["-alias", "sefaria-private-release", "-storepass:file"])
            .arg(b.signer.join("release.password")),
    )?;
    ensure!(
        cert == format!("{:x}", Sha256::digest(public)),
        "unrecognized Reader signer"
    );
    let package = String::from_utf8(checked(
        Command::new(b.tools.join("aapt"))
            .args(["dump", "badging"])
            .arg(&source),
    )?)?;
    ensure!(
        package.starts_with(&format!("package: name='{PACKAGE}'"))
            && package.contains("native-code: 'x86_64'"),
        "expected x86_64 Reader"
    );
    let temp = b.dir.join("preparing.apk");
    if temp.exists() {
        fs::remove_file(&temp)?;
    }
    // zip --out rewrites the source without ever editing the signed artifact.
    checked(
        Command::new("zip")
            .arg("-qd")
            .arg(&source)
            .args(["META-INF/*", "assets/bootstrap.json", GPU, "--out"])
            .arg(&temp),
    )?;
    verify_members(&contents(&temp)?, false)?;
    ensure!(
        checked(Command::new("unzip").arg("-p").arg(&temp).arg(SIZES))? == fs::read(SIZES)?,
        "template belongs to another text-size index"
    );
    let record = json!({"inputs":inputs()?,"template":digest(&temp)?,"signer":cert});
    fs::rename(temp, b.dir.join("base.apk"))?;
    fs::write(b.dir.join("base.json"), serde_json::to_vec(&record)?)?;
    Ok(json!({"ok":true,"abi":"x86_64","bootstrap":false,"template_sha256":record["template"]}))
}

pub fn update(path: &Path) -> Result<Value> {
    let total = Instant::now();
    let b = Build::new()?;
    ensure!(
        path.extension().is_some_and(|e| e == "apk") && !path.exists(),
        "supply a fresh .apk output"
    );
    let template = b.dir.join("base.apk");
    let record: Value = serde_json::from_slice(
        &fs::read(b.dir.join("base.json"))
            .context("run template on a newly signed x86_64 build")?,
    )?;
    ensure!(
        record["inputs"] == inputs()? && record["template"] == digest(&template)?,
        "base changed, regenerate it from a full build"
    );
    let compile = Instant::now();
    let status = Command::new("cargo")
        .args([
            "build",
            "--offline",
            "--locked",
            "--target",
            "x86_64-linux-android",
            "--profile",
            "lab",
            "--lib",
            "--features",
            "emulator-gles",
            "-j2",
        ])
        .env("CARGO_TARGET_DIR", &b.dir)
        .env_remove("CARGO_INCREMENTAL")
        .status()?;
    ensure!(status.success(), "cargo build failed");
    let pack = Instant::now();
    let lib = b.dir.join("x86_64-linux-android/lab/libreader_gpu.so");
    let mut header = [0u8; 20];
    File::open(&lib)?.read_exact(&mut header)?;
    ensure!(
        &header[..5] == b"\x7fELF\x02" && header[18..20] == [62, 0],
        "wrong target"
    );
    let member = b.dir.join(GPU);
    private_dir(member.parent().unwrap())?;
    fs::copy(lib, member)?;
    let unsigned = b.dir.join("work.apk");
    fs::copy(template, &unsigned)?;
    checked(
        Command::new("zip")
            .current_dir(&b.dir)
            .args(["-q0", "work.apk", GPU]),
    )?;
    let aligned = b.dir.join("aligned.apk");
    checked(
        Command::new(b.tools.join("zipalign"))
            .args(["-P", "16", "-f", "4"])
            .arg(&unsigned)
            .arg(&aligned),
    )?;
    let signed = b.dir.join("signed.apk");
    checked(
        Command::new(b.tools.join("apksigner"))
            .args(["sign", "--v4-signing-enabled", "false", "--ks"])
            .arg(b.signer.join("release.p12"))
            .args(["--ks-key-alias", "sefaria-private-release", "--ks-pass"])
            .arg(format!(
                "file:{}",
                b.signer.join("release.password").display()
            ))
            .arg("--out")
            .arg(&signed)
            .arg(aligned),
    )?;
    let cert = b.cert(&signed)?;
    ensure!(record["signer"] == cert, "signature changed");
    checked(
        Command::new(b.tools.join("zipalign"))
            .args(["-c", "-P", "16", "4"])
            .arg(&signed),
    )?;
    verify_members(&contents(&signed)?, true)?;
    let mut out = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    io::copy(&mut File::open(&signed)?, &mut out)?;
    out.sync_all()?;
    Ok(
        json!({"ok":true,"abi":"x86_64","profile":"lab","bootstrap":false,"compile_ms":(pack-compile).as_millis(),
        "package_ms":pack.elapsed().as_millis(),"total_ms":total.elapsed().as_millis(),"apk":path}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cannot_emit_an_invite_or_other_abi() {
        let base = [WIRE, GPU, "classes.dex", "AndroidManifest.xml", SIZES]
            .map(str::to_owned)
            .to_vec();
        verify_members(&base, true).unwrap();
        for extra in [
            "assets/bootstrap.json",
            "lib/arm64-v8a/libreader_gpu.so",
            WIRE,
        ] {
            let mut changed = base.clone();
            changed.push(extra.into());
            assert!(verify_members(&changed, true).is_err());
        }
    }
}
