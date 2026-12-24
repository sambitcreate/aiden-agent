//! Settings → About diagnostics support (`main/services/diagnostic-support.ts`): the bounded local
//! status, the privacy-safe JSON.gz export built from the journal snapshot plus the diagnostic
//! health counters and (when the person opts in) local crash dumps, and deleting only diagnostic
//! files.
//!
//! The subagent runtime journal is a later milestone (subagents are v0.4); the bundle keeps its
//! empty shape so a reader sees the same manifest. The export never contains prompts, responses,
//! paths, URLs or credentials: it is built from the journal's already normalized records, every
//! record is re-validated, and a final scan refuses a bundle that still carries
//! URL/path/credential shapes.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use aiden_core::{Clock as _, IdSource, RandomIds};
use aiden_json::{Object, Value};
use base64::Engine as _;
use fancy_regex::Regex as FancyRegex;
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;

use crate::crash_capture::is_unfinished_dump;
use crate::diagnostic_contract::{
    self as contract, Area, Level, exportable_fields, is_diagnostic_code, is_diagnostic_event_name, normalize_fields,
};
use crate::diagnostic_health::DiagnosticHealth;
use crate::diagnostic_journal::{Journal, JournalError, JournalProfile, MAX_DIAGNOSTIC_LOG_FILES};
use crate::diagnostic_ref_salt::{DIAGNOSTIC_REF_SALT_FILE, forget_diagnostic_ref_salt};
use crate::subagent_diagnostics::{SubagentRuntimeJournal, project_subagent_record};

const MAX_EXPORT_BYTES: usize = 64 * 1024 * 1024;
const EXPORT_VERSION: i64 = 1;
/// `MAX_CRASH_DUMPS`.
pub const MAX_CRASH_DUMPS: usize = 3;
/// `MAX_CRASH_DUMP_BYTES`.
pub const MAX_CRASH_DUMP_BYTES: u64 = 16 * 1024 * 1024;
/// `CRASH_DUMP_MAX_AGE_MS`.
pub const CRASH_DUMP_MAX_AGE_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
/// A dump still unfinished after this long belongs to a process that died writing it.
const UNFINISHED_DUMP_MAX_AGE_MS: i64 = 60 * 1_000;

/// `SAFE_DIAGNOSTIC_NAMES`: what status counts besides the journal candidates.
const SAFE_NAMES: [&str; 8] = [
    "aiden.log",
    "aiden-dev.log",
    "aiden-fatal.log",
    "aiden-dev.legacy.log",
    "aiden-dev.legacy.prev.log",
    "subagent-runtime.log",
    "subagent-runtime.prev.log",
    "diagnostic-health.json",
];

/// The extra names `deleteAllDiagnosticData` sweeps after the journal candidates.
const DELETE_NAMES: [&str; 7] = [
    "aiden-dev.prev.log",
    "aiden-dev.legacy.log",
    "aiden-dev.legacy.prev.log",
    "subagent-runtime.log",
    "subagent-runtime.prev.log",
    "diagnostic-health.json",
    DIAGNOSTIC_REF_SALT_FILE,
];

/// The two private roots the support surface reads (`DiagnosticSupportRoots`).
pub struct SupportRoots<'a> {
    /// `<userData>/logs`.
    pub logs_path: &'a Path,
    /// Crashpad's dumps directory.
    pub crash_dumps_path: &'a Path,
}

/// `DiagnosticModeStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticMode {
    /// Capture is on for this run.
    pub enabled: bool,
    /// Always null: local capture ends with the process.
    pub expires_at: Option<String>,
    /// Always true.
    pub disables_on_restart: bool,
    /// `status().diagnosticMode.crashDumpCount`.
    pub crash_dump_count: usize,
}

/// One app run's diagnostic mode (TS's module-level `diagnosticModeEnabled`): off until enabled,
/// never saved, and over when the run drops it. It holds what keeps capture running.
#[derive(Debug)]
pub struct DiagnosticModeSession<G> {
    capture: Mutex<Option<G>>,
}

impl<G> Default for DiagnosticModeSession<G> {
    fn default() -> Self {
        Self::new()
    }
}

impl<G> DiagnosticModeSession<G> {
    /// Off.
    pub const fn new() -> Self {
        Self { capture: Mutex::new(None) }
    }

    fn capture(&self) -> MutexGuard<'_, Option<G>> {
        self.capture.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `diagnosticModeStatus`.
    pub fn status(&self) -> DiagnosticMode {
        DiagnosticMode {
            enabled: self.capture().is_some(),
            expires_at: None,
            disables_on_restart: true,
            crash_dump_count: 0,
        }
    }

    /// `enableLocalCrashCapture(start)`: `start` runs only while the mode is off, and the mode
    /// turns on only when it succeeds.
    pub fn enable<E>(&self, start: impl FnOnce() -> Result<G, E>) -> Result<DiagnosticMode, E> {
        let mut capture = self.capture();
        if capture.is_none() {
            *capture = Some(start()?);
        }
        drop(capture);
        Ok(self.status())
    }
}

/// The process-wide mode behind the free functions.
static DIAGNOSTIC_MODE: DiagnosticModeSession<()> = DiagnosticModeSession::new();

/// `DiagnosticSupportStatus` as Settings → About reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportStatus {
    pub retained_bytes: u64,
    pub file_count: usize,
    pub oldest_at: Option<String>,
    pub newest_at: Option<String>,
    pub sink_failed: bool,
    pub dropped_writes: u64,
    /// Explicit local crash capture, off until the person turns it on.
    pub diagnostic_mode: DiagnosticMode,
}

/// `createDiagnosticExport` options.
pub struct ExportOptions<'a> {
    pub destination: &'a Path,
    pub app_name: &'a str,
    pub app_version: &'a str,
    pub runtime_profile: JournalProfile,
    pub now_ms: i64,
    /// Crashpad's dumps directory (`diagnosticSupportStatus(roots)`'s `crashDumpsPath`).
    pub crash_dumps_path: Option<&'a Path>,
    /// `includeCrashDumps`: only an explicit "include" reads dump contents.
    pub include_crash_dumps: bool,
}

/// `journalCandidateNames()`.
fn journal_candidates() -> Vec<String> {
    let mut names = vec!["aiden-fatal.log".to_owned()];
    for base in ["aiden.log", "aiden-dev.log"] {
        names.push(base.to_owned());
        for index in 1..MAX_DIAGNOSTIC_LOG_FILES {
            names.push(format!("{base}.{index}"));
        }
    }
    names
}

/// `[...journalCandidateNames(), ...SAFE_DIAGNOSTIC_NAMES]` (status).
fn status_candidates() -> Vec<String> {
    let mut names = journal_candidates();
    names.extend(SAFE_NAMES.iter().map(|name| (*name).to_owned()));
    names
}

fn read_private(path: &Path) -> Result<Option<String>, JournalError> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(JournalError::Io(error)),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() || link_count(&metadata) != 1 {
        return Ok(None);
    }
    Ok(Some(std::fs::read_to_string(path)?))
}

#[cfg(unix)]
fn link_count(metadata: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    metadata.nlink()
}

#[cfg(not(unix))]
fn link_count(_metadata: &std::fs::Metadata) -> u64 {
    1
}

fn records_from(text: &str) -> Result<Vec<Value>, JournalError> {
    let mut records = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        match aiden_json::parse(line) {
            Ok(value) => records.push(value),
            Err(error) => return Err(JournalError::UnusablePath(format!("A diagnostic record is not JSON: {error}"))),
        }
    }
    Ok(records)
}

/// One Crashpad dump the support surface may read.
struct CrashDump {
    path: PathBuf,
    name: String,
    bytes: u64,
    mtime_ms: i64,
}

fn modified_ms(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or(0)
}

fn set_private_file_mode(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        drop(std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)));
    }
}

/// `crashDumpCandidates`: only regular single-link `.dmp` files under the dumps root; expired or
/// oversized dumps are removed, the newest three stay (each chmod 0600). Never reads a dump.
fn crash_dump_candidates(dumps_path: &Path, now_ms: i64) -> Result<Vec<CrashDump>, JournalError> {
    create_private_directory(dumps_path)?;
    let entries = std::fs::read_dir(dumps_path)?;
    let mut candidates = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let unfinished = is_unfinished_dump(&name);
        if !name.ends_with(".dmp") && !unfinished {
            continue;
        }
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(JournalError::Io(error)),
        };
        if !file_type.is_file() || file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(JournalError::Io(error)),
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() || link_count(&metadata) != 1 {
            continue;
        }
        let mtime_ms = modified_ms(&metadata);
        // A fresh unfinished dump may still be being written.
        if unfinished && mtime_ms >= now_ms.saturating_sub(UNFINISHED_DUMP_MAX_AGE_MS) {
            continue;
        }
        if unfinished
            || mtime_ms < now_ms.saturating_sub(CRASH_DUMP_MAX_AGE_MS)
            || metadata.len() > MAX_CRASH_DUMP_BYTES
        {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(JournalError::Io(error)),
            }
            continue;
        }
        set_private_file_mode(&path);
        candidates.push(CrashDump { path, name, bytes: metadata.len(), mtime_ms });
    }
    // Our dump names sort by time, which settles dumps from the same millisecond.
    candidates.sort_by(|left, right| right.mtime_ms.cmp(&left.mtime_ms).then_with(|| right.name.cmp(&left.name)));
    for stale in candidates.iter().skip(MAX_CRASH_DUMPS) {
        match std::fs::remove_file(&stale.path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(JournalError::Io(error)),
        }
    }
    candidates.truncate(MAX_CRASH_DUMPS);
    Ok(candidates)
}

/// Read a dump the way TS opens it (`O_RDONLY | O_NOFOLLOW`): a link swapped in after the
/// candidate scan fails, and a file that is no longer single-link or changed size is refused.
fn read_dump_no_follow(path: &Path, expected: u64) -> Result<Vec<u8>, JournalError> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(NO_FOLLOW);
    }
    let mut file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || link_count(&metadata) != 1 || metadata.len() != expected {
        return Err(JournalError::UnusablePath("A crash dump changed during export.".to_owned()));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    if bytes.len() as u64 != expected {
        return Err(JournalError::UnusablePath("A crash dump changed during export.".to_owned()));
    }
    Ok(bytes)
}

/// `O_NOFOLLOW` (`<fcntl.h>`): 0x100 on macOS and the BSDs. On Linux it depends on the architecture:
/// 0o400000 on x86_64 but 0o100000 on arm64, where 0o400000 is `O_LARGEFILE` and refuses nothing.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd"))]
pub(crate) const NO_FOLLOW: i32 = 0x0100;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) const NO_FOLLOW: i32 = 0o400_000;
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub(crate) const NO_FOLLOW: i32 = 0o100_000;
#[cfg(all(target_os = "linux", not(any(target_arch = "x86_64", target_arch = "aarch64"))))]
compile_error!("check this Linux architecture's O_NOFOLLOW in <fcntl.h> and add it to NO_FOLLOW");

/// `pruneExpiredDiagnosticCrashDumps`.
pub fn prune_expired_diagnostic_crash_dumps(dumps_path: &Path) -> Result<(), JournalError> {
    drop(crash_dump_candidates(dumps_path, now_ms())?);
    Ok(())
}

fn now_ms() -> i64 {
    aiden_core::SystemClock::new().now_ms()
}

/// `diagnosticModeStatus` for the whole process. An app that owns a [`DiagnosticModeSession`]
/// reads that instead.
pub fn diagnostic_mode_status() -> DiagnosticMode {
    DIAGNOSTIC_MODE.status()
}

/// `enableLocalCrashCapture(start)`: the first call starts local capture, later calls are
/// idempotent. Nothing is sent anywhere.
pub fn enable_local_crash_capture(start: impl FnOnce()) -> DiagnosticMode {
    let Ok(mode) = DIAGNOSTIC_MODE.enable(|| {
        start();
        Ok::<(), std::convert::Infallible>(())
    });
    mode
}

/// `diagnosticSupportStatus`: the bounded local evidence, never a path.
pub fn diagnostic_support_status(
    journal: &Journal,
    health: &DiagnosticHealth,
    roots: &SupportRoots<'_>,
) -> Result<SupportStatus, JournalError> {
    diagnostic_support_status_with_subagents(journal, health, None, roots)
}

/// [`diagnostic_support_status`] including an active [`SubagentRuntimeJournal`].
pub fn diagnostic_support_status_with_subagents(
    journal: &Journal,
    health: &DiagnosticHealth,
    subagents: Option<&SubagentRuntimeJournal>,
    roots: &SupportRoots<'_>,
) -> Result<SupportStatus, JournalError> {
    create_private_directory(roots.logs_path)?;
    let journal_status = journal.status();
    let mut files = Vec::new();
    for name in status_candidates() {
        let candidate = roots.logs_path.join(name);
        if read_private(&candidate)?.is_some() {
            files.push(candidate);
        }
    }
    files.sort();
    files.dedup();
    let mut retained_bytes: u64 = 0;
    let mut corrupt = false;
    let mut times = Vec::new();
    for file in &files {
        if let Ok(metadata) = std::fs::metadata(file) {
            retained_bytes = retained_bytes.saturating_add(metadata.len());
        }
        let name = file.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        if name == "diagnostic-health.json" || name.contains(".legacy") {
            continue;
        }
        match read_private(file) {
            Ok(Some(text)) => match records_from(&text) {
                Ok(records) => {
                    for record in records {
                        if let Some(at) = record.get("at").and_then(Value::as_str)
                            && contract::ms_from_iso(at).is_some()
                        {
                            times.push(at.to_owned());
                        }
                    }
                }
                Err(_) => corrupt = true,
            },
            Ok(None) => {}
            Err(_) => corrupt = true,
        }
    }
    let dumps = crash_dump_candidates(roots.crash_dumps_path, now_ms())?;
    retained_bytes = retained_bytes.saturating_add(dumps.iter().map(|dump| dump.bytes).sum::<u64>());
    times.sort();
    let mut mode = diagnostic_mode_status();
    mode.crash_dump_count = dumps.len();
    Ok(SupportStatus {
        retained_bytes,
        file_count: files.len() + dumps.len(),
        oldest_at: times.first().cloned(),
        newest_at: times.last().cloned(),
        sink_failed: journal_status.write_failed
            || corrupt
            || health.persistence_failed()
            || subagents.is_some_and(SubagentRuntimeJournal::sink_failed),
        dropped_writes: journal_status.dropped_writes,
        diagnostic_mode: mode,
    })
}

pub(crate) fn create_private_directory(path: &Path) -> Result<(), JournalError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
        Ok(_) => return Err(JournalError::UnusablePath("Invalid diagnostic directory.".to_owned())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(path)?;
        }
        Err(error) => return Err(JournalError::Io(error)),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

const GENERAL_RECORD_KEYS: [&str; 11] =
    ["version", "at", "sessionId", "level", "area", "event", "operationId", "durationMs", "outcome", "code", "fields"];

fn valid_session_id(value: &str) -> bool {
    value.len() <= 88
        && value.strip_prefix("session-").is_some_and(|rest| {
            !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

fn valid_operation_id(value: &str) -> bool {
    value.strip_prefix("op-").is_some_and(|rest| rest.len() == 16 && rest.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn valid_outcome(value: &str) -> bool {
    matches!(
        value,
        "cancelled"
            | "completed"
            | "degraded"
            | "failed"
            | "recovered"
            | "rejected"
            | "started"
            | "timed-out"
            | "unavailable"
    )
}

/// `projectGeneralRecord`: unknown keys, invalid shapes or fields that do not survive
/// normalization reject the whole record.
fn project_general_record(value: &Value) -> Option<Value> {
    let record = value.as_object()?;
    if record.keys().any(|key| !GENERAL_RECORD_KEYS.contains(&key.as_str())) {
        return None;
    }
    if record.get("version").and_then(Value::as_f64) != Some(1.0) {
        return None;
    }
    let at = record.get("at").and_then(Value::as_str)?;
    if at.len() > 32 || contract::ms_from_iso(at).is_none() {
        return None;
    }
    let session_id = record.get("sessionId").and_then(Value::as_str)?;
    if !valid_session_id(session_id) {
        return None;
    }
    let level = Level::parse(record.get("level").and_then(Value::as_str)?)?;
    let area = Area::parse(record.get("area").and_then(Value::as_str)?)?;
    let event = record.get("event").and_then(Value::as_str)?;
    if !is_diagnostic_event_name(event) {
        return None;
    }
    let outcome = match record.get("outcome") {
        None => None,
        Some(value) => {
            let text = value.as_str()?;
            if !valid_outcome(text) {
                return None;
            }
            Some(text.to_owned())
        }
    };
    let code = match record.get("code") {
        None => None,
        Some(value) => {
            let text = value.as_str()?;
            if !is_diagnostic_code(text) {
                return None;
            }
            Some(text.to_owned())
        }
    };
    let operation_id = match record.get("operationId") {
        None => None,
        Some(value) => {
            let text = value.as_str()?;
            if !valid_operation_id(text) {
                return None;
            }
            Some(text.to_owned())
        }
    };
    let duration_ms = match record.get("durationMs") {
        None => None,
        Some(value) => {
            let number = value.as_f64()?;
            if number.fract() != 0.0 || number < 0.0 || number > 9_007_199_254_740_991.0 {
                return None;
            }
            Some(number as i64)
        }
    };
    let input_fields = match record.get("fields") {
        None => None,
        Some(value) => Some(value.as_object()?.clone()),
    };
    let normalized = normalize_fields(input_fields.as_ref());
    if let Some(input) = &input_fields {
        for (key, field_value) in input.iter() {
            if normalized.as_ref().and_then(|fields| fields.get(key)) != Some(field_value) {
                return None;
            }
        }
    }
    let fields = exportable_fields(input_fields.as_ref());
    let mut projected = Object::new();
    projected.insert("version", Value::from(1));
    projected.insert("at", Value::from(at));
    projected.insert("sessionId", Value::from(session_id));
    projected.insert("level", Value::from(level.as_str()));
    projected.insert("area", Value::from(area.as_str()));
    projected.insert("event", Value::from(event));
    if let Some(operation_id) = operation_id {
        projected.insert("operationId", Value::from(operation_id));
    }
    if let Some(duration_ms) = duration_ms {
        projected.insert("durationMs", Value::from(duration_ms));
    }
    if let Some(outcome) = outcome {
        projected.insert("outcome", Value::from(outcome));
    }
    if let Some(code) = code {
        projected.insert("code", Value::from(code));
    }
    if let Some(fields) = fields {
        projected.insert("fields", Value::Object(fields));
    }
    Some(Value::Object(projected))
}

fn platform_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

fn arch_name() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    }
}

fn manifest(
    options: &ExportOptions<'_>,
    general_records: usize,
    subagent_records: usize,
    health_days: usize,
    crash_dumps: usize,
    oldest_at: Option<&str>,
    newest_at: Option<&str>,
) -> Value {
    let mut app = Object::new();
    app.insert("name", Value::from(options.app_name));
    app.insert("version", Value::from(options.app_version));
    app.insert("runtimeProfile", Value::from(options.runtime_profile.as_str()));
    let mut platform = Object::new();
    platform.insert("name", Value::from(platform_name()));
    platform.insert("arch", Value::from(arch_name()));
    platform.insert("node", Value::Null);
    platform.insert("electron", Value::Null);
    let mut time_range = Object::new();
    time_range.insert("oldestAt", oldest_at.map_or(Value::Null, Value::from));
    time_range.insert("newestAt", newest_at.map_or(Value::Null, Value::from));
    let mut included = Object::new();
    included.insert("generalRecords", Value::from(general_records));
    included.insert("subagentRecords", Value::from(subagent_records));
    included.insert("healthDays", Value::from(health_days));
    included.insert("crashDumps", Value::from(crash_dumps));
    let omitted = Value::Array(
        [
            "prompts and responses",
            "reasoning and tool traffic",
            "terminal and attachment contents",
            "credentials, headers, URLs, and local paths",
            "configuration, chats, caches, and authoritative application state",
        ]
        .iter()
        .map(|line| Value::from(*line))
        .collect(),
    );
    let mut manifest = Object::new();
    manifest.insert("exportVersion", Value::from(EXPORT_VERSION));
    manifest.insert("diagnosticSchemaVersion", Value::from(1));
    manifest.insert("createdAt", Value::from(contract::iso_from_ms(options.now_ms)));
    manifest.insert("app", Value::Object(app));
    manifest.insert("platform", Value::Object(platform));
    manifest.insert("timeRange", Value::Object(time_range));
    manifest.insert("included", Value::Object(included));
    manifest.insert("omitted", omitted);
    Value::Object(manifest)
}

/// `PROHIBITED_TEXT` (case-insensitive, as the TS `/iu` regex): credentials, tokens, URLs, local
/// paths and drive letters. A pattern that cannot compile fails closed.
static PROHIBITED_TEXT: LazyLock<Option<FancyRegex>> = LazyLock::new(|| {
    FancyRegex::new(
        r#"(?i)(?:Basic|Bearer)\s+[A-Za-z0-9._~+/=-]+|(?:AKIA|AIza|gh[pousr]_|github_pat_|npm_|sk-)[A-Za-z0-9_-]+|(?:https?|wss?|file)://|(?:^|[\s"'])/(?:Users|home|workspace|private|tmp)/|[A-Za-z]:[\\/]"#,
    )
    .ok()
});

fn prohibited_text(text: &str) -> bool {
    PROHIBITED_TEXT.as_ref().is_none_or(|pattern| pattern.is_match(text).unwrap_or(true))
}

fn write_export(destination: &Path, bytes: &[u8]) -> Result<(), JournalError> {
    if let Some(parent) = destination.parent()
        && !parent.as_os_str().is_empty()
        && !parent.is_dir()
    {
        return Err(JournalError::UnusablePath("The export folder does not exist.".to_owned()));
    }
    let file_name = destination.file_name().and_then(|name| name.to_str()).unwrap_or("diagnostics.json.gz");
    let temporary = destination.with_file_name(format!(".{file_name}.aiden-{}.tmp", RandomIds.uuid()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    let result = (|| -> std::io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = result {
        drop(std::fs::remove_file(&temporary));
        return Err(JournalError::Io(error));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600))?;
    }
    if let Err(error) = std::fs::rename(&temporary, destination) {
        drop(std::fs::remove_file(&temporary));
        return Err(JournalError::Io(error));
    }
    Ok(())
}

/// `createDiagnosticExport`: flush the health counters, snapshot the journal, project every
/// record, include the health days (and, only when asked, local crash dumps), validate, gzip and
/// write the destination atomically (0600). Returns the manifest.
pub fn create_diagnostic_export(
    journal: &Journal,
    health: &DiagnosticHealth,
    logs_path: &Path,
    options: &ExportOptions<'_>,
) -> Result<Value, JournalError> {
    create_diagnostic_export_with_subagents(journal, health, None, logs_path, options)
}

/// [`create_diagnostic_export`] including an active [`SubagentRuntimeJournal`].
pub fn create_diagnostic_export_with_subagents(
    journal: &Journal,
    health: &DiagnosticHealth,
    subagent_journal: Option<&SubagentRuntimeJournal>,
    logs_path: &Path,
    options: &ExportOptions<'_>,
) -> Result<Value, JournalError> {
    create_private_directory(logs_path)?;
    let staging = std::env::temp_dir().join(format!("aiden-diagnostics-{}-{}", std::process::id(), RandomIds.uuid()));
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&staging)?;
    let result = (|| -> Result<Value, JournalError> {
        // `flushDiagnosticHealth()` rides with the snapshot: an exported count is a published one.
        health.flush(None);
        let snapshot = journal.snapshot_files(&staging.join("general"), options.now_ms).wait()?;
        let subagent_snapshot = match subagent_journal {
            Some(sj) => sj.snapshot_files(&staging.join("subagents"), options.now_ms)?,
            None => Vec::new(),
        };
        let mut general = Vec::new();
        let mut subagents = Vec::new();
        let mut times = Vec::new();
        for candidate in snapshot {
            let text = std::fs::read_to_string(&candidate)?;
            for record in records_from(&text)? {
                let projected = project_general_record(&record).ok_or_else(|| {
                    JournalError::UnusablePath("The diagnostic journal contains an unknown record.".to_owned())
                })?;
                if let Some(at) = projected.get("at").and_then(Value::as_str) {
                    times.push(at.to_owned());
                }
                general.push(projected);
            }
        }
        for candidate in subagent_snapshot {
            let text = std::fs::read_to_string(&candidate)?;
            for record in records_from(&text)? {
                let projected = project_subagent_record(&record).ok_or_else(|| {
                    JournalError::UnusablePath("The subagent diagnostic journal contains an unknown record.".to_owned())
                })?;
                if let Some(at) = projected.get("at").and_then(Value::as_str) {
                    times.push(at.to_owned());
                }
                subagents.push(projected);
            }
        }
        let health_value = health.snapshot();
        let health_days = health_value.get("days").and_then(Value::as_array).map_or(0, Vec::len);
        let dumps = match (options.include_crash_dumps, options.crash_dumps_path) {
            (true, Some(dumps_path)) => crash_dump_candidates(dumps_path, options.now_ms)?,
            _ => Vec::new(),
        };
        let mut crash_dumps = Vec::new();
        for dump in &dumps {
            if dump.bytes > MAX_CRASH_DUMP_BYTES {
                return Err(JournalError::UnusablePath("A crash dump exceeds the export budget.".to_owned()));
            }
            let bytes = read_dump_no_follow(&dump.path, dump.bytes)?;
            let mut encoded = Object::new();
            encoded.insert("name", Value::from(dump.name.as_str()));
            encoded.insert("bytes", Value::from(dump.bytes as f64));
            encoded.insert("base64", Value::from(base64::engine::general_purpose::STANDARD.encode(bytes)));
            crash_dumps.push(Value::Object(encoded));
        }
        times.sort();
        let manifest = manifest(
            options,
            general.len(),
            subagents.len(),
            health_days,
            crash_dumps.len(),
            times.first().map(String::as_str),
            times.last().map(String::as_str),
        );
        let mut bundle = Object::new();
        bundle.insert("manifest", manifest.clone());
        bundle.insert("general", Value::Array(general));
        bundle.insert("subagents", Value::Array(subagents));
        bundle.insert("health", health_value);
        // `JSON.stringify({ manifest, general, subagents, health })`: the scan covers every
        // projected record but never the opaque crash-dump bytes the person chose to include.
        let scan = aiden_json::to_string(&Value::Object(bundle.clone()));
        if prohibited_text(&scan) {
            return Err(JournalError::UnusablePath("Diagnostic export privacy validation failed.".to_owned()));
        }
        if !crash_dumps.is_empty() {
            bundle.insert("crashDumps", Value::Array(crash_dumps));
        }
        let bundle = Value::Object(bundle);
        let serialized = aiden_json::to_string_pretty(&bundle);
        if serialized.len() > MAX_EXPORT_BYTES {
            return Err(JournalError::UnusablePath("Diagnostic export exceeds its total budget.".to_owned()));
        }
        let mut encoder = GzEncoder::new(Vec::new(), Compression::new(9));
        encoder.write_all(serialized.as_bytes())?;
        let compressed = encoder.finish()?;
        write_export(options.destination, &compressed)?;
        Ok(manifest)
    })();
    drop(std::fs::remove_dir_all(&staging));
    result
}

/// Read a written export (the TS tests' `gunzip` round trip); validates the manifest version.
pub fn read_diagnostic_export(path: &Path) -> Result<Value, JournalError> {
    let compressed = std::fs::read(path)?;
    let mut decoder = GzDecoder::new(compressed.as_slice());
    let mut text = String::new();
    decoder.read_to_string(&mut text)?;
    let bundle = aiden_json::parse(&text)
        .map_err(|error| JournalError::UnusablePath(format!("A diagnostic export is not JSON: {error}")))?;
    let version = bundle.get("manifest").and_then(|manifest| manifest.get("exportVersion")).and_then(Value::as_f64);
    if version != Some(EXPORT_VERSION as f64) {
        return Err(JournalError::UnusablePath("Diagnostic export validation failed.".to_owned()));
    }
    Ok(bundle)
}

/// The TS delete case's `context.mock.method(fs.rm)` on the inactive journal's sweep.
pub trait SupportFaults: Send + Sync {
    /// Before a side file is removed; an error fails the deletion and is reported.
    fn before_remove(&self, _path: &Path) -> std::io::Result<()> {
        Ok(())
    }
}

/// No injected faults.
#[derive(Debug, Default)]
pub struct NoSupportFaults;

impl SupportFaults for NoSupportFaults {}

/// `deleteAllDiagnosticData`: the journal owns its files and their ordering; the health database,
/// the reference salt and Crashpad's dumps go with it, and nothing else (settings, chats,
/// credentials) is touched.
pub fn delete_all_diagnostic_data(
    journal: &Journal,
    health: &DiagnosticHealth,
    roots: &SupportRoots<'_>,
) -> Result<(), JournalError> {
    delete_all_diagnostic_data_with_faults(journal, health, roots, &NoSupportFaults)
}

/// [`delete_all_diagnostic_data`] with an injectable side-file removal (tests).
pub fn delete_all_diagnostic_data_with_faults(
    journal: &Journal,
    health: &DiagnosticHealth,
    roots: &SupportRoots<'_>,
    faults: &dyn SupportFaults,
) -> Result<(), JournalError> {
    delete_all_diagnostic_data_with_subagents(journal, health, None, roots, faults)
}

/// [`delete_all_diagnostic_data`] including an active [`SubagentRuntimeJournal`] ordered through
/// its queue barrier before the fallback allowlist sweep.
pub fn delete_all_diagnostic_data_with_subagents(
    journal: &Journal,
    health: &DiagnosticHealth,
    subagent_journal: Option<&SubagentRuntimeJournal>,
    roots: &SupportRoots<'_>,
    faults: &dyn SupportFaults,
) -> Result<(), JournalError> {
    create_private_directory(roots.logs_path)?;
    // The live journal owns deletion ordering: its files may already hold records admitted after
    // the request (including rotations), so the fallback sweep leaves them alone.
    let mut owned: Vec<PathBuf> = journal.status().path.map_or_else(Vec::new, |target| {
        let mut owned = vec![target.clone(), target.with_file_name("aiden-fatal.log")];
        owned.extend((1..MAX_DIAGNOSTIC_LOG_FILES).map(|index| PathBuf::from(format!("{}.{index}", target.display()))));
        owned
    });
    if let Some(target) = subagent_journal.and_then(SubagentRuntimeJournal::target_path) {
        owned.push(target.to_path_buf());
        let s = target.to_string_lossy();
        let prev = if let Some(stem) = s.strip_suffix(".log") {
            PathBuf::from(format!("{stem}.prev.log"))
        } else {
            PathBuf::from(format!("{s}.prev"))
        };
        owned.push(prev);
    }
    journal.delete_files().wait()?;
    if let Some(sj) = subagent_journal {
        sj.delete_files()?;
    }
    health.delete().map_err(|error| JournalError::Io(error.0))?;
    for name in journal_candidates().into_iter().chain(DELETE_NAMES.iter().map(|name| (*name).to_owned())) {
        let candidate = roots.logs_path.join(name);
        if owned.contains(&candidate) {
            continue;
        }
        match std::fs::symlink_metadata(&candidate) {
            Ok(metadata) if metadata.file_type().is_symlink() || metadata.is_file() => {
                faults.before_remove(&candidate)?;
                std::fs::remove_file(&candidate)?;
            }
            Ok(_) => {}
            // TS calls `fs.rm(..., { force: true })` for every allowlist name, present or not;
            // the fault seam sees that call too (and a real ENOENT is still a success).
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                faults.before_remove(&candidate)?;
            }
            Err(error) => return Err(JournalError::Io(error)),
        }
    }
    // New references must not link to ones in earlier exports.
    forget_diagnostic_ref_salt();
    create_private_directory(roots.crash_dumps_path)?;
    delete_crash_dumps_under(roots.crash_dumps_path)?;
    Ok(())
}

/// Crashpad files dumps in subfolders; a link is neither a file nor a folder here, so none is
/// followed.
fn delete_crash_dumps_under(directory: &Path) -> Result<(), JournalError> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(JournalError::Io(error)),
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            delete_crash_dumps_under(&entry.path())?;
        } else if file_type.is_file() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".dmp") || is_unfinished_dump(&name) {
                match std::fs::remove_file(entry.path()) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(JournalError::Io(error)),
                }
            }
        }
    }
    Ok(())
}

/// The bundle's general records, for tests.
pub fn export_general_records(bundle: &Value) -> Vec<Value> {
    bundle.get("general").and_then(Value::as_array).map_or_else(Vec::new, |records| records.clone())
}

/// The bundle's manifest.
pub fn export_manifest(bundle: &Value) -> Option<&Value> {
    bundle.get("manifest")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prohibited_text_catches_paths_and_urls() {
        assert!(prohibited_text("at /Users/jane/x"));
        assert!(prohibited_text("https://example.com"));
        assert!(!prohibited_text("a local diagnostic record"));
    }

    /// The TS `PROHIBITED_TEXT` shapes, including the ones a substring list would miss.
    #[test]
    fn prohibited_text_matches_the_ts_pattern() {
        for text in [
            "Authorization: basic dXNlcjpwYXNz",
            "BEARER abc.def",
            "key AKIAABCDEFGH",
            "AIzaSyExample",
            "ghp_example1234",
            "github_pat_ABC",
            "npm_token123",
            "sk-proj-123",
            "wss://host",
            "FILE://x",
            "\"/home/jane/",
            "D:/work",
            "e:\\work",
            &aiden_json::to_string(&Value::from("https://example.com/a")),
        ] {
            assert!(prohibited_text(text), "{text}");
        }
        // TS only flags a path segment at the start or after whitespace or a quote.
        for text in ["relative/Users/jane/", "a local record", "2026-08-27T12:00:00.000Z"] {
            assert!(!prohibited_text(text), "{text}");
        }
    }

    /// `NO_FOLLOW` is written out per architecture, so prove the value on the one running.
    #[cfg(unix)]
    #[test]
    fn a_dump_is_read_directly_but_never_through_a_symlink() {
        let dir = aiden_testkit::TempRoot::new();
        let real = dir.path().join("real.dmp");
        let link = dir.path().join("link.dmp");
        std::fs::write(&real, "dump").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();

        assert_eq!(read_dump_no_follow(&real, 4).unwrap(), b"dump");
        assert!(matches!(read_dump_no_follow(&link, 4), Err(JournalError::Io(_))));
    }
}
