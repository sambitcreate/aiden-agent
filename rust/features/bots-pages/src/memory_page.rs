//! Bot Memory page (`renderer/main/bots/bot-memory-page.tsx`).

mod view;

use aiden_ui::toast::ToastId;
use rune::TextEdit;
use serde::{Deserialize, Serialize};

pub use view::{BotMemoryProps, bot_memory_dialog, bot_memory_page};

/// Target memory bucket (`"user" | "memory"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotMemoryTarget {
    User,
    Memory,
}

/// One memory entry (`BotMemoryEntry`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotMemoryEntry {
    pub id: String,
    pub text: String,
}

/// One memory bucket (`user` or `memory`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotMemoryStoreView {
    pub entries: Vec<BotMemoryEntry>,
    pub used_chars: usize,
    pub limit_chars: usize,
    pub over_budget: bool,
}

/// Complete Bot memory snapshot (`BotMemoryView`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotMemoryView {
    pub bot_id: String,
    pub revision: String,
    pub readable: bool,
    pub user: BotMemoryStoreView,
    pub memory: BotMemoryStoreView,
    pub updated_at: i64,
}

/// Edit mutation sent to `bots:memory:edit` (`BotMemoryEdit`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotMemoryEdit {
    Replace {
        target: BotMemoryTarget,
        #[serde(rename = "entryId")]
        entry_id: String,
        text: String,
    },
    Remove {
        target: BotMemoryTarget,
        #[serde(rename = "entryId")]
        entry_id: String,
    },
    Clear,
}

/// A deleted memory the list hides: its Undo is still offered, or its delete is on its way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingMemoryDelete {
    pub target: BotMemoryTarget,
    pub entry_id: String,
    /// The toast that offers Undo; none once the delete was sent.
    pub undo: Option<ToastId>,
}

/// Active edit dialog state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEditDialog {
    pub target: BotMemoryTarget,
    pub entry_id: String,
    pub draft: String,
    pub error: Option<String>,
}

/// Actions emitted by `BotMemoryPage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotMemoryAction {
    OpenEdit {
        target: BotMemoryTarget,
        entry: BotMemoryEntry,
    },
    ChangeDraft(String),
    SaveEdit,
    CloseEdit,
    StageDelete {
        target: BotMemoryTarget,
        entry: BotMemoryEntry,
    },
    OpenForgetAll,
    CancelForgetAll,
    ConfirmForgetAll,
    /// Read it again after it could not be read.
    Reload,
}

impl MemoryEditDialog {
    /// Whether the draft says something new; `saved` is the memory as it is.
    fn changed(&self, saved: Option<&str>) -> bool {
        let draft = self.draft.trim();
        !draft.is_empty() && saved != Some(draft)
    }
}

/// State backing `BotMemoryPage`.
#[derive(Debug, Clone, Default)]
pub struct BotMemoryPageState {
    pub bot_id: String,
    pub bot_name: String,
    pub view: BotMemoryView,
    /// Every delete that waits or is on its way, oldest first (`useDeferredRemovals`).
    pub pending_deletes: Vec<PendingMemoryDelete>,
    pub edit_dialog: Option<MemoryEditDialog>,
    pub confirm_forget_all: bool,
}

impl BotMemoryPageState {
    /// Summary string for the Settings → Memory row (`"3 things"`, `"Couldn’t be read"`, etc.).
    pub fn settings_summary(&self) -> String {
        if !self.view.readable {
            return "Couldn’t be read".to_owned();
        }
        let total = self.view.user.entries.len() + self.view.memory.entries.len();
        match total {
            0 => "Nothing yet".to_owned(),
            1 => "1 thing".to_owned(),
            n => format!("{n} things"),
        }
    }

    /// Returns whether a pushed `bots:memory:changed` event should trigger a reload.
    pub fn should_reload_on_push(&self, bot_id: &str, revision: &str) -> bool {
        bot_id == self.bot_id && revision != self.view.revision
    }

    /// Visible entries in a bucket (hiding every deleted one).
    pub fn visible_entries(&self, target: BotMemoryTarget) -> Vec<&BotMemoryEntry> {
        let list = match target {
            BotMemoryTarget::User => &self.view.user.entries,
            BotMemoryTarget::Memory => &self.view.memory.entries,
        };
        list.iter().filter(|e| !self.pending_deletes.iter().any(|d| d.target == target && d.entry_id == e.id)).collect()
    }

    /// Shows an entry again: its delete was undone, or was answered.
    pub fn unhide(&mut self, target: BotMemoryTarget, entry_id: &str) {
        self.pending_deletes.retain(|delete| delete.target != target || delete.entry_id != entry_id);
    }

    /// The deletes to send now: each that `due` picks from the ones still offering Undo, with the
    /// toast that offered it. They stay hidden until they are answered.
    pub fn take_due_deletes(&mut self, due: impl Fn(ToastId) -> bool) -> Vec<(ToastId, BotMemoryEdit)> {
        let mut sent = Vec::new();
        for delete in &mut self.pending_deletes {
            if let Some(toast) = delete.undo.filter(|toast| due(*toast)) {
                delete.undo = None;
                sent.push((toast, BotMemoryEdit::Remove { target: delete.target, entry_id: delete.entry_id.clone() }));
            }
        }
        sent
    }
}

/// What a list of memories is called (`groupTitle`).
pub fn memory_group_title(target: BotMemoryTarget, bot_name: &str) -> String {
    match target {
        BotMemoryTarget::User => "About you".to_owned(),
        BotMemoryTarget::Memory => format!("{bot_name}’s notes"),
    }
}

/// The person-facing sentence for a refused edit (`botMemoryEditErrorText`).
pub fn memory_edit_error_message(code: &str, group: &str, message: Option<&str>) -> String {
    match code {
        "blocked" => "This can’t be saved because it looks like a password or an instruction to the Bot.".to_owned(),
        "over_budget" => {
            format!("That would make “{group}” too long. Shorten it, or delete something else first.")
        }
        "entry_not_found" => "This memory changed since you opened it. Close this and try again.".to_owned(),
        _ => match message.map(str::trim) {
            Some(message) if !message.is_empty() => message.to_owned(),
            _ => "This can’t be saved.".to_owned(),
        },
    }
}

fn format_thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

/// Rune edit buffers for the memory edit dialog, kept beside the page state.
#[derive(Default)]
pub struct MemoryPageEdits {
    pub draft: TextEdit,
}

impl MemoryPageEdits {
    /// Loads the dialog's draft into the edit buffer.
    pub fn sync(&mut self, dialog: Option<&MemoryEditDialog>) {
        self.draft = TextEdit::new(dialog.map(|d| d.draft.as_str()).unwrap_or(""));
    }
}
