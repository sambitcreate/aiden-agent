//! `main/services/pi-session-migration.ts`: the atomic v3 → current-v4 promotion of one exact
//! legacy journal (`migratePiSessionJournal`), its owner-only rollback backup and content-free
//! receipt, the staged-journal context validation, and the two disposable-artifact tests
//! `hasChatHistory` uses so an empty migration never counts as private conversation.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use aiden_agent_runtime::journal::{
    JournalSession, convert_old_pi_v4_journal, parse_old_pi_v4_header, upgrade_old_pi_v4_file,
};
use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_json::{Object, Value};
use sha2::{Digest, Sha256};

use crate::legacy_session::{
    LegacyPiContext, build_projected_pi_v4_context, decode_legacy_pi_session, project_legacy_pi_migration,
    verify_legacy_pi_migration,
};
use crate::migration::{PI_SESSION_MIGRATION_RECEIPT_VERSION, parse_js_date, parse_pi_session_migration_receipt};

/// `JOURNAL_HEADER_SCAN_BYTES`: the largest artifact these helpers ever read whole.
pub const JOURNAL_HEADER_SCAN_BYTES: u64 = 65_536;
/// The rollback copy's suffix.
pub const V3_BACKUP_SUFFIX: &str = ".v3-backup";
/// The receipt's suffix.
pub const MIGRATION_RECEIPT_SUFFIX: &str = ".migration-v1.json";
/// A Pi 0.84.4 rollback copy's suffix.
pub const PI084_BACKUP_SUFFIX: &str = ".pi084-backup";
/// The v3 header's metadata kind.
const SESSION_METADATA_KIND: &str = "aiden-chat-compaction-v1";

/// The migration's public result.
#[derive(Debug, Clone)]
pub struct PiSessionMigrationResult {
    /// The content-free receipt (already validated by its strict parser).
    pub receipt: Value,
    /// `<source>.migration-v1.json`.
    pub receipt_path: PathBuf,
}

/// `sha256` hex of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

fn wiki_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-'
        && bytes[14] == b'4'
        && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
        && bytes.iter().enumerate().all(|(index, byte)| {
            matches!(index, 8 | 13 | 18 | 23) || byte.is_ascii_digit() || (b'a'..=b'f').contains(byte)
        })
}

fn migration_started_id(text: &str) -> bool {
    text.strip_prefix("migration-").is_some_and(wiki_uuid)
}

fn migration_finished_id(text: &str) -> bool {
    text.strip_prefix("migration-finished-").is_some_and(wiki_uuid)
}

fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

fn sync_directory(directory: &Path) {
    if let Ok(handle) = fs::File::open(directory) {
        let _synced = handle.sync_all();
    }
}

fn resolved(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map(|dir| dir.join(path)).unwrap_or_else(|_| path.to_path_buf())
    }
}

fn migration_paths(source: &Path) -> (PathBuf, PathBuf) {
    (
        PathBuf::from(format!("{}{V3_BACKUP_SUFFIX}", source.display())),
        PathBuf::from(format!("{}{MIGRATION_RECEIPT_SUFFIX}", source.display())),
    )
}

/// `durableWrite`: owner-only bytes, fsynced, then the directory entry.
fn durable_write(path: &Path, contents: &[u8]) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| error.to_string())?;
    file.write_all(contents).map_err(|error| error.to_string())?;
    file.sync_all().map_err(|error| error.to_string())?;
    drop(file);
    set_mode(path, 0o600).map_err(|error| error.to_string())?;
    if let Some(directory) = path.parent() {
        sync_directory(directory);
    }
    Ok(())
}

/// `durableCopy`.
fn durable_copy_io(source: &Path, destination: &Path, exclusive: bool) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true);
    if exclusive {
        options.create_new(true);
    } else {
        options.create(true).truncate(true);
    }
    let mut target = options.mode(0o600).open(destination)?;
    let mut source = fs::File::open(source)?;
    io::copy(&mut source, &mut target)?;
    target.sync_all()?;
    drop(target);
    set_mode(destination, 0o600)?;
    if let Some(directory) = destination.parent() {
        sync_directory(directory);
    }
    Ok(())
}

fn durable_copy(source: &Path, destination: &Path, exclusive: bool) -> Result<(), String> {
    durable_copy_io(source, destination, exclusive).map_err(|error| error.to_string())
}

/// `readValidBackup`: a private regular file that still decodes as v3 (and matches its receipt).
fn read_valid_backup(backup_path: &Path, expected_sha256: Option<&str>) -> Result<Vec<u8>, String> {
    let metadata = fs::symlink_metadata(backup_path).map_err(|error| error.to_string())?;
    if !metadata.file_type().is_file()
        || metadata.file_type().is_symlink()
        || metadata.permissions().mode() & 0o077 != 0
    {
        return Err("The Pi v3 rollback backup is not a private regular file.".into());
    }
    let contents = fs::read(backup_path).map_err(|error| error.to_string())?;
    if let Some(expected) = expected_sha256
        && sha256_hex(&contents) != expected
    {
        return Err("The Pi v3 rollback backup no longer matches its receipt.".into());
    }
    decode_legacy_pi_session(&String::from_utf8_lossy(&contents))?;
    Ok(contents)
}

fn timestamp(text: &str, subject: &str) -> Result<f64, String> {
    match parse_js_date(text) {
        Some(value) if value >= 0.0 => Ok(value),
        _ => Err(format!("The legacy Pi journal has an invalid {subject} timestamp.")),
    }
}

fn header_created_at(text: &str) -> Result<f64, String> {
    parse_js_date(text).ok_or_else(|| "The legacy Pi journal has an invalid session timestamp.".to_owned())
}

/// `iso` for `new Date(ms).toISOString()`.
pub fn iso_utc(ms: f64) -> String {
    let total = ms.floor() as i64;
    let days = total.div_euclid(86_400_000);
    let millis = total.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let hour = millis / 3_600_000;
    let minute = (millis % 3_600_000) / 60_000;
    let second = (millis % 60_000) / 1_000;
    let milli = millis % 1_000;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{milli:03}Z")
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn custom_message(entry: &Value) -> Result<Value, String> {
    let mut message = Object::new();
    message.insert("role", Value::from("custom"));
    message.insert("customType", entry.get("customType").cloned().unwrap_or(Value::Null));
    message.insert("content", entry.get("content").cloned().unwrap_or(Value::Null));
    message.insert("display", entry.get("display").cloned().unwrap_or(Value::Null));
    if let Some(details) = entry.get("details") {
        message.insert("details", details.clone());
    }
    let text = entry.get("timestamp").and_then(Value::as_str).unwrap_or("");
    let id = entry.get("id").and_then(Value::as_str).unwrap_or("");
    message.insert("timestamp", Value::Number(timestamp(text, &format!("entry {id}"))?));
    Ok(Value::Object(message))
}

/// What the staged-journal validation compares against.
struct EncodedJournal {
    journal: String,
    receipt_counts: Value,
    created_at: f64,
    cwd: String,
    metadata: Option<Value>,
    parent_session_path: Option<String>,
    leaf_id: Option<String>,
    projection: crate::legacy_session::LegacyPiMigrationProjection,
}

/// `encodeV4Journal`: project, verify, build the 0.84.4-shaped journal, convert to current v4.
fn encode_v4_journal(contents: &str, clock: &dyn Clock, ids: &dyn IdSource) -> Result<EncodedJournal, String> {
    let legacy = decode_legacy_pi_session(contents)?;
    let verification = verify_legacy_pi_migration(contents)?;
    let projection = project_legacy_pi_migration(&legacy)?;
    let retained_ids: std::collections::BTreeSet<&str> = projection
        .entries
        .iter()
        .filter(|entry| !matches!(entry.get("type").and_then(Value::as_str), Some("leaf" | "label" | "session_info")))
        .filter_map(|entry| entry.get("id").and_then(Value::as_str))
        .collect();
    let mut mutations: Vec<Value> = Vec::new();
    let mut seq = 1.0;
    let mut push = |mutation: Value, seq: &mut f64| {
        mutations.push(mutation);
        *seq += 1.0;
    };
    for entry in &projection.entries {
        match entry.get("type").and_then(Value::as_str) {
            Some("leaf") => continue,
            Some("label") => {
                let target = entry.get("targetId").and_then(Value::as_str).unwrap_or("");
                if !retained_ids.contains(target) {
                    return Err("The legacy Pi journal label points at an omitted entry.".into());
                }
                let mut fact = Object::new();
                fact.insert("kind", Value::from("fact"));
                fact.insert("seq", Value::Number(seq));
                fact.insert("fact", Value::from("label"));
                fact.insert("targetId", entry.get("targetId").cloned().unwrap_or(Value::Null));
                if let Some(label) = entry.get("label") {
                    fact.insert("label", label.clone());
                }
                push(Value::Object(fact), &mut seq);
                continue;
            }
            Some("session_info") => {
                let mut fact = Object::new();
                fact.insert("kind", Value::from("fact"));
                fact.insert("seq", Value::Number(seq));
                fact.insert("fact", Value::from("name"));
                if let Some(name) = entry.get("name") {
                    fact.insert("name", name.clone());
                }
                push(Value::Object(fact), &mut seq);
                continue;
            }
            _ => {}
        }
        let Some(object) = entry.as_object() else {
            return Err("The legacy Pi journal has an invalid entry.".into());
        };
        let entry_timestamp = object.get("timestamp").cloned().unwrap_or(Value::Null);
        let converted = if entry.get("type").and_then(Value::as_str) == Some("custom_message") {
            let mut message_entry = Object::new();
            message_entry.insert("type", Value::from("message"));
            message_entry.insert("id", entry.get("id").cloned().unwrap_or(Value::Null));
            message_entry.insert("parentId", entry.get("parentId").cloned().unwrap_or(Value::Null));
            message_entry.insert("message", custom_message(entry)?);
            message_entry
        } else {
            object.clone()
        };
        let mut mutation = Object::new();
        mutation.insert("kind", Value::from("entry"));
        mutation.insert("seq", Value::Number(seq));
        for (key, value) in converted.iter() {
            if key == "timestamp" {
                continue;
            }
            mutation.insert(key.as_str(), value.clone());
        }
        let id = entry.get("id").and_then(Value::as_str).unwrap_or("");
        mutation.insert(
            "timestamp",
            Value::Number(timestamp(entry_timestamp.as_str().unwrap_or(""), &format!("entry {id}"))?),
        );
        push(Value::Object(mutation), &mut seq);
    }
    if let Some(leaf) = &legacy.leaf_id
        && !retained_ids.contains(leaf.as_str())
    {
        return Err("The legacy Pi journal active leaf cannot be represented in v4.".into());
    }
    let mut lane = Object::new();
    lane.insert("kind", Value::from("lane"));
    lane.insert("seq", Value::Number(seq));
    lane.insert("lane", Value::from("main"));
    lane.insert("leafId", legacy.leaf_id.as_deref().map(Value::from).unwrap_or(Value::Null));
    push(Value::Object(lane), &mut seq);

    // A closed navigation operation lets recovery tell a fully promoted journal from one
    // staged before lane publication.
    let now = clock.now_ms() as f64;
    let operation_id = format!("migration-{}", ids.uuid());
    let mut started = Object::new();
    started.insert("kind", Value::from("record"));
    started.insert("seq", Value::Number(seq));
    started.insert("id", Value::from(operation_id.as_str()));
    started.insert("lane", Value::from("main"));
    started.insert("type", Value::from("operation_started"));
    started.insert("timestamp", Value::Number(now));
    started.insert("sourceLeafId", legacy.leaf_id.as_deref().map(Value::from).unwrap_or(Value::Null));
    let mut intent = Object::new();
    intent.insert("kind", Value::from("navigation"));
    intent.insert("targetId", legacy.leaf_id.as_deref().map(Value::from).unwrap_or(Value::Null));
    intent.insert("summarize", Value::Bool(false));
    started.insert("intent", Value::Object(intent));
    push(Value::Object(started), &mut seq);
    let finished_id = format!("migration-finished-{}", ids.uuid());
    let mut finished = Object::new();
    finished.insert("kind", Value::from("record"));
    finished.insert("seq", Value::Number(seq));
    finished.insert("id", Value::from(finished_id.as_str()));
    finished.insert("lane", Value::from("main"));
    finished.insert("type", Value::from("operation_finished"));
    finished.insert("timestamp", Value::Number(now));
    finished.insert("runId", Value::from(operation_id.as_str()));
    finished.insert("outcome", Value::from("completed"));
    push(Value::Object(finished), &mut seq);

    let mut header = Object::new();
    header.insert("kind", Value::from("header"));
    header.insert("version", Value::Number(4.0));
    header.insert("id", Value::from(legacy.header.id.as_str()));
    let created_at = header_created_at(&legacy.header.timestamp)?;
    header.insert("createdAt", Value::Number(created_at));
    header.insert("cwd", Value::from(legacy.header.cwd.as_str()));
    if let Some(parent) = &legacy.header.parent_session {
        header.insert("legacyParentSessionPath", Value::from(parent.as_str()));
    }
    if let Some(metadata) = &legacy.header.metadata {
        header.insert("metadata", metadata.clone());
    }
    let mut old_journal = String::new();
    old_journal.push_str(&aiden_json::to_string(&Value::Object(header)));
    old_journal.push('\n');
    for mutation in mutations {
        old_journal.push_str(&aiden_json::to_string(&mutation));
        old_journal.push('\n');
    }
    let custom_entries = legacy
        .entries
        .iter()
        .filter(|entry| matches!(entry.get("type").and_then(Value::as_str), Some("custom" | "custom_message")))
        .count();
    let mut counts = Object::new();
    counts.insert("entries", Value::Number(verification.entry_count as f64));
    counts.insert("messages", Value::Number(verification.message_count as f64));
    counts.insert("compactions", Value::Number(verification.compaction_count as f64));
    counts.insert("customEntries", Value::Number(custom_entries as f64));
    counts.insert("abandonedEntries", Value::Number(verification.abandoned_entry_count as f64));
    Ok(EncodedJournal {
        journal: convert_old_pi_v4_journal(&old_journal).map_err(|error| error.0)?,
        receipt_counts: Value::Object(counts),
        created_at,
        cwd: legacy.header.cwd.clone(),
        metadata: legacy.header.metadata.clone(),
        parent_session_path: legacy.header.parent_session.clone(),
        leaf_id: legacy.leaf_id.clone(),
        projection,
    })
}

fn journal_context_state(
    branch: &[aiden_agent_runtime::session::SessionEntry],
) -> (String, Option<(String, String)>, Option<Vec<String>>) {
    use aiden_agent_runtime::session::EntryKind;
    let mut thinking_level = "off".to_owned();
    let mut model: Option<(String, String)> = None;
    let mut active_tool_names: Option<Vec<String>> = None;
    for entry in branch {
        if let EntryKind::Message { message: aiden_agent_core::AgentMessage::Assistant(assistant) } = &entry.kind {
            model = Some((assistant.provider.clone(), assistant.model.clone()));
        }
        let EntryKind::Custom { custom_type, data } = &entry.kind else { continue };
        let Some(data) = data.as_object() else { continue };
        match custom_type.as_str() {
            "aiden.pi-legacy.thinking_level_change" => {
                if let Some(level) = data.get("thinkingLevel").and_then(Value::as_str) {
                    thinking_level = level.to_owned();
                }
            }
            "aiden.pi-legacy.model_change" => {
                if let (Some(provider), Some(model_id)) =
                    (data.get("provider").and_then(Value::as_str), data.get("modelId").and_then(Value::as_str))
                {
                    model = Some((provider.to_owned(), model_id.to_owned()));
                }
            }
            "aiden.pi-legacy.active_tools_change" => {
                if let Some(Value::Array(names)) = data.get("activeToolNames") {
                    active_tool_names =
                        Some(names.iter().filter_map(|name| name.as_str().map(str::to_owned)).collect());
                }
            }
            _ => {}
        }
    }
    (thinking_level, model, active_tool_names)
}

/// `validateStagedJournal`: the staged bytes must reproduce the projection's context, entries,
/// lane and immutable session metadata.
async fn validate_staged_journal(staged_path: &Path, chat_id: &str, details: &EncodedJournal) -> Result<(), String> {
    use aiden_agent_runtime::session::SessionPort;
    let session =
        JournalSession::open(staged_path, std::sync::Arc::new(SystemClock::new()), std::sync::Arc::new(RandomIds))
            .map_err(|error| error.0)?;
    let expected: LegacyPiContext =
        build_projected_pi_v4_context(&details.projection.entries, details.leaf_id.as_deref())?;
    let expected_entries = details
        .projection
        .entries
        .iter()
        .filter(|entry| !matches!(entry.get("type").and_then(Value::as_str), Some("leaf" | "label" | "session_info")))
        .count();
    let context = session.build_context().await.map_err(|error| error.0)?;
    let entries = session.entries().await.map_err(|error| error.0)?;
    let branch = session.branch().await.map_err(|error| error.0)?;
    let leaf_id = session.leaf_id().await.map_err(|error| error.0)?;
    if context.messages != expected.messages {
        return Err("The staged Pi v4 journal changes provider context.".into());
    }
    let (thinking_level, model, active_tool_names) = journal_context_state(&branch);
    if thinking_level != expected.thinking_level
        || model != expected.model
        || active_tool_names != expected.active_tool_names
    {
        return Err("The staged Pi v4 journal changes provider context.".into());
    }
    if entries.len() != expected_entries || leaf_id != details.leaf_id {
        return Err("The staged Pi v4 journal failed entry or lane validation.".into());
    }
    let session_metadata = session.metadata();
    let metadata_matches = match (&details.metadata, &session_metadata) {
        (None, None) => true,
        (Some(expected), Some(actual)) => expected == actual,
        _ => false,
    };
    if session.id() != chat_id
        || session.created_at() != details.created_at
        || session.cwd() != details.cwd
        || session.legacy_parent_session_path() != details.parent_session_path.as_deref()
        || session.parent_session_id().is_some()
        || !metadata_matches
    {
        return Err("The staged Pi v4 journal changed immutable session metadata.".into());
    }
    Ok(())
}

/// The first line's header as a record, or `None` when it is not JSON.
fn first_header(contents: &str) -> Option<Object> {
    let line = contents.split('\n').next().unwrap_or("");
    aiden_json::parse(line).ok().and_then(|value| value.as_object().cloned())
}

fn is_old_or_current_v4(header: &Object) -> bool {
    header.get("kind").and_then(Value::as_str) == Some("header")
        && (header.get("version").and_then(Value::as_f64) == Some(4.0)
            || header.get("v").and_then(Value::as_f64) == Some(4.0))
}

fn read_receipt(receipt_path: &Path) -> Result<Option<Value>, String> {
    let contents = match fs::read(receipt_path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let value = aiden_json::parse(&String::from_utf8_lossy(&contents)).map_err(|error| error.to_string())?;
    parse_pi_session_migration_receipt(&value).map(Some)
}

fn receipt_object(receipt: &Value) -> Result<&Object, String> {
    receipt.as_object().ok_or_else(|| crate::migration::INVALID_RECEIPT.to_owned())
}

/// `migratePiSessionJournal`: promote one exact v3 journal, leaving an owner-only rollback copy
/// and a validated receipt. A repeated call re-derives the receipt from the same backup.
pub async fn migrate_pi_session_journal(
    source_path: &Path,
    expected_chat_id: &str,
    clock: &dyn Clock,
    ids: &dyn IdSource,
) -> Result<PiSessionMigrationResult, String> {
    let source = resolved(source_path);
    let (backup_path, receipt_path) = migration_paths(&source);
    if let Some(existing) = read_receipt(&receipt_path)? {
        let receipt = receipt_object(&existing)?;
        let string_of = |key: &str| receipt.get(key).and_then(Value::as_str).unwrap_or("");
        if string_of("validation") != "passed"
            || string_of("chatId") != expected_chat_id
            || resolved(Path::new(string_of("promotedPath"))) != source
            || resolved(Path::new(string_of("backupPath"))) != backup_path
        {
            return Err("The Pi migration receipt does not own this chat journal.".into());
        }
        let promoted = fs::read(&source).map_err(|error| error.to_string())?;
        let header = first_header(&String::from_utf8_lossy(&promoted))
            .ok_or_else(|| "The Pi migration target is not a header for the promoted v4 journal.".to_owned())?;
        if !is_old_or_current_v4(&header) {
            return Err("The Pi migration target is not a header for the promoted v4 journal.".into());
        }
        upgrade_old_pi_v4_file(&source).map_err(|error| error.0)?;
        let source_sha = receipt.get("sourceSha256").and_then(Value::as_str);
        let backup = read_valid_backup(&backup_path, source_sha)?;
        let backup_text = String::from_utf8_lossy(&backup).to_string();
        let legacy = decode_legacy_pi_session(&backup_text)?;
        if legacy.header.id != expected_chat_id {
            return Err("The Pi migration backup does not own the requested chat.".into());
        }
        let details = encode_v4_journal(&backup_text, clock, ids)?;
        validate_staged_journal(&source, expected_chat_id, &details).await?;
        return Ok(PiSessionMigrationResult { receipt: existing, receipt_path });
    }

    let current = fs::read(&source).map_err(|error| error.to_string())?;
    let current_text = String::from_utf8_lossy(&current).to_string();
    let header = first_header(&current_text);
    let promoted_v4 = header.as_ref().is_some_and(is_old_or_current_v4);
    let legacy_bytes = if promoted_v4 { read_valid_backup(&backup_path, None)? } else { current.clone() };
    let contents = String::from_utf8_lossy(&legacy_bytes).to_string();
    let legacy = decode_legacy_pi_session(&contents)?;
    if legacy.header.id != expected_chat_id {
        return Err("The legacy Pi journal does not own the requested chat.".into());
    }
    let details = encode_v4_journal(&contents, clock, ids)?;
    let receipt = |source_sha256: String, validation: &str| {
        let mut value = Object::new();
        value.insert("version", Value::Number(PI_SESSION_MIGRATION_RECEIPT_VERSION));
        value.insert("chatId", Value::from(expected_chat_id));
        value.insert("oldFormat", Value::from("pi-session-v3"));
        value.insert("newFormat", Value::from("pi-session-v4"));
        value.insert("sourceSha256", Value::from(source_sha256.as_str()));
        value.insert("promotedPath", Value::from(source.display().to_string()));
        value.insert("backupPath", Value::from(backup_path.display().to_string()));
        value.insert("counts", details.receipt_counts.clone());
        value.insert("validation", Value::from(validation));
        value.insert("createdAt", Value::from(iso_utc(clock.now_ms() as f64).as_str()));
        Value::Object(value)
    };
    if promoted_v4 {
        upgrade_old_pi_v4_file(&source).map_err(|error| error.0)?;
        validate_staged_journal(&source, expected_chat_id, &details).await?;
        let receipt = receipt(sha256_hex(&legacy_bytes), "passed");
        parse_pi_session_migration_receipt(&receipt)?;
        durable_write(&receipt_path, format!("{}\n", aiden_json::to_string(&receipt)).as_bytes())?;
        return Ok(PiSessionMigrationResult { receipt, receipt_path });
    }
    let staged_path = PathBuf::from(format!("{}.{}.v4.tmp", source.display(), ids.uuid()));
    let outcome = async {
        let existing_backup = match read_valid_backup(&backup_path, None) {
            Ok(backup) => Some(backup),
            Err(error) => {
                // Only a missing backup is created here; any other failure (a foreign file, a
                // corrupt copy, a receipt mismatch) stops the migration.
                let backup_exists = fs::symlink_metadata(&backup_path).is_ok();
                if backup_exists {
                    return Err(error);
                }
                durable_copy(&source, &backup_path, false)?;
                None
            }
        };
        if let Some(existing) = &existing_backup
            && sha256_hex(&legacy_bytes) != sha256_hex(existing)
        {
            return Err("The existing Pi v3 backup does not match the migration source.".into());
        }
        durable_write(&staged_path, details.journal.as_bytes())?;
        validate_staged_journal(&staged_path, expected_chat_id, &details).await?;
        fs::rename(&staged_path, &source).map_err(|error| error.to_string())?;
        set_mode(&source, 0o600).map_err(|error| error.to_string())?;
        if let Some(directory) = source.parent() {
            sync_directory(directory);
        }
        let receipt = receipt(sha256_hex(&legacy_bytes), "passed");
        parse_pi_session_migration_receipt(&receipt)?;
        durable_write(&receipt_path, format!("{}\n", aiden_json::to_string(&receipt)).as_bytes())?;
        Ok(PiSessionMigrationResult { receipt, receipt_path: receipt_path.clone() })
    }
    .await;
    match fs::remove_file(&staged_path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) if outcome.is_ok() => return Err(error.to_string()),
        Err(_) => {}
    }
    outcome
}

/// `rollbackPiSessionMigration`: restore the exact v3 bytes while retaining an owner-only v4
/// rollback artifact (`<promotedPath>.v4-rollback`).
pub async fn rollback_pi_session_migration(
    receipt_value: &Value,
    clock: &dyn Clock,
    ids: &dyn IdSource,
) -> Result<PathBuf, String> {
    let receipt = parse_pi_session_migration_receipt(receipt_value)?;
    let obj = receipt_object(&receipt)?;
    let string_of = |key: &str| obj.get(key).and_then(Value::as_str).unwrap_or("");
    if string_of("validation") != "passed" {
        return Err("The Pi migration did not pass validation.".into());
    }
    let chat_id = string_of("chatId");
    let source_sha256 = string_of("sourceSha256");
    let backup_path = PathBuf::from(string_of("backupPath"));
    let promoted_path = PathBuf::from(string_of("promotedPath"));

    let backup = read_valid_backup(&backup_path, Some(source_sha256))?;
    let backup_text = String::from_utf8_lossy(&backup).to_string();
    let legacy = decode_legacy_pi_session(&backup_text)?;
    if legacy.header.id != chat_id {
        return Err("The Pi migration backup does not own the receipt chat.".into());
    }
    let details = encode_v4_journal(&backup_text, clock, ids)?;
    let rollback_artifact = PathBuf::from(format!("{}.v4-rollback", promoted_path.display()));
    let promoted = fs::read(&promoted_path).map_err(|error| error.to_string())?;
    let header = first_header(&String::from_utf8_lossy(&promoted));
    if !header.as_ref().is_some_and(is_old_or_current_v4) {
        if sha256_hex(&promoted) != source_sha256 {
            return Err("The Pi rollback target is neither the promoted v4 journal nor its v3 source.".into());
        }
        validate_staged_journal(&rollback_artifact, chat_id, &details).await?;
        return Ok(rollback_artifact);
    }
    validate_staged_journal(&promoted_path, chat_id, &details).await?;
    match durable_copy_io(&promoted_path, &rollback_artifact, true) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            validate_staged_journal(&rollback_artifact, chat_id, &details).await?;
        }
        Err(error) => return Err(error.to_string()),
    }
    let staged_path = PathBuf::from(format!("{}.{}.rollback.tmp", promoted_path.display(), ids.uuid()));
    let outcome = (|| -> Result<(), String> {
        durable_write(&staged_path, &backup)?;
        decode_legacy_pi_session(&backup_text)?;
        fs::rename(&staged_path, &promoted_path).map_err(|error| error.to_string())?;
        set_mode(&promoted_path, 0o600).map_err(|error| error.to_string())?;
        if let Some(directory) = promoted_path.parent() {
            sync_directory(directory);
        }
        let (_, receipt_path) = migration_paths(&promoted_path);
        match fs::remove_file(&receipt_path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
        if let Some(directory) = promoted_path.parent() {
            sync_directory(directory);
        }
        Ok(())
    })();
    match fs::remove_file(&staged_path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) if outcome.is_ok() => return Err(error.to_string()),
        Err(_) => {}
    }
    outcome?;
    Ok(rollback_artifact)
}

/// `readRegularFile`: owner-checked read capped at `JOURNAL_HEADER_SCAN_BYTES`; `None` when the
/// path does not exist.
fn read_scan(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err("The Pi migration artifact is not a regular file.".into());
    }
    if metadata.len() > JOURNAL_HEADER_SCAN_BYTES {
        return Err("The Pi migration artifact is too large to inspect safely.".into());
    }
    fs::read(path).map(Some).map_err(|error| error.to_string())
}

/// `journalHeaderOwnsChat`: an owned Pi v3 header.
pub fn journal_header_owns_chat(header_line: &str, chat_id: &str) -> bool {
    let Ok(value) = aiden_json::parse(header_line) else { return false };
    let Some(header) = value.as_object() else { return false };
    header.get("type").and_then(Value::as_str) == Some("session")
        && header.get("version").and_then(Value::as_f64) == Some(3.0)
        && header.get("id").and_then(Value::as_str) == Some(chat_id)
        && header.get("metadata").and_then(Value::as_object).is_some_and(|metadata| {
            metadata.get("kind").and_then(Value::as_str) == Some(SESSION_METADATA_KIND)
                && metadata.get("chatId").and_then(Value::as_str) == Some(chat_id)
        })
}

/// `currentJournalHeaderOwnsChat`: an owned current v4 header.
pub fn current_journal_header_owns_chat(header_line: &str, chat_id: &str) -> bool {
    let Ok(value) = aiden_json::parse(header_line) else { return false };
    let Some(header) = value.as_object() else { return false };
    if header.get("kind").and_then(Value::as_str) != Some("header") {
        return false;
    }
    let current = header.get("version").and_then(Value::as_f64) == Some(4.0)
        || (header.get("v").and_then(Value::as_f64) == Some(4.0)
            && header.get("storageVersion").and_then(Value::as_f64) == Some(1.0));
    current
        && header.get("id").and_then(Value::as_str) == Some(chat_id)
        && (header.get("v").and_then(Value::as_f64) == Some(4.0)
            || header.get("metadata").and_then(Value::as_object).is_some_and(|metadata| {
                metadata.get("kind").and_then(Value::as_str) == Some(SESSION_METADATA_KIND)
                    && metadata.get("chatId").and_then(Value::as_str) == Some(chat_id)
            }))
}

fn value_object(pairs: Vec<(&str, Value)>) -> Value {
    let mut object = Object::new();
    for (key, value) in pairs {
        object.insert(key, value);
    }
    Value::Object(object)
}

fn value_write(seq: f64, namespace: &str, key: &str, value: Value) -> Value {
    value_object(vec![
        ("kind", Value::from("value")),
        ("op", Value::from("set")),
        ("seq", Value::Number(seq)),
        ("namespace", Value::from(namespace)),
        ("key", Value::from(key)),
        ("value", value),
    ])
}

/// `isCompletedEmptyMigration`: only the exact scaffolding of a completed migration of an empty
/// v3 journal is disposable.
pub fn is_completed_empty_migration(promoted_path: &Path, chat_id: &str, root: &Path) -> Result<bool, String> {
    let backup_path = PathBuf::from(format!("{}{V3_BACKUP_SUFFIX}", promoted_path.display()));
    let receipt_path = PathBuf::from(format!("{}{MIGRATION_RECEIPT_SUFFIX}", promoted_path.display()));
    if !resolved(promoted_path).starts_with(resolved(root)) {
        return Ok(false);
    }
    let receipt = match read_scan(&receipt_path)? {
        Some(bytes) => {
            let value = aiden_json::parse(&String::from_utf8_lossy(&bytes)).map_err(|error| error.to_string())?;
            parse_pi_session_migration_receipt(&value)?
        }
        None => return Ok(false),
    };
    let Some(receipt) = receipt.as_object() else { return Ok(false) };
    let zero_counts = receipt.get("counts").and_then(Value::as_object).is_some_and(|counts| {
        ["entries", "messages", "compactions", "customEntries", "abandonedEntries"]
            .iter()
            .all(|key| counts.get(key).and_then(Value::as_f64) == Some(0.0))
    });
    if receipt.get("chatId").and_then(Value::as_str) != Some(chat_id)
        || receipt.get("validation").and_then(Value::as_str) != Some("passed")
        || resolved(Path::new(receipt.get("promotedPath").and_then(Value::as_str).unwrap_or("")))
            != resolved(promoted_path)
        || resolved(Path::new(receipt.get("backupPath").and_then(Value::as_str).unwrap_or("")))
            != resolved(&backup_path)
        || !zero_counts
    {
        return Ok(false);
    }
    let Some(backup) = read_scan(&backup_path)? else { return Ok(false) };
    if sha256_hex(&backup) != receipt.get("sourceSha256").and_then(Value::as_str).unwrap_or("") {
        return Ok(false);
    }
    let backup_text = String::from_utf8_lossy(&backup).to_string();
    if backup_text.split('\n').filter(|line| !line.trim().is_empty()).count() != 1 {
        return Ok(false);
    }
    let Ok(legacy) = decode_legacy_pi_session(&backup_text) else { return Ok(false) };
    if legacy.header.id != chat_id
        || !legacy.entries.is_empty()
        || legacy.torn_final_line
        || !journal_header_owns_chat(backup_text.split('\n').next().unwrap_or(""), chat_id)
    {
        return Ok(false);
    }
    let Some(current) = read_scan(promoted_path)? else { return Ok(false) };
    let current_text = String::from_utf8_lossy(&current).to_string();
    let records: Vec<Value> = current_text
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .map(|line| aiden_json::parse(line).unwrap_or(Value::Null))
        .collect();
    if records.len() != 5 || !current_text.ends_with('\n') {
        return Ok(false);
    }
    let (header, metadata_value, lane, started_value, finished_value) =
        (&records[0], &records[1], &records[2], &records[3], &records[4]);
    let Some(started) = started_value.get("value").and_then(Value::as_object) else { return Ok(false) };
    let Some(finished) = finished_value.get("value").and_then(Value::as_object) else { return Ok(false) };
    let started_id = started.get("id").and_then(Value::as_str).unwrap_or("");
    let finished_id = finished.get("id").and_then(Value::as_str).unwrap_or("");
    let Some(started_timestamp) = started.get("timestamp").and_then(Value::as_f64).filter(|value| *value >= 0.0) else {
        return Ok(false);
    };
    let Some(finished_timestamp) = finished.get("timestamp").and_then(Value::as_f64) else {
        return Ok(false);
    };
    if !migration_started_id(started_id)
        || !migration_finished_id(finished_id)
        || started_timestamp.fract() != 0.0
        || finished_timestamp.fract() != 0.0
        || finished_timestamp < started_timestamp
    {
        return Ok(false);
    }
    let Ok(created_at) = header_created_at(&legacy.header.timestamp) else { return Ok(false) };
    let mut expected_header = vec![
        ("v", Value::Number(4.0)),
        ("kind", Value::from("header")),
        ("id", Value::from(chat_id)),
        ("storageVersion", Value::Number(1.0)),
        ("nextSeq", Value::Number(5.0)),
        ("createdAt", Value::Number(created_at)),
        ("cwd", Value::from(legacy.header.cwd.as_str())),
    ];
    if let Some(parent) = &legacy.header.parent_session {
        expected_header.push(("legacyParentSessionPath", Value::from(parent.as_str())));
    }
    let expected_metadata = match &legacy.header.metadata {
        Some(metadata) => value_write(1.0, "aiden", "session-metadata", metadata.clone()),
        None => value_object(vec![
            ("kind", Value::from("value")),
            ("op", Value::from("set")),
            ("seq", Value::Number(1.0)),
            ("namespace", Value::from("aiden")),
            ("key", Value::from("session-metadata")),
        ]),
    };
    let expected_lane = value_write(2.0, "pi.branch.tip", "main", Value::Null);
    let expected_started = value_write(
        3.0,
        "aiden.pi-legacy-record",
        started_id,
        value_object(vec![
            ("kind", Value::from("record")),
            ("seq", Value::Number(2.0)),
            ("id", Value::from(started_id)),
            ("lane", Value::from("main")),
            ("type", Value::from("operation_started")),
            ("timestamp", Value::Number(started_timestamp)),
            ("sourceLeafId", Value::Null),
            (
                "intent",
                value_object(vec![
                    ("kind", Value::from("navigation")),
                    ("targetId", Value::Null),
                    ("summarize", Value::Bool(false)),
                ]),
            ),
        ]),
    );
    let expected_finished = value_write(
        4.0,
        "aiden.pi-legacy-record",
        finished_id,
        value_object(vec![
            ("kind", Value::from("record")),
            ("seq", Value::Number(3.0)),
            ("id", Value::from(finished_id)),
            ("lane", Value::from("main")),
            ("type", Value::from("operation_finished")),
            ("timestamp", Value::Number(finished_timestamp)),
            ("runId", Value::from(started_id)),
            ("outcome", Value::from("completed")),
        ]),
    );
    Ok(*header == value_object(expected_header)
        && *metadata_value == expected_metadata
        && *lane == expected_lane
        && *started_value == expected_started
        && *finished_value == expected_finished)
}

/// `isDisposablePi084Backup`: a 0.84.4 rollback copy holds no conversation when it is an owned
/// header-only journal, or the exact source of a promoted journal that is itself the completed
/// scaffolding of an empty v3 migration.
pub fn is_disposable_pi084_backup(backup_path: &Path, chat_id: &str, root: &Path) -> Result<bool, String> {
    let inspection = crate::session_store::inspect_journal_history(backup_path).map_err(|error| error.to_string())?;
    if inspection.chat_id != chat_id {
        return Ok(false);
    }
    let metadata = fs::metadata(backup_path).map_err(|error| error.to_string())?;
    if metadata.len() > JOURNAL_HEADER_SCAN_BYTES {
        return Ok(false);
    }
    let backup_text = String::from_utf8_lossy(&fs::read(backup_path).map_err(|error| error.to_string())?).to_string();
    let Some(header) = parse_old_pi_v4_header(backup_text.split('\n').next().unwrap_or("")) else {
        return Ok(false);
    };
    let owned = header.metadata.as_ref().and_then(Value::as_object).is_some_and(|metadata| {
        metadata.get("kind").and_then(Value::as_str) == Some(SESSION_METADATA_KIND)
            && metadata.get("chatId").and_then(Value::as_str) == Some(chat_id)
    });
    if header.id != chat_id || !owned {
        return Ok(false);
    }
    if !inspection.has_body {
        return Ok(true);
    }
    let name = backup_path.file_name().map(|name| name.to_string_lossy().to_string()).unwrap_or_default();
    let Some(promoted_name) = name.strip_suffix(PI084_BACKUP_SUFFIX) else { return Ok(false) };
    let promoted_path = backup_path.with_file_name(promoted_name);
    if !is_completed_empty_migration(&promoted_path, chat_id, root)? {
        return Ok(false);
    }
    let Ok(converted) = convert_old_pi_v4_journal(&backup_text) else { return Ok(false) };
    let Some(promoted) = read_scan(&promoted_path)? else { return Ok(false) };
    Ok(converted == String::from_utf8_lossy(&promoted))
}
