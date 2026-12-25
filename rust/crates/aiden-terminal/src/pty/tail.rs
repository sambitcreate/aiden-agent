//! The newest output a session keeps as text: for the browser's printed-server discovery, and for a
//! chat that reads a terminal.

/// How much decoded PTY output an observer gets at once (`tail.slice(-8_192)`).
pub const OUTPUT_TAIL_CHARS: usize = 8_192;
/// How much of its newest output a session keeps.
pub const OUTPUT_KEPT_CHARS: usize = 32_000;

/// What [`super::LocalPty::output_snapshot`] reads (`terminalService.snapshot`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputSnapshot {
    /// The newest output, escape sequences included.
    pub text: String,
    /// Characters printed since the session opened.
    pub sequence: u64,
    /// Older output was left out.
    pub truncated: bool,
}

/// The newest output of one session.
#[derive(Debug, Default)]
pub(super) struct OutputTail {
    /// Up to twice [`OUTPUT_KEPT_CHARS`], so most output is appended without moving the rest.
    text: String,
    /// Characters in `text`.
    kept: usize,
    /// Characters this session printed.
    total: u64,
    dropped: bool,
}

impl OutputTail {
    /// Starts with the output an earlier session left, which is not counted as printed here.
    pub fn restored(history: &str) -> Self {
        let mut tail = Self::default();
        tail.keep(history);
        tail
    }

    pub fn append(&mut self, text: &str) {
        self.keep(text);
        self.total += text.chars().count() as u64;
    }

    /// Adds output that was not printed to this session.
    pub fn keep(&mut self, text: &str) {
        self.text.push_str(text);
        self.kept += text.chars().count();
        if self.kept > OUTPUT_KEPT_CHARS * 2 {
            let cut = self.text.len() - self.newest(OUTPUT_KEPT_CHARS).len();
            self.text.drain(..cut);
            self.kept = OUTPUT_KEPT_CHARS;
            self.dropped = true;
        }
    }

    fn newest(&self, chars: usize) -> &str {
        let skipped = self.kept.saturating_sub(chars);
        self.text.char_indices().nth(skipped).map_or("", |(start, _)| &self.text[start..])
    }

    /// See [`super::LocalPty::output_since`].
    pub fn since(&self, seen: u64) -> Option<(String, u64)> {
        let fresh = usize::try_from(self.total.checked_sub(seen).filter(|fresh| *fresh > 0)?).unwrap_or(usize::MAX);
        Some((self.newest(fresh.min(OUTPUT_TAIL_CHARS)).to_owned(), self.total))
    }

    /// See [`super::LocalPty::output_snapshot`].
    pub fn snapshot(&self, max_chars: usize) -> OutputSnapshot {
        let shown = max_chars.min(OUTPUT_KEPT_CHARS);
        OutputSnapshot {
            text: self.newest(shown).to_owned(),
            sequence: self.total,
            truncated: self.dropped || self.kept > shown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_gets_the_newest_output_and_learns_when_older_output_is_gone() {
        let mut tail = OutputTail::restored("yesterday\n");
        assert_eq!(tail.since(0), None, "a restored transcript was not printed now");
        tail.append("today é\n");
        assert_eq!(tail.since(0), Some(("today é\n".to_owned(), 8)));
        let read = tail.snapshot(100);
        assert_eq!((read.text.as_str(), read.sequence, read.truncated), ("yesterday\ntoday é\n", 8, false));
        let read = tail.snapshot(3);
        assert_eq!((read.text.as_str(), read.truncated), (" é\n", true));

        for _ in 0..9 {
            tail.append(&"é".repeat(10_000));
        }
        let read = tail.snapshot(usize::MAX);
        assert_eq!((read.text.chars().count(), read.truncated), (OUTPUT_KEPT_CHARS, true));
        assert_eq!(tail.since(8).unwrap().0.chars().count(), OUTPUT_TAIL_CHARS);
        assert!(tail.text.chars().count() == tail.kept && tail.kept <= OUTPUT_KEPT_CHARS * 2);
    }
}
