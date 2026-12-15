//! The builder writes to its store. Only the Snix blob engine can supply
//! release bytes to this process. Verification runs before publication.
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File},
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::TempDir;

const REFERENCE: &str = include_str!("../../../nix/asterinas-reference.sha256");
const TARGET: &str = ".#asterinas-image";
const CHECK: &str = ".#checks.x86_64-linux.asterinas";

fn digest(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn manifest() -> impl Iterator<Item = (&'static str, &'static str)> {
    REFERENCE
        .lines()
        .map(|s| s.split_once("  ").expect("checked-in manifest"))
}

fn iets(root: &Path, out: &Path, verb: &str, target: &str) -> Result<Value> {
    let mut cmd = Command::new("iets");
    cmd.current_dir(root).args([
        verb,
        "--json",
        "--log-format",
        "internal-json",
        "--pure-eval",
        "--show-trace",
        "--lint",
        "path-copy=warn",
        "--no-cache",
    ]);
    if verb == "build" {
        cmd.args([
            "--cores",
            "4",
            "-j",
            "1",
            "--iets-option",
            "fix-hashes",
            "always",
        ]);
    }
    let diag = out.join(format!("{verb}.jsonl"));
    let result = cmd.arg(target).stderr(File::create(&diag)?).output()?;
    fs::write(out.join(format!("{verb}-results.jsonl")), &result.stdout)?;
    if !result.status.success() {
        for line in BufReader::new(File::open(&diag)?).lines() {
            let line = line?;
            if let Ok(msg) = serde_json::from_str::<Value>(line.trim_start_matches("@nix ")) {
                if msg["action"] == "msg" {
                    eprintln!("{msg}");
                }
            }
        }
        bail!("iets {verb} failed. See {}", diag.display());
    }
    final_answer(&result.stdout)
}

fn final_answer(raw: &[u8]) -> Result<Value> {
    // Hash repair can emit a failed attempt followed by a successful one.
    let mut last = None;
    for record in serde_json::Deserializer::from_slice(raw).into_iter::<Value>() {
        last = Some(record?);
    }
    last.context("empty iets response")
}

fn outcome(json: &Value) -> Result<&Path> {
    let roots = json["outcomes"].as_array().context("no build outcomes")?;
    ensure!(
        roots.len() == 1 && roots[0]["success"] == true,
        "expected one successful build"
    );
    let path = Path::new(roots[0]["outputs"]["out"].as_str().context("no out path")?);
    ensure!(
        path.parent() == Some(Path::new("/nix/store"))
            && path.is_dir()
            && !path.is_symlink()
            && path.file_name().is_some_and(|n| n
                .as_encoded_bytes()
                .ends_with(b"-reader-asterinas-firecracker")),
        "local builder output unavailable"
    );
    Ok(path)
}

// Local Redb and object store backends. No network listeners, shared mounts
// or NAR extraction. Share the same content store across invocations.
fn snix(binary: &str, db: &Path) -> Command {
    let mut c = Command::new(binary);
    c.env(
        "BLOB_STORE_ADDR",
        format!("objectstore+file:{}/blobs", db.display()),
    )
    .env(
        "CHUNK_STORE_ADDR",
        format!("objectstore+file:{}/blobs", db.display()),
    )
    .env(
        "DIRECTORY_SERVICE_ADDR",
        format!("redb:{}/directories.redb", db.display()),
    )
    .env(
        "PATH_INFO_SERVICE_ADDR",
        format!("redb:{}/paths.redb", db.display()),
    )
    .env_remove("EXPERIMENTAL_STORE_COMPOSITION");
    c
}

fn read_from_snix(db: &Path, store: &Path, output: &Path, log: &Path) -> Result<String> {
    fs::create_dir_all(db.join("blobs"))?;
    let lock = File::create(db.join("writer.lock"))?;
    lock.try_lock()
        .context("another Snix publication is active")?;
    let import = snix("snix-store", db)
        .arg("import-path")
        .arg(store)
        .stderr(File::create(log.join("import.log"))?)
        .output()?;
    ensure!(
        import.status.success(),
        "Snix import failed. See import.log"
    );
    let printed = std::str::from_utf8(&import.stdout)?.trim();
    let ca = Path::new(printed);
    ensure!(
        ca.parent() == Some(Path::new("/nix/store")) && !printed.contains('\n'),
        "invalid Snix path"
    );
    // Pass the content address only. The exporter walks verified directory
    // nodes and streams the six files directly out of the local blob engine.
    let status = snix("reader-snix-export", db)
        .arg(printed)
        .arg(output)
        .stdout(Stdio::from(File::create(log.join("blobs.jsonl"))?))
        .stderr(Stdio::from(File::create(log.join("export.log"))?))
        .status()?;
    ensure!(status.success(), "Snix export failed. See export.log");
    Ok(printed.to_owned())
}

fn check_image(image: &Path) -> Result<()> {
    ensure!(
        fs::read(image.join("SHA256SUMS"))? == REFERENCE.as_bytes(),
        "manifest mismatch"
    );
    for (hash, name) in manifest() {
        ensure!(
            digest(&image.join(name))? == hash,
            "SHA-256 mismatch for {name}"
        );
    }
    Ok(())
}

fn run() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let mut args = env::args_os().skip(1);
    let dest = PathBuf::from(
        args.next()
            .context("usage: reader-asterinas-image DIR [--cold | --resume]")?,
    );
    let (mut cold, resume) = match args.next() {
        None => (false, false),
        Some(v) if v == "--cold" => (true, false),
        Some(v) if v == "--resume" => (false, true),
        _ => bail!("expected --cold or --resume"),
    };
    ensure!(args.next().is_none(), "unexpected extra argument");
    if !resume {
        fs::create_dir(&dest).context("use a new output directory")?;
    }
    let dest = dest.canonicalize()?;
    ensure!(
        !dest.starts_with(&root),
        "choose a destination outside the flake"
    );
    let db = dest
        .parent()
        .context("missing parent")?
        .join(".reader-snix");
    for name in ["image", "verification", "verified.json"] {
        ensure!(
            !dest.join(name).try_exists()?,
            "existing {name} in output directory"
        );
    }
    let mut source = None;
    if cold {
        // Select only public derivation inputs. The identifier changes the
        // check derivation without editing any source file in the checkout.
        let tmp = TempDir::new_in(&dest)?;
        let status = Command::new("cp")
            .current_dir(&root)
            .args([
                "-R",
                "--parents",
                "flake.nix",
                "flake.lock",
                "Cargo.lock",
                "Cargo.toml",
                "nix",
                "src",
                "vendor/tor-dirmgr",
                "control-proto/src",
                "control-proto/Cargo.toml",
                "peer-wire/src",
                "peer-wire/Cargo.toml",
                "reader-kem/src",
                "reader-kem/Cargo.toml",
                "reader-client/Cargo.toml",
                "wg-link/Cargo.toml",
                "deploy/mknewc.py",
            ])
            .arg(tmp.path())
            .status()?;
        ensure!(status.success(), "cold source staging failed");
        fs::write(
            tmp.path().join("nix/asterinas-check-id"),
            fs::read_to_string("/proc/sys/kernel/random/uuid")?.trim(),
        )?;
        source = Some(tmp);
    }
    // If Snix was unavailable, retry publication of the same local
    // derivation. Never skip a manifest check or reuse a previous boot.
    let (expected, result) = if resume {
        let result = final_answer(&fs::read(dest.join("build-results.jsonl"))?)?;
        cold = match result["outcomes"][0]["attr"].as_str() {
            Some("checks.x86_64-linux.asterinas") => true,
            Some("asterinas-image" | "packages.x86_64-linux.asterinas-image") => false,
            _ => bail!("wrong build target"),
        };
        (
            final_answer(&fs::read(dest.join("eval-results.jsonl"))?)?,
            result,
        )
    } else {
        let flake = source.as_ref().map_or(root.as_path(), |t| t.path());
        let target = if cold { CHECK } else { TARGET };
        (
            iets(flake, &dest, "eval", &format!("{target}.outPath"))?,
            iets(flake, &dest, "build", target)?,
        )
    };
    let store = outcome(&result)?;
    ensure!(
        expected.as_str() == store.to_str(),
        "evaluation and builder disagree"
    );
    let stage = TempDir::new_in(&dest)?;
    let ca = read_from_snix(&db, store, stage.path(), &dest)?;
    check_image(stage.path())?;
    let proof = dest.join("verification");
    let status = Command::new(root.join("tests/asterinas/verify.sh"))
        .arg(stage.path())
        .arg(&proof)
        .stdout(Stdio::from(File::create(dest.join("verify.log"))?))
        .status()?;
    ensure!(status.success(), "Firecracker gate failed. See verify.log");
    check_image(stage.path())?;
    let record = json!({"cold":cold,"resumed":resume,"store":store,"snix":ca,"sha256":true,"firecracker":true});
    fs::rename(stage.path(), dest.join("image"))?;
    fs::write(
        dest.join("verified.json"),
        serde_json::to_vec_pretty(&record)?,
    )?;
    println!("{record}");
    Ok(())
}

fn main() -> Result<()> {
    run()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retry_and_invalid_json() {
        let answer = final_answer(b"{\"success\":false}\n{\"success\":true}\n").unwrap();
        assert_eq!(answer["success"], true);
        assert!(final_answer(b"bad\n{}").is_err());
        assert!(final_answer(b"").is_err());
        assert!(outcome(&json!({"outcomes":[{"success":false}]})).is_err());
    }
    #[test]
    fn required_artifacts_and_changed_bytes() {
        let image = TempDir::new().unwrap();
        assert_eq!(manifest().count(), 5);
        fs::write(image.path().join("SHA256SUMS"), REFERENCE).unwrap();
        fs::create_dir(image.path().join("bin")).unwrap();
        fs::write(image.path().join("bin/firecracker"), b"changed").unwrap();
        assert!(check_image(image.path())
            .unwrap_err()
            .to_string()
            .contains("SHA-256 mismatch"));
    }
}
