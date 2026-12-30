//! `application/vnd.amazon.eventstream` (`@smithy/core/event-streams`): length-prefixed binary
//! messages with typed headers and two checksums.

use std::collections::BTreeMap;

/// The lengths and the checksum over them.
const PRELUDE: usize = 12;
/// The prelude and the checksum of the message.
const MINIMUM_LENGTH: usize = 16;
/// AWS sends at most 24 MiB in one message; a longer one is not this format.
const MAXIMUM_LENGTH: usize = 25 * 1024 * 1024;

/// One message. Only text headers are kept: no other one is read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EventMessage {
    pub headers: BTreeMap<String, String>,
    pub payload: Vec<u8>,
}

impl EventMessage {
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", String::as_str)
    }
}

/// CRC-32 as in zlib.
fn crc32(bytes: &[u8]) -> u32 {
    let crc = bytes.iter().fold(u32::MAX, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| if crc & 1 == 1 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 })
    });
    crc ^ u32::MAX
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn headers(mut bytes: &[u8]) -> Option<BTreeMap<String, String>> {
    let mut take = |length: usize| {
        let (taken, rest) = bytes.split_at_checked(length)?;
        bytes = rest;
        Some(taken)
    };
    let mut found = BTreeMap::new();
    while let Some(&[length]) = take(1) {
        let name = String::from_utf8(take(usize::from(length))?.to_vec()).ok()?;
        match take(1)?[0] {
            0 | 1 => {}
            2 => drop(take(1)?),
            3 => drop(take(2)?),
            4 => drop(take(4)?),
            5 | 8 => drop(take(8)?),
            9 => drop(take(16)?),
            kind @ (6 | 7) => {
                let length = u16::from_be_bytes(take(2)?.try_into().ok()?);
                let value = take(usize::from(length))?;
                if kind == 7 {
                    found.insert(name, String::from_utf8_lossy(value).into_owned());
                }
            }
            _ => return None,
        }
    }
    Some(found)
}

fn message(bytes: &[u8]) -> Result<EventMessage, String> {
    let broken = || "The response is not a readable event stream.".to_owned();
    let headers_length = u32_at(bytes, 4).ok_or_else(broken)? as usize;
    let end = bytes.len() - 4;
    if u32_at(bytes, 8) != Some(crc32(&bytes[..8])) || u32_at(bytes, end) != Some(crc32(&bytes[..end])) {
        return Err("The response was damaged on its way: a checksum doesn't match.".to_owned());
    }
    let body = &bytes[PRELUDE..end];
    let (head, payload) = body.split_at_checked(headers_length).ok_or_else(broken)?;
    Ok(EventMessage { headers: headers(head).ok_or_else(broken)?, payload: payload.to_vec() })
}

/// Takes the bytes as they arrive and gives the messages they complete.
#[derive(Debug, Default)]
pub struct EventStreamDecoder {
    pending: Vec<u8>,
}

impl EventStreamDecoder {
    /// The next complete message, once `bytes` are added.
    pub fn push(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
    }

    /// Takes one complete message out.
    pub fn next_message(&mut self) -> Result<Option<EventMessage>, String> {
        let Some(length) = u32_at(&self.pending, 0).map(|length| length as usize) else { return Ok(None) };
        if !(MINIMUM_LENGTH..=MAXIMUM_LENGTH).contains(&length) {
            return Err("The response is not an event stream.".to_owned());
        }
        if self.pending.len() < length {
            return Ok(None);
        }
        let rest = self.pending.split_off(length);
        let bytes = std::mem::replace(&mut self.pending, rest);
        message(&bytes).map(Some)
    }

    /// The body ended: a started message is an error.
    pub fn finish(&self) -> Result<(), String> {
        if self.pending.is_empty() { Ok(()) } else { Err("Truncated event message received.".to_owned()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksum_is_zlibs() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn a_damaged_message_is_an_error_and_a_long_one_is_not_waited_for() {
        let mut bytes = [16_u32.to_be_bytes(), 0_u32.to_be_bytes()].concat();
        bytes.extend(crc32(&bytes).to_be_bytes());
        bytes.extend(crc32(&bytes).to_be_bytes());
        let mut decoder = EventStreamDecoder::default();
        decoder.push(&bytes[..9]);
        assert_eq!(decoder.next_message(), Ok(None));
        assert!(decoder.finish().is_err());
        decoder.push(&bytes[9..]);
        assert_eq!(decoder.next_message(), Ok(Some(EventMessage::default())));
        assert_eq!(decoder.finish(), Ok(()));
        bytes[15] ^= 1;
        decoder.push(&bytes);
        assert!(decoder.next_message().is_err());
        let mut decoder = EventStreamDecoder::default();
        decoder.push(b"<html>");
        assert!(decoder.next_message().is_err());
    }
}
