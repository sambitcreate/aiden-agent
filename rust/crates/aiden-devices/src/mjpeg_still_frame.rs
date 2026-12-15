//! MJPEG multipart still-frame repeater transform.
//! Port of `main/services/devices/mjpeg-still-frame.ts`.

pub const MJPEG_DEFAULT_BOUNDARY: &str = "frame";
pub const MJPEG_STILL_FRAME_IDLE_MS: u64 = 100;
pub const MJPEG_MAX_PART_BYTES: usize = 8 * 1_048_576;
pub const MJPEG_MAX_HEADER_BYTES: usize = 16 * 1_024;

const CR: u8 = b'\r';
const LF: u8 = b'\n';
const DASH: u8 = b'-';

/// The delimiter boundary of a `multipart/x-mixed-replace` Content-Type, or None for any other type.
pub fn mjpeg_boundary(content_type: Option<&str>) -> Option<String> {
    let ct = content_type?;
    let mut parts = ct.split(';');
    let mime = parts.next()?.trim().to_ascii_lowercase();
    if mime != "multipart/x-mixed-replace" {
        return None;
    }
    for param in parts {
        let Some(eq) = param.find('=') else {
            continue;
        };
        if !param[..eq].trim().eq_ignore_ascii_case("boundary") {
            continue;
        }
        let mut value = param[eq + 1..].trim();
        if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
            value = &value[1..value.len() - 1];
        }
        if let Some(stripped) = value.strip_prefix("--") {
            value = stripped;
        }
        if !value.is_empty() && value.len() <= 70 {
            return Some(value.to_string());
        }
    }
    Some(MJPEG_DEFAULT_BOUNDARY.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Between,
    Delimiter,
    DelimiterEnd,
    Headers,
    Body,
    BodyEnd,
    Passthrough,
}

#[derive(Debug, Clone, Copy)]
pub struct StillFrameOptions {
    pub idle_ms: u64,
    pub max_part_bytes: usize,
    pub max_header_bytes: usize,
}

impl Default for StillFrameOptions {
    fn default() -> Self {
        Self {
            idle_ms: MJPEG_STILL_FRAME_IDLE_MS,
            max_part_bytes: MJPEG_MAX_PART_BYTES,
            max_header_bytes: MJPEG_MAX_HEADER_BYTES,
        }
    }
}

/// Pure state-machine implementation of `repeatStillFrame`:
/// - `push_chunk(chunk, now_ms)` forwards `chunk` unchanged and updates framing/deadline.
/// - `poll_repeat(now_ms, on_chunk)` emits the repeated part chunks one by one when `now_ms >= deadline`,
///   stopping immediately if the sink calls `destroy()` mid-repeat.
pub struct MjpegStillFrameRepeater {
    delimiter: Vec<u8>,
    idle_ms: u64,
    max_part_bytes: usize,
    max_header_bytes: usize,
    phase: Phase,
    matched: usize,
    last_gap_byte: Option<u8>,
    header_text: String,
    body_remaining: usize,
    current: Vec<Vec<u8>>,
    last_part: Option<Vec<Vec<u8>>>,
    repeated: bool,
    timer_deadline_ms: Option<u64>,
    destroyed: bool,
    ended: bool,
}

impl MjpegStillFrameRepeater {
    pub fn new(boundary: &str, options: StillFrameOptions) -> Self {
        Self {
            delimiter: format!("--{boundary}").into_bytes(),
            idle_ms: options.idle_ms,
            max_part_bytes: options.max_part_bytes,
            max_header_bytes: options.max_header_bytes,
            phase: Phase::Between,
            matched: 0,
            last_gap_byte: None,
            header_text: String::new(),
            body_remaining: 0,
            current: Vec::new(),
            last_part: None,
            repeated: false,
            timer_deadline_ms: None,
            destroyed: false,
            ended: false,
        }
    }

    pub fn is_destroyed(&self) -> bool {
        self.destroyed
    }

    pub fn has_pending_timer(&self) -> bool {
        self.timer_deadline_ms.is_some()
    }

    pub fn next_deadline_ms(&self) -> Option<u64> {
        self.timer_deadline_ms
    }

    pub fn end(&mut self) {
        self.ended = true;
        self.give_up();
    }

    pub fn destroy(&mut self) {
        self.destroyed = true;
        self.give_up();
    }

    fn give_up(&mut self) {
        self.phase = Phase::Passthrough;
        self.timer_deadline_ms = None;
        self.current.clear();
        self.last_part = None;
    }

    fn take(&mut self, chunk: &[u8], start: usize, end: usize) {
        if end > start {
            self.current.push(chunk[start..end].to_vec());
        }
    }

    fn content_length(&self) -> Option<usize> {
        let mut length = None;
        for line in self.header_text.split("\r\n") {
            let Some(colon) = line.find(':') else {
                continue;
            };
            if !line[..colon].trim().eq_ignore_ascii_case("content-length") {
                continue;
            }
            let val = line[colon + 1..].trim();
            if val.is_empty() || val.len() > 10 || !val.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            length = val.parse::<usize>().ok();
            length?;
        }
        length
    }

    fn complete_part(&mut self, now_ms: u64) {
        self.last_part = Some(std::mem::take(&mut self.current));
        self.repeated = false;
        self.phase = Phase::BodyEnd;
        self.matched = 0;
        self.timer_deadline_ms = Some(now_ms.saturating_add(self.idle_ms));
    }

    fn track(&mut self, chunk: &[u8], now_ms: u64) -> bool {
        let mut index = 0;
        while index < chunk.len() {
            match self.phase {
                Phase::Passthrough => return true,
                Phase::Between => {
                    let byte = chunk[index];
                    if byte == CR || byte == LF {
                        self.matched += 1;
                        self.last_gap_byte = Some(byte);
                        index += 1;
                        if self.matched > self.max_header_bytes {
                            return false;
                        }
                        continue;
                    }
                    if byte != DASH {
                        return false;
                    }
                    self.phase = Phase::Delimiter;
                    self.matched = 0;
                    self.current.clear();
                }
                Phase::Delimiter => {
                    let start = index;
                    while index < chunk.len() && self.matched < self.delimiter.len() {
                        if chunk[index] != self.delimiter[self.matched] {
                            return false;
                        }
                        self.matched += 1;
                        index += 1;
                    }
                    self.take(chunk, start, index);
                    if self.matched == self.delimiter.len() {
                        self.phase = Phase::DelimiterEnd;
                        self.matched = 0;
                    }
                }
                Phase::DelimiterEnd => {
                    let expected = if self.matched == 0 { CR } else { LF };
                    if chunk[index] != expected {
                        return false;
                    }
                    self.take(chunk, index, index + 1);
                    index += 1;
                    self.matched += 1;
                    if self.matched == 2 {
                        self.phase = Phase::Headers;
                        self.header_text.clear();
                    }
                }
                Phase::Headers => {
                    let start = index;
                    while index < chunk.len() && !self.header_text.ends_with("\r\n\r\n") {
                        self.header_text.push(chunk[index] as char);
                        index += 1;
                        if self.header_text.len() > self.max_header_bytes {
                            return false;
                        }
                        if self.header_text == "\r\n" {
                            break;
                        }
                    }
                    self.take(chunk, start, index);
                    if self.header_text == "\r\n" || self.header_text.ends_with("\r\n\r\n") {
                        let Some(length) = self.content_length() else {
                            return false;
                        };
                        if length > self.max_part_bytes {
                            return false;
                        }
                        self.phase = Phase::Body;
                        self.body_remaining = length;
                    }
                }
                Phase::Body => {
                    let end = (index + self.body_remaining).min(chunk.len());
                    self.take(chunk, index, end);
                    self.body_remaining -= end - index;
                    index = end;
                    if self.body_remaining == 0 {
                        self.complete_part(now_ms);
                    }
                }
                Phase::BodyEnd => {
                    let expected = if self.matched == 0 { CR } else { LF };
                    if chunk[index] != expected {
                        return false;
                    }
                    index += 1;
                    self.matched += 1;
                    if self.matched == 2 {
                        self.phase = Phase::Between;
                        self.matched = 0;
                        self.last_gap_byte = None;
                    }
                }
            }
        }
        if self.phase == Phase::Body && self.body_remaining == 0 {
            self.complete_part(now_ms);
        }
        true
    }

    /// Consumes an incoming chunk and returns it unchanged for forwarding.
    pub fn push_chunk<'a>(&mut self, chunk: &'a [u8], now_ms: u64) -> &'a [u8] {
        if self.phase != Phase::Passthrough && !self.track(chunk, now_ms) {
            self.give_up();
        }
        chunk
    }

    /// Advances the clock to `now_ms`. If the idle timer fired, emits the repeat chunks
    /// through `emit`. The callback receives `&mut Self` so it can call `destroy()` mid-repeat
    /// (matching the Node.js stream behavior).
    pub fn advance_to<F>(&mut self, now_ms: u64, mut emit: F)
    where
        F: FnMut(&mut Self, &[u8]),
    {
        let Some(deadline) = self.timer_deadline_ms else {
            return;
        };
        if now_ms < deadline {
            return;
        }
        self.timer_deadline_ms = None;
        if self.repeated || self.destroyed || self.ended {
            return;
        }
        let Some(part) = self.last_part.clone() else {
            return;
        };
        let chunks: Vec<Vec<u8>> = if self.phase == Phase::BodyEnd && self.matched == 0 {
            let mut v = Vec::with_capacity(part.len() + 1);
            v.push(b"\r\n".to_vec());
            v.extend(part);
            v
        } else if self.phase == Phase::Between && (self.matched == 0 || self.last_gap_byte == Some(LF)) {
            let mut v = Vec::with_capacity(part.len() + 1);
            v.extend(part);
            v.push(b"\r\n".to_vec());
            v
        } else {
            self.timer_deadline_ms = Some(now_ms.saturating_add(self.idle_ms));
            return;
        };
        for view in &chunks {
            if self.destroyed {
                return;
            }
            emit(self, view);
        }
        self.repeated = true;
    }
}
