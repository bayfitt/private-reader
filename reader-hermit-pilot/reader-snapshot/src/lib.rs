use anyhow::{ensure, Context, Result};
use rkyv::util::AlignedVec;
use rkyv::Archive;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::VecDeque;
use std::fs::File;
#[cfg(feature = "builder")]
use std::fs::{self, OpenOptions};
use std::io::Read;
#[cfg(feature = "builder")]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MANIFEST_MAGIC: &[u8; 7] = b"RSNAP\0\x01";
const MANIFEST_FILE: &str = "manifest.bin";
pub const DEFAULT_MAX_SHARD_BYTES: u64 = 8 * 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 8 * 1024 * 1024;
const MAX_SHARDS: usize = 4096;
const MAX_ENTRIES_PER_SHARD: usize = 250_000;
#[cfg(feature = "builder")]
const SHARD_HEADROOM_BYTES: usize = 1024;
const MAX_LINKS: usize = 12_000;

#[cfg(any(target_os = "hermit", test))]
const GUEST_PAGE_BYTES: usize = 4096;

/// Keep every guest filesystem read inside one guest physical page.
#[cfg(any(target_os = "hermit", test))]
fn read_exact_page_bounded(file: &mut File, mut buffer: &mut [u8]) -> std::io::Result<()> {
    while !buffer.is_empty() {
        let page_offset = (buffer.as_ptr() as usize) % GUEST_PAGE_BYTES;
        let chunk_len = buffer.len().min(GUEST_PAGE_BYTES - page_offset);
        file.read_exact(&mut buffer[..chunk_len])?;
        buffer = &mut buffer[chunk_len..];
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum MapId {
    Objects = 0,
    Alias = 1,
    BookIndex = 2,
    EditionByTitle = 3,
    EditionById = 4,
    NativeMetadata = 5,
    Link = 6,
    ProofGroup = 7,
    ProofBucket = 8,
}

impl MapId {
    pub const ALL: [Self; 9] = [
        Self::Objects,
        Self::Alias,
        Self::BookIndex,
        Self::EditionByTitle,
        Self::EditionById,
        Self::NativeMetadata,
        Self::Link,
        Self::ProofGroup,
        Self::ProofBucket,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Objects => "objects",
            Self::Alias => "alias",
            Self::BookIndex => "book_index",
            Self::EditionByTitle => "edition_by_title",
            Self::EditionById => "edition_by_id",
            Self::NativeMetadata => "native_metadata",
            Self::Link => "link",
            Self::ProofGroup => "proof_group",
            Self::ProofBucket => "proof_bucket",
        }
    }

    fn from_u8(value: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|map| *map as u8 == value)
    }
}

#[cfg(feature = "builder")]
#[derive(Clone, Debug)]
pub struct RawEntry {
    pub key: Vec<u8>,
    pub order: i64,
    pub suffix: Vec<u8>,
    pub payload: Vec<u8>,
}

#[cfg(feature = "builder")]
impl RawEntry {
    pub fn new(
        key: impl AsRef<[u8]>,
        order: i64,
        suffix: impl AsRef<[u8]>,
        payload: Vec<u8>,
    ) -> Self {
        Self {
            key: key.as_ref().to_vec(),
            order,
            suffix: suffix.as_ref().to_vec(),
            payload,
        }
    }
}

/// Encode a signed SQLite integer so its bytes sort in numeric order.
pub fn ordered_i64_key(value: i64) -> Vec<u8> {
    (((value as u64) ^ (1_u64 << 63)).to_be_bytes()).to_vec()
}

/// Encode the complete proof-bucket primary key so a request needs only one exact shard lookup.
pub fn proof_bucket_archive_key(key: &str, rank: i64, prefix: &str) -> Vec<u8> {
    let mut encoded = Vec::with_capacity(key.len() + 1 + 8 + prefix.len());
    encoded.extend_from_slice(key.as_bytes());
    encoded.push(0);
    encoded.extend_from_slice(&ordered_i64_key(rank));
    encoded.extend_from_slice(prefix.as_bytes());
    encoded
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Manifest {
    version: u8,
    max_shard_bytes: u64,
    maps: Vec<MapMeta>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct MapMeta {
    map_id: u8,
    record_count: u64,
    shards: Vec<ShardMeta>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ShardMeta {
    index: u32,
    first_key: Vec<u8>,
    last_key: Vec<u8>,
    file_len: u64,
    digest: [u8; 32],
    record_count: u32,
}

#[derive(Archive, rkyv::Serialize, rkyv::Deserialize)]
struct Shard {
    version: u8,
    map_id: u8,
    entries: Vec<Entry>,
}

#[derive(Archive, rkyv::Serialize, rkyv::Deserialize, Clone)]
struct Entry {
    key: Vec<u8>,
    order: i64,
    suffix: Vec<u8>,
    payload: Vec<u8>,
}

#[cfg(feature = "builder")]
impl From<RawEntry> for Entry {
    fn from(entry: RawEntry) -> Self {
        Self {
            key: entry.key,
            order: entry.order,
            suffix: entry.suffix,
            payload: entry.payload,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct MetadataValue {
    sha256: String,
    provider: Vec<u8>,
    payload: String,
}

#[derive(Serialize, Deserialize)]
struct LinkValue {
    other: String,
    kind: String,
}

#[derive(Serialize, Deserialize)]
struct ProofGroupValue {
    release: String,
    prefix: usize,
    fields: Vec<u8>,
}

#[cfg(feature = "builder")]
pub fn encode_metadata(sha256: String, provider: Vec<u8>, payload: String) -> Result<Vec<u8>> {
    postcard::to_allocvec(&MetadataValue {
        sha256,
        provider,
        payload,
    })
    .context("encode metadata snapshot row")
}

#[cfg(feature = "builder")]
pub fn encode_link(other: String, kind: String) -> Result<Vec<u8>> {
    postcard::to_allocvec(&LinkValue { other, kind }).context("encode link snapshot row")
}

#[cfg(feature = "builder")]
pub fn encode_proof_group(release: String, prefix: usize, fields: Vec<u8>) -> Result<Vec<u8>> {
    postcard::to_allocvec(&ProofGroupValue {
        release,
        prefix,
        fields,
    })
    .context("encode proof group snapshot row")
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Link {
    pub anchor: String,
    pub row: i64,
    pub rowid: i64,
    pub other: String,
    pub kind: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProofGroup {
    pub rank: i64,
    pub release: String,
    pub prefix: usize,
    pub fields: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ReadStats {
    pub shard_loads: u64,
    pub shard_bytes_read: u64,
    pub largest_shard_read: u64,
}

struct CachedShard {
    index: u32,
    shard: Shard,
    bytes: usize,
}

#[derive(Default)]
struct ShardCache {
    shards: VecDeque<CachedShard>,
    bytes: usize,
    budget: usize,
}

/// Read-only lookup access to the eight shipped Reader snapshot tables.
///
/// The archive is split into sorted, independently checked shards. Readers retain
/// the last verified shard by default. Hermit also bounds each file read to one guest page.
pub struct Snapshot {
    root: PathBuf,
    manifest_id: String,
    manifest: Manifest,
    cache: Mutex<ShardCache>,
    stats: Mutex<ReadStats>,
}

impl Snapshot {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_cache_budget(root, 0)
    }

    /// Retain recently used, fully verified shards from an immutable snapshot.
    /// The budget counts decoded allocations. At least one shard is retained.
    pub fn open_with_cache_budget(root: impl AsRef<Path>, budget: usize) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let manifest_path = root.join(MANIFEST_FILE);
        let mut file = File::open(&manifest_path)
            .with_context(|| format!("open snapshot manifest {}", manifest_path.display()))?;
        ensure!(
            file.metadata()?.is_file(),
            "snapshot manifest must be a regular file"
        );
        let file_len = file.metadata()?.len();
        ensure!(
            file_len <= MAX_MANIFEST_BYTES as u64,
            "snapshot manifest exceeds the size limit"
        );
        let length = usize::try_from(file_len).context("snapshot manifest is too large")?;
        let mut bytes = vec![0; length];
        #[cfg(target_os = "hermit")]
        read_exact_page_bounded(&mut file, &mut bytes).context("read snapshot manifest")?;
        #[cfg(not(target_os = "hermit"))]
        file.read_exact(&mut bytes)
            .context("read snapshot manifest")?;
        let mut trailing = [0; 1];
        ensure!(
            file.read(&mut trailing)? == 0,
            "snapshot manifest grew while reading"
        );
        let payload = bytes
            .strip_prefix(MANIFEST_MAGIC)
            .context("unrecognized snapshot manifest format")?;
        let manifest_id = blake3::hash(&bytes).to_hex().to_string();
        let (manifest, trailing): (Manifest, &[u8]) =
            postcard::take_from_bytes(payload).context("decode snapshot manifest")?;
        ensure!(trailing.is_empty(), "snapshot manifest has trailing bytes");
        validate_manifest(&manifest)?;

        Ok(Self {
            root,
            manifest_id,
            manifest,
            cache: Mutex::new(ShardCache {
                budget,
                ..ShardCache::default()
            }),
            stats: Mutex::new(ReadStats::default()),
        })
    }

    pub fn read_stats(&self) -> ReadStats {
        *self.stats.lock().expect("snapshot stats lock poisoned")
    }

    pub fn shard_count(&self) -> usize {
        self.manifest.maps.iter().map(|map| map.shards.len()).sum()
    }

    /// Stream verified rows in archive order for an offline repack. Never
    /// expose host build operations to the data server.
    #[cfg(feature = "builder")]
    pub fn raw_rows(&self, map: MapId) -> impl Iterator<Item = Result<RawEntry>> + '_ {
        self.manifest.maps[map as usize]
            .shards
            .iter()
            .flat_map(move |meta| {
                let (entries, error) = match self.read_shard(map, meta) {
                    Ok(shard) => (shard.entries, None),
                    Err(err) => (Vec::new(), Some(Err(err))),
                };
                error.into_iter().chain(entries.into_iter().map(|e| {
                    Ok(RawEntry {
                        key: e.key,
                        order: e.order,
                        suffix: e.suffix,
                        payload: e.payload,
                    })
                }))
            })
    }

    pub fn max_shard_bytes(&self) -> u64 {
        self.manifest.max_shard_bytes
    }

    pub fn table_counts(&self) -> Vec<(&'static str, u64)> {
        self.manifest
            .maps
            .iter()
            .filter_map(|map| MapId::from_u8(map.map_id).map(|id| (id.name(), map.record_count)))
            .collect()
    }

    pub fn verify_all_shards(&self) -> Result<()> {
        let mut cache = self.cache.lock().expect("snapshot shard lock poisoned");
        cache.shards.clear();
        cache.bytes = 0;
        for map in &self.manifest.maps {
            let map_id = MapId::from_u8(map.map_id).context("unknown snapshot map id")?;
            for metadata in &map.shards {
                self.load_cached_shard(map_id, metadata, &mut cache)?;
            }
        }
        Ok(())
    }

    pub fn object(&self, path: &str) -> Result<Option<(usize, Vec<u8>)>> {
        let entries = self.entries_for_key(MapId::Objects, path.as_bytes())?;
        let Some(entry) = unique_entry(entries, "object path")? else {
            return Ok(None);
        };
        let bytes = usize::try_from(entry.order).context("object size is outside usize range")?;
        Ok(Some((bytes, entry.payload)))
    }

    pub fn alias(&self, name: &str) -> Result<Option<String>> {
        self.optional_text(MapId::Alias, name.as_bytes(), "alias title")
    }

    pub fn book_fields(&self, title: &str) -> Result<Option<Vec<u8>>> {
        let entries = self.entries_for_key(MapId::BookIndex, title.as_bytes())?;
        Ok(unique_entry(entries, "book index title")?.map(|entry| entry.payload))
    }

    pub fn editions(&self, title: &str) -> Result<Vec<(i64, Vec<u8>)>> {
        let entries = self.entries_for_key(MapId::EditionByTitle, title.as_bytes())?;
        Ok(entries
            .into_iter()
            .map(|entry| (entry.order, entry.payload))
            .collect())
    }

    pub fn chapter(&self, id: i64) -> Result<Option<Vec<u8>>> {
        let entries = self.entries_for_key(MapId::EditionById, &ordered_i64_key(id))?;
        Ok(unique_entry(entries, "edition id")?.map(|entry| entry.payload))
    }

    pub fn metadata(&self, section: &str) -> Result<Option<(String, Vec<u8>, String)>> {
        let entries = self.entries_for_key(MapId::NativeMetadata, section.as_bytes())?;
        let Some(entry) = unique_entry(entries, "metadata section")? else {
            return Ok(None);
        };
        let value: MetadataValue =
            postcard::from_bytes(&entry.payload).context("decode metadata archive record")?;
        Ok(Some((value.sha256, value.provider, value.payload)))
    }

    pub fn links(&self, section: &str) -> Result<Vec<Link>> {
        let upper = format!("{section};");
        let entries = self.entries_in_range(MapId::Link, section.as_bytes(), upper.as_bytes())?;
        let lower = format!("{section}:");
        let mut links = Vec::new();
        for entry in entries {
            let anchor = std::str::from_utf8(&entry.key).context("link anchor is not UTF-8")?;
            if anchor != section && !(anchor >= lower.as_str() && anchor < upper.as_str()) {
                continue;
            }
            let value: LinkValue =
                postcard::from_bytes(&entry.payload).context("decode link archive record")?;
            let rowid = decode_ordered_i64(&entry.suffix)?;
            links.push(Link {
                anchor: anchor.to_owned(),
                row: entry.order,
                rowid,
                other: value.other,
                kind: value.kind,
            });
        }
        links.sort_unstable_by_key(|link| (link.row, link.rowid));
        links.truncate(MAX_LINKS);
        Ok(links)
    }

    pub fn proof_groups(&self, key: &str) -> Result<Vec<ProofGroup>> {
        let entries = self.entries_for_key(MapId::ProofGroup, key.as_bytes())?;
        entries
            .into_iter()
            .map(|entry| {
                let value: ProofGroupValue = postcard::from_bytes(&entry.payload)
                    .context("decode proof group archive record")?;
                Ok(ProofGroup {
                    rank: entry.order,
                    release: value.release,
                    prefix: value.prefix,
                    fields: value.fields,
                })
            })
            .collect()
    }

    pub fn proof_bucket(&self, key: &str, rank: i64, prefix: &str) -> Result<Option<Vec<u8>>> {
        let archive_key = proof_bucket_archive_key(key, rank, prefix);
        let entries = self.entries_for_key(MapId::ProofBucket, &archive_key)?;
        Ok(unique_entry(entries, "proof bucket key")?.map(|entry| entry.payload))
    }

    fn optional_text(&self, map: MapId, key: &[u8], description: &str) -> Result<Option<String>> {
        let entries = self.entries_for_key(map, key)?;
        unique_entry(entries, description)?
            .map(|entry| {
                String::from_utf8(entry.payload).context("snapshot text value is not UTF-8")
            })
            .transpose()
    }

    fn entries_for_key(&self, map_id: MapId, key: &[u8]) -> Result<Vec<Entry>> {
        let map = &self.manifest.maps[map_id as usize];
        let first = map
            .shards
            .partition_point(|shard| shard.last_key.as_slice() < key);
        let mut cache = self.cache.lock().expect("snapshot shard lock poisoned");
        let mut found = Vec::new();
        for metadata in map.shards[first..]
            .iter()
            .take_while(|shard| shard.first_key.as_slice() <= key)
        {
            if metadata.last_key.as_slice() < key {
                continue;
            }
            let shard = self.load_cached_shard(map_id, metadata, &mut cache)?;
            found.extend(
                shard
                    .entries
                    .iter()
                    .filter(|entry| entry.key.as_slice() == key)
                    .cloned(),
            );
        }
        Ok(found)
    }

    fn entries_in_range(&self, map_id: MapId, lower: &[u8], upper: &[u8]) -> Result<Vec<Entry>> {
        let map = &self.manifest.maps[map_id as usize];
        let first = map
            .shards
            .partition_point(|shard| shard.last_key.as_slice() < lower);
        let mut cache = self.cache.lock().expect("snapshot shard lock poisoned");
        let mut found = Vec::new();
        for metadata in map.shards[first..]
            .iter()
            .take_while(|shard| shard.first_key.as_slice() < upper)
        {
            if metadata.last_key.as_slice() < lower {
                continue;
            }
            let shard = self.load_cached_shard(map_id, metadata, &mut cache)?;
            found.extend(
                shard
                    .entries
                    .iter()
                    .filter(|entry| entry.key.as_slice() >= lower && entry.key.as_slice() < upper)
                    .cloned(),
            );
        }
        Ok(found)
    }

    fn load_cached_shard<'a>(
        &self,
        map_id: MapId,
        metadata: &ShardMeta,
        cache: &'a mut ShardCache,
    ) -> Result<&'a Shard> {
        let position = cache
            .shards
            .iter()
            .position(|cached| cached.index == metadata.index);
        let cached = if let Some(position) = position {
            cache.shards.remove(position).expect("found snapshot shard")
        } else {
            if cache.budget == 0 {
                // Keep the single-shard reader's peak allocation unchanged.
                cache.shards.clear();
                cache.bytes = 0;
            }
            let shard = self.read_shard(map_id, metadata)?;
            let bytes = shard.entries.iter().fold(
                shard.entries.capacity() * std::mem::size_of::<Entry>(),
                |total, entry| {
                    total
                        + entry.key.capacity()
                        + entry.suffix.capacity()
                        + entry.payload.capacity()
                },
            );
            while cache.bytes.saturating_add(bytes) > cache.budget {
                let Some(oldest) = cache.shards.pop_front() else {
                    break;
                };
                cache.bytes -= oldest.bytes;
            }
            cache.bytes += bytes;
            CachedShard {
                index: metadata.index,
                shard,
                bytes,
            }
        };
        cache.shards.push_back(cached);
        Ok(&cache.shards.back().expect("loaded snapshot shard").shard)
    }

    fn read_shard(&self, map_id: MapId, metadata: &ShardMeta) -> Result<Shard> {
        let path = self.root.join(shard_filename(metadata.index));
        let mut file =
            File::open(&path).with_context(|| format!("open snapshot shard {}", path.display()))?;
        let actual = file.metadata()?;
        ensure!(actual.is_file(), "snapshot shard must be a regular file");
        ensure!(
            actual.len() == metadata.file_len && actual.len() <= self.manifest.max_shard_bytes,
            "snapshot shard size differs from the manifest or exceeds its limit"
        );
        let length = usize::try_from(actual.len()).context("snapshot shard is too large")?;
        let mut bytes: AlignedVec = AlignedVec::with_capacity(length);
        bytes.resize(length, 0);
        #[cfg(target_os = "hermit")]
        read_exact_page_bounded(&mut file, &mut bytes).context("read snapshot shard")?;
        #[cfg(not(target_os = "hermit"))]
        file.read_exact(&mut bytes).context("read snapshot shard")?;
        let mut trailing = [0; 1];
        ensure!(
            file.read(&mut trailing)? == 0,
            "snapshot shard grew while reading"
        );
        ensure!(
            <[u8; 32]>::from(Sha256::digest(&bytes)) == metadata.digest,
            "snapshot shard digest differs from the manifest"
        );
        let archived = rkyv::access::<ArchivedShard, rkyv::rancor::Error>(&bytes)
            .context("validate snapshot shard")?;
        let shard = rkyv::deserialize::<Shard, rkyv::rancor::Error>(archived)
            .context("decode snapshot shard")?;
        validate_shard(&shard, metadata, map_id)?;
        let mut stats = self.stats.lock().expect("snapshot stats lock poisoned");
        stats.shard_loads = stats
            .shard_loads
            .checked_add(1)
            .context("shard load count overflow")?;
        stats.shard_bytes_read = stats
            .shard_bytes_read
            .checked_add(actual.len())
            .context("shard byte count overflow")?;
        stats.largest_shard_read = stats.largest_shard_read.max(actual.len());
        Ok(shard)
    }
}

fn unique_entry(mut entries: Vec<Entry>, description: &str) -> Result<Option<Entry>> {
    ensure!(entries.len() <= 1, "duplicate {description} in snapshot");
    Ok(entries.pop())
}

fn decode_ordered_i64(bytes: &[u8]) -> Result<i64> {
    let encoded: [u8; 8] = bytes.try_into().context("invalid ordered integer key")?;
    Ok((u64::from_be_bytes(encoded) ^ (1_u64 << 63)) as i64)
}

fn compare_entry(left: &Entry, right: &Entry) -> Ordering {
    left.key
        .cmp(&right.key)
        .then_with(|| left.order.cmp(&right.order))
        .then_with(|| left.suffix.cmp(&right.suffix))
}

fn shard_filename(index: u32) -> String {
    format!("shard-{index:06}.rkyv")
}

fn validate_manifest(manifest: &Manifest) -> Result<()> {
    ensure!(
        manifest.version == 1,
        "unsupported snapshot manifest version"
    );
    ensure!(
        (16..=DEFAULT_MAX_SHARD_BYTES).contains(&manifest.max_shard_bytes),
        "snapshot manifest shard limit is invalid"
    );
    ensure!(
        manifest.maps.len() == MapId::ALL.len(),
        "snapshot map count differs"
    );
    let mut next_index = 0_u32;
    for (expected, map) in MapId::ALL.iter().zip(&manifest.maps) {
        ensure!(
            map.map_id == *expected as u8,
            "snapshot map ordering differs"
        );
        let count = map.shards.iter().try_fold(0_u64, |total, shard| {
            ensure!(
                shard.index == next_index,
                "snapshot shard indexes are not contiguous"
            );
            next_index = next_index
                .checked_add(1)
                .context("snapshot shard index overflow")?;
            ensure!(
                next_index as usize <= MAX_SHARDS,
                "snapshot has too many shards"
            );
            ensure!(
                !shard.first_key.is_empty() || !shard.last_key.is_empty(),
                "snapshot shard has an empty key range"
            );
            ensure!(
                shard.first_key <= shard.last_key,
                "snapshot shard key range is inverted"
            );
            ensure!(
                shard.file_len > 0 && shard.file_len <= manifest.max_shard_bytes,
                "snapshot shard length is invalid"
            );
            ensure!(
                shard.record_count > 0 && shard.record_count as usize <= MAX_ENTRIES_PER_SHARD,
                "snapshot shard record count is invalid"
            );
            Ok(total + u64::from(shard.record_count))
        })?;
        ensure!(
            count == map.record_count,
            "snapshot map record count differs"
        );
        ensure!(
            map.shards
                .windows(2)
                .all(|pair| pair[0].first_key <= pair[1].first_key
                    && pair[0].last_key <= pair[1].last_key),
            "snapshot shard ranges are out of order"
        );
    }
    Ok(())
}

fn validate_shard(shard: &Shard, metadata: &ShardMeta, map_id: MapId) -> Result<()> {
    ensure!(shard.version == 1, "unsupported snapshot shard version");
    ensure!(
        shard.map_id == map_id as u8,
        "snapshot shard map id differs from the manifest"
    );
    ensure!(
        shard.entries.len() == metadata.record_count as usize,
        "snapshot shard record count differs"
    );
    ensure!(
        shard.entries.len() <= MAX_ENTRIES_PER_SHARD,
        "snapshot shard contains too many entries"
    );
    ensure!(
        !shard.entries.is_empty(),
        "snapshot shard contains no entries"
    );
    ensure!(
        shard.entries.first().map(|entry| entry.key.as_slice())
            == Some(metadata.first_key.as_slice())
            && shard.entries.last().map(|entry| entry.key.as_slice())
                == Some(metadata.last_key.as_slice()),
        "snapshot shard key bounds differ from its manifest"
    );
    ensure!(
        shard
            .entries
            .windows(2)
            .all(|pair| compare_entry(&pair[0], &pair[1]) == Ordering::Less),
        "snapshot shard entries are not strictly sorted"
    );
    Ok(())
}

/// A streaming writer used by the host-only exporter and by small fixtures.
#[cfg(feature = "builder")]
pub struct SnapshotBuilder {
    output: PathBuf,
    staging: PathBuf,
    max_shard_bytes: u64,
    next_index: u32,
    maps: Vec<MapMeta>,
    seen_maps: [bool; 9],
    finished: bool,
}

#[cfg(feature = "builder")]
impl SnapshotBuilder {
    pub fn create(output: impl AsRef<Path>) -> Result<Self> {
        Self::with_max_shard_bytes(output, DEFAULT_MAX_SHARD_BYTES)
    }

    pub fn with_max_shard_bytes(output: impl AsRef<Path>, max_shard_bytes: u64) -> Result<Self> {
        ensure!(
            (16..=DEFAULT_MAX_SHARD_BYTES).contains(&max_shard_bytes),
            "max_shard_bytes must be between 16 bytes and {DEFAULT_MAX_SHARD_BYTES} bytes"
        );
        let output = output.as_ref().to_path_buf();
        ensure!(!output.exists(), "snapshot output already exists");
        let parent = output
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent).context("create snapshot parent directory")?;
        let final_name = output
            .file_name()
            .context("snapshot output must have a name")?;
        let mut staging = None;
        for attempt in 0..32_u32 {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .context("system clock predates Unix epoch")?
                .as_nanos();
            let candidate = parent.join(format!(
                ".{}.snapshot-{}-{nonce}-{attempt}.partial",
                final_name.to_string_lossy(),
                std::process::id()
            ));
            match fs::create_dir(&candidate) {
                Ok(()) => {
                    set_private_dir(&candidate)?;
                    staging = Some(candidate);
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error).context("create snapshot staging directory"),
            }
        }
        let staging = staging.context("could not allocate a unique snapshot staging directory")?;
        Ok(Self {
            output,
            staging,
            max_shard_bytes,
            next_index: 0,
            maps: MapId::ALL
                .iter()
                .map(|id| MapMeta {
                    map_id: *id as u8,
                    record_count: 0,
                    shards: Vec::new(),
                })
                .collect(),
            seen_maps: [false; 9],
            finished: false,
        })
    }

    pub fn add_map<I>(&mut self, map_id: MapId, rows: I) -> Result<()>
    where
        I: IntoIterator<Item = Result<RawEntry>>,
    {
        self.add_map_with_shard_target(map_id, self.max_shard_bytes, rows)
    }

    /// Group entries for interactive reads. Each shard keeps the existing
    /// format limit, and a large entry can occupy a shard by itself.
    pub fn add_map_for_random_reads<I>(&mut self, map_id: MapId, rows: I) -> Result<()>
    where
        I: IntoIterator<Item = Result<RawEntry>>,
    {
        const KIB: u64 = 1024;
        let target = match map_id {
            MapId::Objects | MapId::ProofBucket => 512 * KIB,
            MapId::EditionById => 1536 * KIB,
            MapId::NativeMetadata => 256 * KIB,
            _ => 128 * KIB,
        };
        self.add_map_with_shard_target(map_id, target.min(self.max_shard_bytes), rows)
    }

    /// Group small entries within a target size. An otherwise valid entry
    /// larger than the target gets its own shard.
    fn add_map_with_shard_target<I>(
        &mut self,
        map_id: MapId,
        target_bytes: u64,
        rows: I,
    ) -> Result<()>
    where
        I: IntoIterator<Item = Result<RawEntry>>,
    {
        ensure!(
            (16..=self.max_shard_bytes).contains(&target_bytes),
            "snapshot shard target exceeds format limits"
        );
        let slot = map_id as usize;
        ensure!(!self.seen_maps[slot], "snapshot map was added twice");
        self.seen_maps[slot] = true;
        let max_bytes = self.max_shard_bytes as usize;
        let target = target_bytes as usize;
        let flush_threshold = target - SHARD_HEADROOM_BYTES.min(target / 8);
        let mut entries = Vec::new();
        let mut estimated_bytes = 0_usize;
        let mut prior: Option<(Vec<u8>, i64, Vec<u8>)> = None;

        for raw in rows {
            let entry = Entry::from(raw?);
            let sort_key = (entry.key.clone(), entry.order, entry.suffix.clone());
            if let Some(previous) = &prior {
                ensure!(
                    previous < &sort_key,
                    "{} rows are not strictly ordered by key",
                    map_id.name()
                );
            }
            let estimate = entry
                .key
                .len()
                .checked_add(entry.suffix.len())
                .and_then(|size| size.checked_add(entry.payload.len()))
                .and_then(|size| size.checked_add(96))
                .context("snapshot row size overflow")?;
            ensure!(
                estimate <= max_bytes,
                "{} row exceeds the shard size limit",
                map_id.name()
            );
            if !entries.is_empty() && estimated_bytes.saturating_add(estimate) > flush_threshold {
                self.flush_map_shard(map_id, slot, &mut entries)?;
                estimated_bytes = 0;
            }
            estimated_bytes = estimated_bytes.saturating_add(estimate);
            self.maps[slot].record_count = self.maps[slot]
                .record_count
                .checked_add(1)
                .context("snapshot map record count overflow")?;
            prior = Some(sort_key);
            entries.push(entry);
        }
        if !entries.is_empty() {
            self.flush_map_shard(map_id, slot, &mut entries)?;
        }
        Ok(())
    }

    fn flush_map_shard(
        &mut self,
        map_id: MapId,
        slot: usize,
        entries: &mut Vec<Entry>,
    ) -> Result<()> {
        ensure!(!entries.is_empty(), "cannot write an empty snapshot shard");
        ensure!(
            (self.next_index as usize) < MAX_SHARDS,
            "snapshot has too many shards"
        );
        let shard = Shard {
            version: 1,
            map_id: map_id as u8,
            entries: std::mem::take(entries),
        };
        ensure!(
            shard.entries.len() <= MAX_ENTRIES_PER_SHARD,
            "snapshot shard contains too many records"
        );
        let bytes =
            rkyv::to_bytes::<rkyv::rancor::Error>(&shard).context("serialize snapshot shard")?;
        ensure!(
            bytes.len() as u64 <= self.max_shard_bytes,
            "serialized snapshot shard exceeds the size limit"
        );
        let index = self.next_index;
        let filename = shard_filename(index);
        let path = self.staging.join(filename);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .with_context(|| format!("create snapshot shard {}", path.display()))?;
        set_private_file(&path)?;
        file.write_all(&bytes).context("write snapshot shard")?;
        file.flush().context("flush snapshot shard")?;
        let first_key = shard.entries.first().expect("nonempty entries").key.clone();
        let last_key = shard.entries.last().expect("nonempty entries").key.clone();
        self.maps[slot].shards.push(ShardMeta {
            index,
            first_key,
            last_key,
            file_len: bytes.len() as u64,
            digest: Sha256::digest(&bytes).into(),
            record_count: u32::try_from(shard.entries.len())
                .context("shard record count overflow")?,
        });
        self.next_index += 1;
        Ok(())
    }

    pub fn finish(mut self) -> Result<()> {
        ensure!(
            self.seen_maps.iter().all(|seen| *seen),
            "snapshot is missing a table map"
        );
        let manifest = Manifest {
            version: 1,
            max_shard_bytes: self.max_shard_bytes,
            maps: std::mem::take(&mut self.maps),
        };
        validate_manifest(&manifest)?;
        let mut bytes = Vec::with_capacity(MANIFEST_MAGIC.len() + 256);
        bytes.extend_from_slice(MANIFEST_MAGIC);
        bytes.extend_from_slice(
            &postcard::to_allocvec(&manifest).context("encode snapshot manifest")?,
        );
        ensure!(
            bytes.len() <= MAX_MANIFEST_BYTES,
            "snapshot manifest exceeds the size limit"
        );
        let path = self.staging.join(MANIFEST_FILE);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .with_context(|| format!("create snapshot manifest {}", path.display()))?;
        set_private_file(&path)?;
        file.write_all(&bytes).context("write snapshot manifest")?;
        file.flush().context("flush snapshot manifest")?;
        ensure!(
            !self.output.exists(),
            "snapshot output appeared during export"
        );
        fs::rename(&self.staging, &self.output).context("publish snapshot archive")?;
        self.finished = true;
        Ok(())
    }
}

#[cfg(feature = "builder")]
impl Drop for SnapshotBuilder {
    fn drop(&mut self) {
        if !self.finished {
            let _ = fs::remove_dir_all(&self.staging);
        }
    }
}

#[cfg(all(feature = "builder", unix))]
fn set_private_dir(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .context("set snapshot staging directory permissions")
}

#[cfg(all(feature = "builder", not(unix)))]
fn set_private_dir(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(all(feature = "builder", unix))]
fn set_private_file(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .context("set snapshot file permissions")
}

#[cfg(all(feature = "builder", not(unix)))]
fn set_private_file(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(all(test, feature = "builder"))]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "reader-snapshot-{name}-{}-{nonce}",
            std::process::id()
        ))
    }

    #[test]
    fn fixture_round_trips_exact_table_shapes_and_splits_one_key_across_shards() {
        let path = scratch("roundtrip");
        let mut builder = SnapshotBuilder::with_max_shard_bytes(&path, 512).unwrap();
        builder
            .add_map_with_shard_target(
                MapId::Objects,
                128,
                vec![
                    Ok(RawEntry::new("/api/a", 3, [], b"gzip-a".to_vec())),
                    Ok(RawEntry::new("/api/b", 3, [], b"gzip-b".to_vec())),
                    Ok(RawEntry::new("/api/larger", 300, [], vec![7; 200])),
                ],
            )
            .unwrap();
        builder
            .add_map(
                MapId::Alias,
                vec![Ok(RawEntry::new("berakhot", 0, [], b"Berakhot".to_vec()))],
            )
            .unwrap();
        builder
            .add_map(
                MapId::BookIndex,
                vec![Ok(RawEntry::new(
                    "Berakhot",
                    0,
                    [],
                    b"{\"schema\":1}".to_vec(),
                ))],
            )
            .unwrap();
        builder
            .add_map(
                MapId::EditionByTitle,
                vec![
                    Ok(RawEntry::new("Berakhot", 7, [], b"fields-seven".to_vec())),
                    Ok(RawEntry::new("Berakhot", 8, [], b"fields-eight".to_vec())),
                ],
            )
            .unwrap();
        builder
            .add_map(
                MapId::EditionById,
                vec![Ok(RawEntry::new(
                    ordered_i64_key(7),
                    0,
                    [],
                    b"chapter-seven-gzip".to_vec(),
                ))],
            )
            .unwrap();
        let metadata = MetadataValue {
            sha256: "sha".to_owned(),
            provider: b"provider-raw".to_vec(),
            payload: "payload-raw".to_owned(),
        };
        builder
            .add_map(
                MapId::NativeMetadata,
                vec![Ok(RawEntry::new(
                    "Berakhot 2a",
                    0,
                    [],
                    postcard::to_allocvec(&metadata).unwrap(),
                ))],
            )
            .unwrap();
        let link = LinkValue {
            other: "Genesis 1:1".to_owned(),
            kind: "ref".to_owned(),
        };
        builder
            .add_map(
                MapId::Link,
                vec![Ok(RawEntry::new(
                    "Berakhot 2a:1",
                    2,
                    ordered_i64_key(12),
                    postcard::to_allocvec(&link).unwrap(),
                ))],
            )
            .unwrap();
        let group = ProofGroupValue {
            release: "release".to_owned(),
            prefix: 4,
            fields: b"proof-fields".to_vec(),
        };
        builder
            .add_map(
                MapId::ProofGroup,
                vec![Ok(RawEntry::new(
                    "proof-key",
                    0,
                    [],
                    postcard::to_allocvec(&group).unwrap(),
                ))],
            )
            .unwrap();
        builder
            .add_map(
                MapId::ProofBucket,
                vec![
                    Ok(RawEntry::new(
                        proof_bucket_archive_key("proof-key", 0, "a1"),
                        0,
                        [],
                        b"gzip-proof-a".to_vec(),
                    )),
                    Ok(RawEntry::new(
                        proof_bucket_archive_key("proof-key", 0, "b2"),
                        0,
                        [],
                        b"gzip-proof-b".to_vec(),
                    )),
                ],
            )
            .unwrap();
        builder.finish().unwrap();

        let snapshot = Snapshot::open_with_cache_budget(&path, 16 * 1024).unwrap();
        assert_eq!(
            snapshot.object("/api/a").unwrap(),
            Some((3, b"gzip-a".to_vec()))
        );
        assert_eq!(
            snapshot.object("/api/larger").unwrap(),
            Some((300, vec![7; 200]))
        );
        assert_eq!(
            snapshot.alias("berakhot").unwrap().as_deref(),
            Some("Berakhot")
        );
        assert_eq!(
            snapshot.book_fields("Berakhot").unwrap().unwrap(),
            b"{\"schema\":1}"
        );
        assert_eq!(
            snapshot.editions("Berakhot").unwrap(),
            vec![(7, b"fields-seven".to_vec()), (8, b"fields-eight".to_vec())]
        );
        assert_eq!(snapshot.chapter(7).unwrap().unwrap(), b"chapter-seven-gzip");
        let working_set = snapshot.read_stats();
        assert_eq!(
            snapshot.alias("berakhot").unwrap().as_deref(),
            Some("Berakhot")
        );
        assert_eq!(snapshot.chapter(7).unwrap().unwrap(), b"chapter-seven-gzip");
        assert_eq!(snapshot.read_stats(), working_set);

        let eviction = Snapshot::open_with_cache_budget(&path, 1).unwrap();
        eviction.alias("berakhot").unwrap();
        eviction.chapter(7).unwrap();
        eviction.alias("berakhot").unwrap();
        assert_eq!(eviction.read_stats().shard_loads, 3);
        assert_eq!(
            snapshot.metadata("Berakhot 2a").unwrap(),
            Some((
                "sha".to_owned(),
                b"provider-raw".to_vec(),
                "payload-raw".to_owned()
            ))
        );
        assert_eq!(
            snapshot.links("Berakhot 2a").unwrap(),
            vec![Link {
                anchor: "Berakhot 2a:1".to_owned(),
                row: 2,
                rowid: 12,
                other: "Genesis 1:1".to_owned(),
                kind: "ref".to_owned(),
            }]
        );
        assert_eq!(
            snapshot.proof_groups("proof-key").unwrap(),
            vec![ProofGroup {
                rank: 0,
                release: "release".to_owned(),
                prefix: 4,
                fields: b"proof-fields".to_vec(),
            }]
        );
        assert_eq!(
            snapshot.proof_bucket("proof-key", 0, "b2").unwrap(),
            Some(b"gzip-proof-b".to_vec())
        );
        assert_eq!(
            snapshot.manifest.maps[MapId::Objects as usize].shards.len(),
            3
        );
        assert_eq!(snapshot.shard_count(), 11);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn page_bounded_reader_handles_unaligned_multi_page_buffers() {
        let path = scratch("pages");
        let contents: Vec<u8> = (0..20_000).map(|value| (value % 251) as u8).collect();
        fs::write(&path, &contents).unwrap();
        let mut file = File::open(&path).unwrap();
        let mut storage = vec![0; contents.len() + 19];
        let target = &mut storage[13..13 + contents.len()];
        read_exact_page_bounded(&mut file, target).unwrap();
        assert_eq!(target, contents.as_slice());
        fs::remove_file(path).unwrap();
    }
}
#[cfg(feature = "api")]
pub mod api;
pub mod pack;
