//! Ports main/services/coding-tools.ts (the parent workspace tool set)
//!
//! `read_file`, `list_dir`, `glob`, `grep`, `edit_file`, `write_file` and
//! `run_command`, confined to one workspace folder. Paths resolve inside the
//! root, symlinks never lead out of it, `.env` files are never read, hook and
//! agent settings are never written, and commands run in the bounded shell
//! with the hardened environment the host passes in.
//!
//! v0.1 scope: commits are plain temp-file-and-rename writes (the pinned
//! root/inode mutator, foreground read workers, subagent tool sets,
//! `share_image`/`generate_image`, `load_tools` and background-job handoff
//! are v0.2).

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;
use aiden_approvals::text::{js_trim, slice_utf16, utf16_len};
use aiden_core::Clock;
use aiden_json::{Value, json};
use regex::Regex;

use crate::bounded_shell::{BoundedShellOptions, run_bounded_shell_command};
use crate::image_save::{describe_image_save, is_image_aspect_ratio};
use crate::seam::{ReplayPolicy, ToolCall, ToolContent, ToolError, ToolResult, ToolSpec};

const MAX_READ_BYTES: usize = 200_000;
const MAX_OUTPUT_CHARS: usize = 20_000;
const MAX_COMMAND_OUTPUT_BYTES: usize = 10 * 1024 * 1024;
const COMMAND_TIMEOUT: Duration = Duration::from_millis(120_000);
const BACKGROUND_STOPPED_NOTE: &str = "Note: background processes from this command that still held the output were stopped 1 s after the command exited. A job started with setsid or as a daemon leaves the command's process group and may still be running. Use background_job to keep something running, or redirect its output (`> file 2>&1 &`).";
const MAX_LIST_ENTRIES: usize = 500;
const MAX_GLOB_MATCHES: usize = 500;
const MAX_SCAN_ENTRIES: usize = 10_000;
const MAX_GREP_MATCHES: usize = 200;
const MAX_GREP_BYTES: usize = 10 * 1024 * 1024;
const MAX_GREP_FILE_BYTES: u64 = 512_000;
const MAX_SEARCH_PATTERN_CHARS: usize = 1_000;
const GREP_BACKTRACK_LIMIT: usize = 1_000_000;
const MAX_EDIT_SOURCE_BYTES: u64 = 64 * 1024 * 1024;
const SKIP_DIRS: [&str; 6] = [".git", "node_modules", "dist", "build", ".next", ".cache"];
const MAX_EXACT_LINE_DIFF_DISTANCE: usize = 2_048;
const MAX_EXACT_LINE_DIFF_LINES: usize = 200_000;

/// `APPROVAL_TOOL_NAMES`.
pub const APPROVAL_TOOL_NAMES: [&str; 3] = ["write_file", "edit_file", "run_command"];
/// `DISCLOSURE_APPROVAL_TOOL_NAMES`.
pub const DISCLOSURE_APPROVAL_TOOL_NAMES: [&str; 3] = ["share_image", "generate_image", "classify"];

/// `PROTECTED_AGENT_CONFIG_WRITE_MESSAGE`.
pub const PROTECTED_AGENT_CONFIG_WRITE_MESSAGE: &str = "File tools cannot change hook or agent settings files (.aiden/hooks.json, .aiden/hooks/, .aiden/agents/, .aiden/WATCHDOG.md, .aiden/workflows/, .claude/settings.json, .claude/settings.local.json, .claude/hooks/, .claude/plugins/, .codex/config.toml, .codex/hooks.json, .codex/hooks/, .aiden/scripts/, anything in or named .git, or Aiden's own hooks/scripts/agent/watchdog/workflow trust stores) because they run commands on this computer or control agent trust. Ask the person to change it in Settings → Hooks or Settings → Subagents, or to edit the file by hand.";

/// `RUN_COMMAND_DESCRIPTION_GUIDANCE`.
pub const RUN_COMMAND_DESCRIPTION_GUIDANCE: &str = "Required. One short, plain-language sentence for someone who does not read code, saying what the command will do and naming the files, folders and websites it touches, e.g. \"Runs the unit tests\" or \"Makes a bf-out folder, points fetch.py at it and runs it\". Be accurate and complete: the person approves the command from this line, and Aiden shows the exact command beside it.";

/// `String(value ?? "?")`.
fn js_string_of(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "?".to_owned(),
        Some(other) => js_string(other),
    }
}

/// ECMAScript `String(value)` for JSON values.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => aiden_json::js_number_to_string(*n),
        Value::String(s) => s.as_str().to_owned(),
        Value::Array(items) => items
            .iter()
            .map(|item| if item.is_null() { String::new() } else { js_string(item) })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// `summarizeToolCall`: the approval disclosure; image prompts stay complete.
pub fn summarize_tool_call(tool_name: &str, args: &Value) -> String {
    let get = |key: &str| args.as_object().and_then(|o| o.get(key));
    let field = |key: &str| js_string_of(get(key));
    match tool_name {
        "write_file" => format!("Create or replace file: {}", field("path")),
        "edit_file" => format!("Edit file: {}", field("path")),
        "run_command" => format!("Run command: {}", field("command")),
        "background_job" => format!("Run in the background: {}", field("command")),
        "generate_image" => {
            let ratio = if is_image_aspect_ratio(get("aspectRatio")) {
                format!(" at {}", field("aspectRatio"))
            } else {
                String::new()
            };
            let save = match get("savePath").and_then(Value::as_str) {
                Some(path) => format!(
                    " {}{}",
                    describe_image_save(path),
                    if get("placeOnCanvas").and_then(Value::as_bool) == Some(true) {
                        " Put the saved image on the design canvas."
                    } else {
                        ""
                    }
                ),
                None => String::new(),
            };
            format!(
                "Send an image prompt to {}/{}{ratio} (may incur charges).{save} Complete prompt (JSON-quoted): {}",
                field("provider"),
                field("model"),
                aiden_json::to_string(&Value::from(field("prompt").as_str())),
            )
        }
        "classify" => format!(
            "Send structured data and questions to {}/{} for classification (may incur charges)",
            field("provider"),
            field("model")
        ),
        "share_image" => format!("Share image in chat: {}", field("path")),
        _ => tool_name.to_owned(),
    }
}

/// A tool's descriptor safe to show or log: name, label, description and schema, never its body.
pub fn safe_tool_descriptor(tool: &ToolSpec) -> Value {
    json!({
        "name": tool.name.as_str(),
        "label": tool.label.as_str(),
        "description": tool.description.as_str(),
        "parameters": tool.parameters.clone(),
    })
}

fn text_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    lines
}

/// `lineChangeCounts`: a shortest line edit script's additions and deletions.
pub fn line_change_counts(before: &str, after: &str) -> (usize, usize) {
    let before_lines = text_lines(before);
    let after_lines = text_lines(after);
    let mut prefix = 0;
    while prefix < before_lines.len() && prefix < after_lines.len() && before_lines[prefix] == after_lines[prefix] {
        prefix += 1;
    }
    let (mut before_end, mut after_end) = (before_lines.len(), after_lines.len());
    while before_end > prefix && after_end > prefix && before_lines[before_end - 1] == after_lines[after_end - 1] {
        before_end -= 1;
        after_end -= 1;
    }
    let old = &before_lines[prefix..before_end];
    let new = &after_lines[prefix..after_end];
    let (n, m) = (old.len(), new.len());
    if n == 0 || m == 0 {
        return (m, n);
    }
    let max_distance = n + m;
    if max_distance > MAX_EXACT_LINE_DIFF_LINES {
        return (m, n);
    }
    let offset = max_distance as isize;
    let mut furthest = vec![0_isize; max_distance * 2 + 1];
    for distance in 0..=max_distance.min(MAX_EXACT_LINE_DIFF_DISTANCE) {
        let d = distance as isize;
        let mut diagonal = -d;
        while diagonal <= d {
            let index = (offset + diagonal) as usize;
            let mut old_index = if diagonal == -d || (diagonal != d && furthest[index - 1] < furthest[index + 1]) {
                furthest[index + 1]
            } else {
                furthest[index - 1] + 1
            };
            let mut new_index = old_index - diagonal;
            while (old_index as usize) < n
                && (new_index as usize) < m
                && old[old_index as usize] == new[new_index as usize]
            {
                old_index += 1;
                new_index += 1;
            }
            furthest[index] = old_index;
            if old_index as usize >= n && new_index as usize >= m {
                return ((distance + m - n) / 2, (distance + n - m) / 2);
            }
            diagonal += 2;
        }
    }
    (m, n)
}

fn fold_segments(candidate: &str) -> Vec<String> {
    let mut segments: Vec<String> = Vec::new();
    for raw in candidate.split(['/', '\\']) {
        match raw {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            _ => segments.push(raw.chars().filter(|c| !is_default_ignorable(*c)).collect::<String>().to_lowercase()),
        }
    }
    segments
}

fn is_default_ignorable(c: char) -> bool {
    matches!(u32::from(c), 0x00AD | 0x034F | 0x061C | 0x115F | 0x1160 | 0x17B4 | 0x17B5 | 0x180B..=0x180F | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x206F | 0x3164 | 0xFE00..=0xFE0F | 0xFEFF | 0xFFA0 | 0xFFF0..=0xFFF8)
}

/// `isProtectedAgentConfigPath` (segment rules; the global trust-store roots are the host's to add).
pub fn is_protected_agent_config_path(candidate: &str) -> bool {
    let segments = fold_segments(candidate);
    if segments.iter().any(|s| s == ".git") {
        return true;
    }
    segments.windows(2).any(|pair| {
        let children: &[&str] = match pair[0].as_str() {
            ".aiden" => &["hooks.json", "hooks", "scripts", "agents", "watchdog.md", "workflows"],
            ".claude" => &["settings.json", "settings.local.json", "hooks", "plugins"],
            ".codex" => &["config.toml", "hooks.json", "hooks"],
            _ => &[],
        };
        children.contains(&pair[1].as_str())
    })
}

/// `isEnvironmentSecretPath`.
pub fn is_environment_secret_path(relative: &str) -> bool {
    relative.split(['/', '\\']).any(|segment| {
        let normalized = segment.to_lowercase();
        normalized == ".env" || (normalized.starts_with(".env.") && normalized != ".env.example")
    })
}

fn err(message: impl Into<String>) -> ToolError {
    ToolError::new(message)
}

fn io_err(error: &std::io::Error) -> ToolError {
    err(error.to_string())
}

fn check_aborted(signal: Option<&AbortSignal>, message: &str) -> Result<(), ToolError> {
    if signal.is_some_and(AbortSignal::aborted) {
        Err(ToolError { message: message.to_owned(), aborted: true })
    } else {
        Ok(())
    }
}

/// The workspace folder the tools are confined to.
#[derive(Clone)]
pub struct Workspace {
    lexical: PathBuf,
    before_write_commit: Option<BeforeWriteCommit>,
}

impl Workspace {
    /// A workspace at `root` (an absolute folder).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { lexical: root.into(), before_write_commit: None }
    }

    fn before_commit(&self, signal: Option<&AbortSignal>, message: &str) -> Result<(), ToolError> {
        if let Some(hook) = &self.before_write_commit {
            hook();
        }
        check_aborted(signal, message)
    }

    fn real_root(&self) -> Result<PathBuf, ToolError> {
        fs::canonicalize(&self.lexical).map_err(|_| err("The workspace folder is no longer available."))
    }

    /// `resolveInRoot`: lexical join, refusing anything that climbs out.
    fn resolve_lexical(&self, supplied: &str) -> Result<PathBuf, ToolError> {
        let mut out = self.lexical.clone();
        let base_depth = out.components().count();
        for component in Path::new(supplied).components() {
            match component {
                Component::RootDir | Component::Prefix(_) => out = PathBuf::from("/"),
                Component::CurDir => {}
                Component::ParentDir => {
                    out.pop();
                }
                Component::Normal(part) => out.push(part),
            }
        }
        if !out.starts_with(&self.lexical) || out.components().count() < base_depth {
            return Err(err(format!("Path \"{supplied}\" is outside the workspace folder.")));
        }
        Ok(out)
    }

    fn assert_inside(&self, root: &Path, resolved: &Path, supplied: &str) -> Result<(), ToolError> {
        if resolved.starts_with(root) {
            Ok(())
        } else {
            Err(err(format!("Path \"{supplied}\" resolves outside the workspace folder.")))
        }
    }

    /// `resolveExistingInRoot`: `(real root, canonical path)`.
    fn resolve_existing(&self, supplied: &str) -> Result<(PathBuf, PathBuf), ToolError> {
        let lexical = self.resolve_lexical(supplied)?;
        let root = self.real_root()?;
        let full = fs::canonicalize(&lexical).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound if fs::symlink_metadata(&lexical).is_ok() => {
                err(format!("Path \"{supplied}\" is a dangling symbolic link."))
            }
            std::io::ErrorKind::NotFound => err(format!("Path \"{supplied}\" does not exist.")),
            _ => io_err(&e),
        })?;
        self.assert_inside(&root, &full, supplied)?;
        Ok((root, full))
    }

    /// `resolveWritableInRoot`: the canonical target, creating in-root parents.
    fn resolve_writable(&self, supplied: &str) -> Result<(PathBuf, PathBuf), ToolError> {
        let lexical = self.resolve_lexical(supplied)?;
        let root = self.real_root()?;
        if let Ok(meta) = fs::symlink_metadata(&lexical)
            && meta.file_type().is_symlink()
        {
            let target = fs::canonicalize(&lexical)
                .map_err(|_| err(format!("Path \"{supplied}\" is a dangling symbolic link.")))?;
            self.assert_inside(&root, &target, supplied)?;
            return Ok((root, target));
        }
        let parent =
            lexical.parent().ok_or_else(|| err(format!("Path \"{supplied}\" is outside the workspace folder.")))?;
        // The nearest existing ancestor must already be inside.
        let mut existing = parent.to_path_buf();
        while fs::symlink_metadata(&existing).is_err() {
            if !existing.pop() {
                break;
            }
        }
        let canonical_existing = fs::canonicalize(&existing).map_err(|e| io_err(&e))?;
        self.assert_inside(&root, &canonical_existing, supplied)?;
        let name = lexical.file_name().ok_or_else(|| err(format!("Path \"{supplied}\" is not a file.")))?;
        let rest = parent.strip_prefix(&existing).unwrap_or(Path::new(""));
        Ok((root, canonical_existing.join(rest).join(name)))
    }
}

fn relative(root: &Path, full: &Path) -> String {
    full.strip_prefix(root).unwrap_or(full).to_string_lossy().replace('\\', "/")
}

fn assert_may_write(supplied: &str, root: &Path, full: &Path) -> Result<(), ToolError> {
    if is_protected_agent_config_path(supplied)
        || is_protected_agent_config_path(&relative(root, full))
        || is_protected_agent_config_path(&full.to_string_lossy())
    {
        return Err(err(PROTECTED_AGENT_CONFIG_WRITE_MESSAGE));
    }
    Ok(())
}

fn reject_environment_secret(root: &Path, full: &Path) -> Result<(), ToolError> {
    if is_environment_secret_path(&relative(root, full)) {
        return Err(err("Reading .env files is disabled to keep workspace secrets out of model context."));
    }
    Ok(())
}

fn read_bounded(full: &Path, max: usize) -> Result<(Vec<u8>, bool), ToolError> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32 | rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(full)
        .map_err(|e| io_err(&e))?;
    let meta = file.metadata().map_err(|e| io_err(&e))?;
    if !meta.is_file() {
        return Err(err("The requested path is not a regular file."));
    }
    let mut buffer = Vec::with_capacity(max.min(meta.len() as usize) + 1);
    file.take(max as u64 + 1).read_to_end(&mut buffer).map_err(|e| io_err(&e))?;
    let truncated = buffer.len() > max;
    buffer.truncate(max);
    Ok((buffer, truncated))
}

/// Decodes like a `StringDecoder`: invalid bytes become U+FFFD; a held-back tail is dropped when cut.
fn decode_utf8(bytes: &[u8], cut: bool) -> String {
    let mut end = bytes.len();
    if cut
        && let Err(error) = std::str::from_utf8(bytes)
        && error.error_len().is_none()
    {
        end = error.valid_up_to();
    }
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn truncate_chars(text: &str, max: usize) -> String {
    if utf16_len(text) <= max {
        return text.to_owned();
    }
    let marker = "\n… [truncated]";
    format!("{}{marker}", slice_utf16(text, max.saturating_sub(utf16_len(marker))))
}

fn format_bounded(lines: &[String], empty: &str, warnings: &[String]) -> String {
    let body = if lines.is_empty() { empty.to_owned() } else { lines.join("\n") };
    if warnings.is_empty() {
        return truncate_chars(&body, MAX_OUTPUT_CHARS);
    }
    let suffix = format!("\n{}", warnings.join("\n"));
    if utf16_len(&body) + utf16_len(&suffix) <= MAX_OUTPUT_CHARS {
        return format!("{body}{suffix}");
    }
    let marker = "\n… [output truncated]";
    let limit = MAX_OUTPUT_CHARS.saturating_sub(utf16_len(&suffix) + utf16_len(marker));
    format!("{}{marker}{suffix}", slice_utf16(&body, limit))
}

/// Writes through a temp file in the same folder, then renames over the target.
fn commit_write(full: &Path, bytes: &[u8], mode: Option<u32>) -> Result<(), ToolError> {
    let parent = full.parent().ok_or_else(|| err("The workspace write could not be completed safely."))?;
    fs::create_dir_all(parent).map_err(|e| io_err(&e))?;
    let name = full.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let temp = parent.join(format!(".{name}.aiden-{}.tmp", std::process::id()));
    let result = (|| {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(mode.unwrap_or(0o644)).open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, full)
    })();
    if result.is_err() {
        fs::remove_file(&temp).ok();
    }
    result.map_err(|e| io_err(&e))
}

fn mutation_result(
    text: String,
    before: &str,
    after: &str,
    relative_path: &str,
    operation: &str,
    bytes: usize,
) -> ToolResult {
    let (additions, deletions) = line_change_counts(before, after);
    ToolResult {
        content: vec![ToolContent::Text(text)],
        structured_content: None,
        details: json!({
            "kind": "file_line_changes",
            "version": 1,
            "additions": additions,
            "deletions": deletions,
            "producedFile": {"relativePath": relative_path, "operation": operation, "bytes": bytes},
        }),
    }
}

fn string_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, ToolError> {
    args.as_object()
        .and_then(|o| o.get(key))
        .and_then(Value::as_str)
        .ok_or_else(|| err(format!("{key}: must be a string")))
}

fn optional_string_arg<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, ToolError> {
    match args.as_object().and_then(|o| o.get(key)) {
        None => Ok(None),
        Some(value) => value.as_str().map(Some).ok_or_else(|| err(format!("{key}: must be a string"))),
    }
}

fn read_file(ws: &Workspace, call: &ToolCall, signal: Option<&AbortSignal>) -> Result<ToolResult, ToolError> {
    let p = string_arg(&call.arguments, "path")?;
    check_aborted(signal, "File read cancelled.")?;
    let (root, full) = ws.resolve_existing(p)?;
    reject_environment_secret(&root, &full)?;
    let (buffer, truncated) = read_bounded(&full, MAX_READ_BYTES)?;
    let text = decode_utf8(&buffer, truncated);
    Ok(ToolResult::text(if truncated {
        format!("{text}\n… [truncated]")
    } else if text.is_empty() {
        "[empty file]".to_owned()
    } else {
        text
    }))
}

fn write_file(ws: &Workspace, call: &ToolCall, signal: Option<&AbortSignal>) -> Result<ToolResult, ToolError> {
    let p = string_arg(&call.arguments, "path")?;
    let content = string_arg(&call.arguments, "content")?;
    let (root, full) = ws.resolve_writable(p)?;
    assert_may_write(p, &root, &full)?;
    let existing = match fs::symlink_metadata(&full) {
        Ok(meta) if meta.is_file() => Some((fs::read(&full).map_err(|e| io_err(&e))?, meta.permissions().mode())),
        Ok(_) => return Err(err(format!("Path \"{p}\" is not a regular file."))),
        Err(_) => None,
    };
    ws.before_commit(signal, "File write cancelled.")?;
    let before = existing.as_ref().map(|(bytes, _)| String::from_utf8_lossy(bytes).into_owned()).unwrap_or_default();
    commit_write(&full, content.as_bytes(), existing.as_ref().map(|(_, mode)| *mode))?;
    Ok(mutation_result(
        format!("Wrote {} chars to {p}.", utf16_len(content)),
        &before,
        content,
        &relative(&root, &full),
        "written",
        content.len(),
    ))
}

fn edit_file(ws: &Workspace, call: &ToolCall, signal: Option<&AbortSignal>) -> Result<ToolResult, ToolError> {
    let p = string_arg(&call.arguments, "path")?;
    let old = string_arg(&call.arguments, "old_string")?;
    let new = string_arg(&call.arguments, "new_string")?;
    let (root, full) = ws.resolve_existing(p)?;
    assert_may_write(p, &root, &full)?;
    let file: File = OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32 | rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(&full)
        .map_err(|e| io_err(&e))?;
    let meta = file.metadata().map_err(|e| io_err(&e))?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(err(format!("Path \"{p}\" is not an exclusively linked regular file.")));
    }
    if meta.len() > MAX_EDIT_SOURCE_BYTES {
        return Err(err(format!(
            "{p} is larger than edit_file's 64 MiB limit; use write_file or run_command for files this large."
        )));
    }
    let mut source = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_EDIT_SOURCE_BYTES + 1).read_to_end(&mut source).map_err(|e| io_err(&e))?;
    if source.len() as u64 > MAX_EDIT_SOURCE_BYTES {
        return Err(err(format!(
            "{p} is larger than edit_file's 64 MiB limit; use write_file or run_command for files this large."
        )));
    }
    if old.is_empty() {
        return Err(err("old_string must not be empty."));
    }
    let original = String::from_utf8(source).map_err(|_| {
        err(format!("edit_file only edits valid UTF-8 text files; {p} contains bytes that are not UTF-8."))
    })?;
    check_aborted(signal, "File edit cancelled.")?;
    let count = original.matches(old).count();
    if count == 0 {
        return Err(err(format!("old_string not found in {p}.")));
    }
    if count > 1 {
        return Err(err(format!("old_string is not unique in {p} ({count} matches). Add more context.")));
    }
    ws.before_commit(signal, "File edit cancelled.")?;
    let updated = original.replacen(old, new, 1);
    commit_write(&full, updated.as_bytes(), Some(meta.permissions().mode()))?;
    Ok(mutation_result(format!("Edited {p}."), &original, &updated, &relative(&root, &full), "edited", updated.len()))
}

fn list_dir(ws: &Workspace, call: &ToolCall, signal: Option<&AbortSignal>) -> Result<ToolResult, ToolError> {
    let p = optional_string_arg(&call.arguments, "path")?.unwrap_or(".");
    check_aborted(signal, "Directory read cancelled.")?;
    let (_, full) = ws.resolve_existing(p)?;
    let mut lines = Vec::new();
    let mut warnings = Vec::new();
    for entry in fs::read_dir(&full).map_err(|e| io_err(&e))?.take(MAX_SCAN_ENTRIES) {
        let entry = entry.map_err(|e| io_err(&e))?;
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        lines.push(format!("{}  {}", if is_dir { "dir " } else { "file" }, entry.file_name().to_string_lossy()));
    }
    lines.sort();
    if lines.len() > MAX_LIST_ENTRIES {
        lines.truncate(MAX_LIST_ENTRIES);
        warnings.push(format!("… [truncated at {MAX_LIST_ENTRIES} entries]"));
    }
    Ok(ToolResult::text(format_bounded(&lines, "[empty directory]", &warnings)))
}

fn validate_pattern(pattern: &str) -> Result<(), ToolError> {
    if pattern.chars().count() > MAX_SEARCH_PATTERN_CHARS {
        return Err(err(format!("Pattern exceeds {MAX_SEARCH_PATTERN_CHARS} characters.")));
    }
    Ok(())
}

/// A glob as an anchored regex over `/`-separated relative paths.
fn glob_regex(pattern: &str) -> Result<Regex, ToolError> {
    let mut out = String::from("^");
    let chars: Vec<char> = pattern.trim_start_matches("./").chars().collect();
    let mut i = 0;
    let mut braces = 0_usize;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '*' if chars.get(i + 1) == Some(&'*') => {
                i += 1;
                if chars.get(i + 1) == Some(&'/') {
                    i += 1;
                    out.push_str("(?:[^/]*/)*");
                } else {
                    out.push_str(".*");
                }
            }
            '*' => out.push_str("[^/]*"),
            '?' => out.push_str("[^/]"),
            '{' => {
                braces += 1;
                out.push_str("(?:");
            }
            '}' if braces > 0 => {
                braces -= 1;
                out.push(')');
            }
            ',' if braces > 0 => out.push('|'),
            '[' => {
                let close = chars[i + 1..].iter().position(|c| *c == ']').map(|p| p + i + 1);
                match close {
                    Some(end) => {
                        let inner: String = chars[i + 1..end].iter().collect();
                        let inner = inner.strip_prefix('!').map_or(inner.clone(), |rest| format!("^{rest}"));
                        out.push('[');
                        out.push_str(&inner.replace('\\', "\\\\"));
                        out.push(']');
                        i = end;
                    }
                    None => out.push_str("\\["),
                }
            }
            _ => out.push_str(&regex::escape(&c.to_string())),
        }
        i += 1;
    }
    out.push('$');
    Regex::new(&out).map_err(|_| err("Invalid glob pattern."))
}

fn sorted_entries(dir: &Path) -> Vec<fs::DirEntry> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(fs::DirEntry::file_name);
    entries.reverse();
    entries
}

/// In-root depth-first walk in name order: no dot entries, no dependency folders, no links out
/// of the root. `visit` returns `false` to stop; the result is `false` when `limit` entries ran out.
fn walk(root: &Path, start: &Path, limit: usize, mut visit: impl FnMut(&Path, &fs::Metadata) -> bool) -> bool {
    // Each frame holds a folder's remaining entries, last-first, so `pop` yields name order.
    let mut stack = vec![sorted_entries(start)];
    let mut seen = 0_usize;
    while let Some(frame) = stack.last_mut() {
        let Some(entry) = frame.pop() else {
            stack.pop();
            continue;
        };
        seen += 1;
        if seen > limit {
            return false;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if meta.file_type().is_symlink() {
            // A link counts only when it stays inside the root, and is never descended.
            if !fs::canonicalize(&path).is_ok_and(|t| t.starts_with(root)) {
                continue;
            }
            let Ok(target) = fs::metadata(&path) else { continue };
            if target.is_file() && !visit(&path, &target) {
                return true;
            }
            continue;
        }
        if meta.is_dir() {
            if SKIP_DIRS.contains(&name.as_str()) {
                continue;
            }
            if !visit(&path, &meta) {
                return true;
            }
            stack.push(sorted_entries(&path));
        } else if meta.is_file() && !visit(&path, &meta) {
            return true;
        }
    }
    true
}

fn glob(ws: &Workspace, call: &ToolCall, signal: Option<&AbortSignal>) -> Result<ToolResult, ToolError> {
    let pattern = string_arg(&call.arguments, "pattern")?;
    check_aborted(signal, "File search cancelled.")?;
    validate_pattern(pattern)?;
    let matcher = glob_regex(pattern)?;
    let root = ws.real_root()?;
    let mut matches = Vec::new();
    let mut warnings = Vec::new();
    let complete = walk(&root, &root, MAX_SCAN_ENTRIES, |path, _| {
        let rel = relative(&root, path);
        if matcher.is_match(&rel) && !is_environment_secret_path(&rel) {
            if matches.len() == MAX_GLOB_MATCHES {
                warnings.push(format!("… [truncated at {MAX_GLOB_MATCHES} matches]"));
                return false;
            }
            matches.push(rel);
        }
        !signal.is_some_and(AbortSignal::aborted)
    });
    check_aborted(signal, "File search cancelled.")?;
    if !complete {
        warnings.push(format!("… [search incomplete: stopped after {MAX_SCAN_ENTRIES} entries]"));
    }
    matches.sort();
    Ok(ToolResult::text(format_bounded(&matches, "[no matches]", &warnings)))
}

fn grep(ws: &Workspace, call: &ToolCall, signal: Option<&AbortSignal>) -> Result<ToolResult, ToolError> {
    let pattern = string_arg(&call.arguments, "pattern")?;
    let p = optional_string_arg(&call.arguments, "path")?.unwrap_or(".");
    check_aborted(signal, "File search cancelled.")?;
    validate_pattern(pattern)?;
    // JavaScript-style patterns (lookaround, backreferences) with a bounded backtracking budget.
    let matcher = fancy_regex::RegexBuilder::new(pattern)
        .backtrack_limit(GREP_BACKTRACK_LIMIT)
        .build()
        .map_err(|e| err(format!("Invalid regular expression: {e}")))?;
    let (root, start) = ws.resolve_existing(p)?;
    let mut out = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut bytes = 0_usize;
    let mut scan = |path: &Path, meta: &fs::Metadata| -> bool {
        if signal.is_some_and(AbortSignal::aborted) {
            return false;
        }
        if !meta.is_file() {
            return true;
        }
        let rel = relative(&root, path);
        if is_environment_secret_path(&rel) {
            return true;
        }
        if meta.len() > MAX_GREP_FILE_BYTES {
            let note = "… [search incomplete: oversized files skipped]".to_owned();
            if !warnings.contains(&note) {
                warnings.push(note);
            }
            return true;
        }
        let Ok(content) = fs::read(path) else { return true };
        bytes += content.len();
        if bytes > MAX_GREP_BYTES {
            warnings.push(format!("… [scan stopped after {MAX_GREP_BYTES} bytes]"));
            return false;
        }
        let text = String::from_utf8_lossy(&content);
        for (index, line) in text.split('\n').enumerate() {
            if matcher.is_match(line).unwrap_or(false) {
                if out.len() == MAX_GREP_MATCHES {
                    warnings.push(format!("… [truncated at {MAX_GREP_MATCHES} matches]"));
                    return false;
                }
                out.push(format!("{rel}:{}: {}", index + 1, slice_utf16(js_trim(line), 200)));
            }
        }
        true
    };
    match fs::symlink_metadata(&start) {
        Ok(meta) if meta.is_file() => {
            scan(&start, &meta);
        }
        _ => {
            walk(&root, &start, MAX_SCAN_ENTRIES, &mut scan);
        }
    }
    check_aborted(signal, "File search cancelled.")?;
    Ok(ToolResult::text(format_bounded(&out, "[no matches]", &warnings)))
}

/// `runCommandEnv`: the host's hardened environment, with a device shim folder ahead of `PATH`.
/// Without a prefix (or with an empty one) the environment is returned unchanged.
pub fn run_command_env(base: &[(String, String)], path_prefix: Option<&str>) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = base.to_vec();
    let Some(prefix) = path_prefix.filter(|p| !p.is_empty()) else { return env };
    match env.iter_mut().find(|(k, _)| k == "PATH") {
        Some((_, value)) => *value = format!("{prefix}:{value}"),
        None => env.push(("PATH".to_owned(), prefix.to_owned())),
    }
    env
}

/// `boundedToolOutput` without a retained-output sink: the middle is cut.
fn bounded_tool_output(text: &str, limit: usize) -> String {
    let total = utf16_len(text);
    if total <= limit {
        return text.to_owned();
    }
    let marker = |omitted: usize| {
        format!(
            "\n[Output truncated: {omitted} of {total} characters omitted from the middle; no retained output available.]\n"
        )
    };
    let budget = limit.saturating_sub(utf16_len(&marker(total)));
    let head = budget.div_ceil(2);
    let tail = budget - head;
    let units: Vec<u16> = text.encode_utf16().collect();
    let head_text = String::from_utf16_lossy(&units[..head]);
    let tail_text = String::from_utf16_lossy(&units[units.len() - tail..]);
    format!("{head_text}{}{tail_text}", marker(total - head - tail))
}

/// Called after a write's checks and before it commits (tests revoke the call here).
pub type BeforeWriteCommit = Arc<dyn Fn() + Send + Sync>;

/// What the tools need from the host.
#[derive(Clone)]
pub struct CodingToolsOptions {
    /// The hardened environment (Aiden's own credentials already removed).
    pub env: Vec<(String, String)>,
    /// A device shim folder ahead of `PATH`, read per command so a revoke drops it from the next one.
    pub path_prefix: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    /// Deadline per command.
    pub timeout: Duration,
    /// Clock.
    pub clock: Arc<dyn Clock>,
    /// `beforeWriteCommit`.
    pub before_write_commit: Option<BeforeWriteCommit>,
}

impl CodingToolsOptions {
    /// Options with the default deadline and no extra `PATH` entries.
    pub fn new(env: Vec<(String, String)>, clock: Arc<dyn Clock>) -> Self {
        Self { env, path_prefix: Arc::new(|| None), timeout: COMMAND_TIMEOUT, clock, before_write_commit: None }
    }
}

fn run_command(
    ws: &Workspace,
    options: &CodingToolsOptions,
    call: &ToolCall,
    signal: Option<&AbortSignal>,
) -> Result<ToolResult, ToolError> {
    let command = string_arg(&call.arguments, "command")?;
    match call.arguments.as_object().and_then(|o| o.get("description")) {
        None => {
            return Err(err(format!(
                "Validation failed for tool \"run_command\":\n  - description: missing. {RUN_COMMAND_DESCRIPTION_GUIDANCE}"
            )));
        }
        Some(value) if value.as_str().is_none_or(|d| d.chars().all(char::is_whitespace)) => {
            return Err(err(format!(
                "Validation failed for tool \"run_command\":\n  - description: must be a plain-language sentence. {RUN_COMMAND_DESCRIPTION_GUIDANCE}"
            )));
        }
        Some(_) => {}
    }
    check_aborted(signal, "Command cancelled.")?;
    ws.real_root()?;
    let result = run_bounded_shell_command(&BoundedShellOptions {
        command: command.to_owned(),
        cwd: ws.lexical.clone(),
        env: run_command_env(&options.env, (options.path_prefix)().as_deref()),
        timeout: options.timeout,
        max_output_bytes: MAX_COMMAND_OUTPUT_BYTES,
        signal: signal.cloned(),
        input: None,
        clock: Arc::clone(&options.clock),
    })
    .map_err(|e| err(e.to_string()))?;
    if result.aborted {
        return Err(ToolError { message: "Command cancelled.".to_owned(), aborted: true });
    }
    let untracked = result
        .leftover_process_group
        .map(|pgid| format!("[Processes this command started are still running. To stop them: kill -- -{pgid}]"));
    let parts: Vec<&str> = [Some(result.stdout.as_str()), Some(result.stderr.as_str()), untracked.as_deref()]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();
    let output = js_trim(&parts.join("\n")).to_owned();
    let combined = if result.background_stopped {
        [output.as_str(), BACKGROUND_STOPPED_NOTE]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    } else {
        output
    };
    if result.exit_code == Some(0) && !result.timed_out && !result.output_limit_exceeded {
        let text = if combined.is_empty() { "[no output]".to_owned() } else { combined };
        return Ok(ToolResult::text(bounded_tool_output(&text, MAX_OUTPUT_CHARS)));
    }
    let reason = if result.timed_out {
        "Command timed out.".to_owned()
    } else if result.output_limit_exceeded {
        "Command exceeded the output limit.".to_owned()
    } else {
        format!("Command exited with error (code {}).", result.exit_code.map_or("?".to_owned(), |c| c.to_string()))
    };
    let text = if combined.is_empty() { reason } else { format!("{reason}\n{combined}") };
    Err(err(bounded_tool_output(&text, MAX_OUTPUT_CHARS)))
}

fn path_param() -> Value {
    json!({"type": "string", "description": "File path relative to the workspace folder."})
}

fn spec(
    name: &str,
    label: &str,
    description: &str,
    parameters: Value,
    replay: ReplayPolicy,
    execute: crate::seam::Execute,
) -> ToolSpec {
    let mut tool = ToolSpec::new(name, execute);
    tool.label = label.to_owned();
    tool.description = description.to_owned();
    tool.parameters = parameters;
    tool.replay = Some(replay);
    tool
}

/// `buildCodingTools`: the parent tool set for one workspace folder, in the TS order.
pub fn build_coding_tools(root: impl Into<PathBuf>, options: CodingToolsOptions) -> Vec<ToolSpec> {
    let ws = Arc::new(Workspace { lexical: root.into(), before_write_commit: options.before_write_commit.clone() });
    let bind =
        |f: fn(&Workspace, &ToolCall, Option<&AbortSignal>) -> Result<ToolResult, ToolError>| -> crate::seam::Execute {
            let ws = Arc::clone(&ws);
            Arc::new(move |call, signal| f(&ws, call, signal))
        };
    let run = {
        let ws = Arc::clone(&ws);
        Arc::new(move |call: &ToolCall, signal: Option<&AbortSignal>| run_command(&ws, &options, call, signal))
    };
    vec![
        spec(
            "read_file",
            "Read File",
            "Read a UTF-8 text file from the workspace folder. Paths are relative to the folder root.",
            json!({"type": "object", "required": ["path"], "properties": {"path": path_param()}}),
            ReplayPolicy::Safe,
            bind(read_file),
        ),
        spec(
            "list_dir",
            "List Directory",
            "List the entries of a directory in the workspace folder.",
            json!({"type": "object", "properties": {"path": {"type": "string", "description": "Directory relative to the workspace folder (default root)."}}}),
            ReplayPolicy::Safe,
            bind(list_dir),
        ),
        spec(
            "glob",
            "Find Files",
            "Find files in the workspace folder matching a glob pattern, e.g. \"src/**/*.ts\". Large searches return an incomplete-result notice.",
            json!({"type": "object", "required": ["pattern"], "properties": {"pattern": {"type": "string", "maxLength": 1000, "description": "Glob pattern relative to the workspace folder."}}}),
            ReplayPolicy::Safe,
            bind(glob),
        ),
        spec(
            "grep",
            "Search Files",
            "Search the workspace folder for lines matching a JavaScript regular expression. Returns file:line: match, capped at 200 hits. Large searches return an incomplete-result notice.",
            json!({"type": "object", "required": ["pattern"], "properties": {
                "pattern": {"type": "string", "maxLength": 1000, "description": "JavaScript regular expression to search for."},
                "path": {"type": "string", "description": "Subdirectory to limit the search to (default root)."},
            }}),
            ReplayPolicy::Safe,
            bind(grep),
        ),
        spec(
            "edit_file",
            "Edit File",
            "Replace an exact substring in an existing file. old_string must appear exactly once; use enough surrounding context to make it unique.",
            json!({"type": "object", "required": ["path", "old_string", "new_string"], "properties": {
                "path": path_param(),
                "old_string": {"type": "string", "description": "Exact text to replace (must be unique in the file)."},
                "new_string": {"type": "string", "description": "Replacement text."},
            }}),
            ReplayPolicy::Never,
            bind(edit_file),
        ),
        spec(
            "write_file",
            "Write File",
            "Create or overwrite a text file in the workspace folder with the given content. Creates parent directories as needed.",
            json!({"type": "object", "required": ["path", "content"], "properties": {
                "path": path_param(),
                "content": {"type": "string", "description": "Full file content to write."},
            }}),
            ReplayPolicy::Never,
            bind(write_file),
        ),
        spec(
            "run_command",
            "Run Command",
            "Run a shell command with the workspace folder as the working directory. Returns combined stdout/stderr (capped). Use for builds, tests, git, package managers, etc.",
            json!({"type": "object", "required": ["command", "description"], "properties": {
                "command": {"type": "string", "description": "The shell command to run."},
                "description": {"type": "string", "pattern": "\\S", "description": RUN_COMMAND_DESCRIPTION_GUIDANCE},
            }}),
            ReplayPolicy::Never,
            run,
        ),
    ]
}

/// The default deadline for `run_command`.
pub const DEFAULT_COMMAND_TIMEOUT: Duration = COMMAND_TIMEOUT;
