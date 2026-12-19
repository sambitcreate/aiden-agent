//! UTF-16 offsets. Every offset TS stores on disk or sends on the wire counts UTF-16 code units
//! (`string.length`); Rust strings index bytes. [`Utf16Index`] maps between the two.

/// The UTF-16 length of `text` (JavaScript's `text.length`).
pub fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// The longest valid UTF-8 prefix of `text` whose UTF-16 length is at most `max_units`
/// (matching JavaScript `text.slice(0, max_units)` without splitting a surrogate pair).
pub fn utf16_prefix(text: &str, max_units: usize) -> &str {
    if text.is_ascii() {
        return &text[..max_units.min(text.len())];
    }
    let mut used = 0usize;
    let mut end = 0usize;
    for (byte, ch) in text.char_indices() {
        let len = ch.len_utf16();
        if used + len > max_units {
            break;
        }
        used += len;
        end = byte + ch.len_utf8();
    }
    &text[..end]
}

/// A lookup table from UTF-16 offsets to byte offsets for one string.
#[derive(Debug, Clone)]
pub struct Utf16Index {
    /// `(byte_offset, utf16_offset)` of every char start, plus the end. Empty when the text is
    /// ASCII, where both offsets are equal.
    starts: Vec<(usize, usize)>,
    byte_len: usize,
    utf16_len: usize,
}

impl Utf16Index {
    /// Index `text`.
    pub fn new(text: &str) -> Self {
        if text.is_ascii() {
            return Self { starts: Vec::new(), byte_len: text.len(), utf16_len: text.len() };
        }
        let mut starts = Vec::with_capacity(text.len() + 1);
        let mut u16_offset = 0;
        for (byte, ch) in text.char_indices() {
            starts.push((byte, u16_offset));
            u16_offset += ch.len_utf16();
        }
        starts.push((text.len(), u16_offset));
        Self { starts, byte_len: text.len(), utf16_len: u16_offset }
    }

    /// The text's UTF-16 length.
    pub fn utf16_len(&self) -> usize {
        self.utf16_len
    }

    /// The byte offset at UTF-16 offset `offset`, or `None` when it is past the end or falls
    /// inside a surrogate pair.
    pub fn byte_at(&self, offset: usize) -> Option<usize> {
        if self.starts.is_empty() {
            return (offset <= self.byte_len).then_some(offset);
        }
        let i = self.starts.binary_search_by_key(&offset, |&(_, u)| u).ok()?;
        Some(self.starts[i].0)
    }

    /// The byte offset of the char boundary at or before UTF-16 offset `offset`, clamped to the
    /// end (what `text.slice(0, offset)` keeps, minus a dangling high surrogate).
    pub fn floor_byte(&self, offset: usize) -> usize {
        if self.starts.is_empty() {
            return offset.min(self.byte_len);
        }
        match self.starts.binary_search_by_key(&offset, |&(_, u)| u) {
            Ok(i) => self.starts[i].0,
            Err(0) => 0,
            Err(i) => self.starts[i - 1].0,
        }
    }

    /// The UTF-16 offset of byte offset `byte` (which must be a char boundary; other values
    /// round down to the previous boundary).
    pub fn utf16_at(&self, byte: usize) -> usize {
        if self.starts.is_empty() {
            return byte.min(self.utf16_len);
        }
        match self.starts.binary_search_by_key(&byte, |&(b, _)| b) {
            Ok(i) => self.starts[i].1,
            Err(0) => 0,
            Err(i) => self.starts[i - 1].1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_offsets_across_astral_and_bmp_characters() {
        let text = "a😀é";
        assert_eq!(utf16_len(text), 4);
        let index = Utf16Index::new(text);
        assert_eq!(index.utf16_len(), 4);
        assert_eq!(index.byte_at(0), Some(0));
        assert_eq!(index.byte_at(1), Some(1));
        assert_eq!(index.byte_at(2), None);
        assert_eq!(index.byte_at(3), Some(5));
        assert_eq!(index.byte_at(4), Some(7));
        assert_eq!(index.byte_at(5), None);
        assert_eq!(index.floor_byte(2), 1);
        assert_eq!(index.floor_byte(99), 7);
        assert_eq!(index.utf16_at(5), 3);
    }

    #[test]
    fn ascii_is_the_identity() {
        let index = Utf16Index::new("hello");
        assert_eq!(index.byte_at(5), Some(5));
        assert_eq!(index.byte_at(6), None);
        assert_eq!(index.floor_byte(9), 5);
        assert_eq!(index.utf16_at(3), 3);
    }
}
