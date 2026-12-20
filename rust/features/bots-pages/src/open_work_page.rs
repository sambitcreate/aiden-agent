//! Bot Open Work page & durable pending journal (`renderer/main/bots/bot-open-work-page.tsx`).

use std::collections::BTreeMap;

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, TextEdit, col, el, row, text, text_input};
use serde::{Deserialize, Serialize};

/// UTF-8 and scalar bounds for open-work title and notes (`bot-open-work-page.test.tsx:288-298`).
pub const OPEN_WORK_TITLE_MAX_CHARS: usize = 160;
pub const OPEN_WORK_TITLE_MAX_BYTES: usize = 640;
pub const OPEN_WORK_NOTE_MAX_CHARS: usize = 2_048;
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
    /// `"idle" | "running" | "stopping"`
    pub state: String,
    pub can_stop: bool,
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

/// Evidence link attached to an open-work item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenWorkLink {
    /// `"source" | "result"`
    pub kind: String,
    pub submission_id: String,
    pub entry_id: String,
}

/// Completion metadata on a done item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenWorkCompletion {
    pub by: String,
    pub at: i64,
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
    MarkDone(String),
    Dismiss(String),
    StopAndDismiss(String),
    Undo(String),
    ToggleHistory,
    RetryPending(BotOpenWorkMutation),
    ViewEvidence { item_id: String, kind: String },
    CloseEvidence,
}

/// UI state for `BotOpenWorkContent`.
#[derive(Debug, Clone, Default)]
pub struct BotOpenWorkPageState {
    pub snapshot: BotOpenWorkSnapshot,
    pub show_history: bool,
    pub editor: Option<OpenWorkEditor>,
    pub evidence: Option<OpenWorkEvidenceView>,
    pub error: Option<String>,
    pub notice: Option<String>,
}

/// Which editor field changed in [`bot_open_work_content_with_edits`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenWorkEditField {
    Title,
    Note,
}

/// Rune edit buffers for the open-work editor, kept beside the page state.
#[derive(Default)]
pub struct OpenWorkEdits {
    pub title: TextEdit,
    pub note: TextEdit,
}

impl OpenWorkEdits {
    /// Loads an editor draft into the text buffers.
    pub fn sync(&mut self, editor: Option<&OpenWorkEditor>) {
        self.title = TextEdit::new(editor.map(|e| e.title.as_str()).unwrap_or(""));
        self.note = TextEdit::new(editor.map(|e| e.note.as_str()).unwrap_or(""));
    }
}

/// Renders `BotOpenWorkContent` (`bot-open-work-page.tsx`).
pub fn bot_open_work_content<S: 'static>(
    state: &BotOpenWorkPageState,
    pending: &[PendingOpenWorkEntry],
    on_action: crate::ActionCallback<S, BotOpenWorkAction>,
    p: &Pal,
    t: &Type,
) -> El {
    bot_open_work_content_impl::<S>(state, pending, None, None, None, on_action, p, t)
}

/// Renders `BotOpenWorkContent` with real Rune text inputs for the title and notes editor.
#[allow(clippy::too_many_arguments, reason = "view function mirrors component props")]
pub fn bot_open_work_content_with_edits<S: 'static>(
    state: &BotOpenWorkPageState,
    pending: &[PendingOpenWorkEntry],
    edits: &OpenWorkEdits,
    access: fn(&mut S) -> &mut OpenWorkEdits,
    on_field: crate::ActionCallback<S, (OpenWorkEditField, String)>,
    on_action: crate::ActionCallback<S, BotOpenWorkAction>,
    p: &Pal,
    t: &Type,
) -> El {
    bot_open_work_content_impl::<S>(state, pending, Some(edits), Some(access), Some(on_field), on_action, p, t)
}

#[allow(clippy::too_many_arguments, reason = "shared view body for both entry points")]
fn bot_open_work_content_impl<S: 'static>(
    state: &BotOpenWorkPageState,
    pending: &[PendingOpenWorkEntry],
    edits: Option<&OpenWorkEdits>,
    access: Option<fn(&mut S) -> &mut OpenWorkEdits>,
    on_field: Option<crate::ActionCallback<S, (OpenWorkEditField, String)>>,
    on_action: crate::ActionCallback<S, BotOpenWorkAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut root = col().key("bot-open-work-content").gap(10.0);

    if let Some(err) = &state.error {
        root = root.child(
            el().key("ow-error").role("alert").child(text(err.clone()).font(t.small).color(p.status(Tone::Red).ink)),
        );
    }
    if let Some(msg) = &state.notice {
        root = root.child(el().key("ow-notice").role("status").child(text(msg.clone()).font(t.small).color(p.text2)));
    }

    for entry in pending {
        let mut_clone = entry.mutation.clone();
        let cb = on_action.clone();
        let summary = match &entry.mutation {
            BotOpenWorkMutation::Add { title, .. } => format!("Change waiting for confirmation: {title}"),
            _ => "Change waiting for confirmation".to_owned(),
        };
        root = root.child(
            row()
                .key(format!("ow-pending-{}", entry.mutation.mutation_id()))
                .gap(8.0)
                .child(text(summary).font(t.small).color(p.text2))
                .child(
                    Button::new(format!("ow-retry-{}", entry.mutation.mutation_id()), "Retry same request")
                        .size(Size::Small)
                        .on_press(move |s: &mut S, _tx| cb(s, BotOpenWorkAction::RetryPending(mut_clone.clone())))
                        .build(p, t),
                ),
        );
    }

    let history_count = state.snapshot.items.iter().filter(|i| i.state == "done" || i.state == "dismissed").count();
    let active_items: Vec<&BotOpenWorkItem> =
        state.snapshot.items.iter().filter(|i| i.state == "open" || i.state == "waiting").collect();
    let history_items: Vec<&BotOpenWorkItem> =
        state.snapshot.items.iter().filter(|i| i.state == "done" || i.state == "dismissed").collect();

    let cb_add = on_action.clone();
    let cb_hist = on_action.clone();
    root = root.child(
        row()
            .gap(8.0)
            .child(
                Button::new("ow-open-add", "Add work")
                    .size(Size::Small)
                    .on_press(move |s: &mut S, _tx| cb_add(s, BotOpenWorkAction::OpenAdd))
                    .build(p, t),
            )
            .child(
                Button::new("ow-toggle-history", format!("History ({history_count})"))
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(move |s: &mut S, _tx| cb_hist(s, BotOpenWorkAction::ToggleHistory))
                    .build(p, t),
            ),
    );

    if let Some(editor) = &state.editor {
        let host_stop_pending = editor
            .editing_id
            .as_deref()
            .and_then(|id| state.snapshot.items.iter().find(|i| i.id == id))
            .is_some_and(BotOpenWorkItem::has_pending_stop);
        let frozen = !pending.is_empty();
        let can_save = editor.can_save(host_stop_pending, frozen);
        let is_edit = editor.editing_id.is_some();

        let field_inputs = match (edits, access, on_field) {
            (Some(buffer), Some(access), Some(on_field)) => {
                let cb_title = on_field.clone();
                let title = text_input(&buffer.title, t.regular)
                    .key("ow-title-input")
                    .role("textbox")
                    .label("Work title")
                    .placeholder("Work title".to_owned(), p.text2)
                    .color(p.text)
                    .w_full()
                    .min_w(0.0)
                    .px(10.0)
                    .py(6.0)
                    .radius(aiden_theme::generated::RADII.control)
                    .fill(p.input)
                    .border(1.0, p.border_field)
                    .disabled(frozen)
                    .on_edit(move |s: &mut S| &mut access(s).title)
                    .on_input_change(move |s: &mut S, _tx| {
                        let value = access(s).title.text.clone();
                        cb_title(s, (OpenWorkEditField::Title, value));
                    });
                let cb_note = on_field;
                let note = text_input(&buffer.note, t.regular)
                    .key("ow-note-input")
                    .role("textbox")
                    .label("Work notes")
                    .placeholder("Work notes".to_owned(), p.text2)
                    .color(p.text)
                    .w_full()
                    .min_w(0.0)
                    .px(10.0)
                    .py(6.0)
                    .radius(aiden_theme::generated::RADII.control)
                    .fill(p.input)
                    .border(1.0, p.border_field)
                    .disabled(frozen)
                    .on_edit(move |s: &mut S| &mut access(s).note)
                    .on_input_change(move |s: &mut S, _tx| {
                        let value = access(s).note.text.clone();
                        cb_note(s, (OpenWorkEditField::Note, value));
                    });
                (title, note)
            }
            _ => (
                el().key("ow-title-input")
                    .role("textbox")
                    .label("Work title")
                    .disabled(frozen)
                    .child(text(editor.title.clone()).font(t.regular).color(p.text)),
                el().key("ow-note-input")
                    .role("textbox")
                    .label("Work notes")
                    .disabled(frozen)
                    .child(text(editor.note.clone()).font(t.regular).color(p.text)),
            ),
        };
        let mut ed = col().key("ow-editor").gap(6.0).child(field_inputs.0).child(field_inputs.1);
        if editor.conflict_item.is_some() {
            let cb_keep = on_action.clone();
            ed = ed.child(
                row()
                    .gap(8.0)
                    .child(text("Work changed elsewhere").font(t.small).color(p.status(Tone::Red).ink))
                    .child(
                        Button::new("ow-keep-edits", "Keep my edits against this version")
                            .size(Size::Small)
                            .on_press(move |s: &mut S, _tx| cb_keep(s, BotOpenWorkAction::KeepEditsAgainstNewer))
                            .build(p, t),
                    ),
            );
        }
        let cb_submit = on_action.clone();
        let cb_cancel = on_action.clone();
        ed = ed.child(
            row()
                .gap(8.0)
                .child(
                    Button::new("ow-editor-cancel", "Cancel")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cb_cancel(s, BotOpenWorkAction::CancelEditor))
                        .build(p, t),
                )
                .child(
                    Button::new("ow-editor-submit", if is_edit { "Save work" } else { "Add work" })
                        .size(Size::Small)
                        .variant(Variant::Accent)
                        .disabled(!can_save)
                        .on_press(move |s: &mut S, _tx| {
                            cb_submit(
                                s,
                                if is_edit { BotOpenWorkAction::SaveEdit } else { BotOpenWorkAction::SubmitAdd },
                            )
                        })
                        .build(p, t),
                ),
        );
        root = root.child(ed);
    }

    let shown = if state.show_history { history_items } else { active_items };
    if shown.is_empty() && !state.show_history {
        root = root.child(text("No open work").font(t.small).color(p.text2));
    }
    for item in shown {
        let blocked = item.has_pending_stop();
        let mut row_el = col()
            .key(format!("ow-item-{}", item.id))
            .gap(4.0)
            .child(text(item.title.clone()).font(t.strong).color(p.text));
        if item.state == "waiting"
            && let Some(reason) = &item.waiting_reason
        {
            row_el = row_el.child(text(format!("Waiting · {reason}")).font(t.small).color(p.text2));
        }
        if item.state == "done" && item.completion.as_ref().is_some_and(|c| c.by == "person") {
            row_el = row_el.child(text("Marked done by you").font(t.small).color(p.text2));
        }
        let mut btns = row().w_full().min_w(0.0).items_center().flex_wrap().gap(6.0);
        if item.state == "open" || item.state == "waiting" {
            let id1 = item.id.clone();
            let cb1 = on_action.clone();
            btns = btns.child(
                Button::new(format!("ow-edit-{}", item.id), "Edit")
                    .aria_label(format!("Edit work {}", item.title))
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .disabled(blocked)
                    .on_press(move |s: &mut S, _tx| cb1(s, BotOpenWorkAction::OpenEdit(id1.clone())))
                    .build(p, t),
            );
            let id2 = item.id.clone();
            let cb2 = on_action.clone();
            btns = btns.child(
                Button::new(format!("ow-done-{}", item.id), "Mark done")
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .disabled(blocked)
                    .on_press(move |s: &mut S, _tx| cb2(s, BotOpenWorkAction::MarkDone(id2.clone())))
                    .build(p, t),
            );
            if item.execution.state == "running" && item.execution.can_stop {
                let id3 = item.id.clone();
                let cb3 = on_action.clone();
                btns = btns.child(
                    Button::new(format!("ow-stop-dismiss-{}", item.id), "Stop and dismiss")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .disabled(blocked)
                        .on_press(move |s: &mut S, _tx| cb3(s, BotOpenWorkAction::StopAndDismiss(id3.clone())))
                        .build(p, t),
                );
            } else {
                let id3 = item.id.clone();
                let cb3 = on_action.clone();
                let dismiss_label = if blocked { "Dismiss without stopping" } else { "Dismiss" };
                btns = btns.child(
                    Button::new(format!("ow-dismiss-{}", item.id), dismiss_label)
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .disabled(blocked)
                        .on_press(move |s: &mut S, _tx| cb3(s, BotOpenWorkAction::Dismiss(id3.clone())))
                        .build(p, t),
                );
            }
        }
        if let Some(undo) = state.snapshot.undo.iter().find(|u| u.item_id == item.id) {
            let undo_id = undo.mutation_id.clone();
            let cb_u = on_action.clone();
            btns = btns.child(
                Button::new(format!("ow-undo-{}", item.id), "Undo")
                    .aria_label(format!("Undo last change to {}", item.title))
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .disabled(blocked)
                    .on_press(move |s: &mut S, _tx| cb_u(s, BotOpenWorkAction::Undo(undo_id.clone())))
                    .build(p, t),
            );
        }
        for link in &item.links {
            let label = if link.kind == "source" { "View request" } else { "View reply" };
            let id_l = item.id.clone();
            let kind_l = link.kind.clone();
            let cb_l = on_action.clone();
            btns = btns.child(
                Button::new(format!("ow-ev-{}-{}", item.id, link.kind), label)
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(move |s: &mut S, _tx| {
                        cb_l(s, BotOpenWorkAction::ViewEvidence { item_id: id_l.clone(), kind: kind_l.clone() })
                    })
                    .build(p, t),
            );
        }
        row_el = row_el.child(btns);
        root = root.child(row_el);
    }

    if let Some(ev) = &state.evidence {
        let cb_close = on_action;
        root = root.child(
            col()
                .key("ow-evidence-dialog")
                .role("dialog")
                .label(ev.title.clone())
                .gap(8.0)
                .child(text(ev.text.clone()).font(t.regular).color(p.text))
                .child(
                    Button::new("ow-evidence-close", "Close")
                        .size(Size::Small)
                        .on_press(move |s: &mut S, _tx| cb_close(s, BotOpenWorkAction::CloseEvidence))
                        .build(p, t),
                ),
        );
    }

    root
}
