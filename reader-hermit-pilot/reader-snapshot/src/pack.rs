//! Transfer and install the immutable Reader snapshot in checked, resumable parts.

use crate::{shard_filename, Snapshot, MANIFEST_FILE, MAX_MANIFEST_BYTES};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::future::Future;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const MANIFEST_ROUTE: &str = "/__reader_offline/manifest";
const SHARD_PREFIX: &str = "/__reader_offline/shard/";
const CHUNK_BYTES: u64 = 8 * 1024 * 1024;
const DIGEST_BYTES: usize = 32;
const ACTIVE_FILE: &str = "active";

/// Return a lowercase SHA-256 digest for deployment objects that pin exact bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut encoded = Vec::with_capacity(digest.len() * 2);
    for byte in digest {
        encoded.push(HEX[(byte >> 4) as usize]);
        encoded.push(HEX[(byte & 0x0f) as usize]);
    }
    String::from_utf8(encoded).expect("hexadecimal digest is valid UTF-8")
}

/// Returns only the current manifest and exact numbered shards named by it.
pub fn serve(snapshot: &Snapshot, target: &str) -> Result<Option<Vec<u8>>> {
    if target == MANIFEST_ROUTE {
        let path = snapshot.root.join(MANIFEST_FILE);
        let length = fs::metadata(&path)?.len();
        ensure!(
            length <= MAX_MANIFEST_BYTES as u64,
            "snapshot manifest is too large"
        );
        return Ok(Some(read_frame(&path, length, 0)?));
    }
    let Some((index, offset)) = target
        .strip_prefix(SHARD_PREFIX)
        .and_then(|path| path.split_once('/'))
    else {
        return Ok(None);
    };
    let (Ok(index), Ok(offset)) = (index.parse::<u32>(), offset.parse::<u64>()) else {
        return Ok(None);
    };
    let Some(shard) = snapshot
        .manifest
        .maps
        .iter()
        .flat_map(|map| &map.shards)
        .find(|shard| shard.index == index)
    else {
        return Ok(None);
    };
    if offset >= shard.file_len || offset % CHUNK_BYTES != 0 {
        return Ok(None);
    }
    Ok(Some(read_frame(
        &snapshot.root.join(shard_filename(index)),
        shard.file_len,
        offset,
    )?))
}

fn read_frame(path: &Path, expected_length: u64, offset: u64) -> Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let actual = file.metadata()?;
    ensure!(
        actual.is_file() && actual.len() == expected_length,
        "snapshot pack file changed"
    );
    file.seek(SeekFrom::Start(offset))?;
    let length = (expected_length - offset).min(CHUNK_BYTES) as usize;
    let mut frame = vec![0; DIGEST_BYTES + length];
    #[cfg(target_os = "hermit")]
    crate::read_exact_page_bounded(&mut file, &mut frame[DIGEST_BYTES..])?;
    #[cfg(not(target_os = "hermit"))]
    file.read_exact(&mut frame[DIGEST_BYTES..])?;
    let digest = blake3::hash(&frame[DIGEST_BYTES..]);
    frame[..DIGEST_BYTES].copy_from_slice(digest.as_bytes());
    Ok(frame)
}

fn check_frame(frame: &[u8]) -> Result<&[u8]> {
    ensure!(
        (DIGEST_BYTES + 1..=DIGEST_BYTES + CHUNK_BYTES as usize).contains(&frame.len()),
        "invalid snapshot pack frame length"
    );
    let (digest, payload) = frame.split_at(DIGEST_BYTES);
    ensure!(
        digest == blake3::hash(payload).as_bytes(),
        "snapshot pack chunk failed BLAKE3 verification"
    );
    Ok(payload)
}

fn verify_file(path: &Path, length: u64, expected: &[u8; 32]) -> Result<bool> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() != length {
        return Ok(false);
    }
    let mut digest = Sha256::new();
    let mut left = (&mut file).take(length);
    let count = std::io::copy(&mut left, &mut digest)?;
    Ok(count == length && <[u8; 32]>::from(digest.finalize()) == *expected)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let temporary = path.with_extension("incoming");
    let mut file = File::create(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(temporary, path)?;
    Ok(())
}

fn active_dir(root: &Path) -> Result<Option<PathBuf>> {
    let file = match File::open(root.join(ACTIVE_FILE)) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut id = String::new();
    file.take(65).read_to_string(&mut id)?;
    ensure!(
        id.len() == 64 && blake3::Hash::from_hex(&id).is_ok(),
        "invalid installed snapshot ID"
    );
    Ok(Some(root.join(id)))
}

pub fn open_active(root: &Path) -> Result<Option<Snapshot>> {
    active_dir(root)?.map(Snapshot::open).transpose()
}

/// `fetch` returns the body of a successful authenticated response. Returning an
/// error from `progress` stops the transfer and retains the verified local parts.
pub async fn download_snapshot<F, Fut, P>(
    root: &Path,
    mut fetch: F,
    mut progress: P,
) -> Result<Snapshot>
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = Result<Vec<u8>>>,
    P: FnMut(u64, u64) -> Result<()>,
{
    let frame = fetch(MANIFEST_ROUTE.to_owned()).await?;
    let manifest = check_frame(&frame)?;
    let id = blake3::hash(manifest).to_hex();
    let stage = root.join(id.as_str());
    fs::create_dir_all(&stage)?;
    let manifest_path = stage.join(MANIFEST_FILE);
    if fs::read(&manifest_path).ok().as_deref() != Some(manifest) {
        write_atomic(&manifest_path, manifest)?;
    }
    let snapshot = Snapshot::open(&stage)?;
    let mut received = manifest.len() as u64;
    let total = snapshot
        .manifest
        .maps
        .iter()
        .flat_map(|map| &map.shards)
        .try_fold(received, |sum, shard| {
            sum.checked_add(shard.file_len)
                .context("snapshot pack size overflow")
        })?;
    progress(received, total)?;

    for shard in snapshot.manifest.maps.iter().flat_map(|map| &map.shards) {
        let path = stage.join(shard_filename(shard.index));
        if verify_file(&path, shard.file_len, &shard.digest)? {
            received += shard.file_len;
            progress(received, total)?;
            continue;
        }
        let partial = path.with_extension("partial");
        let (mut file, mut offset) = prepare_partial(&partial, shard.file_len, &shard.digest)?;
        received += offset;
        progress(received, total)?;
        while offset < shard.file_len {
            let target = format!("{SHARD_PREFIX}{}/{offset}", shard.index);
            let frame = fetch(target).await?;
            let chunk = check_frame(&frame)?;
            let length = (shard.file_len - offset).min(CHUNK_BYTES);
            ensure!(
                chunk.len() as u64 == length,
                "snapshot pack shard chunk has an unexpected size"
            );
            file.write_all(chunk)?;
            file.sync_data()?;
            offset += length;
            received += length;
            progress(received, total)?;
        }
        drop(file);
        if !verify_file(&partial, shard.file_len, &shard.digest)? {
            fs::remove_file(&partial)?;
            anyhow::bail!("snapshot pack shard failed manifest verification; retry the download");
        }
        fs::rename(partial, path)?;
    }
    write_atomic(&root.join(ACTIVE_FILE), id.as_bytes())?;
    Ok(snapshot)
}

fn prepare_partial(path: &Path, length: u64, digest: &[u8; 32]) -> Result<(File, u64)> {
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    let current = file.metadata()?.len();
    let offset = if current == length && verify_file(path, length, digest)? {
        length
    } else if current < length {
        current - current % CHUNK_BYTES
    } else {
        0
    };
    file.set_len(offset)?;
    Ok((file, offset))
}

#[cfg(all(test, feature = "api", feature = "builder"))]
mod tests {
    use super::*;
    use crate::{MapId, RawEntry, SnapshotBuilder};
    use std::future::ready;
    use std::task::{Poll, Waker};

    fn complete<F: Future>(future: F) -> F::Output {
        let mut task = std::pin::pin!(future);
        match task
            .as_mut()
            .poll(&mut std::task::Context::from_waker(Waker::noop()))
        {
            Poll::Ready(result) => result,
            Poll::Pending => panic!("local snapshot fixture did not finish synchronously"),
        }
    }

    #[test]
    fn resumes_the_verified_pack_and_reads_from_disk() -> Result<()> {
        let base =
            std::env::temp_dir().join(format!("reader-offline-pack-test-{}", std::process::id()));
        let source_dir = base.join("source");
        let download_dir = base.join("local");
        fs::create_dir(&base)?;
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(base);

        let catalog = br#"{"schema":1,"kind":"root","works":1,"catalog":[{"id":"fixture"}]}"#;
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip.write_all(catalog)?;
        let entry = RawEntry::new(
            "/api/catalog.json",
            catalog.len() as i64,
            [],
            gzip.finish()?,
        );
        let mut builder = SnapshotBuilder::with_max_shard_bytes(&source_dir, 1024)?;
        builder.add_map(MapId::Objects, [Ok(entry)])?;
        for table in MapId::ALL.into_iter().skip(1) {
            builder.add_map(table, std::iter::empty())?;
        }
        builder.finish()?;
        let server = Snapshot::open(&source_dir)?;
        assert!(serve(&server, "/__reader_offline/../../server.key")?.is_none());
        let mut downloads = 0;
        let interrupted = complete(download_snapshot(
            &download_dir,
            |target| {
                if target.starts_with(SHARD_PREFIX) {
                    downloads += 1;
                }
                ready(
                    serve(&server, &target)
                        .and_then(|body| body.context("missing fixture response")),
                )
            },
            |done, total| {
                if done == total {
                    anyhow::bail!("fixture download cancelled before activation");
                }
                Ok(())
            },
        ));
        assert!(interrupted.is_err());
        assert_eq!(downloads, 1);
        assert!(open_active(&download_dir)?.is_none());

        complete(download_snapshot(
            &download_dir,
            |target| {
                if target.starts_with(SHARD_PREFIX) {
                    downloads += 1;
                }
                ready(
                    serve(&server, &target)
                        .and_then(|body| body.context("missing fixture response")),
                )
            },
            |_, _| Ok(()),
        ))?;
        assert_eq!(downloads, 1);
        fs::remove_dir_all(source_dir)?;
        let offline = open_active(&download_dir)?.context("resumed fixture was not installed")?;
        let response = crate::api::read(&offline, "/api/catalog.json")?;
        assert_eq!(response.code, 200);
        assert_eq!(response.body, catalog);
        Ok(())
    }

    #[test]
    fn downloaded_snapshot_serves_pwa_objects_byte_exact() -> Result<()> {
        let base = std::env::temp_dir().join(format!(
            "reader-pwa-pack-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let source_dir = base.join("source");
        let download_dir = base.join("local");
        fs::create_dir_all(&base)?;
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(base);

        let pins = br#"{"schema":1,"works":[]}"#;
        let metadata = br#"{"title":"Fixture","sections":[],"versions":[]}"#;
        let config = format!(
            "{{\"schema\":1,\"library_pins_sha256\":\"{}\"}}\n",
            sha256_hex(pins)
        )
        .into_bytes();
        let objects = [
            ("/reader-data/private-reader-config.json", config.as_slice()),
            ("/reader-data/library-pins.json", pins.as_slice()),
            (
                "/reader-data/library/0123456789abcdef01234567.json",
                metadata.as_slice(),
            ),
        ];
        let mut entries = objects
            .into_iter()
            .map(|(path, bytes)| {
                let mut gzip =
                    flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
                gzip.write_all(bytes)?;
                Ok(RawEntry::new(path, bytes.len() as i64, [], gzip.finish()?))
            })
            .collect::<Result<Vec<_>>>()?;
        entries.sort_by(|left, right| left.key.cmp(&right.key));
        let mut builder = SnapshotBuilder::with_max_shard_bytes(&source_dir, 1024)?;
        builder.add_map(MapId::Objects, entries.into_iter().map(Ok))?;
        for table in MapId::ALL.into_iter().skip(1) {
            builder.add_map(table, std::iter::empty())?;
        }
        builder.finish()?;
        let server = Snapshot::open(&source_dir)?;

        let offline = complete(download_snapshot(
            &download_dir,
            |target| {
                ready(
                    serve(&server, &target)
                        .and_then(|body| body.context("missing fixture response")),
                )
            },
            |_, _| Ok(()),
        ))?;
        for (path, expected) in [
            ("/reader-data/private-reader-config.json", config.as_slice()),
            ("/reader-data/library-pins.json", pins.as_slice()),
            (
                "/reader-data/library/0123456789abcdef01234567.json",
                metadata.as_slice(),
            ),
        ] {
            let response = crate::api::read(&offline, path)?;
            assert_eq!(response.code, 200, "{path}");
            assert_eq!(response.content_type, "application/json", "{path}");
            assert_eq!(response.body, expected, "{path}");
        }
        Ok(())
    }
}
