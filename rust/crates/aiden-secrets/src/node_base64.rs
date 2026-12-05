//! Base64 as Node's `Buffer` does it: `toString("base64")` is standard padded base64, and
//! `Buffer.from(text, "base64")` is lenient (it accepts the URL-safe alphabet, skips characters
//! outside the alphabet and stops at the first `=`), so stored values decode exactly as in TS.

use base64::Engine;

/// `Buffer.from(bytes).toString("base64")`.
pub fn encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// `Buffer.from(text, "base64")`.
pub fn decode(text: &str) -> Vec<u8> {
    let mut sextets = Vec::with_capacity(text.len());
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        sextets.push(value);
    }
    let mut out = Vec::with_capacity(sextets.len() * 3 / 4);
    for chunk in sextets.chunks(4) {
        let n = chunk.iter().enumerate().fold(0u32, |acc, (i, v)| acc | (u32::from(*v) << (18 - 6 * i)));
        let bytes = n.to_be_bytes();
        match chunk.len() {
            4 => out.extend_from_slice(&bytes[1..4]),
            3 => out.extend_from_slice(&bytes[1..3]),
            2 => out.push(bytes[1]),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_like_node_buffer() {
        assert_eq!(decode(&encode(b"hello world")), b"hello world");
        assert_eq!(decode("aGVsbG8"), b"hello");
        assert_eq!(decode("aGVs bG8=trailing"), b"hello");
        assert_eq!(decode("_-8"), decode("/+8"));
        assert_eq!(decode(""), b"");
    }
}
