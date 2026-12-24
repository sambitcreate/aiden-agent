//! Bounded streaming gzip decompression, ETag header validation, and `PeerJsonResponse`
//! helpers for [`crate::transport::PeerTransport`] (PR #1160).

use std::io::Write as _;
use std::time::Duration;

use aiden_json::Value;
use flate2::write::GzDecoder;
use tokio::io::{AsyncBufReadExt, AsyncReadExt};
use tokio_util::sync::CancellationToken;

use crate::transport::BodyReadError;

/// Maximum compressed wire bytes read before rejecting an oversized gzip stream.
/// Allows valid compressed payloads slightly larger than `limit` due to gzip framing while
/// preventing an unbounded compressed stream from exhausting memory or CPU.
const MAX_GZIP_WIRE_OVERHEAD: usize = 64 * 1024;
const GUNZIP_READ_CHUNK_BYTES: usize = 8_192;

/// Structured result for a JSON request, carrying `ETag` and `304 Not Modified` state
/// (`PeerJsonResponse`).
#[derive(Debug, Clone, PartialEq)]
pub enum PeerJsonResponse {
    /// Server answered `304 Not Modified` for a conditional `If-None-Match` request.
    NotModified { etag: Option<String> },
    /// Server answered `200`/`204` with a body (or `Value::Null` on `204`).
    Modified { value: Value, etag: Option<String>, bytes: usize },
}

/// Validates and trims an incoming `ETag` response header (`parseResponseEtag`).
#[must_use]
pub fn parse_response_etag(header: Option<&str>) -> Option<String> {
    let trimmed = header?.trim();
    if trimmed.is_empty() || trimmed.len() > 256 || !trimmed.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        return None;
    }
    Some(trimmed.to_owned())
}

/// Validates an outgoing `If-None-Match` request header value.
pub fn validate_if_none_match(value: &str) -> Result<(), String> {
    if value.is_empty()
        || value.len() > 256
        || value.trim().is_empty()
        || !value.bytes().all(|b| (0x20..=0x7e).contains(&b))
    {
        return Err("Invalid peer operation metadata.".to_owned());
    }
    Ok(())
}

/// Writer sink that hard-caps decompressed bytes so gzip bombs abort immediately on overflow.
struct BoundedSink {
    buf: Vec<u8>,
    limit: usize,
    overflowed: bool,
}

impl BoundedSink {
    fn new(limit: usize) -> Self {
        Self { buf: Vec::new(), limit, overflowed: false }
    }
}

impl std::io::Write for BoundedSink {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.buf.len().saturating_add(data.len()) > self.limit {
            self.overflowed = true;
            return Err(std::io::Error::other("decompressed body too large"));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Reads a bounded HTTP/1.1 gzip-encoded response body, enforcing `limit` on **decompressed**
/// bytes incrementally per chunk so a compressed bomb aborts immediately without buffering.
pub(crate) async fn read_bounded_gzip_body<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
    chunked: bool,
    content_length: Option<usize>,
    limit: usize,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, BodyReadError> {
    tokio::select! {
        () = cancel.cancelled() => Err(BodyReadError::Cancelled),
        () = tokio::time::sleep(timeout) => Err(BodyReadError::Timeout),
        res = read_bounded_gzip_body_inner(reader, chunked, content_length, limit) => res,
    }
}

fn push_compressed_chunk(decoder: &mut GzDecoder<BoundedSink>, data: &[u8]) -> Result<(), BodyReadError> {
    if decoder.write_all(data).is_err() {
        return Err(if decoder.get_ref().overflowed { BodyReadError::TooLarge } else { BodyReadError::Malformed });
    }
    Ok(())
}

async fn read_bounded_gzip_body_inner<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
    chunked: bool,
    content_length: Option<usize>,
    limit: usize,
) -> Result<Vec<u8>, BodyReadError> {
    let wire_limit = limit.saturating_add(MAX_GZIP_WIRE_OVERHEAD);
    let mut decoder = GzDecoder::new(BoundedSink::new(limit));
    let mut wire_read: usize = 0;
    let mut buf = [0u8; GUNZIP_READ_CHUNK_BYTES];

    if chunked {
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line).await.map_err(|_| BodyReadError::Io)?;
            if n == 0 {
                return Err(BodyReadError::Malformed);
            }
            let hex = line.trim().split(';').next().unwrap_or("");
            let mut rem = usize::from_str_radix(hex, 16).map_err(|_| BodyReadError::Malformed)?;
            if rem == 0 {
                let mut trailer = String::new();
                let _ignored = reader.read_line(&mut trailer).await;
                break;
            }
            while rem > 0 {
                let take = rem.min(buf.len());
                reader.read_exact(&mut buf[..take]).await.map_err(|_| BodyReadError::Io)?;
                wire_read = wire_read.saturating_add(take);
                if wire_read > wire_limit {
                    return Err(BodyReadError::TooLarge);
                }
                push_compressed_chunk(&mut decoder, &buf[..take])?;
                rem -= take;
            }
            let mut crlf = [0u8; 2];
            reader.read_exact(&mut crlf).await.map_err(|_| BodyReadError::Io)?;
        }
    } else if let Some(mut rem) = content_length {
        if rem > wire_limit {
            return Err(BodyReadError::TooLarge);
        }
        while rem > 0 {
            let take = rem.min(buf.len());
            reader.read_exact(&mut buf[..take]).await.map_err(|_| BodyReadError::Io)?;
            push_compressed_chunk(&mut decoder, &buf[..take])?;
            rem -= take;
        }
    } else {
        loop {
            let n = reader.read(&mut buf).await.map_err(|_| BodyReadError::Io)?;
            if n == 0 {
                break;
            }
            wire_read = wire_read.saturating_add(n);
            if wire_read > wire_limit {
                return Err(BodyReadError::TooLarge);
            }
            push_compressed_chunk(&mut decoder, &buf[..n])?;
        }
    }

    let sink = decoder.finish().map_err(|_| BodyReadError::Malformed)?;
    if sink.overflowed {
        return Err(BodyReadError::TooLarge);
    }
    Ok(sink.buf)
}
