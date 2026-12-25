use anyhow::{ensure, Context, Result};
use reader_snapshot::{
    encode_link, encode_metadata, encode_proof_group, ordered_i64_key, proof_bucket_archive_key,
    MapId, RawEntry, Snapshot, SnapshotBuilder, DEFAULT_MAX_SHARD_BYTES,
};
use std::future::Future;
use std::path::PathBuf;
use turso::{Builder, Connection, Database, Row, Rows};

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let Some(database) = args.next() else {
        anyhow::bail!(
            "usage: reader-snapshot-exporter DATABASE OUTPUT_DIRECTORY [MAX_SHARD_BYTES]"
        );
    };
    let Some(output) = args.next() else {
        anyhow::bail!(
            "usage: reader-snapshot-exporter DATABASE OUTPUT_DIRECTORY [MAX_SHARD_BYTES]"
        );
    };
    let max_shard_bytes = match args.next() {
        Some(value) => value
            .to_string_lossy()
            .parse::<u64>()
            .context("MAX_SHARD_BYTES must be an integer")?,
        None => DEFAULT_MAX_SHARD_BYTES,
    };
    ensure!(args.next().is_none(), "too many command-line arguments");

    let database = PathBuf::from(database);
    let output = PathBuf::from(output);
    let mut source = open_read_only_database(&database).await?;
    export_consistent_snapshot(
        &mut source.connection,
        &output,
        max_shard_bytes,
        std::future::ready(Ok::<(), anyhow::Error>(())),
    )
    .await?;

    let snapshot = Snapshot::open(&output)?;
    snapshot.verify_all_shards()?;
    let counts = snapshot.table_counts();
    println!("archive={}", output.display());
    println!("shards={}", snapshot.shard_count());
    println!("max_shard_bytes={}", snapshot.max_shard_bytes());
    for (name, count) in counts {
        println!("{name}={count}");
    }
    let stats = snapshot.read_stats();
    println!("verified_shard_loads={}", stats.shard_loads);
    println!("verified_shard_bytes={}", stats.shard_bytes_read);
    println!("largest_shard_bytes={}", stats.largest_shard_read);
    Ok(())
}

/// Export every table from one Turso read transaction. The first metadata
/// query establishes the read snapshot; all subsequent table cursors are
/// bound to that same transaction until the completed snapshot is committed.
async fn export_consistent_snapshot<F>(
    connection: &mut Connection,
    output: &std::path::Path,
    max_shard_bytes: u64,
    after_catalog_read: F,
) -> Result<()>
where
    F: Future<Output = Result<()>>,
{
    let transaction = connection
        .transaction()
        .await
        .context("begin consistent source read transaction")?;
    let result =
        export_from_transaction(&transaction, output, max_shard_bytes, after_catalog_read).await;
    match result {
        Ok(()) => transaction
            .commit()
            .await
            .context("finish consistent source read transaction"),
        Err(error) => match transaction.rollback().await {
            Ok(()) => Err(error),
            Err(rollback_error) => Err(error.context(format!(
                "export failed and read transaction rollback also failed: {rollback_error}"
            ))),
        },
    }
}

async fn export_from_transaction<F>(
    connection: &Connection,
    output: &std::path::Path,
    max_shard_bytes: u64,
    after_catalog_read: F,
) -> Result<()>
where
    F: Future<Output = Result<()>>,
{
    let mut rows = connection.query("PRAGMA user_version", ()).await?;
    let user_version = rows
        .next()
        .await?
        .context("source database has no user_version result")?
        .get::<i64>(0)?;
    ensure!(
        user_version == 1,
        "unsupported Reader snapshot database version"
    );
    let mut rows = connection
        .query(
            "SELECT count(*) FROM objects WHERE path='/api/catalog.json'",
            (),
        )
        .await?;
    let catalog_count = rows
        .next()
        .await?
        .context("catalog check returned no result")?
        .get::<i64>(0)?;
    ensure!(
        catalog_count == 1,
        "snapshot is missing the Reader catalog object"
    );
    // Tests use this seam to let a second connection commit after the
    // exporter has established its read snapshot and before table streaming.
    after_catalog_read.await?;

    let mut builder = SnapshotBuilder::with_max_shard_bytes(output, max_shard_bytes)?;
    export_objects(connection, &mut builder).await?;
    export_aliases(connection, &mut builder).await?;
    export_book_index(connection, &mut builder).await?;
    export_edition_by_title(connection, &mut builder).await?;
    export_edition_by_id(connection, &mut builder).await?;
    export_native_metadata(connection, &mut builder).await?;
    export_links(connection, &mut builder).await?;
    export_proof_groups(connection, &mut builder).await?;
    export_proof_buckets(connection, &mut builder).await?;
    builder.finish()?;
    Ok(())
}

struct ReadOnlyDatabase {
    // Keep the handle alive for the lifetime of the connection and its rows.
    _database: Database,
    connection: Connection,
}

async fn open_read_only_database(path: &std::path::Path) -> Result<ReadOnlyDatabase> {
    let absolute = path
        .canonicalize()
        .context("resolve source database path")?;
    ensure!(absolute.is_file(), "source database is not a regular file");
    let path = absolute
        .to_str()
        .context("database path is not valid UTF-8")?;
    let database = Builder::new_local(path)
        .read_only(true)
        .build()
        .await
        .context("open source database read-only with Turso")?;
    let connection = database.connect().context("connect to source database")?;
    // The database-level read-only flag prevents writes through the VFS. Keep
    // this SQL guard too so a future connection change cannot enable mutation.
    connection
        .execute("PRAGMA query_only=1", ())
        .await
        .context("enable query-only mode")?;
    Ok(ReadOnlyDatabase {
        _database: database,
        connection,
    })
}

async fn add_mapped<C>(
    builder: &mut SnapshotBuilder,
    map: MapId,
    mut rows: Rows,
    mut convert: C,
) -> Result<()>
where
    C: FnMut(Row) -> Result<RawEntry> + Send + 'static,
{
    // SnapshotBuilder is deliberately synchronous and consumes one row at a
    // time. Drain Turso's asynchronous cursor into a small channel so this
    // bridge stays bounded even for a multi-gigabyte library database.
    let (send, receive) = std::sync::mpsc::sync_channel::<std::result::Result<Row, String>>(2);
    let reader = tokio::spawn(async move {
        loop {
            match rows.next().await {
                Ok(Some(row)) => {
                    if send.send(Ok(row)).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    let _ = send.send(Err(error.to_string()));
                    break;
                }
            }
        }
    });
    let result = tokio::task::block_in_place(|| {
        builder.add_map_for_random_reads(
            map,
            receive.into_iter().map(|row| {
                let row = row.map_err(anyhow::Error::msg)?;
                convert(row)
            }),
        )
    });
    reader.await.context("Turso row reader task failed")?;
    result
}

async fn export_objects(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let rows = connection
        .query(
            "SELECT path,bytes,gzip FROM objects ORDER BY path COLLATE BINARY",
            (),
        )
        .await?;
    add_mapped(builder, MapId::Objects, rows, |row| {
        let path = row.get::<String>(0)?;
        let bytes = row.get::<i64>(1)?;
        let gzip = row.get::<Vec<u8>>(2)?;
        ensure!(bytes >= 0, "object has a negative uncompressed size");
        Ok(RawEntry::new(path.as_bytes(), bytes, [], gzip))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_PATH: AtomicU64 = AtomicU64::new(1);

    fn test_path(label: &str) -> PathBuf {
        let id = NEXT_PATH.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "reader-snapshot-exporter-{label}-{}-{id}",
            std::process::id()
        ))
    }

    fn sidecar_path(path: &std::path::Path, suffix: &str) -> PathBuf {
        let mut path = path.as_os_str().to_owned();
        path.push(suffix);
        PathBuf::from(path)
    }

    fn read_optional_file(path: &std::path::Path) -> Result<Option<Vec<u8>>> {
        match std::fs::read(path) {
            Ok(contents) => Ok(Some(contents)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn read_only_open_does_not_change_source_database() -> Result<()> {
        let path = test_path("read-only");
        let path_string = path.to_str().context("test path is not UTF-8")?;
        let database = Builder::new_local(path_string).build().await?;
        let connection = database.connect()?;
        connection
            .execute("CREATE TABLE sample (value TEXT NOT NULL)", ())
            .await?;
        connection
            .execute("INSERT INTO sample VALUES ('unchanged')", ())
            .await?;
        drop(connection);
        drop(database);

        let before = std::fs::read(&path)?;
        let sidecars = ["-journal", "-wal", "-shm"].map(|suffix| sidecar_path(&path, suffix));
        let sidecars_before = sidecars
            .iter()
            .map(|sidecar| read_optional_file(sidecar))
            .collect::<Result<Vec<_>>>()?;
        let source = open_read_only_database(&path).await?;
        let mut rows = source
            .connection
            .query("SELECT value FROM sample", ())
            .await?;
        let value = rows
            .next()
            .await?
            .context("fixture row missing")?
            .get::<String>(0)?;
        assert_eq!(value, "unchanged");
        assert!(
            source
                .connection
                .execute("CREATE TABLE forbidden (value INTEGER)", ())
                .await
                .is_err(),
            "Turso accepted a write through the read-only exporter connection"
        );
        drop(rows);
        drop(source);
        assert_eq!(std::fs::read(&path)?, before);
        let sidecars_after = sidecars
            .iter()
            .map(|sidecar| read_optional_file(sidecar))
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(
            sidecars_after, sidecars_before,
            "read-only exporter changed a SQLite sidecar"
        );
        std::fs::remove_file(path)?;
        for sidecar in sidecars {
            if sidecar.exists() {
                std::fs::remove_file(sidecar)?;
            }
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ordered_turso_cursor_streams_into_snapshot_without_reordering() -> Result<()> {
        let database = Builder::new_local(":memory:").build().await?;
        let connection = database.connect()?;
        connection
            .execute(
                "CREATE TABLE alias (name TEXT NOT NULL, title TEXT NOT NULL)",
                (),
            )
            .await?;
        connection
            .execute("INSERT INTO alias VALUES ('z', 'last'), ('a', 'first')", ())
            .await?;
        let rows = connection
            .query(
                "SELECT name,title FROM alias ORDER BY name COLLATE BINARY",
                (),
            )
            .await?;

        let output = test_path("ordered");
        let mut builder = SnapshotBuilder::with_max_shard_bytes(&output, DEFAULT_MAX_SHARD_BYTES)?;
        add_mapped(&mut builder, MapId::Alias, rows, |row| {
            let name = row.get::<String>(0)?;
            let title = row.get::<String>(1)?;
            Ok(RawEntry::new(name.as_bytes(), 0, [], title.into_bytes()))
        })
        .await?;
        for map in MapId::ALL {
            if map != MapId::Alias {
                builder.add_map(map, std::iter::empty::<Result<RawEntry>>())?;
            }
        }
        builder.finish()?;

        let snapshot = Snapshot::open(&output)?;
        let rows = snapshot
            .raw_rows(MapId::Alias)
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].key, b"a");
        assert_eq!(rows[0].payload, b"first");
        assert_eq!(rows[1].key, b"z");
        assert_eq!(rows[1].payload, b"last");
        snapshot.verify_all_shards()?;
        std::fs::remove_dir_all(output)?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exporter_read_transaction_pins_one_generation_across_tables() -> Result<()> {
        let path = test_path("consistent-snapshot");
        let path_string = path.to_str().context("test path is not UTF-8")?;
        let database = Builder::new_local(path_string).build().await?;
        let setup = database.connect()?;
        // MVCC lets the writer commit a new generation while the exporter
        // holds its older, deferred read snapshot open.
        let mut journal_mode = setup.query("PRAGMA journal_mode='mvcc'", ()).await?;
        let mode = journal_mode
            .next()
            .await?
            .context("journal mode did not return a row")?
            .get::<String>(0)?;
        ensure!(
            mode.eq_ignore_ascii_case("mvcc"),
            "MVCC mode is required for test"
        );
        drop(journal_mode);
        setup.execute("PRAGMA user_version=1", ()).await?;
        for ddl in [
            "CREATE TABLE objects (path TEXT NOT NULL, bytes INTEGER NOT NULL, gzip BLOB NOT NULL)",
            "CREATE TABLE alias (name TEXT NOT NULL, title TEXT NOT NULL)",
            "CREATE TABLE book_index (title TEXT NOT NULL, fields BLOB NOT NULL)",
            "CREATE TABLE edition (title TEXT NOT NULL, id INTEGER NOT NULL, fields BLOB NOT NULL, chapter BLOB NOT NULL)",
            "CREATE TABLE native_metadata (ref TEXT NOT NULL, sha256 TEXT NOT NULL, provider BLOB NOT NULL, payload TEXT NOT NULL)",
            "CREATE TABLE link (anchor TEXT NOT NULL, row INTEGER NOT NULL, other TEXT NOT NULL, kind TEXT NOT NULL)",
            "CREATE TABLE proof_group (key TEXT NOT NULL, rank INTEGER NOT NULL, release TEXT NOT NULL, prefix INTEGER NOT NULL, fields BLOB NOT NULL)",
            "CREATE TABLE proof_bucket (key TEXT NOT NULL, rank INTEGER NOT NULL, prefix TEXT NOT NULL, gzip BLOB NOT NULL)",
        ] {
            setup.execute(ddl, ()).await?;
        }
        setup
            .execute(
                "INSERT INTO objects(path,bytes,gzip) VALUES \
                 ('/api/catalog.json',1,x'01'), ('/generation.json',1,x'01')",
                (),
            )
            .await?;
        setup
            .execute(
                "INSERT INTO alias(name,title) VALUES ('generation','1')",
                (),
            )
            .await?;

        let mut source = open_read_only_database(&path).await?;
        let mut publisher = database.connect()?;
        let after_catalog_read = async move {
            let update = publisher.transaction().await?;
            update
                .execute(
                    "UPDATE objects SET gzip=x'02' WHERE path='/generation.json'",
                    (),
                )
                .await?;
            update
                .execute("UPDATE alias SET title='2' WHERE name='generation'", ())
                .await?;
            update.commit().await?;
            Ok::<(), anyhow::Error>(())
        };
        drop(setup);

        let output = test_path("consistent-snapshot-output");
        export_consistent_snapshot(
            &mut source.connection,
            &output,
            DEFAULT_MAX_SHARD_BYTES,
            after_catalog_read,
        )
        .await?;

        let snapshot = Snapshot::open(&output)?;
        snapshot.verify_all_shards()?;
        let objects = snapshot
            .raw_rows(MapId::Objects)
            .collect::<Result<Vec<_>>>()?;
        let generation_object = objects
            .iter()
            .find(|row| row.key == b"/generation.json")
            .context("generation object missing from exported snapshot")?;
        assert_eq!(
            generation_object.payload,
            [1],
            "object rows must come from the generation pinned by the catalog read"
        );
        let aliases = snapshot
            .raw_rows(MapId::Alias)
            .collect::<Result<Vec<_>>>()?;
        let generation_alias = aliases
            .iter()
            .find(|row| row.key == b"generation")
            .context("generation alias missing from exported snapshot")?;
        assert_eq!(
            generation_alias.payload, b"1",
            "later table reads must remain on the generation pinned by the catalog read"
        );

        let mut current = database.connect()?;
        let mut current_rows = current
            .query("SELECT gzip FROM objects WHERE path='/generation.json'", ())
            .await?;
        assert_eq!(
            current_rows
                .next()
                .await?
                .context("writer-updated object missing from source")?
                .get::<Vec<u8>>(0)?,
            [2],
            "the test writer must have committed generation 2"
        );

        drop(current_rows);
        drop(current);
        drop(source);
        drop(database);
        std::fs::remove_dir_all(output)?;
        let _ = std::fs::remove_file(&path);
        for suffix in ["-journal", "-wal", "-shm"] {
            let _ = std::fs::remove_file(sidecar_path(&path, suffix));
        }
        Ok(())
    }
}

async fn export_aliases(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let rows = connection
        .query(
            "SELECT name,title FROM alias ORDER BY name COLLATE BINARY",
            (),
        )
        .await?;
    add_mapped(builder, MapId::Alias, rows, |row| {
        let name = row.get::<String>(0)?;
        let title = row.get::<String>(1)?;
        Ok(RawEntry::new(name.as_bytes(), 0, [], title.into_bytes()))
    })
    .await
}

async fn export_book_index(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let rows = connection
        .query(
            "SELECT title,fields FROM book_index ORDER BY title COLLATE BINARY",
            (),
        )
        .await?;
    add_mapped(builder, MapId::BookIndex, rows, |row| {
        let title = row.get::<String>(0)?;
        let fields = row.get::<Vec<u8>>(1)?;
        Ok(RawEntry::new(title.as_bytes(), 0, [], fields))
    })
    .await
}

async fn export_edition_by_title(
    connection: &Connection,
    builder: &mut SnapshotBuilder,
) -> Result<()> {
    let rows = connection
        .query(
            "SELECT title,id,fields FROM edition ORDER BY title COLLATE BINARY,id",
            (),
        )
        .await?;
    add_mapped(builder, MapId::EditionByTitle, rows, |row| {
        let title = row.get::<String>(0)?;
        let id = row.get::<i64>(1)?;
        let fields = row.get::<Vec<u8>>(2)?;
        Ok(RawEntry::new(title.as_bytes(), id, [], fields))
    })
    .await
}

async fn export_edition_by_id(
    connection: &Connection,
    builder: &mut SnapshotBuilder,
) -> Result<()> {
    let rows = connection
        .query("SELECT id,chapter FROM edition ORDER BY id", ())
        .await?;
    add_mapped(builder, MapId::EditionById, rows, |row| {
        let id = row.get::<i64>(0)?;
        let chapter = row.get::<Vec<u8>>(1)?;
        Ok(RawEntry::new(ordered_i64_key(id), 0, [], chapter))
    })
    .await
}

async fn export_native_metadata(
    connection: &Connection,
    builder: &mut SnapshotBuilder,
) -> Result<()> {
    let rows = connection
        .query(
            "SELECT ref,sha256,provider,payload FROM native_metadata ORDER BY ref COLLATE BINARY",
            (),
        )
        .await?;
    add_mapped(builder, MapId::NativeMetadata, rows, |row| {
        let section = row.get::<String>(0)?;
        let sha256 = row.get::<String>(1)?;
        let provider = row.get::<Vec<u8>>(2)?;
        let payload = row.get::<String>(3)?;
        Ok(RawEntry::new(
            section.as_bytes(),
            0,
            [],
            encode_metadata(sha256, provider, payload)?,
        ))
    })
    .await
}

async fn export_links(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let rows = connection
        .query(
            "SELECT anchor,row,rowid,other,kind FROM link ORDER BY anchor COLLATE BINARY,row,rowid",
            (),
        )
        .await?;
    add_mapped(builder, MapId::Link, rows, |row| {
        let anchor = row.get::<String>(0)?;
        let order = row.get::<i64>(1)?;
        let rowid = row.get::<i64>(2)?;
        let other = row.get::<String>(3)?;
        let kind = row.get::<String>(4)?;
        Ok(RawEntry::new(
            anchor.as_bytes(),
            order,
            ordered_i64_key(rowid),
            encode_link(other, kind)?,
        ))
    })
    .await
}

async fn export_proof_groups(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let rows = connection
        .query(
            "SELECT key,rank,release,prefix,fields FROM proof_group ORDER BY key COLLATE BINARY,rank",
            (),
        )
        .await?;
    add_mapped(builder, MapId::ProofGroup, rows, |row| {
        let key = row.get::<String>(0)?;
        let rank = row.get::<i64>(1)?;
        let release = row.get::<String>(2)?;
        let prefix = row.get::<i64>(3)?;
        let fields = row.get::<Vec<u8>>(4)?;
        ensure!(prefix >= 0, "proof group has a negative prefix length");
        Ok(RawEntry::new(
            key.as_bytes(),
            rank,
            [],
            encode_proof_group(release, prefix as usize, fields)?,
        ))
    })
    .await
}

async fn export_proof_buckets(
    connection: &Connection,
    builder: &mut SnapshotBuilder,
) -> Result<()> {
    let rows = connection
        .query(
            "SELECT key,rank,prefix,gzip FROM proof_bucket ORDER BY key COLLATE BINARY,rank,prefix COLLATE BINARY",
            (),
        )
        .await?;
    add_mapped(builder, MapId::ProofBucket, rows, |row| {
        let key = row.get::<String>(0)?;
        let rank = row.get::<i64>(1)?;
        let prefix = row.get::<String>(2)?;
        let gzip = row.get::<Vec<u8>>(3)?;
        Ok(RawEntry::new(
            proof_bucket_archive_key(&key, rank, &prefix),
            0,
            [],
            gzip,
        ))
    })
    .await
}
