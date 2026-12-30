//! Shared Open Work contract types (`renderer/shared/bot-open-work.ts`).

use serde::{Deserialize, Serialize};

use crate::open_work::stop::BotLinkedInput;

/// Open work item lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotOpenWorkState {
    /// Active open work.
    Open,
    /// Active waiting work with a required `waiting_reason`.
    Waiting,
    /// Terminal done.
    Done,
    /// Terminal dismissed.
    Dismissed,
}

impl BotOpenWorkState {
    /// Whether the state counts against the 64-item active capacity.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Open | Self::Waiting)
    }
}

/// Authoritative provenance source of an Open Work item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotOpenWorkSource {
    /// Person-initiated work.
    #[serde(rename_all = "camelCase")]
    Person {
        /// Optional host submission id.
        #[serde(skip_serializing_if = "Option::is_none")]
        submission_id: Option<String>,
        /// Optional host entry id.
        #[serde(skip_serializing_if = "Option::is_none")]
        entry_id: Option<String>,
    },
    /// Accepted routine-initiated work.
    #[serde(rename_all = "camelCase")]
    Routine {
        /// Host submission id.
        submission_id: String,
        /// Host entry id.
        entry_id: String,
        /// Routine id.
        routine_id: String,
        /// Routine run/request id.
        run_id: String,
    },
    /// Peer-Bot exchange work.
    #[serde(rename_all = "camelCase")]
    Peer {
        /// Exchange id.
        exchange_id: String,
        /// `"incoming"` or `"outgoing"`.
        role: String,
        /// Peer Bot id.
        peer_bot_id: String,
        /// Optional host submission id.
        #[serde(skip_serializing_if = "Option::is_none")]
        submission_id: Option<String>,
        /// Optional host entry id.
        #[serde(skip_serializing_if = "Option::is_none")]
        entry_id: Option<String>,
    },
}

impl BotOpenWorkSource {
    /// Linked submission id if present.
    pub fn submission_id(&self) -> Option<&str> {
        match self {
            Self::Person { submission_id, .. } | Self::Peer { submission_id, .. } => submission_id.as_deref(),
            Self::Routine { submission_id, .. } => Some(submission_id.as_str()),
        }
    }

    /// The accepted input behind this work, if there is one.
    pub fn linked_input(&self) -> Option<BotLinkedInput<'_>> {
        let request_id = match self {
            Self::Routine { run_id, .. } => Some(run_id.as_str()),
            Self::Person { .. } | Self::Peer { .. } => None,
        };
        self.submission_id().map(|submission_id| BotLinkedInput { submission_id, request_id })
    }

    /// Linked entry id if present.
    pub fn entry_id(&self) -> Option<&str> {
        match self {
            Self::Person { entry_id, .. } | Self::Peer { entry_id, .. } => entry_id.as_deref(),
            Self::Routine { entry_id, .. } => Some(entry_id.as_str()),
        }
    }
}

/// Host-verified link attached to an Open Work item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotOpenWorkLink {
    /// Original input entry link.
    #[serde(rename_all = "camelCase")]
    Source {
        /// Submission id.
        submission_id: String,
        /// Entry id.
        entry_id: String,
    },
    /// Terminal answer entry link.
    #[serde(rename_all = "camelCase")]
    Result {
        /// Submission id.
        submission_id: String,
        /// Entry id.
        entry_id: String,
    },
    /// Routine link.
    #[serde(rename_all = "camelCase")]
    Routine {
        /// Routine id.
        routine_id: String,
        /// Run id.
        run_id: String,
    },
    /// Issue link.
    #[serde(rename_all = "camelCase")]
    Issue {
        /// Issue id.
        issue_id: String,
    },
    /// Peer exchange link.
    #[serde(rename_all = "camelCase")]
    Peer {
        /// Exchange id.
        exchange_id: String,
        /// Peer Bot id.
        peer_bot_id: String,
    },
}

/// Execution state projected onto an Open Work item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotOpenWorkExecution {
    /// `"idle" | "queued" | "running" | "interrupted" | "stopping"`.
    pub state: String,
    /// Whether a single-source Stop is currently allowed.
    pub can_stop: bool,
    /// Optional reason why Stop is blocked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
}

/// Stop receipt attached to an Open Work item and mutation result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotOpenWorkStopReceipt {
    /// Mutation id of the Stop request.
    pub mutation_id: String,
    /// `"requested" | "stopped" | "already_finished" | "not_running" | "uncertain" | "blocked"`.
    pub state: String,
    /// Timestamp when Stop was requested.
    pub requested_at: i64,
    /// Timestamp when Stop settled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    /// Optional reason (`"mixed_inputs" | "host_unavailable" | "deadline" | "source_missing"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Completion receipt on a `done` item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotOpenWorkCompletion {
    /// `"person"` or `"bot"`.
    pub by: String,
    /// Timestamp when marked done.
    pub at: i64,
    /// Optional linked terminal answer entry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<BotOpenWorkSubmissionRef>,
}

/// `(submissionId, entryId)` pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotOpenWorkSubmissionRef {
    /// Submission id.
    pub submission_id: String,
    /// Entry id.
    pub entry_id: String,
}

/// Public Open Work item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotOpenWorkItem {
    /// Item id.
    pub id: String,
    /// Item revision.
    pub revision: String,
    /// Bounded title.
    pub title: String,
    /// Bounded note.
    pub note: String,
    /// Lifecycle state.
    pub state: BotOpenWorkState,
    /// Waiting reason (present iff `state == Waiting`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_reason: Option<String>,
    /// Creation time.
    pub created_at: i64,
    /// Update time.
    pub updated_at: i64,
    /// Provenance source.
    pub source: BotOpenWorkSource,
    /// Verified links.
    pub links: Vec<BotOpenWorkLink>,
    /// Completion receipt (present only when `state == Done`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion: Option<BotOpenWorkCompletion>,
    /// Live execution projection.
    pub execution: BotOpenWorkExecution,
    /// Most recent Stop receipt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_stop: Option<BotOpenWorkStopReceipt>,
}

/// Durable Undo option exposed in a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotOpenWorkUndoOption {
    /// Mutation id to pass as `undo_of`.
    pub mutation_id: String,
    /// Target item id.
    pub item_id: String,
    /// Required current item revision.
    pub expected_revision: String,
    /// Expiration timestamp (ms).
    pub expires_at: i64,
}

/// Public Open Work snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotOpenWorkSnapshot {
    /// Bot id.
    pub bot_id: String,
    /// Snapshot revision.
    pub revision: String,
    /// Items.
    pub items: Vec<BotOpenWorkItem>,
    /// Active undo options.
    pub undo: Vec<BotOpenWorkUndoOption>,
}

/// Evidence read for an Open Work item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotOpenWorkEvidence {
    /// Item id.
    pub item_id: String,
    /// `"source"` or `"result"`.
    pub kind: String,
    /// Submission id.
    pub submission_id: String,
    /// Entry id.
    pub entry_id: String,
    /// Item title.
    pub title: String,
    /// Bounded UTF-8 text.
    pub text: String,
    /// Whether `text` was truncated.
    pub truncated: bool,
    /// Optional creation timestamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
}

/// Edit patch fields.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotOpenWorkEditPatch {
    /// Updated title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Updated note.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Updated state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<BotOpenWorkState>,
    /// Updated waiting reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_reason: Option<String>,
}

/// Mutation command submitted to Open Work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum BotOpenWorkMutation {
    /// Add a new item.
    #[serde(rename_all = "camelCase")]
    Add {
        /// UUID mutation id.
        mutation_id: String,
        /// Expected snapshot revision.
        expected_revision: String,
        /// Item title.
        title: String,
        /// Optional note.
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// Edit an existing item.
    #[serde(rename_all = "camelCase")]
    Edit {
        /// UUID mutation id.
        mutation_id: String,
        /// Target item id.
        id: String,
        /// Expected item revision.
        expected_revision: String,
        /// Patch fields.
        patch: BotOpenWorkEditPatch,
    },
    /// Dismiss an item.
    #[serde(rename_all = "camelCase")]
    Dismiss {
        /// UUID mutation id.
        mutation_id: String,
        /// Target item id.
        id: String,
        /// Expected item revision.
        expected_revision: String,
    },
    /// Stop linked execution.
    #[serde(rename_all = "camelCase")]
    Stop {
        /// UUID mutation id.
        mutation_id: String,
        /// Target item id.
        id: String,
        /// Expected item revision.
        expected_revision: String,
    },
    /// Stop linked execution and dismiss on settlement.
    #[serde(rename_all = "camelCase")]
    StopAndDismiss {
        /// UUID mutation id.
        mutation_id: String,
        /// Target item id.
        id: String,
        /// Expected item revision.
        expected_revision: String,
    },
    /// Undo a prior undoable mutation.
    #[serde(rename_all = "camelCase")]
    Undo {
        /// UUID mutation id.
        mutation_id: String,
        /// Prior mutation id to undo.
        undo_of: String,
        /// Expected item revision.
        expected_revision: String,
    },
}

impl BotOpenWorkMutation {
    /// Mutation id of any command variant.
    pub fn mutation_id(&self) -> &str {
        match self {
            Self::Add { mutation_id, .. }
            | Self::Edit { mutation_id, .. }
            | Self::Dismiss { mutation_id, .. }
            | Self::Stop { mutation_id, .. }
            | Self::StopAndDismiss { mutation_id, .. }
            | Self::Undo { mutation_id, .. } => mutation_id,
        }
    }
}

/// Error code returned by Open Work mutations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotOpenWorkErrorCode {
    /// Invalid input.
    Invalid,
    /// Target item not found.
    NotFound,
    /// Stale revision.
    Stale,
    /// 64 active/reserved capacity reached.
    ActiveFull,
    /// 128 terminal history full while Undo/Stop pending.
    HistoryFull,
    /// 512 retry receipts full.
    ReceiptsFull,
    /// Mutation id reused with different payload.
    MutationConflict,
    /// Undo conflict (item changed since target mutation).
    UndoConflict,
    /// Undo window expired or not undoable.
    UndoExpired,
    /// Mixed inputs cannot be stopped individually.
    MixedInputs,
    /// Store or host temporarily unavailable.
    Unavailable,
    /// Bot was deleted.
    Deleted,
}

/// Result of an Open Work mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BotOpenWorkResult {
    /// Successful mutation.
    #[serde(rename_all = "camelCase")]
    Ok {
        /// Always `true`.
        ok: bool,
        /// Mutation id.
        mutation_id: String,
        /// Whether this was an idempotent replay.
        replayed: bool,
        /// Affected item id.
        #[serde(skip_serializing_if = "Option::is_none")]
        item_id: Option<String>,
        /// Updated snapshot.
        snapshot: BotOpenWorkSnapshot,
        /// Undo option for this mutation if undoable.
        #[serde(skip_serializing_if = "Option::is_none")]
        undo: Option<BotOpenWorkUndoOption>,
        /// Stop receipt if this was a Stop mutation.
        #[serde(skip_serializing_if = "Option::is_none")]
        stop: Option<BotOpenWorkStopReceipt>,
    },
    /// Structured refusal.
    #[serde(rename_all = "camelCase")]
    Err {
        /// Always `false`.
        ok: bool,
        /// Error code.
        code: BotOpenWorkErrorCode,
        /// Human-readable error message.
        error: String,
        /// Optional current snapshot.
        #[serde(skip_serializing_if = "Option::is_none")]
        snapshot: Option<BotOpenWorkSnapshot>,
    },
}

impl BotOpenWorkResult {
    /// Whether the result succeeded.
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok { .. })
    }

    /// Error code if refused.
    pub fn error_code(&self) -> Option<BotOpenWorkErrorCode> {
        match self {
            Self::Err { code, .. } => Some(*code),
            Self::Ok { .. } => None,
        }
    }
}
