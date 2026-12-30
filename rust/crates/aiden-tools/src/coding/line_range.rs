//! Ports `main/services/coding-tool-line-range.ts`: numbered line ranges for `read_file`, and how a
//! read that stops early says to continue.

use aiden_json::{Value, json};

use super::decode_utf8;

/// Whole-file and rendered-range limit.
pub(crate) const MAX_READ_BYTES: usize = 200_000;
/// How far into a file a line range can reach.
const MAX_RANGED_READ_BYTES: usize = 16 * 1024 * 1024;

/// `READ_FILE_DESCRIPTION`: the subagents' text; the parent's is in `specs.rs`.
pub(crate) const READ_FILE_DESCRIPTION: &str = "Read a UTF-8 text file or extract text from a PDF file in the workspace folder. Paths are relative to the folder root. For part of a large file, pass offset and limit; those lines come back as `<line number><tab><text>`.";

/// `READ_FILE_PARAMETERS`.
pub(crate) fn read_file_parameters() -> Value {
    json!({"type": "object", "required": ["path"], "properties": {
        "path": {"type": "string", "description": "File path relative to the workspace folder."},
        "offset": {"type": "integer", "minimum": 1, "description": "First line to read, counted from 1."},
        "limit": {"type": "integer", "minimum": 1, "description": "Number of lines to read."},
    }})
}

/// `LineRange`: a 1-based first line and the most lines to return.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LineRange {
    offset: usize,
    limit: Option<usize>,
}

impl LineRange {
    /// `requestedLineRange`: `None` reads the whole file.
    pub(crate) fn requested(args: &Value) -> Result<Option<Self>, String> {
        let line_arg = |key: &str| match args.as_object().and_then(|o| o.get(key)) {
            None => Ok(None),
            Some(value) => value
                .as_i64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n >= 1)
                .map(Some)
                .ok_or_else(|| format!("{key}: must be a whole number, 1 or more")),
        };
        let (offset, limit) = (line_arg("offset")?, line_arg("limit")?);
        Ok((offset.is_some() || limit.is_some()).then_some(Self { offset: offset.unwrap_or(1), limit }))
    }

    /// How much of the file a read needs.
    pub(crate) fn max_bytes(range: Option<&Self>) -> usize {
        if range.is_some() { MAX_RANGED_READ_BYTES } else { MAX_READ_BYTES }
    }
}

/// `renderFileRead`: `bytes` start at the beginning of the file; `truncated` means it goes on.
pub(crate) fn render_file_read(bytes: &[u8], truncated: bool, range: Option<&LineRange>) -> Result<String, String> {
    match range {
        Some(range) => read_line_range(bytes, truncated, range),
        None if truncated => Ok(describe_truncated_read(bytes)),
        None if bytes.is_empty() => Ok("[empty file]".to_owned()),
        None => Ok(String::from_utf8_lossy(bytes).into_owned()),
    }
}

fn last_newline(bytes: &[u8]) -> Option<usize> {
    bytes.iter().rposition(|b| *b == b'\n')
}

fn count_lines(bytes: &[u8]) -> usize {
    bytes.iter().filter(|b| **b == b'\n').count() + usize::from(bytes.last().is_some_and(|b| *b != b'\n'))
}

/// A whole-file read that hit its limit ends on a full line and says how to continue.
fn describe_truncated_read(bytes: &[u8]) -> String {
    let Some(newline) = last_newline(bytes) else {
        return format!("{}\n… [truncated]", decode_utf8(bytes, true));
    };
    let complete = &bytes[..=newline];
    let lines = count_lines(complete);
    let text = String::from_utf8_lossy(complete);
    format!("{text}… [truncated after line {lines}; continue with offset={}]", lines + 1)
}

/// Lines of a file as `<line>\t<text>`.
fn read_line_range(bytes: &[u8], truncated: bool, range: &LineRange) -> Result<String, String> {
    let complete = if truncated { last_newline(bytes) } else { None };
    // The last line of a truncated buffer is incomplete, so it is not addressable.
    let source = complete.map_or(bytes, |newline| &bytes[..=newline]);
    let total = count_lines(source);
    let first = range.offset;
    if total == 0 {
        return Ok("[empty file]".to_owned());
    }
    if first > total {
        return Err(if truncated {
            format!(
                "offset {first} is past the part of this file read_file can reach (its first {total} lines). Use grep or run_command instead."
            )
        } else {
            let unit = if total == 1 { "line" } else { "lines" };
            format!("offset {first} is past the end of the file, which has {total} {unit}.")
        });
    }
    let last = range.limit.map_or(total, |limit| total.min(first.saturating_add(limit - 1)));
    let mut output: Vec<String> = Vec::new();
    let mut used = 0;
    let mut shown = first - 1;
    let mut cut = false;
    // `split` yields one empty piece after a final newline; `last` never reaches it.
    for (line, text) in (1..=last).zip(source.split(|b| *b == b'\n')).skip(first - 1) {
        let prefix = format!("{line}\t");
        let size = prefix.len() + text.len() + 1;
        if used + size > MAX_READ_BYTES {
            if output.is_empty() {
                // One line longer than the whole limit: show what fits, then move past it.
                cut = true;
                shown = line;
                let fits = text.len().min(MAX_READ_BYTES - prefix.len());
                output.push(format!("{prefix}{}", decode_utf8(&text[..fits], true)));
            }
            break;
        }
        output.push(format!("{prefix}{}", String::from_utf8_lossy(text)));
        used += size;
        shown = line;
    }
    let mut notes: Vec<String> = Vec::new();
    if cut || (truncated && complete.is_none()) {
        notes.push(format!("line {shown} is cut short"));
    }
    if shown < total || complete.is_some() {
        let size = if truncated { format!("more than {total}") } else { total.to_string() };
        let more = if shown < total { format!("; continue with offset={}", shown + 1) } else { String::new() };
        notes.push(format!("lines {first}-{shown} of {size}{more}"));
    }
    let text = output.join("\n");
    Ok(if notes.is_empty() { text } else { format!("{text}\n… [{}]", notes.join("; ")) })
}
