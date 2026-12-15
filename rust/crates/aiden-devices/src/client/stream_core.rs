//! Device stream demuxer (AVCC + SEMU Annex-B), codec/SPS parser, HID keymap, hub URL builder,
//! touch orientation remap, stream grant cache, foreground SSE parser, and event log / logcat.
//! Port of `renderer/lib/device-stream.ts`, `device-grant.ts`, `device-foreground.ts`,
//! `device-event-log.ts`, and `device-stream-mobile-fixture.test.ts`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::shared::{DeviceStreamGrant, LOCAL_DEVICE_HOST_ID};

// ---------------------------------------------------------------------------
// AVCC Demuxer & Codec String
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvccPacket {
    pub tag: u8,
    pub payload: Vec<u8>,
}

/// Framed envelope: `[tag: u8][length: u32 BE][payload: length bytes]`.
#[derive(Debug, Default)]
pub struct AvccDemuxer {
    buf: Vec<u8>,
}

impl AvccDemuxer {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<AvccPacket> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        let mut offset = 0;
        while self.buf.len() - offset >= 5 {
            let tag = self.buf[offset];
            let len = u32::from_be_bytes([
                self.buf[offset + 1],
                self.buf[offset + 2],
                self.buf[offset + 3],
                self.buf[offset + 4],
            ]) as usize;
            if self.buf.len() - offset < 5 + len {
                break;
            }
            let payload = self.buf[offset + 5..offset + 5 + len].to_vec();
            offset += 5 + len;
            // Known tags: 1=config/SPS, 2=frame, 3=screen-config, 4=audio
            if matches!(tag, 1..=4) {
                out.push(AvccPacket { tag, payload });
            }
        }
        if offset > 0 {
            self.buf.drain(0..offset);
        }
        out
    }
}

/// Reads H.264 profile, constraints, and level from AVCC decoder configuration record or SPS bytes.
pub fn avc_codec_string(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 4 {
        return None;
    }
    // AVCDecoderConfigurationRecord starts with configurationVersion == 1
    let (profile, constraints, level) = (bytes[1], bytes[2], bytes[3]);
    Some(format!("avc1.{profile:02x}{constraints:02x}{level:02x}"))
}

// ---------------------------------------------------------------------------
// SEMU (serve-emu) Packet & Annex-B Scanner
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemuPacket {
    pub pts_us: u64,
    pub is_keyframe: bool,
    pub annex_b: Vec<u8>,
}

/// Splits a `SEMU` framed payload (`"SEMU"` + 4B header len + JSON metadata + Annex-B)
/// or passes unframed Annex-B bytes through unchanged.
pub fn parse_semu_packet(data: &[u8]) -> SemuPacket {
    if data.len() >= 8 && &data[0..4] == b"SEMU" {
        let meta_len = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
        if 8 + meta_len <= data.len() {
            let meta = serde_json::from_slice::<Value>(&data[8..8 + meta_len]).ok();
            let pts_us = meta.as_ref().and_then(|m| m.get("pts").and_then(Value::as_u64)).unwrap_or(0);
            let is_keyframe = meta.as_ref().and_then(|m| m.get("keyframe").and_then(Value::as_bool)).unwrap_or(false);
            return SemuPacket { pts_us, is_keyframe, annex_b: data[8 + meta_len..].to_vec() };
        }
    }
    SemuPacket { pts_us: 0, is_keyframe: false, annex_b: data.to_vec() }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessUnitScan {
    pub has_idr: bool,
    pub codec: Option<String>,
}

/// Scans an Annex-B access unit for IDR (NAL type 5) and SPS (NAL type 7 -> codec string).
pub fn scan_annex_b_access_unit(data: &[u8]) -> AccessUnitScan {
    let mut has_idr = false;
    let mut codec = None;
    let mut i = 0;
    while i + 4 <= data.len() {
        let start_len = if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            3
        } else if i + 4 < data.len() && data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 0 && data[i + 3] == 1 {
            4
        } else {
            i += 1;
            continue;
        };
        let nal_start = i + start_len;
        if nal_start < data.len() {
            let nal_type = data[nal_start] & 0x1f;
            if nal_type == 5 {
                has_idr = true;
            } else if nal_type == 7 && nal_start + 4 <= data.len() {
                codec = avc_codec_string(&data[nal_start..nal_start + 4]);
            }
        }
        i = nal_start + 1;
    }
    AccessUnitScan { has_idr, codec }
}

// ---------------------------------------------------------------------------
// HID Usage & Android Key Mapping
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AndroidKeyAction {
    Text(String),
    KeyCode(u32),
}

pub fn map_android_key(key: &str) -> Option<AndroidKeyAction> {
    match key {
        "Enter" => Some(AndroidKeyAction::KeyCode(66)),
        "Backspace" => Some(AndroidKeyAction::KeyCode(67)),
        "Escape" => Some(AndroidKeyAction::KeyCode(4)), // Back
        "Tab" => Some(AndroidKeyAction::KeyCode(61)),
        "ArrowUp" => Some(AndroidKeyAction::KeyCode(19)),
        "ArrowDown" => Some(AndroidKeyAction::KeyCode(20)),
        "ArrowLeft" => Some(AndroidKeyAction::KeyCode(21)),
        "ArrowRight" => Some(AndroidKeyAction::KeyCode(22)),
        s if s.chars().count() == 1 => Some(AndroidKeyAction::Text(s.to_string())),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Hub URL Builder & Touch Orientation Remap
// ---------------------------------------------------------------------------

pub fn device_hub_url(grant: &DeviceStreamGrant, path: &str, host_id: &str, websocket: bool) -> String {
    let origin = if websocket { grant.origin.replacen("http://", "ws://", 1) } else { grant.origin.clone() };
    let sep = if path.contains('?') { '&' } else { '?' };
    let mut url = format!("{origin}{path}{sep}t={}", grant.token);
    if host_id != LOCAL_DEVICE_HOST_ID {
        url.push_str(&format!("&host={host_id}"));
    }
    url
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

// ---------------------------------------------------------------------------
// Stream Grant Cache
// ---------------------------------------------------------------------------

pub struct DeviceGrantCache {
    current: Option<DeviceStreamGrant>,
    renew_margin_ms: i64,
}

impl DeviceGrantCache {
    pub fn new(renew_margin_ms: i64) -> Self {
        Self { current: None, renew_margin_ms }
    }

    pub fn get_or_mint<F>(&mut self, now_ms: i64, mut mint: F) -> Result<DeviceStreamGrant, String>
    where
        F: FnMut() -> Result<DeviceStreamGrant, String>,
    {
        if let Some(ref g) = self.current
            && g.expires_at - now_ms > self.renew_margin_ms
        {
            return Ok(g.clone());
        }
        let fresh = mint()?;
        self.current = Some(fresh.clone());
        Ok(fresh)
    }

    pub fn invalidate(&mut self) {
        self.current = None;
    }
}

// ---------------------------------------------------------------------------
// Foreground App SSE Parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundEvent {
    pub device_id: String,
    pub bundle_id: Option<String>,
}

pub fn parse_foreground_event(data: &str) -> Option<ForegroundEvent> {
    let val: Value = serde_json::from_str(data).ok()?;
    let obj = val.as_object()?;
    let device_id = obj.get("udid").or_else(|| obj.get("deviceId")).and_then(Value::as_str)?.to_string();
    let bundle_id = obj
        .get("bundleId")
        .or_else(|| obj.get("foregroundApp"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from);
    Some(ForegroundEvent { device_id, bundle_id })
}

#[derive(Debug, Default)]
pub struct SseParser {
    buf: String,
    data_lines: Vec<String>,
}

impl SseParser {
    pub fn push(&mut self, chunk: &str) -> Vec<String> {
        self.buf.push_str(&chunk.replace("\r\n", "\n"));
        let mut events = Vec::new();
        while let Some(pos) = self.buf.find('\n') {
            let line = self.buf[..pos].to_string();
            self.buf.drain(..=pos);
            if line.is_empty() {
                if !self.data_lines.is_empty() {
                    events.push(self.data_lines.join("\n"));
                    self.data_lines.clear();
                }
            } else if let Some(rest) = line.strip_prefix("data:") {
                self.data_lines.push(rest.trim_start().to_string());
            }
        }
        events
    }
}

// ---------------------------------------------------------------------------
// Event Log & Android Threadtime Logcat Parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceEventEntry {
    pub id: u64,
    pub timestamp_ms: i64,
    pub kind: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
}

pub struct DeviceEventLogBuffer {
    max_entries: usize,
    entries: BTreeMap<u64, DeviceEventEntry>,
    cleared_up_to_id: u64,
}

impl DeviceEventLogBuffer {
    pub fn new(max_entries: usize) -> Self {
        Self { max_entries, entries: BTreeMap::new(), cleared_up_to_id: 0 }
    }

    pub fn ingest(&mut self, incoming: Vec<DeviceEventEntry>) {
        for entry in incoming {
            if entry.id <= self.cleared_up_to_id {
                continue;
            }
            self.entries.insert(entry.id, entry);
        }
        while self.entries.len() > self.max_entries {
            if let Some(&first_key) = self.entries.keys().next() {
                self.entries.remove(&first_key);
            }
        }
    }

    pub fn clear(&mut self) {
        if let Some(&max_id) = self.entries.keys().next_back() {
            self.cleared_up_to_id = self.cleared_up_to_id.max(max_id);
        }
        self.entries.clear();
    }

    pub fn list(&self) -> Vec<DeviceEventEntry> {
        self.entries.values().cloned().collect()
    }

    pub fn filter(&self, query: &str) -> Vec<DeviceEventEntry> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return self.list();
        }
        self.entries
            .values()
            .filter(|e| e.summary.to_ascii_lowercase().contains(&q) || e.kind.to_ascii_lowercase().contains(&q))
            .cloned()
            .collect()
    }

    pub fn format_for_copy(&self) -> String {
        self.entries.values().map(|e| format!("[{}] {}", e.kind, e.summary)).collect::<Vec<_>>().join("\n")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogcatLine {
    pub pid: u32,
    pub tid: u32,
    pub level: char,
    pub tag: String,
    pub message: String,
}

/// Parses an Android `logcat -v threadtime` line:
/// `10-08 14:05:09.123  1234  5678 I ActivityManager: Displayed com.app/.Main`
pub fn parse_threadtime_logcat_line(line: &str) -> Option<LogcatLine> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 6 {
        return None;
    }
    let pid = parts[2].parse::<u32>().ok()?;
    let tid = parts[3].parse::<u32>().ok()?;
    let level = parts[4].chars().next()?;
    let rest_idx = line.find(parts[5])?;
    let rest = &line[rest_idx..];
    let (tag, message) = rest.split_once(':')?;
    Some(LogcatLine { pid, tid, level, tag: tag.trim().to_string(), message: message.trim().to_string() })
}
