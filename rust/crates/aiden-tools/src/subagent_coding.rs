//! Subagent confined read/search coding tools (`buildSubagentCodingTools` in
//! `main/services/coding-tools.ts`).
//!
//! Positive allowlist (`read_file`, `list_dir`, `glob`, `grep` only — excluded tools are never
//! constructed), pinned root identity verified on every step, `O_NOFOLLOW | O_NONBLOCK` reads so
//! FIFOs never hang, credential path and private-key header exclusion, linear-time RE2/glob
//! matchers, deterministic collection/traversal/text bounds, and safe error redaction that never
//! leaks the canonical or lexical workspace path.

use std::collections::VecDeque;
use std::fs::{self, Metadata, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use aiden_approvals::coordinator::AbortSignal;
use aiden_approvals::text::{slice_utf16, utf16_len};
use aiden_core::{Clock, SystemClock};
use aiden_json::{Value, json};
use regex::Regex;

use crate::model_file_policy::{ProtectedPathFinalKind, contains_private_key_material, is_protected_credential_path};
use crate::seam::{ReplayPolicy, ToolCall, ToolError, ToolResult, ToolSpec};

const MAX_READ_BYTES: usize = 200_000;
const MAX_OUTPUT_CHARS: usize = 20_000;
const MAX_LIST_ENTRIES: usize = 500;
const MAX_LIST_SCAN_ENTRIES: usize = 10_000;
const MAX_GLOB_MATCHES: usize = 500;
const MAX_GLOB_ENTRIES: usize = 10_000;
const MAX_GREP_MATCHES: usize = 200;
const MAX_GREP_ENTRIES: usize = 10_000;
const MAX_GREP_BYTES: usize = 10 * 1024 * 1024;
const MAX_GREP_FILE_BYTES: usize = 512_000;
const MAX_GREP_DURATION_MS: u64 = 5_000;
const MAX_SEARCH_PATTERN_CHARS: usize = 1_000;
const SKIP_DIRS: [&str; 6] = [".git", "node_modules", "dist", "build", ".next", ".cache"];
const SAFE_FAILURE_MESSAGE: &str = "The requested workspace operation could not be completed safely.";
const CREDENTIAL_DISABLED_MESSAGE: &str =
    "Reading credential files is disabled to keep workspace secrets out of model context.";
const ROOT_CHANGED_MESSAGE: &str = "The authorized workspace root changed.";

/// Tools permitted by [`build_subagent_coding_tools`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubagentToolName {
    ReadFile,
    ListDir,
    Glob,
    Grep,
}

/// Observer callback invoked with a path during subagent coding-tool operations.
pub type SubagentPathHook = Arc<dyn Fn(&Path) + Send + Sync>;

/// Optional test/scheduling observer matching `WorkspaceRootGuard["testObserver"]`.
#[derive(Clone, Default)]
pub struct SubagentCodingObserver {
    /// Fired before a verified directory is opened.
    pub before_directory_open: Option<SubagentPathHook>,
    /// Fired after a verified directory is opened, before post-open root validation.
    pub after_directory_open: Option<SubagentPathHook>,
    /// Fired before an individual entry is accessed during recursive search.
    pub before_entry_access: Option<SubagentPathHook>,
}

#[derive(Clone)]
struct PinnedSubagentRoot {
    lexical: PathBuf,
    canonical: PathBuf,
    dev: u64,
    ino: u64,
    observer: SubagentCodingObserver,
}

#[derive(Debug)]
enum SubagentOpError {
    Aborted(String),
    Io,
    Safe(String),
}

impl SubagentOpError {
    fn into_tool_error(self, ws: &PinnedSubagentRoot, signal: Option<&AbortSignal>) -> ToolError {
        if signal.is_some_and(AbortSignal::aborted) {
            let reason = match self {
                Self::Aborted(msg) => msg,
                _ => "Subagent workspace operation cancelled.".to_owned(),
            };
            return ToolError { message: reason, aborted: true };
        }
        match self {
            Self::Aborted(msg) => ToolError { message: msg, aborted: true },
            Self::Io => ToolError::new(SAFE_FAILURE_MESSAGE),
            Self::Safe(msg) => {
                let lex = ws.lexical.to_string_lossy();
                let can = ws.canonical.to_string_lossy();
                if (!lex.is_empty() && msg.contains(lex.as_ref())) || (!can.is_empty() && msg.contains(can.as_ref())) {
                    ToolError::new(SAFE_FAILURE_MESSAGE)
                } else {
                    ToolError::new(msg)
                }
            }
        }
    }
}

fn check_aborted(signal: Option<&AbortSignal>, message: &str) -> Result<(), SubagentOpError> {
    if signal.is_some_and(AbortSignal::aborted) {
        return Err(SubagentOpError::Aborted(message.to_owned()));
    }
    Ok(())
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn pin_subagent_root(root: &Path, observer: SubagentCodingObserver) -> Result<PinnedSubagentRoot, ToolError> {
    let lexical = normalize_lexical(root);
    let canonical = fs::canonicalize(&lexical).map_err(|_| ToolError::new(SAFE_FAILURE_MESSAGE))?;
    let meta = fs::metadata(&canonical).map_err(|_| ToolError::new(SAFE_FAILURE_MESSAGE))?;
    if !meta.is_dir() {
        return Err(ToolError::new("Workspace root is not a directory."));
    }
    Ok(PinnedSubagentRoot { lexical, canonical, dev: meta.dev(), ino: meta.ino(), observer })
}

fn verify_workspace_root(ws: &PinnedSubagentRoot, signal: Option<&AbortSignal>) -> Result<PathBuf, SubagentOpError> {
    check_aborted(signal, "Workspace verification cancelled.")?;
    let lmeta =
        fs::symlink_metadata(&ws.lexical).map_err(|_| SubagentOpError::Safe(ROOT_CHANGED_MESSAGE.to_owned()))?;
    if lmeta.file_type().is_symlink() || !lmeta.is_dir() {
        return Err(SubagentOpError::Safe(ROOT_CHANGED_MESSAGE.to_owned()));
    }
    let current = fs::canonicalize(&ws.lexical).map_err(|_| SubagentOpError::Safe(ROOT_CHANGED_MESSAGE.to_owned()))?;
    if current != ws.canonical {
        return Err(SubagentOpError::Safe(ROOT_CHANGED_MESSAGE.to_owned()));
    }
    let meta = fs::metadata(&current).map_err(|_| SubagentOpError::Safe(ROOT_CHANGED_MESSAGE.to_owned()))?;
    if !meta.is_dir() || meta.dev() != ws.dev || meta.ino() != ws.ino {
        return Err(SubagentOpError::Safe(ROOT_CHANGED_MESSAGE.to_owned()));
    }
    Ok(current)
}

fn resolve_in_root(root: &Path, supplied: &str) -> Result<PathBuf, SubagentOpError> {
    if supplied.contains('\0') {
        return Err(SubagentOpError::Safe(format!("Path \"{supplied}\" contains a null byte.")));
    }
    let candidate = if Path::new(supplied).is_absolute() {
        normalize_lexical(Path::new(supplied))
    } else {
        normalize_lexical(&root.join(supplied))
    };
    if !candidate.starts_with(root) {
        return Err(SubagentOpError::Safe(format!("Path \"{supplied}\" resolves outside the workspace folder.")));
    }
    Ok(candidate)
}

fn assert_real_path_in_root(real_root: &Path, real_path: &Path, supplied: &str) -> Result<PathBuf, SubagentOpError> {
    if !real_path.starts_with(real_root) {
        return Err(SubagentOpError::Safe(format!("Path \"{supplied}\" resolves outside the workspace folder.")));
    }
    Ok(real_path.to_path_buf())
}

fn relative_posix(root: &Path, full: &Path) -> String {
    full.strip_prefix(root)
        .unwrap_or(full)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn same_file(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

fn reject_protected_credential(
    real_root: &Path,
    full_path: &Path,
    supplied_path: &str,
    final_kind: ProtectedPathFinalKind,
) -> Result<(), SubagentOpError> {
    let rel = relative_posix(real_root, full_path);
    if is_protected_credential_path(supplied_path, final_kind) || is_protected_credential_path(&rel, final_kind) {
        return Err(SubagentOpError::Safe(CREDENTIAL_DISABLED_MESSAGE.to_owned()));
    }
    Ok(())
}

fn truncate_chars(text: &str, max: usize) -> String {
    if utf16_len(text) <= max {
        return text.to_owned();
    }
    let marker = "\n… [truncated]";
    format!("{}{marker}", slice_utf16(text, max.saturating_sub(utf16_len(marker))))
}

fn format_bounded_search_result(lines: &[String], empty: &str, warnings: &[String]) -> String {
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

fn read_bounded_verified_file(
    ws: &PinnedSubagentRoot,
    real_root: &Path,
    lexical_path: &Path,
    supplied_path: &str,
    max_bytes: usize,
    signal: Option<&AbortSignal>,
) -> Result<(Vec<u8>, bool), SubagentOpError> {
    check_aborted(signal, "File read cancelled.")?;
    verify_workspace_root(ws, signal)?;
    let initial_real = fs::canonicalize(lexical_path).map_err(|_| SubagentOpError::Io)?;
    assert_real_path_in_root(real_root, &initial_real, supplied_path)?;
    reject_protected_credential(real_root, &initial_real, supplied_path, ProtectedPathFinalKind::File)?;

    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32 | rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(lexical_path)
        .map_err(|_| SubagentOpError::Io)?;

    verify_workspace_root(ws, signal)?;
    let verified_real = fs::canonicalize(lexical_path).map_err(|_| SubagentOpError::Io)?;
    assert_real_path_in_root(real_root, &verified_real, supplied_path)?;
    reject_protected_credential(real_root, &verified_real, supplied_path, ProtectedPathFinalKind::File)?;

    let opened_meta = file.metadata().map_err(|_| SubagentOpError::Io)?;
    let verified_meta = fs::metadata(&verified_real).map_err(|_| SubagentOpError::Io)?;
    if !opened_meta.is_file() || !verified_meta.is_file() {
        return Err(SubagentOpError::Safe(format!("Path \"{supplied_path}\" is not a regular file.")));
    }
    if !same_file(&opened_meta, &verified_meta) {
        return Err(SubagentOpError::Safe(format!("Path \"{supplied_path}\" changed while it was being opened.")));
    }

    let mut buffer = Vec::with_capacity(max_bytes.saturating_add(1).min(256 * 1024));
    let mut chunk = vec![0_u8; 64 * 1024];
    while buffer.len() <= max_bytes {
        check_aborted(signal, "File read cancelled.")?;
        let want = (max_bytes + 1 - buffer.len()).min(chunk.len());
        let n = file.read(&mut chunk[..want]).map_err(|_| SubagentOpError::Io)?;
        if n == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..n]);
    }
    check_aborted(signal, "File read cancelled.")?;
    verify_workspace_root(ws, signal)?;
    let truncated = buffer.len() > max_bytes;
    if truncated {
        buffer.truncate(max_bytes);
    }
    if contains_private_key_material(&buffer) {
        return Err(SubagentOpError::Safe(CREDENTIAL_DISABLED_MESSAGE.to_owned()));
    }
    Ok((buffer, truncated))
}

struct VerifiedEntry {
    name: String,
    is_dir: bool,
    is_file: bool,
    is_symlink: bool,
}

fn open_verified_directory(
    ws: &PinnedSubagentRoot,
    dir_path: &Path,
    signal: Option<&AbortSignal>,
) -> Result<fs::ReadDir, SubagentOpError> {
    check_aborted(signal, "Directory traversal cancelled.")?;
    verify_workspace_root(ws, signal)?;
    if let Some(hook) = &ws.observer.before_directory_open {
        hook(dir_path);
    }
    check_aborted(signal, "Directory traversal cancelled.")?;
    let lex_meta = fs::symlink_metadata(dir_path).map_err(|_| SubagentOpError::Io)?;
    let is_workspace_root = normalize_lexical(dir_path) == ws.lexical;
    if lex_meta.file_type().is_symlink() && !is_workspace_root {
        return Err(SubagentOpError::Safe(
            "A directory changed to a symbolic link before it could be opened.".to_owned(),
        ));
    }
    let before_real = fs::canonicalize(dir_path).map_err(|_| SubagentOpError::Io)?;
    assert_real_path_in_root(&ws.canonical, &before_real, &dir_path.to_string_lossy())?;
    let before_meta = fs::metadata(&before_real).map_err(|_| SubagentOpError::Io)?;
    if !before_meta.is_dir() {
        return Err(SubagentOpError::Safe("The requested path is not a directory.".to_owned()));
    }
    let reader = fs::read_dir(dir_path).map_err(|_| SubagentOpError::Io)?;
    if let Some(hook) = &ws.observer.after_directory_open {
        hook(dir_path);
    }
    verify_workspace_root(ws, signal)?;
    let after_real = fs::canonicalize(dir_path).map_err(|_| SubagentOpError::Io)?;
    assert_real_path_in_root(&ws.canonical, &after_real, &dir_path.to_string_lossy())?;
    let after_meta = fs::metadata(&after_real).map_err(|_| SubagentOpError::Io)?;
    if before_real != after_real || !after_meta.is_dir() || !same_file(&before_meta, &after_meta) {
        return Err(SubagentOpError::Safe("A directory changed while it was being opened.".to_owned()));
    }
    Ok(reader)
}

fn resolve_existing_in_root(
    ws: &PinnedSubagentRoot,
    supplied: &str,
    signal: Option<&AbortSignal>,
) -> Result<(PathBuf, PathBuf), SubagentOpError> {
    let real_root = verify_workspace_root(ws, signal)?;
    let lexical = resolve_in_root(&ws.lexical, supplied)?;
    let real_path = fs::canonicalize(&lexical).map_err(|_| SubagentOpError::Io)?;
    check_aborted(signal, "Filesystem operation cancelled.")?;
    let verified = assert_real_path_in_root(&real_root, &real_path, supplied)?;
    Ok((real_root, verified))
}

fn read_dir_entries(
    reader: fs::ReadDir,
    signal: Option<&AbortSignal>,
    cancel_msg: &str,
) -> Result<Vec<VerifiedEntry>, SubagentOpError> {
    let mut entries = Vec::new();
    for item in reader {
        check_aborted(signal, cancel_msg)?;
        let entry = item.map_err(|_| SubagentOpError::Io)?;
        let ft = entry.file_type().map_err(|_| SubagentOpError::Io)?;
        entries.push(VerifiedEntry {
            name: entry.file_name().to_string_lossy().into_owned(),
            is_dir: ft.is_dir(),
            is_file: ft.is_file(),
            is_symlink: ft.is_symlink(),
        });
    }
    Ok(entries)
}

/// Linear-time glob compiler (`compileSafeGlob`): translates glob syntax to a Rust `regex::Regex`
/// (linear-time NFA/DFA engine). Handles `**`, `*`, `?`, `[...]`, `{a,b}`.
fn compile_safe_glob(pattern: &str) -> Result<Regex, SubagentOpError> {
    if pattern.chars().count() > MAX_SEARCH_PATTERN_CHARS {
        return Err(SubagentOpError::Safe(format!(
            "Glob pattern must be at most {MAX_SEARCH_PATTERN_CHARS} characters."
        )));
    }
    let normalized = pattern.replace('\\', "/");
    let trimmed = normalized.strip_prefix("./").unwrap_or(&normalized);
    let mut regex_str = String::from("^");
    let chars: Vec<char> = trimmed.chars().collect();
    let mut i = 0;
    let mut brace_depth = 0usize;
    while i < chars.len() {
        match chars[i] {
            '*' => {
                if chars.get(i + 1) == Some(&'*') {
                    // Collapse consecutive `*` runs.
                    while chars.get(i + 1) == Some(&'*') {
                        i += 1;
                    }
                    if chars.get(i + 1) == Some(&'/') {
                        regex_str.push_str("(?:.*/)?");
                        i += 1;
                    } else {
                        regex_str.push_str(".*");
                    }
                } else {
                    regex_str.push_str("[^/]*");
                }
            }
            '?' => regex_str.push_str("[^/]"),
            '{' => {
                brace_depth += 1;
                regex_str.push_str("(?:");
            }
            ',' if brace_depth > 0 => regex_str.push('|'),
            '}' if brace_depth > 0 => {
                brace_depth -= 1;
                regex_str.push(')');
            }
            '[' => {
                if let Some(rel_end) = chars[i + 1..].iter().position(|c| *c == ']') {
                    let end = i + 1 + rel_end;
                    let inner: String = chars[i + 1..end].iter().collect();
                    let body = inner.strip_prefix('!').map_or(inner.as_str(), |rest| rest);
                    regex_str.push('[');
                    if inner.starts_with('!') {
                        regex_str.push('^');
                    }
                    regex_str.push_str(&body.replace('\\', "\\\\"));
                    regex_str.push(']');
                    i = end;
                } else {
                    regex_str.push_str("\\[");
                }
            }
            other => regex_str.push_str(&regex::escape(&other.to_string())),
        }
        i += 1;
    }
    if brace_depth != 0 {
        return Err(SubagentOpError::Safe("Invalid glob pattern: unclosed brace.".to_owned()));
    }
    regex_str.push('$');
    Regex::new(&regex_str).map_err(|e| SubagentOpError::Safe(format!("Invalid glob pattern: {e}")))
}

fn require_string_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, SubagentOpError> {
    args.as_object()
        .and_then(|o| o.get(key))
        .and_then(Value::as_str)
        .ok_or_else(|| SubagentOpError::Safe(format!("Missing required string parameter \"{key}\".")))
}

fn optional_string_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.as_object().and_then(|o| o.get(key)).and_then(Value::as_str)
}

fn exec_subagent_read_file(
    ws: &PinnedSubagentRoot,
    call: &ToolCall,
    signal: Option<&AbortSignal>,
) -> Result<ToolResult, SubagentOpError> {
    let p = require_string_arg(&call.arguments, "path")?;
    check_aborted(signal, "File read cancelled.")?;
    let lexical = resolve_in_root(&ws.lexical, p)?;
    let real_root = verify_workspace_root(ws, signal)?;
    reject_protected_credential(&real_root, &lexical, p, ProtectedPathFinalKind::File)?;
    let (buffer, truncated) = read_bounded_verified_file(ws, &real_root, &lexical, p, MAX_READ_BYTES, signal)?;
    let text = String::from_utf8_lossy(&buffer).into_owned();
    let out = if truncated {
        format!("{text}\n… [truncated]")
    } else if text.is_empty() {
        "[empty file]".to_owned()
    } else {
        text
    };
    Ok(ToolResult::text(out))
}

fn exec_subagent_list_dir(
    ws: &PinnedSubagentRoot,
    call: &ToolCall,
    signal: Option<&AbortSignal>,
) -> Result<ToolResult, SubagentOpError> {
    let p = optional_string_arg(&call.arguments, "path").unwrap_or(".");
    check_aborted(signal, "Directory listing cancelled.")?;
    let (real_root, full) = resolve_existing_in_root(ws, p, signal)?;
    reject_protected_credential(&real_root, &full, p, ProtectedPathFinalKind::Directory)?;
    let reader = open_verified_directory(ws, &full, signal)?;
    let mut entries: Vec<VerifiedEntry> = Vec::new();
    let mut truncated = false;
    let mut scan_truncated = false;
    let mut skipped_inputs = false;
    let mut scanned = 0usize;
    for item in reader {
        check_aborted(signal, "Directory listing cancelled.")?;
        let entry = item.map_err(|_| SubagentOpError::Io)?;
        let ft = entry.file_type().map_err(|_| SubagentOpError::Io)?;
        scanned += 1;
        if scanned > MAX_LIST_SCAN_ENTRIES {
            scan_truncated = true;
            break;
        }
        if scanned > MAX_LIST_ENTRIES {
            truncated = true;
        }
        let ve = VerifiedEntry {
            name: entry.file_name().to_string_lossy().into_owned(),
            is_dir: ft.is_dir(),
            is_file: ft.is_file(),
            is_symlink: ft.is_symlink(),
        };
        let pos = entries.partition_point(|e| e.name < ve.name);
        if pos < MAX_LIST_ENTRIES {
            entries.insert(pos, ve);
            if entries.len() > MAX_LIST_ENTRIES {
                entries.pop();
            }
        }
    }
    check_aborted(signal, "Directory listing cancelled.")?;

    let mut lines = Vec::new();
    for entry in entries {
        check_aborted(signal, "Directory listing cancelled.")?;
        let supplied_entry = if p == "." || p.is_empty() {
            entry.name.clone()
        } else {
            format!("{}/{}", p.trim_end_matches('/'), entry.name)
        };
        let entry_kind = if entry.is_dir {
            ProtectedPathFinalKind::Directory
        } else if entry.is_file {
            ProtectedPathFinalKind::File
        } else {
            ProtectedPathFinalKind::Unknown
        };
        if is_protected_credential_path(&supplied_entry, entry_kind) || entry.is_symlink {
            skipped_inputs = true;
            continue;
        }
        let entry_path = full.join(&entry.name);
        let verify_one = || -> Result<Option<String>, SubagentOpError> {
            verify_workspace_root(ws, signal)?;
            let first_real = fs::canonicalize(&entry_path).map_err(|_| SubagentOpError::Io)?;
            assert_real_path_in_root(&real_root, &first_real, &supplied_entry)?;
            let first_meta = fs::metadata(&first_real).map_err(|_| SubagentOpError::Io)?;
            let first_kind = if first_meta.is_dir() {
                ProtectedPathFinalKind::Directory
            } else if first_meta.is_file() {
                ProtectedPathFinalKind::File
            } else {
                ProtectedPathFinalKind::Unknown
            };
            reject_protected_credential(&real_root, &first_real, &supplied_entry, first_kind)?;
            let second_real = fs::canonicalize(&entry_path).map_err(|_| SubagentOpError::Io)?;
            assert_real_path_in_root(&real_root, &second_real, &supplied_entry)?;
            let second_meta = fs::metadata(&second_real).map_err(|_| SubagentOpError::Io)?;
            let second_kind = if second_meta.is_dir() {
                ProtectedPathFinalKind::Directory
            } else if second_meta.is_file() {
                ProtectedPathFinalKind::File
            } else {
                ProtectedPathFinalKind::Unknown
            };
            reject_protected_credential(&real_root, &second_real, &supplied_entry, second_kind)?;
            verify_workspace_root(ws, signal)?;
            if first_real != second_real || !same_file(&first_meta, &second_meta) {
                return Ok(None);
            }
            if !second_meta.is_dir() && !second_meta.is_file() {
                return Ok(None);
            }
            Ok(Some(format!("{}  {}", if second_meta.is_dir() { "dir " } else { "file" }, entry.name)))
        };
        match verify_one() {
            Ok(Some(line)) => lines.push(line),
            Ok(None) => skipped_inputs = true,
            Err(_) => {
                check_aborted(signal, "Directory listing cancelled.")?;
                verify_workspace_root(ws, signal)?;
                skipped_inputs = true;
            }
        }
    }
    lines.sort();
    let mut warnings = Vec::new();
    if truncated {
        warnings.push(format!("… [truncated at {MAX_LIST_ENTRIES} entries]"));
    }
    if scan_truncated {
        warnings.push(format!("… [listing scan stopped after {MAX_LIST_SCAN_ENTRIES} entries]"));
    }
    if skipped_inputs {
        warnings.push("… [listing incomplete: linked, changed, unreadable, or non-regular entries skipped]".to_owned());
    }
    Ok(ToolResult::text(format_bounded_search_result(&lines, "[empty directory]", &warnings)))
}

fn exec_subagent_glob(
    ws: &PinnedSubagentRoot,
    call: &ToolCall,
    signal: Option<&AbortSignal>,
) -> Result<ToolResult, SubagentOpError> {
    let pattern = require_string_arg(&call.arguments, "pattern")?;
    let matcher = compile_safe_glob(pattern)?;
    let mut matches = Vec::new();
    let mut match_truncated = false;
    let mut traversal_truncated = false;
    let mut skipped_inputs = false;
    let mut visited = 0usize;
    check_aborted(signal, "File search cancelled.")?;
    let real_root = verify_workspace_root(ws, signal)?;
    check_aborted(signal, "File search cancelled.")?;

    let mut pending: VecDeque<String> = VecDeque::new();
    pending.push_back(String::new());

    'traversal: while let Some(rel_dir) = pending.pop_front() {
        let dir_path = if rel_dir.is_empty() { ws.lexical.clone() } else { ws.lexical.join(&rel_dir) };
        let reader = match open_verified_directory(ws, &dir_path, signal) {
            Ok(r) => r,
            Err(_) => {
                check_aborted(signal, "File search cancelled.")?;
                verify_workspace_root(ws, signal)?;
                skipped_inputs = true;
                continue;
            }
        };
        let remaining_budget = MAX_GLOB_ENTRIES.saturating_sub(visited);
        let mut entries = Vec::new();
        match read_dir_entries(reader, signal, "File search cancelled.") {
            Ok(raw) => {
                if raw.len() > remaining_budget {
                    traversal_truncated = true;
                } else {
                    entries = raw;
                }
            }
            Err(_) => {
                check_aborted(signal, "File search cancelled.")?;
                verify_workspace_root(ws, signal)?;
                skipped_inputs = true;
                continue;
            }
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        for entry in entries {
            check_aborted(signal, "File search cancelled.")?;
            visited += 1;
            if entry.is_symlink {
                skipped_inputs = true;
                continue;
            }
            let rel_path = if rel_dir.is_empty() { entry.name.clone() } else { format!("{rel_dir}/{}", entry.name) };
            let entry_kind = if entry.is_dir {
                ProtectedPathFinalKind::Directory
            } else if entry.is_file {
                ProtectedPathFinalKind::File
            } else {
                ProtectedPathFinalKind::Unknown
            };
            if is_protected_credential_path(&rel_path, entry_kind) {
                skipped_inputs = true;
                continue;
            }
            let lexical = resolve_in_root(&ws.lexical, &rel_path)?;
            let verified_meta = (|| -> Result<Metadata, SubagentOpError> {
                if let Some(hook) = &ws.observer.before_entry_access {
                    hook(&lexical);
                }
                verify_workspace_root(ws, signal)?;
                let real_path = fs::canonicalize(&lexical).map_err(|_| SubagentOpError::Io)?;
                assert_real_path_in_root(&real_root, &real_path, &rel_path)?;
                let meta = fs::metadata(&real_path).map_err(|_| SubagentOpError::Io)?;
                let kind = if meta.is_dir() {
                    ProtectedPathFinalKind::Directory
                } else if meta.is_file() {
                    ProtectedPathFinalKind::File
                } else {
                    ProtectedPathFinalKind::Unknown
                };
                reject_protected_credential(&real_root, &real_path, &rel_path, kind)?;
                verify_workspace_root(ws, signal)?;
                Ok(meta)
            })();
            let verified_meta = match verified_meta {
                Ok(m) if m.is_dir() || m.is_file() => m,
                Ok(_) => {
                    skipped_inputs = true;
                    continue;
                }
                Err(_) => {
                    check_aborted(signal, "File search cancelled.")?;
                    verify_workspace_root(ws, signal)?;
                    skipped_inputs = true;
                    continue;
                }
            };
            check_aborted(signal, "File search cancelled.")?;
            if matcher.is_match(&rel_path) {
                matches.push(rel_path.clone());
                if matches.len() > MAX_GLOB_MATCHES {
                    matches.pop();
                    match_truncated = true;
                    break 'traversal;
                }
            }
            if verified_meta.is_dir() {
                if SKIP_DIRS.contains(&entry.name.as_str()) {
                    skipped_inputs = true;
                } else {
                    pending.push_back(rel_path);
                }
            }
        }
        if traversal_truncated {
            break;
        }
    }
    check_aborted(signal, "File search cancelled.")?;
    matches.sort();
    let mut warnings = Vec::new();
    if match_truncated {
        warnings.push(format!("… [truncated at {MAX_GLOB_MATCHES} matches]"));
    }
    if traversal_truncated {
        warnings.push(format!("… [truncated after {MAX_GLOB_ENTRIES} entries]"));
    }
    if skipped_inputs {
        warnings.push(
            "… [search incomplete: linked, protected, ignored, unreadable, or non-regular paths skipped]".to_owned(),
        );
    }
    Ok(ToolResult::text(format_bounded_search_result(&matches, "[no matches]", &warnings)))
}

struct GrepBudget {
    visited: usize,
    bytes_read: usize,
    clock: SystemClock,
    deadline_ms: i64,
    exhausted: bool,
    match_truncated: bool,
    bytes_exhausted: bool,
    timed_out: bool,
    skipped_inputs: bool,
}

impl GrepBudget {
    fn deadline_reached(&mut self, signal: Option<&AbortSignal>) -> Result<bool, SubagentOpError> {
        check_aborted(signal, "File search cancelled.")?;
        if self.clock.now_ms() < self.deadline_ms {
            return Ok(false);
        }
        self.timed_out = true;
        Ok(true)
    }
}

fn grep_subagent_dir(
    dir: &Path,
    ws: &PinnedSubagentRoot,
    real_root: &Path,
    re: &Regex,
    out: &mut Vec<String>,
    budget: &mut GrepBudget,
    signal: Option<&AbortSignal>,
) -> Result<(), SubagentOpError> {
    if budget.match_truncated || budget.exhausted || budget.bytes_exhausted || budget.timed_out {
        return Ok(());
    }
    check_aborted(signal, "File search cancelled.")?;
    let reader = match open_verified_directory(ws, dir, signal) {
        Ok(r) => r,
        Err(_) => {
            check_aborted(signal, "File search cancelled.")?;
            verify_workspace_root(ws, signal)?;
            budget.skipped_inputs = true;
            return Ok(());
        }
    };
    let remaining_budget = MAX_GREP_ENTRIES.saturating_sub(budget.visited);
    let mut entries = Vec::new();
    for item in reader {
        if budget.deadline_reached(signal)? {
            break;
        }
        let entry = match item {
            Ok(e) => e,
            Err(_) => {
                check_aborted(signal, "File search cancelled.")?;
                verify_workspace_root(ws, signal)?;
                budget.skipped_inputs = true;
                return Ok(());
            }
        };
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => {
                check_aborted(signal, "File search cancelled.")?;
                verify_workspace_root(ws, signal)?;
                budget.skipped_inputs = true;
                return Ok(());
            }
        };
        entries.push(VerifiedEntry {
            name: entry.file_name().to_string_lossy().into_owned(),
            is_dir: ft.is_dir(),
            is_file: ft.is_file(),
            is_symlink: ft.is_symlink(),
        });
        if entries.len() > remaining_budget {
            entries.clear();
            budget.exhausted = true;
            break;
        }
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    for entry in entries {
        if budget.deadline_reached(signal)? {
            return Ok(());
        }
        if budget.match_truncated || budget.bytes_exhausted {
            return Ok(());
        }
        budget.visited += 1;
        if entry.is_symlink {
            budget.skipped_inputs = true;
            continue;
        }
        let full = dir.join(&entry.name);
        let rel = relative_posix(real_root, &full);
        let entry_kind = if entry.is_dir {
            ProtectedPathFinalKind::Directory
        } else if entry.is_file {
            ProtectedPathFinalKind::File
        } else {
            ProtectedPathFinalKind::Unknown
        };
        if is_protected_credential_path(&rel, entry_kind) {
            budget.skipped_inputs = true;
            continue;
        }
        if entry.is_dir {
            if SKIP_DIRS.contains(&entry.name.as_str()) {
                budget.skipped_inputs = true;
                continue;
            }
            grep_subagent_dir(&full, ws, real_root, re, out, budget, signal)?;
            continue;
        }
        if !entry.is_file {
            budget.skipped_inputs = true;
            continue;
        }
        let remaining_bytes = MAX_GREP_BYTES.saturating_sub(budget.bytes_read);
        if remaining_bytes == 0 {
            budget.bytes_exhausted = true;
            return Ok(());
        }
        let per_file_limit = MAX_GREP_FILE_BYTES.min(remaining_bytes);
        if let Some(hook) = &ws.observer.before_entry_access {
            hook(&full);
        }
        let content = match read_bounded_verified_file(ws, real_root, &full, &rel, per_file_limit, signal) {
            Ok((buf, truncated)) => {
                budget.bytes_read += buf.len();
                if truncated {
                    if per_file_limit < MAX_GREP_FILE_BYTES {
                        budget.bytes_exhausted = true;
                    } else {
                        budget.skipped_inputs = true;
                    }
                    continue;
                }
                String::from_utf8_lossy(&buf).into_owned()
            }
            Err(_) => {
                check_aborted(signal, "File search cancelled.")?;
                verify_workspace_root(ws, signal)?;
                budget.skipped_inputs = true;
                continue;
            }
        };
        for (idx, line) in content.split('\n').enumerate() {
            if idx % 128 == 0 && budget.deadline_reached(signal)? {
                return Ok(());
            }
            if re.is_match(line) {
                if out.len() >= MAX_GREP_MATCHES {
                    budget.match_truncated = true;
                    return Ok(());
                }
                let snippet: String = line.trim().chars().take(200).collect();
                out.push(format!("{rel}:{}: {snippet}", idx + 1));
            }
        }
    }
    Ok(())
}

fn exec_subagent_grep(
    ws: &PinnedSubagentRoot,
    call: &ToolCall,
    signal: Option<&AbortSignal>,
) -> Result<ToolResult, SubagentOpError> {
    let pattern = require_string_arg(&call.arguments, "pattern")?;
    let p = optional_string_arg(&call.arguments, "path").unwrap_or(".");
    check_aborted(signal, "File search cancelled.")?;
    if pattern.chars().count() > MAX_SEARCH_PATTERN_CHARS {
        return Err(SubagentOpError::Safe(format!(
            "Search pattern must be at most {MAX_SEARCH_PATTERN_CHARS} characters."
        )));
    }
    let re = Regex::new(pattern).map_err(|e| SubagentOpError::Safe(format!("Invalid RE2 regular expression: {e}")))?;
    let (real_root, start) = resolve_existing_in_root(ws, p, signal)?;
    reject_protected_credential(&real_root, &start, p, ProtectedPathFinalKind::Directory)?;
    let mut out = Vec::new();
    let clock = SystemClock::new();
    let deadline_ms = clock.now_ms().saturating_add(i64::try_from(MAX_GREP_DURATION_MS).unwrap_or(5_000));
    let mut budget = GrepBudget {
        visited: 0,
        bytes_read: 0,
        clock,
        deadline_ms,
        exhausted: false,
        match_truncated: false,
        bytes_exhausted: false,
        timed_out: false,
        skipped_inputs: false,
    };
    grep_subagent_dir(&start, ws, &real_root, &re, &mut out, &mut budget, signal)?;
    check_aborted(signal, "File search cancelled.")?;
    let mut warnings = Vec::new();
    if budget.match_truncated {
        warnings.push(format!("… [truncated at {MAX_GREP_MATCHES} matches]"));
    }
    if budget.exhausted {
        warnings.push(format!("… [truncated after {MAX_GREP_ENTRIES} entries]"));
    }
    if budget.bytes_exhausted {
        warnings.push(format!("… [truncated after {MAX_GREP_BYTES} bytes]"));
    }
    if budget.timed_out {
        warnings.push(format!("… [truncated after {MAX_GREP_DURATION_MS} ms]"));
    }
    if budget.skipped_inputs {
        warnings.push(
            "… [search incomplete: hidden, linked, oversized, unreadable, or non-regular paths skipped]".to_owned(),
        );
    }
    Ok(ToolResult::text(format_bounded_search_result(&out, "[no matches]", &warnings)))
}

fn make_spec(
    name: &str,
    label: &str,
    description: &str,
    parameters: Value,
    ws: Arc<PinnedSubagentRoot>,
    f: fn(&PinnedSubagentRoot, &ToolCall, Option<&AbortSignal>) -> Result<ToolResult, SubagentOpError>,
) -> ToolSpec {
    let mut spec = ToolSpec::new(
        name,
        Arc::new(move |call, signal| f(&ws, call, signal).map_err(|e| e.into_tool_error(&ws, signal))),
    );
    spec.label = label.to_owned();
    spec.description = description.to_owned();
    spec.parameters = parameters;
    spec.replay = Some(ReplayPolicy::Safe);
    spec
}

/// Positive child builder (`buildSubagentCodingTools`): only allowed read/search tools are
/// constructed, bound to the pinned workspace root.
pub fn build_subagent_coding_tools(
    root: impl AsRef<Path>,
    allowed: &[SubagentToolName],
    observer: SubagentCodingObserver,
) -> Result<Vec<ToolSpec>, ToolError> {
    let ws = Arc::new(pin_subagent_root(root.as_ref(), observer)?);
    let mut tools = Vec::new();
    if allowed.contains(&SubagentToolName::ReadFile) {
        tools.push(make_spec(
            "read_file",
            "Read File",
            "Read a UTF-8 text file from the workspace folder. Paths are relative to the folder root.",
            json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "File path relative to the workspace folder." }
                }
            }),
            Arc::clone(&ws),
            exec_subagent_read_file,
        ));
    }
    if allowed.contains(&SubagentToolName::ListDir) {
        tools.push(make_spec(
            "list_dir",
            "List Directory",
            "List the entries of a directory in the workspace folder.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Directory relative to the workspace folder (default root)." }
                }
            }),
            Arc::clone(&ws),
            exec_subagent_list_dir,
        ));
    }
    if allowed.contains(&SubagentToolName::Glob) {
        tools.push(make_spec(
            "glob",
            "Find Files",
            "Find files in the workspace folder matching a glob pattern, e.g. \"src/**/*.ts\".",
            json!({
                "type": "object",
                "required": ["pattern"],
                "properties": {
                    "pattern": { "type": "string", "maxLength": MAX_SEARCH_PATTERN_CHARS, "description": "Glob pattern relative to the workspace folder." }
                }
            }),
            Arc::clone(&ws),
            exec_subagent_glob,
        ));
    }
    if allowed.contains(&SubagentToolName::Grep) {
        tools.push(make_spec(
            "grep",
            "Search Files",
            "Search the workspace folder for lines matching a regular expression. Returns file:line: match, capped at 200 hits.",
            json!({
                "type": "object",
                "required": ["pattern"],
                "properties": {
                    "pattern": { "type": "string", "maxLength": MAX_SEARCH_PATTERN_CHARS, "description": "RE2 regular expression to search for." },
                    "path": { "type": "string", "description": "Subdirectory to limit the search to (default root)." }
                }
            }),
            Arc::clone(&ws),
            exec_subagent_grep,
        ));
    }
    Ok(tools)
}
