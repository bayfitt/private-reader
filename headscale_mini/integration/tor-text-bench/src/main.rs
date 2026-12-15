use anyhow::{bail, Context, Result};
use reader_snapshot::{api, Snapshot};
use sha2::{Digest, Sha256};
use std::{env, io::{self, Write}, path::Path};

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let snapshot = args.next().context("expected SNAPSHOT_DIR TARGET...")?;
    let targets: Vec<String> = args.collect();
    if targets.is_empty() {
        bail!("expected at least one API target");
    }

    let db = Snapshot::open(Path::new(&snapshot))?;
    let stdout = io::stdout();
    let mut output = stdout.lock();
    for (index, target) in targets.iter().enumerate() {
        let response = api::read(&db, target)
            .with_context(|| format!("Reader API route {index} failed"))?;
        if response.code != 200 {
            bail!("Reader API route {index} returned {}", response.code);
        }
        let length = u32::try_from(response.body.len())
            .context("response exceeds the bench framing limit")?;
        let digest = Sha256::digest(&response.body);
        eprintln!(
            "route={index} status={} content_type={} body_bytes={} sha256={:x}",
            response.code,
            response.content_type,
            response.body.len(),
            digest
        );
        output.write_all(&length.to_be_bytes())?;
        output.write_all(&response.body)?;
    }
    output.flush()?;
    Ok(())
}
