//! [`JsString`]: a string with JavaScript's UTF-16 semantics where they matter (length, lone
//! surrogates), stored as UTF-8 for everything else.

use std::borrow::Borrow;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Deref;

/// A JavaScript string.
///
/// Well-formed text (every real case) is a plain UTF-8 `String`. Text holding lone UTF-16
/// surrogates (which `JSON.parse` accepts from `\ud83d` escapes, typically a truncated emoji)
/// also keeps its exact UTF-16 units, so writing it back emits the same escapes TS would. The
/// UTF-8 view ([`JsString::as_str`]) shows each lone surrogate as U+FFFD.
#[derive(Clone, Default)]
pub struct JsString {
    text: String,
    units: Option<Box<[u16]>>,
}

impl JsString {
    /// An empty string.
    pub const fn new() -> Self {
        Self { text: String::new(), units: None }
    }

    /// The string from UTF-16 code units, keeping lone surrogates.
    pub fn from_utf16(units: &[u16]) -> Self {
        let text = String::from_utf16_lossy(units);
        let lone = char::decode_utf16(units.iter().copied()).any(|c| c.is_err());
        Self { text, units: lone.then(|| units.into()) }
    }

    /// The UTF-8 view; lone surrogates read as U+FFFD.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Whether the string holds lone surrogates (and so differs from its UTF-8 view).
    pub fn has_lone_surrogates(&self) -> bool {
        self.units.is_some()
    }

    /// The exact UTF-16 code units.
    pub fn to_utf16(&self) -> Vec<u16> {
        match &self.units {
            Some(units) => units.to_vec(),
            None => self.text.encode_utf16().collect(),
        }
    }

    /// JavaScript's `length`: the number of UTF-16 code units.
    pub fn utf16_len(&self) -> usize {
        match &self.units {
            Some(units) => units.len(),
            None => self.text.chars().map(char::len_utf16).sum(),
        }
    }

    /// Consume into the UTF-8 view.
    pub fn into_string(self) -> String {
        self.text
    }

    pub(crate) fn units(&self) -> Option<&[u16]> {
        self.units.as_deref()
    }
}

impl PartialEq for JsString {
    fn eq(&self, other: &Self) -> bool {
        match (&self.units, &other.units) {
            (None, None) => self.text == other.text,
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for JsString {}

impl Hash for JsString {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match &self.units {
            None => self.text.hash(state),
            Some(units) => units.hash(state),
        }
    }
}

impl PartialEq<str> for JsString {
    fn eq(&self, other: &str) -> bool {
        self.units.is_none() && self.text == other
    }
}

impl PartialEq<&str> for JsString {
    fn eq(&self, other: &&str) -> bool {
        self.units.is_none() && self.text == *other
    }
}

impl PartialEq<String> for JsString {
    fn eq(&self, other: &String) -> bool {
        self.units.is_none() && &self.text == other
    }
}

impl Deref for JsString {
    type Target = str;
    fn deref(&self) -> &str {
        &self.text
    }
}

impl Borrow<str> for JsString {
    fn borrow(&self) -> &str {
        &self.text
    }
}

impl AsRef<str> for JsString {
    fn as_ref(&self) -> &str {
        &self.text
    }
}

impl From<String> for JsString {
    fn from(text: String) -> Self {
        Self { text, units: None }
    }
}

impl From<&str> for JsString {
    fn from(text: &str) -> Self {
        Self { text: text.to_owned(), units: None }
    }
}

impl From<JsString> for String {
    fn from(value: JsString) -> Self {
        value.text
    }
}

impl fmt::Debug for JsString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.units {
            None => fmt::Debug::fmt(&self.text, f),
            Some(units) => write!(f, "JsString(utf16 {units:x?})"),
        }
    }
}

impl fmt::Display for JsString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// In-band encoding used only between this crate's serde (de)serializers and `JsString`/`Value`
/// visitors, so lone surrogates survive serde's buffering (`#[serde(flatten)]`). The prefix
/// starts with a Unicode noncharacter reserved for internal use.
const SENTINEL: &str = "\u{FDD0}aiden-json:wtf16:";

pub(crate) fn encode_sentinel(units: &[u16]) -> String {
    let mut out = String::with_capacity(SENTINEL.len() + units.len() * 4);
    out.push_str(SENTINEL);
    for unit in units {
        out.push_str(&format!("{unit:04x}"));
    }
    out
}

pub(crate) fn decode_sentinel(text: &str) -> Option<Vec<u16>> {
    let hex = text.strip_prefix(SENTINEL)?;
    if hex.len() % 4 != 0 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..hex.len()).step_by(4).map(|i| u16::from_str_radix(&hex[i..i + 4], 16).ok()).collect()
}

impl JsString {
    /// Build from a `str` handed over by serde, decoding this crate's in-band surrogate encoding.
    pub(crate) fn from_serde_str(text: &str) -> Self {
        match decode_sentinel(text) {
            Some(units) => Self::from_utf16(&units),
            None => Self::from(text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_lone_surrogates_and_reports_utf16_length() {
        let s = JsString::from_utf16(&[0x61, 0xd83d]);
        assert!(s.has_lone_surrogates());
        assert_eq!(s.as_str(), "a\u{FFFD}");
        assert_eq!(s.utf16_len(), 2);
        assert_eq!(s.to_utf16(), vec![0x61, 0xd83d]);
        assert_ne!(s, JsString::from("a\u{FFFD}"));
        let pair = JsString::from_utf16(&[0xd83d, 0xde00]);
        assert!(!pair.has_lone_surrogates());
        assert_eq!(pair, "😀");
    }

    #[test]
    fn sentinel_round_trips() {
        let units = [0x61, 0xdc00, 0x62];
        assert_eq!(decode_sentinel(&encode_sentinel(&units)).unwrap(), units);
        assert_eq!(decode_sentinel("plain"), None);
    }
}
