//! `renderer/lib/reasoning-disclosure.ts`: the reasoning disclosure state machine and its
//! collapsed live line.

use crate::js::{collapse_whitespace, is_space, trim};

/// `ReasoningDisclosurePhase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ReasoningDisclosurePhase {
    /// Folded.
    #[default]
    Closed,
    /// Open.
    Open,
    /// Easing shut; the body stays mounted while it folds.
    Closing,
}

/// `ReasoningDisclosureEvent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReasoningDisclosureEvent {
    /// The reader pressed the header; `animate` is false under Reduce Motion.
    Toggle {
        /// Motion allowed.
        animate: bool,
    },
    /// The closing fold finished.
    Closed,
}

/// `reduceReasoningDisclosure`: the disclosure only moves when the reader asks it to.
pub fn reduce_reasoning_disclosure(
    phase: ReasoningDisclosurePhase,
    event: ReasoningDisclosureEvent,
) -> ReasoningDisclosurePhase {
    use ReasoningDisclosurePhase as P;
    match event {
        ReasoningDisclosureEvent::Closed => {
            if phase == P::Closing {
                P::Closed
            } else {
                phase
            }
        }
        ReasoningDisclosureEvent::Toggle { animate } => match phase {
            P::Open if animate => P::Closing,
            P::Open => P::Closed,
            P::Closed | P::Closing => P::Open,
        },
    }
}

const SENTENCE_END: [char; 4] = ['.', '!', '?', '…'];
const CLOSERS: [char; 6] = ['"', '\'', ')', ']', '”', '’'];

/// The char index of the whitespace ending the last finished unit before `before`, or `None`.
fn last_unit_end(chars: &[char], before: usize) -> Option<usize> {
    for index in (0..before).rev() {
        let c = chars[index];
        if c == '\n' {
            return Some(index);
        }
        if !is_space(c) {
            continue;
        }
        let mut mark = index;
        while mark > 0 && CLOSERS.contains(&chars[mark - 1]) {
            mark -= 1;
        }
        if mark > 0 && SENTENCE_END.contains(&chars[mark - 1]) {
            return Some(index);
        }
    }
    None
}

fn strip_line_marker(line: &str) -> &str {
    // `^\s*(?:#{1,6}\s+|>\s*|[-*+]\s+|\d+[.)]\s+)`
    let rest = line.trim_start_matches(is_space);
    let after = |s: &'_ str, need_space: bool| -> Option<usize> {
        let stripped = s.trim_start_matches(is_space);
        let spaces = s.len() - stripped.len();
        (!need_space || spaces > 0).then_some(spaces)
    };
    let hashes = rest.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes)
        && let Some(n) = after(&rest[hashes..], true)
    {
        return &rest[hashes + n..];
    }
    if let Some(stripped) = rest.strip_prefix('>') {
        let n = after(stripped, false).unwrap_or(0);
        return &stripped[n..];
    }
    if let Some(first) = rest.chars().next().filter(|c| matches!(c, '-' | '*' | '+'))
        && let Some(n) = after(&rest[first.len_utf8()..], true)
    {
        return &rest[first.len_utf8() + n..];
    }
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        let tail = &rest[digits..];
        if let Some(stripped) = tail.strip_prefix(['.', ')'])
            && let Some(n) = after(stripped, true)
        {
            return &stripped[n..];
        }
    }
    line
}

fn clean_reasoning_line(line: &str) -> String {
    let stripped = strip_line_marker(line).replace("**", "").replace("__", "").replace('`', "");
    trim(&collapse_whitespace(&stripped)).to_owned()
}

/// `latestReasoningLine`: the latest finished sentence or line, Markdown markers removed.
pub fn latest_reasoning_line(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut end = last_unit_end(&chars, chars.len());
    while let Some(stop) = end {
        let start = last_unit_end(&chars, stop).map_or(0, |i| i + 1);
        let line: String = chars[start..stop].iter().collect();
        let cleaned = clean_reasoning_line(&line);
        if !cleaned.is_empty() {
            return cleaned;
        }
        end = start.checked_sub(1);
    }
    String::new()
}
