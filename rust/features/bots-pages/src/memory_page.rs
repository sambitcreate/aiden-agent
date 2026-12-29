//! Bot Memory page (`renderer/main/bots/bot-memory-page.tsx`).

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::toast::ToastId;
use aiden_ui::{Pal, Type};
use rune::{El, TextEdit, col, el, row, text, text_input};
use serde::{Deserialize, Serialize};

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
    OpenEdit { target: BotMemoryTarget, entry: BotMemoryEntry },
    ChangeDraft(String),
    SaveEdit,
    CloseEdit,
    StageDelete { target: BotMemoryTarget, entry: BotMemoryEntry },
    OpenForgetAll,
    CancelForgetAll,
    ConfirmForgetAll,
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

/// Maps a main-process memory refusal code to user-facing dialog alert copy.
pub fn memory_edit_error_message(code: &str) -> &'static str {
    match code {
        "blocked" => "This can’t be saved because it looks like a password or an instruction to the Bot.",
        "entry_not_found" => "This memory changed since you opened it.",
        _ => "Aiden couldn’t save that memory.",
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

/// Renders `BotMemoryPage` (`bot-memory-page.tsx`).
pub fn bot_memory_page<S: 'static>(
    state: &BotMemoryPageState,
    on_action: crate::ActionCallback<S, BotMemoryAction>,
    p: &Pal,
    t: &Type,
) -> El {
    bot_memory_page_impl::<S>(state, None, None, on_action, p, t)
}

/// Renders `BotMemoryPage` with a real Rune text input for the edit dialog.
#[allow(clippy::too_many_arguments, reason = "view function mirrors component props")]
pub fn bot_memory_page_with_edits<S: 'static>(
    state: &BotMemoryPageState,
    edits: &MemoryPageEdits,
    access: fn(&mut S) -> &mut MemoryPageEdits,
    on_action: crate::ActionCallback<S, BotMemoryAction>,
    p: &Pal,
    t: &Type,
) -> El {
    bot_memory_page_impl::<S>(state, Some(edits), Some(access), on_action, p, t)
}

#[allow(clippy::too_many_arguments, reason = "shared view body for both entry points")]
fn bot_memory_page_impl<S: 'static>(
    state: &BotMemoryPageState,
    edits: Option<&MemoryPageEdits>,
    access: Option<fn(&mut S) -> &mut MemoryPageEdits>,
    on_action: crate::ActionCallback<S, BotMemoryAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut root = col()
        .key("bot-memory-page")
        .gap(12.0)
        .child(el().role("heading").child(text("Memory").font(t.strong).color(p.text)));

    if !state.view.readable {
        let cb = on_action.clone();
        root = root.child(
            col()
                .key("bot-memory-unreadable")
                .role("alert")
                .gap(8.0)
                .child(text("Memory couldn’t be read.").font(t.small).color(p.status(Tone::Red).ink))
                .child(
                    Button::new("bot-memory-forget-all", "Forget all")
                        .size(Size::Small)
                        .on_press(move |s: &mut S, _tx| cb(s, BotMemoryAction::OpenForgetAll))
                        .build(p, t),
                ),
        );
    } else {
        let user_entries = state.visible_entries(BotMemoryTarget::User);
        let note_entries = state.visible_entries(BotMemoryTarget::Memory);
        if user_entries.is_empty() && note_entries.is_empty() {
            root = root.child(
                text(format!("Nothing yet. Tell {} something to remember, like “I’m vegetarian.”", state.bot_name))
                    .font(t.small)
                    .color(p.text2),
            );
        } else {
            let user_meter = format!(
                "{} of {} characters",
                format_thousands(state.view.user.used_chars),
                format_thousands(state.view.user.limit_chars)
            );
            let notes_meter = format!(
                "{} of {} characters",
                format_thousands(state.view.memory.used_chars),
                format_thousands(state.view.memory.limit_chars)
            );

            root = root
                .child(
                    el().key("meter-user")
                        .role("meter")
                        .label("About you space used")
                        .child(text(user_meter).font(t.small).color(p.text3)),
                )
                .child(render_memory_list("About you", BotMemoryTarget::User, &user_entries, &on_action, p, t))
                .child(
                    el().key("meter-notes")
                        .role("meter")
                        .label(format!("{}’s notes space used", state.bot_name))
                        .child(text(notes_meter).font(t.small).color(p.text3)),
                )
                .child(render_memory_list(
                    &format!("{}’s notes", state.bot_name),
                    BotMemoryTarget::Memory,
                    &note_entries,
                    &on_action,
                    p,
                    t,
                ));

            let cb_forget = on_action.clone();
            root = root.child(
                Button::new("bot-memory-forget-all", "Forget all")
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(move |s: &mut S, _tx| cb_forget(s, BotMemoryAction::OpenForgetAll))
                    .build(p, t),
            );
        }
    }

    if let Some(dialog) = &state.edit_dialog {
        let cb_save = on_action.clone();
        let cb_close = on_action.clone();
        let input = match (edits, access) {
            (Some(buffer), Some(access)) => {
                let cb_change = on_action.clone();
                text_input(&buffer.draft, t.regular)
                    .key("bot-memory-edit-input")
                    .role("textbox")
                    .label("Memory")
                    .placeholder("Memory".to_owned(), p.text2)
                    .color(p.text)
                    .on_edit(move |s: &mut S| &mut access(s).draft)
                    .on_input_change(move |s: &mut S, _tx| {
                        let text = access(s).draft.text.clone();
                        cb_change(s, BotMemoryAction::ChangeDraft(text));
                    })
            }
            _ => el()
                .key("bot-memory-edit-input")
                .role("textbox")
                .label("Memory")
                .child(text(dialog.draft.clone()).font(t.regular).color(p.text)),
        };
        let mut dlg = crate::with_shadows(
            col()
                .key("bot-memory-edit-dialog")
                .role("dialog")
                .label("Edit memory")
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .padding(12.0)
                .radius(aiden_theme::generated::RADII.card)
                .fill(p.popover)
                .border(1.0, p.border_field),
            p.elevation.popover,
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .px(8.0)
                .py(6.0)
                .radius(aiden_theme::generated::RADII.control)
                .fill(p.input)
                .border(1.0, p.border_field)
                .child(input.w_full().min_w(0.0)),
        )
        .child(text(format!("{} / 500", dialog.draft.chars().count())).font(t.small).color(p.text3));
        if let Some(err) = &dialog.error {
            dlg = dlg.child(
                el().key("bot-memory-edit-error")
                    .role("alert")
                    .child(text(err.clone()).font(t.small).color(p.status(Tone::Red).ink)),
            );
        }
        dlg = dlg.child(
            row()
                .gap(8.0)
                .child(
                    Button::new("bot-memory-edit-cancel", "Cancel")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cb_close(s, BotMemoryAction::CloseEdit))
                        .build(p, t),
                )
                .child(
                    Button::new("bot-memory-edit-save", "Save")
                        .size(Size::Small)
                        .variant(Variant::Accent)
                        .on_press(move |s: &mut S, _tx| cb_save(s, BotMemoryAction::SaveEdit))
                        .build(p, t),
                ),
        );
        root = root.child(dlg);
    }

    if state.confirm_forget_all {
        let cb_cancel = on_action.clone();
        let cb_confirm = on_action;
        root = root.child(
            col()
                .key("bot-memory-forget-dialog")
                .role("alertdialog")
                .label(format!("Forget everything {} remembers?", state.bot_name))
                .gap(8.0)
                .child(el().role("heading").child(
                    text(format!("Forget everything {} remembers?", state.bot_name)).font(t.strong).color(p.text),
                ))
                .child(text("This can’t be undone.").font(t.small).color(p.text2))
                .child(
                    row()
                        .gap(8.0)
                        .child(
                            Button::new("bot-memory-forget-cancel", "Cancel")
                                .size(Size::Small)
                                .variant(Variant::Transparent)
                                .on_press(move |s: &mut S, _tx| cb_cancel(s, BotMemoryAction::CancelForgetAll))
                                .build(p, t),
                        )
                        .child(
                            Button::new("bot-memory-forget-confirm", "Forget all")
                                .size(Size::Small)
                                .variant(Variant::Destructive)
                                .on_press(move |s: &mut S, _tx| cb_confirm(s, BotMemoryAction::ConfirmForgetAll))
                                .build(p, t),
                        ),
                ),
        );
    }

    root
}

fn render_memory_list<S: 'static>(
    name: &str,
    target: BotMemoryTarget,
    entries: &[&BotMemoryEntry],
    on_action: &crate::ActionCallback<S, BotMemoryAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut list = col().key(format!("mem-list-{name}")).role("list").label(name.to_owned()).gap(4.0);
    for entry in entries {
        let e1 = (*entry).clone();
        let cb_edit = on_action.clone();
        let e2 = (*entry).clone();
        let cb_del = on_action.clone();
        list = list.child(
            row()
                .key(format!("mem-item-{}", entry.id))
                .role("listitem")
                .items_center()
                .gap(8.0)
                .child(text(entry.text.clone()).font(t.regular).color(p.text))
                .child(
                    Button::new(format!("mem-edit-{}", entry.id), "Edit")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| {
                            cb_edit(s, BotMemoryAction::OpenEdit { target, entry: e1.clone() })
                        })
                        .build(p, t),
                )
                .child(
                    Button::new(format!("mem-del-{}", entry.id), "Delete")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| {
                            cb_del(s, BotMemoryAction::StageDelete { target, entry: e2.clone() })
                        })
                        .build(p, t),
                ),
        );
    }
    list
}
