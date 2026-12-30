//! Reads a whole LevelDB folder, without taking its lock
//! (<https://github.com/google/leveldb/blob/main/doc/impl.md>): the manifest names the tables in
//! use, and the write-ahead logs hold what came after them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use aiden_fs::read_regular_file;

use super::ElectronStorageError;
use super::snappy::unpack;

/// Chromium keeps at most 10 MB per page and its tables and logs are smaller: a larger file is not
/// one of them, and is not worth holding up a launch.
const MAX_FILE: u64 = 64 * 1024 * 1024;
const LOG_BLOCK: usize = 32 * 1024;
const LOG_HEADER: usize = 7;
const TABLE_FOOTER: usize = 48;
const TABLE_MAGIC: [u8; 8] = 0xdb47_7524_8b80_fb57_u64.to_le_bytes();
/// The type and checksum after each block of a table.
const BLOCK_TRAILER: u64 = 5;

type Entries = BTreeMap<Vec<u8>, Vec<u8>>;

/// The newest write of each key; a deletion has no value.
#[derive(Default)]
struct Newest(BTreeMap<Vec<u8>, (u64, Option<Vec<u8>>)>);

impl Newest {
    fn write(&mut self, key: &[u8], sequence: u64, value: Option<&[u8]>) {
        if self.0.get(key).is_none_or(|(known, _)| *known <= sequence) {
            self.0.insert(key.to_vec(), (sequence, value.map(<[u8]>::to_vec)));
        }
    }
}

/// Every entry of the database at `folder`; `None` when there is none.
pub(super) fn read(folder: &Path) -> Result<Option<Entries>, ElectronStorageError> {
    let current = folder.join("CURRENT");
    if matches!(current.symlink_metadata(), Err(error) if error.kind() == std::io::ErrorKind::NotFound) {
        return Ok(None);
    }
    let file = |name: &str| Ok::<_, ElectronStorageError>(read_regular_file(&folder.join(name), Some(MAX_FILE), None)?);
    let damaged = |name: &str| ElectronStorageError::Damaged(name.to_owned());

    let manifest = file("CURRENT")?;
    let manifest = std::str::from_utf8(&manifest)
        .ok()
        .and_then(|name| name.strip_suffix('\n'))
        .filter(|name| name.strip_prefix("MANIFEST-").is_some_and(|n| n.bytes().all(|byte| byte.is_ascii_digit())))
        .ok_or_else(|| damaged("CURRENT"))?;
    let mut version = Version::default();
    for edit in log_records(&file(manifest)?) {
        version.apply(&edit).ok_or_else(|| damaged(manifest))?;
    }

    let mut newest = Newest::default();
    for number in &version.tables {
        let name = format!("{number:06}.ldb");
        // `.sst` is the name older versions gave their tables.
        let name = if folder.join(&name).exists() { name } else { format!("{number:06}.sst") };
        read_table(&file(&name)?, &mut newest).ok_or_else(|| damaged(&name))?;
    }
    for name in version.logs(folder)? {
        for batch in log_records(&file(&name)?) {
            read_batch(&batch, &mut newest).ok_or_else(|| damaged(&name))?;
        }
    }
    Ok(Some(newest.0.into_iter().filter_map(|(key, (_, value))| Some((key, value?))).collect()))
}

/// The files in use, from the edits in the manifest.
#[derive(Default)]
struct Version {
    tables: BTreeSet<u64>,
    log: u64,
    previous_log: u64,
}

impl Version {
    fn apply(&mut self, edit: &[u8]) -> Option<()> {
        let mut edit = Bytes(edit);
        while !edit.0.is_empty() {
            match edit.varint()? {
                // The comparator's name.
                1 => drop(edit.prefixed()?),
                2 => self.log = edit.varint()?,
                // The next file's number and the last sequence.
                3 | 4 => drop(edit.varint()?),
                // Where the next compaction of a level starts.
                5 => {
                    edit.varint()?;
                    edit.prefixed()?;
                }
                6 => {
                    edit.varint()?;
                    self.tables.remove(&edit.varint()?);
                }
                // A new table: level, number, size, first and last key.
                7 => {
                    edit.varint()?;
                    self.tables.insert(edit.varint()?);
                    edit.varint()?;
                    edit.prefixed()?;
                    edit.prefixed()?;
                }
                9 => self.previous_log = edit.varint()?,
                _ => return None,
            }
        }
        Some(())
    }

    /// The logs whose writes are not in a table yet, oldest first.
    fn logs(&self, folder: &Path) -> Result<Vec<String>, ElectronStorageError> {
        let number = |name: &str| name.strip_suffix(".log")?.parse::<u64>().ok();
        let mut logs = BTreeMap::new();
        for entry in std::fs::read_dir(folder).map_err(aiden_fs::ReadError::from)? {
            let name = entry.map_err(aiden_fs::ReadError::from)?.file_name().to_string_lossy().into_owned();
            if let Some(number) = number(&name).filter(|n| *n >= self.log || (*n == self.previous_log && *n != 0)) {
                logs.insert(number, name);
            }
        }
        Ok(logs.into_values().collect())
    }
}

/// The records of a log. As LevelDB does, it leaves out what a crash cut off or damaged.
fn log_records(log: &[u8]) -> Vec<Vec<u8>> {
    let mut records = Vec::new();
    let mut open: Option<Vec<u8>> = None;
    for block in log.chunks(LOG_BLOCK) {
        let mut block = Bytes(block);
        while block.0.len() >= LOG_HEADER {
            let Some((kind, data)) = log_fragment(&mut block) else {
                open = None;
                break;
            };
            match kind {
                FULL => {
                    records.push(data.to_vec());
                    open = None;
                }
                FIRST => open = Some(data.to_vec()),
                _ => {
                    if let Some(record) = &mut open {
                        record.extend_from_slice(data);
                    }
                    if kind == LAST {
                        records.extend(open.take());
                    }
                }
            }
        }
    }
    records
}

const FULL: u8 = 1;
const FIRST: u8 = 2;
const LAST: u8 = 4;

/// One fragment: its kind and bytes, when its checksum holds.
fn log_fragment<'a>(block: &mut Bytes<'a>) -> Option<(u8, &'a [u8])> {
    let checksum = u32::from_le_bytes(block.take(4)?.try_into().ok()?);
    let length = usize::from(u16::from_le_bytes(block.take(2)?.try_into().ok()?));
    let checked = block.take(1 + length)?;
    let (kind, data) = checked.split_first()?;
    ((FULL..=LAST).contains(kind) && masked_crc32c(checked) == checksum).then_some((*kind, data))
}

/// One write batch: its first sequence, how many writes, and the writes.
fn read_batch(batch: &[u8], newest: &mut Newest) -> Option<()> {
    let mut batch = Bytes(batch);
    let first = u64::from_le_bytes(batch.take(8)?.try_into().ok()?);
    let count = u32::from_le_bytes(batch.take(4)?.try_into().ok()?);
    for sequence in first..first.checked_add(u64::from(count))? {
        match batch.byte()? {
            0 => newest.write(batch.prefixed()?, sequence, None),
            1 => {
                let key = batch.prefixed()?;
                newest.write(key, sequence, Some(batch.prefixed()?));
            }
            _ => return None,
        }
    }
    batch.0.is_empty().then_some(())
}

/// One table: its index names the blocks, whose keys end in the write's sequence and kind.
fn read_table(table: &[u8], newest: &mut Newest) -> Option<()> {
    let footer = table.get(table.len().checked_sub(TABLE_FOOTER)?..)?;
    let mut footer = Bytes(footer.strip_suffix(&TABLE_MAGIC)?);
    // The filters' place, which only a lookup needs.
    footer.varint()?;
    footer.varint()?;
    let index = table_block(table, &mut footer)?;
    for (_, place) in block_entries(&index)? {
        let block = table_block(table, &mut Bytes(&place))?;
        for (key, value) in block_entries(&block)? {
            let (key, tag) = key.split_last_chunk::<8>()?;
            let tag = u64::from_le_bytes(*tag);
            newest.write(key, tag >> 8, (tag & 0xff == 1).then_some(value.as_slice()));
        }
    }
    Some(())
}

/// The block at `place` (offset and size), checked and unpacked.
fn table_block(table: &[u8], place: &mut Bytes<'_>) -> Option<Vec<u8>> {
    let (offset, size) = (place.varint()?, place.varint()?);
    let end = offset.checked_add(size)?.checked_add(BLOCK_TRAILER)?;
    let block = table.get(usize::try_from(offset).ok()?..usize::try_from(end).ok()?)?;
    let (checked, checksum) = block.split_last_chunk::<4>()?;
    if masked_crc32c(checked) != u32::from_le_bytes(*checksum) {
        return None;
    }
    match checked.split_last()? {
        (0, plain) => Some(plain.to_vec()),
        (1, packed) => unpack(packed),
        _ => None,
    }
}

/// The entries of a block. Each key leaves out what it shares with the one before; the list of
/// places at the end is for lookups only.
fn block_entries(block: &[u8]) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
    let (rest, restarts) = block.split_last_chunk::<4>()?;
    let restarts = usize::try_from(u32::from_le_bytes(*restarts)).ok()?.checked_mul(4)?;
    let mut rest = Bytes(rest.get(..rest.len().checked_sub(restarts)?)?);
    let mut entries: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    while !rest.0.is_empty() {
        let shared = usize::try_from(rest.varint()?).ok()?;
        let (own, value) = (usize::try_from(rest.varint()?).ok()?, usize::try_from(rest.varint()?).ok()?);
        let before = entries.last().map_or(&[][..], |(key, _)| key);
        let key = [before.get(..shared)?, rest.take(own)?].concat();
        entries.push((key, rest.take(value)?.to_vec()));
    }
    Some(entries)
}

/// Bytes read from the front.
pub(super) struct Bytes<'a>(pub(super) &'a [u8]);

impl<'a> Bytes<'a> {
    pub(super) fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    pub(super) fn byte(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    pub(super) fn varint(&mut self) -> Option<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            value |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Some(value);
            }
        }
        None
    }

    /// Bytes after their own length.
    fn prefixed(&mut self) -> Option<&'a [u8]> {
        let length = usize::try_from(self.varint()?).ok()?;
        self.take(length)
    }
}

/// CRC-32C as LevelDB stores it.
fn masked_crc32c(bytes: &[u8]) -> u32 {
    let crc = !bytes.iter().fold(!0, |crc: u32, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| (crc >> 1) ^ (0x82f6_3b78 * (crc & 1)))
    });
    crc.rotate_right(15).wrapping_add(0xa282_ead8)
}
