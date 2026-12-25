//! What the app and the PTY helper say to each other over the helper's Unix socket.
//!
//! The framing and operations are those of `opencode-pty` protocol 9, which the Electron app uses
//! (`main/services/opencode-pty-daemon.ts`). Aiden's helper is a separate program, so it also
//! names itself and its [`REVISION`]; the app attaches only when all three match. A frame is a
//! big-endian `u32` length and that many bytes: JSON, or shell output behind a zero byte.

use std::collections::BTreeMap;
use std::io::{self, ErrorKind, Read, Write};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

/// `OPENCODE_PTY_PROTOCOL_VERSION`.
pub const PROTOCOL_VERSION: u32 = 9;
/// Tells Aiden's helper from any other program that speaks protocol 9.
pub const IMPLEMENTATION: &str = "aiden-pty";
/// Raised when a change would make an older helper and a newer app misunderstand each other. It is
/// not the app's version: an update must be able to adopt the helper the last version started.
pub const REVISION: u32 = 1;
/// `MAX_FRAME_BYTES`.
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// `OPENCODE_PTY_HANDOFF_TTL_MS`: how long shells wait for a restarted app.
pub const HANDOFF_TTL_MS: u64 = 120_000;
/// The refusal the app reads as a stale registration.
pub const AUTHENTICATION_FAILED: &str = "authentication failed";
/// First byte of an output frame. JSON never starts with it.
const OUTPUT_FRAME: u8 = 0;
const OUTPUT_HEADER_BYTES: usize = 17;

/// Everything sent to the helper carries its token.
#[derive(Debug, Serialize, Deserialize)]
pub struct Envelope {
    pub token: String,
    pub request: Request,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Types into the shell and sizes it. There is at most one.
    Controller,
    Observer,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Ping,
    /// Keeps the helper alive for as long as this connection is open.
    Own {
        instance_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ticket: Option<String>,
    },
    CreatePty(CreatePty),
    List {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
    },
    Get {
        id: u64,
    },
    Input {
        id: u64,
        attachment_id: String,
        cols: u16,
        rows: u16,
        data_base64: String,
    },
    Resize {
        id: u64,
        attachment_id: Option<String>,
        cols: u16,
        rows: u16,
    },
    Snapshot {
        id: u64,
    },
    Subscribe {
        id: u64,
        offset: u64,
        attachment_id: String,
        role: Role,
        #[serde(default)]
        takeover: bool,
        /// Only Aiden's helper has this: the answer also has the screen as it is after the replay,
        /// taken in the same moment.
        #[serde(default)]
        checkpoint: bool,
    },
    Terminate {
        id: u64,
    },
    PrepareHandoff,
    Shutdown,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreatePty {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: BTreeMap<String, String>,
    /// The workspace the shell belongs to.
    pub group_id: String,
    pub title: String,
    pub cols: u16,
    pub rows: u16,
    /// Saved history shown above the shell. Only Aiden's helper has this: it puts the history in
    /// the checkpoint, so a restarted app does not have to join the two.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed_base64: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Pong {
        instance_id: String,
        pid: u32,
        protocol: u32,
        #[serde(default)]
        implementation: String,
        #[serde(default)]
        revision: u32,
    },
    Owned,
    Created {
        process: ProcessInfo,
    },
    Processes {
        processes: Vec<ProcessInfo>,
    },
    Process {
        process: ProcessInfo,
    },
    Snapshot {
        process: ProcessInfo,
        text: String,
        checkpoint_base64: String,
        cursor_x: u16,
        cursor_y: u16,
    },
    Attached {
        process: ProcessInfo,
        role: Role,
        generation: u64,
        requested_offset: u64,
        available_offset: u64,
        end_offset: u64,
        truncated: bool,
        replay_base64: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkpoint_base64: Option<String>,
    },
    Handoff {
        ticket: String,
        /// Milliseconds since the Unix epoch.
        expires_at: i64,
    },
    Ok,
    Error {
        message: String,
    },
}

/// `DaemonProcessInfo`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub id: u64,
    pub mode: String,
    pub pid: Option<u32>,
    pub command: Vec<String>,
    pub cwd: String,
    pub group_id: String,
    pub lifecycle: Lifecycle,
    /// Offset of the oldest output still kept.
    pub output_head: u64,
    /// Offset just past the newest output.
    pub output_tail: u64,
    pub started_at: i64,
    #[serde(default)]
    pub exited_at: Option<i64>,
    #[serde(default)]
    pub pty: Option<PtyDetails>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Lifecycle {
    Running,
    Exited {
        exit_code: Option<i32>,
        #[serde(default)]
        signal: Option<String>,
    },
    Failed {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyDetails {
    pub title: String,
    pub user_title: Option<String>,
    pub foreground_process: Option<String>,
    pub cols: u16,
    pub rows: u16,
}

/// What follows `attached` on a subscription.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEvent {
    /// Someone else sized the shell.
    Resized {
        cols: u16,
        rows: u16,
        generation: u64,
        checkpoint_base64: String,
    },
    ControllerChanged {
        attachment_id: Option<String>,
        generation: u64,
    },
    Exited {
        exit_code: Option<i32>,
        signal: Option<String>,
        final_offset: u64,
    },
}

/// One frame of a subscription.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamFrame {
    Output { start: u64, end: u64, data: Vec<u8> },
    Event(StreamEvent),
}

/// `<root>/<name>/service.json`: how the app finds a helper.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    pub instance_id: String,
    pub pid: u32,
    pub protocol: u32,
    pub socket: String,
    pub token: String,
    pub features: Vec<String>,
    #[serde(default)]
    pub implementation: String,
    #[serde(default)]
    pub revision: u32,
}

/// Why a helper with this identity must not be used, if it must not.
pub fn incompatibility(protocol: u32, implementation: &str, revision: u32) -> Option<String> {
    if implementation != IMPLEMENTATION {
        return Some(format!("The terminal helper is not Aiden's (it calls itself {implementation:?})."));
    }
    if protocol != PROTOCOL_VERSION || revision != REVISION {
        return Some(format!(
            "The terminal helper speaks protocol {protocol} revision {revision}, not {PROTOCOL_VERSION} revision {REVISION}."
        ));
    }
    None
}

pub fn encode_base64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

pub fn decode_base64(text: &str) -> io::Result<Vec<u8>> {
    STANDARD.decode(text).map_err(|error| io::Error::new(ErrorKind::InvalidData, error))
}

fn too_large() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "terminal helper frame exceeds 8 MiB")
}

pub fn write_frame(writer: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    let length = u32::try_from(payload.len()).ok().filter(|_| payload.len() <= MAX_FRAME_BYTES);
    let length = length.ok_or_else(too_large)?;
    // One write, so a frame never waits for the acknowledgement of its own length.
    let mut frame = Vec::with_capacity(payload.len() + 4);
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(payload);
    writer.write_all(&frame)
}

pub fn write_json(writer: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    write_frame(writer, &serde_json::to_vec(value)?)
}

/// The next frame, or `None` if the other side closed between frames.
pub fn read_frame(reader: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut length = [0; 4];
    let mut read = 0;
    while read < length.len() {
        match reader.read(length.get_mut(read..).unwrap_or_default()) {
            Ok(0) if read == 0 => return Ok(None),
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(count) => read += count,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    let length = usize::try_from(u32::from_be_bytes(length)).unwrap_or(usize::MAX);
    if length > MAX_FRAME_BYTES {
        return Err(too_large());
    }
    let mut payload = vec![0; length];
    reader.read_exact(&mut payload)?;
    Ok(Some(payload))
}

pub fn read_json<T: for<'de> Deserialize<'de>>(reader: &mut impl Read) -> io::Result<Option<T>> {
    let Some(frame) = read_frame(reader)? else { return Ok(None) };
    Ok(Some(serde_json::from_slice(&frame)?))
}

/// Shell output from offset `start`.
pub fn write_output(writer: &mut impl Write, start: u64, data: &[u8]) -> io::Result<()> {
    let mut payload = Vec::with_capacity(data.len() + OUTPUT_HEADER_BYTES);
    payload.push(OUTPUT_FRAME);
    payload.extend_from_slice(&start.to_be_bytes());
    payload.extend_from_slice(&(start + data.len() as u64).to_be_bytes());
    payload.extend_from_slice(data);
    write_frame(writer, &payload)
}

/// The next frame of a subscription, or `None` once it ended.
pub fn read_stream_frame(reader: &mut impl Read) -> io::Result<Option<StreamFrame>> {
    let Some(frame) = read_frame(reader)? else { return Ok(None) };
    if frame.first() != Some(&OUTPUT_FRAME) {
        return Ok(Some(StreamFrame::Event(serde_json::from_slice(&frame)?)));
    }
    let invalid = || io::Error::new(ErrorKind::InvalidData, "invalid terminal output frame");
    let offset = |from: usize| -> io::Result<u64> {
        let bytes = frame.get(from..from + 8).and_then(|bytes| bytes.try_into().ok());
        Ok(u64::from_be_bytes(bytes.ok_or_else(invalid)?))
    };
    let (start, end) = (offset(1)?, offset(9)?);
    let data = frame.get(OUTPUT_HEADER_BYTES..).unwrap_or_default().to_vec();
    if end.checked_sub(start) != Some(data.len() as u64) {
        return Err(invalid());
    }
    Ok(Some(StreamFrame::Output { start, end, data }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_survive_the_wire_and_oversized_ones_are_refused() {
        let mut wire = Vec::new();
        write_json(&mut wire, &Request::Get { id: 7 }).unwrap();
        write_output(&mut wire, 40, b"hello").unwrap();
        assert_eq!(&wire[..4], &(wire[4..].iter().position(|b| *b == b'}').unwrap() as u32 + 1).to_be_bytes());
        let mut reader = wire.as_slice();
        assert_eq!(read_frame(&mut reader).unwrap().unwrap(), br#"{"op":"get","id":7}"#);
        assert_eq!(
            read_stream_frame(&mut reader).unwrap(),
            Some(StreamFrame::Output { start: 40, end: 45, data: b"hello".to_vec() })
        );
        assert_eq!(read_stream_frame(&mut reader).unwrap(), None);

        assert!(write_frame(&mut Vec::new(), &vec![0; MAX_FRAME_BYTES + 1]).is_err());
        assert!(read_frame(&mut u32::MAX.to_be_bytes().as_slice()).is_err());
        // Cut off inside the length, and inside the payload.
        assert!(read_frame(&mut [0, 0].as_slice()).is_err());
        assert!(read_frame(&mut [0, 0, 0, 9, 1].as_slice()).is_err());
    }

    #[test]
    fn an_output_frame_whose_offsets_disagree_with_its_bytes_is_refused() {
        let mut payload = vec![OUTPUT_FRAME];
        payload.extend_from_slice(&10_u64.to_be_bytes());
        payload.extend_from_slice(&99_u64.to_be_bytes());
        payload.extend_from_slice(b"abc");
        let mut wire = Vec::new();
        write_frame(&mut wire, &payload).unwrap();
        assert!(read_stream_frame(&mut wire.as_slice()).is_err());
    }

    #[test]
    fn only_aidens_helper_at_this_revision_is_compatible() {
        assert_eq!(incompatibility(PROTOCOL_VERSION, IMPLEMENTATION, REVISION), None);
        assert!(incompatibility(PROTOCOL_VERSION, "", REVISION).is_some(), "opencode-pty does not name itself");
        assert!(incompatibility(PROTOCOL_VERSION, "opencode-pty", REVISION).is_some());
        assert!(incompatibility(PROTOCOL_VERSION + 1, IMPLEMENTATION, REVISION).is_some());
        assert!(incompatibility(PROTOCOL_VERSION, IMPLEMENTATION, REVISION + 1).is_some());
    }
}
