//! The frontmost app, pushed by serve-sim over Server-Sent Events. Port of
//! `renderer/lib/device-foreground.ts`.

use serde_json::Value;

use crate::client::stream_core::device_hub_url;
use crate::shared::DeviceStreamGrant;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceForegroundApp {
    pub id: String,
    pub pid: Option<u32>,
}

/// Parses one SSE `data:` payload. `None` means "nothing to report", `Some(None)` means "no app".
pub fn parse_foreground_app_value(value: &Value) -> Option<Option<DeviceForegroundApp>> {
    let object = value.as_object()?;
    match object.get("bundleId")? {
        Value::Null => Some(None),
        Value::String(id) if id.is_empty() => Some(None),
        Value::String(id) => {
            let pid = object.get("pid").and_then(Value::as_u64).and_then(|pid| u32::try_from(pid).ok());
            Some(Some(DeviceForegroundApp { id: id.clone(), pid }))
        }
        _ => None,
    }
}

/// Splits an SSE byte stream into the `data` of each complete event. Chunks may end anywhere,
/// inside a character or a CRLF included.
#[derive(Debug, Clone, Default)]
pub struct SseParser {
    line: Vec<u8>,
    data: Vec<String>,
    after_cr: bool,
}

impl SseParser {
    pub fn push(&mut self, chunk: &str) -> Vec<String> {
        self.push_bytes(chunk.as_bytes())
    }

    pub fn push_bytes(&mut self, chunk: &[u8]) -> Vec<String> {
        let mut events = Vec::new();
        for &byte in chunk {
            let after_cr = std::mem::take(&mut self.after_cr);
            match byte {
                b'\n' if after_cr => {}
                b'\n' | b'\r' => {
                    self.after_cr = byte == b'\r';
                    self.end_line(&mut events);
                }
                _ => self.line.push(byte),
            }
        }
        events
    }

    fn end_line(&mut self, events: &mut Vec<String>) {
        let line = std::mem::take(&mut self.line);
        if line.is_empty() {
            if !self.data.is_empty() {
                events.push(std::mem::take(&mut self.data).join("\n"));
            }
        } else if let Some(data) = String::from_utf8_lossy(&line).strip_prefix("data:") {
            self.data.push(data.strip_prefix(' ').unwrap_or(data).to_owned());
        }
    }
}

/// The proxied foreground-app feed for one simulator.
pub fn foreground_feed_url(grant: &DeviceStreamGrant, host_id: &str, device_id: &str) -> String {
    let query: String = url::form_urlencoded::byte_serialize(device_id.as_bytes()).collect();
    device_hub_url(grant, &format!("/vendor/serve-sim/appstate?device={query}"), host_id, false)
}

/// `subscribeDeviceForeground`'s reading half: feed it the response body until it is stopped.
#[derive(Debug, Clone, Default)]
pub struct DeviceForegroundFeed {
    parser: SseParser,
    stopped: bool,
}

impl DeviceForegroundFeed {
    /// The app changes in this chunk, oldest first. Payloads that are not JSON or say nothing
    /// about the app are skipped, and nothing is reported once stopped.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<Option<DeviceForegroundApp>> {
        if self.stopped {
            return Vec::new();
        }
        let events = self.parser.push_bytes(chunk);
        events
            .iter()
            .filter_map(|data| serde_json::from_str::<Value>(data).ok())
            .filter_map(|payload| parse_foreground_app_value(&payload))
            .collect()
    }

    pub fn stop(&mut self) {
        self.stopped = true;
    }
}
