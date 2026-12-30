//! `renderer/shared/tool-approval-preview.ts`: what the desktop approval card shows for a coding
//! tool call (the exact command, or the lines a file change removes and adds).
//!
//! Main's preview knows only `old_string`/`new_string` and shows nothing for a call with a list of
//! edits; this one reads a call as the tool does ([`edit_hunks`]) and shows every edit.

use aiden_json::{JsString, Object, Value};

use crate::edit_hunks::{EditHunk, edit_hunks};
use crate::js::{is_safe_integer, length, slice_to, trim};

/// `TOOL_APPROVAL_PREVIEW_MAX_LINES`.
pub const TOOL_APPROVAL_PREVIEW_MAX_LINES: usize = 40;
/// Lines of a preview with more than one edit, so a long list does not hide its later edits.
const BATCH_MAX_LINES: usize = 400;
/// The fewest lines an edit of a long list gets, its heading and "not shown" note included.
const BATCH_MIN_EDIT_LINES: usize = 4;
const CONTEXT_LINES: usize = 2;
const MAX_LINE_LENGTH: usize = 400;
const MAX_PATH_LENGTH: usize = 1_024;

/// `ToolApprovalPreviewLine["type"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewLineType {
    /// Unchanged.
    Context,
    /// Removed.
    Removed,
    /// Added.
    Added,
    /// Aiden's own words between the lines, such as which edit of a list follows.
    Note,
}

impl PreviewLineType {
    /// Wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Context => "context",
            Self::Removed => "removed",
            Self::Added => "added",
            Self::Note => "note",
        }
    }
}

/// `ToolApprovalPreviewLine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolApprovalPreviewLine {
    /// Line kind.
    pub line_type: PreviewLineType,
    /// Text, cut at 400 UTF-16 units plus an ellipsis.
    pub text: JsString,
}

/// `operation` of a file preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileOperation {
    /// `edit_file`.
    Edit,
    /// `write_file`.
    Write,
}

/// `ToolApprovalPreview`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolApprovalPreview {
    /// `{kind: "command", command}`.
    Command {
        /// The exact command, untouched.
        command: JsString,
    },
    /// `{kind: "file", ...}`.
    File {
        /// Edit or write.
        operation: FileOperation,
        /// The path as the call gave it.
        path: JsString,
        /// Lines shown.
        lines: Vec<ToolApprovalPreviewLine>,
        /// Added lines in the whole call.
        added: usize,
        /// Removed lines in the whole call.
        removed: usize,
        /// Lines of the change left out of `lines`.
        omitted_lines: usize,
    },
}

impl ToolApprovalPreview {
    /// The IPC JSON shape, in TS key order.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        match self {
            Self::Command { command } => {
                out.insert("kind", Value::from("command"));
                out.insert("command", Value::String(command.clone()));
            }
            Self::File { operation, path, lines, added, removed, omitted_lines } => {
                out.insert("kind", Value::from("file"));
                out.insert("operation", Value::from(if *operation == FileOperation::Edit { "edit" } else { "write" }));
                out.insert("path", Value::String(path.clone()));
                let lines = lines
                    .iter()
                    .map(|line| {
                        let mut o = Object::new();
                        o.insert("type", Value::from(line.line_type.as_str()));
                        o.insert("text", Value::String(line.text.clone()));
                        Value::Object(o)
                    })
                    .collect();
                out.insert("lines", Value::Array(lines));
                out.insert("added", Value::Number(*added as f64));
                out.insert("removed", Value::Number(*removed as f64));
                out.insert("omittedLines", Value::Number(*omitted_lines as f64));
            }
        }
        Value::Object(out)
    }
}

fn preview_text(line: &JsString) -> JsString {
    if length(line) > MAX_LINE_LENGTH {
        let mut units = slice_to(line, MAX_LINE_LENGTH).to_utf16();
        units.push(0x2026);
        JsString::from_utf16(&units)
    } else {
        line.clone()
    }
}

/// `splitLines`: CRLF and lone CR become LF; empty text has no lines.
fn split_lines(text: &JsString) -> Vec<JsString> {
    if text.is_empty() {
        return Vec::new();
    }
    let units = text.to_utf16();
    let mut lines = Vec::new();
    let mut current = Vec::new();
    let mut i = 0;
    while i < units.len() {
        match units[i] {
            0x0d => {
                lines.push(JsString::from_utf16(&std::mem::take(&mut current)));
                if units.get(i + 1) == Some(&0x0a) {
                    i += 1;
                }
            }
            0x0a => lines.push(JsString::from_utf16(&std::mem::take(&mut current))),
            unit => current.push(unit),
        }
        i += 1;
    }
    lines.push(JsString::from_utf16(&current));
    lines
}

fn file_lines(content: &JsString) -> Vec<JsString> {
    let mut lines = split_lines(content);
    if lines.len() > 1 && lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines
}

fn bounded(lines: Vec<ToolApprovalPreviewLine>) -> (Vec<ToolApprovalPreviewLine>, usize) {
    let total = lines.len();
    let shown: Vec<_> = lines
        .into_iter()
        .take(TOOL_APPROVAL_PREVIEW_MAX_LINES)
        .map(|line| ToolApprovalPreviewLine { text: preview_text(&line.text), ..line })
        .collect();
    let omitted = total - shown.len();
    (shown, omitted)
}

fn line(line_type: PreviewLineType, text: &JsString) -> ToolApprovalPreviewLine {
    ToolApprovalPreviewLine { line_type, text: text.clone() }
}

/// One edit's lines, with how many it adds and removes.
struct HunkLines {
    lines: Vec<ToolApprovalPreviewLine>,
    added: usize,
    removed: usize,
}

/// `editPreview`: an edit as context, removed and added lines.
fn hunk_lines(hunk: &EditHunk) -> HunkLines {
    let before = split_lines(&hunk.old_text);
    let after = split_lines(&hunk.new_text);
    let mut prefix = 0;
    while prefix < before.len() && prefix < after.len() && before[prefix] == after[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < before.len() - prefix
        && suffix < after.len() - prefix
        && before[before.len() - 1 - suffix] == after[after.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let removed = &before[prefix..before.len() - suffix];
    let added = &after[prefix..after.len() - suffix];
    let tail_end = (before.len() - suffix + CONTEXT_LINES).min(before.len());
    let lines = before[prefix.saturating_sub(CONTEXT_LINES)..prefix]
        .iter()
        .map(|t| line(PreviewLineType::Context, t))
        .chain(removed.iter().map(|t| line(PreviewLineType::Removed, t)))
        .chain(added.iter().map(|t| line(PreviewLineType::Added, t)))
        .chain(before[before.len() - suffix..tail_end].iter().map(|t| line(PreviewLineType::Context, t)))
        .collect();
    HunkLines { lines, added: added.len(), removed: removed.len() }
}

fn note(text: String) -> ToolApprovalPreviewLine {
    ToolApprovalPreviewLine { line_type: PreviewLineType::Note, text: JsString::from(text) }
}

fn edit_preview(path: &JsString, hunks: &[EditHunk]) -> ToolApprovalPreview {
    let shown: Vec<HunkLines> = hunks.iter().map(hunk_lines).collect();
    let added = shown.iter().map(|hunk| hunk.added).sum();
    let removed = shown.iter().map(|hunk| hunk.removed).sum();
    let (lines, omitted_lines) = match (hunks, shown.as_slice()) {
        ([hunk], [only]) => {
            let (mut lines, omitted) = bounded(only.lines.clone());
            if hunk.replace_all {
                lines.insert(0, note("Every match in the file".to_owned()));
            }
            (lines, omitted)
        }
        _ => batch_lines(hunks, shown),
    };
    ToolApprovalPreview::File {
        operation: FileOperation::Edit,
        path: path.clone(),
        lines,
        added,
        removed,
        omitted_lines,
    }
}

/// Every edit of a list under its own heading. A long edit is cut, and says so, before a later edit
/// is left out.
fn batch_lines(hunks: &[EditHunk], shown: Vec<HunkLines>) -> (Vec<ToolApprovalPreviewLine>, usize) {
    let total = hunks.len();
    let per_edit = ((BATCH_MAX_LINES - 1) / total).clamp(BATCH_MIN_EDIT_LINES, TOOL_APPROVAL_PREVIEW_MAX_LINES);
    let mut lines = Vec::new();
    let (mut omitted_lines, mut omitted_edits) = (0, 0);
    for (index, (hunk, edit)) in hunks.iter().zip(shown).enumerate() {
        // One line stays free for the count of edits left out.
        if omitted_edits > 0 || lines.len() + per_edit >= BATCH_MAX_LINES {
            omitted_lines += edit.lines.len().max(1);
            omitted_edits += 1;
            continue;
        }
        let every = if hunk.replace_all { ", every match in the file" } else { "" };
        lines.push(note(format!("Edit {} of {total}{every}", index + 1)));
        if edit.added + edit.removed == 0 {
            lines.push(note("No visible change".to_owned()));
            continue;
        }
        // Its heading takes one line, and the note about a cut another.
        let room = if edit.lines.len() < per_edit { per_edit } else { per_edit - 2 };
        let cut = edit.lines.len().saturating_sub(room);
        lines.extend(
            edit.lines
                .into_iter()
                .take(room)
                .map(|line| ToolApprovalPreviewLine { text: preview_text(&line.text), ..line }),
        );
        if cut > 0 {
            lines.push(note(format!("{cut} more lines of this edit not shown")));
        }
    }
    if omitted_edits > 0 {
        lines.push(note(format!("{omitted_edits} more edits not shown")));
    }
    (lines, omitted_lines)
}

fn valid_path(path: Option<&Value>) -> Option<&JsString> {
    path.and_then(Value::as_js_string).filter(|p| !trim(p).is_empty() && length(p) <= MAX_PATH_LENGTH)
}

/// `toolApprovalPreview`: the preview for a coding tool call that needs approval, or `None`
/// when the tool has none or its arguments are not the expected strings.
pub fn tool_approval_preview(tool_name: &str, args: &Value) -> Option<ToolApprovalPreview> {
    let a = args.as_object()?;
    if tool_name == "run_command" {
        let command = a.get("command")?.as_js_string()?;
        return (!trim(command).is_empty()).then(|| ToolApprovalPreview::Command { command: command.clone() });
    }
    let path = valid_path(a.get("path"))?;
    if tool_name == "edit_file" {
        // A call the tool refuses changes nothing, so there is nothing to show.
        return edit_hunks(args).ok().map(|hunks| edit_preview(path, &hunks));
    }
    if tool_name == "write_file"
        && let Some(content) = a.get("content").and_then(Value::as_js_string)
    {
        let lines: Vec<_> = file_lines(content).iter().map(|t| line(PreviewLineType::Added, t)).collect();
        let added = lines.len();
        let (lines, omitted_lines) = bounded(lines);
        return Some(ToolApprovalPreview::File {
            operation: FileOperation::Write,
            path: path.clone(),
            lines,
            added,
            removed: 0,
            omitted_lines,
        });
    }
    None
}

fn count(value: Option<&Value>) -> Option<usize> {
    value.and_then(Value::as_f64).filter(|n| is_safe_integer(*n) && *n >= 0.0).map(|n| n as usize)
}

/// `parseToolApprovalPreview`: validates a preview received over IPC; anything malformed is
/// dropped, never repaired.
pub fn parse_tool_approval_preview(value: &Value) -> Option<ToolApprovalPreview> {
    let v = value.as_object()?;
    let kind = v.get("kind")?.as_str()?;
    if kind == "command" {
        let command = v.get("command")?.as_js_string()?;
        return (!trim(command).is_empty()).then(|| ToolApprovalPreview::Command { command: command.clone() });
    }
    let operation = match (kind, v.get("operation").and_then(Value::as_str)) {
        ("file", Some("edit")) => FileOperation::Edit,
        ("file", Some("write")) => FileOperation::Write,
        _ => return None,
    };
    let path = valid_path(v.get("path"))?;
    let raw_lines = v.get("lines")?.as_array()?;
    let has_notes = raw_lines.iter().any(|entry| entry.get("type").and_then(Value::as_str) == Some("note"));
    let batch = operation == FileOperation::Edit && has_notes;
    if raw_lines.len() > if batch { BATCH_MAX_LINES } else { TOOL_APPROVAL_PREVIEW_MAX_LINES } {
        return None;
    }
    let mut lines = Vec::with_capacity(raw_lines.len());
    for entry in raw_lines {
        let entry = entry.as_object()?;
        let line_type = match entry.get("type").and_then(Value::as_str) {
            Some("context") => PreviewLineType::Context,
            Some("removed") => PreviewLineType::Removed,
            Some("added") => PreviewLineType::Added,
            Some("note") => PreviewLineType::Note,
            _ => return None,
        };
        let text = entry.get("text")?.as_js_string()?;
        lines.push(ToolApprovalPreviewLine { line_type, text: preview_text(text) });
    }
    Some(ToolApprovalPreview::File {
        operation,
        path: path.clone(),
        lines,
        added: count(v.get("added"))?,
        removed: count(v.get("removed"))?,
        omitted_lines: count(v.get("omittedLines"))?,
    })
}
