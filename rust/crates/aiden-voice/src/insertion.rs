//! Where a composer dictation lands (`renderer/lib/dictation-insertion.ts`):
//! at the caret, replacing any selection, with spaces only where the transcript
//! would otherwise touch another word.

/// Character-index selection range inside a composer draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextSelection {
    /// Start char index.
    pub start: usize,
    /// End char index.
    pub end: usize,
}

/// Result of inserting a dictation transcript into a composer draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DictationInsertion {
    /// Text that replaces `start..end`, spacing included.
    pub insert: String,
    /// Clamped start char index.
    pub start: usize,
    /// Clamped end char index.
    pub end: usize,
    /// Caret char index after the transcript (before any trailing space).
    pub caret: usize,
    /// The whole draft after the insertion.
    pub text: String,
}

fn char_to_byte_index(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map_or(s.len(), |(b, _)| b)
}

/// Compute the insertion of `transcript` into `draft` at `selection` (or at the end when `None`).
#[must_use]
pub fn dictation_insertion(draft: &str, selection: Option<TextSelection>, transcript: &str) -> DictationInsertion {
    let char_len = draft.chars().count();
    let (start, end) = match selection {
        Some(sel) => {
            let s = sel.start.min(sel.end).min(char_len);
            let e = sel.start.max(sel.end).min(char_len);
            (s, e)
        }
        None => (char_len, char_len),
    };
    let start_byte = char_to_byte_index(draft, start);
    let end_byte = char_to_byte_index(draft, end);
    let before = &draft[..start_byte];
    let after = &draft[end_byte..];
    let lead =
        if !before.is_empty() && !before.chars().next_back().is_some_and(char::is_whitespace) { " " } else { "" };
    let trail = if after.chars().next().is_some_and(|c| c.is_alphabetic() || c.is_numeric()) { " " } else { "" };
    let insert = format!("{lead}{transcript}{trail}");
    let caret = start + lead.chars().count() + transcript.chars().count();
    let text = format!("{before}{insert}{after}");
    DictationInsertion { insert, start, end, caret, text }
}
