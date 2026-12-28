//! Private, local Turso storage for operator metadata. The database lives next
//! to the private site configuration. Invitation encryption keys remain in the
//! separately protected `invite.vault` file.
use super::{Entry, Index, Pending};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, OpenOptions},
    future::Future,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};
use turso::{Connection, Database};

const IMPORT_KEY: &str = "legacy_names_imported_v1";
const EPOCH_KEY: &str = "invite_epoch";
const PENDING_KEY: &str = "pending_snapshot";
const BROWSER_INVITES_KEY: &str = "browser_invites_v1";

pub(super) struct Store {
    database: Database,
}

impl Store {
    pub(super) fn open(base: &Path, legacy: &Index, legacy_epoch: u64) -> Result<Self> {
        let path = base.join("reader-operator.db");
        if path.exists() {
            let metadata = path.symlink_metadata()?;
            ensure!(
                metadata.file_type().is_file() && metadata.permissions().mode() & 0o077 == 0,
                "operator database must be a private regular file"
            );
        } else {
            OpenOptions::new()
                .create_new(true)
                .read(true)
                .write(true)
                .mode(0o600)
                .open(&path)
                .with_context(|| format!("creating private database {}", path.display()))?;
        }

        let database = Self::open_database(path)?;
        let store = Self { database };
        store.init(legacy, legacy_epoch)?;
        Ok(store)
    }

    fn open_database(path: std::path::PathBuf) -> Result<Database> {
        // Console::load is synchronous and is also used by the async daemon.
        // Build Turso on a private worker thread so its runtime is created and
        // dropped in the same place, outside the caller's Tokio runtime.
        std::thread::Builder::new()
            .name("reader-turso-open".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                let path = path.to_string_lossy().into_owned();
                runtime
                    .block_on(turso::Builder::new_local(&path).build())
                    .context("opening Reader operator Turso database")
            })?
            .join()
            .map_err(|_| anyhow::anyhow!("Turso database opener stopped"))?
    }

    fn connection(&self) -> Result<Connection> {
        self.database
            .connect()
            .context("connecting to operator database")
    }

    fn block_on<T>(&self, future: impl Future<Output = Result<T>>) -> Result<T> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(future)
    }

    fn init(&self, legacy: &Index, legacy_epoch: u64) -> Result<()> {
        let connection = self.connection()?;
        self.block_on(async {
            connection
                .execute_batch(
                    "CREATE TABLE IF NOT EXISTS reader_entries (
                         serial TEXT PRIMARY KEY NOT NULL,
                         name TEXT NOT NULL,
                         pending_action TEXT NOT NULL,
                         entry_json TEXT NOT NULL
                     );
                     CREATE TABLE IF NOT EXISTS reader_operator_meta (
                         key TEXT PRIMARY KEY NOT NULL,
                         value TEXT NOT NULL
                     );",
                )
                .await?;
            Ok(())
        })?;

        if self.metadata(IMPORT_KEY)?.is_some() {
            return Ok(());
        }

        let connection = self.connection()?;
        let entries = legacy.clone();
        self.block_on(async move {
            connection.execute_batch("BEGIN IMMEDIATE").await?;
            let result: Result<()> = async {
                for (serial, entry) in &entries {
                    let json = serde_json::to_string(entry)?;
                    connection
                        .execute(
                            "INSERT OR IGNORE INTO reader_entries
                             (serial, name, pending_action, entry_json) VALUES (?1, ?2, ?3, ?4)",
                            (
                                serial.as_str(),
                                entry.name.as_str(),
                                pending_name(entry.pending),
                                json.as_str(),
                            ),
                        )
                        .await?;
                }
                connection
                    .execute(
                        "INSERT INTO reader_operator_meta(key, value) VALUES (?1, ?2)
                         ON CONFLICT(key) DO NOTHING",
                        (EPOCH_KEY, legacy_epoch.to_string()),
                    )
                    .await?;
                connection
                    .execute(
                        "INSERT INTO reader_operator_meta(key, value) VALUES (?1, ?2)
                         ON CONFLICT(key) DO NOTHING",
                        (IMPORT_KEY, "1"),
                    )
                    .await?;
                Ok(())
            }
            .await;
            if let Err(error) = result {
                let _ = connection.execute_batch("ROLLBACK").await;
                return Err(error);
            }
            connection.execute_batch("COMMIT").await?;
            Ok(())
        })
    }

    fn metadata(&self, key: &str) -> Result<Option<String>> {
        let connection = self.connection()?;
        self.block_on(async move {
            let mut rows = connection
                .query(
                    "SELECT value FROM reader_operator_meta WHERE key = ?1",
                    [key],
                )
                .await?;
            match rows.next().await? {
                Some(row) => Ok(Some(row.get(0)?)),
                None => Ok(None),
            }
        })
    }

    pub(super) fn load_index(&self) -> Result<Index> {
        let connection = self.connection()?;
        self.block_on(async move {
            let mut rows = connection
                .query(
                    "SELECT serial, name, pending_action, entry_json
                     FROM reader_entries ORDER BY serial",
                    (),
                )
                .await?;
            let mut map = Index::new();
            while let Some(row) = rows.next().await? {
                let serial: String = row.get(0)?;
                let name: String = row.get(1)?;
                let pending: String = row.get(2)?;
                let value: String = row.get(3)?;
                let entry: Entry = serde_json::from_str(&value)?;
                ensure!(
                    entry.name == name && pending == pending_name(entry.pending),
                    "operator database entry is inconsistent"
                );
                ensure!(super::id(&serial), "invalid database serial");
                map.insert(serial, entry);
            }
            Ok(map)
        })
    }

    pub(super) fn save_index(&self, index: &Index) -> Result<()> {
        self.replace_index(index, false)
    }

    pub(super) fn save_pending_snapshot(&self, index: &Index) -> Result<()> {
        let connection = self.connection()?;
        let serialized = serde_json::to_string(index)?;
        self.block_on(async move {
            connection
                .execute(
                    "INSERT INTO reader_operator_meta(key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    (PENDING_KEY, serialized.as_str()),
                )
                .await?;
            Ok(())
        })
    }

    pub(super) fn pending_snapshot(&self) -> Result<Option<Index>> {
        self.metadata(PENDING_KEY)?
            .map(|value| serde_json::from_str(&value).context("invalid pending database snapshot"))
            .transpose()
    }

    pub(super) fn save_index_and_clear_pending(&self, index: &Index) -> Result<()> {
        self.replace_index(index, true)
    }

    fn replace_index(&self, index: &Index, clear_pending: bool) -> Result<()> {
        let connection = self.connection()?;
        let entries = index.clone();
        self.block_on(async move {
            connection.execute_batch("BEGIN IMMEDIATE").await?;
            let result: Result<()> = async {
                connection.execute("DELETE FROM reader_entries", ()).await?;
                for (serial, entry) in &entries {
                    let json = serde_json::to_string(entry)?;
                    connection
                        .execute(
                            "INSERT INTO reader_entries
                             (serial, name, pending_action, entry_json) VALUES (?1, ?2, ?3, ?4)",
                            (
                                serial.as_str(),
                                entry.name.as_str(),
                                pending_name(entry.pending),
                                json.as_str(),
                            ),
                        )
                        .await?;
                }
                if clear_pending {
                    connection
                        .execute(
                            "DELETE FROM reader_operator_meta WHERE key = ?1",
                            [PENDING_KEY],
                        )
                        .await?;
                }
                Ok(())
            }
            .await;
            if let Err(error) = result {
                let _ = connection.execute_batch("ROLLBACK").await;
                return Err(error);
            }
            connection.execute_batch("COMMIT").await?;
            Ok(())
        })
    }

    pub(super) fn reserve_epoch(&self, floor: u64) -> Result<u64> {
        let connection = self.connection()?;
        self.block_on(async move {
            connection.execute_batch("BEGIN IMMEDIATE").await?;
            let result: Result<u64> = async {
                let previous = {
                    let mut rows = connection
                        .query(
                            "SELECT value FROM reader_operator_meta WHERE key = ?1",
                            [EPOCH_KEY],
                        )
                        .await?;
                    match rows.next().await? {
                        Some(row) => row.get::<String>(0)?.parse::<u64>()?,
                        None => 0,
                    }
                };
                let value = previous
                    .max(floor)
                    .checked_add(1)
                    .context("epoch exhausted")?
                    .max(super::now());
                let value = value.to_string();
                connection
                    .execute(
                        "INSERT INTO reader_operator_meta(key, value) VALUES (?1, ?2)
                         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                        (EPOCH_KEY, value.as_str()),
                    )
                    .await?;
                Ok(value.parse()?)
            }
            .await;
            if let Err(error) = result {
                let _ = connection.execute_batch("ROLLBACK").await;
                return Err(error);
            }
            let value = result?;
            connection.execute_batch("COMMIT").await?;
            Ok(value)
        })
    }

    pub(super) fn load_browser_invites(&self) -> Result<Vec<super::browser::BrowserInviteEntry>> {
        self.metadata(BROWSER_INVITES_KEY)?
            .map(|value| {
                serde_json::from_str(&value).context("invalid browser invitation metadata")
            })
            .transpose()
            .map(|items| items.unwrap_or_default())
    }

    pub(super) fn save_browser_invites(
        &self,
        entries: &[super::browser::BrowserInviteEntry],
    ) -> Result<()> {
        let connection = self.connection()?;
        let serialized = serde_json::to_string(entries)?;
        self.block_on(async move {
            connection
                .execute(
                    "INSERT INTO reader_operator_meta(key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    (BROWSER_INVITES_KEY, serialized.as_str()),
                )
                .await?;
            Ok(())
        })
    }

    pub(super) fn migrate_finished(&self, base: &Path) -> Result<()> {
        // The index is durably imported before old JSON files are removed.
        // Keep the key file itself external to the database.
        for name in ["names.json", "invite-epoch.json"] {
            let path = base.join(name);
            if path.exists() {
                fs::remove_file(path)?;
            }
        }
        crate::disk::sync(base)
    }
}

fn pending_name(pending: Option<Pending>) -> &'static str {
    match pending {
        Some(Pending::Issue) => "issue",
        Some(Pending::Revoke) => "revoke",
        None => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn entry(name: &str, pending: Option<Pending>) -> Entry {
        Entry {
            name: name.to_owned(),
            pending,
            ..Entry::default()
        }
    }

    #[test]
    fn imports_legacy_index_once_and_keeps_private_database() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let serial = "AABB00112233445566778899".to_owned();
        let legacy = Index::from([(serial.clone(), entry("before", Some(Pending::Issue)))]);
        fs::write(dir.path().join("names.json"), serde_json::to_vec(&legacy)?)?;
        fs::write(dir.path().join("invite-epoch.json"), b"42")?;
        let vault_key = [5; 32];
        let vault_path = dir.path().join("invite.vault");
        fs::write(&vault_path, vault_key)?;
        fs::set_permissions(&vault_path, fs::Permissions::from_mode(0o600))?;
        let store = Store::open(dir.path(), &legacy, 42)?;
        store.migrate_finished(dir.path())?;
        assert_eq!(store.load_index()?[&serial].name, "before");
        assert!(matches!(
            store.load_index()?[&serial].pending,
            Some(Pending::Issue)
        ));
        assert!(!dir.path().join("names.json").exists());
        assert!(!dir.path().join("invite-epoch.json").exists());
        assert_eq!(fs::read(&vault_path)?, vault_key);

        // Once the import marker exists, stale input cannot overwrite newer
        // database state on a subsequent startup.
        store.save_index(&Index::from([(serial.clone(), entry("after", None))]))?;
        drop(store);
        let reopened = Store::open(dir.path(), &legacy, 4)?;
        assert_eq!(reopened.load_index()?[&serial].name, "after");
        let mode = fs::metadata(dir.path().join("reader-operator.db"))?
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        Ok(())
    }

    #[test]
    fn pending_snapshot_is_cleared_atomically_with_reconciled_entries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path(), &Index::new(), 0)?;
        let serial = "AABB00112233445566778899".to_owned();
        let proposed = Index::from([(serial.clone(), entry("next", Some(Pending::Revoke)))]);
        store.save_pending_snapshot(&proposed)?;
        let pending = store.pending_snapshot()?.expect("pending snapshot missing");
        assert_eq!(pending[&serial].name, "next");
        assert!(matches!(pending[&serial].pending, Some(Pending::Revoke)));

        let committed = Index::from([(serial.clone(), entry("next", None))]);
        store.save_index_and_clear_pending(&committed)?;
        assert!(store.pending_snapshot()?.is_none());
        let loaded = store.load_index()?;
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[&serial].name, "next");
        assert!(loaded[&serial].pending.is_none());
        Ok(())
    }

    #[test]
    fn epoch_reservation_is_monotonic_and_reopens_from_database() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path(), &Index::new(), 7)?;
        let first = store.reserve_epoch(7)?;
        assert!(first > 7);
        assert!(store.reserve_epoch(7)? > first);
        drop(store);

        let reopened = Store::open(dir.path(), &Index::new(), 0)?;
        assert!(reopened.reserve_epoch(7)? > first);
        assert!(reopened.reserve_epoch(u64::MAX).is_err());
        Ok(())
    }
}
