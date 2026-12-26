//! A Pi session journal (version 3) as Pi's `SessionManager` reads and writes it: a header line and
//! then a tree of entries, of which the last one is the current leaf. Reading never changes a file.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use aiden_approvals::js_date::parse_js_date;
use aiden_fs::durable::{WriteAtomic, write_file_atomic};
use aiden_remote_crypto::{OsRandom, RandomSource as _};
use serde_json::{Value, json};

use super::super::{aj_to_sj, iso_utc, now_ms};

const VERSION: u64 = 3;

/// One message of the model's context, with the entry it is when it is one.
pub(crate) struct ContextMessage {
    pub entry_id: Option<String>,
    pub message: Value,
}

/// A session: its entries and which one is current.
#[derive(Debug, Clone)]
pub struct SessionManager {
    file: Option<PathBuf>,
    header: Value,
    entries: Vec<Value>,
    ids: HashSet<String>,
    leaf: Option<String>,
    /// See [`Self::lost_line`].
    lost_line: Option<usize>,
}

pub(crate) fn text<'v>(entry: &'v Value, key: &str) -> Option<&'v str> {
    entry.get(key).and_then(Value::as_str)
}

fn is(entry: &Value, kind: &str) -> bool {
    text(entry, "type") == Some(kind)
}

fn role(entry: &Value) -> Option<&str> {
    entry.get("message").and_then(|message| text(message, "role"))
}

/// Eight hex characters no other entry has.
fn new_entry_id(taken: &mut HashSet<String>) -> String {
    loop {
        let mut id = uuid::Uuid::new_v4().simple().to_string();
        id.truncate(8);
        if taken.insert(id.clone()) {
            return id;
        }
    }
}

/// The entry tree of Pi's first format, which had none (`migrateV1ToV2`).
fn add_tree(entries: &mut [Value]) {
    let mut taken = HashSet::new();
    let mut ids: Vec<String> = Vec::with_capacity(entries.len());
    for entry in entries {
        let id = new_entry_id(&mut taken);
        let parent = ids.last().cloned();
        // The index counts the header line.
        let first_kept = entry.get("firstKeptEntryIndex").and_then(Value::as_u64);
        let first_kept = first_kept.and_then(|index| usize::try_from(index).ok()?.checked_sub(1));
        ids.push(id.clone());
        let Some(fields) = entry.as_object_mut() else { continue };
        fields.insert("id".to_owned(), json!(id));
        fields.insert("parentId".to_owned(), json!(parent));
        if let Some(first) = first_kept.and_then(|index| ids.get(index)) {
            fields.insert("firstKeptEntryId".to_owned(), json!(first));
        }
    }
}

/// One line. JavaScript also reads half of a character pair, which a cut in the middle of an emoji
/// leaves; such a half goes, as Pi takes it out of what it sends (`sanitizeSurrogates`).
fn read_line(line: &str) -> Option<Value> {
    fn whole(value: &aiden_json::Value) -> Value {
        match value {
            aiden_json::Value::String(string) => {
                Value::String(char::decode_utf16(string.to_utf16()).filter_map(Result::ok).collect())
            }
            aiden_json::Value::Array(items) => items.iter().map(whole).collect(),
            aiden_json::Value::Object(fields) => {
                Value::Object(fields.iter().map(|(key, value)| (key.to_owned(), whole(value))).collect())
            }
            plain => aj_to_sj(plain),
        }
    }
    serde_json::from_str(line).ok().or_else(|| aiden_json::parse(line).ok().map(|value| whole(&value)))
}

fn time_of(entry: &Value) -> Value {
    json!(text(entry, "timestamp").and_then(parse_js_date))
}

/// The messages one entry gives the model (`sessionEntryToContextMessages`).
fn context_messages(entry: &Value) -> Vec<Value> {
    match text(entry, "type") {
        Some("message") => {
            let mut message = entry.get("message").cloned().unwrap_or(Value::Null);
            if message.get("content").is_none_or(Value::is_null) {
                match text(&message, "role") {
                    Some("system") => message["content"] = json!(""),
                    Some("user" | "assistant" | "toolResult") => message["content"] = json!([]),
                    _ => {}
                }
            }
            vec![message]
        }
        Some("custom_message") => {
            let mut message = json!({
                "role": "custom",
                "customType": entry.get("customType"),
                "content": entry.get("content").cloned().unwrap_or_else(|| json!([])),
                "display": entry.get("display"),
                "timestamp": time_of(entry),
            });
            if let Some(details) = entry.get("details") {
                message["details"] = details.clone();
            }
            vec![message]
        }
        Some("branch_summary") if text(entry, "summary").is_some_and(|summary| !summary.is_empty()) => vec![json!({
            "role": "branchSummary",
            "summary": entry.get("summary"),
            "fromId": entry.get("fromId"),
            "timestamp": time_of(entry),
        })],
        Some("compaction") => {
            let summary = json!({
                "role": "compactionSummary",
                "summary": entry.get("summary"),
                "tokensBefore": entry.get("tokensBefore"),
                "timestamp": time_of(entry),
            });
            entry
                .get("systemMessage")
                .filter(|message| message.is_object())
                .cloned()
                .into_iter()
                .chain([summary])
                .collect()
        }
        _ => Vec::new(),
    }
}

/// Applies a later `context_edit` to a message (`projectContextEntry`).
fn edited(mut message: Value, replacement: &Value) -> Option<Value> {
    if replacement.is_null() {
        return None;
    }
    let content = replacement.get("content").cloned().unwrap_or(Value::Null);
    match (text(&message, "role"), content.as_str()) {
        (Some("assistant" | "toolResult"), Some(plain)) => {
            message["content"] = json!([{ "type": "text", "text": plain }]);
        }
        (Some("user" | "assistant" | "toolResult" | "custom"), _) => message["content"] = content,
        _ => {}
    }
    Some(message)
}

impl SessionManager {
    /// A new session that has no file.
    ///
    /// # Errors
    /// Returns an error when the system has no random bytes.
    pub fn in_memory(cwd: &Path) -> Result<Self, String> {
        let now = now_ms();
        let random = OsRandom.bytes(10).map_err(|error| error.to_string())?;
        let random = <[u8; 10]>::try_from(random).map_err(|_| "No random bytes.".to_owned())?;
        let id = uuid::Builder::from_unix_timestamp_millis(now.unsigned_abs(), &random).into_uuid().to_string();
        let header = json!({ "type": "session", "version": VERSION, "id": id, "timestamp": iso_utc(now), "cwd": cwd });
        Ok(Self { file: None, header, entries: Vec::new(), ids: HashSet::new(), leaf: None, lost_line: None })
    }

    /// A new session [`Self::persist`] writes to a file in `sessions_dir`.
    ///
    /// # Errors
    /// As [`Self::in_memory`].
    pub fn create(cwd: &Path, sessions_dir: &Path) -> Result<Self, String> {
        let mut session = Self::in_memory(cwd)?;
        let stamp = text(&session.header, "timestamp").unwrap_or_default().replace([':', '.'], "-");
        session.file = Some(sessions_dir.join(format!("{stamp}_{}.jsonl", session.id())));
        Ok(session)
    }

    /// Reads a journal. Lines that are not JSON are skipped, as in Pi.
    ///
    /// # Errors
    /// Returns an error when the text is no Pi session.
    pub fn parse(journal: &str) -> Result<Self, String> {
        let mut unreadable = None;
        let mut lost_line = None;
        let mut lines =
            journal.lines().enumerate().filter(|(_, line)| !line.trim().is_empty()).filter_map(|(at, line)| {
                // One that nothing follows is a write a crash cut off, not a loss.
                lost_line = lost_line.or(unreadable);
                let read = read_line(line);
                if !read.as_ref().is_some_and(Value::is_object) {
                    unreadable = unreadable.or(Some(at + 1));
                }
                read
            });
        let mut header = lines
            .find(|line| !line.is_null())
            .filter(|header| is(header, "session") && text(header, "id").is_some())
            .ok_or("Session file is not a valid Aiden session.")?;
        let mut entries: Vec<Value> = lines.filter(|entry| entry.is_object() && !is(entry, "session")).collect();
        let version = header.get("version").and_then(Value::as_u64).unwrap_or(1);
        if version < 2 {
            add_tree(&mut entries);
        } else {
            lost_line = None;
        }
        if version < VERSION {
            for entry in entries.iter_mut().filter(|entry| is(entry, "message") && role(entry) == Some("hookMessage")) {
                entry["message"]["role"] = json!("custom");
            }
            header["version"] = json!(VERSION);
        }
        let leaf = entries.last().and_then(|entry| text(entry, "id")).map(str::to_owned);
        let ids = entries.iter().filter_map(|entry| text(entry, "id")).map(str::to_owned).collect();
        Ok(Self { file: None, header, entries, ids, leaf, lost_line })
    }

    /// Reads the journal at `path`.
    ///
    /// # Errors
    /// Returns an error when it cannot be read or is no Pi session.
    pub fn open(path: &Path) -> Result<Self, String> {
        let journal = fs::read(path).map_err(|error| format!("Cannot open session {}: {error}", path.display()))?;
        let session = Self::parse(&String::from_utf8_lossy(&journal))?;
        Ok(Self { file: Some(path.to_path_buf()), ..session })
    }

    /// The file this session is in.
    pub fn get_session_file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    pub(crate) fn header(&self) -> &Value {
        &self.header
    }

    /// The number of a line in the middle that could not be read, where nothing else shows the loss:
    /// the entries of Pi's first format name no parent, so [`Self::parse`] links what is left.
    pub(crate) fn lost_line(&self) -> Option<usize> {
        self.lost_line
    }

    pub(crate) fn id(&self) -> &str {
        text(&self.header, "id").unwrap_or_default()
    }

    /// The entry the next one goes after.
    pub(crate) fn leaf(&self) -> Option<&str> {
        self.leaf.as_deref()
    }

    pub(crate) fn created_at(&self) -> Option<i64> {
        text(&self.header, "timestamp").and_then(parse_js_date)
    }

    pub(crate) fn entries(&self) -> &[Value] {
        &self.entries
    }

    fn append(&mut self, mut entry: Value) -> String {
        let id = new_entry_id(&mut self.ids);
        entry["id"] = json!(id);
        entry["parentId"] = json!(self.leaf);
        entry["timestamp"] = json!(iso_utc(now_ms()));
        self.entries.push(entry);
        self.leaf = Some(id.clone());
        id
    }

    /// Adds a message after the current entry and returns its id.
    pub fn append_message(&mut self, message: Value) -> String {
        self.append(json!({ "type": "message", "message": message }))
    }

    /// Adds a summary of everything before it.
    pub fn append_compaction(&mut self, summary: &str) -> String {
        let id = self.append(json!({ "type": "compaction", "summary": summary, "tokensBefore": 0 }));
        if let Some(entry) = self.entries.last_mut() {
            entry["firstKeptEntryId"] = json!(id);
        }
        id
    }

    /// Names the session.
    pub fn append_session_info(&mut self, name: &str) -> String {
        let name = name.split(['\r', '\n']).filter(|line| !line.is_empty()).collect::<Vec<_>>().join(" ");
        self.append(json!({ "type": "session_info", "name": name.trim() }))
    }

    /// Adds data the model never sees.
    pub fn append_custom(&mut self, custom_type: &str, data: Value) -> String {
        self.append(json!({ "type": "custom", "customType": custom_type, "data": data }))
    }

    /// Goes back to an earlier entry. What came after it stays in the journal.
    pub fn branch(&mut self, entry_id: &str) {
        self.leaf = Some(entry_id.to_owned());
    }

    /// The entries from the first one to the current one.
    pub fn get_branch(&self) -> Vec<&Value> {
        self.branch_to(self.leaf.as_deref())
    }

    /// The entries from the first one to `leaf`.
    pub(crate) fn branch_to(&self, leaf: Option<&str>) -> Vec<&Value> {
        let by_id: HashMap<&str, &Value> =
            self.entries.iter().filter_map(|entry| Some((text(entry, "id")?, entry))).collect();
        let mut branch = Vec::new();
        let mut seen = HashSet::new();
        let mut next = leaf;
        while let Some(entry) = next.filter(|id| seen.insert(*id)).and_then(|id| by_id.get(id)) {
            branch.push(*entry);
            next = text(entry, "parentId");
        }
        branch.reverse();
        branch
    }

    /// The name last given to the session. An empty one clears it.
    pub fn get_session_name(&self) -> Option<String> {
        let named = self.entries.iter().rev().find(|entry| is(entry, "session_info"))?;
        text(named, "name").map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned)
    }

    /// `branch` without what its last compaction summarized (`buildContextEntries`).
    fn context_entries(branch: Vec<&Value>) -> Vec<&Value> {
        let Some(last) = branch.iter().rposition(|entry| is(entry, "compaction")) else { return branch };
        let first_kept = text(branch[last], "firstKeptEntryId");
        let kept = branch[..last]
            .iter()
            .skip_while(|entry| text(entry, "id") != first_kept)
            .filter(|entry| role(entry) != Some("system"));
        [branch[last]].into_iter().chain(kept.copied()).chain(branch[last + 1..].iter().copied()).collect()
    }

    /// What the model sees of the current branch (`buildSessionContext`).
    pub(crate) fn context(&self) -> Vec<ContextMessage> {
        Self::context_of(self.get_branch())
    }

    /// What the model sees of `branch`.
    pub(crate) fn context_of(branch: Vec<&Value>) -> Vec<ContextMessage> {
        let entries = Self::context_entries(branch);
        let edits: HashMap<&str, &Value> = entries
            .iter()
            .filter(|entry| is(entry, "context_edit"))
            .filter_map(|edit| Some((text(edit, "targetId")?, edit.get("replacement").unwrap_or(&Value::Null))))
            .collect();
        let mut messages = Vec::new();
        for (index, entry) in entries.into_iter().enumerate() {
            if index > 0 && is(entry, "compaction") {
                continue;
            }
            let id = text(entry, "id");
            for message in context_messages(entry) {
                let message = match id.and_then(|id| edits.get(id)) {
                    Some(replacement) => edited(message, replacement),
                    None => Some(message),
                };
                if let Some(message) = message {
                    messages.push(ContextMessage { entry_id: id.map(str::to_owned), message });
                }
            }
        }
        messages
    }

    /// The messages of [`Self::context`].
    pub fn build_session_context_messages(&self) -> Vec<Value> {
        self.context().into_iter().map(|context| context.message).collect()
    }

    /// Writes the session to its file, for this person only.
    ///
    /// # Errors
    /// Returns an error when the file cannot be written.
    pub fn persist(&self) -> Result<(), String> {
        let Some(file) = &self.file else { return Ok(()) };
        let mut journal = String::new();
        for entry in [&self.header].into_iter().chain(&self.entries) {
            journal.push_str(&entry.to_string());
            journal.push('\n');
        }
        let private = WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..WriteAtomic::default() };
        write_file_atomic(file, journal.as_bytes(), private)
            .map_err(|error| format!("Cannot write session {}: {error}", file.display()))
    }
}
