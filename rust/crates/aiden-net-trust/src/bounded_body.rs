//! The one reader for a buffered HTTP response body (`main/shared/bounded-body.ts`).
//!
//! `rust/clippy.toml` disallows `ureq::Body::as_reader` and `into_reader` elsewhere, so a body that
//! ends up in memory always passes here. A caller that streams to a consumer or to disk keeps its
//! own reader and is listed in arch-check's allowlist.

use std::io::Read as _;

const CHUNK_BYTES: usize = 16 * 1024;

/// Why a body was not read.
#[derive(Debug)]
pub enum BoundedBodyError {
    /// The declared or the received length is above the limit.
    TooLarge,
    /// `stopped` answered true.
    Stopped,
    /// The connection failed, timed out or ended before the declared length.
    Read(std::io::Error),
}

impl std::fmt::Display for BoundedBodyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge => f.write_str("The response body is too large."),
            Self::Stopped => f.write_str("The request was aborted."),
            Self::Read(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for BoundedBodyError {}

/// The whole body, at most `max_bytes` of it after decoding. A declared length above the limit is
/// refused without reading a byte.
pub fn read_bounded_body(body: &mut ureq::Body, max_bytes: usize) -> Result<Vec<u8>, BoundedBodyError> {
    read_bounded_body_until(body, max_bytes, &|| false)
}

/// [`read_bounded_body`], asking `stopped` before the first and after every read.
pub fn read_bounded_body_until(
    body: &mut ureq::Body,
    max_bytes: usize,
    stopped: &dyn Fn() -> bool,
) -> Result<Vec<u8>, BoundedBodyError> {
    if stopped() {
        return Err(BoundedBodyError::Stopped);
    }
    if body.content_length().is_some_and(|declared| declared > max_bytes as u64) {
        return Err(BoundedBodyError::TooLarge);
    }
    #[allow(clippy::disallowed_methods, reason = "the shared bounded reader")]
    let mut reader = body.as_reader();
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; CHUNK_BYTES];
    loop {
        let read = reader.read(&mut chunk);
        if stopped() {
            return Err(BoundedBodyError::Stopped);
        }
        match read {
            Ok(0) => return Ok(bytes),
            Ok(read) if bytes.len() + read > max_bytes => return Err(BoundedBodyError::TooLarge),
            Ok(read) => bytes.extend_from_slice(chunk.get(..read).unwrap_or_default()),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(BoundedBodyError::Read(error)),
        }
    }
}

/// [`read_bounded_body`], decoded as UTF-8 (`readBoundedText`).
pub fn read_bounded_text(body: &mut ureq::Body, max_bytes: usize) -> Result<String, BoundedBodyError> {
    let bytes = read_bounded_body(body, max_bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// A body of `left` bytes without a declared length, counting what is taken from it.
    struct Counted {
        left: usize,
        taken: Arc<AtomicUsize>,
        fails_at_end: bool,
    }

    impl std::io::Read for Counted {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let read = self.left.min(buf.len());
            if read == 0 && self.fails_at_end {
                return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "peer disconnected"));
            }
            buf[..read].fill(b'x');
            self.left -= read;
            self.taken.fetch_add(read, Ordering::SeqCst);
            Ok(read)
        }
    }

    fn undeclared(left: usize, fails_at_end: bool) -> (ureq::Body, Arc<AtomicUsize>) {
        let taken = Arc::new(AtomicUsize::new(0));
        (ureq::Body::builder().reader(Counted { left, taken: taken.clone(), fails_at_end }), taken)
    }

    #[test]
    fn a_body_at_the_limit_is_whole_and_one_byte_more_is_refused() {
        assert_eq!(read_bounded_body(&mut ureq::Body::builder().data("hello"), 5).unwrap(), b"hello");
        assert_eq!(read_bounded_body(&mut undeclared(40_000, false).0, 40_000).unwrap().len(), 40_000);
        assert!(matches!(read_bounded_body(&mut undeclared(40_001, false).0, 40_000), Err(BoundedBodyError::TooLarge)));
    }

    #[test]
    fn a_declared_length_above_the_limit_is_refused_without_reading() {
        // Five bytes would fit; only the declared hundred is too much.
        let mut body = ureq::Body::builder().limit(100).data("hello");
        assert_eq!(body.content_length(), Some(100));
        assert!(matches!(read_bounded_body(&mut body, 99), Err(BoundedBodyError::TooLarge)));
    }

    #[test]
    fn an_endless_body_is_dropped_soon_after_the_limit() {
        let (mut body, taken) = undeclared(usize::MAX, false);
        assert!(matches!(read_bounded_body(&mut body, 1_000), Err(BoundedBodyError::TooLarge)));
        assert!(taken.load(Ordering::SeqCst) <= 1_000 + CHUNK_BYTES);
    }

    #[test]
    fn a_disconnected_peer_never_yields_the_part_that_arrived() {
        let error = read_bounded_body(&mut undeclared(10, true).0, 1_000).unwrap_err();
        assert!(matches!(&error, BoundedBodyError::Read(_)), "{error}");
    }

    #[test]
    fn a_stop_ends_the_read_before_and_during_the_body() {
        let (mut body, taken) = undeclared(usize::MAX, false);
        assert!(matches!(read_bounded_body_until(&mut body, 1_000, &|| true), Err(BoundedBodyError::Stopped)));
        assert_eq!(taken.load(Ordering::SeqCst), 0);
        let stop_after_first = || taken.load(Ordering::SeqCst) > 0;
        assert!(matches!(
            read_bounded_body_until(&mut body, usize::MAX, &stop_after_first),
            Err(BoundedBodyError::Stopped)
        ));
        assert!(taken.load(Ordering::SeqCst) <= CHUNK_BYTES);
    }

    #[test]
    fn read_bounded_text_decodes_utf8_and_enforces_byte_limit() {
        assert_eq!(read_bounded_text(&mut ureq::Body::builder().data("hello 🌍"), 16).unwrap(), "hello 🌍");
        assert!(matches!(
            read_bounded_text(&mut ureq::Body::builder().data("hello 🌍"), 8),
            Err(BoundedBodyError::TooLarge)
        ));
    }
}
