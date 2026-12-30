//! Unpacks one Snappy block, the compression of LevelDB's tables
//! (<https://github.com/google/snappy/blob/main/format_description.txt>).

use super::leveldb::Bytes;

/// A block is a few KB, or one long value: nothing Chromium keeps for a page comes near this.
const MAX_BLOCK: usize = 64 * 1024 * 1024;

/// The unpacked block; `None` when it is damaged.
pub(super) fn unpack(packed: &[u8]) -> Option<Vec<u8>> {
    let mut input = Bytes(packed);
    let size = usize::try_from(input.varint()?).ok().filter(|size| *size <= MAX_BLOCK)?;
    let mut out = Vec::with_capacity(size);
    while !input.0.is_empty() {
        let tag = usize::from(input.byte()?);
        let (length, offset) = match tag & 3 {
            0 => {
                let length = match tag >> 2 {
                    short @ 0..=59 => short,
                    long => little_endian(input.take(long - 59)?),
                };
                out.extend_from_slice(input.take(length.checked_add(1)?)?);
                continue;
            }
            1 => (((tag >> 2) & 7) + 4, ((tag >> 5) << 8) | usize::from(input.byte()?)),
            2 => ((tag >> 2) + 1, little_endian(input.take(2)?)),
            _ => ((tag >> 2) + 1, little_endian(input.take(4)?)),
        };
        if offset == 0 || out.len() + length > size {
            return None;
        }
        // The copy may run into the bytes it is writing, so it goes one by one.
        for _ in 0..length {
            out.push(*out.get(out.len().checked_sub(offset)?)?);
        }
    }
    (out.len() == size).then_some(out)
}

fn little_endian(bytes: &[u8]) -> usize {
    bytes.iter().rev().fold(0, |value, byte| (value << 8) | usize::from(*byte))
}

#[cfg(test)]
mod tests {
    use super::unpack;

    #[test]
    fn literals_and_overlapping_copies_unpack_and_damage_is_refused() {
        // "ab", then four bytes from two back, which reads what it has just written.
        assert_eq!(unpack(&[6, 0b0000_0100, b'a', b'b', 0b0000_0001, 2]).as_deref(), Some(&b"ababab"[..]));
        // The same copy with a two-byte offset.
        assert_eq!(unpack(&[6, 0b0000_0100, b'a', b'b', 0b0000_1110, 2, 0]).as_deref(), Some(&b"ababab"[..]));
        assert_eq!(unpack(&[6, 0b0000_0100, b'a', b'b', 0b0000_0001, 3]), None, "a copy from before the start");
        assert_eq!(unpack(&[7, 0b0000_0100, b'a', b'b', 0b0000_0001, 2]), None, "shorter than it says");
        assert_eq!(unpack(&[3, 0b0000_0100, b'a', b'b', 0b0000_0001, 2]), None, "longer than it says");
        assert_eq!(unpack(&[2, 0b0000_0100, b'a']), None, "cut off");
    }
}
