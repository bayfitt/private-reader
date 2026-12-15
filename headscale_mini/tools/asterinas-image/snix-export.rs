//! Built as a small extra binary of the pinned snix-cli-store workspace.
//! Only a CA name and an empty staging directory enter this process.
use clap::Parser;
use nix_compat::store_path::StorePath;
use snix_castore::Node;
use snix_store::utils::{ServiceUrls, construct_services};
use std::{error::Error, os::unix::fs::PermissionsExt, path::PathBuf};
use tokio::{fs, io::AsyncReadExt};

#[derive(Parser)]
struct Export {
    root: String,
    dest: PathBuf,
    #[clap(flatten)]
    urls: ServiceUrls,
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let args = Export::parse();
    let root = StorePath::from_absolute_path(args.root.as_bytes())?;
    let (_, _, blobs, directories, paths, _) = construct_services(args.urls).await?;
    let info = paths
        .get(*root.digest())
        .await?
        .ok_or("unknown Snix path")?;
    if info.store_path != root || info.ca.is_none() || !info.references.is_empty() {
        return Err("expected a self-contained Snix CA root".into());
    }
    let mut pending = vec![(String::new(), info.node)];
    let mut files = 0;
    while let Some((name, node)) = pending.pop() {
        let path = args.dest.join(&name);
        match node {
            Node::Directory { digest, .. } if name.is_empty() || name == "bin" => {
                let dir = directories.get(&digest).await?.ok_or("missing directory")?;
                if dir.digest() != digest {
                    return Err("Snix directory hash mismatch".into());
                }
                if !name.is_empty() {
                    fs::create_dir(&path).await?;
                }
                for (part, node) in dir.into_nodes() {
                    let part = std::str::from_utf8(part.as_ref())?;
                    let child = if name.is_empty() {
                        part.to_string()
                    } else {
                        format!("{name}/{part}")
                    };
                    pending.push((child, node));
                }
            }
            Node::File {
                digest,
                size,
                executable,
            } if matches!(
                name.as_str(),
                "SHA256SUMS"
                    | "vmlinux"
                    | "initramfs.cpio.gz"
                    | "bin/firecracker"
                    | "bin/jailer"
                    | "bin/headscale_mini"
            ) =>
            {
                if executable != name.starts_with("bin/") || size > 256 * 1024 * 1024 {
                    return Err("invalid release file metadata".into());
                }
                let mut src = blobs
                    .open_read(&digest, Some(size))
                    .await?
                    .ok_or("missing Snix blob")?
                    .take(size + 1);
                let mut dest = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)
                    .await?;
                if tokio::io::copy(&mut src, &mut dest).await? != size {
                    return Err("blob length mismatch".into());
                }
                dest.set_permissions(std::fs::Permissions::from_mode(if executable {
                    0o555
                } else {
                    0o444
                }))
                .await?;
                dest.sync_all().await?;
                println!(
                    "{}",
                    serde_json::json!({"file":name, "bytes":size, "blake3":format!("{digest}")})
                );
                files += 1;
            }
            _ => return Err(format!("unexpected Snix entry {name}").into()),
        }
    }
    if files != 6 {
        return Err("incomplete Asterinas release".into());
    }
    Ok(())
}
