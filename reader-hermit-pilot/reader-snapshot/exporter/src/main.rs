use anyhow::{ensure, Context, Result};
use reader_snapshot::{
    encode_link, encode_metadata, encode_proof_group, ordered_i64_key, proof_bucket_archive_key,
    MapId, RawEntry, Snapshot, SnapshotBuilder, DEFAULT_MAX_SHARD_BYTES,
};
use rusqlite::{Connection, MappedRows, OpenFlags, Row};
use std::path::PathBuf;
use url::Url;

fn main() -> Result<()> {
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
    let connection = open_immutable_database(&database)?;
    let user_version =
        connection.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?;
    ensure!(
        user_version == 1,
        "unsupported Reader snapshot database version"
    );
    ensure!(
        connection.query_row(
            "SELECT count(*) FROM objects WHERE path='/api/catalog.json'",
            [],
            |row| row.get::<_, i64>(0)
        )? == 1,
        "snapshot is missing the Reader catalog object"
    );

    let mut builder = SnapshotBuilder::with_max_shard_bytes(&output, max_shard_bytes)?;
    export_objects(&connection, &mut builder)?;
    export_aliases(&connection, &mut builder)?;
    export_book_index(&connection, &mut builder)?;
    export_edition_by_title(&connection, &mut builder)?;
    export_edition_by_id(&connection, &mut builder)?;
    export_native_metadata(&connection, &mut builder)?;
    export_links(&connection, &mut builder)?;
    export_proof_groups(&connection, &mut builder)?;
    export_proof_buckets(&connection, &mut builder)?;
    builder.finish()?;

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

fn open_immutable_database(path: &std::path::Path) -> Result<Connection> {
    let absolute = path
        .canonicalize()
        .context("resolve source database path")?;
    let mut uri =
        Url::from_file_path(absolute).map_err(|_| anyhow::anyhow!("invalid database path"))?;
    uri.set_query(Some("mode=ro&immutable=1"));
    let connection = Connection::open_with_flags(
        uri.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .context("open source database as immutable and read-only")?;
    connection.execute_batch("PRAGMA query_only=ON; PRAGMA mmap_size=0;")?;
    Ok(connection)
}

fn add_mapped<'a, T, F, C>(
    builder: &mut SnapshotBuilder,
    map: MapId,
    rows: MappedRows<'a, F>,
    mut convert: C,
) -> Result<()>
where
    F: FnMut(&Row<'_>) -> rusqlite::Result<T> + 'a,
    C: FnMut(T) -> Result<RawEntry> + 'a,
    T: 'a,
{
    builder.add_map(map, rows.map(|row| convert(row?)))
}

fn export_objects(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let mut statement =
        connection.prepare("SELECT path,bytes,gzip FROM objects ORDER BY path COLLATE BINARY")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, Vec<u8>>(2)?,
        ))
    })?;
    add_mapped(builder, MapId::Objects, rows, |(path, bytes, gzip)| {
        ensure!(bytes >= 0, "object has a negative uncompressed size");
        Ok(RawEntry::new(path.as_bytes(), bytes, [], gzip))
    })
}

fn export_aliases(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let mut statement =
        connection.prepare("SELECT name,title FROM alias ORDER BY name COLLATE BINARY")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    add_mapped(builder, MapId::Alias, rows, |(name, title)| {
        Ok(RawEntry::new(name.as_bytes(), 0, [], title.into_bytes()))
    })
}

fn export_book_index(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let mut statement =
        connection.prepare("SELECT title,fields FROM book_index ORDER BY title COLLATE BINARY")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
    })?;
    add_mapped(builder, MapId::BookIndex, rows, |(title, fields)| {
        Ok(RawEntry::new(title.as_bytes(), 0, [], fields))
    })
}

fn export_edition_by_title(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let mut statement = connection
        .prepare("SELECT title,id,fields FROM edition ORDER BY title COLLATE BINARY,id")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, Vec<u8>>(2)?,
        ))
    })?;
    add_mapped(
        builder,
        MapId::EditionByTitle,
        rows,
        |(title, id, fields)| Ok(RawEntry::new(title.as_bytes(), id, [], fields)),
    )
}

fn export_edition_by_id(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let mut statement = connection.prepare("SELECT id,chapter FROM edition ORDER BY id")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?))
    })?;
    add_mapped(builder, MapId::EditionById, rows, |(id, chapter)| {
        Ok(RawEntry::new(ordered_i64_key(id), 0, [], chapter))
    })
}

fn export_native_metadata(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let mut statement = connection.prepare(
        "SELECT ref,sha256,provider,payload FROM native_metadata ORDER BY ref COLLATE BINARY",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Vec<u8>>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    add_mapped(
        builder,
        MapId::NativeMetadata,
        rows,
        |(section, sha256, provider, payload)| {
            Ok(RawEntry::new(
                section.as_bytes(),
                0,
                [],
                encode_metadata(sha256, provider, payload)?,
            ))
        },
    )
}

fn export_links(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let mut statement = connection.prepare(
        "SELECT anchor,row,rowid,other,kind FROM link ORDER BY anchor COLLATE BINARY,row,rowid",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
        ))
    })?;
    add_mapped(
        builder,
        MapId::Link,
        rows,
        |(anchor, order, rowid, other, kind)| {
            Ok(RawEntry::new(
                anchor.as_bytes(),
                order,
                ordered_i64_key(rowid),
                encode_link(other, kind)?,
            ))
        },
    )
}

fn export_proof_groups(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let mut statement = connection.prepare(
        "SELECT key,rank,release,prefix,fields FROM proof_group ORDER BY key COLLATE BINARY,rank",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, Vec<u8>>(4)?,
        ))
    })?;
    add_mapped(
        builder,
        MapId::ProofGroup,
        rows,
        |(key, rank, release, prefix, fields)| {
            ensure!(prefix >= 0, "proof group has a negative prefix length");
            Ok(RawEntry::new(
                key.as_bytes(),
                rank,
                [],
                encode_proof_group(release, prefix as usize, fields)?,
            ))
        },
    )
}

fn export_proof_buckets(connection: &Connection, builder: &mut SnapshotBuilder) -> Result<()> {
    let mut statement = connection.prepare(
        "SELECT key,rank,prefix,gzip FROM proof_bucket ORDER BY key COLLATE BINARY,rank,prefix COLLATE BINARY",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Vec<u8>>(3)?,
        ))
    })?;
    add_mapped(
        builder,
        MapId::ProofBucket,
        rows,
        |(key, rank, prefix, gzip)| {
            Ok(RawEntry::new(
                proof_bucket_archive_key(&key, rank, &prefix),
                0,
                [],
                gzip,
            ))
        },
    )
}
