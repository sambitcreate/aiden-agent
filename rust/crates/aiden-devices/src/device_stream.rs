//! Loopback stream and input primitives for the live simulator viewer
//! (`renderer/lib/device-stream.ts`, `main/services/devices/device-hub-proxy.ts`).
//!
//! The desktop viewer is both the renderer and main in this process, but it still goes through
//! the loopback proxy with a short-lived grant, exactly like the web renderer: the hub origin
//! never leaves main. This module holds the wire pieces: multipart MJPEG framing, JPEG frame
//! decoding, a minimal RFC 6455 client for the input socket, and the per-platform input packets.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use crate::mjpeg_still_frame::{MJPEG_MAX_PART_BYTES, mjpeg_boundary};

/// iOS helper input message tags (`renderer/lib/device-stream.ts` `IOS_MSG_*`).
pub const IOS_MSG_TOUCH: u8 = 0x03;
pub const IOS_MSG_BUTTON: u8 = 0x04;
pub const IOS_MSG_MULTI_TOUCH: u8 = 0x05;
pub const IOS_MSG_KEY: u8 = 0x06;
pub const IOS_MSG_ORIENTATION: u8 = 0x07;
pub const IOS_MSG_HARDWARE_KEYBOARD: u8 = 0x0d;
pub const IOS_TAG_SCREEN_CONFIG: u8 = 0x82;
pub const IOS_TAG_CONTROL_REPLY: u8 = 0x90;

/// The largest single JPEG frame the viewer decodes (a 4K portrait screenshot fits).
pub const MAX_FRAME_DIMENSION: u32 = 4096;
/// The largest frame byte count decoded at once.
pub const MAX_DECODED_FRAME_BYTES: usize = 32 * 1024 * 1024;

/// A decoded RGBA frame ready for `rune::Image`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Decodes one JPEG frame to RGBA, bounded so a hostile hub cannot exhaust memory.
pub fn decode_jpeg_frame(jpeg: &[u8]) -> Result<DecodedFrame, String> {
    if jpeg.is_empty() {
        return Err("empty JPEG frame".to_string());
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_FRAME_DIMENSION);
    limits.max_image_height = Some(MAX_FRAME_DIMENSION);
    limits.max_alloc = Some(MAX_DECODED_FRAME_BYTES as u64);
    let mut decoder = image::ImageReader::with_format(std::io::Cursor::new(jpeg), image::ImageFormat::Jpeg);
    decoder.limits(limits);
    let image = decoder.decode().map_err(|e| format!("JPEG decode failed: {e}"))?;
    let rgba_image = image.to_rgba8();
    let (width, height) = rgba_image.dimensions();
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "JPEG dimensions overflow".to_string())?;
    if expected > MAX_DECODED_FRAME_BYTES {
        return Err("JPEG frame is too large".to_string());
    }
    Ok(DecodedFrame { width, height, rgba: rgba_image.into_raw() })
}

/// Splits a `multipart/x-mixed-replace` MJPEG response into complete JPEG frames.
#[derive(Debug)]
pub struct MjpegFrameParser {
    boundary: Vec<u8>,
    buffer: Vec<u8>,
    started: bool,
    max_part_bytes: usize,
}

impl MjpegFrameParser {
    /// A parser for the response's Content-Type (the boundary defaults to `frame`).
    pub fn new(content_type: Option<&str>) -> Self {
        let boundary = mjpeg_boundary(content_type).unwrap_or_else(|| "frame".to_string());
        Self {
            boundary: format!("--{boundary}").into_bytes(),
            buffer: Vec::new(),
            started: false,
            max_part_bytes: MJPEG_MAX_PART_BYTES,
        }
    }

    /// Feeds response bytes and returns every complete JPEG part they finish, in order.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        self.buffer.extend_from_slice(chunk);
        let mut frames = Vec::new();
        loop {
            if !self.started {
                let Some(pos) = find_subslice(&self.buffer, &self.boundary) else {
                    // Keep only enough tail to match a boundary split across chunks.
                    let keep = self.boundary.len().saturating_sub(1).min(self.buffer.len());
                    let drop = self.buffer.len() - keep;
                    self.buffer.drain(..drop);
                    break;
                };
                self.buffer.drain(..pos + self.boundary.len());
                self.started = true;
            }
            // Part headers end with a blank line.
            let Some(header_end) = find_subslice(&self.buffer, b"\r\n\r\n") else {
                if self.buffer.len() > 16 * 1024 {
                    self.started = false;
                    self.buffer.clear();
                }
                break;
            };
            let headers = String::from_utf8_lossy(&self.buffer[..header_end]).to_string();
            let body_start = header_end + 4;
            let content_length = headers.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim().eq_ignore_ascii_case("content-length").then(|| value.trim().parse::<usize>().ok())?
            });
            if let Some(length) = content_length {
                if length > self.max_part_bytes {
                    self.started = false;
                    self.buffer.clear();
                    break;
                }
                if self.buffer.len() < body_start + length {
                    break;
                }
                frames.push(self.buffer[body_start..body_start + length].to_vec());
                // Consume the frame and its trailing CRLF, then wait for the next boundary.
                self.buffer.drain(..(body_start + length).min(self.buffer.len()));
                if self.buffer.starts_with(b"\r\n") {
                    self.buffer.drain(..2);
                }
                // Require a boundary before the next part's headers.
                let Some(pos) = find_subslice(&self.buffer, &self.boundary) else { break };
                self.buffer.drain(..pos + self.boundary.len());
                if self.buffer.len() > self.max_part_bytes + 64 * 1024 {
                    self.buffer.clear();
                    self.started = false;
                }
            } else {
                // Without Content-Length the next boundary ends the part.
                let Some(pos) = find_subslice(&self.buffer[body_start..], &self.boundary) else {
                    if self.buffer.len() > self.max_part_bytes {
                        self.started = false;
                        self.buffer.clear();
                    }
                    break;
                };
                let mut end = body_start + pos;
                if end >= 2 && &self.buffer[end - 2..end] == b"\r\n" {
                    end -= 2;
                }
                frames.push(self.buffer[body_start..end].to_vec());
                self.buffer.drain(..body_start + pos + self.boundary.len());
                if self.buffer.len() > self.max_part_bytes {
                    self.buffer.clear();
                    self.started = false;
                }
            }
        }
        frames
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// `deviceHubUrl`: a proxied hub URL with the grant token and host in the query.
pub fn device_hub_url(grant_origin: &str, token: &str, host_id: &str, path: &str, websocket: bool) -> String {
    let scheme = if websocket { "ws://" } else { "http://" };
    let rest = grant_origin
        .strip_prefix("http://")
        .or_else(|| grant_origin.strip_prefix("ws://"))
        .or_else(|| grant_origin.strip_prefix("https://"))
        .unwrap_or(grant_origin);
    let path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
    let separator = if path.contains('?') { '&' } else { '?' };
    let mut encoded_host = String::new();
    for byte in host_id.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded_host.push(char::from(byte));
        } else {
            encoded_host.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("{scheme}{rest}{path}{separator}t={token}&host={encoded_host}")
}

/// A tiny HTTP/1.1 GET response reader for the loopback proxy stream endpoint.
pub struct StreamHttpConnection {
    stream: TcpStream,
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    leftover: Vec<u8>,
    chunked: bool,
    remaining_chunk: usize,
    /// The CRLF after a chunk's payload has not been consumed yet.
    chunk_tail: bool,
    finished: bool,
}

/// How long one body read waits before it reports that nothing arrived, so a worker on a still
/// screen notices its stop flag.
const STREAM_IDLE_POLL: Duration = Duration::from_millis(250);
/// The longest chunk header line accepted.
const MAX_CHUNK_LINE_BYTES: usize = 1024;

enum Fill {
    Data,
    Idle,
    Closed,
}

fn is_idle(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted
    )
}

impl StreamHttpConnection {
    /// Connects to `url` (`http://127.0.0.1:port/...`), sends a GET with `Connection: close`, and
    /// reads the response head. The loopback proxy strips any Origin; this client sends none.
    pub fn open(url: &str, connect_timeout: Duration) -> Result<Self, String> {
        let rest = url.strip_prefix("http://").ok_or_else(|| "stream URL must be http".to_string())?;
        let (authority, path) = match rest.find('/') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, "/"),
        };
        let address = authority.parse::<std::net::SocketAddr>().or_else(|_| {
            authority
                .to_socket_addrs()
                .ok()
                .and_then(|mut addrs| addrs.next())
                .ok_or_else(|| "invalid stream URL host".to_string())
        })?;
        let mut stream = TcpStream::connect_timeout(&address, connect_timeout).map_err(|e| e.to_string())?;
        let _ignored = stream.set_write_timeout(Some(connect_timeout));
        let request = format!("GET {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).map_err(|e| e.to_string())?;
        let _ignored = stream.flush();
        let _ignored = stream.set_read_timeout(Some(connect_timeout));
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let split = loop {
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            if raw.len() > 64 * 1024 {
                return Err("stream response head is too large".to_string());
            }
            let read = stream.read(&mut buf).map_err(|e| e.to_string())?;
            if read == 0 {
                return Err("stream closed before its response head".to_string());
            }
            raw.extend_from_slice(&buf[..read]);
        };
        let head = String::from_utf8_lossy(&raw[..split]).to_string();
        let mut lines = head.lines();
        let status_line = lines.next().unwrap_or_default();
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .ok_or_else(|| "invalid stream response".to_string())?;
        let mut headers = BTreeMap::new();
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
            }
        }
        let chunked = headers.get("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
        let leftover = raw[split + 4..].to_vec();
        let _ignored = stream.set_read_timeout(Some(STREAM_IDLE_POLL));
        Ok(Self { stream, status, headers, leftover, chunked, remaining_chunk: 0, chunk_tail: false, finished: false })
    }

    /// Content-Type of the response, when sent.
    pub fn content_type(&self) -> Option<&str> {
        self.headers.get("content-type").map(String::as_str)
    }

    /// Reads the next decoded body bytes; chunked transfer encoding is decoded as it arrives.
    /// `Ok(Some(0))` when nothing arrived yet: a still screen sends no frames and stays connected.
    /// `Ok(None)` on a clean end; `Err` on a broken or cut-off stream.
    pub fn read_body(&mut self, buf: &mut [u8]) -> Result<Option<usize>, String> {
        if buf.is_empty() {
            return Ok(Some(0));
        }
        while !self.finished {
            if !self.chunked {
                if self.leftover.is_empty() {
                    match self.stream.read(buf) {
                        Ok(0) => self.finished = true,
                        Ok(read) => return Ok(Some(read)),
                        Err(error) if is_idle(&error) => return Ok(Some(0)),
                        Err(error) => return Err(error.to_string()),
                    }
                    continue;
                }
                return Ok(Some(self.take_leftover(buf, usize::MAX)));
            }
            // Use what already arrived before waiting for more.
            if self.chunk_tail && self.leftover.len() >= 2 {
                if !self.leftover.starts_with(b"\r\n") {
                    return Err("invalid chunk ending".to_string());
                }
                self.leftover.drain(..2);
                self.chunk_tail = false;
            }
            if !self.chunk_tail && self.remaining_chunk == 0 {
                if let Some(line_end) = find_subslice(&self.leftover, b"\r\n") {
                    let line = String::from_utf8_lossy(&self.leftover[..line_end]).to_string();
                    self.leftover.drain(..line_end + 2);
                    let size = line.split(';').next().unwrap_or_default().trim();
                    self.remaining_chunk =
                        usize::from_str_radix(size, 16).map_err(|_| "invalid chunk header".to_string())?;
                    self.finished = self.remaining_chunk == 0;
                    continue;
                }
                if self.leftover.len() > MAX_CHUNK_LINE_BYTES {
                    return Err("chunk header is too long".to_string());
                }
            } else if !self.chunk_tail && !self.leftover.is_empty() {
                let take = self.take_leftover(buf, self.remaining_chunk);
                self.remaining_chunk -= take;
                self.chunk_tail = self.remaining_chunk == 0;
                return Ok(Some(take));
            }
            match self.fill_leftover()? {
                Fill::Data => {}
                Fill::Idle => return Ok(Some(0)),
                Fill::Closed => return Err("the stream ended early".to_string()),
            }
        }
        Ok(None)
    }

    fn take_leftover(&mut self, buf: &mut [u8], limit: usize) -> usize {
        let take = buf.len().min(self.leftover.len()).min(limit);
        buf[..take].copy_from_slice(&self.leftover[..take]);
        self.leftover.drain(..take);
        take
    }

    fn fill_leftover(&mut self) -> Result<Fill, String> {
        let mut tmp = [0u8; 4096];
        match self.stream.read(&mut tmp) {
            Ok(0) => Ok(Fill::Closed),
            Ok(read) => {
                self.leftover.extend_from_slice(&tmp[..read]);
                Ok(Fill::Data)
            }
            Err(error) if is_idle(&error) => Ok(Fill::Idle),
            Err(error) => Err(error.to_string()),
        }
    }

    /// Closes the connection immediately (used to abort the still-frame prime request).
    pub fn close(self) {
        let _ignored = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

/// The largest message accepted from the hub's input socket, whole or in fragments.
const MAX_WS_MESSAGE_BYTES: usize = 8 * 1024 * 1024;

/// One WebSocket message from the hub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsMessage {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close { code: u16, reason: String },
}

/// A blocking RFC 6455 client for the loopback proxy's input socket (text/binary frames out,
/// server frames in). Client frames are masked as RFC 6455 requires.
pub struct WsClient {
    stream: TcpStream,
    read_buffer: Vec<u8>,
    message_buffer: Vec<u8>,
    fragment_opcode: Option<u8>,
}

impl WsClient {
    /// Opens a WebSocket to `ws_url`, sends the upgrade with `Origin` absent (loopback client),
    /// and validates the 101 reply.
    pub fn connect(ws_url: &str, timeout: Duration) -> Result<Self, String> {
        let rest = ws_url
            .strip_prefix("ws://")
            .or_else(|| ws_url.strip_prefix("http://"))
            .ok_or_else(|| "input socket URL must be ws".to_string())?;
        let (authority, path) = match rest.find('/') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, "/"),
        };
        let address = authority.parse::<std::net::SocketAddr>().or_else(|_| {
            authority
                .to_socket_addrs()
                .ok()
                .and_then(|mut addrs| addrs.next())
                .ok_or_else(|| "invalid input socket host".to_string())
        })?;
        let mut stream = TcpStream::connect_timeout(&address, timeout).map_err(|e| e.to_string())?;
        let _ignored = stream.set_read_timeout(Some(timeout));
        let _ignored = stream.set_write_timeout(Some(timeout));
        // 16 random bytes; the hub hashes this value into Sec-WebSocket-Accept.
        let key = STANDARD.encode(uuid::Uuid::new_v4().as_bytes());
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {authority}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).map_err(|e| e.to_string())?;
        let _ignored = stream.flush();
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let split = loop {
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            if raw.len() > 32 * 1024 {
                return Err("input socket response head is too large".to_string());
            }
            let read = stream.read(&mut buf).map_err(|e| e.to_string())?;
            if read == 0 {
                return Err("input socket refused the upgrade".to_string());
            }
            raw.extend_from_slice(&buf[..read]);
        };
        let head = String::from_utf8_lossy(&raw[..split]).to_string();
        let status = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .unwrap_or(0);
        if status != 101 {
            return Err(format!("input socket upgrade refused ({status})"));
        }
        let leftover = raw[split + 4..].to_vec();
        let _ignored = stream.set_read_timeout(None);
        Ok(Self { stream, read_buffer: leftover, message_buffer: Vec::new(), fragment_opcode: None })
    }

    /// Sends one masked binary frame.
    pub fn send_binary(&mut self, payload: &[u8]) -> Result<(), String> {
        self.send_frame(0x2, payload)
    }

    /// Sends one masked text frame.
    pub fn send_text(&mut self, payload: &str) -> Result<(), String> {
        self.send_frame(0x1, payload.as_bytes())
    }

    /// Sends a masked close frame.
    pub fn send_close(&mut self) -> Result<(), String> {
        self.send_frame(0x8, &[])
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let mut header = Vec::with_capacity(14);
        header.push(0x80 | opcode);
        if payload.len() < 126 {
            header.push(0x80 | payload.len() as u8);
        } else if payload.len() <= u16::MAX as usize {
            header.push(0x80 | 126);
            header.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            header.push(0x80 | 127);
            header.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        let mask_bytes = *uuid::Uuid::new_v4().as_bytes();
        let mask = [mask_bytes[0], mask_bytes[1], mask_bytes[2], mask_bytes[3]];
        header.extend_from_slice(&mask);
        let mut masked = Vec::with_capacity(payload.len());
        for (index, byte) in payload.iter().enumerate() {
            masked.push(byte ^ mask[index % 4]);
        }
        self.stream.write_all(&header).map_err(|e| e.to_string())?;
        self.stream.write_all(&masked).map_err(|e| e.to_string())?;
        let _ignored = self.stream.flush();
        Ok(())
    }

    /// Reads the next message. `Ok(None)` when `timeout` expires without a complete frame;
    /// `Err` on a closed or broken socket.
    pub fn read_message(&mut self, timeout: Duration) -> Result<Option<WsMessage>, String> {
        let _ignored = self.stream.set_read_timeout(Some(timeout));
        loop {
            match self.parse_buffered()? {
                ParseOutcome::Message(message) => return Ok(Some(message)),
                // A fragment was taken in; the rest may be buffered already.
                ParseOutcome::Fragment => {}
                ParseOutcome::Incomplete => {
                    let mut buf = [0u8; 4096];
                    match self.stream.read(&mut buf) {
                        Ok(0) => return Err("input socket closed".to_string()),
                        Ok(n) => self.read_buffer.extend_from_slice(&buf[..n]),
                        Err(error) if is_idle(&error) => return Ok(None),
                        Err(error) => return Err(error.to_string()),
                    }
                }
            }
        }
    }

    fn parse_buffered(&mut self) -> Result<ParseOutcome, String> {
        if self.read_buffer.len() < 2 {
            return Ok(ParseOutcome::Incomplete);
        }
        let first = self.read_buffer[0];
        let second = self.read_buffer[1];
        let fin = (first & 0x80) != 0;
        let opcode = first & 0x0f;
        let masked = (second & 0x80) != 0;
        if first & 0x70 != 0 {
            return Err("unexpected reserved websocket bits".to_string());
        }
        if opcode >= 0x8 && (!fin || second & 0x7f > 125) {
            return Err("invalid websocket control frame".to_string());
        }
        let mut length = (second & 0x7f) as usize;
        let mut offset = 2usize;
        if length == 126 {
            if self.read_buffer.len() < 4 {
                return Ok(ParseOutcome::Incomplete);
            }
            length = u16::from_be_bytes([self.read_buffer[2], self.read_buffer[3]]) as usize;
            offset = 4;
        } else if length == 127 {
            if self.read_buffer.len() < 10 {
                return Ok(ParseOutcome::Incomplete);
            }
            let mut bytes = [0u8; 8];
            bytes.copy_from_slice(&self.read_buffer[2..10]);
            let long = u64::from_be_bytes(bytes);
            length = usize::try_from(long).map_err(|_| "frame too long".to_string())?;
            offset = 10;
        }
        if length > MAX_WS_MESSAGE_BYTES {
            return Err("input socket frame is too large".to_string());
        }
        let mask_offset = offset;
        if masked {
            offset += 4;
        }
        if self.read_buffer.len() < offset + length {
            return Ok(ParseOutcome::Incomplete);
        }
        let mut payload = self.read_buffer[offset..offset + length].to_vec();
        if masked {
            let mask = [
                self.read_buffer[mask_offset],
                self.read_buffer[mask_offset + 1],
                self.read_buffer[mask_offset + 2],
                self.read_buffer[mask_offset + 3],
            ];
            for (index, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
        }
        self.read_buffer.drain(..offset + length);
        match opcode {
            0x0 => {
                let Some(fragment_opcode) = self.fragment_opcode else {
                    return Err("unexpected continuation frame".to_string());
                };
                if self.message_buffer.len() + payload.len() > MAX_WS_MESSAGE_BYTES {
                    return Err("input socket message is too large".to_string());
                }
                self.message_buffer.extend_from_slice(&payload);
                if fin {
                    self.fragment_opcode = None;
                    let full = std::mem::take(&mut self.message_buffer);
                    return match fragment_opcode {
                        0x1 => Ok(ParseOutcome::Message(WsMessage::Text(String::from_utf8_lossy(&full).to_string()))),
                        _ => Ok(ParseOutcome::Message(WsMessage::Binary(full))),
                    };
                }
                Ok(ParseOutcome::Fragment)
            }
            0x1 | 0x2 => {
                if self.fragment_opcode.is_some() {
                    return Err("a new message started inside a fragmented one".to_string());
                }
                if !fin {
                    self.fragment_opcode = Some(opcode);
                    self.message_buffer = payload;
                    return Ok(ParseOutcome::Fragment);
                }
                if opcode == 0x1 {
                    Ok(ParseOutcome::Message(WsMessage::Text(String::from_utf8_lossy(&payload).to_string())))
                } else {
                    Ok(ParseOutcome::Message(WsMessage::Binary(payload)))
                }
            }
            0x8 => {
                let code = if payload.len() >= 2 { u16::from_be_bytes([payload[0], payload[1]]) } else { 1005 };
                let reason =
                    if payload.len() > 2 { String::from_utf8_lossy(&payload[2..]).to_string() } else { String::new() };
                Ok(ParseOutcome::Message(WsMessage::Close { code, reason }))
            }
            0x9 => Ok(ParseOutcome::Message(WsMessage::Ping(payload))),
            0xa => Ok(ParseOutcome::Message(WsMessage::Pong(payload))),
            _ => Err("unsupported websocket opcode".to_string()),
        }
    }

    /// Sends a masked pong (server pings carry the payload to echo).
    pub fn send_pong(&mut self, payload: &[u8]) -> Result<(), String> {
        self.send_frame(0xa, payload)
    }

    /// Closes the socket.
    pub fn close(self) {
        let _ignored = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

enum ParseOutcome {
    Message(WsMessage),
    /// One frame of an unfinished message was consumed.
    Fragment,
    Incomplete,
}

/// `taggedJson(tag, payload)`: one tag byte followed by the UTF-8 JSON payload.
pub fn tagged_json(tag: u8, payload: &Value) -> Vec<u8> {
    let json = serde_json::to_string(payload).unwrap_or_else(|_| "null".to_string());
    let mut out = Vec::with_capacity(1 + json.len());
    out.push(tag);
    out.extend_from_slice(json.as_bytes());
    out
}

/// iOS helper `{ type: begin|move|end, x, y }` touch packet.
pub fn ios_touch_packet(phase: &str, x: f64, y: f64) -> Vec<u8> {
    tagged_json(IOS_MSG_TOUCH, &json!({ "type": phase, "x": x, "y": y }))
}

/// iOS helper two-contact packet `{ type, x1, y1, x2, y2 }`.
pub fn ios_multi_touch_packet(phase: &str, first: (f64, f64), second: (f64, f64)) -> Vec<u8> {
    tagged_json(
        IOS_MSG_MULTI_TOUCH,
        &json!({ "type": phase, "x1": first.0, "y1": first.1, "x2": second.0, "y2": second.1 }),
    )
}

/// iOS helper button packet (`home`, `lock`, `appSwitcher` mapped to `app_switcher`).
pub fn ios_button_packet(button: &str) -> Vec<u8> {
    let button = if button == "appSwitcher" { "app_switcher" } else { button };
    tagged_json(IOS_MSG_BUTTON, &json!({ "button": button }))
}

/// iOS hardware keyboard mode packet.
pub fn ios_hardware_keyboard_packet(enabled: bool) -> Vec<u8> {
    tagged_json(IOS_MSG_HARDWARE_KEYBOARD, &json!({ "enabled": enabled }))
}

/// iOS orientation packet.
pub fn ios_orientation_packet(orientation: &str) -> Vec<u8> {
    tagged_json(IOS_MSG_ORIENTATION, &json!({ "orientation": orientation }))
}

/// iOS key packet (`usage` is the HID usage code).
pub fn ios_key_packet(phase: &str, usage: u32) -> Vec<u8> {
    tagged_json(IOS_MSG_KEY, &json!({ "type": phase, "usage": usage }))
}

/// Android serve-emu gesture packet for a touch phase, as JSON text.
pub fn android_touch_message(phase: &str, x: f64, y: f64) -> String {
    let action = match phase {
        "begin" => "down",
        "move" => "move",
        _ => "up",
    };
    json!({ "type": "touch", "action": action, "x": x, "y": y }).to_string()
}

/// Parses the helper's `0x82` screen config frame (width, height, orientation).
pub fn parse_ios_screen_config(bytes: &[u8]) -> Option<(u32, u32, String)> {
    if bytes.first() != Some(&IOS_TAG_SCREEN_CONFIG) || bytes.len() < 2 {
        return None;
    }
    let value: Value = serde_json::from_slice(&bytes[1..]).ok()?;
    let width = u32::try_from(value.get("width")?.as_u64()?).ok()?;
    let height = u32::try_from(value.get("height")?.as_u64()?).ok()?;
    let orientation = value.get("orientation")?.as_str()?.to_string();
    if !["portrait", "landscape_left", "portrait_upside_down", "landscape_right"].contains(&orientation.as_str()) {
        return None;
    }
    (width > 0 && height > 0).then_some((width, height, orientation))
}

/// `deviceDisplayRotation`: the clockwise quarter turns that show a raw portrait framebuffer the
/// way its rotated simulator is held. A framebuffer already wider than tall is never turned.
pub fn ios_display_rotation(config: &(u32, u32, String)) -> i32 {
    let (width, height, orientation) = config;
    if width > height {
        return 0;
    }
    match orientation.as_str() {
        "landscape_left" => 90,
        "landscape_right" => 270,
        "portrait_upside_down" => 180,
        _ => 0,
    }
}

/// `rawPoint`: a touch on the turned picture, in the raw portrait framebuffer's space.
pub fn ios_raw_point(point: (f64, f64), rotation: i32) -> (f64, f64) {
    crate::client::remap_touch_to_raw_portrait(point.0, point.1, -rotation)
}

impl DecodedFrame {
    /// This frame turned clockwise by `degrees` (a multiple of 90).
    pub fn rotated(self, degrees: i32) -> Self {
        let Some(raw) = image::RgbaImage::from_raw(self.width, self.height, self.rgba) else {
            return Self { width: 0, height: 0, rgba: Vec::new() };
        };
        let turned = match degrees.rem_euclid(360) {
            90 => image::imageops::rotate90(&raw),
            180 => image::imageops::rotate180(&raw),
            270 => image::imageops::rotate270(&raw),
            _ => raw,
        };
        let (width, height) = turned.dimensions();
        Self { width, height, rgba: turned.into_raw() }
    }
}

/// Whether a WebSocket close code means the grant was refused (stop instead of retrying).
pub fn close_code_refuses_grant(code: u16) -> bool {
    code == 1008 || code == 4401
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mjpeg_parser_handles_split_boundaries_and_content_length() {
        let jpeg = b"\xff\xd8\xff\xd9";
        let mut parser = MjpegFrameParser::new(Some("multipart/x-mixed-replace; boundary=frame"));
        let chunk = b"--frame\r\nContent-Type: image/jpeg\r\nContent-Length: 4\r\n\r\n\xff\xd8\xff\xd9\r\n--frame\r\n";
        let mut frames = Vec::new();
        for piece in chunk.chunks(3) {
            frames.extend(parser.push(piece));
        }
        assert_eq!(frames, vec![jpeg.to_vec()]);
    }

    #[test]
    fn device_hub_url_carries_grant_and_host() {
        let url =
            device_hub_url("http://127.0.0.1:53000", "tok", "local", "/vendor/serve-sim/helper/ws?device=ABC", true);
        assert_eq!(url, "ws://127.0.0.1:53000/vendor/serve-sim/helper/ws?device=ABC&t=tok&host=local");
    }

    #[test]
    fn ios_touch_packet_is_tagged_json() {
        let packet = ios_touch_packet("begin", 0.25, 0.5);
        assert_eq!(packet[0], IOS_MSG_TOUCH);
        let value: Value = serde_json::from_slice(&packet[1..]).unwrap_or(Value::Null);
        assert_eq!(value["type"], "begin");
        assert_eq!(value["x"], 0.25);
    }

    #[test]
    fn screen_config_frame_parses_the_helper_reply() {
        let mut frame = vec![IOS_TAG_SCREEN_CONFIG];
        frame.extend_from_slice(br#"{"width":460,"height":1000,"orientation":"portrait"}"#);
        assert_eq!(parse_ios_screen_config(&frame), Some((460, 1000, "portrait".to_string())));
    }

    /// A loopback peer that answers the request head with `reply` and, unless `hold`, hangs up.
    fn serve_once(reply: Vec<u8>, hold: bool) -> (String, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("address");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|n| n == 1) {
                head.push(byte[0]);
            }
            stream.write_all(&reply).expect("reply");
            if hold {
                // Until the client goes away.
                let _ignored = stream.read(&mut byte);
            }
        });
        (address.to_string(), server)
    }

    fn open_stream(body: &[u8], hold: bool) -> (StreamHttpConnection, std::thread::JoinHandle<()>) {
        let mut reply = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        reply.extend_from_slice(body);
        let (address, server) = serve_once(reply, hold);
        (StreamHttpConnection::open(&format!("http://{address}/"), Duration::from_secs(5)).expect("open"), server)
    }

    fn read_all(conn: &mut StreamHttpConnection) -> Result<Vec<u8>, String> {
        let (mut out, mut buf) = (Vec::new(), [0u8; 64]);
        while let Some(n) = conn.read_body(&mut buf)? {
            out.extend_from_slice(&buf[..n]);
        }
        Ok(out)
    }

    #[test]
    fn chunks_that_arrived_with_the_head_are_read_after_the_peer_hangs_up() {
        let (mut conn, server) = open_stream(b"4\r\nhub-\r\n2\r\nok\r\n0\r\n\r\n", false);
        server.join().expect("server");
        assert_eq!(read_all(&mut conn), Ok(b"hub-ok".to_vec()));
    }

    #[test]
    fn a_still_screen_keeps_its_stream_and_a_cut_off_chunk_is_an_error() {
        let (mut conn, server) = open_stream(b"2\r\nok\r\n", true);
        let mut buf = [0u8; 64];
        let mut received = Vec::new();
        while received.len() < 2 {
            let n = conn.read_body(&mut buf).expect("open").expect("live");
            received.extend_from_slice(&buf[..n]);
        }
        assert_eq!(conn.read_body(&mut buf), Ok(Some(0)), "nothing arrived, still connected");
        conn.close();
        server.join().expect("server");

        let (mut cut, server) = open_stream(b"9\r\nhalf", false);
        assert!(read_all(&mut cut).is_err());
        server.join().expect("server");
    }

    fn ws_client(frames: &[u8]) -> (WsClient, std::thread::JoinHandle<()>) {
        let mut reply = b"HTTP/1.1 101 Switching Protocols\r\n\r\n".to_vec();
        reply.extend_from_slice(frames);
        let (address, server) = serve_once(reply, true);
        (WsClient::connect(&format!("ws://{address}/"), Duration::from_secs(5)).expect("connect"), server)
    }

    #[test]
    fn a_fragmented_message_is_joined_around_a_ping_without_waiting_for_the_socket() {
        let (mut client, server) = ws_client(&[0x02, 1, b'a', 0x89, 0, 0x80, 1, b'b']);
        let wait = Duration::from_secs(5);
        assert_eq!(client.read_message(wait), Ok(Some(WsMessage::Ping(Vec::new()))));
        assert_eq!(client.read_message(wait), Ok(Some(WsMessage::Binary(b"ab".to_vec()))));
        client.close();
        server.join().expect("server");
    }

    #[test]
    fn malformed_and_endless_websocket_frames_are_refused() {
        let long_fragment = |first: u8| {
            let mut frame = vec![first, 127];
            frame.extend_from_slice(&(5u64 * 1024 * 1024).to_be_bytes());
            frame.resize(frame.len() + 5 * 1024 * 1024, 0);
            frame
        };
        let endless = [long_fragment(0x02), long_fragment(0x00)].concat();
        let refused: [&[u8]; 5] =
            [&[0x02, 1, b'a', 0x82, 1, b'b'], &[0x80, 1, b'a'], &[0xc2, 1, b'a'], &[0x09, 0], &endless];
        for frames in refused {
            let (mut client, server) = ws_client(frames);
            assert!(client.read_message(Duration::from_secs(5)).is_err(), "{:?}", &frames[..2]);
            client.close();
            let _ignored = server.join();
        }
    }

    #[test]
    fn a_rotated_simulator_is_drawn_turned_and_its_touches_return_to_the_raw_frame() {
        // Raw portrait 1x2: red above blue.
        let raw = DecodedFrame { width: 1, height: 2, rgba: vec![255, 0, 0, 255, 0, 0, 255, 255] };
        let left = (460, 1000, "landscape_left".to_string());
        let turned = raw.rotated(ios_display_rotation(&left));
        assert_eq!((turned.width, turned.height), (2, 1));
        // Turned clockwise, the raw top (red) is on the right.
        assert_eq!(turned.rgba, vec![0, 0, 255, 255, 255, 0, 0, 255]);
        let (x, y) = ios_raw_point((1.0, 0.25), ios_display_rotation(&left));
        assert_eq!((x, y), (0.25, 0.0), "TS landscape_left: {{ x: y, y: 1 - x }}");
        let right = (460, 1000, "landscape_right".to_string());
        assert_eq!(ios_raw_point((1.0, 0.25), ios_display_rotation(&right)), (0.75, 1.0));
        assert_eq!(ios_display_rotation(&(1000, 460, "landscape_left".to_string())), 0);
    }

    #[test]
    fn a_screen_config_with_an_unknown_turn_or_an_oversized_side_is_ignored() {
        let frame = |json: &str| [&[IOS_TAG_SCREEN_CONFIG], json.as_bytes()].concat();
        assert_eq!(parse_ios_screen_config(&frame(r#"{"width":1,"height":2,"orientation":"sideways"}"#)), None);
        assert_eq!(
            parse_ios_screen_config(&frame(r#"{"width":4294967297,"height":2,"orientation":"portrait"}"#)),
            None
        );
    }
}
