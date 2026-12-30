//! Long command output: `formatHeadTailShellOutput` (`main/services/bounded-shell-command.ts`) and
//! `formatRunCommandOutput` (`main/services/coding-tools.ts`).
//!
//! Compilers and test runners put the error and the summary last, so most of what is kept is the end,
//! cut between lines.

use aiden_approvals::text::utf16_len;
use aiden_shared::js::is_js_whitespace;

use super::CodingToolsOptions;
use crate::tool_output_context::{NOT_RETAINED, is_high_surrogate, is_low_surrogate, retained_in_sink};

/// `DEFAULT_SHELL_HEAD_LINES`.
const SHELL_HEAD_LINES: usize = 40;
/// `DEFAULT_SHELL_TAIL_LINES`.
const SHELL_TAIL_LINES: usize = 160;

const NEWLINE: u16 = b'\n' as u16;

fn is_blank(units: &[u16]) -> bool {
    char::decode_utf16(units.iter().copied()).all(|c| c.is_ok_and(is_js_whitespace))
}

/// The end of the whole lines to keep from the start of `units`.
fn head_end(units: &[u16], budget: usize) -> usize {
    let mut end = 0;
    for (index, _) in units[..budget].iter().enumerate().filter(|(_, unit)| **unit == NEWLINE).take(SHELL_HEAD_LINES) {
        end = index + 1;
    }
    if is_blank(&units[..end]) {
        end = budget;
    }
    if end > 0 && is_high_surrogate(units[end - 1]) { end - 1 } else { end }
}

/// The start of the whole lines to keep from the end of `units`, no earlier than `floor`.
fn tail_start(units: &[u16], floor: usize) -> usize {
    let mut start = units.len();
    let mut cursor = units.len() - usize::from(units.len() > floor && units.last() == Some(&NEWLINE));
    for _ in 0..SHELL_TAIL_LINES {
        if cursor <= floor {
            break;
        }
        let newline = units[..cursor].iter().rposition(|unit| *unit == NEWLINE);
        let line_start = newline.map_or(0, |at| at + 1);
        if line_start < floor {
            break;
        }
        start = line_start;
        let Some(newline) = newline else { break };
        cursor = newline;
    }
    if is_blank(&units[start..]) {
        start = floor;
    }
    if units.get(start).is_some_and(|unit| is_low_surrogate(*unit)) { start + 1 } else { start }
}

/// `formatHeadTailShellOutput`: at most `max_chars` UTF-16 units, the marker included. `marker` is
/// given how many units were left out.
pub fn head_tail_shell_output(text: &str, max_chars: usize, marker: &dyn Fn(usize) -> String) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= max_chars {
        return text.to_owned();
    }
    let worst_marker = marker(units.len());
    let budget = max_chars.saturating_sub(utf16_len(&worst_marker));
    if budget == 0 {
        return aiden_approvals::text::slice_utf16(&worst_marker, max_chars);
    }
    let head = head_end(&units, budget / 4);
    let tail = tail_start(&units, units.len() - (budget - head));
    let text_of = |units: &[u16]| String::from_utf16_lossy(units);
    format!("{}{}{}", text_of(&units[..head]), marker(tail - head), text_of(&units[tail..]))
}

/// `formatRunCommandOutput`: the full text is retained by the sink, or else spilled to a file, when
/// the host has one, and the marker says how to read it.
pub(super) fn bounded_shell_output(text: &str, limit: usize, options: &CodingToolsOptions) -> String {
    let total = utf16_len(text);
    if total <= limit {
        return text.to_owned();
    }
    let retained = options
        .output_sink
        .as_ref()
        .and_then(|sink| retained_in_sink(text, sink))
        .or_else(|| {
            let path = options.spill.as_ref().and_then(|spill| spill(text))?;
            Some(format!(
                "full output saved to {} (outside workspace; inspect with run_command such as sed/rg, not read_file)",
                path.display()
            ))
        })
        .unwrap_or_else(|| NOT_RETAINED.to_owned());
    head_tail_shell_output(text, limit, &|omitted| {
        format!("\n[Output truncated: {omitted} of {total} characters omitted from the middle; {retained}.]\n")
    })
}
