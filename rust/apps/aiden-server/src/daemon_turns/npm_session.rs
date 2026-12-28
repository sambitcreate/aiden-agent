//! Chats of main's `aiden serve` (npm). Both servers keep the session of a chat in one file, but
//! main's is Pi's coding-agent journal (`SessionManager`, version 3, and what it reads of versions 1
//! and 2), so the first turn here writes that session again in this server's format.
//!
//! Every entry keeps its id, its parent and its time. An entry this format has no kind for stays as a
//! custom entry the model never sees. The file main wrote is kept beside the new one, byte for byte.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::journal::{
    AIDEN_METADATA_KEY, AIDEN_METADATA_NAMESPACE, JournalHeader, JournalSession, journal_text,
};
use aiden_agent_runtime::session::{EntryKind, SessionEntry, SessionPort as _, build_context_entries};
use aiden_approvals::js_date::parse_js_date;
use aiden_core::SystemClock;
use serde_json::{Map, Value, json};

use super::RandomIds;
use crate::serve_parity::sessions_usage_cache::{ContextMessage, SessionManager, entry_text as text};
use crate::serve_parity::sj_to_aj;

/// What the name of a file main wrote gets once its chat went on here.
const KEPT: &str = ".npm-backup";
/// The new journal until it is complete.
const STAGED: &str = ".npm-converting";
/// What `docs/electron-cutover.md` has a person call this server's journal when they go back to main's.
const SET_ASIDE: &str = ".rust";
/// The newest version of Pi's journal this reads.
const NEWEST: f64 = 3.0;

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// What a conversion of the journal at `path` left beside it: main's own file, a new one that was never
/// finished, and one the person set aside to go back.
pub(super) fn left_beside(path: &Path) -> Result<Vec<PathBuf>, String> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name().and_then(|name| name.to_str())) else {
        return Ok(Vec::new());
    };
    let files = match fs::read_dir(folder) {
        Ok(files) => files,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("{}: {error}", folder.display())),
    };
    let mut found = Vec::new();
    for file in files {
        let file = file.map_err(|error| format!("{}: {error}", folder.display()))?;
        let rest = file.file_name().to_str().and_then(|file| file.strip_prefix(name)).map(str::to_owned);
        if rest.is_some_and(|rest| rest.starts_with(KEPT) || rest == STAGED || rest == SET_ASIDE) {
            found.push(file.path());
        }
    }
    Ok(found)
}

/// Makes the journal at `path` one this server opens, when main wrote it. The caller holds the lease of
/// the chat's session, which main's server takes too.
///
/// # Errors
/// Returns an error, and leaves the file as it is, when it is damaged or cannot be replaced.
pub(super) fn bring_up_to_date(path: &Path, chat_id: &str) -> Result<(), String> {
    let failed = |error: io::Error| format!("Cannot read session {}: {error}", path.display());
    let found = match fs::symlink_metadata(path) {
        Ok(found) => found,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(failed(error)),
    };
    if !found.is_file() {
        return Err(format!("The session of this chat is not a regular file: {}", path.display()));
    }
    if found.len() == 0 {
        // A file somebody began and never wrote to: Pi starts the session in it.
        return fs::remove_file(path).map_err(failed);
    }
    if first_line(path).map_err(failed)?.is_some_and(|line| text(&line, "kind") == Some("header")) {
        return Ok(());
    }
    let original = fs::read(path).map_err(failed)?;
    // Opening says what is wrong with a file that is no session at all.
    let Ok(manager) = SessionManager::parse(&String::from_utf8_lossy(&original)) else { return Ok(()) };
    let converted = Converted::new(&manager, chat_id)
        .map_err(|problem| format!("{problem} The file was left as it is: {}", path.display()))?;
    publish(path, &original, &converted)
        .map_err(|error| format!("Cannot bring the session of this chat up to date ({error}): {}", path.display()))
}

fn first_line(path: &Path) -> io::Result<Option<Value>> {
    let mut line = Vec::new();
    BufReader::new(File::open(path)?).read_until(b'\n', &mut line)?;
    Ok(serde_json::from_slice(&line).ok())
}

/// A session of main in this server's format.
struct Converted {
    journal: String,
    /// What the model saw of it, to check the new file against.
    context: Vec<AgentMessage>,
}

fn is(entry: &Value, kind: &str) -> bool {
    text(entry, "type") == Some(kind)
}

fn id_of(entry: &Value) -> &str {
    text(entry, "id").unwrap_or_default()
}

impl Converted {
    fn new(manager: &SessionManager, chat_id: &str) -> Result<Self, String> {
        let version = manager.header().get("version").and_then(Value::as_f64).unwrap_or(NEWEST);
        if version > NEWEST {
            return Err("A newer version of Aiden wrote the session of this chat.".to_owned());
        }
        let times = times(manager);
        let branch = manager.get_branch();
        check_whole(manager, &branch)?;
        let last_summary = branch.iter().rposition(|entry| is(entry, "compaction"));
        let summarized: HashSet<&str> =
            branch[..last_summary.map_or(0, |at| at + 1)].iter().map(|entry| id_of(entry)).collect();
        let current: HashSet<&str> =
            branch.iter().map(|entry| id_of(entry)).filter(|id| !summarized.contains(id)).collect();

        // What the model sees of the branch: after the last summary by entry, and what it kept before.
        let mut context = Vec::new();
        let mut shown: HashMap<String, AgentMessage> = HashMap::new();
        let mut last_tail = Vec::new();
        for ContextMessage { entry_id, message } in manager.context() {
            let id = entry_id.unwrap_or_default();
            let Some(message) = typed(message, times.get(id.as_str()).copied())
                .map_err(|problem| format!("The session of this chat is damaged at entry {id}: {problem}."))?
            else {
                continue;
            };
            context.push(message.clone());
            if current.contains(id.as_str()) {
                shown.insert(id, message);
            } else if !matches!(message, AgentMessage::CompactionSummary(_)) {
                last_tail.push(message);
            }
        }
        let last_summary = last_summary.map(|at| id_of(branch[at]).to_owned());

        let mut entries = Vec::new();
        for entry in newest_of_each(manager.entries()) {
            let id = id_of(entry);
            let kind = if is(entry, "compaction") {
                let tail = if last_summary.as_deref() == Some(id) {
                    std::mem::take(&mut last_tail)
                } else {
                    kept_by(manager, id, &times)
                };
                compaction(entry, tail)
            } else if current.contains(id) && matches!(text(entry, "type"), Some("message" | "custom_message")) {
                shown.remove(id).map(|message| EntryKind::Message { message })
            } else if current.contains(id) && is(entry, "branch_summary") && !shown.contains_key(id) {
                None
            } else {
                plain_kind(entry, times.get(id).copied())
            };
            entries.push(SessionEntry {
                id: id.to_owned(),
                parent_id: text(entry, "parentId").filter(|parent| times.contains_key(parent)).map(str::to_owned),
                timestamp: times.get(id).copied().unwrap_or_default(),
                kind: kind.unwrap_or_else(|| unseen(entry)),
            });
        }
        let journal = journal_text(&header(manager), values(manager, chat_id), &entries, manager.leaf())
            .map_err(|error| error.0)?;
        Ok(Self { journal, context })
    }
}

/// The time of each entry; one without a time has that of the entry before it.
fn times(manager: &SessionManager) -> HashMap<&str, f64> {
    let mut last = manager.created_at().unwrap_or_default();
    let timed = manager.entries().iter().filter(|entry| text(entry, "id").is_some());
    timed
        .map(|entry| {
            last = text(entry, "timestamp").and_then(parse_js_date).unwrap_or(last);
            (id_of(entry), last as f64)
        })
        .collect()
}

/// The entries, of two with one id the later one, as Pi finds it.
fn newest_of_each(entries: &[Value]) -> Vec<&Value> {
    let mut taken = HashSet::new();
    let mut newest: Vec<&Value> = entries.iter().rev().filter(|entry| taken.insert(id_of(entry))).collect();
    newest.reverse();
    newest
}

/// Pi goes on without a word from the first entry it finds, when a line before it was lost. Here the
/// chat stops instead, unless a summary covers what is missing.
fn check_whole(manager: &SessionManager, branch: &[&Value]) -> Result<(), String> {
    if let Some(line) = manager.lost_line() {
        return Err(format!("The session of this chat is damaged: line {line} cannot be read."));
    }
    if manager.entries().iter().any(|entry| id_of(entry).is_empty()) {
        return Err("The session of this chat is damaged: an entry has no id.".to_owned());
    }
    let before_first = branch.first().and_then(|first| Some((*first, text(first, "parentId")?)));
    if let Some((first, parent)) = before_first
        && branch.iter().any(|entry| id_of(entry) == parent)
    {
        return Err(format!("The session of this chat is damaged: its entries form a loop at {}.", id_of(first)));
    }
    let damaged = |entry: &Value, missing: &str| {
        Err(format!("The session of this chat is damaged: entry {} follows {missing}, which is missing.", id_of(entry)))
    };
    let Some(summary) = branch.iter().rposition(|entry| is(entry, "compaction")) else {
        return match before_first {
            Some((first, missing)) => damaged(first, missing),
            None => Ok(()),
        };
    };
    match text(branch[summary], "firstKeptEntryId") {
        Some(kept) if !branch[..=summary].iter().any(|entry| id_of(entry) == kept) => damaged(branch[summary], kept),
        _ => Ok(()),
    }
}

/// Fills in what older versions of Pi did not write.
fn fill(message: &mut Map<String, Value>, defaults: Value) {
    let Value::Object(defaults) = defaults else { return };
    for (key, value) in defaults {
        if message.get(&key).is_none_or(Value::is_null) {
            message.insert(key, value);
        }
    }
}

/// A message of Pi as this server has it. `None` is one the model never gets from here: main's own
/// system prompt, and a role Pi does not send (`convertToLlm`).
fn typed(message: Value, at: Option<f64>) -> Result<Option<AgentMessage>, String> {
    let Value::Object(mut message) = message else { return Err("it holds no message".to_owned()) };
    let role = message.get("role").and_then(Value::as_str).unwrap_or_default().to_owned();
    fill(&mut message, json!({ "timestamp": at.unwrap_or_default() }));
    match role.as_str() {
        "user" => {}
        "assistant" => {
            fill(&mut message, json!({ "api": "", "provider": "", "model": "", "stopReason": "stop", "usage": {} }));
            if let Some(Value::Object(usage)) = message.get_mut("usage") {
                fill_usage(usage);
            }
        }
        "toolResult" => fill(&mut message, json!({ "toolCallId": "", "toolName": "", "isError": false })),
        "custom" => fill(&mut message, json!({ "customType": "", "display": true })),
        "branchSummary" => fill(&mut message, json!({ "fromId": "" })),
        "compactionSummary" => fill(&mut message, json!({ "summary": "", "tokensBefore": 0 })),
        "bashExecution" if message.get("excludeFromContext").and_then(Value::as_bool) != Some(true) => {
            let said = bash_text(&message);
            let time = message.get("timestamp").cloned();
            message = Map::from_iter([("role".to_owned(), json!("user")), ("content".to_owned(), json!(said))]);
            message.insert("timestamp".to_owned(), json!(time));
        }
        _ => return Ok(None),
    }
    if matches!(role.as_str(), "assistant" | "toolResult")
        && let Some(Value::String(said)) = message.get("content")
    {
        let said = json!([{ "type": "text", "text": said }]);
        message.insert("content".to_owned(), said);
    }
    aiden_json::from_value(sj_to_aj(&Value::Object(message)))
        .map(Some)
        .map_err(|error| format!("its {role} message cannot be read ({error})"))
}

fn fill_usage(usage: &mut Map<String, Value>) {
    fill(usage, json!({ "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "cost": {} }));
    let counted = ["input", "output", "cacheRead", "cacheWrite"].iter().filter_map(|key| usage.get(*key)?.as_f64());
    let total: f64 = counted.sum();
    fill(usage, json!({ "totalTokens": total }));
    if let Some(Value::Object(cost)) = usage.get_mut("cost") {
        fill(cost, json!({ "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 }));
    }
}

/// A command the person ran in Pi's own terminal, as the model reads it (`bashExecutionToText`).
fn bash_text(message: &Map<String, Value>) -> String {
    let field = |key: &str| message.get(key).and_then(Value::as_str).filter(|value| !value.is_empty());
    let mut said = format!("Ran `{}`\n", field("command").unwrap_or_default());
    match field("output") {
        Some(output) => said.push_str(&format!("```\n{output}\n```")),
        None => said.push_str("(no output)"),
    }
    let set = |key: &str| message.get(key).and_then(Value::as_bool) == Some(true);
    if set("cancelled") {
        said.push_str("\n\n(command cancelled)");
    } else if let Some(code) = message.get("exitCode").and_then(Value::as_i64).filter(|code| *code != 0) {
        said.push_str(&format!("\n\nCommand exited with code {code}"));
    }
    if set("truncated") {
        let note = match (field("fullOutputPath"), field("fullOutputError")) {
            (Some(path), _) => format!("Output truncated. Full output: {path}"),
            (None, Some(error)) => format!("Output truncated. Could not save the full output: {error}"),
            (None, None) => "Output truncated".to_owned(),
        };
        said.push_str(&format!("\n\n[{note}]"));
    }
    said
}

/// What an earlier summary, or one of another branch, kept of the messages before it.
fn kept_by(manager: &SessionManager, summary: &str, times: &HashMap<&str, f64>) -> Vec<AgentMessage> {
    let seen = SessionManager::context_of(manager.branch_to(Some(summary)));
    let kept = seen.into_iter().filter(|context| context.entry_id.as_deref() != Some(summary));
    kept.filter_map(|context| {
        let at = context.entry_id.as_deref().and_then(|id| times.get(id)).copied();
        typed(context.message, at).ok().flatten()
    })
    .collect()
}

fn compaction(entry: &Value, retained_tail: Vec<AgentMessage>) -> Option<EntryKind> {
    let mut details = entry.get("details").filter(|details| !details.is_null()).cloned();
    if let Some(prompt) = entry.get("systemMessage").filter(|prompt| prompt.is_object()) {
        // It says which facts of the memory the model was told, which a later summary must not repeat
        // once they are forgotten.
        let fields = details.get_or_insert_with(|| json!({}));
        if let Some(fields) = fields.as_object_mut() {
            fields.insert("systemMessage".to_owned(), prompt.clone());
        }
    }
    let mut usage = entry.get("usage").cloned();
    if let Some(Value::Object(usage)) = &mut usage {
        fill_usage(usage);
    }
    Some(EntryKind::Compaction {
        summary: text(entry, "summary").unwrap_or_default().to_owned(),
        retained_tail,
        tokens_before: entry.get("tokensBefore").and_then(Value::as_f64).unwrap_or_default(),
        details: details.as_ref().map(sj_to_aj),
        usage: usage.and_then(|usage| aiden_json::from_value(sj_to_aj(&usage)).ok()),
        from_hook: entry.get("fromHook").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// An entry as it is, where the model does not see it now or sees it unchanged.
fn plain_kind(entry: &Value, at: Option<f64>) -> Option<EntryKind> {
    match text(entry, "type")? {
        "message" | "custom_message" => {
            let message = SessionManager::context_of(vec![entry]).pop()?.message;
            typed(message, at).ok().flatten().map(|message| EntryKind::Message { message })
        }
        "branch_summary" => Some(EntryKind::BranchSummary {
            summary: text(entry, "summary").filter(|summary| !summary.is_empty())?.to_owned(),
            from_id: text(entry, "fromId").unwrap_or_default().to_owned(),
            details: entry.get("details").filter(|details| !details.is_null()).map(sj_to_aj),
            from_hook: entry.get("fromHook").and_then(Value::as_bool).unwrap_or(false),
        }),
        "custom" => Some(EntryKind::Custom {
            custom_type: text(entry, "customType")?.to_owned(),
            data: entry.get("data").map_or(aiden_json::Value::Null, sj_to_aj),
        }),
        _ => None,
    }
}

/// An entry this format has no kind for, under the name a session of the desktop app gives it too.
fn unseen(entry: &Value) -> EntryKind {
    let custom_type = format!("aiden.pi-legacy.{}", text(entry, "type").unwrap_or("entry"));
    EntryKind::Custom { custom_type, data: sj_to_aj(entry) }
}

fn header(manager: &SessionManager) -> JournalHeader {
    let field = |key: &str| text(manager.header(), key);
    let created_at = manager.created_at().unwrap_or_default() as f64;
    let mut header = JournalHeader::raw(manager.id(), field("cwd").unwrap_or_default(), created_at);
    header.legacy_parent_session_path = field("parentSession").map(str::to_owned);
    header
}

fn values<'k>(manager: &SessionManager, chat_id: &str) -> Vec<(&'k str, &'k str, aiden_json::Value)> {
    let owner = (AIDEN_METADATA_NAMESPACE, AIDEN_METADATA_KEY, aiden_json::json!({ "chatId": chat_id }));
    let name = manager.get_session_name().map(|name| ("pi.session.name", "", aiden_json::Value::from(name)));
    [Some(owner), name].into_iter().flatten().collect()
}

/// Puts the new journal in the place of the old one, which stays beside it. A crash between any two
/// steps leaves a journal that opens, and the next turn takes up what is left to do.
fn publish(path: &Path, original: &[u8], converted: &Converted) -> Result<(), String> {
    let staged = beside(path, STAGED);
    let done = stage(&staged, converted).and_then(|()| {
        keep(path, original).map_err(|error| error.to_string())?;
        // The kept file is on the disk before the name of the old one goes to the new one.
        sync_folder(path).map_err(|error| error.to_string())?;
        if fs::read(path).map_err(|error| error.to_string())? != original {
            return Err("it changed meanwhile".to_owned());
        }
        fs::rename(&staged, path).map_err(|error| error.to_string())?;
        sync_folder(path).map_err(|error| error.to_string())
    });
    if done.is_err() {
        fs::remove_file(&staged).ok();
    }
    done
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn sync_folder(path: &Path) -> io::Result<()> {
    path.parent().map_or(Ok(()), |folder| File::open(folder)?.sync_all())
}

/// Writes the new journal and reads it back: it must show the model what the old one did.
fn stage(staged: &Path, converted: &Converted) -> Result<(), String> {
    write_new(staged, converted.journal.as_bytes()).map_err(|error| error.to_string())?;
    let session = JournalSession::open(staged, Arc::new(SystemClock::new()), Arc::new(RandomIds));
    let branch = session.map_err(|error| error.0)?.branch_blocking().unwrap_or_default();
    if build_context_entries(&branch) != converted.context {
        return Err("the new file would not show the model the same conversation".to_owned());
    }
    Ok(())
}

/// Gives main's file its second name. One a crash left has the same bytes and is that name already;
/// another one is from an earlier time this chat went to the npm server and back.
fn keep(path: &Path, original: &[u8]) -> io::Result<()> {
    for number in 1_u32.. {
        let suffix = if number == 1 { KEPT.to_owned() } else { format!("{KEPT}-{number}") };
        let kept = beside(path, &suffix);
        match fs::symlink_metadata(&kept) {
            Ok(found) if found.is_file() && fs::read(&kept)? == original => return Ok(()),
            Ok(_) => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        if fs::hard_link(path, &kept).is_err() {
            // A disk without hard links.
            let copy = beside(&kept, "-copying");
            write_new(&copy, original)?;
            fs::rename(&copy, &kept)?;
        }
        return fs::set_permissions(&kept, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}
