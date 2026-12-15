//! Bot lifecycle journal core and file persistence:
//! `main/services/bot-lifecycle-journal-core.ts`,
//! `main/services/bot-lifecycle-journal.ts`.

#![allow(clippy::type_complexity)]

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use aiden_core::{Clock, SystemClock};
use icu_normalizer::ComposingNormalizer;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::managed_workspace::{
    BOT_MANAGED_IDENTIFIER_CHARS, is_bot_managed_workspace_id, is_path_safe_bot_managed_identifier,
};
use crate::private_files::{
    DurabilityWarning, PRIVATE_DIRECTORY_MODE, PRIVATE_FILE_MODE, SyncDirectory, assert_owned_by_current_user,
    assert_safe_root, is_private_regular_file, lstat_optional, read_json, repair_mode, replace_json, set_mode,
    sync_directories, text,
};

/// Current lifecycle journal document version.
pub const BOT_LIFECYCLE_JOURNAL_VERSION: u32 = 2;
/// Maximum pending or completed operations retained in the journal.
pub const BOT_LIFECYCLE_JOURNAL_LIMIT: usize = 512;
/// Filename for the private lifecycle journal.
pub const BOT_LIFECYCLE_JOURNAL_FILENAME: &str = "bot-lifecycle-journal.json";

const JOURNAL_MAX_BYTES: u64 = 512 * 1024;

/// Kind of durable Bot lifecycle operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotLifecycleKind {
    /// Creating a new Bot.
    CreateBot,
    /// Creating a new Bot chat.
    CreateChat,
    /// Copying a Bot chat.
    CopyChat,
    /// Deleting a Bot chat.
    DeleteChat,
    /// Updating a Bot chat's model authority.
    UpdateModel,
    /// Deleting a Bot.
    DeleteBot,
    /// Legacy archive_bot (only read/reconciled, never begun).
    ArchiveBot,
    /// Legacy restore_bot (only read/reconciled, never begun).
    RestoreBot,
}

impl BotLifecycleKind {
    /// Wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CreateBot => "create_bot",
            Self::CreateChat => "create_chat",
            Self::CopyChat => "copy_chat",
            Self::DeleteChat => "delete_chat",
            Self::UpdateModel => "update_model",
            Self::DeleteBot => "delete_bot",
            Self::ArchiveBot => "archive_bot",
            Self::RestoreBot => "restore_bot",
        }
    }

    /// The visible commit point: the last of [`Self::stages`].
    fn final_stage(self) -> BotLifecycleStage {
        match self {
            Self::CreateBot => BotLifecycleStage::IdentityCommitted,
            Self::CreateChat | Self::CopyChat | Self::UpdateModel => BotLifecycleStage::ChatCommitted,
            Self::DeleteChat => BotLifecycleStage::PolicyRemoved,
            Self::DeleteBot => BotLifecycleStage::IdentityDeleted,
            Self::ArchiveBot => BotLifecycleStage::IdentityArchived,
            Self::RestoreBot => BotLifecycleStage::AuthorityRestored,
        }
    }

    /// Ordered durable stage sequence for this kind.
    pub fn stages(self) -> &'static [BotLifecycleStage] {
        use BotLifecycleStage::*;
        match self {
            Self::CreateBot => &[Prepared, WorkspaceProvisioned, PolicyCommitted, IdentityCommitted],
            Self::CreateChat | Self::CopyChat | Self::UpdateModel => &[Prepared, PolicyCommitted, ChatCommitted],
            Self::DeleteChat => &[Prepared, AuthorityFenced, ChatDeleted, PolicyRemoved],
            Self::DeleteBot => &[Prepared, IdentityDeleted],
            Self::ArchiveBot => &[Prepared, AuthorityArchived, IdentityArchived],
            Self::RestoreBot => &[Prepared, IdentityRestored, AuthorityRestored],
        }
    }
}

/// Durable checkpoint stage of a lifecycle operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotLifecycleStage {
    /// Operation admitted.
    Prepared,
    /// Managed workspace provisioned.
    WorkspaceProvisioned,
    /// Bot identity committed.
    IdentityCommitted,
    /// Capability policy committed.
    PolicyCommitted,
    /// Chat committed.
    ChatCommitted,
    /// Authority fenced.
    AuthorityFenced,
    /// Legacy authority archived.
    AuthorityArchived,
    /// Chat deleted.
    ChatDeleted,
    /// Policy removed.
    PolicyRemoved,
    /// Legacy identity archived.
    IdentityArchived,
    /// Legacy identity restored.
    IdentityRestored,
    /// Legacy authority restored.
    AuthorityRestored,
    /// Identity deleted.
    IdentityDeleted,
}

/// Typed subject payload for a lifecycle operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BotLifecycleSubject {
    /// `create_bot`
    CreateBot {
        /// Reserved workspace UUID.
        #[serde(rename = "workspaceId")]
        workspace_id: String,
        /// Reserved creation timestamp.
        #[serde(rename = "workspaceCreatedAt")]
        workspace_created_at: i64,
    },
    /// `copy_chat`
    CopyChat {
        /// Source chat id.
        #[serde(rename = "sourceChatId")]
        source_chat_id: String,
        /// Target chat id.
        #[serde(rename = "targetChatId")]
        target_chat_id: String,
    },
    /// `create_chat`
    CreateChat {
        /// Chat id.
        #[serde(rename = "chatId")]
        chat_id: String,
        /// Workspace id.
        #[serde(rename = "workspaceId")]
        workspace_id: String,
    },
    /// `update_model`
    UpdateModel {
        /// Chat id.
        #[serde(rename = "chatId")]
        chat_id: String,
        /// Expected Bot revision.
        #[serde(rename = "expectedRevision")]
        expected_revision: String,
    },
    /// `delete_chat`
    DeleteChat {
        /// Chat id.
        #[serde(rename = "chatId")]
        chat_id: String,
    },
    /// `archive_bot` / `restore_bot`
    RevisionOnly {
        /// Expected Bot revision.
        #[serde(rename = "expectedRevision")]
        expected_revision: String,
    },
    /// `delete_bot` (empty object `{}`).
    Empty {},
}

/// Terminal outcome of a completed lifecycle operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotLifecycleOutcome {
    /// Committed through final stage.
    Committed,
    /// Rolled back before final stage.
    RolledBack,
}

/// Pending lifecycle operation record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotLifecycleOperation {
    /// Canonical UUIDv4 operation id.
    pub operation_id: String,
    /// Operation kind.
    pub kind: BotLifecycleKind,
    /// Bot id.
    pub bot_id: String,
    /// Typed subject.
    pub subject: BotLifecycleSubject,
    /// Current checkpoint stage.
    pub stage: BotLifecycleStage,
    /// Admission timestamp.
    pub started_at: i64,
    /// Last checkpoint timestamp.
    pub updated_at: i64,
}

/// Completed lifecycle operation record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletedBotLifecycleOperation {
    /// Canonical UUIDv4 operation id.
    pub operation_id: String,
    /// Operation kind.
    pub kind: BotLifecycleKind,
    /// Bot id.
    pub bot_id: String,
    /// Typed subject.
    pub subject: BotLifecycleSubject,
    /// Terminal outcome.
    pub outcome: BotLifecycleOutcome,
    /// Stage at which it terminated.
    pub terminal_stage: BotLifecycleStage,
    /// Completion timestamp.
    pub completed_at: i64,
}

/// Full journal JSON document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotLifecycleJournalDocument {
    /// Schema version (2).
    pub version: u32,
    /// Pending operations.
    pub pending: Vec<BotLifecycleOperation>,
    /// Completed operations.
    pub completed: Vec<CompletedBotLifecycleOperation>,
}

/// Input to `begin`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotLifecycleBeginInput {
    /// Canonical UUIDv4 operation id.
    pub operation_id: String,
    /// Operation kind.
    pub kind: BotLifecycleKind,
    /// Bot id.
    pub bot_id: String,
    /// Typed subject.
    pub subject: BotLifecycleSubject,
}

/// Result of `begin` or `lookup`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotLifecycleLookup {
    /// Operation is currently pending.
    Pending(BotLifecycleOperation),
    /// Operation already completed.
    Completed(CompletedBotLifecycleOperation),
}

/// Errors from the lifecycle journal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BotLifecycleJournalError {
    /// Corrupt, invalid, or missing journal state.
    #[error("{0}")]
    State(String),
    /// Conflict (reused operation id, stale stage, invalid outcome transition).
    #[error("{0}")]
    Conflict(String),
    /// Underlying IO/storage error.
    #[error("{0}")]
    Storage(String),
}

impl From<String> for BotLifecycleJournalError {
    fn from(message: String) -> Self {
        Self::Storage(message)
    }
}

/// Storage port for [`BotLifecycleJournalCore`].
pub trait BotLifecycleJournalStorage: Send + Sync {
    /// Read raw JSON value (or `None` if absent).
    fn read(&self) -> Result<Option<Value>, BotLifecycleJournalError>;
    /// Persist the journal document atomically.
    fn write(&self, document: &BotLifecycleJournalDocument) -> Result<(), BotLifecycleJournalError>;
}

fn has_exact_keys(obj: &serde_json::Map<String, Value>, expected: &[&str]) -> bool {
    obj.len() == expected.len() && expected.iter().all(|k| obj.contains_key(*k))
}

fn is_chat_id(value: &str) -> bool {
    is_path_safe_bot_managed_identifier(value) && value.len() <= BOT_MANAGED_IDENTIFIER_CHARS
}

fn is_expected_revision(value: &str) -> bool {
    if value.is_empty() || value.len() > 256 {
        return false;
    }
    let norm = ComposingNormalizer::new_nfkc();
    if norm.normalize(value) != value {
        return false;
    }
    value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-'))
}

fn parse_kind(value: &Value) -> Result<BotLifecycleKind, BotLifecycleJournalError> {
    match value.as_str() {
        Some("create_bot") => Ok(BotLifecycleKind::CreateBot),
        Some("create_chat") => Ok(BotLifecycleKind::CreateChat),
        Some("copy_chat") => Ok(BotLifecycleKind::CopyChat),
        Some("delete_chat") => Ok(BotLifecycleKind::DeleteChat),
        Some("update_model") => Ok(BotLifecycleKind::UpdateModel),
        Some("delete_bot") => Ok(BotLifecycleKind::DeleteBot),
        Some("archive_bot") => Ok(BotLifecycleKind::ArchiveBot),
        Some("restore_bot") => Ok(BotLifecycleKind::RestoreBot),
        _ => Err(BotLifecycleJournalError::State("Bot lifecycle journal contains an unknown operation.".to_owned())),
    }
}

fn parse_stage(value: &Value) -> Option<BotLifecycleStage> {
    serde_json::from_value::<BotLifecycleStage>(value.clone()).ok()
}

fn parse_subject(kind: BotLifecycleKind, value: &Value) -> Result<BotLifecycleSubject, BotLifecycleJournalError> {
    let Some(obj) = value.as_object() else {
        return Err(BotLifecycleJournalError::State("Bot lifecycle journal subject is corrupt.".to_owned()));
    };
    match kind {
        BotLifecycleKind::CreateBot => {
            if !has_exact_keys(obj, &["workspaceId", "workspaceCreatedAt"]) {
                return Err(BotLifecycleJournalError::State("Bot create lifecycle subject is corrupt.".to_owned()));
            }
            let Some(ws) = obj.get("workspaceId").and_then(Value::as_str).filter(|s| is_bot_managed_workspace_id(s))
            else {
                return Err(BotLifecycleJournalError::State("Bot create lifecycle subject is corrupt.".to_owned()));
            };
            let Some(ts) = obj.get("workspaceCreatedAt").and_then(Value::as_i64).filter(|&v| v >= 0) else {
                return Err(BotLifecycleJournalError::State("Bot create lifecycle subject is corrupt.".to_owned()));
            };
            Ok(BotLifecycleSubject::CreateBot { workspace_id: ws.to_owned(), workspace_created_at: ts })
        }
        BotLifecycleKind::CopyChat => {
            if !has_exact_keys(obj, &["sourceChatId", "targetChatId"]) {
                return Err(BotLifecycleJournalError::State("Bot copy lifecycle subject is corrupt.".to_owned()));
            }
            let Some(src) = obj.get("sourceChatId").and_then(Value::as_str).filter(|s| is_chat_id(s)) else {
                return Err(BotLifecycleJournalError::State("Bot copy lifecycle subject is corrupt.".to_owned()));
            };
            let Some(dst) = obj.get("targetChatId").and_then(Value::as_str).filter(|s| is_chat_id(s)) else {
                return Err(BotLifecycleJournalError::State("Bot copy lifecycle subject is corrupt.".to_owned()));
            };
            if src == dst {
                return Err(BotLifecycleJournalError::State("Bot copy lifecycle subject is corrupt.".to_owned()));
            }
            Ok(BotLifecycleSubject::CopyChat { source_chat_id: src.to_owned(), target_chat_id: dst.to_owned() })
        }
        BotLifecycleKind::CreateChat => {
            if !has_exact_keys(obj, &["chatId", "workspaceId"]) {
                return Err(BotLifecycleJournalError::State(
                    "Bot chat-create lifecycle subject is corrupt.".to_owned(),
                ));
            }
            let Some(chat) = obj.get("chatId").and_then(Value::as_str).filter(|s| is_chat_id(s)) else {
                return Err(BotLifecycleJournalError::State(
                    "Bot chat-create lifecycle subject is corrupt.".to_owned(),
                ));
            };
            let Some(ws) = obj.get("workspaceId").and_then(Value::as_str).filter(|s| is_bot_managed_workspace_id(s))
            else {
                return Err(BotLifecycleJournalError::State(
                    "Bot chat-create lifecycle subject is corrupt.".to_owned(),
                ));
            };
            Ok(BotLifecycleSubject::CreateChat { chat_id: chat.to_owned(), workspace_id: ws.to_owned() })
        }
        BotLifecycleKind::DeleteChat => {
            if !has_exact_keys(obj, &["chatId"]) {
                return Err(BotLifecycleJournalError::State("Bot delete lifecycle subject is corrupt.".to_owned()));
            }
            let Some(chat) = obj.get("chatId").and_then(Value::as_str).filter(|s| is_chat_id(s)) else {
                return Err(BotLifecycleJournalError::State("Bot delete lifecycle subject is corrupt.".to_owned()));
            };
            Ok(BotLifecycleSubject::DeleteChat { chat_id: chat.to_owned() })
        }
        BotLifecycleKind::UpdateModel => {
            if !has_exact_keys(obj, &["chatId", "expectedRevision"]) {
                return Err(BotLifecycleJournalError::State(
                    "Bot model-update lifecycle subject is corrupt.".to_owned(),
                ));
            }
            let Some(chat) = obj.get("chatId").and_then(Value::as_str).filter(|s| is_chat_id(s)) else {
                return Err(BotLifecycleJournalError::State(
                    "Bot model-update lifecycle subject is corrupt.".to_owned(),
                ));
            };
            let Some(rev) = obj.get("expectedRevision").and_then(Value::as_str).filter(|s| is_expected_revision(s))
            else {
                return Err(BotLifecycleJournalError::State(
                    "Bot model-update lifecycle subject is corrupt.".to_owned(),
                ));
            };
            Ok(BotLifecycleSubject::UpdateModel { chat_id: chat.to_owned(), expected_revision: rev.to_owned() })
        }
        BotLifecycleKind::DeleteBot => {
            if !obj.is_empty() {
                return Err(BotLifecycleJournalError::State("Bot delete lifecycle subject is corrupt.".to_owned()));
            }
            Ok(BotLifecycleSubject::Empty {})
        }
        BotLifecycleKind::ArchiveBot | BotLifecycleKind::RestoreBot => {
            if !has_exact_keys(obj, &["expectedRevision"]) {
                return Err(BotLifecycleJournalError::State("Bot lifecycle subject is corrupt.".to_owned()));
            }
            let Some(rev) = obj.get("expectedRevision").and_then(Value::as_str).filter(|s| is_expected_revision(s))
            else {
                return Err(BotLifecycleJournalError::State("Bot lifecycle subject is corrupt.".to_owned()));
            };
            Ok(BotLifecycleSubject::RevisionOnly { expected_revision: rev.to_owned() })
        }
    }
}

fn validate_begin_input(input: &BotLifecycleBeginInput) -> Result<(), BotLifecycleJournalError> {
    if matches!(input.kind, BotLifecycleKind::ArchiveBot | BotLifecycleKind::RestoreBot) {
        return Err(BotLifecycleJournalError::State("Bots can no longer be archived or restored.".to_owned()));
    }
    if !is_bot_managed_workspace_id(&input.operation_id) || !is_path_safe_bot_managed_identifier(&input.bot_id) {
        return Err(BotLifecycleJournalError::State("Bot lifecycle journal identifiers are corrupt.".to_owned()));
    }
    let subject_val = serde_json::to_value(&input.subject)
        .map_err(|_| BotLifecycleJournalError::State("Bot lifecycle journal subject is corrupt.".to_owned()))?;
    let _ = parse_subject(input.kind, &subject_val)?;
    Ok(())
}

/// Strictly parse and validate a `BotLifecycleJournalDocument` from JSON.
pub fn parse_bot_lifecycle_journal_document(
    value: &Value,
) -> Result<BotLifecycleJournalDocument, BotLifecycleJournalError> {
    let Some(obj) = value.as_object() else {
        return Err(BotLifecycleJournalError::State("Bot lifecycle journal is corrupt.".to_owned()));
    };
    if !has_exact_keys(obj, &["version", "pending", "completed"]) {
        return Err(BotLifecycleJournalError::State("Bot lifecycle journal is corrupt.".to_owned()));
    }
    if obj.get("version").and_then(Value::as_u64) != Some(u64::from(BOT_LIFECYCLE_JOURNAL_VERSION)) {
        return Err(BotLifecycleJournalError::State("Bot lifecycle journal version is unsupported.".to_owned()));
    }
    let Some(pending_arr) = obj.get("pending").and_then(Value::as_array) else {
        return Err(BotLifecycleJournalError::State("Bot lifecycle journal is corrupt.".to_owned()));
    };
    let Some(completed_arr) = obj.get("completed").and_then(Value::as_array) else {
        return Err(BotLifecycleJournalError::State("Bot lifecycle journal is corrupt.".to_owned()));
    };
    if pending_arr.len() > BOT_LIFECYCLE_JOURNAL_LIMIT || completed_arr.len() > BOT_LIFECYCLE_JOURNAL_LIMIT {
        return Err(BotLifecycleJournalError::State("Bot lifecycle journal is corrupt.".to_owned()));
    }

    let mut pending = Vec::with_capacity(pending_arr.len());
    for item in pending_arr {
        let Some(pobj) = item.as_object() else {
            return Err(BotLifecycleJournalError::State("Bot lifecycle journal entry is corrupt.".to_owned()));
        };
        if !has_exact_keys(pobj, &["operationId", "kind", "botId", "subject", "stage", "startedAt", "updatedAt"]) {
            return Err(BotLifecycleJournalError::State("Bot lifecycle journal entry is corrupt.".to_owned()));
        }
        let kind_val = pobj
            .get("kind")
            .ok_or_else(|| BotLifecycleJournalError::State("Bot lifecycle journal entry is corrupt.".to_owned()))?;
        let kind = parse_kind(kind_val)?;
        let Some(op_id) = pobj.get("operationId").and_then(Value::as_str).filter(|s| is_bot_managed_workspace_id(s))
        else {
            return Err(BotLifecycleJournalError::State("Bot lifecycle journal identifiers are corrupt.".to_owned()));
        };
        let Some(bot_id) = pobj.get("botId").and_then(Value::as_str).filter(|s| is_path_safe_bot_managed_identifier(s))
        else {
            return Err(BotLifecycleJournalError::State("Bot lifecycle journal identifiers are corrupt.".to_owned()));
        };
        let subject_val = pobj
            .get("subject")
            .ok_or_else(|| BotLifecycleJournalError::State("Bot lifecycle journal entry is corrupt.".to_owned()))?;
        let subject = parse_subject(kind, subject_val)?;
        let stage_val = pobj.get("stage").ok_or_else(|| {
            BotLifecycleJournalError::State("Bot lifecycle journal checkpoint is corrupt.".to_owned())
        })?;
        let Some(stage) = parse_stage(stage_val).filter(|s| kind.stages().contains(s)) else {
            return Err(BotLifecycleJournalError::State("Bot lifecycle journal checkpoint is corrupt.".to_owned()));
        };
        let Some(started_at) = pobj.get("startedAt").and_then(Value::as_i64).filter(|&v| v >= 0) else {
            return Err(BotLifecycleJournalError::State("Bot lifecycle journal checkpoint is corrupt.".to_owned()));
        };
        let Some(updated_at) = pobj.get("updatedAt").and_then(Value::as_i64).filter(|&v| v >= started_at) else {
            return Err(BotLifecycleJournalError::State("Bot lifecycle journal checkpoint is corrupt.".to_owned()));
        };
        pending.push(BotLifecycleOperation {
            operation_id: op_id.to_owned(),
            kind,
            bot_id: bot_id.to_owned(),
            subject,
            stage,
            started_at,
            updated_at,
        });
    }

    let mut completed = Vec::with_capacity(completed_arr.len());
    for item in completed_arr {
        let Some(cobj) = item.as_object() else {
            return Err(BotLifecycleJournalError::State("Completed Bot lifecycle entry is corrupt.".to_owned()));
        };
        if !has_exact_keys(
            cobj,
            &["operationId", "kind", "botId", "subject", "outcome", "terminalStage", "completedAt"],
        ) {
            return Err(BotLifecycleJournalError::State("Completed Bot lifecycle entry is corrupt.".to_owned()));
        }
        let kind_val = cobj
            .get("kind")
            .ok_or_else(|| BotLifecycleJournalError::State("Completed Bot lifecycle entry is corrupt.".to_owned()))?;
        let kind = parse_kind(kind_val)?;
        let Some(op_id) = cobj.get("operationId").and_then(Value::as_str).filter(|s| is_bot_managed_workspace_id(s))
        else {
            return Err(BotLifecycleJournalError::State("Bot lifecycle journal identifiers are corrupt.".to_owned()));
        };
        let Some(bot_id) = cobj.get("botId").and_then(Value::as_str).filter(|s| is_path_safe_bot_managed_identifier(s))
        else {
            return Err(BotLifecycleJournalError::State("Bot lifecycle journal identifiers are corrupt.".to_owned()));
        };
        let subject_val = cobj
            .get("subject")
            .ok_or_else(|| BotLifecycleJournalError::State("Completed Bot lifecycle entry is corrupt.".to_owned()))?;
        let subject = parse_subject(kind, subject_val)?;
        let outcome = match cobj.get("outcome").and_then(Value::as_str) {
            Some("committed") => BotLifecycleOutcome::Committed,
            Some("rolled_back") => BotLifecycleOutcome::RolledBack,
            _ => {
                return Err(BotLifecycleJournalError::State(
                    "Completed Bot lifecycle timestamp is corrupt.".to_owned(),
                ));
            }
        };
        let terminal_stage_val = cobj.get("terminalStage").ok_or_else(|| {
            BotLifecycleJournalError::State("Completed Bot lifecycle timestamp is corrupt.".to_owned())
        })?;
        let Some(terminal_stage) = parse_stage(terminal_stage_val).filter(|s| kind.stages().contains(s)) else {
            return Err(BotLifecycleJournalError::State("Completed Bot lifecycle timestamp is corrupt.".to_owned()));
        };
        let Some(completed_at) = cobj.get("completedAt").and_then(Value::as_i64).filter(|&v| v >= 0) else {
            return Err(BotLifecycleJournalError::State("Completed Bot lifecycle timestamp is corrupt.".to_owned()));
        };
        let final_stage = kind.final_stage();
        if (outcome == BotLifecycleOutcome::Committed && terminal_stage != final_stage)
            || (outcome == BotLifecycleOutcome::RolledBack && terminal_stage == final_stage)
        {
            return Err(BotLifecycleJournalError::State("Completed Bot lifecycle outcome is corrupt.".to_owned()));
        }
        completed.push(CompletedBotLifecycleOperation {
            operation_id: op_id.to_owned(),
            kind,
            bot_id: bot_id.to_owned(),
            subject,
            outcome,
            terminal_stage,
            completed_at,
        });
    }

    let mut seen = HashSet::new();
    for id in pending.iter().map(|p| p.operation_id.as_str()).chain(completed.iter().map(|c| c.operation_id.as_str())) {
        if !seen.insert(id) {
            return Err(BotLifecycleJournalError::State(
                "Bot lifecycle journal contains duplicate operations.".to_owned(),
            ));
        }
    }

    Ok(BotLifecycleJournalDocument { version: BOT_LIFECYCLE_JOURNAL_VERSION, pending, completed })
}

/// Core lifecycle journal state machine (`createBotLifecycleJournalCore`).
pub struct BotLifecycleJournalCore {
    storage: Box<dyn BotLifecycleJournalStorage>,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
    lock: Mutex<()>,
}

impl BotLifecycleJournalCore {
    /// Construct a new journal core.
    pub fn new(storage: Box<dyn BotLifecycleJournalStorage>, now: Option<Box<dyn Fn() -> i64 + Send + Sync>>) -> Self {
        Self { storage, now: now.unwrap_or_else(|| Box::new(|| SystemClock::new().now_ms())), lock: Mutex::new(()) }
    }

    fn load(&self) -> Result<BotLifecycleJournalDocument, BotLifecycleJournalError> {
        match self.storage.read()? {
            None => Ok(BotLifecycleJournalDocument {
                version: BOT_LIFECYCLE_JOURNAL_VERSION,
                pending: Vec::new(),
                completed: Vec::new(),
            }),
            Some(raw) => parse_bot_lifecycle_journal_document(&raw),
        }
    }

    fn timestamp(&self) -> Result<i64, BotLifecycleJournalError> {
        let value = (self.now)();
        if value < 0 {
            return Err(BotLifecycleJournalError::State("Bot lifecycle timestamp is invalid.".to_owned()));
        }
        Ok(value)
    }

    /// Admit a new operation or return its existing pending/completed state idempotently.
    pub fn begin(&self, input: BotLifecycleBeginInput) -> Result<BotLifecycleLookup, BotLifecycleJournalError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        validate_begin_input(&input)?;
        let mut doc = self.load()?;
        if let Some(pending) = doc.pending.iter().find(|p| p.operation_id == input.operation_id) {
            if pending.kind != input.kind || pending.bot_id != input.bot_id || pending.subject != input.subject {
                return Err(BotLifecycleJournalError::Conflict(
                    "Bot lifecycle operation identifier was reused for another mutation.".to_owned(),
                ));
            }
            return Ok(BotLifecycleLookup::Pending(pending.clone()));
        }
        if let Some(completed) = doc.completed.iter().find(|c| c.operation_id == input.operation_id) {
            if completed.kind != input.kind || completed.bot_id != input.bot_id || completed.subject != input.subject {
                return Err(BotLifecycleJournalError::Conflict(
                    "Completed Bot lifecycle operation identifier was reused.".to_owned(),
                ));
            }
            return Ok(BotLifecycleLookup::Completed(completed.clone()));
        }
        if doc.pending.len() >= BOT_LIFECYCLE_JOURNAL_LIMIT {
            return Err(BotLifecycleJournalError::State("Too many Bot lifecycle operations are pending.".to_owned()));
        }
        let started_at = self.timestamp()?;
        let op = BotLifecycleOperation {
            operation_id: input.operation_id,
            kind: input.kind,
            bot_id: input.bot_id,
            subject: input.subject,
            stage: BotLifecycleStage::Prepared,
            started_at,
            updated_at: started_at,
        };
        doc.pending.push(op.clone());
        self.storage.write(&doc)?;
        Ok(BotLifecycleLookup::Pending(op))
    }

    /// Advance an operation by exactly one durable stage boundary (idempotent if already at `next_stage`).
    pub fn checkpoint(
        &self,
        operation_id: &str,
        expected: BotLifecycleStage,
        next_stage: BotLifecycleStage,
    ) -> Result<BotLifecycleOperation, BotLifecycleJournalError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if !is_bot_managed_workspace_id(operation_id) {
            return Err(BotLifecycleJournalError::State("Bot lifecycle operation identifier is invalid.".to_owned()));
        }
        let mut doc = self.load()?;
        let Some(pos) = doc.pending.iter().position(|p| p.operation_id == operation_id) else {
            if doc.completed.iter().any(|c| c.operation_id == operation_id) {
                return Err(BotLifecycleJournalError::Conflict(
                    "Completed Bot lifecycle operations cannot be advanced.".to_owned(),
                ));
            }
            return Err(BotLifecycleJournalError::State("Bot lifecycle operation is missing.".to_owned()));
        };
        let stages = doc.pending[pos].kind.stages();
        let expected_idx = stages.iter().position(|&s| s == expected);
        if expected_idx.is_none_or(|idx| stages.get(idx + 1) != Some(&next_stage)) {
            return Err(BotLifecycleJournalError::State(
                "Bot lifecycle checkpoint would skip or reverse a durable boundary.".to_owned(),
            ));
        }
        if doc.pending[pos].stage == next_stage {
            return Ok(doc.pending[pos].clone());
        }
        if doc.pending[pos].stage != expected {
            return Err(BotLifecycleJournalError::Conflict(
                "Bot lifecycle operation changed before this checkpoint.".to_owned(),
            ));
        }
        let updated_at = self.timestamp()?;
        doc.pending[pos].stage = next_stage;
        doc.pending[pos].updated_at = updated_at;
        let out = doc.pending[pos].clone();
        self.storage.write(&doc)?;
        Ok(out)
    }

    /// Mark an operation committed at its final stage (idempotent).
    pub fn complete(
        &self,
        operation_id: &str,
        expected_final_stage: BotLifecycleStage,
    ) -> Result<(), BotLifecycleJournalError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if !is_bot_managed_workspace_id(operation_id) {
            return Err(BotLifecycleJournalError::State("Bot lifecycle operation identifier is invalid.".to_owned()));
        }
        let mut doc = self.load()?;
        if let Some(completed) = doc.completed.iter().find(|c| c.operation_id == operation_id) {
            if completed.outcome != BotLifecycleOutcome::Committed {
                return Err(BotLifecycleJournalError::Conflict(
                    "A rolled-back Bot lifecycle operation cannot be committed.".to_owned(),
                ));
            }
            let final_stage = completed.kind.final_stage();
            if expected_final_stage != final_stage || completed.terminal_stage != expected_final_stage {
                return Err(BotLifecycleJournalError::Conflict(
                    "Completed Bot lifecycle operation used a mismatched final checkpoint.".to_owned(),
                ));
            }
            return Ok(());
        }
        let Some(pos) = doc.pending.iter().position(|p| p.operation_id == operation_id) else {
            return Err(BotLifecycleJournalError::State("Bot lifecycle operation is missing.".to_owned()));
        };
        let final_stage = doc.pending[pos].kind.final_stage();
        if doc.pending[pos].stage != expected_final_stage || expected_final_stage != final_stage {
            return Err(BotLifecycleJournalError::Conflict(
                "Bot lifecycle operation has not reached its final durable checkpoint.".to_owned(),
            ));
        }
        let op = doc.pending.remove(pos);
        doc.completed.push(CompletedBotLifecycleOperation {
            operation_id: op.operation_id,
            kind: op.kind,
            bot_id: op.bot_id,
            subject: op.subject,
            outcome: BotLifecycleOutcome::Committed,
            terminal_stage: op.stage,
            completed_at: self.timestamp()?,
        });
        doc.completed.sort_by_key(|c| c.completed_at);
        if doc.completed.len() > BOT_LIFECYCLE_JOURNAL_LIMIT {
            let drain = doc.completed.len() - BOT_LIFECYCLE_JOURNAL_LIMIT;
            doc.completed.drain(0..drain);
        }
        self.storage.write(&doc)
    }

    /// Mark an operation rolled back at a pre-final stage (idempotent).
    pub fn rollback(
        &self,
        operation_id: &str,
        expected_current_stage: BotLifecycleStage,
    ) -> Result<(), BotLifecycleJournalError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if !is_bot_managed_workspace_id(operation_id) {
            return Err(BotLifecycleJournalError::State("Bot lifecycle operation identifier is invalid.".to_owned()));
        }
        let mut doc = self.load()?;
        if let Some(completed) = doc.completed.iter().find(|c| c.operation_id == operation_id) {
            if completed.outcome != BotLifecycleOutcome::RolledBack
                || completed.terminal_stage != expected_current_stage
            {
                return Err(BotLifecycleJournalError::Conflict(
                    "Bot lifecycle operation already ended with another outcome.".to_owned(),
                ));
            }
            return Ok(());
        }
        let Some(pos) = doc.pending.iter().position(|p| p.operation_id == operation_id) else {
            return Err(BotLifecycleJournalError::State("Bot lifecycle operation is missing.".to_owned()));
        };
        let stages = doc.pending[pos].kind.stages();
        let final_stage = doc.pending[pos].kind.final_stage();
        if !stages.contains(&expected_current_stage) || doc.pending[pos].stage != expected_current_stage {
            return Err(BotLifecycleJournalError::Conflict(
                "Bot lifecycle operation changed before rollback.".to_owned(),
            ));
        }
        if doc.pending[pos].stage == final_stage {
            return Err(BotLifecycleJournalError::Conflict(
                "A visible Bot lifecycle commit cannot be rolled back.".to_owned(),
            ));
        }
        let op = doc.pending.remove(pos);
        doc.completed.push(CompletedBotLifecycleOperation {
            operation_id: op.operation_id,
            kind: op.kind,
            bot_id: op.bot_id,
            subject: op.subject,
            outcome: BotLifecycleOutcome::RolledBack,
            terminal_stage: op.stage,
            completed_at: self.timestamp()?,
        });
        doc.completed.sort_by_key(|c| c.completed_at);
        if doc.completed.len() > BOT_LIFECYCLE_JOURNAL_LIMIT {
            let drain = doc.completed.len() - BOT_LIFECYCLE_JOURNAL_LIMIT;
            doc.completed.drain(0..drain);
        }
        self.storage.write(&doc)
    }

    /// Look up an operation by id.
    pub fn lookup(&self, operation_id: &str) -> Result<Option<BotLifecycleLookup>, BotLifecycleJournalError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if !is_bot_managed_workspace_id(operation_id) {
            return Err(BotLifecycleJournalError::State("Bot lifecycle operation identifier is invalid.".to_owned()));
        }
        let doc = self.load()?;
        if let Some(p) = doc.pending.into_iter().find(|p| p.operation_id == operation_id) {
            return Ok(Some(BotLifecycleLookup::Pending(p)));
        }
        if let Some(c) = doc.completed.into_iter().find(|c| c.operation_id == operation_id) {
            return Ok(Some(BotLifecycleLookup::Completed(c)));
        }
        Ok(None)
    }

    /// List all pending operations sorted by admission timestamp.
    pub fn list_pending(&self) -> Result<Vec<BotLifecycleOperation>, BotLifecycleJournalError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut pending = self.load()?.pending;
        pending.sort_by_key(|p| p.started_at);
        Ok(pending)
    }
}

/// Replay pending operations in durable admission order.
pub fn reconcile_pending_bot_lifecycles<FError>(
    journal: &BotLifecycleJournalCore,
    handlers: &HashMap<BotLifecycleKind, Box<dyn Fn(&BotLifecycleOperation) -> Result<(), String>>>,
    mut on_error: FError,
) -> Result<(), BotLifecycleJournalError>
where
    FError: FnMut(&BotLifecycleOperation, String),
{
    for op in journal.list_pending()? {
        match handlers.get(&op.kind) {
            Some(handler) => {
                if let Err(err) = handler(&op) {
                    on_error(&op, err);
                }
            }
            None => {
                on_error(&op, format!("No reconciliation handler is registered for {}.", op.kind.as_str()));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// File-backed storage (`main/services/bot-lifecycle-journal.ts`)
// ---------------------------------------------------------------------------

/// Options for [`create_bot_lifecycle_journal`].
pub struct FileBotLifecycleJournalOptions {
    /// Root directory provider.
    pub root: Box<dyn Fn() -> PathBuf + Send + Sync>,
    /// Clock returning Unix ms.
    pub now: Option<Box<dyn Fn() -> i64 + Send + Sync>>,
    /// Durability warning callback (e.g. unsupported dir fsync).
    pub on_durability_warning: Option<Box<dyn Fn(&str) + Send + Sync>>,
    /// Optional custom directory sync function.
    pub sync_directory: Option<Box<dyn Fn(&Path) -> Result<(), String> + Send + Sync>>,
}

struct FileBotLifecycleJournalStorage {
    root: Box<dyn Fn() -> PathBuf + Send + Sync>,
    on_durability_warning: Option<DurabilityWarning>,
    sync_directory: Option<SyncDirectory>,
    canonical: Mutex<Option<PathBuf>>,
}

impl FileBotLifecycleJournalStorage {
    fn establish_root(&self) -> Result<PathBuf, String> {
        let requested = assert_safe_root(&(self.root)(), "Bot lifecycle journal")?;
        match fs::DirBuilder::new().recursive(true).mode(PRIVATE_DIRECTORY_MODE).create(&requested) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(text(error)),
            _ => {}
        }
        let info = fs::symlink_metadata(&requested).map_err(text)?;
        if !info.file_type().is_dir() {
            return Err("Bot lifecycle journal root is not an owned directory.".to_owned());
        }
        assert_owned_by_current_user(&info, "Bot lifecycle journal root")?;
        set_mode(&requested, PRIVATE_DIRECTORY_MODE)?;
        fs::canonicalize(&requested).map_err(text)
    }

    /// The canonical root, re-proven on every operation so a replacement cannot redirect it.
    fn proven_root(&self) -> Result<PathBuf, String> {
        let root = {
            let mut canonical = self.canonical.lock().unwrap_or_else(|error| error.into_inner());
            match canonical.as_ref() {
                Some(root) => root.clone(),
                None => canonical.insert(self.establish_root()?).clone(),
            }
        };
        let info = fs::symlink_metadata(&root).map_err(text)?;
        if !info.file_type().is_dir() || fs::canonicalize(&root).map_err(text)? != root {
            return Err("Bot lifecycle journal root changed or became unsafe.".to_owned());
        }
        assert_owned_by_current_user(&info, "Bot lifecycle journal root")?;
        repair_mode(&root, &info, PRIVATE_DIRECTORY_MODE)?;
        Ok(root)
    }
}

impl BotLifecycleJournalStorage for FileBotLifecycleJournalStorage {
    fn read(&self) -> Result<Option<Value>, BotLifecycleJournalError> {
        let journal = self.proven_root()?.join(BOT_LIFECYCLE_JOURNAL_FILENAME);
        let Some(info) = lstat_optional(&journal)? else { return Ok(None) };
        if !is_private_regular_file(&info) {
            return Err("Bot lifecycle journal is not a private regular file.".to_owned().into());
        }
        assert_owned_by_current_user(&info, "Bot lifecycle journal")?;
        repair_mode(&journal, &info, PRIVATE_FILE_MODE)?;
        Ok(Some(read_json(&journal, JOURNAL_MAX_BYTES)?))
    }

    fn write(&self, document: &BotLifecycleJournalDocument) -> Result<(), BotLifecycleJournalError> {
        let root = self.proven_root()?;
        replace_json(&root, BOT_LIFECYCLE_JOURNAL_FILENAME, document)?;
        sync_directories(&[&root], self.sync_directory.as_ref(), self.on_durability_warning.as_ref());
        Ok(())
    }
}

/// Create a file-backed [`BotLifecycleJournalCore`] (`createBotLifecycleJournal`).
pub fn create_bot_lifecycle_journal(options: FileBotLifecycleJournalOptions) -> BotLifecycleJournalCore {
    let storage = FileBotLifecycleJournalStorage {
        root: options.root,
        on_durability_warning: options.on_durability_warning,
        sync_directory: options.sync_directory,
        canonical: Mutex::new(None),
    };
    BotLifecycleJournalCore::new(Box::new(storage), options.now)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rust-only: the commit point is the last stage of every kind.
    #[test]
    fn the_final_stage_is_the_last_stage() {
        use BotLifecycleKind::*;
        for kind in [CreateBot, CreateChat, CopyChat, DeleteChat, UpdateModel, DeleteBot, ArchiveBot, RestoreBot] {
            assert_eq!(kind.stages().last(), Some(&kind.final_stage()), "{}", kind.as_str());
        }
    }

    /// Rust-only: the journal is one compact JSON line on the real clock, and a second link to it
    /// is refused.
    #[test]
    fn the_journal_file_is_compact_and_single_linked() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("bot-private");
        let from = root.clone();
        let journal = create_bot_lifecycle_journal(FileBotLifecycleJournalOptions {
            root: Box::new(move || from.clone()),
            now: None,
            on_durability_warning: None,
            sync_directory: None,
        });
        journal
            .begin(BotLifecycleBeginInput {
                operation_id: "10000000-0000-4000-8000-000000000001".to_owned(),
                kind: BotLifecycleKind::DeleteBot,
                bot_id: "bot-1".to_owned(),
                subject: BotLifecycleSubject::Empty {},
            })
            .unwrap();
        let pending = journal.list_pending().unwrap();
        assert!(pending[0].started_at > 1_600_000_000_000);
        let file = root.join(BOT_LIFECYCLE_JOURNAL_FILENAME);
        let raw = fs::read_to_string(&file).unwrap();
        assert!(raw.starts_with(r#"{"version":2,"pending":[{"operationId":"#) && raw.ends_with("\"completed\":[]}\n"));
        fs::hard_link(&file, dir.path().join("second")).unwrap();
        assert_eq!(
            journal.list_pending().unwrap_err().to_string(),
            "Bot lifecycle journal is not a private regular file."
        );
    }
}
