//! Materialize a pinned Hermit Reader snapshot from the local Snix Castore.
use clap::Parser;
use nix_compat::store_path::StorePath;
use snix_castore::Node;
use snix_store::utils::{ServiceUrls, construct_services};
use std::{
    collections::BTreeSet,
    error::Error,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};
use tokio::{fs, io::AsyncReadExt};

const SNIX_SOURCE_REV: &str = "2de54893874511d479e671abc31342acb6396b20";
const MAX_MANIFEST_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SHARD_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SHARDS: usize = 4096;

type DynResult<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Parser)]
#[command(name = "reader-hermit-snapshot-export", version)]
struct Args {
    /// Print the exact Snix source revision used to build this exporter.
    #[arg(long)]
    source_revision: bool,
    root: Option<String>,
    dest: Option<PathBuf>,
    #[clap(flatten)]
    urls: ServiceUrls,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EntryName {
    Manifest,
    Shard(usize),
}

fn classify_entry(name: &str) -> DynResult<EntryName> {
    if name == "manifest.bin" {
        return Ok(EntryName::Manifest);
    }
    let digits = name
        .strip_prefix("shard-")
        .and_then(|rest| rest.strip_suffix(".rkyv"))
        .ok_or("unexpected Hermit snapshot entry")?;
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid Hermit snapshot shard name".into());
    }
    let index = digits.parse::<usize>()?;
    if index >= MAX_SHARDS {
        return Err("too many Hermit snapshot shards".into());
    }
    if format!("shard-{index:06}.rkyv") != name {
        return Err("non-canonical Hermit snapshot shard name".into());
    }
    Ok(EntryName::Shard(index))
}

fn validate_entries(manifest: bool, shards: &BTreeSet<usize>) -> DynResult<usize> {
    if !manifest {
        return Err("Hermit snapshot manifest is missing".into());
    }
    if shards.is_empty() || shards.len() > MAX_SHARDS {
        return Err("Hermit snapshot shard count is outside limits".into());
    }
    if !shards.iter().copied().eq(0..shards.len()) {
        return Err("Hermit snapshot shard sequence is incomplete".into());
    }
    Ok(shards.len() + 1)
}

fn file_limit(entry: EntryName, executable: bool, size: u64) -> DynResult<u64> {
    if executable {
        return Err("Hermit snapshot files must not be executable".into());
    }
    let limit = match entry {
        EntryName::Manifest => MAX_MANIFEST_BYTES,
        EntryName::Shard(_) => MAX_SHARD_BYTES,
    };
    if size == 0 || size > limit {
        return Err("Hermit snapshot file exceeds its limit".into());
    }
    Ok(limit)
}

async fn validate_destination(dest: &Path) -> DynResult<()> {
    let metadata = fs::symlink_metadata(dest).await?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err("export destination must be an existing directory".into());
    }
    let mut entries = fs::read_dir(dest).await?;
    if entries.next_entry().await?.is_some() {
        return Err("export destination must be empty".into());
    }
    Ok(())
}

async fn export(root: StorePath, dest: PathBuf, urls: ServiceUrls) -> DynResult<()> {
    validate_destination(&dest).await?;
    let (_, _, blobs, directories, paths, _) = construct_services(urls).await?;
    let info = paths
        .get(*root.digest())
        .await?
        .ok_or("unknown Snix path")?;
    if info.store_path != root || info.ca.is_none() || !info.references.is_empty() {
        return Err("expected a self-contained Snix CA root".into());
    }
    let Node::Directory { digest, .. } = info.node else {
        return Err("Hermit snapshot root must be a directory".into());
    };
    let directory = directories
        .get(&digest)
        .await?
        .ok_or("missing Snix root directory")?;
    if directory.digest() != digest {
        return Err("Snix root directory digest mismatch".into());
    }

    let mut manifest = false;
    let mut shards = BTreeSet::new();
    let mut files = 0_usize;
    let mut bytes = 0_u64;
    for (part, node) in directory.into_nodes() {
        let name = std::str::from_utf8(part.as_ref())?;
        let entry = classify_entry(name)?;
        let Node::File {
            digest,
            size,
            executable,
        } = node
        else {
            return Err("Hermit snapshot entries must be flat regular files".into());
        };
        if executable {
            return Err("Hermit snapshot files must not be executable".into());
        }
        match entry {
            EntryName::Manifest => {
                if manifest {
                    return Err("duplicate Hermit snapshot manifest".into());
                }
                manifest = true;
            }
            EntryName::Shard(index) => {
                if !shards.insert(index) {
                    return Err("duplicate Hermit snapshot shard".into());
                }
            }
        }
        file_limit(entry, executable, size)?;
        if files >= MAX_SHARDS + 1 {
            return Err("too many Hermit snapshot files".into());
        }
        let path = dest.join(name);
        let mut source = blobs
            .open_read(&digest, Some(size))
            .await?
            .ok_or("missing Snix blob")?
            .take(size + 1);
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .await?;
        let copied = tokio::io::copy(&mut source, &mut output).await?;
        if copied != size {
            return Err("Snix blob length mismatch".into());
        }
        output
            .set_permissions(std::fs::Permissions::from_mode(0o444))
            .await?;
        output.sync_all().await?;
        bytes = bytes
            .checked_add(size)
            .ok_or("snapshot byte total overflow")?;
        files += 1;
    }

    let expected_files = validate_entries(manifest, &shards)?;
    if files != expected_files {
        return Err("Hermit snapshot file count mismatch".into());
    }
    println!("{{\"files\":{files},\"bytes\":{bytes}}}");
    Ok(())
}

#[tokio::main(worker_threads = 2)]
async fn main() -> DynResult<()> {
    let args = Args::parse();
    if args.source_revision {
        if args.root.is_some() || args.dest.is_some() {
            return Err("--source-revision does not accept export arguments".into());
        }
        println!("{SNIX_SOURCE_REV}");
        return Ok(());
    }
    let root = args
        .root
        .ok_or("usage: reader-hermit-snapshot-export STORE_PATH DEST")?;
    let dest = args
        .dest
        .ok_or("usage: reader-hermit-snapshot-export STORE_PATH DEST")?;
    export(
        StorePath::from_absolute_path(root.as_bytes())?,
        dest,
        args.urls,
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_canonical_flat_snapshot_names() {
        assert_eq!(classify_entry("manifest.bin").unwrap(), EntryName::Manifest);
        assert_eq!(
            classify_entry("shard-000000.rkyv").unwrap(),
            EntryName::Shard(0)
        );
        assert_eq!(
            classify_entry("shard-004095.rkyv").unwrap(),
            EntryName::Shard(4095)
        );
        for invalid in [
            "manifest.bin/child",
            "../manifest.bin",
            "shard-0.rkyv",
            "shard-0000000.rkyv",
            "shard-000001.rkyv/child",
            "shard-004096.rkyv",
            "shard-000000.txt",
            "unexpected",
        ] {
            assert!(classify_entry(invalid).is_err(), "accepted {invalid}");
        }
    }

    #[test]
    fn requires_manifest_and_contiguous_nonempty_shards() {
        assert!(validate_entries(false, &BTreeSet::from([0])).is_err());
        assert!(validate_entries(true, &BTreeSet::new()).is_err());
        assert!(validate_entries(true, &BTreeSet::from([0, 2])).is_err());
        assert_eq!(validate_entries(true, &BTreeSet::from([0, 1])).unwrap(), 3);
    }

    #[test]
    fn rejects_executable_empty_and_oversized_files() {
        assert!(file_limit(EntryName::Manifest, true, 10).is_err());
        assert!(file_limit(EntryName::Manifest, false, 0).is_err());
        assert!(file_limit(EntryName::Shard(0), false, MAX_SHARD_BYTES + 1).is_err());
        assert!(file_limit(EntryName::Manifest, false, 10).is_ok());
    }
}
