//! Repack an existing verified corpus for random reads without changing its rows.
#![forbid(unsafe_code)]

use anyhow::{ensure, Result};
use reader_snapshot::{MapId, RawEntry, Snapshot, SnapshotBuilder, DEFAULT_MAX_SHARD_BYTES};
use sha2::{Digest, Sha256};
use std::{env, path::PathBuf};

const TABLES: [MapId; 9] = [
    MapId::Objects,
    MapId::Alias,
    MapId::BookIndex,
    MapId::EditionByTitle,
    MapId::EditionById,
    MapId::NativeMetadata,
    MapId::Link,
    MapId::ProofGroup,
    MapId::ProofBucket,
];

fn hash_row(hash: &mut Sha256, row: &RawEntry) {
    hash.update(row.order.to_le_bytes());
    for field in [&row.key, &row.suffix, &row.payload] {
        hash.update((field.len() as u64).to_le_bytes());
        hash.update(field);
    }
}

fn main() -> Result<()> {
    let arguments: Vec<PathBuf> = env::args_os().skip(1).map(PathBuf::from).collect();
    let [input, output] = arguments.as_slice() else {
        anyhow::bail!("usage: reader-snapshot-repack SOURCE OUTPUT");
    };
    let source = Snapshot::open(input)?;
    let mut builder = SnapshotBuilder::with_max_shard_bytes(output, DEFAULT_MAX_SHARD_BYTES)?;
    let mut expected = Vec::with_capacity(TABLES.len());
    for map in TABLES {
        let mut hash = Sha256::new();
        builder.add_map_for_random_reads(
            map,
            source.raw_rows(map).inspect(|result| {
                if let Ok(row) = result {
                    hash_row(&mut hash, row);
                }
            }),
        )?;
        expected.push(hash.finalize());
    }
    builder.finish()?;

    let repacked = Snapshot::open(output)?;
    ensure!(
        source.table_counts() == repacked.table_counts(),
        "corpus row totals changed"
    );
    for (map, expected) in TABLES.into_iter().zip(expected) {
        let mut hash = Sha256::new();
        for row in repacked.raw_rows(map) {
            hash_row(&mut hash, &row?);
        }
        ensure!(hash.finalize() == expected, "{} rows changed", map.name());
        println!("{} verified", map.name());
    }
    println!(
        "shards={} original={}",
        repacked.shard_count(),
        source.shard_count()
    );
    Ok(())
}
