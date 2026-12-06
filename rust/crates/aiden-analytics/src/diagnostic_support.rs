//! Settings → About diagnostics support (`main/services/diagnostic-support.ts`), the v0.2 part:
//! the bounded local status, the privacy-safe JSON.gz export built from the journal snapshot, and
//! deleting only diagnostic files.
//!
//! The subagent journal, diagnostic-health database and Crashpad dumps are later milestones; the
//! bundle keeps their empty shapes so a reader sees the same manifest. The export never contains
//! prompts, responses, paths, URLs or credentials: it is built from the journal's already
//! normalized records, every record is re-validated, and a final scan refuses a bundle that still
//! carries URL/path/credential shapes.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use aiden_core::{IdSource, RandomIds};
use aiden_json::{Object, Value};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;

use crate::diagnostic_contract::{
    self as contract, Area, Level, exportable_fields, is_diagnostic_code, is_diagnostic_event_name, normalize_fields,
};
use crate::diagnostic_journal::{Journal, JournalError, JournalProfile, MAX_DIAGNOSTIC_LOG_FILES};

const MAX_EXPORT_BYTES: usize = 64 * 1024 * 1024;
const EXPORT_VERSION: i64 = 1;
/// `DIAGNOSTIC_REF_SALT_FILE` (`diagnostic-ref-salt.ts`); deleting diagnostics removes it too.
const DIAGNOSTIC_REF_SALT_FILE: &str = "diagnostic-ref-salt";

const SAFE_NAMES: [&str; 8] = [
    "aiden-fatal.log",
    "aiden-dev.legacy.log",
    "aiden-dev.legacy.prev.log",
    "aiden-dev.prev.log",
    "subagent-runtime.log",
    "subagent-runtime.prev.log",
    "diagnostic-health.json",
    "aiden-dev.log",
];

/// `DiagnosticSupportStatus` as Settings → About reads it (crash dumps are a later milestone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportStatus {
    pub retained_bytes: u64,
    pub file_count: usize,
    pub oldest_at: Option<String>,
    pub newest_at: Option<String>,
    pub sink_failed: bool,
    pub dropped_writes: u64,
}

/// `createDiagnosticExport` options.
pub struct ExportOptions<'a> {
    pub destination: &'a Path,
    pub app_name: &'a str,
    pub app_version: &'a str,
    pub runtime_profile: JournalProfile,
    pub now_ms: i64,
}

fn journal_candidates() -> Vec<String> {
    let mut names = vec!["aiden-fatal.log".to_owned()];
    for base in ["aiden.log", "aiden-dev.log"] {
        names.push(base.to_owned());
        for index in 1..MAX_DIAGNOSTIC_LOG_FILES {
            names.push(format!("{base}.{index}"));
        }
    }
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

/// `diagnosticSupportStatus`.
pub fn diagnostic_support_status(journal: &Journal, logs_path: &Path) -> Result<SupportStatus, JournalError> {
    create_private_directory(logs_path)?;
    let journal_status = journal.status();
    let mut files = Vec::new();
    for name in journal_candidates() {
        let candidate = logs_path.join(name);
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
    times.sort();
    Ok(SupportStatus {
        retained_bytes,
        file_count: files.len(),
        oldest_at: times.first().cloned(),
        newest_at: times.last().cloned(),
        sink_failed: journal_status.write_failed || corrupt,
        dropped_writes: journal_status.dropped_writes,
    })
}

fn create_private_directory(path: &Path) -> Result<(), JournalError> {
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
    included.insert("subagentRecords", Value::from(0));
    included.insert("healthDays", Value::from(0));
    included.insert("crashDumps", Value::from(0));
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

fn prohibited_text(text: &str) -> bool {
    const MARKERS: [&str; 12] = [
        "http://",
        "https://",
        "wss://",
        "ws://",
        "file://",
        "/Users/",
        "/home/",
        "/workspace/",
        "/private/",
        "/tmp/",
        "C:\\",
        "Bearer ",
    ];
    let lower = text.to_ascii_lowercase();
    MARKERS.iter().any(|marker| lower.contains(&marker.to_ascii_lowercase()))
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

/// `createDiagnosticExport`: snapshot the journal, project every record, validate, gzip and write
/// the destination atomically (0600). Returns the manifest.
pub fn create_diagnostic_export(
    journal: &Journal,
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
        let snapshot = journal.snapshot_files(&staging.join("general"), options.now_ms).wait()?;
        let mut general = Vec::new();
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
        times.sort();
        let manifest =
            manifest(options, general.len(), times.first().map(String::as_str), times.last().map(String::as_str));
        let mut health = Object::new();
        health.insert("version", Value::from(1));
        health.insert("days", Value::Array(Vec::new()));
        let mut bundle = Object::new();
        bundle.insert("manifest", manifest.clone());
        bundle.insert("general", Value::Array(general));
        bundle.insert("subagents", Value::Array(Vec::new()));
        bundle.insert("health", Value::Object(health));
        let bundle = Value::Object(bundle);
        let scan = aiden_json::to_string(&bundle);
        if prohibited_text(&scan) {
            return Err(JournalError::UnusablePath("Diagnostic export privacy validation failed.".to_owned()));
        }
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

/// `deleteAllDiagnosticData`: the journal owns its files and their ordering; known side files are
/// removed beside it, and nothing else (settings, chats, credentials) is touched.
pub fn delete_all_diagnostic_data(journal: &Journal, logs_path: &Path) -> Result<(), JournalError> {
    create_private_directory(logs_path)?;
    // The live journal owns deletion ordering: its files may already hold records admitted after
    // the request (including rotations), so the fallback sweep leaves them alone.
    let owned: Vec<PathBuf> = journal.status().path.map_or_else(Vec::new, |target| {
        let mut owned = vec![target.clone(), target.with_file_name("aiden-fatal.log")];
        owned.extend((1..MAX_DIAGNOSTIC_LOG_FILES).map(|index| PathBuf::from(format!("{}.{index}", target.display()))));
        owned
    });
    journal.delete_files().wait()?;
    for name in journal_candidates().into_iter().chain(std::iter::once(DIAGNOSTIC_REF_SALT_FILE.to_owned())) {
        let candidate = logs_path.join(name);
        if owned.contains(&candidate) {
            continue;
        }
        match std::fs::symlink_metadata(&candidate) {
            Ok(metadata) if metadata.file_type().is_symlink() || metadata.is_file() => {
                std::fs::remove_file(&candidate)?;
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(JournalError::Io(error)),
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
}
