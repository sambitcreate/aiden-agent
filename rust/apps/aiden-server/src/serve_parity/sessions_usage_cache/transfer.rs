//! `aiden export`, `import` and `search`: sessions to and from portable files
//! (`packages/cli/src/sessions.ts` and `session-import.ts`).

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use aiden_agent_runtime::journal::{JournalSession, upgrade_old_pi_v4_file};
use aiden_agent_runtime::session::SessionPort as _;
use aiden_approvals::js_date::parse_js_date;
use aiden_chat_orchestration::parse::append::{ParsedAttachment, ParsedAttachmentKind, parse_attachments};
use aiden_chats::export::{safe_export_file_name, write_aiden_chat_export};
use aiden_chats::message_fields::safe_stored_attachments;
use aiden_shared::attachment_contract::PDF_MIME_TYPE;
use aiden_shared::pdf_names::{known_pdf_name, remember_pdf_name};
use serde_json::{Map, Value, json};

use super::super::{aj_to_sj, iso_utc, now_ms, sj_to_aj};
use super::journal::{SessionManager, text};

const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_IMPORTED_MESSAGES: usize = 10_000;
const MAX_FOUND: usize = 100;
/// The entry that holds what an imported assistant message shows. Pi's own assistant messages
/// cannot hold images or files.
const ASSISTANT_ATTACHMENTS: &str = "aiden-imported-attachments";

/// The text of a message, one line per part (`messageText`).
pub fn message_text(content: &Value) -> String {
    text_parts(content, "\n")
}

fn text_parts(content: &Value, separator: &str) -> String {
    match content {
        Value::String(plain) => plain.clone(),
        Value::Array(parts) => {
            let texts = parts.iter().filter(|part| text(part, "type") == Some("text"));
            texts.filter_map(|part| text(part, "text")).collect::<Vec<_>>().join(separator)
        }
        _ => String::new(),
    }
}

/// The messages the model sees of the current branch.
pub fn live_messages(manager: &SessionManager) -> Vec<Value> {
    manager.build_session_context_messages()
}

/// The stored attachments of assistant messages by entry id (`importedAssistantAttachments`). From
/// the whole journal: the entry is after its message, so another branch may not have it.
fn assistant_attachments(manager: &SessionManager) -> HashMap<&str, Vec<Value>> {
    let mut found: HashMap<&str, Vec<Value>> = HashMap::new();
    let stored = manager.entries().iter().filter(|entry| text(entry, "customType") == Some(ASSISTANT_ATTACHMENTS));
    for data in stored.filter(|entry| text(entry, "type") == Some("custom")).filter_map(|entry| entry.get("data")) {
        let Some(message) = text(data, "messageId") else { continue };
        let attachments = safe_stored_attachments(data.get("attachments").map(sj_to_aj).as_ref()).unwrap_or_default();
        if !attachments.is_empty() {
            found.entry(message).or_default().extend(attachments.iter().map(aj_to_sj));
        }
    }
    found
}

/// A picture or a PDF of a message. The session keeps no file names (main calls each one `Image`): a
/// PDF whose name this program does not know gets `chat_pdf`'s.
fn file_attachment(part: &Value, chat_pdf: &mut impl FnMut() -> String) -> Option<Value> {
    let data = text(part, "data").filter(|_| text(part, "type") == Some("image"))?;
    let characters = data.trim_end_matches('=').len();
    let mime_type = part.get("mimeType");
    let is_pdf = mime_type.and_then(Value::as_str) == Some(PDF_MIME_TYPE);
    let (kind, name) = if is_pdf {
        ("document", known_pdf_name(data).unwrap_or_else(chat_pdf))
    } else {
        ("image", "Image".to_owned())
    };
    Some(json!({
        "id": uuid::Uuid::new_v4().to_string(),
        "kind": kind,
        "name": name,
        "mimeType": mime_type,
        "data": data,
        "size": characters * 3 / 4,
    }))
}

/// The current branch as a chat (`sessionChat`).
fn session_chat(manager: &SessionManager) -> Value {
    let title = manager.get_session_name();
    let mut pdfs = 0;
    // The chat's name; the second one of a chat says so. Both phone apps show the name as it is, and
    // the iPhone app takes none with a slash or a control character.
    let mut chat_pdf = || {
        pdfs += 1;
        let extension = if pdfs == 1 { ".pdf".to_owned() } else { format!(" ({pdfs}).pdf") };
        safe_export_file_name(title.as_deref().unwrap_or("document"), Some("document"), Some(&extension))
    };
    let stored = assistant_attachments(manager);
    let mut chat = Map::new();
    let mut messages: Vec<Value> = Vec::new();
    for entry in manager.get_branch() {
        let Some(message) = entry.get("message").filter(|_| text(entry, "type") == Some("message")) else { continue };
        let Some(role @ ("user" | "assistant")) = text(message, "role") else { continue };
        let id = text(entry, "id").unwrap_or_default();
        let content = message.get("content").unwrap_or(&Value::Null);
        let mut attachments: Vec<Value> =
            content.as_array().into_iter().flatten().filter_map(|part| file_attachment(part, &mut chat_pdf)).collect();
        let mut exported = json!({
            "id": id,
            "role": role,
            "content": message_text(content),
            "createdAt": message.get("timestamp"),
        });
        if role == "assistant" {
            attachments.extend(stored.get(id).into_iter().flatten().cloned());
            for (to, from) in [("providerId", "provider"), ("model", "model")] {
                if let Some(value) = message.get(from) {
                    chat.insert(to.to_owned(), value.clone());
                }
            }
            if let Some(model) = message.get("model") {
                exported["model"] = model.clone();
            }
        }
        if !attachments.is_empty() {
            exported["attachments"] = Value::Array(attachments);
        }
        messages.push(exported);
    }
    let created = json!(manager.created_at().unwrap_or_else(now_ms));
    let updated = messages.last().and_then(|message| message.get("createdAt")).unwrap_or(&created).clone();
    chat.insert("id".to_owned(), json!(manager.id()));
    chat.insert("title".to_owned(), json!(title.as_deref().unwrap_or("New agent")));
    chat.insert("createdAt".to_owned(), created);
    chat.insert("updatedAt".to_owned(), updated);
    chat.insert("messages".to_owned(), Value::Array(messages));
    Value::Object(chat)
}

/// Writes the current branch of a session as a portable chat to the new file `target`.
///
/// # Errors
/// Returns an error when the chat is too large or the file exists or cannot be written.
pub fn export_session(manager: &SessionManager, target: &Path) -> Result<(), String> {
    let chat = sj_to_aj(&session_chat(manager));
    let chat = chat.as_object().ok_or("This session has no chat to export.")?;
    write_aiden_chat_export(target, chat, &iso_utc(now_ms()))
}

/// Reads a file of at most 64 MiB that nobody writes to (`snapshot`).
fn snapshot(source: &Path) -> Result<String, String> {
    let failed = |error: std::io::Error| format!("Cannot read {}: {error}", source.display());
    let file = File::open(source).map_err(failed)?;
    let before = file.metadata().map_err(failed)?;
    if !before.is_file() || before.len() > MAX_FILE_BYTES {
        return Err("Import requires a regular file of at most 64 MiB.".to_owned());
    }
    let mut bytes = Vec::new();
    (&file).take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes).map_err(failed)?;
    let after = file.metadata().map_err(failed)?;
    if before.len() != after.len() || before.modified().ok() != after.modified().ok() {
        return Err("The source changed while being read. Retry when its writer is idle.".to_owned());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Whether `first` is the header of a journal of the desktop app or `aiden serve`.
fn is_aiden_header(first: &Value) -> bool {
    let four = |key: &str| first.get(key).and_then(Value::as_f64) == Some(4.0);
    text(first, "kind") == Some("header") && (four("v") || four("version"))
}

/// Exports the session journal at `source`, which is only read (`exportSessionFile`). main's server
/// keeps its chats in Pi's journals; this one and the desktop app have their own, which export too.
///
/// # Errors
/// Returns an error when the file is no session or [`export_session`] fails.
pub fn export_session_file(agent_dir: &Path, source: &Path, target: &Path) -> Result<(), String> {
    let journal = snapshot(source)?;
    let first = journal.lines().next().and_then(|line| serde_json::from_str::<Value>(line).ok());
    if !first.is_some_and(|first| is_aiden_header(&first)) {
        return export_session(&SessionManager::parse(&journal)?, target);
    }
    let session = open_aiden_journal(agent_dir, &journal)?;
    let time = |at: f64| aj_to_sj(&at.into()).as_i64().map(iso_utc);
    let mut lines = vec![json!({
        "type": "session", "version": 3, "id": session.id(), "timestamp": time(session.created_at()), "cwd": session.cwd(),
    })];
    for entry in session.branch_blocking().unwrap_or_default() {
        let mut line = serde_json::to_value(&entry).map_err(|error| error.to_string())?;
        line["timestamp"] = json!(time(entry.timestamp));
        lines.push(line);
    }
    let name = session.value("pi.session.name", "").and_then(|name| name.as_str().map(str::to_owned));
    let title = || session.metadata()?.get("title")?.as_str().map(str::to_owned);
    let mut manager = SessionManager::parse(&lines.iter().map(|line| format!("{line}\n")).collect::<String>())?;
    if let Some(name) = name.or_else(title) {
        manager.append_session_info(&name);
    }
    export_session(&manager, target)
}

/// One message to import, with the attachments an assistant message keeps beside it.
type Imported = (Value, Vec<Value>);

/// What an imported context message becomes (`importContext`). `None` is Aiden's private note to
/// the model about that chat, such as what its design canvas shows.
fn imported_message(message: Value) -> Result<Option<Value>, String> {
    let role = text(&message, "role").unwrap_or_default();
    if matches!(role, "user" | "assistant" | "toolResult") {
        return Ok(Some(message));
    }
    if role == "system" && message.get("sections").is_some_and(Value::is_object) {
        return Ok(None);
    }
    match text(&message, "summary") {
        Some(summary) => Ok(Some(json!({
            "role": "user",
            "content": format!("Imported conversation summary:\n{summary}"),
            "timestamp": now_ms(),
        }))),
        None => Err(format!(
            "Cannot import the journal message role {role}. Use a portable Aiden chat export for this conversation."
        )),
    }
}

fn attachment_value(attachment: ParsedAttachment) -> Value {
    let mut value = json!({
        "id": attachment.id,
        "name": attachment.name,
        "mimeType": attachment.mime_type,
        "kind": match attachment.kind {
            ParsedAttachmentKind::Image => "image",
            ParsedAttachmentKind::Text => "text",
            ParsedAttachmentKind::Document => "document",
        },
        "size": aj_to_sj(&attachment.size.into()),
    });
    for (key, content) in [("data", attachment.data), ("text", attachment.text)] {
        if let Some(content) = content {
            value[key] = json!(content);
        }
    }
    value
}

fn checked_attachments(value: Option<&Value>) -> Result<Vec<Value>, String> {
    let parsed = parse_attachments(value.map(sj_to_aj).as_ref()).map_err(|error| error.to_string())?;
    Ok(parsed.unwrap_or_default().into_iter().map(attachment_value).collect())
}

/// A folder only this process uses, removed with everything in it.
struct Staging(PathBuf);

impl Staging {
    fn new(agent_dir: &Path) -> Result<Self, String> {
        let staging = Self(agent_dir.join("import-staging").join(uuid::Uuid::new_v4().to_string()));
        super::super::state::ensure_private_directory(&staging.0)?;
        Ok(staging)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

/// A journal of the desktop app or `aiden serve`, to read. Opening one repairs it, so this opens a copy.
fn open_aiden_journal(agent_dir: &Path, journal: &str) -> Result<JournalSession, String> {
    let staging = Staging::new(agent_dir)?;
    let file = staging.0.join("snapshot.jsonl");
    let mut copy =
        OpenOptions::new().write(true).create_new(true).mode(0o600).open(&file).map_err(|error| error.to_string())?;
    copy.write_all(journal.as_bytes()).map_err(|error| error.to_string())?;
    drop(copy);
    upgrade_old_pi_v4_file(&file)
        .and_then(|_| {
            JournalSession::open(&file, Arc::new(aiden_core::SystemClock::new()), Arc::new(aiden_core::RandomIds))
        })
        .map_err(|error| format!("No valid Aiden Agent v4 journal was found. {}", error.0))
}

/// The messages and title of a journal of the desktop app or `aiden serve`.
async fn from_aiden_journal(agent_dir: &Path, journal: &str) -> Result<(Option<String>, Vec<Imported>), String> {
    let session = open_aiden_journal(agent_dir, journal)?;
    let title = session.metadata().and_then(|metadata| metadata.get("title")?.as_str().map(str::to_owned));
    let mut messages = Vec::new();
    for message in session.build_context().await.map_err(|error| error.0)?.messages {
        let message = serde_json::to_value(message).map_err(|error| error.to_string())?;
        messages.extend(imported_message(message)?.map(|message| (message, Vec::new())));
    }
    Ok((title, messages))
}

/// The messages and title of a Pi journal, or of one an import wrote.
fn from_pi_journal(journal: &str) -> Result<(Option<String>, Vec<Imported>), String> {
    let manager = SessionManager::parse(journal)?;
    let stored = assistant_attachments(&manager);
    let mut messages = Vec::new();
    for context in manager.context() {
        let attachments = context.entry_id.as_deref().and_then(|id| stored.get(id));
        let Some(message) = imported_message(context.message)? else { continue };
        let attachments = match attachments {
            Some(attachments) if text(&message, "role") == Some("assistant") => {
                checked_attachments(Some(&json!(attachments)))?
            }
            _ => Vec::new(),
        };
        messages.push((message, attachments));
    }
    Ok((manager.get_session_name(), messages))
}

/// One message of a portable chat as Pi keeps it.
fn from_exported_message(message: &Value) -> Result<Imported, String> {
    let role = text(message, "role").filter(|role| matches!(*role, "user" | "assistant"));
    let created = message.get("createdAt").and_then(Value::as_f64);
    let created = created.filter(|time| aiden_shared::js::is_safe_integer(*time) && *time >= 0.0);
    let (Some(role), Some(content), Some(created)) = (role, text(message, "content"), created) else {
        return Err("Invalid exported message.".to_owned());
    };
    let timestamp = aj_to_sj(&created.into());
    let attachments = checked_attachments(message.get("attachments"))?;
    let mut parts = vec![json!({ "type": "text", "text": content })];
    if role == "assistant" {
        let model = text(message, "model").unwrap_or("imported");
        let cost = json!({ "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 });
        let usage = json!({ "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0, "cost": cost });
        let message = json!({
            "role": role, "content": parts, "timestamp": timestamp, "api": "openai-completions",
            "provider": "imported", "model": model, "stopReason": "stop", "usage": usage,
        });
        return Ok((message, attachments));
    }
    parts.extend(attachments.iter().map(|attachment| match text(attachment, "data") {
        // A PDF is a part like a picture; the session keeps no name for either.
        Some(data) if text(attachment, "kind") == Some("document") => {
            remember_pdf_name(data, text(attachment, "name").unwrap_or_default());
            json!({ "type": "image", "data": data, "mimeType": PDF_MIME_TYPE })
        }
        Some(data) => json!({ "type": "image", "data": data, "mimeType": attachment.get("mimeType") }),
        None => {
            let [name, body] = ["name", "text"].map(|key| text(attachment, key).unwrap_or_default());
            json!({ "type": "text", "text": format!("File: {name}\n{body}") })
        }
    }));
    Ok((json!({ "role": role, "content": parts, "timestamp": timestamp }), Vec::new()))
}

/// The messages and title of an `.aiden-chat.json` file.
fn from_portable_chat(document: &Value) -> Result<(Option<String>, Vec<Imported>), String> {
    let known = text(document, "schema") == Some("aiden.chat.export")
        && document.get("version").and_then(Value::as_f64) == Some(1.0);
    let chat = document.get("chat").unwrap_or(&Value::Null);
    let messages = chat.get("messages").and_then(Value::as_array).filter(|_| known);
    let messages = messages
        .filter(|messages| messages.len() <= MAX_IMPORTED_MESSAGES)
        .ok_or("Expected .aiden-chat.json or a pi session journal.")?;
    let title = text(chat, "title").map(|title| title.chars().take(200).collect());
    Ok((title, messages.iter().map(from_exported_message).collect::<Result<_, _>>()?))
}

/// Imports a portable chat, a Pi journal or an Aiden journal as a new session. `source` is only
/// read (`importSession`).
///
/// # Errors
/// Returns an error when the file is none of these or holds a message that cannot be imported.
pub async fn import_session(agent_dir: &Path, cwd: &Path, source: &Path) -> Result<Value, String> {
    let file = snapshot(source)?;
    let first = serde_json::from_str::<Value>(&file).or_else(|_| {
        let line = file.lines().find(|line| !line.trim().is_empty()).unwrap_or("null");
        serde_json::from_str(line).map_err(|error| format!("{} is not JSON: {error}", source.display()))
    })?;
    let (title, messages) = if is_aiden_header(&first) {
        from_aiden_journal(agent_dir, &file).await?
    } else if text(&first, "type") == Some("session") {
        from_pi_journal(&file)?
    } else {
        from_portable_chat(&first)?
    };
    let folder = agent_dir.join("sessions").join(format!("import-{}", uuid::Uuid::new_v4()));
    let mut session = SessionManager::create(cwd, &folder)?;
    let count = messages.len();
    for (message, attachments) in messages {
        let id = session.append_message(message);
        if !attachments.is_empty() {
            session.append_custom(ASSISTANT_ATTACHMENTS, json!({ "messageId": id, "attachments": attachments }));
        }
    }
    if let Some(title) = title.filter(|title| !title.is_empty()) {
        session.append_session_info(&title);
    }
    session.persist()?;
    Ok(json!({ "id": session.id(), "path": session.get_session_file(), "messages": count }))
}

/// A session as `aiden search` prints it, and when it was last used.
fn found_session(path: &Path) -> Option<(i64, Value)> {
    let file = File::open(path).ok()?;
    let changed = file.metadata().and_then(|metadata| metadata.modified()).ok();
    let mut header: Option<Value> = None;
    let mut name = None;
    let mut first_message = String::new();
    let mut last_used = 0;
    let mut lines = BufReader::new(file);
    let mut line = Vec::new();
    while lines.read_until(b'\n', &mut line).ok()? > 0 {
        let entry = serde_json::from_slice::<Value>(&line);
        line.clear();
        let Ok(entry) = entry else { continue };
        if header.is_none() {
            if text(&entry, "type") != Some("session") {
                return None;
            }
            header = Some(entry);
            continue;
        }
        if text(&entry, "type") == Some("session_info") {
            name = text(&entry, "name").map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned);
        }
        let Some(message) = entry.get("message").filter(|_| text(&entry, "type") == Some("message")) else { continue };
        let role = text(message, "role").filter(|role| matches!(*role, "user" | "assistant"));
        let (Some(role), Some(content)) = (role, message.get("content")) else { continue };
        let sent = message.get("timestamp").and_then(Value::as_i64);
        let sent = sent.or_else(|| text(&entry, "timestamp").and_then(parse_js_date));
        last_used = last_used.max(sent.unwrap_or_default());
        if first_message.is_empty() && role == "user" {
            first_message = text_parts(content, " ");
        }
    }
    let header = header?;
    let changed = changed.and_then(|time| i64::try_from(time.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok());
    let used = Some(last_used).filter(|time| *time > 0);
    let used = used.or_else(|| text(&header, "timestamp").and_then(parse_js_date)).or(changed).unwrap_or_default();
    let mut found = json!({
        "id": header.get("id"),
        "path": path,
        "cwd": text(&header, "cwd").unwrap_or_default(),
        "title": name,
        "preview": if first_message.is_empty() { "(no messages)" } else { &first_message },
        "modified": iso_utc(used),
    });
    if name.is_none() {
        found.as_object_mut()?.shift_remove("title");
    }
    Some((used, found))
}

/// The journals in `sessions` and, one level down, where imports are.
fn journals(sessions: &Path) -> Vec<PathBuf> {
    let list = |folder: &Path| -> Vec<PathBuf> {
        let entries = fs::read_dir(folder).into_iter().flatten().filter_map(Result::ok);
        let mut paths: Vec<PathBuf> = entries.map(|entry| entry.path()).collect();
        paths.sort_by(|a, b| b.cmp(a));
        paths
    };
    let (folders, mut files): (Vec<_>, Vec<_>) = list(sessions).into_iter().partition(|path| path.is_dir());
    files.extend(folders.iter().flat_map(|folder| list(folder)));
    files.retain(|path| path.extension().is_some_and(|extension| extension == "jsonl"));
    files
}

/// The sessions whose title and first message have every word of `query`, the last used first
/// (`searchSessions`).
///
/// # Errors
/// Returns an error for an empty query.
pub fn search_sessions(agent_dir: &Path, query: &str) -> Result<Value, String> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Err("Provide a search query.".to_owned());
    }
    let mut found: Vec<(i64, Value)> = journals(&agent_dir.join("sessions"))
        .iter()
        .filter_map(|path| found_session(path))
        .filter(|(_, session)| {
            let [title, preview] = ["title", "preview"].map(|key| text(session, key).unwrap_or_default());
            let searched = format!("{title}\n{preview}").to_lowercase();
            words.iter().all(|word| searched.contains(word))
        })
        .collect();
    found.sort_by_key(|(used, _)| std::cmp::Reverse(*used));
    Ok(found.into_iter().take(MAX_FOUND).map(|(_, session)| session).collect())
}
