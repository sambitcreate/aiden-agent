//! The stream's wire formats: AVCC and SEMU video, HID and Android keys, hub URLs, and the touch
//! remap. From `renderer/lib/device-stream.ts`; the connection itself is in `device_stream`.

use serde_json::json;

use crate::client::fold_duo::DuoPose;
use crate::client::multitouch::{MultiTouchPhase, TouchPair, TouchPoint};
use crate::shared::{DeviceOrientationValue, DeviceStreamGrant};

/// The full screen configuration the helper reports (`DeviceScreenSize` in `device-stream.ts`):
/// size, orientation and iPhone Duo hinge fields. Invalid optional fields are omitted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceScreen {
    pub width: f64,
    pub height: f64,
    pub orientation: DeviceOrientationValue,
    pub screen_id: Option<f64>,
    pub supports_hinge_angle: Option<bool>,
    pub supports_physical_orientation: Option<bool>,
    pub hinge_angle: Option<f64>,
    pub hinge_pose: Option<DuoPose>,
    pub table_mode: Option<bool>,
    pub table_mode_available: Option<bool>,
}

impl DeviceScreen {
    pub fn new(width: f64, height: f64, orientation: DeviceOrientationValue) -> Self {
        Self {
            width,
            height,
            orientation,
            screen_id: None,
            supports_hinge_angle: None,
            supports_physical_orientation: None,
            hinge_angle: None,
            hinge_pose: None,
            table_mode: None,
            table_mode_available: None,
        }
    }
    pub fn supports_hinge_angle(&self) -> bool {
        self.supports_hinge_angle == Some(true)
    }
    pub fn supports_physical_orientation(&self) -> bool {
        self.supports_physical_orientation == Some(true)
    }
    pub fn is_cover(&self) -> bool {
        self.screen_id == Some(1.0)
    }
}

// ---------------------------------------------------------------------------
// AVCC demuxer and codec string (serve-sim)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvccChunkKind {
    /// The avcC decoder configuration record.
    Description,
    Keyframe,
    Delta,
    /// A JPEG shown until the first decoded frame.
    Seed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvccChunk {
    pub kind: AvccChunkKind,
    pub payload: Vec<u8>,
}

/// Turns a fragmented AVCC byte stream into complete envelopes: a big-endian length, then that
/// many bytes, of which the first is the tag. Unknown tags are skipped.
#[derive(Debug, Default)]
pub struct AvccDemuxer {
    buffer: Vec<u8>,
}

impl AvccDemuxer {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<AvccChunk> {
        self.buffer.extend_from_slice(bytes);
        let mut chunks = Vec::new();
        let mut offset = 0;
        while let Some((header, rest)) = self.buffer[offset..].split_first_chunk::<4>() {
            let length = u32::from_be_bytes(*header) as usize;
            let Some(frame) = rest.get(..length) else { break };
            if let Some((tag, payload)) = frame.split_first()
                && let Some(kind) = match tag {
                    1 => Some(AvccChunkKind::Description),
                    2 => Some(AvccChunkKind::Keyframe),
                    3 => Some(AvccChunkKind::Delta),
                    4 => Some(AvccChunkKind::Seed),
                    _ => None,
                }
            {
                chunks.push(AvccChunk { kind, payload: payload.to_vec() });
            }
            offset += 4 + length;
        }
        self.buffer.drain(..offset);
        chunks
    }
}

/// The WebCodecs `avc1.PPCCLL` string from an avcC record or an SPS NAL.
pub fn avc_codec_string(bytes: &[u8]) -> String {
    match bytes {
        [_, profile, constraints, level, ..] => format!("avc1.{profile:02x}{constraints:02x}{level:02x}"),
        _ => "avc1.42E01E".to_owned(),
    }
}

// ---------------------------------------------------------------------------
// SEMU packets and Annex-B access units (serve-emu)
// ---------------------------------------------------------------------------

/// One serve-emu video message. The flags are `None` for an unframed one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemuPacket<'a> {
    pub data: &'a [u8],
    pub is_key: Option<bool>,
    /// The presentation time in microseconds.
    pub timestamp: Option<u64>,
}

const SEMU_HEADER_BYTES: usize = 16;
const SEMU_FLAG_KEY: u8 = 1;
/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_PTS: u64 = (1 << 53) - 1;

/// Splits a SEMU-framed message (magic, version 1, flags, two reserved bytes, a big-endian time)
/// into metadata and the Annex-B payload. Unframed messages pass through.
pub fn parse_semu_packet(bytes: &[u8]) -> SemuPacket<'_> {
    if let Some((&[b'S', b'E', b'M', b'U', 1, flags, _, _, ref pts @ ..], data)) =
        bytes.split_first_chunk::<SEMU_HEADER_BYTES>()
        && !data.is_empty()
    {
        let pts = u64::from_be_bytes(*pts);
        return SemuPacket {
            data,
            is_key: Some(flags & SEMU_FLAG_KEY != 0),
            timestamp: (pts <= MAX_SAFE_PTS).then_some(pts),
        };
    }
    SemuPacket { data: bytes, is_key: None, timestamp: None }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessUnitScan<'a> {
    pub is_key: bool,
    /// From the first SPS to the end of the unit.
    pub sps: Option<&'a [u8]>,
}

/// Walks an Annex-B access unit for its keyframe (IDR) flag and SPS bytes.
pub fn scan_access_unit(unit: &[u8]) -> AccessUnitScan<'_> {
    let mut scan = AccessUnitScan { is_key: false, sps: None };
    let mut index = 0;
    while index + 2 < unit.len() {
        let code = match unit[index..] {
            [0, 0, 1, ..] => 3,
            [0, 0, 0, 1, ..] => 4,
            _ => {
                index += 1;
                continue;
            }
        };
        let nal = &unit[index + code..];
        match nal.first().map(|header| header & 0x1f) {
            Some(7) if scan.sps.is_none() => scan.sps = Some(nal),
            Some(5) => scan.is_key = true,
            _ => {}
        }
        index += code + 1;
    }
    scan
}

// ---------------------------------------------------------------------------
// HID usages and Android keys
// ---------------------------------------------------------------------------

pub fn hid_usage_for_code(code: &str) -> Option<u16> {
    if let Some(rest) = code.strip_prefix("Key")
        && rest.len() == 1
    {
        let ch = rest.as_bytes()[0];
        if ch.is_ascii_uppercase() {
            return Some(0x04 + u16::from(ch - b'A'));
        }
    }
    if let Some(rest) = code.strip_prefix("Digit")
        && rest.len() == 1
    {
        let ch = rest.as_bytes()[0];
        if (b'1'..=b'9').contains(&ch) {
            return Some(0x1e + u16::from(ch - b'1'));
        }
        if ch == b'0' {
            return Some(0x27);
        }
    }
    match code {
        "Enter" => Some(0x28),
        "Escape" => Some(0x29),
        "Backspace" => Some(0x2a),
        "Tab" => Some(0x2b),
        "Space" => Some(0x2c),
        "Minus" => Some(0x2d),
        "Equal" => Some(0x2e),
        "BracketLeft" => Some(0x2f),
        "BracketRight" => Some(0x30),
        "Backslash" => Some(0x31),
        "Semicolon" => Some(0x33),
        "Quote" => Some(0x34),
        "Backquote" => Some(0x35),
        "Comma" => Some(0x36),
        "Period" => Some(0x37),
        "Slash" => Some(0x38),
        "Delete" => Some(0x4c),
        "ArrowRight" => Some(0x4f),
        "ArrowLeft" => Some(0x50),
        "ArrowDown" => Some(0x51),
        "ArrowUp" => Some(0x52),
        "ControlLeft" => Some(0xe0),
        "ShiftLeft" => Some(0xe1),
        "AltLeft" => Some(0xe2),
        "MetaLeft" => Some(0xe3),
        "ControlRight" => Some(0xe4),
        "ShiftRight" => Some(0xe5),
        "AltRight" => Some(0xe6),
        "MetaRight" => Some(0xe7),
        _ => None,
    }
}

/// Android keycodes for the keys that are not text.
fn android_keycode(key: &str) -> Option<u32> {
    Some(match key {
        "ArrowUp" => 19,
        "ArrowDown" => 20,
        "ArrowLeft" => 21,
        "ArrowRight" => 22,
        "Tab" => 61,
        "Enter" => 66,
        "Backspace" => 67,
        "Delete" => 112,
        "Home" => 122,
        "End" => 123,
        "PageUp" => 92,
        "PageDown" => 93,
        _ => return None,
    })
}

/// The serve-emu gesture for one key press: Escape is Back, editing and navigation keys are
/// keycodes, printable characters are text. `shortcut` is Cmd or Ctrl held; shortcuts and bare
/// modifiers send nothing. Releases send nothing either, so this is only for presses.
pub fn android_key_message(key: &str, shortcut: bool) -> Option<String> {
    let message = if key == "Escape" {
        json!({ "type": "back" })
    } else if let Some(keycode) = android_keycode(key) {
        json!({ "type": "key", "keycode": keycode })
    } else if key.chars().count() == 1 && !shortcut {
        json!({ "type": "text", "text": key })
    } else {
        return None;
    };
    Some(message.to_string())
}

/// Two contacts as serve-emu gestures: one `touch` per finger, told apart by `pointerId`. The
/// second finger lands after the first and lifts before it, as a real pinch does. serve-emu
/// refuses coordinates outside 0..1, so they are clamped.
pub fn android_multi_touch_messages(phase: MultiTouchPhase, [first, second]: TouchPair) -> [String; 2] {
    let action = match phase {
        MultiTouchPhase::Begin => "down",
        MultiTouchPhase::Move => "move",
        MultiTouchPhase::End => "up",
    };
    let touch = |(x, y): TouchPoint, pointer: u32| {
        let (x, y) = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
        json!({ "type": "touch", "action": action, "x": x, "y": y, "pointerId": pointer }).to_string()
    };
    let (first, second) = (touch(first, 0), touch(second, 1));
    if phase == MultiTouchPhase::End { [second, first] } else { [first, second] }
}

// ---------------------------------------------------------------------------
// Hub URL Builder & Touch Orientation Remap
// ---------------------------------------------------------------------------

/// `deviceHubUrl`: a proxied hub URL with the grant token and host in its query.
pub fn device_hub_url(grant: &DeviceStreamGrant, path: &str, host_id: &str, websocket: bool) -> String {
    hub_url(&grant.origin, &grant.token, host_id, path, websocket)
}

pub(crate) fn hub_url(origin: &str, token: &str, host_id: &str, path: &str, websocket: bool) -> String {
    let Ok(mut url) = url::Url::parse(origin).and_then(|origin| origin.join(path)) else {
        return String::new();
    };
    if websocket {
        let _unchanged = url.set_scheme("ws");
    }
    let mut pairs: Vec<(String, String)> =
        url.query_pairs().filter(|(key, _)| key != "t" && key != "host").map(|(k, v)| (k.into(), v.into())).collect();
    pairs.push(("t".to_owned(), token.to_owned()));
    pairs.push(("host".to_owned(), host_id.to_owned()));
    url.query_pairs_mut().clear().extend_pairs(pairs);
    url.to_string()
}

/// Remaps normalized display-space `(x, y)` into raw portrait framebuffer coordinates
/// given the device's clockwise orientation in degrees (0, 90, 180, 270).
pub fn remap_touch_to_raw_portrait(x: f64, y: f64, orientation_deg: i32) -> (f64, f64) {
    match orientation_deg.rem_euclid(360) {
        90 => (1.0 - y, x),
        180 => (1.0 - x, 1.0 - y),
        270 => (y, 1.0 - x),
        _ => (x, y),
    }
}
