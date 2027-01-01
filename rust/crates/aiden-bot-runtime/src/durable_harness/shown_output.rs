//! What a running tool call has shown so far, which its result keeps when the call is cut off
//! (`tool-adapter.ts:189-222`).

use std::sync::{Mutex, PoisonError};

use super::LiveState;

/// The newest output that is kept. A command can print far more than a Bot has use for afterwards.
const KEPT_BYTES: usize = 16 * 1024;
/// How often a call that prints is saved, for an app that does not get to say good-bye.
const SAVE_EVERY_MS: i64 = 1_000;

/// The end of what a call showed, and how much of its start is gone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ShownOutput {
    pub(crate) text: String,
    pub(crate) dropped_bytes: usize,
    pub(crate) dropped_lines: usize,
    saved_at: i64,
}

impl ShownOutput {
    /// What `call_id` has shown, when that is something.
    pub(super) fn of_call(live: &Mutex<LiveState>, call_id: &str) -> Option<Self> {
        let live = live.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = live.tools.iter().rev().find(|slot| slot.call_id == call_id)?;
        Some(slot.output.clone()).filter(|shown| !shown.text.is_empty())
    }

    pub(super) fn push(&mut self, chunk: &str) {
        self.text.push_str(chunk);
        // Cut a quarter more than needed, so that not every line of a long output moves the rest.
        if self.text.len() <= KEPT_BYTES + KEPT_BYTES / 4 {
            return;
        }
        let least = self.text.ceil_char_boundary(self.text.len() - KEPT_BYTES);
        let cut = self.text[least..].find('\n').map_or(least, |line| least + line + 1);
        let cut = if cut == self.text.len() { least } else { cut };
        self.dropped_bytes += cut;
        self.dropped_lines += self.text[..cut].matches('\n').count();
        self.text.drain(..cut);
    }

    /// What to save now, when it is time.
    pub(super) fn due(&mut self, now: i64) -> Option<Self> {
        if (now - self.saved_at).abs() < SAVE_EVERY_MS {
            return None;
        }
        self.saved_at = now;
        Some(self.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_output_keeps_its_end_in_whole_lines_and_counts_the_rest() {
        let mut shown = ShownOutput::default();
        let mut all = String::new();
        for line in 0..4_000 {
            let line = format!("line {line} é\n");
            shown.push(&line);
            all.push_str(&line);
        }
        assert!(shown.text.len() <= KEPT_BYTES + KEPT_BYTES / 4 && shown.text.len() > KEPT_BYTES / 2);
        assert!(shown.text.starts_with("line ") && shown.text.ends_with("line 3999 é\n"));
        assert_eq!(shown.dropped_bytes + shown.text.len(), all.len());
        assert_eq!(shown.dropped_lines + shown.text.lines().count(), 4_000);

        let mut one = ShownOutput::default();
        one.push(&"é".repeat(KEPT_BYTES));
        assert_eq!(one.text.len(), KEPT_BYTES, "a line without an end is cut within");
    }
}
