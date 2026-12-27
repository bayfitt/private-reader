//! Two independent 32 MiB slots. Never invalidate the only good commit.
//! Checksums detect torn writes. They do not authenticate a malicious host.
use anyhow::{Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
};

const SECTOR: usize = 4096;
const HALF: usize = 32 * 1024 * 1024;
const MAGIC: &[u8; 8] = b"PRSTATE1";
const HEADER_PREFIX: usize = 60;
const MAX_PAYLOAD: usize = HALF - SECTOR;
const CRC32_POLYNOMIAL: u32 = 0xedb88320;
type Slot = (u64, Vec<u8>);

fn sync_after_write(file: &File) -> std::io::Result<()> {
    #[cfg(target_os = "hermit")]
    {
        // Uhyve's production runner opens mapped state files with O_SYNC;
        // Hermit reports fsync as unsupported, while each write is already
        // confirmed by the host before returning.
        let _ = file;
        Ok(())
    }
    #[cfg(not(target_os = "hermit"))]
    {
        file.sync_all()
    }
}

#[inline]
fn crc32_bit(value: u32) -> u32 {
    (value >> 1) ^ (CRC32_POLYNOMIAL & 0u32.wrapping_sub(value & 1))
}

#[inline]
fn crc32_update_byte(value: u32, byte: u8) -> u32 {
    let mut value = value ^ u32::from(byte);
    value = crc32_bit(value);
    value = crc32_bit(value);
    value = crc32_bit(value);
    value = crc32_bit(value);
    value = crc32_bit(value);
    value = crc32_bit(value);
    value = crc32_bit(value);
    crc32_bit(value)
}

fn crc32(data: &[u8]) -> u32 {
    let mut value = !0u32;
    for &byte in data {
        value = crc32_update_byte(value, byte);
    }
    !value
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct CommitHeader {
    sequence: u64,
    payload_len: u64,
    digest: [u8; 32],
}

fn encode_commit_prefix(sequence: u64, payload_len: u64, digest: [u8; 32]) -> [u8; HEADER_PREFIX] {
    let mut prefix = [0; HEADER_PREFIX];
    prefix[..8].copy_from_slice(MAGIC);
    prefix[8..16].copy_from_slice(&sequence.to_le_bytes());
    prefix[16..24].copy_from_slice(&payload_len.to_le_bytes());
    prefix[24..56].copy_from_slice(&digest);
    let checksum = crc32(&prefix[..56]);
    prefix[56..60].copy_from_slice(&checksum.to_le_bytes());
    prefix
}

fn parse_commit_prefix(prefix: &[u8; HEADER_PREFIX]) -> Option<CommitHeader> {
    if &prefix[..8] != MAGIC {
        return None;
    }
    let sequence = u64::from_le_bytes(prefix[8..16].try_into().ok()?);
    let payload_len = u64::from_le_bytes(prefix[16..24].try_into().ok()?);
    let digest: [u8; 32] = prefix[24..56].try_into().ok()?;
    let checksum = u32::from_le_bytes(prefix[56..60].try_into().ok()?);
    if sequence == 0
        || payload_len == 0
        || payload_len > MAX_PAYLOAD as u64
        || crc32(&prefix[..56]) != checksum
    {
        return None;
    }
    Some(CommitHeader {
        sequence,
        payload_len,
        digest,
    })
}

fn header(seq: u64, bytes: &[u8]) -> [u8; SECTOR] {
    let mut h = [0; SECTOR];
    let digest = Sha256::digest(bytes).into();
    h[..HEADER_PREFIX].copy_from_slice(&encode_commit_prefix(seq, bytes.len() as u64, digest));
    h
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ActiveSlot {
    Blank,
    First,
    Second,
    Corrupt,
    Ambiguous,
}

fn select_active_slot(
    blank0: bool,
    seq0: Option<u64>,
    blank1: bool,
    seq1: Option<u64>,
) -> ActiveSlot {
    let seq0 = seq0.filter(|seq| *seq != 0);
    let seq1 = seq1.filter(|seq| *seq != 0);
    match (seq0, seq1) {
        (None, None) if blank0 && blank1 => ActiveSlot::Blank,
        (None, None) => ActiveSlot::Corrupt,
        (Some(_), None) => ActiveSlot::First,
        (None, Some(_)) => ActiveSlot::Second,
        (Some(a), Some(c)) if a == c => ActiveSlot::Ambiguous,
        (Some(a), Some(c)) if a > c => ActiveSlot::First,
        (Some(_), Some(_)) => ActiveSlot::Second,
    }
}

fn inspect(file: &mut File, offset: u64) -> Result<(bool, Option<Slot>)> {
    let mut h = [0; SECTOR];
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut h)?;
    if &h[..8] != MAGIC {
        return Ok((h == [0; SECTOR], None));
    }
    let prefix: &[u8; HEADER_PREFIX] = h[..HEADER_PREFIX].try_into()?;
    let Some(commit) = parse_commit_prefix(prefix) else {
        return Ok((false, None));
    };
    let mut bytes = vec![0; (commit.payload_len as usize).next_multiple_of(SECTOR)];
    for chunk in bytes.chunks_mut(65536) {
        file.read_exact(chunk)?;
    }
    bytes.truncate(commit.payload_len as usize);
    if header(commit.sequence, &bytes) != h {
        return Ok((false, None));
    }
    Ok((false, Some((commit.sequence, bytes))))
}
fn current(file: &mut File) -> Result<(u64, Option<Slot>)> {
    ensure!(
        file.seek(SeekFrom::End(0))? == (2 * HALF) as u64,
        "expected 64 MiB disk"
    );
    let b = HALF as u64;
    let (blank0, first) = inspect(file, 0)?;
    let (blank1, second) = inspect(file, b)?;
    match select_active_slot(
        blank0,
        first.as_ref().map(|slot| slot.0),
        blank1,
        second.as_ref().map(|slot| slot.0),
    ) {
        ActiveSlot::Blank => Ok((0, None)),
        ActiveSlot::First => Ok((b, first)),
        ActiveSlot::Second => Ok((0, second)),
        ActiveSlot::Corrupt => bail!("unrecognized or corrupt disk"),
        ActiveSlot::Ambiguous => bail!("ambiguous generation"),
    }
}
pub fn load(file: &mut File) -> Result<Option<Slot>> {
    Ok(current(file)?.1)
}
pub fn save(file: &mut File, bytes: &[u8]) -> Result<u64> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= HALF - SECTOR,
        "invalid snapshot size"
    );
    let (target, latest) = current(file)?;
    let seq = latest
        .map_or(0, |s| s.0)
        .checked_add(1)
        .ok_or_else(|| anyhow::anyhow!("generation exhausted"))?;
    // Write inactive payload and flush before publishing its commit sector.
    file.seek(SeekFrom::Start(target + SECTOR as u64))?;
    let (chunks, tail) = bytes.as_chunks::<SECTOR>();
    for chunk in chunks {
        file.write_all(chunk)?;
    }
    if !tail.is_empty() {
        let mut page = [0; SECTOR];
        page[..tail.len()].copy_from_slice(tail);
        file.write_all(&page)?;
    }
    sync_after_write(file)?;
    file.seek(SeekFrom::Start(target))?;
    file.write_all(&header(seq, bytes))?;
    sync_after_write(file)?;
    ensure!(
        matches!(inspect(file,target)?.1,Some((s,data)) if s==seq && data==bytes),
        "snapshot failed verification"
    );
    Ok(seq)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn disk() -> Result<File> {
        let path = std::env::temp_dir().join(hex::encode(crate::state::random()?));
        let f = File::options()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)?;
        std::fs::remove_file(path)?;
        f.set_len((2 * HALF) as u64)?;
        Ok(f)
    }
    #[test]
    fn power_loss_and_corruption() -> Result<()> {
        assert_eq!(crc32(b"123456789"), 0xcbf43926);
        let mut f = disk()?;
        assert!(load(&mut f)?.is_none());
        save(&mut f, b"first")?;
        save(&mut f, &vec![7; SECTOR + 17])?;
        f.seek(SeekFrom::Start(SECTOR as u64))?;
        f.write_all(b"interrupted body")?;
        assert_eq!(load(&mut f)?.unwrap().0, 2);
        f.rewind()?;
        f.write_all(&header(3, b"interrupted body")[..32])?;
        assert_eq!(load(&mut f)?.unwrap().0, 2);
        assert_eq!(save(&mut f, b"third")?, 3);
        f.seek(SeekFrom::Start(8))?;
        f.write_all(&u64::MAX.to_le_bytes())?;
        assert_eq!(load(&mut f)?.unwrap().0, 2);
        f.seek(SeekFrom::Start((HALF + SECTOR) as u64))?;
        f.write_all(b"bad")?;
        assert!(load(&mut f).is_err());
        assert!(save(&mut f, b"replacement").is_err());
        Ok(())
    }
    #[test]
    fn refuse_foreign_and_ambiguous_media() -> Result<()> {
        let mut f = disk()?;
        f.seek(SeekFrom::Start(1080))?;
        f.write_all(&[0x53, 0xef])?;
        assert!(save(&mut f, b"test").is_err());
        for off in [0, HALF] {
            f.seek(SeekFrom::Start(off as u64))?;
            f.write_all(&header(u64::MAX, b"valid"))?;
            f.write_all(b"valid")?;
            assert!(save(&mut f, b"x").is_err());
        }
        assert!(load(&mut f).is_err());
        Ok(())
    }
}

#[cfg(kani)]
mod kani_proofs {
    use super::*;

    fn crc32_update_byte_loop(value: u32, byte: u8) -> u32 {
        let mut value = value ^ u32::from(byte);
        for _ in 0..8 {
            value = (value >> 1) ^ (CRC32_POLYNOMIAL & 0u32.wrapping_sub(value & 1));
        }
        value
    }

    #[kani::proof]
    fn crc32_byte_update_matches_loop_for_any_state_and_byte() {
        let state: u32 = kani::any();
        let byte: u8 = kani::any();
        assert_eq!(
            crc32_update_byte(state, byte),
            crc32_update_byte_loop(state, byte)
        );
    }

    fn valid_prefix_fixture() -> [u8; HEADER_PREFIX] {
        [
            0x50, 0x52, 0x53, 0x54, 0x41, 0x54, 0x45, 0x31, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xa5, 0xa5, 0xa5, 0xa5,
            0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5,
            0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5,
            0xf5, 0x22, 0xa0, 0x34,
        ]
    }

    #[kani::proof]
    fn commit_prefix_encoder_matches_wire_fixture() {
        let expected = valid_prefix_fixture();
        let encoded = encode_commit_prefix(7, 128, [0xa5; 32]);
        assert_eq!(encoded, expected);
    }

    #[kani::proof]
    fn commit_prefix_parser_checks_fields_and_bounds() {
        let valid = valid_prefix_fixture();
        let parsed = parse_commit_prefix(&valid).expect("fixture prefix is valid");
        assert_eq!(parsed.sequence, 7);
        assert_eq!(parsed.payload_len, 128);
        assert_eq!(parsed.digest, [0xa5; 32]);

        let mut zero_sequence = valid;
        zero_sequence[8..16].fill(0);
        assert!(parse_commit_prefix(&zero_sequence).is_none());

        let mut zero_length = valid;
        zero_length[16..24].fill(0);
        assert!(parse_commit_prefix(&zero_length).is_none());

        let mut oversized_length = valid;
        oversized_length[16..24].copy_from_slice(&((MAX_PAYLOAD as u64) + 1).to_le_bytes());
        assert!(parse_commit_prefix(&oversized_length).is_none());
    }

    #[kani::proof]
    fn commit_prefix_rejects_checksum_corruption() {
        let mut bad_checksum = valid_prefix_fixture();
        bad_checksum[56] ^= 1;
        assert!(parse_commit_prefix(&bad_checksum).is_none());
    }

    #[kani::proof]
    fn crc32_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[kani::proof]
    fn dual_slot_recovery_selects_only_the_unique_newest_commit() {
        let blank0: bool = kani::any();
        let blank1: bool = kani::any();
        let valid0: bool = kani::any();
        let valid1: bool = kani::any();
        let seq0: u64 = kani::any();
        let seq1: u64 = kani::any();
        kani::assume(!valid0 || !blank0);
        kani::assume(!valid1 || !blank1);
        kani::assume(!valid0 || seq0 > 0);
        kani::assume(!valid1 || seq1 > 0);

        let selected = select_active_slot(
            blank0,
            valid0.then_some(seq0),
            blank1,
            valid1.then_some(seq1),
        );
        assert_eq!(
            selected == ActiveSlot::Blank,
            !valid0 && !valid1 && blank0 && blank1
        );
        assert_eq!(
            selected == ActiveSlot::Corrupt,
            !valid0 && !valid1 && !(blank0 && blank1)
        );
        assert_eq!(
            selected == ActiveSlot::Ambiguous,
            valid0 && valid1 && seq0 == seq1
        );
        assert_eq!(
            selected == ActiveSlot::First,
            valid0 && (!valid1 || seq0 > seq1)
        );
        assert_eq!(
            selected == ActiveSlot::Second,
            valid1 && (!valid0 || seq1 > seq0)
        );
    }
}
