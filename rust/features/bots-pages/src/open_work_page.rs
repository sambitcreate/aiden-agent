//! Bot Open Work page & durable pending journal (`renderer/main/bots/bot-open-work-page.tsx`).

mod view;

use std::collections::BTreeMap;

use rune::TextEdit;
use serde::{Deserialize, Serialize};

pub use view::{BotOpenWorkHandlers, BotOpenWorkProps, bot_open_work_content, bot_open_work_evidence_dialog};

/// UTF-8 and scalar bounds for open-work title and notes (`bot-open-work-page.test.tsx:288-298`).
pub const OPEN_WORK_TITLE_MAX_CHARS: usize = 160;
pub const OPEN_WORK_TITLE_MAX_BYTES: usize = 640;
pub const OPEN_WORK_NOTE_MAX_CHARS: usize = 1_000;
pub const OPEN_WORK_NOTE_MAX_BYTES: usize = 2_048;

/// Clamps text to both scalar count and UTF-8 byte bounds without cutting a Unicode scalar value.
pub fn clamp_utf8_and_chars(input: &str, max_chars: usize, max_bytes: usize) -> String {
    let mut out = String::new();
    for (chars, ch) in input.chars().enumerate() {
        if chars >= max_chars || out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

/// Execution state for an open-work item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenWorkExecution {
    /// `"idle" | "queued" | "running" | "interrupted" | "stopping"`
    pub state: String,
    pub can_stop: bool,
    /// `"mixed_inputs"`: the run holds other work too, so it can't be stopped from here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
}

/// Last stop acknowledgement on an open-work item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenWorkStop {
    pub mutation_id: String,
    /// `"requested" | "uncertain" | "stopped" | "blocked"`
    pub state: String,
    pub requested_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
}

/// What an open-work item points at: its request, its reply, or a Bot exchange.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OpenWorkLink {
    /// `"source" | "result" | "routine" | "issue" | "peer"`
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submission_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exchange_id: Option<String>,
}

/// Where an open-work item came from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OpenWorkSource {
    /// `"person" | "routine" | "peer"`
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submission_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exchange_id: Option<String>,
    /// `"incoming" | "outgoing"`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

/// Completion metadata on a done item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenWorkCompletion {
    pub by: String,
    pub at: i64,
    /// The reply that shows it, if there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
}

/// One open-work item (`BotOpenWorkItem`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotOpenWorkItem {
    pub id: String,
    pub revision: String,
    pub title: String,
    pub note: String,
    /// `"open" | "waiting" | "done" | "dismissed"`
    pub state: String,
    #[serde(default)]
    pub source: OpenWorkSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<OpenWorkCompletion>,
    pub created_at: i64,
    pub updated_at: i64,
    pub links: Vec<OpenWorkLink>,
    pub execution: OpenWorkExecution,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_stop: Option<OpenWorkStop>,
}

impl BotOpenWorkItem {
    /// Returns `true` if another device has a Stop pending acknowledgement on this item.
    pub fn has_pending_stop(&self) -> bool {
        self.execution.state == "stopping"
            || self.last_stop.as_ref().is_some_and(|s| s.state == "requested" || s.state == "uncertain")
    }
}

/// Durable undo handle (`BotOpenWorkSnapshot["undo"][i]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenWorkUndoHandle {
    pub mutation_id: String,
    pub item_id: String,
    pub expected_revision: String,
    pub expires_at: i64,
}

/// Open-work snapshot (`BotOpenWorkSnapshot`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotOpenWorkSnapshot {
    pub bot_id: String,
    pub revision: String,
    pub items: Vec<BotOpenWorkItem>,
    pub undo: Vec<OpenWorkUndoHandle>,
}

/// Open-work mutation (`BotOpenWorkMutation`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum BotOpenWorkMutation {
    Add {
        #[serde(rename = "mutationId")]
        mutation_id: String,
        #[serde(rename = "expectedRevision")]
        expected_revision: String,
        title: String,
        note: String,
    },
    Edit {
        #[serde(rename = "mutationId")]
        mutation_id: String,
        id: String,
        #[serde(rename = "expectedRevision")]
        expected_revision: String,
        title: String,
        note: String,
        state: String,
        #[serde(rename = "waitingReason", default, skip_serializing_if = "Option::is_none")]
        waiting_reason: Option<String>,
    },
    Dismiss {
        #[serde(rename = "mutationId")]
        mutation_id: String,
        id: String,
        #[serde(rename = "expectedRevision")]
        expected_revision: String,
    },
    Stop {
        #[serde(rename = "mutationId")]
        mutation_id: String,
        id: String,
        #[serde(rename = "expectedRevision")]
        expected_revision: String,
    },
    StopAndDismiss {
        #[serde(rename = "mutationId")]
        mutation_id: String,
        id: String,
        #[serde(rename = "expectedRevision")]
        expected_revision: String,
    },
    Undo {
        #[serde(rename = "mutationId")]
        mutation_id: String,
        #[serde(rename = "undoOf")]
        undo_of: String,
        #[serde(rename = "expectedRevision")]
        expected_revision: String,
    },
}

impl BotOpenWorkMutation {
    /// The change as the handler reads it: an edit's new values sit in `patch`.
    pub fn request(&self) -> serde_json::Value {
        let mut request = serde_json::json!(self);
        if matches!(self, Self::Edit { .. })
            && let Some(fields) = request.as_object_mut()
        {
            let patch: serde_json::Map<String, serde_json::Value> = ["title", "note", "state", "waitingReason"]
                .into_iter()
                .filter_map(|key| fields.remove(key).map(|value| (key.to_owned(), value)))
                .collect();
            fields.insert("patch".to_owned(), patch.into());
        }
        request
    }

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

/// Pending durable open-work entry (`open-work-journal.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingOpenWorkEntry {
    pub bot_id: String,
    pub mutation: BotOpenWorkMutation,
    pub attempts: u32,
    pub created_at: i64,
}

/// Durable journal for open-work mutations (keyed per `mutation_id` so concurrent windows never erase each other).
#[derive(Debug, Clone, Default)]
pub struct OpenWorkJournal {
    entries: BTreeMap<String, PendingOpenWorkEntry>,
    pub storage_full: bool,
}

impl OpenWorkJournal {
    pub fn pending(&self, bot_id: &str) -> Vec<PendingOpenWorkEntry> {
        self.entries.values().filter(|e| e.bot_id == bot_id).cloned().collect()
    }

    pub fn record(
        &mut self,
        bot_id: &str,
        mutation: BotOpenWorkMutation,
        now_ms: i64,
    ) -> Result<PendingOpenWorkEntry, String> {
        if self.storage_full {
            return Err("Device storage is full.".to_owned());
        }
        let key = format!("{bot_id}:{}", mutation.mutation_id());
        if let Some(existing) = self.entries.get_mut(&key) {
            existing.attempts += 1;
            return Ok(existing.clone());
        }
        let entry = PendingOpenWorkEntry { bot_id: bot_id.to_owned(), mutation, attempts: 1, created_at: now_ms };
        self.entries.insert(key, entry.clone());
        Ok(entry)
    }

    pub fn clear_one(&mut self, bot_id: &str, mutation_id: &str) {
        self.entries.remove(&format!("{bot_id}:{mutation_id}"));
    }
}

/// Open-work evidence modal payload (always rendered as plain text, never HTML).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenWorkEvidenceView {
    pub title: String,
    pub text: String,
    /// Only the beginning is shown.
    pub truncated: bool,
}

/// The request or reply the person asked to see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenWorkEvidence {
    pub item_id: String,
    /// `"source" | "result"`
    pub kind: String,
    pub shown: OpenWorkEvidenceRead,
}

/// What came back for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenWorkEvidenceRead {
    Loading,
    Failed,
    Gone,
    Entry(OpenWorkEvidenceView),
}

/// Draft editor state for Add / Edit.
#[derive(Debug, Clone, Default)]
pub struct OpenWorkEditor {
    pub editing_id: Option<String>,
    pub expected_revision: String,
    pub title: String,
    pub note: String,
    pub state: String,
    pub waiting_reason: String,
    pub conflict_item: Option<BotOpenWorkItem>,
}

impl OpenWorkEditor {
    pub fn set_title(&mut self, value: &str) {
        self.title = clamp_utf8_and_chars(value, OPEN_WORK_TITLE_MAX_CHARS, OPEN_WORK_TITLE_MAX_BYTES);
    }

    pub fn set_note(&mut self, value: &str) {
        self.note = clamp_utf8_and_chars(value, OPEN_WORK_NOTE_MAX_CHARS, OPEN_WORK_NOTE_MAX_BYTES);
    }

    /// Limited as a title is: 160 characters in 640 bytes.
    pub fn set_waiting_reason(&mut self, value: &str) {
        self.waiting_reason = clamp_utf8_and_chars(value, OPEN_WORK_TITLE_MAX_CHARS, OPEN_WORK_TITLE_MAX_BYTES);
    }

    /// Whether it says something other than `original`, the item as it is.
    pub fn is_dirty(&self, original: Option<&BotOpenWorkItem>) -> bool {
        match original {
            Some(item) => {
                self.title != item.title
                    || self.note != item.note
                    || self.state != item.state
                    || self.waiting_reason != item.waiting_reason.as_deref().unwrap_or_default()
            }
            None => !self.title.is_empty() || !self.note.is_empty(),
        }
    }

    pub fn can_save(&self, host_stop_pending: bool, frozen: bool) -> bool {
        if host_stop_pending || frozen || self.conflict_item.is_some() {
            return false;
        }
        if self.title.trim().is_empty() {
            return false;
        }
        if self.state == "waiting" && self.waiting_reason.trim().is_empty() {
            return false;
        }
        true
    }
}

/// Actions emitted by `BotOpenWorkContent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotOpenWorkAction {
    OpenAdd,
    SubmitAdd,
    OpenEdit(String),
    SaveEdit,
    KeepEditsAgainstNewer,
    CancelEditor,
    /// The editor's State.
    ChooseState(String),
    MarkDone(String),
    Reopen(String),
    Dismiss(String),
    Stop(String),
    StopAndDismiss(String),
    Undo(String),
    ToggleHistory,
    RetryPending(BotOpenWorkMutation),
    ViewEvidence {
        item_id: String,
        kind: String,
    },
    RetryEvidence,
    CloseEvidence,
    /// Shows an exchange between two Bots.
    ViewExchange(String),
    /// Read it again after it could not be read.
    Reload,
}

/// UI state for `BotOpenWorkContent`.
#[derive(Debug, Clone, Default)]
pub struct BotOpenWorkPageState {
    pub snapshot: BotOpenWorkSnapshot,
    pub show_history: bool,
    pub editor: Option<OpenWorkEditor>,
    pub evidence: Option<OpenWorkEvidence>,
    pub error: Option<String>,
    pub notice: Option<String>,
}

/// Which editor field changed in [`bot_open_work_content`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenWorkEditField {
    Title,
    Note,
    WaitingReason,
}

/// Rune edit buffers for the open-work editor, kept beside the page state.
#[derive(Default)]
pub struct OpenWorkEdits {
    pub title: TextEdit,
    pub note: TextEdit,
    pub waiting_reason: TextEdit,
}

impl OpenWorkEdits {
    fn field(&mut self, field: OpenWorkEditField) -> &mut TextEdit {
        match field {
            OpenWorkEditField::Title => &mut self.title,
            OpenWorkEditField::Note => &mut self.note,
            OpenWorkEditField::WaitingReason => &mut self.waiting_reason,
        }
    }

    /// Loads an editor draft into the text buffers.
    pub fn sync(&mut self, editor: Option<&OpenWorkEditor>) {
        self.title = TextEdit::new(editor.map(|e| e.title.as_str()).unwrap_or(""));
        self.note = TextEdit::new(editor.map(|e| e.note.as_str()).unwrap_or(""));
        self.waiting_reason = TextEdit::new(editor.map(|e| e.waiting_reason.as_str()).unwrap_or(""));
    }
}
