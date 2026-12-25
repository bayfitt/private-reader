//! Directory cache storage backed by redb.

use super::{ExpirationConfig, InputString, Store};
use crate::docmeta::{AuthCertMeta, ConsensusMeta};
use crate::err::ReadOnlyStorageError;
use crate::{Error, Result};
use fslock_guard::LockFileGuard;
use redb::{Database, ReadableTable, StorageBackend, TableDefinition, TableHandle};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::SystemTime;
use time::OffsetDateTime;
use tor_netdoc::doc::authcert::AuthCertKeyIds;
use tor_netdoc::doc::microdesc::MdDigest;
use tor_netdoc::doc::netstatus::{ConsensusFlavor, Lifetime, ProtoStatuses};
use web_time_compat::SystemTimeExt;

#[cfg(feature = "routerdesc")]
use tor_netdoc::doc::routerdesc::RdDigest;

#[cfg(feature = "bridge-client")]
use super::{BridgeConfig, CachedBridgeDescriptor};

type Def = TableDefinition<'static, &'static str, &'static [u8]>;
const META: Def = TableDefinition::new("META");
const CONSENSUSES: Def = TableDefinition::new("CONSENSUSES");
const EXTDOCS: Def = TableDefinition::new("EXTDOCS");
const AUTHCERTS: Def = TableDefinition::new("AUTHCERTS");
const MICRODESCS: Def = TableDefinition::new("MICRODESCS");
const ROUTERDESCS: Def = TableDefinition::new("ROUTERDESCS");
const BRIDGES: Def = TableDefinition::new("BRIDGES");
const SCHEMA_VERSION: u32 = 1;
const SCHEMA_KEY: &str = "meta:schema";
/// Maximum logical database size for Hermit's in-memory directory cache.
///
/// The redb page cache is separately limited to 4 MiB. This bounds the backing
/// database bytes as well, so directory documents cannot grow the shared guest
/// address space without limit.
const MAX_IN_MEMORY_DATABASE_BYTES: usize = 128 * 1024 * 1024;

/// A redb backend that rejects database growth beyond a fixed byte limit.
#[derive(Debug)]
struct BoundedInMemoryBackend {
    bytes: RwLock<Vec<u8>>,
    max_bytes: usize,
}

impl BoundedInMemoryBackend {
    fn new(max_bytes: usize) -> Self {
        Self {
            bytes: RwLock::new(Vec::new()),
            max_bytes,
        }
    }

    fn limit_error() -> io::Error {
        io::Error::new(
            ErrorKind::OutOfMemory,
            "in-memory directory cache size limit exceeded",
        )
    }

    fn poisoned_lock_error() -> io::Error {
        io::Error::new(ErrorKind::Other, "in-memory directory cache lock poisoned")
    }
}

impl StorageBackend for BoundedInMemoryBackend {
    fn len(&self) -> io::Result<u64> {
        let bytes = self.bytes.read().map_err(|_| Self::poisoned_lock_error())?;
        u64::try_from(bytes.len()).map_err(|_| Self::limit_error())
    }

    fn read(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let offset = usize::try_from(offset)
            .map_err(|_| io::Error::new(ErrorKind::InvalidInput, "database offset too large"))?;
        let end = offset
            .checked_add(len)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "database range overflow"))?;
        let bytes = self.bytes.read().map_err(|_| Self::poisoned_lock_error())?;
        if end > bytes.len() {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "database read exceeds in-memory storage",
            ));
        }
        Ok(bytes[offset..end].to_vec())
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        let len = usize::try_from(len).map_err(|_| Self::limit_error())?;
        if len > self.max_bytes {
            return Err(Self::limit_error());
        }
        let mut bytes = self.bytes.write().map_err(|_| Self::poisoned_lock_error())?;
        if bytes.len() < len {
            let additional = len - bytes.len();
            bytes
                .try_reserve_exact(additional)
                .map_err(|error| io::Error::new(ErrorKind::OutOfMemory, error.to_string()))?;
            bytes.resize(len, 0);
        } else {
            bytes.truncate(len);
        }
        Ok(())
    }

    fn sync_data(&self, _: bool) -> io::Result<()> {
        Ok(())
    }

    fn write(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        let offset = usize::try_from(offset)
            .map_err(|_| io::Error::new(ErrorKind::InvalidInput, "database offset too large"))?;
        let end = offset
            .checked_add(data.len())
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "database range overflow"))?;
        if end > self.max_bytes {
            return Err(Self::limit_error());
        }
        let mut bytes = self.bytes.write().map_err(|_| Self::poisoned_lock_error())?;
        if end > bytes.len() {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "database write exceeds allocated in-memory storage",
            ));
        }
        bytes[offset..end].copy_from_slice(data);
        Ok(())
    }
}

/// Persistent directory cache stored in dir.redb.
///
/// All mutations are committed as one redb transaction. The database file is
/// exclusively locked by redb while open; dir.lock additionally preserves the
/// directory manager's writer ownership convention.
pub(crate) struct RedbStore {
    db: Database,
    path: Option<PathBuf>,
    lock: Option<LockFileGuard>,
    readonly: bool,
}

impl RedbStore {
    /// Open a cache below path. Writable opens create the directory and file;
    /// read-only opens require an existing database and never initialize it.
    pub(crate) fn from_path_and_mistrust<P: AsRef<Path>>(
        path: P,
        mistrust: &fs_mistrust::Mistrust,
        readonly: bool,
    ) -> Result<Self> {
        let verifier = mistrust.verifier().permit_readable().check_content();
        let dir = if readonly {
            verifier.secure_dir(path.as_ref())?
        } else {
            verifier.make_secure_dir(path.as_ref())?
        };
        let db_path = dir.join("dir.redb")?;
        let lock_path = dir.join("dir.lock")?;

        let lock = if readonly {
            None
        } else {
            match LockFileGuard::try_lock(&lock_path).map_err(Error::from_lockfile)? {
                Some(guard) => Some(guard),
                None => {
                    // redb itself uses an exclusive file lock and does not
                    // expose a read-only open mode. We cannot safely open a
                    // second instance while another process owns the cache.
                    return Err(Error::Redb(
                        "directory cache is already open by another writer".to_owned(),
                    ));
                }
            }
        };

        match mistrust
            .verifier()
            .permit_readable()
            .require_file()
            .check(&db_path)
        {
            Ok(()) => {}
            Err(fs_mistrust::Error::NotFound(_)) if readonly => {
                return Err(Error::ReadOnlyStorage(ReadOnlyStorageError::NoDatabase));
            }
            Err(fs_mistrust::Error::NotFound(_)) => {}
            Err(e) => return Err(e.into()),
        }

        let db = if db_path.exists() {
            Database::builder()
                .set_cache_size(4 * 1024 * 1024)
                .open(&db_path)
                .map_err(redb_error)?
        } else if readonly {
            return Err(Error::ReadOnlyStorage(ReadOnlyStorageError::NoDatabase));
        } else {
            let file = create_private_file(&db_path).map_err(redb_error)?;
            Database::builder()
                .set_cache_size(4 * 1024 * 1024)
                .create_file(file)
                .map_err(redb_error)?
        };

        Self::check_schema(&db, readonly)?;
        Ok(Self {
            db,
            path: Some(db_path),
            lock,
            readonly,
        })
    }

    /// Create a disposable directory cache for a single Hermit image.
    ///
    /// The cache is intentionally lost when the image stops.  Arti will fetch
    /// the current directory documents again after its next start.  Persistent
    /// service identity and onion-service state are stored separately by Arti.
    pub(crate) fn in_memory(readonly: bool) -> Result<Self> {
        Self::in_memory_with_limit(readonly, MAX_IN_MEMORY_DATABASE_BYTES)
    }

    pub(super) fn in_memory_with_limit(readonly: bool, max_bytes: usize) -> Result<Self> {
        let mut builder = Database::builder();
        builder.set_cache_size(4 * 1024 * 1024);
        let db = builder
            .create_with_backend(BoundedInMemoryBackend::new(max_bytes))
            .map_err(redb_error)?;
        // Set up the schema before honoring `readonly`, since a newly created
        // in-memory backend has no tables for Arti's initial read-only lookups.
        Self::check_schema(&db, false)?;
        Ok(Self {
            db,
            path: None,
            lock: None,
            readonly,
        })
    }

    fn check_schema(db: &Database, readonly: bool) -> Result<()> {
        if readonly {
            let tx = db.begin_read().map_err(redb_error)?;
            let table = tx
                .open_table(META)
                .map_err(|_| Error::ReadOnlyStorage(ReadOnlyStorageError::NoDatabase))?;
            let Some(version) = table
                .get(SCHEMA_KEY)
                .map_err(redb_error)?
                .map(|guard| decode_u32(guard.value()))
                .transpose()?
            else {
                return Err(Error::ReadOnlyStorage(ReadOnlyStorageError::NoDatabase));
            };
            check_schema_version(version)
        } else {
            let tx = db.begin_write().map_err(redb_error)?;
            {
                let mut table = tx.open_table(META).map_err(redb_error)?;
                let version = table
                    .get(SCHEMA_KEY)
                    .map_err(redb_error)?
                    .map(|g| decode_u32(g.value()))
                    .transpose()?;
                match version {
                    Some(version) => check_schema_version(version)?,
                    None => {
                        table
                            .insert(SCHEMA_KEY, SCHEMA_VERSION.to_be_bytes().as_slice())
                            .map_err(redb_error)?;
                    }
                }
            }
            for def in [
                CONSENSUSES,
                EXTDOCS,
                AUTHCERTS,
                MICRODESCS,
                ROUTERDESCS,
                BRIDGES,
            ] {
                tx.open_table(def).map_err(redb_error)?;
            }
            tx.commit().map_err(redb_error)?;
            Ok(())
        }
    }

    fn read_record(&self, def: Def, key: &str) -> Result<Option<Vec<u8>>> {
        let tx = self.db.begin_read().map_err(redb_error)?;
        let table = tx.open_table(def).map_err(redb_error)?;
        Ok(table
            .get(key)
            .map_err(redb_error)?
            .map(|v| v.value().to_vec()))
    }
    fn write(&self, f: impl FnOnce(&redb::WriteTransaction) -> Result<()>) -> Result<()> {
        if self.readonly {
            return Err(Error::Redb("read-only cache".into()));
        }
        let tx = self.db.begin_write().map_err(redb_error)?;
        f(&tx)?;
        tx.commit().map_err(redb_error)
    }
    fn write_records(
        &self,
        def: Def,
        puts: Vec<(String, Vec<u8>)>,
        deletes: Vec<String>,
    ) -> Result<()> {
        self.write(|tx| {
            let mut table = tx.open_table(def).map_err(redb_error)?;
            for k in deletes {
                table.remove(k.as_str()).map_err(redb_error)?;
            }
            for (k, v) in puts {
                table.insert(k.as_str(), v.as_slice()).map_err(redb_error)?;
            }
            Ok(())
        })
    }
    fn consensus_records(&self) -> Result<Vec<(String, ConsensusRecord)>> {
        let tx = self.db.begin_read().map_err(redb_error)?;
        let table = tx.open_table(CONSENSUSES).map_err(redb_error)?;
        table
            .iter()
            .map_err(redb_error)?
            .map(|row| {
                let (k, v) = row.map_err(redb_error)?;
                Ok((k.value().to_owned(), decode_consensus(v.value())?))
            })
            .collect()
    }
    fn body(&self, record: &ConsensusRecord) -> Result<InputString> {
        Ok(self
            .read_record(EXTDOCS, &hex::encode(record.whole_digest))?
            .ok_or_else(corrupt_record)?
            .into())
    }
}

impl Store for RedbStore {
    fn is_readonly(&self) -> bool {
        self.readonly
    }

    fn upgrade_to_readwrite(&mut self) -> Result<bool> {
        if !self.readonly {
            return Ok(true);
        }
        if let Some(path) = self.path.as_ref() {
            let lock_path = path
                .parent()
                .ok_or_else(|| Error::Redb("cache database has no parent directory".to_owned()))?
                .join("dir.lock");
            let Some(lock) = LockFileGuard::try_lock(&lock_path).map_err(Error::from_lockfile)?
            else {
                return Ok(false);
            };
            self.lock = Some(lock);
        }
        self.readonly = false;
        Ok(true)
    }

    fn expire_all(&mut self, expiration: &ExpirationConfig) -> Result<()> {
        let now: OffsetDateTime = SystemTime::get().into();
        self.write(|tx| {
            for (def, cutoff) in [
                (CONSENSUSES, expiration.consensuses),
                (AUTHCERTS, expiration.authcerts),
                (MICRODESCS, expiration.microdescs),
                (ROUTERDESCS, expiration.router_descs),
                #[cfg(feature = "bridge-client")]
                (BRIDGES, time::Duration::ZERO),
            ] {
                let mut table = tx.open_table(def).map_err(redb_error)?;
                let mut stale = Vec::new();
                for row in table.iter().map_err(redb_error)? {
                    let (k, v) = row.map_err(redb_error)?;
                    let stamp = match def.name() {
                        "CONSENSUSES" => OffsetDateTime::from(
                            decode_consensus(v.value())?.lifetime.valid_until(),
                        ),
                        "AUTHCERTS" => decode_authcert(v.value())?.expires,
                        #[cfg(feature = "bridge-client")]
                        "BRIDGES" => {
                            let b = decode_bridge(v.value())?;
                            if b.fetched > now {
                                OffsetDateTime::UNIX_EPOCH
                            } else {
                                b.until
                            }
                        }
                        _ => decode_descriptor_time(v.value())?,
                    };
                    if stamp < now.saturating_sub(cutoff) {
                        stale.push(k.value().to_owned());
                    }
                }
                for key in stale {
                    table.remove(key.as_str()).map_err(redb_error)?;
                    if def.name() == CONSENSUSES.name() {
                        tx.open_table(EXTDOCS)
                            .map_err(redb_error)?
                            .remove(key.as_str())
                            .map_err(redb_error)?;
                    }
                }
            }
            Ok(())
        })
    }
    fn latest_consensus(
        &self,
        flavor: ConsensusFlavor,
        pending: Option<bool>,
    ) -> Result<Option<InputString>> {
        let mut best: Option<ConsensusRecord> = None;
        for (_, record) in self.consensus_records()? {
            if record.flavor != flavor.name()
                || pending.is_some_and(|expected| record.pending != expected)
            {
                continue;
            }
            if best.as_ref().is_none_or(|current| {
                record.lifetime.valid_until() > current.lifetime.valid_until()
            }) {
                best = Some(record);
            }
        }
        best.map(|record| self.body(&record)).transpose()
    }

    fn latest_consensus_meta(&self, flavor: ConsensusFlavor) -> Result<Option<ConsensusMeta>> {
        let mut best: Option<ConsensusRecord> = None;
        for (_, record) in self.consensus_records()? {
            if record.flavor != flavor.name() || record.pending {
                continue;
            }
            if best.as_ref().is_none_or(|current| {
                record.lifetime.valid_until() > current.lifetime.valid_until()
            }) {
                best = Some(record);
            }
        }
        Ok(best.map(|record| record.metadata()))
    }

    #[cfg(test)]
    fn consensus_by_meta(&self, cmeta: &ConsensusMeta) -> Result<InputString> {
        self.consensus_by_sha3_digest_of_signed_part(cmeta.sha3_256_of_signed())?
            .map(|(text, _)| text)
            .ok_or(Error::CacheCorruption(
                "couldn't find a consensus we thought we had.",
            ))
    }

    fn consensus_by_sha3_digest_of_signed_part(
        &self,
        digest: &[u8; 32],
    ) -> Result<Option<(InputString, ConsensusMeta)>> {
        for (_, record) in self.consensus_records()? {
            if &record.signed_digest == digest {
                return Ok(Some((self.body(&record)?, record.metadata())));
            }
        }
        Ok(None)
    }

    fn store_consensus(
        &mut self,
        cmeta: &ConsensusMeta,
        flavor: ConsensusFlavor,
        pending: bool,
        contents: &str,
    ) -> Result<()> {
        let record = ConsensusRecord {
            lifetime: cmeta.lifetime().clone(),
            flavor: flavor.name().to_owned(),
            pending,
            signed_digest: *cmeta.sha3_256_of_signed(),
            whole_digest: *cmeta.sha3_256_of_whole(),
        };
        let key = hex::encode(record.whole_digest);
        self.write(|tx| {
            tx.open_table(CONSENSUSES)
                .map_err(redb_error)?
                .insert(key.as_str(), encode_consensus(&record).as_slice())
                .map_err(redb_error)?;
            tx.open_table(EXTDOCS)
                .map_err(redb_error)?
                .insert(key.as_str(), contents.as_bytes())
                .map_err(redb_error)?;
            Ok(())
        })
    }
    fn mark_consensus_usable(&mut self, cmeta: &ConsensusMeta) -> Result<()> {
        let key = hex::encode(cmeta.sha3_256_of_whole());
        if let Some(bytes) = self.read_record(CONSENSUSES, &key)? {
            let mut record = decode_consensus(&bytes)?;
            record.pending = false;
            self.write_records(CONSENSUSES, vec![(key, encode_consensus(&record))], vec![])?;
        }
        Ok(())
    }
    fn delete_consensus(&mut self, cmeta: &ConsensusMeta) -> Result<()> {
        let key = hex::encode(cmeta.sha3_256_of_whole());
        self.write(|tx| {
            for def in [CONSENSUSES, EXTDOCS] {
                tx.open_table(def)
                    .map_err(redb_error)?
                    .remove(key.as_str())
                    .map_err(redb_error)?;
            }
            Ok(())
        })
    }
    fn authcerts(&self, certs: &[AuthCertKeyIds]) -> Result<HashMap<AuthCertKeyIds, String>> {
        let mut result = HashMap::new();
        for ids in certs {
            let key = authcert_key(ids);
            if let Some(bytes) = self.read_record(AUTHCERTS, &key)? {
                result.insert(
                    *ids,
                    String::from_utf8(decode_authcert(&bytes)?.contents)
                        .map_err(|_| corrupt_record())?,
                );
            }
        }
        Ok(result)
    }

    fn store_authcerts(&mut self, certs: &[(AuthCertMeta, &str)]) -> Result<()> {
        let puts = certs
            .iter()
            .map(|(meta, content)| {
                let key = authcert_key(meta.key_ids());
                let record = AuthCertRecord {
                    expires: OffsetDateTime::from(meta.expires()),
                    published: OffsetDateTime::from(meta.published()),
                    contents: content.as_bytes().to_vec(),
                };
                (key, encode_authcert(&record))
            })
            .collect();
        self.write_records(AUTHCERTS, puts, Vec::new())
    }

    fn microdescs(&self, digests: &[MdDigest]) -> Result<HashMap<MdDigest, String>> {
        let mut result = HashMap::new();
        for digest in digests {
            let key = format!("md:{}", hex::encode(digest));
            if let Some(bytes) = self.read_record(MICRODESCS, &key)? {
                result.insert(*digest, decode_descriptor(&bytes)?.1);
            }
        }
        Ok(result)
    }

    fn store_microdescs(&mut self, digests: &[(&str, &MdDigest)], when: SystemTime) -> Result<()> {
        let when = OffsetDateTime::from(when);
        let puts = digests
            .iter()
            .map(|(contents, digest)| {
                (
                    format!("md:{}", hex::encode(digest)),
                    encode_descriptor(when, contents.as_bytes()),
                )
            })
            .collect();
        self.write_records(MICRODESCS, puts, Vec::new())
    }

    fn update_microdescs_listed(&mut self, digests: &[MdDigest], when: SystemTime) -> Result<()> {
        let when: OffsetDateTime = when.into();
        let mut puts = Vec::new();
        for digest in digests {
            let key = format!("md:{}", hex::encode(digest));
            if let Some(value) = self.read_record(MICRODESCS, &key)? {
                let (listed, contents) = decode_descriptor(&value)?;
                puts.push((
                    key,
                    encode_descriptor(std::cmp::max(listed, when), contents.as_bytes()),
                ));
            }
        }
        self.write_records(MICRODESCS, puts, Vec::new())
    }

    #[cfg(feature = "routerdesc")]
    fn routerdescs(&self, digests: &[RdDigest]) -> Result<HashMap<RdDigest, String>> {
        let mut result = HashMap::new();
        for digest in digests {
            let key = format!("rd:{}", hex::encode(digest));
            if let Some(bytes) = self.read_record(ROUTERDESCS, &key)? {
                result.insert(*digest, decode_descriptor(&bytes)?.1);
            }
        }
        Ok(result)
    }

    #[cfg(feature = "routerdesc")]
    fn store_routerdescs(&mut self, digests: &[(&str, SystemTime, &RdDigest)]) -> Result<()> {
        let puts = digests
            .iter()
            .map(|(contents, published, digest)| {
                (
                    format!("rd:{}", hex::encode(digest)),
                    encode_descriptor(OffsetDateTime::from(*published), contents.as_bytes()),
                )
            })
            .collect();
        self.write_records(ROUTERDESCS, puts, Vec::new())
    }

    #[cfg(feature = "bridge-client")]
    fn lookup_bridgedesc(&self, bridge: &BridgeConfig) -> Result<Option<CachedBridgeDescriptor>> {
        self.read_record(BRIDGES, &format!("bridge:{bridge}"))?
            .map(|value| decode_bridge(&value).map(|record| record.entry()))
            .transpose()
    }

    #[cfg(feature = "bridge-client")]
    fn store_bridgedesc(
        &mut self,
        bridge: &BridgeConfig,
        entry: CachedBridgeDescriptor,
        until: SystemTime,
    ) -> Result<()> {
        let key = format!("bridge:{bridge}");
        let record = BridgeRecord {
            fetched: OffsetDateTime::from(entry.fetched),
            until: OffsetDateTime::from(until),
            document: entry.document,
        };
        self.write_records(BRIDGES, vec![(key, encode_bridge(&record))], Vec::new())
    }

    #[cfg(feature = "bridge-client")]
    fn delete_bridgedesc(&mut self, bridge: &BridgeConfig) -> Result<()> {
        self.write_records(BRIDGES, Vec::new(), vec![format!("bridge:{bridge}")])
    }

    fn update_protocol_recommendations(
        &mut self,
        valid_after: SystemTime,
        protocols: &ProtoStatuses,
    ) -> Result<()> {
        let json = serde_json::to_vec(protocols)
            .map_err(|e| Error::Redb(format!("encoding protocol recommendations: {e}")))?;
        let mut encoder = Encoder::new(1);
        encoder.time(OffsetDateTime::from(valid_after));
        encoder.bytes(&json);
        self.write_records(
            META,
            vec![("protocol".to_owned(), encoder.finish())],
            Vec::new(),
        )
    }

    fn cached_protocol_recommendations(&self) -> Result<Option<(SystemTime, ProtoStatuses)>> {
        let Some(bytes) = self.read_record(META, "protocol")? else {
            return Ok(None);
        };
        let mut decoder = Decoder::new(&bytes, 1)?;
        let date = decoder.time()?.into();
        let json = decoder.bytes()?;
        decoder.finish()?;
        let statuses =
            serde_json::from_slice(&json).map_err(|e| Error::BadJsonInCache(Arc::new(e)))?;
        Ok(Some((date, statuses)))
    }
}

#[derive(Clone)]
struct ConsensusRecord {
    lifetime: Lifetime,
    flavor: String,
    pending: bool,
    signed_digest: [u8; 32],
    whole_digest: [u8; 32],
}

impl ConsensusRecord {
    fn metadata(&self) -> ConsensusMeta {
        ConsensusMeta::new(self.lifetime.clone(), self.signed_digest, self.whole_digest)
    }
}

fn encode_consensus(record: &ConsensusRecord) -> Vec<u8> {
    let mut encoder = Encoder::new(1);
    encoder.time(OffsetDateTime::from(record.lifetime.valid_after()));
    encoder.time(OffsetDateTime::from(record.lifetime.fresh_until()));
    encoder.time(OffsetDateTime::from(record.lifetime.valid_until()));
    encoder.bytes(record.flavor.as_bytes());
    encoder.u8(u8::from(record.pending));
    encoder.raw(&record.signed_digest);
    encoder.raw(&record.whole_digest);

    encoder.finish()
}

fn decode_consensus(bytes: &[u8]) -> Result<ConsensusRecord> {
    let mut decoder = Decoder::new(bytes, 1)?;
    let valid_after = decoder.time()?.into();
    let fresh_until = decoder.time()?.into();
    let valid_until = decoder.time()?.into();
    let flavor = decoder.string()?;
    if flavor != "ns" && flavor != "microdesc" {
        return Err(corrupt_record());
    }
    let pending = decoder.bool()?;
    let signed_digest = decoder.digest()?;
    let whole_digest = decoder.digest()?;

    decoder.finish()?;
    let lifetime =
        Lifetime::new(valid_after, fresh_until, valid_until).map_err(|_| corrupt_record())?;
    Ok(ConsensusRecord {
        lifetime,
        flavor,
        pending,
        signed_digest,
        whole_digest,
    })
}

struct AuthCertRecord {
    published: OffsetDateTime,
    expires: OffsetDateTime,
    contents: Vec<u8>,
}

fn authcert_key(ids: &AuthCertKeyIds) -> String {
    format!(
        "auth:{}:{}",
        hex::encode(ids.id_fingerprint.as_bytes()),
        hex::encode(ids.sk_fingerprint.as_bytes())
    )
}

fn encode_authcert(record: &AuthCertRecord) -> Vec<u8> {
    let mut encoder = Encoder::new(1);
    encoder.time(record.published);
    encoder.time(record.expires);
    encoder.bytes(&record.contents);
    encoder.finish()
}

fn decode_authcert(bytes: &[u8]) -> Result<AuthCertRecord> {
    let mut decoder = Decoder::new(bytes, 1)?;
    let published = decoder.time()?;
    let expires = decoder.time()?;
    let contents = decoder.bytes()?;
    decoder.finish()?;
    Ok(AuthCertRecord {
        published,
        expires,
        contents,
    })
}

fn encode_descriptor(when: OffsetDateTime, contents: &[u8]) -> Vec<u8> {
    let mut encoder = Encoder::new(1);
    encoder.time(when);
    encoder.bytes(contents);
    encoder.finish()
}

fn decode_descriptor(bytes: &[u8]) -> Result<(OffsetDateTime, String)> {
    let mut decoder = Decoder::new(bytes, 1)?;
    let when = decoder.time()?;
    let contents = decoder.string()?;
    decoder.finish()?;
    Ok((when, contents))
}

fn decode_descriptor_time(bytes: &[u8]) -> Result<OffsetDateTime> {
    let mut decoder = Decoder::new(bytes, 1)?;
    decoder.time()
}

#[cfg(feature = "bridge-client")]
struct BridgeRecord {
    fetched: OffsetDateTime,
    until: OffsetDateTime,
    document: String,
}

#[cfg(feature = "bridge-client")]
impl BridgeRecord {
    fn entry(self) -> CachedBridgeDescriptor {
        CachedBridgeDescriptor {
            fetched: self.fetched.into(),
            document: self.document,
        }
    }
}

#[cfg(feature = "bridge-client")]
fn encode_bridge(record: &BridgeRecord) -> Vec<u8> {
    let mut encoder = Encoder::new(1);
    encoder.time(record.fetched);
    encoder.time(record.until);
    encoder.bytes(record.document.as_bytes());
    encoder.finish()
}

#[cfg(feature = "bridge-client")]
fn decode_bridge(bytes: &[u8]) -> Result<BridgeRecord> {
    let mut decoder = Decoder::new(bytes, 1)?;
    let fetched = decoder.time()?;
    let until = decoder.time()?;
    let document = decoder.string()?;
    decoder.finish()?;
    Ok(BridgeRecord {
        fetched,
        until,
        document,
    })
}

struct Encoder {
    bytes: Vec<u8>,
}

impl Encoder {
    fn new(version: u8) -> Self {
        Self {
            bytes: vec![version],
        }
    }

    fn u8(&mut self, value: u8) {
        self.bytes.push(value);
    }

    fn raw(&mut self, value: &[u8]) {
        self.bytes.extend_from_slice(value);
    }

    fn time(&mut self, time: OffsetDateTime) {
        self.raw(&time.unix_timestamp_nanos().to_be_bytes());
    }

    fn bytes(&mut self, value: &[u8]) {
        self.raw(&(value.len() as u64).to_be_bytes());
        self.raw(value);
    }

    fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

struct Decoder<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Decoder<'a> {
    fn new(bytes: &'a [u8], expected_version: u8) -> Result<Self> {
        let mut decoder = Self { bytes, offset: 0 };
        if decoder.u8()? != expected_version {
            return Err(corrupt_record());
        }
        Ok(decoder)
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8]> {
        let end = self.offset.checked_add(length).ok_or_else(corrupt_record)?;
        let result = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(corrupt_record)?;
        self.offset = end;
        Ok(result)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn bool(&mut self) -> Result<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(corrupt_record()),
        }
    }

    fn time(&mut self) -> Result<OffsetDateTime> {
        let raw: [u8; 16] = self.take(16)?.try_into().map_err(|_| corrupt_record())?;
        OffsetDateTime::from_unix_timestamp_nanos(i128::from_be_bytes(raw))
            .map_err(|_| corrupt_record())
    }

    fn bytes(&mut self) -> Result<Vec<u8>> {
        let raw: [u8; 8] = self.take(8)?.try_into().map_err(|_| corrupt_record())?;
        let len = usize::try_from(u64::from_be_bytes(raw)).map_err(|_| corrupt_record())?;
        Ok(self.take(len)?.to_vec())
    }

    fn string(&mut self) -> Result<String> {
        let bytes = self.bytes()?;
        std::str::from_utf8(&bytes)
            .map(str::to_owned)
            .map_err(Error::BadUtf8InCache)
    }

    fn digest(&mut self) -> Result<[u8; 32]> {
        self.take(32)?.try_into().map_err(|_| corrupt_record())
    }

    fn finish(&self) -> Result<()> {
        if self.offset == self.bytes.len() {
            Ok(())
        } else {
            Err(corrupt_record())
        }
    }
}

fn decode_u32(bytes: &[u8]) -> Result<u32> {
    let raw: [u8; 4] = bytes.try_into().map_err(|_| corrupt_record())?;
    Ok(u32::from_be_bytes(raw))
}

fn check_schema_version(version: u32) -> Result<()> {
    if version > SCHEMA_VERSION {
        Err(Error::UnrecognizedSchema {
            schema: version,
            supported: SCHEMA_VERSION,
        })
    } else if version != SCHEMA_VERSION {
        Err(Error::Redb(format!(
            "unsupported redb cache schema version {version}"
        )))
    } else {
        Ok(())
    }
}

fn corrupt_record() -> Error {
    Error::CacheCorruption("malformed redb cache entry")
}

fn redb_error(error: impl std::fmt::Display) -> Error {
    Error::Redb(error.to_string())
}

fn create_private_file(path: &Path) -> std::io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}
