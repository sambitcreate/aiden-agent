//! Shared utilities, path containment, bounded file hashing, board records, consent,
//! zoom gate, and cancellation primitives for `aiden_design_canvas::components`.

use aiden_core::{Clock as _, SystemClock, utf16_len, utf16_prefix};
use aiden_design_core::design_app::{DesignAppPhase, DesignAppProblem, FrameworkId, PackageManagerName};
use aiden_fs::{open_no_follow, read_regular_file};
use aiden_shared::agent_command_environment::agent_shell_command_environment;
use aiden_tools::model_file_policy::{ProtectedPathFinalKind, is_protected_credential_path};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::IpAddr;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, oneshot};

pub use crate::app_server_a::app_records::{DesignAppRecords, DesignBoardConsentRecord, DesignBoardRuntime};
pub use crate::canvas_store::zoom_gate::{
    DesignZoomGate, ZoomGateAbortSignal, ZoomGateAbortedError, ZoomGuard, create_design_zoom_gate,
};

/// IPC channel for requesting consent from a desktop window.
pub const DESIGN_APP_CONSENT_CHANNEL: &str = "designApp:consent";
/// IPC channel for closing a pending consent card on a desktop window.
pub const DESIGN_APP_CONSENT_CLOSED_CHANNEL: &str = "designApp:consentClosed";
/// Default consent card timeout (2 minutes).
pub const DESIGN_APP_CONSENT_TIMEOUT_MS: u64 = 2 * 60_000;
/// Maximum pending consent cards at once.
const MAX_PENDING_CONSENTS: usize = 16;
/// Maximum remembered declines.
const DECLINED_KEPT: usize = 500;
/// Record caps matching `DESIGN_APP_RECORD_CAPS`.
pub const DESIGN_APP_RECORD_MAX_WORKSPACES: usize = 256;
/// Max app roots retained per workspace record bucket.
pub const DESIGN_APP_RECORD_MAX_APP_ROOTS: usize = 16;
/// Maximum log bytes per read.
pub const DESIGN_APP_LOG_MAX_BYTES: usize = 256 * 1024;
/// Exposure poll interval while starting (ms).
pub const DESIGN_APP_POLL_STARTING_MS: u64 = 500;
/// Exposure poll interval while running (ms).
pub const DESIGN_APP_POLL_RUNNING_MS: u64 = 5_000;
/// Presence grace period before stopping idle boards (ms).
pub const DESIGN_APP_PRESENCE_GRACE_MS: u64 = 60_000;
/// Consecutive socket probe failures before stopping with `exposure-unknown`.
pub const DESIGN_APP_EXPOSURE_FAILURES: usize = 3;

const TELEMETRY_OFF: [(&str, &str); 6] = [
    ("NEXT_TELEMETRY_DISABLED", "1"),
    ("ASTRO_TELEMETRY_DISABLED", "1"),
    ("NUXT_TELEMETRY_DISABLED", "1"),
    ("GATSBY_TELEMETRY_DISABLED", "1"),
    ("NG_CLI_ANALYTICS", "false"),
    ("DO_NOT_TRACK", "1"),
];

/// Current Unix epoch time in milliseconds.
pub fn epoch_ms() -> u64 {
    u64::try_from(SystemClock::new().now_ms()).unwrap_or(0)
}

/// Lexically normalize a path (collapsing `.` and `..` without touching disk).
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    let mut is_abs = false;
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => {
                is_abs = true;
                out.push(comp.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if let Some(last) = out.components().next_back() {
                    match last {
                        Component::Normal(_) => {
                            out.pop();
                        }
                        Component::RootDir | Component::Prefix(_) => {}
                        Component::ParentDir | Component::CurDir => out.push(".."),
                    }
                } else if !is_abs {
                    out.push("..");
                }
            }
            Component::Normal(s) => out.push(s),
        }
    }
    if out.as_os_str().is_empty() { if is_abs { PathBuf::from("/") } else { PathBuf::from(".") } } else { out }
}

/// Resolve `target` against `base` (equivalent to Node's `path.resolve(base, target)`).
pub fn resolve_path(base: &Path, target: &str) -> PathBuf {
    let candidate = Path::new(target);
    if candidate.is_absolute() { normalize_lexical(candidate) } else { normalize_lexical(&base.join(candidate)) }
}

/// Compute relative path from `from` to `to` (equivalent to Node's `path.relative(from, to)`).
pub fn relative_path(from: &Path, to: &Path) -> PathBuf {
    let from_norm = normalize_lexical(from);
    let to_norm = normalize_lexical(to);
    let from_comps: Vec<Component<'_>> = from_norm.components().collect();
    let to_comps: Vec<Component<'_>> = to_norm.components().collect();
    let mut common = 0usize;
    while common < from_comps.len() && common < to_comps.len() && from_comps[common] == to_comps[common] {
        common += 1;
    }
    let mut result = PathBuf::new();
    for comp in &from_comps[common..] {
        if matches!(comp, Component::Normal(_)) {
            result.push("..");
        }
    }
    for comp in &to_comps[common..] {
        result.push(comp.as_os_str());
    }
    result
}

/// Convert a path to POSIX forward-slash string.
pub fn to_posix_string(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if std::path::MAIN_SEPARATOR == '/' { raw.into_owned() } else { raw.replace(std::path::MAIN_SEPARATOR, "/") }
}

/// Whether `child` is lexically equal to or inside `parent` (`isPathInside`).
pub fn is_path_inside(parent: &Path, child: &Path) -> bool {
    let p_norm = normalize_lexical(parent);
    let c_norm = normalize_lexical(child);
    if p_norm.is_absolute() != c_norm.is_absolute() {
        return false;
    }
    let rel = relative_path(&p_norm, &c_norm);
    if rel.as_os_str().is_empty() {
        return true;
    }
    if rel.is_absolute() {
        return false;
    }
    !matches!(rel.components().next(), Some(Component::ParentDir))
}

/// Returns a relative POSIX path from `workspace_real` to `abs_path`, or `""` if equal,
/// or checks protected credential policy for files inside `workspace_real`.
pub fn is_refused_workspace_credential(workspace_real: &Path, abs_path: &Path) -> bool {
    let rel = to_posix_string(&relative_path(workspace_real, abs_path));
    if rel.is_empty() || rel == ".." || rel.starts_with("../") {
        return false;
    }
    is_protected_credential_path(&rel, ProtectedPathFinalKind::File)
}

/// SHA-256 hex digest of bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_encode(&hasher.finalize())
}

/// Encode bytes as lowercase hex string.
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Result of `hash_bounded`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HashResult {
    /// Regular file within cap, hashed with SHA-256.
    Hash(String),
    /// File does not exist (`ENOENT`).
    Missing,
    /// Symlink, non-regular file, over cap, or I/O error.
    Unreadable,
}

/// SHA-256 of a regular file of at most `cap` bytes, opened with `O_RDONLY | O_NOFOLLOW | O_NONBLOCK`.
pub fn hash_bounded(file_path: &Path, cap: u64) -> HashResult {
    let mut file = match open_no_follow(file_path) {
        Ok(f) => f,
        Err(err) => {
            return if err.kind() == ErrorKind::NotFound { HashResult::Missing } else { HashResult::Unreadable };
        }
    };
    let Ok(meta) = file.metadata() else {
        return HashResult::Unreadable;
    };
    if !meta.is_file() {
        return HashResult::Unreadable;
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                total = total.saturating_add(n as u64);
                if total > cap {
                    return HashResult::Unreadable;
                }
                hasher.update(&buf[..n]);
            }
            Err(_) => return HashResult::Unreadable,
        }
    }
    HashResult::Hash(hex_encode(&hasher.finalize()))
}

/// Reads a regular file of at most `cap` bytes without following symlinks, decoding UTF-8 lossily
/// like Node's `readFileSync(..., "utf8")`.
pub fn read_bounded(file_path: &Path, cap: u64) -> Option<String> {
    let bytes = read_regular_file(file_path, Some(cap), None).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Writes `bytes` to `path`, creating the file with mode `0600` at open time.
pub fn write_file_0600(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    file.write_all(bytes)?;
    file.flush()
}

/// Atomically writes `bytes` to `path` via a sibling mode-`0600` temp file and rename.
pub fn write_file_atomic_0600(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::new(ErrorKind::InvalidInput, "target path has no parent directory"))?;
    let file_name = path.file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("file");
    let tmp_path = parent.join(format!(".{file_name}.tmp-{}", uuid::Uuid::new_v4()));
    let write_res = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp_path)?;
        file.write_all(bytes)?;
        file.flush()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        drop(std::fs::remove_file(&tmp_path));
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        drop(std::fs::remove_file(&tmp_path));
        return Err(err);
    }
    Ok(())
}

/// Exact device:inode identity string (`folderIdentity`).
pub fn folder_identity(meta: &std::fs::Metadata) -> String {
    format!("{}:{}", meta.dev(), meta.ino())
}

/// Parse a `package.json` string into a JSON object, returning `None` on invalid JSON or non-object.
pub fn parse_package_json(text: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    match serde_json::from_str::<serde_json::Value>(text).ok()? {
        serde_json::Value::Object(map) => Some(map),
        _ => None,
    }
}

/// Last `lines` lines of `text` (after trimming trailing whitespace), capped to at most `max_chars` UTF-16 code units.
pub fn last_lines(text: &str, lines: usize, max_chars: usize) -> String {
    let trimmed = text.trim_end_matches(char::is_whitespace);
    let all_lines: Vec<&str> = trimmed.split('\n').collect();
    let start = all_lines.len().saturating_sub(lines);
    let kept = all_lines[start..].join("\n");
    if utf16_len(&kept) <= max_chars {
        return kept;
    }
    let mut used = 0usize;
    let mut start_byte = kept.len();
    for (byte, ch) in kept.char_indices().rev() {
        let len = ch.len_utf16();
        if used + len > max_chars {
            break;
        }
        used += len;
        start_byte = byte;
    }
    kept[start_byte..].to_owned()
}

/// Truncate `s` to at most `max_chars` UTF-16 code units cleanly on a UTF-8 boundary.
pub fn clip_chars(s: &str, max_chars: usize) -> &str {
    utf16_prefix(s, max_chars)
}

/// Whether `address` is strictly a loopback address (`127.0.0.0/8`, `::1`, `::ffff:127.0.0.0/8`, `localhost`).
pub fn is_loopback_address(address: &str) -> bool {
    let trimmed = address.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => v4.is_loopback(),
            IpAddr::V6(v6) => {
                if v6.is_loopback() {
                    return true;
                }
                if let Some(v4) = v6.to_ipv4_mapped() {
                    return v4.is_loopback();
                }
                false
            }
        };
    }
    false
}

/// One listening socket reported for a design job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListeningSocket {
    /// Optional PID owning the socket.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Bound address string.
    pub address: String,
    /// Bound port.
    pub port: u16,
}

/// Return all sockets whose address is NOT loopback.
pub fn exposed_sockets(sockets: &[ListeningSocket]) -> Vec<ListeningSocket> {
    sockets.iter().filter(|s| !is_loopback_address(&s.address)).cloned().collect()
}

/// Whether an env variable name is scrubbed from design launch environments.
fn is_scrubbed_env(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    name == "NODE_ENV"
        || name == "INIT_CWD"
        || upper.starts_with("ELECTRON_")
        || upper.starts_with("AIDEN_")
        || name.starts_with("npm_")
        || name.to_ascii_lowercase().starts_with("npm_config_")
}

/// Build the scrubbed launch environment for board install and runner spawns (`launchEnvironment`).
pub fn launch_environment(
    base_env: &BTreeMap<String, String>,
    bin_dirs: &[PathBuf],
    provider_keys: &[String],
) -> BTreeMap<String, String> {
    let provider_set: HashSet<&str> = provider_keys.iter().map(String::as_str).collect();
    let mut result = agent_shell_command_environment(base_env.clone(), cfg!(target_os = "macos"));
    result.retain(|name, _| !is_scrubbed_env(name) && !provider_set.contains(name.as_str()));
    if !bin_dirs.is_empty() {
        let mut parts: Vec<String> = bin_dirs.iter().map(|d| d.to_string_lossy().into_owned()).collect();
        if let Some(existing_path) = result.get("PATH")
            && !existing_path.is_empty()
        {
            parts.push(existing_path.clone());
        }
        result.insert("PATH".to_owned(), parts.join(":"));
    }
    result.insert("BROWSER".to_owned(), "none".to_owned());
    result.insert("FORCE_COLOR".to_owned(), "0".to_owned());
    result.insert("COREPACK_ENABLE_DOWNLOAD_PROMPT".to_owned(), "0".to_owned());
    for (name, value) in TELEMETRY_OFF {
        result.entry(name.to_owned()).or_insert_with(|| value.to_owned());
    }
    result
}

/// Who started a board or action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignStartedBy {
    /// Initiated directly by the person.
    Person,
    /// Initiated by Aiden.
    Aiden,
}

/// Status of one component board server (`DesignBoardStatus`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignBoardStatus {
    /// Workspace id.
    pub workspace_id: String,
    /// App root (`.` or POSIX relative path).
    pub app_root: String,
    /// Detected framework id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub framework: Option<FrameworkId>,
    /// Human-readable framework label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub framework_label: Option<String>,
    /// Lifecycle phase.
    pub phase: DesignAppPhase,
    /// Epoch ms when phase last changed.
    pub since: u64,
    /// Loopback origin while running.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Bound port while running.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Who started it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_by: Option<DesignStartedBy>,
    /// Exit code if crashed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<Option<i32>>,
    /// Signal name if crashed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    /// Bounded output tail if crashed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tail: Option<String>,
    /// Problem if stopped/crashed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<DesignAppProblem>,
    /// Runtime mode.
    pub runtime: DesignBoardRuntime,
    /// Monotonic revision counter.
    pub revision: u64,
}

/// Snapshot of all component boards for one workspace (`DesignBoardSnapshot`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignBoardSnapshot {
    /// Workspace id.
    pub workspace_id: String,
    /// Board statuses in this workspace.
    pub boards: Vec<DesignBoardStatus>,
}

/// Source of package manager detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BoardPackageManagerSource {
    /// Detected from lockfile.
    Lockfile,
    /// Detected from `packageManager` field.
    Field,
    /// No manager detected.
    None,
}

/// Package manager metadata on a detected app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardPackageManagerInfo {
    /// Detected manager name, or `None` on conflict/unsupported/absent.
    pub name: Option<PackageManagerName>,
    /// Detection source.
    pub source: BoardPackageManagerSource,
    /// Lockfile name if found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lockfile: Option<String>,
    /// Levels upward from app root to lockfile.
    pub lockfile_levels_up: usize,
    /// Conflicting managers when `name` is `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict: Option<Vec<PackageManagerName>>,
    /// `packageManager` field manager if conflicting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<PackageManagerName>,
    /// Unsupported manager name (e.g. `"deno"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unsupported: Option<String>,
}

impl Default for BoardPackageManagerInfo {
    fn default() -> Self {
        Self {
            name: Some(PackageManagerName::Npm),
            source: BoardPackageManagerSource::Lockfile,
            lockfile: Some("package-lock.json".to_owned()),
            lockfile_levels_up: 0,
            conflict: None,
            field: None,
            unsupported: None,
        }
    }
}

/// Detected web app descriptor consumed by board runtime, discovery, and server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedBoardApp {
    /// App root (`.` or POSIX relative path).
    pub root: String,
    /// Install root.
    pub install_root: String,
    /// Detected framework.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub framework: Option<FrameworkId>,
    /// Chosen dev script.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// Available scripts.
    pub scripts: Vec<String>,
    /// Whether the app uses React.
    pub uses_react: bool,
    /// Whether dependencies are installed.
    pub installed: bool,
    /// Whether this is a scaffolded design mock app.
    #[serde(default)]
    pub mock: bool,
    /// Package manager info.
    pub package_manager: BoardPackageManagerInfo,
}

/// Framework display label matching `boardFrameworkLabel` in `board-server-main.ts`.
pub fn framework_label(framework: Option<FrameworkId>, mock: bool) -> &'static str {
    if mock {
        return "Design app";
    }
    match framework {
        Some(id) => crate::app_server_a::server_core::framework_label(Some(id)),
        None => "Vite",
    }
}

/// Result of `resolve_board_app_support`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardAppSupport {
    /// Vite-family React app with `vite.config.*`, or scaffolded mock app.
    AppVite,
    /// Next.js React app (uses Aiden's bundled Vite + shims).
    BundledVite,
    /// Non-React app.
    NotReact,
    /// Unsupported React framework or Vite-family app missing `vite.config.*`.
    NotSupported,
}

const VITE_CONFIG_FILES: [&str; 6] =
    ["vite.config.ts", "vite.config.mts", "vite.config.cts", "vite.config.js", "vite.config.mjs", "vite.config.cjs"];

fn has_vite_config_file(app_dir: &Path) -> bool {
    VITE_CONFIG_FILES.iter().any(|name| {
        std::fs::symlink_metadata(app_dir.join(name))
            .map(|m| m.is_file() && !m.file_type().is_symlink())
            .unwrap_or(false)
    })
}

/// Resolves component board runtime support for an app (`resolveBoardAppSupport`).
pub fn resolve_board_app_support(workspace_root: &Path, app: &DetectedBoardApp) -> BoardAppSupport {
    if !app.uses_react {
        return BoardAppSupport::NotReact;
    }
    if app.mock {
        return BoardAppSupport::AppVite;
    }
    if app.framework == Some(FrameworkId::Next) {
        return BoardAppSupport::BundledVite;
    }
    let is_vite_family = matches!(
        app.framework,
        Some(
            FrameworkId::Vite
                | FrameworkId::TanstackRouter
                | FrameworkId::ReactRouter
                | FrameworkId::Remix
                | FrameworkId::TanstackStart
        )
    );
    if !is_vite_family {
        return BoardAppSupport::NotSupported;
    }
    let Ok(workspace_real) = std::fs::canonicalize(workspace_root) else {
        return BoardAppSupport::NotSupported;
    };
    let app_candidate = if app.root == "." {
        workspace_real.clone()
    } else {
        let mut p = workspace_real.clone();
        for seg in app.root.split('/') {
            p.push(seg);
        }
        p
    };
    let Ok(app_real) = std::fs::canonicalize(&app_candidate) else {
        return BoardAppSupport::NotSupported;
    };
    if !is_path_inside(&workspace_real, &app_real) {
        return BoardAppSupport::NotSupported;
    }
    if has_vite_config_file(&app_real) { BoardAppSupport::AppVite } else { BoardAppSupport::NotSupported }
}

/// Lightweight cloneable cancellation token with async notification (mirrors `AbortController` / `AbortSignal`).
#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    inner: Arc<CancellationInner>,
}

#[derive(Debug, Default)]
struct CancellationInner {
    cancelled: Mutex<bool>,
    notify: Notify,
}

impl CancellationToken {
    /// Create a fresh uncancelled token.
    pub fn new() -> Self {
        Self::default()
    }

    /// Trigger cancellation and wake all waiters.
    pub fn cancel(&self) {
        if let Ok(mut guard) = self.inner.cancelled.lock() {
            if *guard {
                return;
            }
            *guard = true;
        }
        self.inner.notify.notify_waiters();
    }

    /// Whether cancellation has been triggered.
    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.lock().map(|g| *g).unwrap_or(true)
    }

    /// Wait asynchronously until cancelled.
    pub async fn cancelled(&self) {
        loop {
            let notified = self.inner.notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
            if self.is_cancelled() {
                return;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// DesignAppConsent (board consent card manager, mirroring app-consent.ts)
// ---------------------------------------------------------------------------

/// Board consent key, separate from launch and attach keys (`boardConsentKey`).
pub fn board_consent_key(workspace_id: &str, app_root: &str) -> String {
    format!("{workspace_id}\0{app_root}\0board")
}

/// Owner kind for consent gating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsentOwnerKind {
    /// Local desktop window.
    Desktop,
    /// Remote mobile/web client.
    Remote,
}

/// Window/generation owner that can display and answer a board consent card.
pub trait BoardConsentOwner: Send + Sync {
    /// Desktop vs remote owner kind.
    fn kind(&self) -> ConsentOwnerKind;
    /// Window identifier (0 means invalid).
    fn id(&self) -> u64;
    /// Document identifier bound to the window.
    fn document_id(&self) -> &str;
    /// Whether the window has been destroyed.
    fn is_destroyed(&self) -> bool;
    /// Send a channel message (`designApp:consent` / `designApp:consentClosed`).
    fn send(&self, channel: &str, payload: serde_json::Value) -> Result<(), String>;
    /// Subscribe to owner invalidation; returns an unsubscribe callback.
    fn on_invalidated(&self, callback: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send>;
}

/// Whether `owner` is a live desktop window eligible to show/start a board (`isDesktopOwner`).
pub fn is_desktop_owner(owner: Option<&Arc<dyn BoardConsentOwner>>) -> bool {
    match owner {
        Some(o) => o.kind() != ConsentOwnerKind::Remote && o.id() != 0 && !o.is_destroyed(),
        None => false,
    }
}

/// Reason a board consent card is being presented.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BoardConsentReason {
    /// First approval for this app root.
    First,
    /// Launch surface or runtime changed.
    Changed,
    /// Bundled runtime needs installation.
    Install,
}

/// One pinned package shown in a bundled-vite install consent card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardConsentPackage {
    /// Package name.
    pub name: String,
    /// Exact pinned version.
    pub version: String,
}

/// Payload of a board consent card (`BoardConsentCard`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardConsentCard {
    /// Always `"board"`.
    pub kind: String,
    /// Chat id.
    pub chat_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// App root.
    pub app_root: String,
    /// Optional package name from `package.json`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_name: Option<String>,
    /// Human-readable framework label.
    pub framework_label: String,
    /// Why consent is being requested.
    pub reason: BoardConsentReason,
    /// Board runtime mode.
    pub runtime: DesignBoardRuntime,
    /// Display command string.
    pub run_command: String,
    /// Optional install command (`npm ci --ignore-scripts --no-audit --no-fund`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_command: Option<String>,
    /// Optional exact packages list for bundled install.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packages: Option<Vec<BoardConsentPackage>>,
    /// Relative launch files included in the fingerprint.
    pub launch_files: Vec<String>,
}

/// User/system answer to a consent card (`DesignAppConsentResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardConsentResult {
    /// Approved by desktop user.
    Allow,
    /// Declined ("Not now").
    Decline,
    /// Timed out without answer.
    Unanswered,
    /// No desktop owner, aborted, or queue full.
    Unavailable,
}

struct PendingConsent {
    key: String,
    owner_id: u64,
    owner_doc: String,
    owner: Arc<dyn BoardConsentOwner>,
    waiters: Vec<oneshot::Sender<BoardConsentResult>>,
    unsubscribe: Option<Box<dyn FnOnce() + Send>>,
    abort_handle: Option<tokio::task::AbortHandle>,
}

struct ConsentState {
    pending: HashMap<String, PendingConsent>,
    declined: VecDeque<String>,
}

/// Consent card coordinator matching `DesignAppConsent` (`app-consent.ts`).
#[derive(Clone)]
pub struct BoardAppConsent {
    timeout_ms: u64,
    state: Arc<Mutex<ConsentState>>,
}

impl BoardAppConsent {
    /// Create a consent manager with the given card timeout.
    pub fn new(timeout_ms: u64) -> Self {
        Self {
            timeout_ms,
            state: Arc::new(Mutex::new(ConsentState { pending: HashMap::new(), declined: VecDeque::new() })),
        }
    }

    fn finish_pending(&self, request_id: &str, result: BoardConsentResult) {
        let entry = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            guard.pending.remove(request_id)
        };
        let Some(mut pending) = entry else {
            return;
        };
        if let Some(handle) = pending.abort_handle.take() {
            handle.abort();
        }
        if let Some(unsub) = pending.unsubscribe.take() {
            unsub();
        }
        if !pending.owner.is_destroyed() {
            drop(pending.owner.send(DESIGN_APP_CONSENT_CLOSED_CHANNEL, serde_json::json!({ "requestId": request_id })));
        }
        for tx in pending.waiters {
            let _ignored = tx.send(result);
        }
    }

    /// Request consent for `key`. Joins an existing pending card for `key` if present.
    pub async fn request(
        &self,
        key: String,
        by: DesignStartedBy,
        card: BoardConsentCard,
        owner: Option<Arc<dyn BoardConsentOwner>>,
        signal: Option<CancellationToken>,
    ) -> BoardConsentResult {
        if signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return BoardConsentResult::Unavailable;
        }
        enum StartConsent {
            Join(oneshot::Receiver<BoardConsentResult>),
            Immediate(BoardConsentResult),
            New { rx: oneshot::Receiver<BoardConsentResult>, request_id: String, owner_arc: Arc<dyn BoardConsentOwner> },
        }

        let start = {
            let Ok(mut guard) = self.state.lock() else {
                return BoardConsentResult::Unavailable;
            };
            // Join existing pending card for same key.
            if let Some(existing) = guard.pending.values_mut().find(|p| p.key == key) {
                let (tx, rx) = oneshot::channel();
                existing.waiters.push(tx);
                StartConsent::Join(rx)
            } else if !is_desktop_owner(owner.as_ref()) {
                StartConsent::Immediate(BoardConsentResult::Unavailable)
            } else if let Some(owner_arc) = owner {
                if by == DesignStartedBy::Aiden && guard.declined.iter().any(|d| d == &key) {
                    StartConsent::Immediate(BoardConsentResult::Decline)
                } else if guard.pending.len() >= MAX_PENDING_CONSENTS {
                    StartConsent::Immediate(BoardConsentResult::Unavailable)
                } else {
                    let request_id = uuid::Uuid::new_v4().to_string();
                    let (tx, rx) = oneshot::channel();
                    let owner_id = owner_arc.id();
                    let owner_doc = owner_arc.document_id().to_owned();
                    guard.pending.insert(
                        request_id.clone(),
                        PendingConsent {
                            key,
                            owner_id,
                            owner_doc,
                            owner: Arc::clone(&owner_arc),
                            waiters: vec![tx],
                            unsubscribe: None,
                            abort_handle: None,
                        },
                    );
                    StartConsent::New { rx, request_id, owner_arc }
                }
            } else {
                StartConsent::Immediate(BoardConsentResult::Unavailable)
            }
        };

        let (rx, request_id, owner_arc) = match start {
            StartConsent::Immediate(res) => return res,
            StartConsent::Join(rx) => {
                if let Some(sig) = signal {
                    return tokio::select! {
                        res = rx => res.unwrap_or(BoardConsentResult::Unavailable),
                        () = sig.cancelled() => BoardConsentResult::Unavailable,
                    };
                }
                return rx.await.unwrap_or(BoardConsentResult::Unavailable);
            }
            StartConsent::New { rx, request_id, owner_arc } => (rx, request_id, owner_arc),
        };

        // Wire owner invalidation callback.
        let this_inval = self.clone();
        let req_inval = request_id.clone();
        let unsub = owner_arc.on_invalidated(Box::new(move || {
            this_inval.finish_pending(&req_inval, BoardConsentResult::Unavailable);
        }));

        // Wire timeout + signal watcher task.
        let this_timer = self.clone();
        let req_timer = request_id.clone();
        let timeout_ms = self.timeout_ms;
        let watcher = tokio::spawn(async move {
            let sleep = tokio::time::sleep(std::time::Duration::from_millis(timeout_ms));
            if let Some(sig) = signal {
                tokio::select! {
                    () = sleep => {
                        this_timer.finish_pending(&req_timer, BoardConsentResult::Unanswered);
                    }
                    () = sig.cancelled() => {
                        this_timer.finish_pending(&req_timer, BoardConsentResult::Unavailable);
                    }
                }
            } else {
                sleep.await;
                this_timer.finish_pending(&req_timer, BoardConsentResult::Unanswered);
            }
        });

        let installed = {
            let Ok(mut guard) = self.state.lock() else {
                watcher.abort();
                unsub();
                return BoardConsentResult::Unavailable;
            };
            if let Some(entry) = guard.pending.get_mut(&request_id) {
                entry.unsubscribe = Some(unsub);
                entry.abort_handle = Some(watcher.abort_handle());
                true
            } else {
                false
            }
        };
        if !installed {
            watcher.abort();
            return rx.await.unwrap_or(BoardConsentResult::Unavailable);
        }

        // Send IPC card payload with requestId.
        let mut payload = serde_json::to_value(&card).unwrap_or(serde_json::Value::Null);
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("requestId".to_owned(), serde_json::Value::String(request_id.clone()));
        }
        if owner_arc.send(DESIGN_APP_CONSENT_CHANNEL, payload).is_err() {
            self.finish_pending(&request_id, BoardConsentResult::Unavailable);
        }

        rx.await.unwrap_or(BoardConsentResult::Unavailable)
    }

    /// Answer a waiting consent card; returns `false` if unknown or owner mismatch.
    pub fn answer(&self, request_id: &str, allow: bool, owner: &dyn BoardConsentOwner) -> bool {
        let should_finish = {
            let Ok(mut guard) = self.state.lock() else {
                return false;
            };
            let Some(pending) = guard.pending.get(request_id) else {
                return false;
            };
            if pending.owner_id != owner.id()
                || pending.owner_doc != owner.document_id()
                || pending.owner.is_destroyed()
                || owner.is_destroyed()
            {
                return false;
            }
            let key = pending.key.clone();
            guard.declined.retain(|k| k != &key);
            if !allow {
                guard.declined.push_back(key);
                while guard.declined.len() > DECLINED_KEPT {
                    guard.declined.pop_front();
                }
            }
            true
        };
        if should_finish {
            self.finish_pending(
                request_id,
                if allow { BoardConsentResult::Allow } else { BoardConsentResult::Decline },
            );
        }
        should_finish
    }

    /// Forget a remembered "Not now" decline for `key`.
    pub fn forget_decline(&self, key: &str) {
        if let Ok(mut guard) = self.state.lock() {
            guard.declined.retain(|k| k != key);
        }
    }

    /// Whether `key` currently has a remembered decline.
    pub fn is_declined(&self, key: &str) -> bool {
        self.state.lock().map(|g| g.declined.iter().any(|k| k == key)).unwrap_or(false)
    }

    /// Close all pending cards and clear declines matching `prefix`.
    pub fn close_all(&self, prefix: &str) {
        let ids: Vec<String> = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            guard.declined.retain(|k| !k.starts_with(prefix));
            guard.pending.iter().filter(|(_, p)| p.key.starts_with(prefix)).map(|(id, _)| id.clone()).collect()
        };
        for id in ids {
            self.finish_pending(&id, BoardConsentResult::Unavailable);
        }
    }
}
