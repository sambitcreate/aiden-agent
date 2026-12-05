//! Server-sent events, decoded the way pi's Anthropic reader (`iterateSseMessages`) and the
//! OpenAI SDK's `SSEDecoder` do: lines end at `\r\n`, `\n` or `\r`; a blank line dispatches;
//! `:` lines are comments; one leading space after the colon is dropped; `data` lines join
//! with `\n`. Bytes are decoded as streaming UTF-8 (`TextDecoder` with `stream: true`).

/// One dispatched event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseFrame {
    pub event: Option<String>,
    pub data: String,
    /// The non-blank lines that made the frame.
    pub raw: Vec<String>,
}

/// Streaming SSE decoder.
#[derive(Debug, Default)]
pub struct SseDecoder {
    pending_bytes: Vec<u8>,
    text: String,
    event: Option<String>,
    data: Vec<String>,
    raw: Vec<String>,
}

fn incomplete_utf8_tail(bytes: &[u8]) -> usize {
    // Length of a trailing, possibly valid but unfinished, UTF-8 sequence.
    for back in 1..=3.min(bytes.len()) {
        let b = bytes[bytes.len() - back];
        if b & 0xc0 == 0x80 {
            continue;
        }
        let need = match b {
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => return 0,
        };
        return if need > back { back } else { 0 };
    }
    0
}

impl SseDecoder {
    /// A fresh decoder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed bytes; returns the frames they completed.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<SseFrame> {
        self.pending_bytes.extend_from_slice(bytes);
        let keep = incomplete_utf8_tail(&self.pending_bytes);
        let split = self.pending_bytes.len() - keep;
        let decoded = String::from_utf8_lossy(&self.pending_bytes[..split]).into_owned();
        self.pending_bytes.drain(..split);
        self.text.push_str(&decoded);
        self.drain_lines()
    }

    /// End of body. `flush_trailing_event` dispatches an event that had no closing blank line
    /// (pi's Anthropic reader does; the OpenAI SDK does not).
    pub fn finish(&mut self, flush_trailing_event: bool) -> Vec<SseFrame> {
        if !self.pending_bytes.is_empty() {
            let rest = String::from_utf8_lossy(&std::mem::take(&mut self.pending_bytes)).into_owned();
            self.text.push_str(&rest);
        }
        let mut frames = self.drain_lines();
        if !self.text.is_empty() {
            let mut line = std::mem::take(&mut self.text);
            // `drain_lines` keeps a lone trailing `\r` in case `\n` follows; at end of input it
            // ends the line.
            if line.ends_with('\r') {
                line.pop();
            }
            frames.extend(self.line(&line));
        }
        if flush_trailing_event {
            frames.extend(self.flush());
        }
        frames
    }

    fn drain_lines(&mut self) -> Vec<SseFrame> {
        let mut frames = Vec::new();
        while let Some(index) = self.text.find(['\r', '\n']) {
            // A lone `\r` at the end may be the first half of `\r\n`; wait for more text.
            let mut next = index + 1;
            if self.text.as_bytes()[index] == b'\r' {
                match self.text.as_bytes().get(next) {
                    Some(b'\n') => next += 1,
                    Some(_) => {}
                    None => break,
                }
            }
            let line = self.text[..index].to_owned();
            self.text.drain(..next);
            frames.extend(self.line(&line));
        }
        frames
    }

    fn flush(&mut self) -> Option<SseFrame> {
        if self.event.is_none() && self.data.is_empty() {
            return None;
        }
        let frame = SseFrame {
            event: self.event.take(),
            data: std::mem::take(&mut self.data).join("\n"),
            raw: std::mem::take(&mut self.raw),
        };
        Some(frame)
    }

    fn line(&mut self, line: &str) -> Option<SseFrame> {
        if line.is_empty() {
            return self.flush();
        }
        self.raw.push(line.to_owned());
        if line.starts_with(':') {
            return None;
        }
        let (field, mut value) = match line.find(':') {
            Some(i) => (&line[..i], &line[i + 1..]),
            None => (line, ""),
        };
        if let Some(stripped) = value.strip_prefix(' ') {
            value = stripped;
        }
        match field {
            "event" => self.event = Some(value.to_owned()),
            "data" => self.data.push(value.to_owned()),
            _ => {}
        }
        None
    }
}
