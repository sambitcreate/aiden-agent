//! The durable record of folder grants (`main/services/bot-folder-grant-journal.ts`). Its entries
//! are replay receipts and repair evidence: anything it cannot vouch for stops grants, and the file
//! is left as it was.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::json_file::{read_text, write_private_json};

/// `BotFolderGrantJournalReadError`.
pub const BOT_FOLDER_GRANT_JOURNAL_READ_ERROR: &str = "The Bot folder grant journal could not be read. Check access to bot-folder-grants.json, preserve it for repair, then restart Aiden before allowing another folder.";
/// `BotFolderGrantJournalRepairError`.
pub const BOT_FOLDER_GRANT_JOURNAL_REPAIR_ERROR: &str = "The Bot folder grant journal needs repair. Its evidence was preserved in bot-folder-grants.json. Restore a verified backup of that file, then restart Aiden before allowing another folder.";
/// Records are never pruned, so the journal refuses a grant past this many.
pub const BOT_FOLDER_GRANT_JOURNAL_RECORDS: usize = 4_096;

/// Filesystem identity `(device, inode)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderIdentity {
    /// Device ID string.
    pub device: String,
    /// Inode string.
    pub inode: String,
}

/// The person's original decision (`BotFolderApprovalTallyContext`): history, never authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotFolderApprovalTally {
    /// Always 1.
    pub version: u8,
    /// 64-char hex authorization fingerprint.
    pub authorization_fingerprint: String,
    /// Whether the folder was offered.
    pub offered: bool,
    /// Decision timestamp (ms, >= 0).
    pub decided_at: i64,
}

/// Folder grant input (`BotFolderGrantInput`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotFolderGrantInput {
    /// Audience ID (`"desktop:local"` or `"device:*"`).
    pub audience_id: String,
    /// Target Bot ID.
    pub bot_id: String,
    /// Canonical folder path.
    pub folder_path: String,
    /// Optional existing approved root ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_id: Option<String>,
    /// Expected Bot policy revision.
    pub expected_revision: String,
    /// Optional expected inventory revision for overlapping roots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_inventory_revision: Option<String>,
    /// Expected filesystem `(device, inode)`.
    pub expected_identity: FolderIdentity,
    /// Idempotent operation ID.
    pub operation_id: String,
    /// Optional approval tally metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_tally: Option<BotFolderApprovalTally>,
}

/// Persisted folder grant journal record (`BotFolderGrantRecord`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotFolderGrantRecord {
    /// Frozen original grant input.
    pub input: BotFolderGrantInput,
    /// Preallocated or reused root ID.
    pub root_id: String,
    /// True if this operation created the root.
    pub owns_root: bool,
    /// `"pending" | "committed" | "rolled_back"`.
    pub state: String,
    /// Opaque file scope option ID once discovered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option_id: Option<String>,
    /// Resulting Bot policy revision once committed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_revision: Option<String>,
}

/// Folder grant journal port (`BotFolderGrantJournal`).
pub trait BotFolderGrantJournal: Send + Sync {
    /// Every record, oldest first.
    fn list(&self) -> Result<Vec<BotFolderGrantRecord>, String>;
    /// Add a record or replace the one of its operation, whose `input` can never change.
    fn put(&self, record: BotFolderGrantRecord) -> Result<(), String>;
}

fn bounded(text: &str, limit: usize) -> bool {
    !text.is_empty() && text.encode_utf16().count() <= limit
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_record(record: &BotFolderGrantRecord) -> bool {
    let input = &record.input;
    input
        .approval_tally
        .as_ref()
        .is_none_or(|tally| tally.version == 1 && sha256(&tally.authorization_fingerprint) && tally.decided_at >= 0)
        && [&input.audience_id, &input.bot_id, &input.operation_id, &input.expected_revision]
            .into_iter()
            .all(|id| bounded(id, 256))
        && bounded(&input.folder_path, 4_096)
        && Path::new(&input.folder_path).is_absolute()
        && digits(&input.expected_identity.device)
        && digits(&input.expected_identity.inode)
        && bounded(&record.root_id, 128)
        && matches!(record.state.as_str(), "pending" | "committed" | "rolled_back")
        && input.expected_inventory_revision.as_deref().is_none_or(sha256)
        && input.root_id.as_deref().is_none_or(|id| bounded(id, 128))
        && record.option_id.as_deref().is_none_or(|id| bounded(id, 256))
        && record.result_revision.as_deref().is_none_or(|id| bounded(id, 256))
        && (record.state != "committed" || (record.option_id.is_some() && record.result_revision.is_some()))
}

fn valid_records(records: &[BotFolderGrantRecord]) -> bool {
    let mut operations = HashSet::new();
    records.len() <= BOT_FOLDER_GRANT_JOURNAL_RECORDS
        && records.iter().all(|record| valid_record(record) && operations.insert(&record.input.operation_id))
}

/// No field of a record may be null, so a null is damage even where the field is optional.
fn holds_null(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.iter().any(holds_null),
        Value::Object(fields) => fields.values().any(holds_null),
        _ => false,
    }
}

fn decode(text: &str) -> Result<Vec<BotFolderGrantRecord>, String> {
    serde_json::from_str::<Value>(text)
        .ok()
        .filter(|value| !holds_null(value))
        .and_then(|value| serde_json::from_value::<Vec<BotFolderGrantRecord>>(value).ok())
        .filter(|records| valid_records(records))
        .ok_or_else(|| BOT_FOLDER_GRANT_JOURNAL_REPAIR_ERROR.to_owned())
}

/// `fileBotFolderGrantJournal`: `bot-folder-grants.json`, readable by the person only.
pub struct FileBotFolderGrantJournal {
    file: PathBuf,
    lock: Mutex<()>,
}

impl FileBotFolderGrantJournal {
    /// The journal of the profile at `directory`.
    pub fn new(directory: PathBuf) -> Self {
        Self { file: directory.join("bot-folder-grants.json"), lock: Mutex::new(()) }
    }

    fn read(&self) -> Result<Vec<BotFolderGrantRecord>, String> {
        match read_text(&self.file) {
            Ok(Some(text)) => decode(&text),
            Ok(None) => Ok(Vec::new()),
            Err(_) => Err(BOT_FOLDER_GRANT_JOURNAL_READ_ERROR.into()),
        }
    }
}

impl BotFolderGrantJournal for FileBotFolderGrantJournal {
    fn list(&self) -> Result<Vec<BotFolderGrantRecord>, String> {
        let _held = self.lock.lock().unwrap_or_else(|error| error.into_inner());
        self.read()
    }

    fn put(&self, record: BotFolderGrantRecord) -> Result<(), String> {
        let _held = self.lock.lock().unwrap_or_else(|error| error.into_inner());
        let mut records = self.read()?;
        match records.iter_mut().find(|kept| kept.input.operation_id == record.input.operation_id) {
            Some(kept) if kept.input != record.input => {
                return Err("The folder approval journal input identity changed.".into());
            }
            Some(kept) => *kept = record,
            None => records.push(record),
        }
        // Refused before it can become repair evidence.
        if !valid_records(&records) {
            return Err(BOT_FOLDER_GRANT_JOURNAL_REPAIR_ERROR.into());
        }
        write_private_json(&self.file, &records)
    }
}
