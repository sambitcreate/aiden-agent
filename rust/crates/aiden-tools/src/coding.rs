//! Ports main/services/coding-tools.ts (the parent workspace tool set)
//!
//! `read_file`, `list_dir`, `glob`, `grep`, `edit_file`, `write_file` and
//! `run_command`, confined to one workspace folder. Paths resolve inside the
//! root, symlinks never lead out of it, `.env` files are never read, hook and
//! agent settings are never written, and commands run in the bounded shell
//! with the hardened environment the host passes in.
//!
//! Writes and edits commit like the native subagent file mutator: the root
//! is reopened without following links and checked against its pinned
//! identity, every component is walked with `openat(O_NOFOLLOW)` (`.`/`..`
//! refused), the target must be a single-link regular file whose identity
//! and SHA-256 still match what was read, and the bytes are written in
//! place through that descriptor. `run_command` hands what a command leaves
//! running to a [`CommandLeftovers`] adopter when the host supplies one.
//! Not here yet: the foreground read-worker pool (reads run bounded on the
//! tool thread), subagent tool sets, `generate_image` and `load_tools`.

use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;
use aiden_approvals::text::{js_trim, slice_utf16, utf16_len};
use aiden_core::Clock;
use aiden_json::{Value, json};
use regex::Regex;
use sha2::{Digest, Sha256};

use crate::bounded_shell::{
    BoundedShellOptions, LeftoverOutput, process_group_still_runs, run_bounded_shell_command_releasing,
};
use crate::foreground::{
    ForegroundReadOperations, ForegroundRun, SEARCH_STOPPED, SearchFailure, SearchSlots, foreground_reads,
};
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
/// Backtracking work one regex attempt may spend before the matcher reports its budget spent and
/// retries, so a pathological pattern is still cancellable between chunks. The TS worker is
/// abandoned between operations instead; this is the same bound without a killable worker.
const GREP_BACKTRACK_LIMIT: usize = 2_000_000;
const GREP_READ_CHUNK_BYTES: usize = 64 * 1024;
const MAX_EDIT_SOURCE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PARENT_EDIT_BYTES: u64 = 256 * 1024 * 1024;
const MAX_WRITE_PREIMAGE_TEXT_BYTES: u64 = 16 * 1024 * 1024;
const FILE_READ_CHUNK_BYTES: usize = 1024 * 1024;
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

static PROTECTED_AGENT_CONFIG_ROOTS: std::sync::LazyLock<std::sync::RwLock<Vec<PathBuf>>> =
    std::sync::LazyLock::new(|| std::sync::RwLock::new(Vec::new()));

fn normalize_protected_root(path: &Path) -> PathBuf {
    resolve_existing_prefix(path)
}

fn resolve_existing_prefix(path: &Path) -> PathBuf {
    let mut cleaned = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                cleaned.pop();
            }
            other => cleaned.push(other.as_os_str()),
        }
    }
    let mut cur = cleaned.as_path();
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(real) = fs::canonicalize(cur) {
            let mut out = real;
            for part in suffix.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
        let Some(name) = cur.file_name() else {
            return cleaned;
        };
        suffix.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            return cleaned;
        };
        if parent.as_os_str().is_empty() {
            return cleaned;
        }
        cur = parent;
    }
}

/// Replaces the registered protected agent config roots (e.g. `<profile>/hooks`).
pub fn set_protected_agent_config_roots(roots: &[PathBuf]) {
    let normalized: Vec<PathBuf> = roots.iter().map(|p| normalize_protected_root(p)).collect();
    *PROTECTED_AGENT_CONFIG_ROOTS.write().unwrap_or_else(|e| e.into_inner()) = normalized;
}

/// Appends additional protected agent config roots without removing existing ones.
pub fn add_protected_agent_config_roots(roots: &[PathBuf]) {
    let mut guard = PROTECTED_AGENT_CONFIG_ROOTS.write().unwrap_or_else(|e| e.into_inner());
    for root in roots {
        let norm = normalize_protected_root(root);
        if !guard.contains(&norm) {
            guard.push(norm);
        }
    }
}

fn matches_registered_protected_root(candidate: &str) -> bool {
    let roots = PROTECTED_AGENT_CONFIG_ROOTS.read().unwrap_or_else(|e| e.into_inner());
    if roots.is_empty() {
        return false;
    }
    let cand_path = Path::new(candidate);
    if !cand_path.is_absolute() {
        return false;
    }
    let resolved = resolve_existing_prefix(cand_path);
    roots.iter().any(|root| {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            let r_str = root.to_string_lossy().to_lowercase();
            let c_str = resolved.to_string_lossy().to_lowercase();
            c_str == r_str
                || c_str.strip_prefix(&r_str).is_some_and(|rest| rest.starts_with('/') || rest.starts_with('\\'))
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            resolved == *root || resolved.starts_with(root)
        }
    })
}

/// `isProtectedAgentConfigPath` (segment rules + registered host trust-store roots).
pub fn is_protected_agent_config_path(candidate: &str) -> bool {
    if matches_registered_protected_root(candidate) {
        return true;
    }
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

/// `PinnedWorkspaceRootIdentity`: one verified incarnation of the workspace folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedWorkspaceIdentity {
    /// Device number, decimal.
    pub device: String,
    /// Inode number, decimal.
    pub inode: String,
    /// The canonical path, when the caller captured it.
    pub canonical: Option<String>,
    /// Birth time in nanoseconds, decimal, when the caller captured it.
    pub birthtime: Option<String>,
}

impl From<&aiden_approvals::rules::WorkspaceApprovalIdentity> for PinnedWorkspaceIdentity {
    fn from(identity: &aiden_approvals::rules::WorkspaceApprovalIdentity) -> Self {
        Self {
            device: identity.device.clone(),
            inode: identity.inode.clone(),
            canonical: Some(identity.canonical.clone()),
            birthtime: Some(identity.birthtime.clone()),
        }
    }
}

/// The pinned incarnation the tools must keep seeing.
#[derive(Clone)]
struct PinnedRoot {
    lexical: PathBuf,
    canonical: PathBuf,
    device: String,
    inode: String,
    birthtime: String,
}

fn birthtime_nanos(meta: &fs::Metadata) -> String {
    meta.created()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos())
        .to_string()
}

/// `pinWorkspaceRoot`: capture one incarnation, optionally checking a caller's expectation.
fn pin_root(lexical: &Path, expected: Option<&PinnedWorkspaceIdentity>) -> Result<PinnedRoot, ToolError> {
    let lexical = std::path::absolute(lexical).map_err(|_| err("The workspace root is not a directory."))?;
    let canonical = fs::canonicalize(&lexical).map_err(|_| err("The workspace root is not a directory."))?;
    let meta = fs::metadata(&canonical).map_err(|_| err("The workspace root is not a directory."))?;
    if !meta.is_dir() {
        return Err(err("The workspace root is not a directory."));
    }
    let pinned = PinnedRoot {
        canonical,
        lexical,
        device: meta.dev().to_string(),
        inode: meta.ino().to_string(),
        birthtime: birthtime_nanos(&meta),
    };
    if let Some(expected) = expected
        && (pinned.device != expected.device
            || pinned.inode != expected.inode
            || expected.canonical.as_ref().is_some_and(|c| *c != pinned.canonical.to_string_lossy())
            || expected.birthtime.as_ref().is_some_and(|b| *b != pinned.birthtime))
    {
        return Err(err("The authorized workspace root changed before this generation started."));
    }
    Ok(pinned)
}

fn root_changed() -> ToolError {
    err("The authorized workspace root changed during this generation.")
}

/// `verifyWorkspaceRoot`: the pinned folder is still the same incarnation behind the same path.
fn verify_pinned(pinned: &PinnedRoot) -> Result<PathBuf, ToolError> {
    let Ok(canonical) = fs::canonicalize(&pinned.lexical) else { return Err(root_changed()) };
    let Ok(meta) = fs::metadata(&pinned.lexical) else { return Err(root_changed()) };
    if canonical != pinned.canonical
        || !meta.is_dir()
        || meta.dev().to_string() != pinned.device
        || meta.ino().to_string() != pinned.inode
        || birthtime_nanos(&meta) != pinned.birthtime
    {
        return Err(root_changed());
    }
    Ok(pinned.canonical.clone())
}

/// A step the tests hook with one resolved path.
pub type PathObserver = Arc<dyn Fn(&Path) + Send + Sync>;

/// `onFileRead(bytes)`: each chunk a verified read returned.
pub type ReadObserver = Arc<dyn Fn(usize) + Send + Sync>;
/// A hook with no path argument.
pub type StepObserver = Arc<dyn Fn() + Send + Sync>;

/// Observable steps the tests hook (the TS `testObserver`).
#[derive(Default, Clone)]
pub struct WorkspaceObserver {
    /// Before a write's checks and before it commits.
    pub before_write_commit: Option<BeforeWriteCommit>,
    /// `beforeFileWrite`: called with the resolved target before the native commit.
    pub before_file_write: Option<PathObserver>,
    /// `afterFileStat`: called with the resolved target right after a read or edit stats it.
    pub after_file_stat: Option<PathObserver>,
    /// `beforeDirectoryOpen`: before a directory read resolves and opens its descriptor.
    pub before_directory_open: Option<PathObserver>,
    /// `afterDirectoryOpen`: right after the descriptor was opened, before the root re-check.
    pub after_directory_open: Option<PathObserver>,
    /// `beforeEntryAccess`: before each search entry is resolved.
    pub before_entry_access: Option<PathObserver>,
    /// `onFileRead`: each chunk a foreground read returned.
    pub on_file_read: Option<ReadObserver>,
    /// `onDirectoryEntry`: each directory entry an enumeration counted.
    pub on_directory_entry: Option<PathObserver>,
    /// Test scheduling seam: runs before each root metadata pair, so a test can hold admission.
    pub before_root_check: Option<StepObserver>,
}

/// The workspace folder the tools are confined to.
/// Caller-supplied canonical read fence (`CodingToolOptions.assertReadPath`).
pub type AssertReadPath = Arc<dyn Fn(&Path) -> Result<(), String> + Send + Sync>;

#[derive(Clone)]
pub struct Workspace {
    lexical: PathBuf,
    before_write_commit: Option<BeforeWriteCommit>,
    observer: WorkspaceObserver,
    pinned: Option<PinnedRoot>,
    /// The search matcher capacity this tool set shares (`activeMatchers`).
    search_slots: Arc<SearchSlots>,
    assert_read_path: Option<AssertReadPath>,
}

impl Workspace {
    /// A workspace at `root` (an absolute folder).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            lexical: root.into(),
            before_write_commit: None,
            observer: WorkspaceObserver::default(),
            pinned: None,
            search_slots: Arc::new(crate::foreground::search_slots().clone()),
            assert_read_path: None,
        }
    }

    fn check_read_path(&self, canonical: &Path) -> Result<(), ToolError> {
        if let Some(fence) = &self.assert_read_path {
            fence(canonical).map_err(err)?;
        }
        Ok(())
    }

    fn before_commit(&self, signal: Option<&AbortSignal>, message: &str) -> Result<(), ToolError> {
        if let Some(hook) = &self.before_write_commit {
            hook();
        }
        if let Some(hook) = &self.observer.before_write_commit {
            hook();
        }
        check_aborted(signal, message)
    }

    fn real_root(&self) -> Result<PathBuf, ToolError> {
        if let Some(hook) = &self.observer.before_root_check {
            hook();
        }
        if let Some(pinned) = &self.pinned {
            return verify_pinned(pinned);
        }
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

/// `readParentFile`: the resolved target's verified open, its bytes reported in 64 KiB
/// chunks, and the root re-checked afterwards. A stat hook may grow the file; the read still
/// stops one byte past the bound, so the actual bytes decide truncation.
fn read_parent_file(
    ws: &Workspace,
    root: &Path,
    full: &Path,
    max: usize,
    run: &ForegroundRun,
) -> Result<(Vec<u8>, bool, usize), ToolError> {
    run.check("File read cancelled.")?;
    if let Some(hook) = &ws.observer.before_entry_access {
        hook(full);
    }
    ws.real_root()?;
    if !full.starts_with(root) {
        return Err(err(format!("Path \"{}\" resolves outside the workspace folder.", full.display())));
    }
    run.check("File read cancelled.")?;
    ws.check_read_path(full)?;
    reject_environment_secret(root, full)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32 | rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(full)
        .map_err(|e| io_err(&e))?;
    run.check("File read cancelled.")?;
    let meta = file.metadata().map_err(|e| io_err(&e))?;
    run.check("File read cancelled.")?;
    if !meta.is_file() {
        return Err(err("The requested path is not a regular file."));
    }
    let verified = fs::canonicalize(full).map_err(|e| io_err(&e))?;
    if !verified.starts_with(root) {
        return Err(err(format!("Path \"{}\" resolves outside the workspace folder.", full.display())));
    }
    run.check("File read cancelled.")?;
    ws.check_read_path(&verified)?;
    reject_environment_secret(root, &verified)?;
    let named = fs::metadata(&verified).map_err(|e| io_err(&e))?;
    if named.dev() != meta.dev() || named.ino() != meta.ino() {
        return Err(err("File changed while opening."));
    }
    run.check("File read cancelled.")?;
    if let Some(hook) = &ws.observer.after_file_stat {
        hook(full);
    }
    let mut buffer = Vec::with_capacity(max.saturating_add(1));
    let mut reader = file;
    let mut chunk = vec![0_u8; GREP_READ_CHUNK_BYTES];
    while buffer.len() <= max {
        run.check("File read cancelled.")?;
        let want = (max + 1 - buffer.len()).min(GREP_READ_CHUNK_BYTES);
        let read = reader.read(&mut chunk[..want]).map_err(|e| io_err(&e))?;
        if let Some(hook) = &ws.observer.on_file_read {
            hook(read);
        }
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    ws.real_root()?;
    let bytes_read = buffer.len();
    let truncated = bytes_read > max;
    buffer.truncate(max);
    Ok((buffer, truncated, bytes_read))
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

/// `readWritePreimage`: hash and line count of the file a write would replace, its text only while
/// small enough to diff, plus the incarnation the commit must still find.
struct Preimage {
    sha256: String,
    lines: usize,
    text: Option<String>,
    device: String,
    inode: String,
}

fn read_preimage(full: &Path, supplied: &str) -> Result<Option<Preimage>, ToolError> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32 | rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(full)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_err(&error)),
    };
    let meta = file.metadata().map_err(|e| io_err(&e))?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(err(format!("Path \"{supplied}\" is not an exclusively linked regular file.")));
    }
    if meta.len() > MAX_PARENT_EDIT_BYTES {
        return Err(err(format!(
            "{supplied} is larger than write_file's {} MiB limit for replacing a file; remove or truncate it with run_command first.",
            MAX_PARENT_EDIT_BYTES / 1024 / 1024
        )));
    }
    let mut hash = Sha256::new();
    let mut kept: Vec<u8> = Vec::new();
    let mut keep_text = true;
    let mut newlines = 0_usize;
    let mut last_byte: Option<u8> = None;
    let mut reader = file;
    let mut chunk = vec![0_u8; FILE_READ_CHUNK_BYTES];
    loop {
        let read = reader.read(&mut chunk).map_err(|e| io_err(&e))?;
        if read == 0 {
            break;
        }
        let view = &chunk[..read];
        hash.update(view);
        newlines += view.iter().filter(|b| **b == b'\n').count();
        last_byte = view.last().copied();
        if keep_text && kept.len() as u64 + read as u64 <= MAX_WRITE_PREIMAGE_TEXT_BYTES {
            kept.extend_from_slice(view);
        } else {
            keep_text = false;
            kept.clear();
        }
    }
    let lines = newlines + usize::from(last_byte.is_some_and(|b| b != b'\n'));
    Ok(Some(Preimage {
        sha256: hex(&hash.finalize()),
        lines,
        text: keep_text.then(|| String::from_utf8_lossy(&kept).into_owned()),
        device: meta.dev().to_string(),
        inode: meta.ino().to_string(),
    }))
}

fn changed_write() -> ToolError {
    err("The workspace file changed before the write could be committed.")
}

fn changed_edit() -> ToolError {
    err("The workspace file changed before the edit could be committed.")
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Which pinned commit runs: `write_file` creates parents and may create the file; `edit_file`
/// only rewrites an existing file.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CommitKind {
    Write,
    Edit,
}

/// The native mutator's two refusals: `conflict` (something changed) and `io_failed`.
enum CommitFailure {
    Conflict,
    Io,
}

impl CommitKind {
    fn error(self, failure: CommitFailure) -> ToolError {
        match (self, failure) {
            (Self::Write, CommitFailure::Conflict) => changed_write(),
            (Self::Edit, CommitFailure::Conflict) => changed_edit(),
            (Self::Write, CommitFailure::Io) => {
                err("The workspace write could not be completed safely; the target file may be incomplete.")
            }
            (Self::Edit, CommitFailure::Io) => err("The workspace edit could not be completed safely."),
        }
    }
}

fn exclusive_regular(stat: &rustix::fs::Stat) -> bool {
    rustix::fs::FileType::from_raw_mode(stat.st_mode as rustix::fs::RawMode) == rustix::fs::FileType::RegularFile
        && stat.st_nlink == 1
}

/// The native mutator's `same_read_identity`: the same exclusive regular file, unchanged.
fn same_read_identity(left: &rustix::fs::Stat, right: &rustix::fs::Stat) -> bool {
    exclusive_regular(left)
        && exclusive_regular(right)
        && left.st_dev == right.st_dev
        && left.st_ino == right.st_ino
        && left.st_mode == right.st_mode
        && left.st_uid == right.st_uid
        && left.st_gid == right.st_gid
        && left.st_size == right.st_size
        && left.st_mtime == right.st_mtime
        && left.st_mtime_nsec == right.st_mtime_nsec
        && left.st_ctime == right.st_ctime
        && left.st_ctime_nsec == right.st_ctime_nsec
}

/// `open_parent_file_parent`: the leaf's folder, reached from the root descriptor with
/// `O_NOFOLLOW` at every component. Empty, `.` and `..` components and over-long names are
/// refused, so the walk can never leave the root.
fn open_commit_parent<'a>(root: &OwnedFd, relative_path: &'a str, create: bool) -> Option<(OwnedFd, &'a str)> {
    if relative_path.is_empty() || relative_path.starts_with('/') || relative_path.ends_with('/') {
        return None;
    }
    let directory_flags = rustix::fs::OFlags::RDONLY
        | rustix::fs::OFlags::DIRECTORY
        | rustix::fs::OFlags::NONBLOCK
        | rustix::fs::OFlags::NOFOLLOW
        | rustix::fs::OFlags::CLOEXEC;
    let mut current = rustix::fs::openat(root, ".", directory_flags, rustix::fs::Mode::empty()).ok()?;
    let mut components = relative_path.split('/').peekable();
    while let Some(component) = components.next() {
        if component.is_empty() || component.len() > 255 || component == "." || component == ".." {
            return None;
        }
        if components.peek().is_none() {
            return Some((current, component));
        }
        let next = match rustix::fs::openat(&current, component, directory_flags, rustix::fs::Mode::empty()) {
            Err(rustix::io::Errno::NOENT) if create => {
                match rustix::fs::mkdirat(&current, component, rustix::fs::Mode::from_bits_truncate(0o777)) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(_) => return None,
                }
                rustix::fs::openat(&current, component, directory_flags, rustix::fs::Mode::empty()).ok()?
            }
            other => other.ok()?,
        };
        current = next;
    }
    None
}

/// The in-process port of the native mutator's `write-file` / `edit-file` commands: the root is
/// opened without following a link and must still be the pinned `(device, inode)`; the leaf's
/// folder is reached from that descriptor; a replaced file must still be the preimage's exclusive
/// regular file with the same bytes; and the new bytes go through that same descriptor (the
/// pathname is never used for the write, so a late swap cannot redirect it). A create uses
/// `O_CREAT | O_EXCL`, so a file that appeared after the read is never replaced.
fn commit_pinned(
    pinned: &PinnedRoot,
    relative_path: &str,
    before: Option<&Preimage>,
    updated: &[u8],
    kind: CommitKind,
) -> Result<(), ToolError> {
    use std::os::unix::fs::FileExt as _;
    if updated.len() as u64 > MAX_PARENT_EDIT_BYTES {
        return Err(err(match kind {
            CommitKind::Write => "The written file exceeds the safe write limit.",
            CommitKind::Edit => "The edited file exceeds the safe write limit.",
        }));
    }
    let conflict = || kind.error(CommitFailure::Conflict);
    if kind == CommitKind::Edit && before.is_none() {
        return Err(conflict());
    }
    let root = rustix::fs::open(
        &pinned.canonical,
        rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::DIRECTORY
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .map_err(|_| conflict())?;
    let root_stat = rustix::fs::fstat(&root).map_err(|_| conflict())?;
    if rustix::fs::FileType::from_raw_mode(root_stat.st_mode as rustix::fs::RawMode) != rustix::fs::FileType::Directory
        || root_stat.st_dev.to_string() != pinned.device
        || root_stat.st_ino.to_string() != pinned.inode
    {
        return Err(conflict());
    }
    let (parent, leaf) = open_commit_parent(&root, relative_path, kind == CommitKind::Write).ok_or_else(conflict)?;
    drop(root);
    let mut flags = rustix::fs::OFlags::RDWR
        | rustix::fs::OFlags::NONBLOCK
        | rustix::fs::OFlags::NOFOLLOW
        | rustix::fs::OFlags::CLOEXEC;
    if before.is_none() {
        flags |= rustix::fs::OFlags::CREATE | rustix::fs::OFlags::EXCL;
    }
    let file = rustix::fs::openat(&parent, leaf, flags, rustix::fs::Mode::from_bits_truncate(0o666))
        .map_err(|_| conflict())?;
    let opened = rustix::fs::fstat(&file).map_err(|_| conflict())?;
    if !exclusive_regular(&opened) {
        return Err(conflict());
    }
    let file = File::from(file);
    if let Some(before) = before {
        if opened.st_dev.to_string() != before.device
            || opened.st_ino.to_string() != before.inode
            || opened.st_size < 0
            || opened.st_size as u64 > MAX_PARENT_EDIT_BYTES
        {
            return Err(conflict());
        }
        let mut hash = Sha256::new();
        let mut chunk = vec![0_u8; FILE_READ_CHUNK_BYTES];
        let mut offset = 0_u64;
        while offset < opened.st_size as u64 {
            let read = file.read_at(&mut chunk, offset).map_err(|_| conflict())?;
            if read == 0 {
                return Err(conflict());
            }
            hash.update(&chunk[..read]);
            offset += read as u64;
        }
        let after = rustix::fs::fstat(&file).map_err(|_| conflict())?;
        if !same_read_identity(&opened, &after) || hex(&hash.finalize()) != before.sha256 {
            return Err(conflict());
        }
    }
    let named = rustix::fs::statat(&parent, leaf, rustix::fs::AtFlags::SYMLINK_NOFOLLOW).map_err(|_| conflict())?;
    let same_object = exclusive_regular(&named) && named.st_dev == opened.st_dev && named.st_ino == opened.st_ino;
    if !same_object || (before.is_some() && !same_read_identity(&opened, &named)) {
        return Err(conflict());
    }
    // A late pathname replacement cannot retarget this descriptor. A failed overwrite after
    // truncation can leave the opened file incomplete (the io refusal says so).
    let written = (|| {
        if before.is_some() {
            file.set_len(0)?;
        }
        file.write_all_at(updated, 0)
    })();
    written.map_err(|_| kind.error(CommitFailure::Io))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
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

fn read_file(ws: &Workspace, call: &ToolCall, run: &ForegroundRun) -> Result<ToolResult, ToolError> {
    let p = string_arg(&call.arguments, "path")?;
    run.check("File read cancelled.")?;
    let (root, full) = ws.resolve_existing(p)?;
    reject_environment_secret(&root, &full)?;
    let (buffer, truncated, _) = read_parent_file(ws, &root, &full, MAX_READ_BYTES, run)?;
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
    // A parent write pins the root for this call, so a swap mid-call cannot redirect it.
    let call_pin = match &ws.pinned {
        Some(pinned) => pinned.clone(),
        None => pin_root(&ws.lexical, None)?,
    };
    let (root, full) = ws.resolve_writable(p)?;
    assert_may_write(p, &root, &full)?;
    let existing = read_preimage(&full, p)?;
    let (additions, deletions) = match &existing {
        Some(preimage) => match &preimage.text {
            Some(before) => line_change_counts(before, content),
            None => (text_lines(content).len(), preimage.lines),
        },
        None => (text_lines(content).len(), 0),
    };
    check_aborted(signal, "File write cancelled.")?;
    if let Some(hook) = &ws.observer.before_file_write {
        hook(&full);
    }
    ws.before_commit(signal, "File write cancelled.")?;
    // Re-verify the root after the observer ran: a swapped root must not be written through.
    let pinned_root = verify_pinned(&call_pin)?;
    let relative_path = relative(&pinned_root, &full);
    commit_pinned(&call_pin, &relative_path, existing.as_ref(), content.as_bytes(), CommitKind::Write)?;
    Ok(mutation_result_owned(
        format!("Wrote {} chars to {p}.", utf16_len(content)),
        additions,
        deletions,
        &relative_path,
        "written",
        content.len(),
    ))
}

/// `fileMutationResult` with line counts already known (a large preimage is counted while streamed).
fn mutation_result_owned(
    text: String,
    additions: usize,
    deletions: usize,
    relative_path: &str,
    operation: &str,
    bytes: usize,
) -> ToolResult {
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

fn edit_file(ws: &Workspace, call: &ToolCall, signal: Option<&AbortSignal>) -> Result<ToolResult, ToolError> {
    let p = string_arg(&call.arguments, "path")?;
    let old = string_arg(&call.arguments, "old_string")?;
    let new = string_arg(&call.arguments, "new_string")?;
    let (root, full) = ws.resolve_existing(p)?;
    assert_may_write(p, &root, &full)?;
    let call_pin = match &ws.pinned {
        Some(pinned) => pinned.clone(),
        None => pin_root(&ws.lexical, None)?,
    };
    let file: File = OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32 | rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(&full)
        .map_err(|e| io_err(&e))?;
    let meta = file.metadata().map_err(|e| io_err(&e))?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(err(format!("Path \"{p}\" is not an exclusively linked regular file.")));
    }
    if let Some(hook) = &ws.observer.after_file_stat {
        hook(&full);
    }
    // Read what the file is now, not what it was when it was statted: growth is part of the edit.
    let mut source = Vec::new();
    file.take(MAX_EDIT_SOURCE_BYTES + 1).read_to_end(&mut source).map_err(|e| io_err(&e))?;
    if source.len() as u64 > MAX_EDIT_SOURCE_BYTES {
        return Err(err(format!(
            "{p} is larger than edit_file's {} MiB limit; use write_file or run_command for files this large.",
            MAX_EDIT_SOURCE_BYTES / 1024 / 1024
        )));
    }
    if old.is_empty() {
        return Err(err("old_string must not be empty."));
    }
    let original = String::from_utf8(source.clone()).map_err(|_| {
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
    check_aborted(signal, "File edit cancelled.")?;
    let pinned_root = verify_pinned(&call_pin)?;
    let relative_path = relative(&pinned_root, &full);
    let preimage = Preimage {
        sha256: sha256_hex(&source),
        lines: text_lines(&original).len(),
        text: None,
        device: meta.dev().to_string(),
        inode: meta.ino().to_string(),
    };
    commit_pinned(&call_pin, &relative_path, Some(&preimage), updated.as_bytes(), CommitKind::Edit)?;
    let (additions, deletions) = line_change_counts(&original, &updated);
    Ok(mutation_result_owned(format!("Edited {p}."), additions, deletions, &relative_path, "edited", updated.len()))
}

/// `parentScanBudget`: entries read, bytes read, the shared search deadline and the warnings said once.
struct ParentScanBudget {
    entries: usize,
    bytes: usize,
    deadline: Option<Duration>,
    stopped: bool,
    warnings: Vec<String>,
}

impl ParentScanBudget {
    fn new(run: &ForegroundRun) -> Self {
        Self { entries: 0, bytes: 0, deadline: run.deadline(), stopped: false, warnings: Vec::new() }
    }

    /// `budget.warnings.add` (a notice is said once).
    fn warn(&mut self, text: &str) {
        if !self.warnings.iter().any(|warning| warning == text) {
            self.warnings.push(text.to_owned());
        }
    }

    /// `parentScanStopped`: the caller cancelled, or the search deadline passed.
    fn stopped(&mut self, run: &ForegroundRun) -> Result<bool, ToolError> {
        run.check("File search cancelled.")?;
        if self.deadline.is_some_and(|deadline| run.clock().monotonic() >= deadline) {
            self.stopped = true;
            self.warn(SEARCH_STOPPED);
        }
        Ok(self.stopped)
    }
}

/// One directory entry as enumeration saw it (`Dirent`): never followed.
struct DirectoryEntry {
    name: String,
    directory: bool,
    file: bool,
    link: bool,
}

fn inside_root(root: &Path, path: &Path) -> bool {
    path.starts_with(root)
}

/// `parentDirectoryEntries`: verified `opendir` bounds enumeration even when a directory has no
/// matching entries. An over-budget directory is omitted rather than letting enumeration order
/// choose the subset; earlier complete directories survive.
fn parent_directory_entries(
    ws: &Workspace,
    full: &Path,
    budget: &mut ParentScanBudget,
    run: &ForegroundRun,
) -> Result<Vec<DirectoryEntry>, ToolError> {
    if budget.stopped(run)? {
        return Ok(Vec::new());
    }
    let root = ws.real_root()?;
    if let Some(hook) = &ws.observer.before_directory_open {
        hook(full);
    }
    run.check("Directory traversal cancelled.")?;
    let before_real = fs::canonicalize(full).map_err(|e| io_err(&e))?;
    if !inside_root(&root, &before_real) {
        return Err(err(format!("Path \"{}\" resolves outside the workspace folder.", full.display())));
    }
    run.check("Directory traversal cancelled.")?;
    ws.check_read_path(&before_real)?;
    let before = fs::metadata(&before_real).map_err(|e| io_err(&e))?;
    if !before.is_dir() {
        return Err(err("The requested path is not a directory."));
    }
    run.check("Directory traversal cancelled.")?;
    let reader = fs::read_dir(&before_real).map_err(|e| io_err(&e))?;
    if let Some(hook) = &ws.observer.after_directory_open {
        hook(full);
    }
    ws.real_root()?;
    let after_real = fs::canonicalize(full).map_err(|e| io_err(&e))?;
    if !inside_root(&root, &after_real) {
        return Err(err(format!("Path \"{}\" resolves outside the workspace folder.", full.display())));
    }
    run.check("Directory traversal cancelled.")?;
    ws.check_read_path(&after_real)?;
    let after = fs::metadata(&after_real).map_err(|e| io_err(&e))?;
    if before_real != after_real || !after.is_dir() || before.dev() != after.dev() || before.ino() != after.ino() {
        return Err(err("Directory changed while opening."));
    }
    let mut entries = Vec::new();
    for entry in reader {
        if budget.stopped(run)? {
            break;
        }
        if budget.entries >= MAX_SCAN_ENTRIES {
            budget.stopped = true;
            budget.warn(&format!("… [scan stopped after {MAX_SCAN_ENTRIES} entries]"));
            break;
        }
        let entry = entry.map_err(|e| io_err(&e))?;
        budget.entries += 1;
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(hook) = &ws.observer.on_directory_entry {
            hook(&full.join(&name));
        }
        run.check("Directory traversal cancelled.")?;
        if ws.assert_read_path.is_some() {
            let entry_ok = fs::canonicalize(full.join(&name))
                .ok()
                .filter(|canonical| inside_root(&root, canonical))
                .is_some_and(|canonical| ws.check_read_path(&canonical).is_ok());
            if !entry_ok {
                run.check("Directory traversal cancelled.")?;
                continue;
            }
        }
        let kind = entry.file_type().map_err(|e| io_err(&e))?;
        entries.push(DirectoryEntry { name, directory: kind.is_dir(), file: kind.is_file(), link: kind.is_symlink() });
    }
    if budget.stopped {
        return Ok(Vec::new());
    }
    entries.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(entries)
}

fn list_dir(ws: &Workspace, call: &ToolCall, run: &ForegroundRun) -> Result<ToolResult, ToolError> {
    let p = optional_string_arg(&call.arguments, "path")?.unwrap_or(".");
    run.check("Directory listing cancelled.")?;
    let (_, full) = ws.resolve_existing(p)?;
    let mut budget = ParentScanBudget::new(run);
    let entries = parent_directory_entries(ws, &full, &mut budget, run)?;
    let truncated = entries.len() > MAX_LIST_ENTRIES;
    let mut lines: Vec<String> = entries
        .iter()
        .take(MAX_LIST_ENTRIES)
        .map(|entry| format!("{}  {}", if entry.directory { "dir " } else { "file" }, entry.name))
        .collect();
    lines.sort();
    if truncated {
        budget.warn(&format!("… [truncated at {MAX_LIST_ENTRIES} entries]"));
    }
    ws.real_root()?;
    let empty = if budget.stopped { "[no entries returned]" } else { "[empty directory]" };
    Ok(ToolResult::text(format_bounded(&lines, empty, &budget.warnings)))
}

fn validate_pattern(pattern: &str) -> Result<(), ToolError> {
    if pattern.chars().count() > MAX_SEARCH_PATTERN_CHARS {
        return Err(err(format!("Search pattern must be at most {MAX_SEARCH_PATTERN_CHARS} characters.")));
    }
    Ok(())
}

/// One parsed glob segment: a literal name, a magic pattern over one name, a globstar, `.` or
/// `..`. Traversal tracks segment positions per directory rather than matching a flattened path.
#[derive(Debug, Clone)]
enum GlobSegment {
    Literal(String),
    Pattern(Regex),
    GlobStar,
    Dot,
    Parent,
}

/// One brace-expanded glob arm.
struct GlobArm {
    segments: Vec<GlobSegment>,
    /// `/`-rooted arms start at the filesystem root (fenced by the workspace check).
    absolute: bool,
    /// A trailing `/` matches directories only.
    directory_only: bool,
}

/// Expand `{a,b}` (nested, top-level commas) into the arms Node's minimatch produces.
fn expand_braces(pattern: &str) -> Vec<String> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut open = None;
    let mut depth = 0_usize;
    for (index, c) in chars.iter().enumerate() {
        match c {
            '\\' => {}
            '{' => {
                if depth == 0 {
                    open = Some(index);
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    let Some(start) = open else { return vec![pattern.to_owned()] };
                    let inner: String = chars[start + 1..index].iter().collect();
                    let mut pieces = Vec::new();
                    let mut current = String::new();
                    let mut inner_depth = 0_usize;
                    for inner_char in inner.chars() {
                        match inner_char {
                            '{' => {
                                inner_depth += 1;
                                current.push(inner_char);
                            }
                            '}' => {
                                inner_depth = inner_depth.saturating_sub(1);
                                current.push(inner_char);
                            }
                            ',' if inner_depth == 0 => {
                                pieces.push(std::mem::take(&mut current));
                            }
                            other => current.push(other),
                        }
                    }
                    pieces.push(current);
                    let prefix: String = chars[..start].iter().collect();
                    let suffix: String = chars[index + 1..].iter().collect();
                    let mut arms = Vec::new();
                    for piece in pieces {
                        for expanded in expand_braces(&format!("{prefix}{piece}{suffix}")) {
                            arms.push(expanded);
                        }
                    }
                    return arms;
                }
            }
            _ => {}
        }
    }
    vec![pattern.to_owned()]
}

/// One segment's regex over a single name.
fn segment_regex(part: &str) -> Result<Regex, ToolError> {
    let mut out = String::from("^");
    let chars: Vec<char> = part.chars().collect();
    let mut i = 0_usize;
    while i < chars.len() {
        match chars[i] {
            '@' if chars.get(i + 1) == Some(&'(') => {
                let mut end = None;
                let mut depth = 0_usize;
                for (offset, c) in chars[i + 1..].iter().enumerate() {
                    if *c == '(' {
                        depth += 1;
                    } else if *c == ')' {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(i + 1 + offset);
                            break;
                        }
                    }
                }
                let Some(end) = end else { return Err(err("Invalid glob pattern.")) };
                let inner: String = chars[i + 2..end].iter().collect();
                let alternatives = inner
                    .split('|')
                    .map(|piece| {
                        let mut escaped = String::new();
                        for c in piece.chars() {
                            if matches!(c, '*' | '?') {
                                escaped.push(c);
                            } else {
                                escaped.push_str(&regex::escape(&c.to_string()));
                            }
                        }
                        escaped
                    })
                    .collect::<Vec<_>>()
                    .join("|");
                out.push_str(&format!("(?:{})", alternatives.replace('*', "[^/]*").replace('?', "[^/]")));
                i = end;
            }
            '*' => out.push_str("[^/]*"),
            '?' => out.push_str("[^/]"),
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
            other => out.push_str(&regex::escape(&other.to_string())),
        }
        i += 1;
    }
    out.push('$');
    Regex::new(&out).map_err(|_| err("Invalid glob pattern."))
}

fn glob_arms(pattern: &str) -> Result<Vec<GlobArm>, ToolError> {
    let mut arms = Vec::new();
    for expanded in expand_braces(pattern) {
        let directory_only = expanded.ends_with('/');
        let mut source = expanded.trim_end_matches('/').to_owned();
        let absolute = source.starts_with('/');
        while let Some(rest) = source.strip_prefix("./") {
            source = rest.to_owned();
        }
        let mut segments = Vec::new();
        for part in source.split('/') {
            if part.is_empty() {
                continue;
            }
            segments.push(match part {
                "**" => GlobSegment::GlobStar,
                "." => GlobSegment::Dot,
                ".." => GlobSegment::Parent,
                literal if !literal.contains(['*', '?', '[', '@']) => GlobSegment::Literal(literal.to_owned()),
                magical => GlobSegment::Pattern(segment_regex(magical)?),
            });
        }
        arms.push(GlobArm { segments, absolute, directory_only });
    }
    Ok(arms)
}

fn segment_matches(segment: &GlobSegment, name: &str) -> bool {
    match segment {
        GlobSegment::Literal(literal) => literal == name,
        GlobSegment::Pattern(pattern) => pattern.is_match(name),
        GlobSegment::GlobStar => true,
        _ => false,
    }
}

/// Whether a wildcard segment may look at this name (a leading dot needs a pattern that names it).
fn segment_may_match(segment: &GlobSegment, name: &str) -> bool {
    if name.starts_with('.') {
        return match segment {
            GlobSegment::Literal(literal) => literal.starts_with('.'),
            GlobSegment::Pattern(pattern) => pattern.as_str().starts_with("^\\."),
            _ => false,
        };
    }
    true
}

/// What a glob arm has collected so far.
struct GlobWalk<'a> {
    ws: &'a Workspace,
    root: PathBuf,
    budget: &'a mut ParentScanBudget,
    run: &'a ForegroundRun,
    matches: Vec<String>,
    seen: std::collections::BTreeSet<String>,
    stop: bool,
}

impl GlobWalk<'_> {
    fn add(&mut self, candidate: String) {
        if self.seen.insert(candidate.clone()) {
            self.matches.push(candidate);
        }
    }

    /// `acceptMatches`: a candidate must resolve inside the folder and not be a secret.
    fn accept(&mut self, supplied: &str) {
        if self.matches.len() >= MAX_GLOB_MATCHES && !self.seen.contains(supplied) {
            self.budget.warn(&format!("… [truncated at {MAX_GLOB_MATCHES} matches]"));
            self.budget.stopped = true;
            self.stop = true;
            return;
        }
        let Ok((_, canonical)) = self.ws.resolve_existing(supplied) else { return };
        if self.ws.check_read_path(&canonical).is_err() {
            return;
        }
        if is_environment_secret_path(&relative(&self.root, &canonical)) || is_environment_secret_path(supplied) {
            return;
        }
        self.add(supplied.trim_end_matches('/').to_owned());
    }

    fn entries(&mut self, path: &Path) -> Vec<DirectoryEntry> {
        match parent_directory_entries(self.ws, path, self.budget, self.run) {
            Ok(entries) => entries,
            Err(error) if error.aborted => {
                self.stop = true;
                Vec::new()
            }
            Err(_) => {
                self.budget.warn("… [search incomplete: unreadable or changed paths skipped]");
                Vec::new()
            }
        }
    }

    /// Walks one arm from `path` (a directory) whose display form is `display` (`""` or `/prefix`).
    fn walk(&mut self, arm: &GlobArm, index: usize, path: &Path, display: &str) {
        if self.stop || self.budget.stopped(self.run).unwrap_or(true) {
            self.stop = true;
            return;
        }
        if index >= arm.segments.len() {
            let is_directory = fs::metadata(path).is_ok_and(|meta| meta.is_dir());
            if !arm.directory_only || is_directory {
                let label = if display.is_empty() { ".".to_owned() } else { display.to_owned() };
                self.accept(&label);
            }
            return;
        }
        let segment = &arm.segments[index];
        let last = index + 1 == arm.segments.len();
        if matches!(segment, GlobSegment::GlobStar) {
            if last {
                // `**` also names the folder it starts from (`"**"` yields `.`).
                self.walk_globstar_all(path, display);
                return;
            }
            let next = &arm.segments[index + 1];
            match next {
                GlobSegment::Parent => {
                    // `src/**/..`: `**` matches zero segments for the folder itself, and `..`
                    // applies to directories only (as the worker's `entry.directory` check).
                    self.add_segment(arm, index + 1, path, display);
                    for entry in self.entries(path) {
                        if !entry.directory || entry.link {
                            continue;
                        }
                        let child_display = join_display(display, &entry.name);
                        self.add_segment(arm, index + 1, path, &child_display);
                        self.walk(arm, index, &path.join(&entry.name), &child_display);
                    }
                    return;
                }
                _ => {
                    // Zero directories, then one or more real (never linked) directories. A
                    // hidden name is skipped unless the next segment names it.
                    self.walk(arm, index + 1, path, display);
                    for entry in self.entries(path) {
                        if entry.link {
                            continue;
                        }
                        if entry.name.starts_with('.')
                            && !(segment_may_match(next, &entry.name) && segment_matches(next, &entry.name))
                        {
                            continue;
                        }
                        if entry.directory {
                            let child_display = join_display(display, &entry.name);
                            self.walk(arm, index, &path.join(&entry.name), &child_display);
                        }
                    }
                    return;
                }
            }
        }
        if let GlobSegment::Parent = segment {
            let parent = path.parent().unwrap_or(path);
            let parent_display = match display.rsplit_once('/') {
                Some((head, _)) => head.to_owned(),
                None if display.is_empty() => ".".to_owned(),
                None => ".".to_owned(),
            };
            self.walk(arm, index + 1, parent, &parent_display);
            return;
        }
        for entry in self.entries(path) {
            if !segment_may_match(segment, &entry.name) || !segment_matches(segment, &entry.name) {
                continue;
            }
            let child = path.join(&entry.name);
            let child_display = join_display(display, &entry.name);
            if last {
                if !arm.directory_only || entry.directory {
                    self.walk(arm, index + 1, &child, &child_display);
                }
                continue;
            }
            // A literal segment follows an in-root link; a wildcard only descends real folders.
            let descend = match segment {
                GlobSegment::Literal(_) => fs::metadata(&child).is_ok_and(|meta| meta.is_dir()),
                _ => entry.directory,
            };
            if descend {
                self.walk(arm, index + 1, &child, &child_display);
            }
        }
    }

    /// Starts a segment at `path` without listing it first (used by globstar zero-match).
    fn add_segment(&mut self, arm: &GlobArm, index: usize, path: &Path, display: &str) {
        self.walk(arm, index, path, display);
    }

    /// `**` as the last segment: the folder itself, then every descendant, never through a link.
    fn walk_globstar_all(&mut self, path: &Path, display: &str) {
        self.accept(if display.is_empty() { "." } else { display });
        let mut stack = vec![(path.to_path_buf(), display.to_owned())];
        while let Some((current, current_display)) = stack.pop() {
            if self.budget.stopped(self.run).unwrap_or(true) {
                self.stop = true;
                return;
            }
            let entries = self.entries(&current);
            for entry in entries {
                let child_display = join_display(&current_display, &entry.name);
                if !matches_raw_dot(entry.name.as_str()) {
                    self.accept(&child_display);
                }
                if entry.directory
                    && !entry.link
                    && !entry.name.starts_with('.')
                    && !SKIP_DIRS.contains(&entry.name.as_str())
                {
                    stack.push((current.join(&entry.name), child_display));
                }
            }
        }
    }
}

fn matches_raw_dot(name: &str) -> bool {
    name.starts_with('.')
}

fn join_display(display: &str, name: &str) -> String {
    if display.is_empty() || display == "." { name.to_owned() } else { format!("{display}/{name}") }
}

fn glob_body(ws: &Workspace, pattern: &str, run: &ForegroundRun) -> Result<GlobOutcome, ToolError> {
    let arms = glob_arms(pattern)?;
    let root = ws.real_root()?;
    let mut budget = ParentScanBudget::new(run);
    let mut walk = GlobWalk {
        ws,
        root: root.clone(),
        budget: &mut budget,
        run,
        matches: Vec::new(),
        seen: std::collections::BTreeSet::new(),
        stop: false,
    };
    for arm in &arms {
        if walk.stop {
            break;
        }
        let mut start = root.clone();
        let mut start_index = 0_usize;
        if arm.absolute {
            start = PathBuf::from("/");
            // Consume the literal prefix before any magic, staying fenced by the folder.
            for (index, segment) in arm.segments.iter().enumerate() {
                match segment {
                    GlobSegment::Literal(name) => {
                        start = start.join(name);
                        start_index = index + 1;
                    }
                    _ => {
                        start_index = index;
                        break;
                    }
                }
            }
            if !start.starts_with(&root) {
                continue;
            }
        } else {
            // A leading literal folder is resolved before matching, which follows an in-root link.
            while let Some(GlobSegment::Literal(name)) = arm.segments.get(start_index) {
                if start_index + 1 == arm.segments.len() {
                    break;
                }
                let child = start.join(name);
                if !child.starts_with(&root) || !fs::metadata(&child).is_ok_and(|meta| meta.is_dir()) {
                    break;
                }
                start = child;
                start_index += 1;
            }
        }
        let mut display = start.strip_prefix(&root).unwrap_or(&start).to_string_lossy().replace('\\', "/");
        if display == "/" {
            display = String::new();
        }
        if arm.absolute {
            display = start.to_string_lossy().into_owned();
        }
        walk.walk(arm, start_index, &start, &display);
    }
    // A cancellation seen while an unreadable directory was skipped still ends the search.
    run.check("File search cancelled.")?;
    walk.matches.sort();
    Ok(GlobOutcome { matches: walk.matches, warnings: budget.warnings })
}

/// What one glob search produced before formatting.
struct GlobOutcome {
    matches: Vec<String>,
    warnings: Vec<String>,
}

fn glob(ws: &Workspace, call: &ToolCall, run: &ForegroundRun) -> Result<ToolResult, ToolError> {
    let pattern = string_arg(&call.arguments, "pattern")?;
    run.check("File search cancelled.")?;
    validate_pattern(pattern)?;
    let owned = pattern.to_owned();
    let search = Arc::new(ws.clone());
    let slots: Arc<SearchSlots> = Arc::clone(&ws.search_slots);
    let inner_signal = run.signal().clone();
    let outcome =
        slots.run(Some(&inner_signal), run.deadline(), move |search_run| glob_body(&search, &owned, search_run));
    match outcome {
        Ok(outcome) => Ok(ToolResult::text(format_bounded(&outcome.matches, "[no matches]", &outcome.warnings))),
        Err(SearchFailure::Timeout) => {
            Ok(ToolResult::text(format_bounded(&[], "[no matches]", &[SEARCH_STOPPED.to_owned()])))
        }
        Err(SearchFailure::Busy) => Err(err(crate::foreground::SEARCH_BUSY)),
        Err(SearchFailure::Tool(error)) => Err(error),
    }
}

/// `lineMatches`: JS-style matching with a bounded work budget per attempt. A pattern that spends
/// the whole budget keeps retrying until the search deadline or cancellation lands, which is the
/// Rust form of the TS worker being abandoned on its deadline.
fn line_matches(matcher: &fancy_regex::Regex, line: &str, run: &ForegroundRun) -> Result<Option<bool>, ToolError> {
    loop {
        run.check("File search cancelled.")?;
        match matcher.is_match(line) {
            Ok(matched) => return Ok(Some(matched)),
            Err(fancy_regex::Error::RuntimeError(fancy_regex::RuntimeError::BacktrackLimitExceeded)) => {
                if run.deadline_reached() {
                    return Ok(None);
                }
            }
            Err(error) => return Err(err(format!("Invalid regular expression: {error}"))),
        }
    }
}

struct GrepOutcome {
    lines: Vec<String>,
    warnings: Vec<String>,
}

fn grep_body(
    ws: &Workspace,
    root: &Path,
    start: &Path,
    pattern: &str,
    run: &ForegroundRun,
) -> Result<GrepOutcome, ToolError> {
    let matcher = fancy_regex::RegexBuilder::new(pattern)
        .backtrack_limit(GREP_BACKTRACK_LIMIT)
        .build()
        .map_err(|error| err(format!("Invalid regular expression: {error}")))?;
    let mut budget = ParentScanBudget::new(run);
    let mut out: Vec<String> = Vec::new();
    let mut pending = vec![start.to_path_buf()];
    'scan: while let Some(full) = pending.pop() {
        if budget.stopped(run)? {
            break;
        }
        let Ok(stat) = fs::symlink_metadata(&full) else {
            budget.warn("… [search incomplete: unreadable paths skipped]");
            continue;
        };
        if stat.is_dir() {
            let entries = match parent_directory_entries(ws, &full, &mut budget, run) {
                Ok(entries) => entries,
                Err(error) if error.aborted => return Err(error),
                Err(_) => {
                    run.check("File search cancelled.")?;
                    ws.real_root()?;
                    budget.warn("… [search incomplete: unreadable or changed paths skipped]");
                    continue;
                }
            };
            // Reverse push preserves the original sorted depth-first order.
            for entry in entries.iter().rev() {
                if entry.name.starts_with('.') || entry.link {
                    continue;
                }
                if entry.directory && SKIP_DIRS.contains(&entry.name.as_str()) {
                    continue;
                }
                if entry.directory || entry.file {
                    pending.push(full.join(&entry.name));
                }
            }
            continue;
        }
        if !stat.is_file() {
            continue;
        }
        if stat.len() > MAX_GREP_FILE_BYTES {
            budget.warn("… [search incomplete: oversized files skipped]");
            continue;
        }
        let remaining = MAX_GREP_BYTES.saturating_sub(budget.bytes);
        if remaining <= 1 {
            budget.warn(&format!("… [scan stopped after {MAX_GREP_BYTES} bytes]"));
            break;
        }
        let read = match read_parent_file(ws, root, &full, (MAX_GREP_FILE_BYTES as usize).min(remaining - 1), run) {
            Ok(read) => read,
            Err(error) if error.aborted => return Err(error),
            Err(_) => {
                run.check("File search cancelled.")?;
                ws.real_root()?;
                budget.warn("… [search incomplete: unreadable or changed paths skipped]");
                continue;
            }
        };
        budget.bytes += read.2;
        if read.1 {
            if remaining <= MAX_GREP_FILE_BYTES as usize + 1 {
                budget.warn(&format!("… [scan stopped after {MAX_GREP_BYTES} bytes]"));
                break;
            }
            budget.warn("… [search incomplete: oversized files skipped]");
            continue;
        }
        let text = String::from_utf8_lossy(&read.0).into_owned();
        let lines: Vec<&str> = text.split('\n').collect();
        for (index, line) in lines.iter().enumerate() {
            if index % 128 == 0 && budget.stopped(run)? {
                break 'scan;
            }
            match line_matches(&matcher, line, run)? {
                Some(true) => {
                    if out.len() == MAX_GREP_MATCHES {
                        budget.warn(&format!("… [truncated at {MAX_GREP_MATCHES} matches]"));
                        budget.stopped = true;
                        break 'scan;
                    }
                    let relative = full.strip_prefix(root).unwrap_or(&full).to_string_lossy().replace('\\', "/");
                    out.push(format!("{relative}:{}: {}", index + 1, slice_utf16(js_trim(line), 200)));
                }
                Some(false) => {}
                None => {
                    budget.warn(SEARCH_STOPPED);
                    budget.stopped = true;
                    break 'scan;
                }
            }
        }
    }
    ws.real_root()?;
    Ok(GrepOutcome { lines: out, warnings: budget.warnings })
}

fn grep(ws: &Workspace, call: &ToolCall, run: &ForegroundRun) -> Result<ToolResult, ToolError> {
    let pattern = string_arg(&call.arguments, "pattern")?.to_owned();
    let p = optional_string_arg(&call.arguments, "path")?.unwrap_or(".").to_owned();
    run.check("File search cancelled.")?;
    validate_pattern(&pattern)?;
    let (root, start) = ws.resolve_existing(&p)?;
    let search = Arc::new(ws.clone());
    let slots: Arc<SearchSlots> = Arc::clone(&ws.search_slots);
    let inner_signal = run.signal().clone();
    let deadline = run.deadline();
    let outcome = slots
        .run(Some(&inner_signal), deadline, move |search_run| grep_body(&search, &root, &start, &pattern, search_run));
    match outcome {
        Ok(outcome) => Ok(ToolResult::text(format_bounded(&outcome.lines, "[no matches]", &outcome.warnings))),
        Err(SearchFailure::Timeout) => {
            Ok(ToolResult::text(format_bounded(&[], "[no matches]", &[SEARCH_STOPPED.to_owned()])))
        }
        Err(SearchFailure::Busy) => Err(err(crate::foreground::SEARCH_BUSY)),
        Err(SearchFailure::Tool(error)) => Err(error),
    }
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

/// `boundedToolOutput(text, limit)`: retained through the durable sink when the host attached one.
fn bounded_tool_output(text: &str, limit: usize, sink: Option<&crate::tool_output_context::OutputSink>) -> String {
    crate::tool_output_context::bounded_tool_output(text, limit, sink)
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
    /// `beforeFileWrite`, `afterFileStat` and the other observable steps.
    pub observer: WorkspaceObserver,
    /// The durable tool-output sink (`createDurableToolOutputs`): when set, an oversized
    /// `run_command` result is retained and its preview carries a `read_tool_output` handle.
    pub output_sink: Option<crate::tool_output_context::OutputSink>,
    /// `leftovers`: hands what a command leaves running to the chat's background jobs.
    pub leftovers: Option<Arc<dyn CommandLeftovers>>,
    /// Test seam: the foreground admission pool (defaults to the process-wide one).
    pub foreground_reads: Option<Arc<ForegroundReadOperations>>,
    /// Test seam: the search matcher capacity (defaults to the process-wide one).
    pub search_slots: Option<Arc<SearchSlots>>,
    /// Caller's canonical read fence (`CodingToolOptions.assertReadPath`).
    pub assert_read_path: Option<AssertReadPath>,
}

/// What a leftover handoff answered: a line for the tool result and whether a job now owns them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftoverHandoff {
    /// The line the tool result carries.
    pub note: String,
    /// A job now tracks the group (and reads its output, when it kept it open).
    pub adopted: bool,
}

/// `CodingToolOptions.leftovers`: the chat's background-job registry as `run_command` sees it.
pub trait CommandLeftovers: Send + Sync {
    /// `begin()`: one command's handoff session.
    fn begin(&self) -> Box<dyn LeftoverSession>;
}

/// One command's handoff (`leftovers.begin()`'s result).
pub trait LeftoverSession: Send {
    /// Variables the command runs with (the job marker), over the hardened environment.
    fn env(&self) -> Vec<(String, String)>;
    /// `adopt(processGroup, command, description, output)`: a line for the result, if any. An
    /// `Err` is a failed look; `output` is set when the leftovers kept the command's output open
    /// and must be read by the adopter (an unadopted one is drained here).
    fn adopt(
        &mut self,
        group: i32,
        command: &str,
        description: Option<&str>,
        output: Option<&LeftoverOutput>,
    ) -> Result<Option<LeftoverHandoff>, String>;
    /// `release()`: after the command, however it ended.
    fn release(&mut self) {}
    /// `finished(command)`: after each command (a cancelled push may still have landed).
    fn finished(&mut self, _command: &str) {}
}

/// How long after the shell exits a command whose leftovers hold its output returns.
const LEFTOVER_RELEASE: Duration = Duration::from_millis(1_500);

/// `untrackedLeftoversNote`: leftovers no job took still run, so the agent is told how to stop them.
fn untracked_leftovers_note(group: i32) -> String {
    format!(
        "[Aiden: this command left processes running that Aiden could not take over, so they are not tracked or shown to the person and keep running after this chat. If they should not keep running, stop them yourself with: kill -- -{group}]"
    )
}

impl CodingToolsOptions {
    /// Options with the default deadline and no extra `PATH` entries.
    pub fn new(env: Vec<(String, String)>, clock: Arc<dyn Clock>) -> Self {
        Self {
            env,
            path_prefix: Arc::new(|| None),
            timeout: COMMAND_TIMEOUT,
            clock,
            before_write_commit: None,
            observer: WorkspaceObserver::default(),
            output_sink: None,
            leftovers: None,
            foreground_reads: None,
            search_slots: None,
            assert_read_path: None,
        }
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
    let description = call.arguments.as_object().and_then(|o| o.get("description")).and_then(Value::as_str);
    let mut session = options.leftovers.as_ref().map(|leftovers| leftovers.begin());
    let outcome = run_with_leftovers(ws, options, command, description, signal, session.as_deref_mut());
    if let Some(session) = session.as_mut() {
        session.release();
        // Noticing what the command did never fails the command.
        session.finished(command);
    }
    outcome
}

fn run_with_leftovers(
    ws: &Workspace,
    options: &CodingToolsOptions,
    command: &str,
    description: Option<&str>,
    signal: Option<&AbortSignal>,
    mut session: Option<&mut (dyn LeftoverSession + 'static)>,
) -> Result<ToolResult, ToolError> {
    let mut env = run_command_env(&options.env, (options.path_prefix)().as_deref());
    if let Some(session) = session.as_deref() {
        for (name, value) in session.env() {
            match env.iter_mut().find(|(k, _)| *k == name) {
                Some(entry) => entry.1 = value,
                None => env.push((name, value)),
            }
        }
    }
    let (result, leftover_output) = run_bounded_shell_command_releasing(
        &BoundedShellOptions {
            command: command.to_owned(),
            cwd: ws.lexical.clone(),
            env,
            timeout: options.timeout,
            max_output_bytes: MAX_COMMAND_OUTPUT_BYTES,
            signal: signal.cloned(),
            input: None,
            clock: Arc::clone(&options.clock),
        },
        session.is_some().then_some(LEFTOVER_RELEASE),
    )
    .map_err(|e| err(e.to_string()))?;
    if result.aborted {
        return Err(ToolError { message: "Command cancelled.".to_owned(), aborted: true });
    }
    let handoff = match (session.as_mut(), result.leftover_process_group) {
        (Some(session), Some(group)) => {
            session.adopt(group, command, description, leftover_output.as_ref()).ok().flatten()
        }
        _ => None,
    };
    let adopted = handoff.as_ref().is_some_and(|h| h.adopted);
    if !adopted && let Some(output) = &leftover_output {
        // Not tracked (a refused handoff too): keep their output flowing so a full pipe never stalls them.
        output.resume();
    }
    // Leftovers no job took (refused, unconfirmed, or a failed look) still run: say how to stop them.
    let untracked = match result.leftover_process_group {
        Some(group) if !adopted && process_group_still_runs(group) => Some(if handoff.is_some() {
            format!("[To stop them: kill -- -{group}]")
        } else {
            untracked_leftovers_note(group)
        }),
        _ => None,
    };
    let parts: Vec<&str> = [
        Some(result.stdout.as_str()),
        Some(result.stderr.as_str()),
        handoff.as_ref().map(|h| h.note.as_str()),
        untracked.as_deref(),
    ]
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
        return Ok(ToolResult::text(bounded_tool_output(&text, MAX_OUTPUT_CHARS, options.output_sink.as_ref())));
    }
    let reason = if result.timed_out {
        "Command timed out.".to_owned()
    } else if result.output_limit_exceeded {
        "Command exceeded the output limit.".to_owned()
    } else {
        format!("Command exited with error (code {}).", result.exit_code.map_or("?".to_owned(), |c| c.to_string()))
    };
    let text = if combined.is_empty() { reason } else { format!("{reason}\n{combined}") };
    Err(err(bounded_tool_output(&text, MAX_OUTPUT_CHARS, options.output_sink.as_ref())))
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
    build_tools_at(Workspace::new(root), options)
}

/// `buildPinnedCodingTools`: the same set bound to one verified workspace incarnation. Building
/// fails when the folder is not the incarnation the caller captured.
pub fn build_pinned_coding_tools(
    root: impl AsRef<Path>,
    options: CodingToolsOptions,
    expected: Option<&PinnedWorkspaceIdentity>,
) -> Result<Vec<ToolSpec>, ToolError> {
    let root = root.as_ref();
    let pinned = pin_root(root, expected)?;
    let mut workspace = Workspace::new(&pinned.lexical);
    workspace.pinned = Some(pinned);
    Ok(build_tools_at(workspace, options))
}

fn build_tools_at(workspace: Workspace, options: CodingToolsOptions) -> Vec<ToolSpec> {
    let mut workspace = workspace;
    workspace.before_write_commit = options.before_write_commit.clone();
    workspace.observer = options.observer.clone();
    workspace.search_slots =
        options.search_slots.clone().unwrap_or_else(|| Arc::new(crate::foreground::search_slots().clone()));
    workspace.assert_read_path = options.assert_read_path.clone();
    let pool = options.foreground_reads.clone().unwrap_or_else(|| Arc::new(foreground_reads().clone()));
    let ws = Arc::new(workspace);
    let bind =
        |f: fn(&Workspace, &ToolCall, Option<&AbortSignal>) -> Result<ToolResult, ToolError>| -> crate::seam::Execute {
            let ws = Arc::clone(&ws);
            Arc::new(move |call, signal| f(&ws, call, signal))
        };
    // `withForegroundReadScope`: admission, the search deadline and the matcher capacity around
    // every read; the slot outlives a cancelled call until the operation really ends.
    let scope = |name: &'static str,
                 f: fn(&Workspace, &ToolCall, &ForegroundRun) -> Result<ToolResult, ToolError>|
     -> crate::seam::Execute {
        let ws = Arc::clone(&ws);
        let pool = Arc::clone(&pool);
        let deadline = (name != "read_file").then(|| Duration::from_millis(crate::foreground::SEARCH_DEADLINE_MS));
        Arc::new(move |call, signal| {
            let ws = Arc::clone(&ws);
            let call = call.clone();
            pool.run(
                signal,
                deadline,
                move |run| f(&ws, &call, run).map_err(Into::into),
                || ToolResult::text(SEARCH_STOPPED),
            )
        })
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
            scope("read_file", read_file),
        ),
        spec(
            "list_dir",
            "List Directory",
            "List the entries of a directory in the workspace folder.",
            json!({"type": "object", "properties": {"path": {"type": "string", "description": "Directory relative to the workspace folder (default root)."}}}),
            ReplayPolicy::Safe,
            scope("list_dir", list_dir),
        ),
        spec(
            "glob",
            "Find Files",
            "Find files in the workspace folder matching a glob pattern, e.g. \"src/**/*.ts\". Large searches return an incomplete-result notice.",
            json!({"type": "object", "required": ["pattern"], "properties": {"pattern": {"type": "string", "maxLength": 1000, "description": "Glob pattern relative to the workspace folder."}}}),
            ReplayPolicy::Safe,
            scope("glob", glob),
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
            scope("grep", grep),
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

/// `writeConfinedWorkspaceText` options.
#[derive(Default, Clone, Copy)]
pub struct ConfinedWriteOptions<'a> {
    /// `Some(Some(hash))`: the file must still have this content; `Some(None)`: it must not exist.
    pub expected_sha256: Option<Option<&'a str>>,
    /// Default `true`; `false` refuses any link on the path, even one that stays inside.
    pub follow_links: bool,
    /// The call's cancellation.
    pub signal: Option<&'a AbortSignal>,
    /// The test observer (`beforeWriteCommit`).
    pub observer: Option<&'a WorkspaceObserver>,
}

impl<'a> ConfinedWriteOptions<'a> {
    /// The defaults: follow in-root links, no content expectation.
    pub fn new() -> Self {
        Self { expected_sha256: None, follow_links: true, signal: None, observer: None }
    }
}

/// `writeConfinedWorkspaceText`: Aiden's own text file, written with `write_file`'s protections.
pub fn write_confined_workspace_text(
    root: impl AsRef<Path>,
    relative_path: &str,
    text: &str,
    options: ConfinedWriteOptions<'_>,
) -> Result<(), ToolError> {
    let pinned = pin_root(root.as_ref(), None)?;
    let workspace = {
        let mut workspace = Workspace::new(&pinned.lexical);
        workspace.pinned = Some(pinned);
        workspace
    };
    let (full, committed) = if options.follow_links {
        let (_, full) = workspace.resolve_writable(relative_path)?;
        let committed = relative(&workspace.real_root()?, &full);
        (full, committed)
    } else {
        let lexical = workspace.resolve_lexical(relative_path)?;
        let real_root = workspace.real_root()?;
        let rest = lexical.strip_prefix(&workspace.lexical).unwrap_or(Path::new(""));
        let segments: Vec<String> = rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        if segments.is_empty() {
            return Err(err(format!("Path \"{relative_path}\" is the workspace folder itself.")));
        }
        let mut current = real_root.clone();
        for (index, segment) in segments.iter().enumerate() {
            current = current.join(segment);
            match fs::symlink_metadata(&current) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(err(format!(
                            "Path \"{relative_path}\" goes through a link, and this file is only written to a real path."
                        )));
                    }
                    if index < segments.len() - 1 && !meta.is_dir() {
                        return Err(err(format!("Path \"{relative_path}\" goes through a file that isn't a folder.")));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                Err(error) => return Err(io_err(&error)),
            }
        }
        if let Some(observer) = options.observer
            && let Some(hook) = &observer.before_write_commit
        {
            hook();
        }
        check_aborted(options.signal, "File write cancelled.")?;
        (current, segments.join("/"))
    };
    assert_may_write(relative_path, &workspace.real_root()?, &full)?;
    let existing = read_preimage(&full, relative_path)?;
    match options.expected_sha256 {
        Some(None) if existing.is_some() => {
            return Err(err(format!("{relative_path} already exists, so it was not replaced.")));
        }
        Some(Some(expected)) if existing.as_ref().is_some_and(|preimage| preimage.sha256 != expected) => {
            return Err(err(format!("{relative_path} changed since it was read, so it was not replaced.")));
        }
        _ => {}
    }
    check_aborted(options.signal, "File write cancelled.")?;
    workspace.real_root()?;
    let pinned = workspace.pinned.as_ref().ok_or_else(root_changed)?;
    commit_pinned(pinned, &committed, existing.as_ref(), text.as_bytes(), CommitKind::Write)
}

/// `writeWorkspaceBinaryFile` options.
#[derive(Default, Clone, Copy)]
pub struct BinaryWriteOptions<'a> {
    /// `Some(false)` is create-only: an existing file is refused.
    pub replace: Option<bool>,
    /// The call's cancellation.
    pub signal: Option<&'a AbortSignal>,
}

/// `writeWorkspaceBinaryFile`: a generated image written inside the workspace, never through a
/// link and never into a hidden folder. Returns the path relative to the folder.
pub fn write_workspace_binary_file(
    root: impl AsRef<Path>,
    supplied_path: &str,
    bytes: &[u8],
    options: BinaryWriteOptions<'_>,
) -> Result<String, ToolError> {
    let pinned = pin_root(root.as_ref(), None)?;
    let workspace = {
        let mut workspace = Workspace::new(&pinned.lexical);
        workspace.pinned = Some(pinned);
        workspace
    };
    check_aborted(options.signal, "File write cancelled.")?;
    let (_, full) = workspace.resolve_writable(supplied_path)?;
    assert_may_write(supplied_path, &workspace.real_root()?, &full)?;
    // The named file itself is never followed: a link there would turn its target into an image.
    let lexical = workspace.resolve_lexical(supplied_path)?;
    if fs::symlink_metadata(&lexical).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(err(format!(
            "{supplied_path} is a link, and a generated image is only written to a real file, never through a link."
        )));
    }
    let existing = read_preimage(&full, supplied_path)?;
    if existing.is_some() && options.replace == Some(false) {
        return Err(err(format!(
            "{supplied_path} already exists, and only the file the approval named may be replaced."
        )));
    }
    check_aborted(options.signal, "File write cancelled.")?;
    let real_root = workspace.real_root()?;
    let relative_path = relative(&real_root, &full);
    // A linked folder can lead into .git or .ssh even when the named path has no hidden folder.
    let parents: Vec<&str> = relative_path.split('/').collect();
    if parents[..parents.len().saturating_sub(1)].iter().any(|segment| segment.starts_with('.')) {
        return Err(err(format!(
            "{supplied_path} leads into a hidden folder (one whose name starts with a dot), where a generated image is never written."
        )));
    }
    let pinned = workspace.pinned.as_ref().ok_or_else(root_changed)?;
    commit_pinned(pinned, &relative_path, existing.as_ref(), bytes, CommitKind::Write)?;
    Ok(relative_path)
}
