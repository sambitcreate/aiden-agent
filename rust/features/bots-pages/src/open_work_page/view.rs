//! What Open work looks like: the cards of work, the editor above them and the request or reply
//! behind an item, over the window.

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, DialogState, dialog};
use aiden_ui::components::skeleton::pulsing;
use rune::{El, TextEdit, Tx, col, el, row, text, text_input};

use super::{
    BotOpenWorkAction, BotOpenWorkItem, BotOpenWorkMutation, BotOpenWorkPageState, OpenWorkEditField, OpenWorkEditor,
    OpenWorkEdits, OpenWorkEvidenceRead, PendingOpenWorkEntry,
};
use crate::panel_fields::{
    PanelLook, SelectAccess, SelectField, entry, failure, filled, group, loading_row, notice, select, stacked, words,
};

/// How much work can be open at once (`BOT_OPEN_WORK_LIMITS.active`).
const ACTIVE_LIMIT: usize = 64;

const STATES: [(&str, &str); 4] =
    [("open", "Open"), ("waiting", "Waiting"), ("done", "Done"), ("dismissed", "Dismissed")];

fn state_label(state: &str) -> &str {
    STATES.iter().find(|(id, _)| *id == state).map_or(state, |(_, label)| label)
}

/// Whether a Stop was sent and not answered yet.
fn stop_waits(item: &BotOpenWorkItem) -> bool {
    item.last_stop.as_ref().is_some_and(|stop| matches!(stop.state.as_str(), "requested" | "uncertain"))
}

/// What the page shows.
pub struct BotOpenWorkProps<'a, S> {
    pub bot_name: &'a str,
    pub state: &'a BotOpenWorkPageState,
    pub pending: &'a [PendingOpenWorkEntry],
    /// Nothing was read yet.
    pub loading: bool,
    /// Nothing could be read.
    pub failed: bool,
    /// A change is on its way.
    pub busy: bool,
    pub edits: (&'a OpenWorkEdits, fn(&mut S) -> &mut OpenWorkEdits),
    pub select: SelectAccess<'a, S>,
}

/// What the page asks for.
pub struct BotOpenWorkHandlers<S> {
    pub on_action: crate::ActionCallback<S, BotOpenWorkAction>,
    pub on_field: crate::ActionCallback<S, (OpenWorkEditField, String)>,
}

/// `OpenWorkBody` (`bot-open-work-page.tsx`).
pub fn bot_open_work_content<S: 'static>(
    props: &BotOpenWorkProps<'_, S>,
    handlers: &BotOpenWorkHandlers<S>,
    look: PanelLook<'_>,
) -> El {
    View { props, handlers, look }.page()
}

struct View<'a, S> {
    props: &'a BotOpenWorkProps<'a, S>,
    handlers: &'a BotOpenWorkHandlers<S>,
    look: PanelLook<'a>,
}

impl<S: 'static> View<'_, S> {
    fn button(&self, key: String, label: &str, action: BotOpenWorkAction) -> Button<S> {
        let on_action = self.handlers.on_action.clone();
        Button::new(key, label)
            .size(Size::Small)
            .variant(Variant::Transparent)
            .on_press(move |s: &mut S, _tx| on_action(s, action.clone()))
    }

    /// No change can be sent now.
    fn disabled(&self) -> bool {
        self.props.busy || !self.props.pending.is_empty()
    }

    fn page(&self) -> El {
        let PanelLook { p, t, .. } = self.look;
        let state = self.props.state;
        let mut page = col().key("bot-open-work-content").w_full().min_w(0.0);
        if self.props.failed {
            let again =
                self.button("ow-again".to_owned(), "Try again", BotOpenWorkAction::Reload).variant(Variant::Filled);
            let row = stacked(
                "ow-failed",
                "Aiden couldn’t load this Bot’s work",
                Some("Check the computer that runs this Bot, then try again."),
                again.build(p, t),
                p,
                t,
            );
            return page.child(group("ow-unavailable", "Open work unavailable", None, vec![row], p, t));
        }
        if self.props.loading {
            let rows = vec![loading_row("ow-reading", "Loading Open work", p)];
            return page.child(group("ow-loading", "Open work", None, rows, p, t));
        }
        if let Some(error) = &state.error {
            page = page.child(notice("ow-error", error.clone(), true, p, t).mb(16.0));
        }
        if let Some(message) = &state.notice {
            page = page.child(notice("ow-notice", message.clone(), false, p, t).mb(16.0));
        }
        for entry in self.props.pending {
            page = page.child(self.waiting_change(entry));
        }
        if state.editor.as_ref().is_some_and(|editor| editor.conflict_item.is_some()) {
            let keep = self
                .button("ow-keep-edits".to_owned(), "Keep my edits against this version", {
                    BotOpenWorkAction::KeepEditsAgainstNewer
                })
                .variant(Variant::Filled)
                .disabled(self.disabled());
            let row = stacked(
                "ow-conflict",
                "Review the current version",
                Some("Your draft is kept. Saving again will use the newer version only after you choose to continue."),
                keep.build(p, t),
                p,
                t,
            );
            page = page.child(group("ow-changed", "Work changed elsewhere", None, vec![row], p, t));
        }
        if let Some(editor) = &state.editor {
            page = page.child(self.editor(editor));
        }
        let (closed, active): (Vec<_>, Vec<_>) =
            state.snapshot.items.iter().partition(|item| matches!(item.state.as_str(), "done" | "dismissed"));
        let mut rows: Vec<El> = active.iter().map(|item| self.item(item)).collect();
        if rows.is_empty() {
            let line = format!(
                "{} keeps the tasks it accepts here. You can edit, dismiss or undo changes.",
                self.props.bot_name
            );
            rows.push(words("ow-none", "No open work", Some(&line), p, t));
        }
        if state.editor.is_none() {
            let add = self
                .button("ow-open-add".to_owned(), "Add work", BotOpenWorkAction::OpenAdd)
                .icon(&lucide::PLUS)
                .variant(Variant::Filled)
                .disabled(self.disabled() || active.len() >= ACTIVE_LIMIT);
            rows.push(stacked("ow-add", "Add a responsibility", None, add.build(p, t), p, t));
        }
        page = page.child(group("ow-active", "Open work", None, rows, p, t));
        if closed.is_empty() {
            return page;
        }
        let label = if state.show_history { "Hide history".to_owned() } else { format!("History ({})", closed.len()) };
        let toggle = self
            .button("ow-toggle-history".to_owned(), &label, BotOpenWorkAction::ToggleHistory)
            .expanded(state.show_history);
        page = page.child(row().mb(12.0).child(toggle.build(p, t)));
        if state.show_history {
            let rows = closed.iter().map(|item| self.item(item)).collect();
            page = page.child(group("ow-history", "History", None, rows, p, t));
        }
        page
    }

    fn waiting_change(&self, entry: &PendingOpenWorkEntry) -> El {
        let PanelLook { p, t, .. } = self.look;
        let id = entry.mutation.mutation_id();
        let label = match &entry.mutation {
            BotOpenWorkMutation::Add { title, .. } => title.clone(),
            BotOpenWorkMutation::Edit { .. } => "Saved edit change".to_owned(),
            BotOpenWorkMutation::Dismiss { .. } => "Saved dismiss change".to_owned(),
            BotOpenWorkMutation::Stop { .. } => "Saved stop change".to_owned(),
            BotOpenWorkMutation::StopAndDismiss { .. } => "Saved stop and dismiss change".to_owned(),
            BotOpenWorkMutation::Undo { .. } => "Saved undo change".to_owned(),
        };
        let retry = self
            .button(format!("ow-retry-{id}"), "Retry same request", {
                BotOpenWorkAction::RetryPending(entry.mutation.clone())
            })
            .variant(Variant::Filled)
            .disabled(self.props.busy);
        let row = stacked(
            &format!("ow-pending-{id}"),
            &label,
            Some("The saved identity is retained on this device. A retry checks that same change."),
            retry.build(p, t),
            p,
            t,
        );
        group(&format!("ow-waits-{id}"), "Change waiting for confirmation", None, vec![row], p, t)
    }

    fn input(&self, key: &str, label: &str, edit: &TextEdit, lines: f32, field: OpenWorkEditField) -> El {
        let PanelLook { p, t, .. } = self.look;
        let access = self.props.edits.1;
        let on_field = self.handlers.on_field.clone();
        let mut input = text_input(edit, t.regular)
            .key(key.to_owned())
            .label(label.to_owned())
            .caret(p.text, p.list_selection)
            .disabled(self.disabled())
            .on_edit(move |s: &mut S| access(s).field(field))
            .on_input_change(move |s: &mut S, _tx| {
                let typed = access(s).field(field).text.clone();
                on_field(s, (field, typed));
            });
        if lines <= 1.0 {
            input = input.single_line();
        }
        if field == OpenWorkEditField::WaitingReason {
            input = input.placeholder("What is this waiting for?", p.text2);
        }
        entry(input, lines, p, t)
    }

    /// `WorkEditor`.
    fn editor(&self, editor: &OpenWorkEditor) -> El {
        let PanelLook { p, t, .. } = self.look;
        let (edits, _) = self.props.edits;
        let original = editor
            .editing_id
            .as_deref()
            .and_then(|id| self.props.state.snapshot.items.iter().find(|item| item.id == id));
        let editing = editor.editing_id.is_some();
        let title = self.input("ow-title-input", "Work title", &edits.title, 1.0, OpenWorkEditField::Title);
        let note = self.input("ow-note-input", "Work notes", &edits.note, 3.0, OpenWorkEditField::Note);
        let mut rows =
            vec![filled("ow-title", "Title", None, title, p, t), filled("ow-notes", "Notes", None, note, p, t)];
        if editing {
            let on_action = self.handlers.on_action.clone();
            let state = select(
                SelectField {
                    key: "ow-state",
                    label: "State",
                    value: &editor.state,
                    choices: STATES.iter().map(|(id, label)| ((*id).to_owned(), (*label).to_owned())).collect(),
                    disabled: self.disabled(),
                    ..Default::default()
                },
                self.props.select,
                Rc::new(move |s: &mut S, id: &str| on_action(s, BotOpenWorkAction::ChooseState(id.to_owned()))),
                self.look,
            );
            let mut control = col().w_full().min_w(0.0).gap(8.0).child(state);
            if editor.state == "waiting" {
                control = control.child(self.input(
                    "ow-reason-input",
                    "Waiting reason",
                    &edits.waiting_reason,
                    1.0,
                    OpenWorkEditField::WaitingReason,
                ));
            }
            rows.push(filled("ow-state-field", "State", None, control, p, t));
        }
        let host_stop = original.is_some_and(BotOpenWorkItem::has_pending_stop);
        let can_save = editor.can_save(host_stop, self.disabled()) && editor.is_dirty(original);
        let (label, submit, said) = if editing {
            ("Save work", BotOpenWorkAction::SaveEdit, "Save these changes")
        } else {
            ("Add work", BotOpenWorkAction::SubmitAdd, "Keep this for the Bot’s next turn")
        };
        let save =
            self.button("ow-editor-submit".to_owned(), label, submit).variant(Variant::Accent).disabled(!can_save);
        let cancel = self
            .button("ow-editor-cancel".to_owned(), "Cancel", BotOpenWorkAction::CancelEditor)
            .disabled(self.disabled());
        let buttons = row().flex_wrap().gap(8.0).child(save.build(p, t)).child(cancel.build(p, t));
        rows.push(stacked("ow-editor-actions", said, None, buttons, p, t));
        group("ow-editor", if editing { "Edit work" } else { "Add work" }, None, rows, p, t)
    }

    /// `WorkRow`.
    fn item(&self, item: &BotOpenWorkItem) -> El {
        let PanelLook { p, t, .. } = self.look;
        let mut head = state_label(&item.state).to_owned();
        if let Some(reason) = item.waiting_reason.as_ref().filter(|reason| !reason.is_empty()) {
            head = format!("{head} · {reason}");
        }
        let status = match item.execution.state.as_str() {
            "running" => Some("Running"),
            "queued" => Some("Queued"),
            "stopping" => Some("Waiting for Stop acknowledgement"),
            "interrupted" => Some("Interrupted"),
            _ => None,
        };
        if let Some(status) = status {
            head = format!("{head} · {status}");
        }
        let line = |words: String| text(words).font(t.small).color(p.text2).wrap();
        let mut about = col().w_full().min_w(0.0).gap(4.0).child(line(head));
        if !item.note.is_empty() {
            about = about.child(line(item.note.clone()));
        }
        let source = &item.source;
        let from = match (source.kind.as_str(), source.role.as_deref()) {
            ("peer", Some("incoming")) => "From a Bot exchange",
            ("peer", _) => "Waiting on a Bot exchange",
            ("routine", _) => "From an accepted routine",
            _ if source.submission_id.is_some() => "From your request",
            _ => "Added here",
        };
        about = about.child(line(from.to_owned()));
        if let Some(completion) = &item.completion {
            let by = if completion.by == "person" { "you" } else { self.props.bot_name };
            let reply = if completion.result.is_some() { " · Supporting reply available" } else { "" };
            about = about.child(line(format!("Marked done by {by}{reply}")));
        }
        let note = |words: &str| text(words.to_owned()).font(t.small).color(p.text3).wrap();
        let mut body = col().w_full().min_w(0.0).gap(8.0).child(about.mt(-6.0)).child(self.item_actions(item));
        if item.execution.blocked_reason.as_deref() == Some("mixed_inputs") {
            body = body.child(note("This run includes another input, so its work cannot be stopped separately here."));
        }
        if stop_waits(item) {
            body = body.child(note(
                "Stop is awaiting acknowledgement. Work stays unfinished until the computer confirms what stopped.",
            ));
        }
        filled(&format!("ow-item-{}", item.id), &item.title, None, body, p, t)
    }

    fn item_actions(&self, item: &BotOpenWorkItem) -> El {
        let PanelLook { p, t, .. } = self.look;
        let id = &item.id;
        let key = |what: &str| format!("ow-{what}-{id}");
        let disabled = self.disabled() || self.props.state.editor.is_some() || item.has_pending_stop();
        let active = matches!(item.state.as_str(), "open" | "waiting");
        let mut buttons = vec![
            self.button(key("edit"), "Edit", BotOpenWorkAction::OpenEdit(id.clone()))
                .aria_label(format!("Edit work {}", item.title))
                .icon(&lucide::PENCIL)
                .disabled(disabled),
        ];
        buttons.push(if active {
            self.button(key("done"), "Mark done", BotOpenWorkAction::MarkDone(id.clone())).disabled(disabled)
        } else {
            self.button(key("done"), "Reopen", BotOpenWorkAction::Reopen(id.clone())).disabled(disabled)
        });
        if active {
            let label = if item.execution.state == "idle" { "Dismiss" } else { "Dismiss without stopping" };
            buttons.push(self.button(key("dismiss"), label, BotOpenWorkAction::Dismiss(id.clone())).disabled(disabled));
        }
        if item.execution.can_stop {
            buttons.push(
                self.button(key("stop"), "Stop linked run", BotOpenWorkAction::Stop(id.clone()))
                    .variant(Variant::Filled)
                    .disabled(disabled),
            );
            buttons.push(
                self.button(key("stop-dismiss"), "Stop and dismiss", BotOpenWorkAction::StopAndDismiss(id.clone()))
                    .disabled(disabled),
            );
        }
        if let Some(undo) = self.props.state.snapshot.undo.iter().find(|undo| undo.item_id == *id) {
            buttons.push(
                self.button(key("undo"), "Undo last change", BotOpenWorkAction::Undo(undo.mutation_id.clone()))
                    .aria_label(format!("Undo last change to {}", item.title))
                    .disabled(disabled),
            );
        }
        for (kind, label) in [("source", "View request"), ("result", "View reply")] {
            if item.links.iter().any(|link| link.kind == kind) {
                let action = BotOpenWorkAction::ViewEvidence { item_id: id.clone(), kind: kind.to_owned() };
                buttons.push(self.button(format!("ow-ev-{id}-{kind}"), label, action));
            }
        }
        let of_source = item.source.exchange_id.iter().filter(|_| item.source.kind == "peer");
        let linked = item.links.iter().filter(|link| link.kind == "peer").filter_map(|link| link.exchange_id.as_ref());
        let mut exchanges: Vec<&String> = Vec::new();
        for exchange in of_source.chain(linked) {
            if !exchanges.contains(&exchange) {
                exchanges.push(exchange);
            }
        }
        for exchange in exchanges {
            let action = BotOpenWorkAction::ViewExchange(exchange.clone());
            buttons.push(self.button(format!("ow-exchange-{id}-{exchange}"), "View exchange", action));
        }
        row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(8.0)
            .children(buttons.into_iter().map(|button| button.build(p, t)))
    }
}

/// The request or reply behind an item (`Evidence`), over the window. It is shown as it was
/// written: markup in it is text.
pub fn bot_open_work_evidence_dialog<S: 'static>(
    state: &BotOpenWorkPageState,
    viewport: (f32, f32),
    on_action: &crate::ActionCallback<S, BotOpenWorkAction>,
    look: PanelLook<'_>,
) -> Option<El> {
    let evidence = state.evidence.as_ref()?;
    let PanelLook { m, p, t } = look;
    let press = |action: BotOpenWorkAction| {
        let on_action = on_action.clone();
        move |s: &mut S, _: &mut Tx| on_action(s, action.clone())
    };
    let mut title = if evidence.kind == "result" { "Supporting reply" } else { "Original request" };
    let body = match &evidence.shown {
        OpenWorkEvidenceRead::Loading => {
            let bar = |bar: El| pulsing(bar.h(12.0).radius(RADII.pill).fill(p.control));
            col()
                .role("status")
                .label("Loading entry")
                .w_full()
                .py(8.0)
                .gap(8.0)
                .child(bar(el().w(160.0)))
                .child(bar(el().w_full()))
                .child(bar(el().w_frac(0.8)))
        }
        OpenWorkEvidenceRead::Failed => {
            let again = Button::new("ow-evidence-again", "Try again")
                .size(Size::Small)
                .on_press(press(BotOpenWorkAction::RetryEvidence))
                .build(p, t);
            failure("ow-evidence-failed", "Aiden couldn’t load this entry.", again, p, t)
        }
        OpenWorkEvidenceRead::Gone => text("This entry is no longer available.").font(t.regular).color(p.text).wrap(),
        OpenWorkEvidenceRead::Entry(entry) => {
            title = &entry.title;
            let shown = if entry.text.is_empty() { "This entry has no text." } else { &entry.text };
            let mut body = col()
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(text(shown.to_owned()).font(t.regular).color(p.text).wrap().selectable(true));
            if entry.truncated {
                body =
                    body.child(text("An excerpt of the original entry is shown.").font(t.small).color(p.text3).wrap());
            }
            body
        }
    };
    let mut shell = DialogState::new();
    shell.opener = Some(format!("ow-ev-{}-{}", evidence.item_id, evidence.kind));
    let close = Button::new("ow-evidence-close", "Close").on_press(press(BotOpenWorkAction::CloseEvidence)).build(p, t);
    Some(dialog(
        DialogFrame {
            key: "ow-evidence-dialog",
            title,
            description: None,
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &shell,
        body,
        Some(close),
        press(BotOpenWorkAction::CloseEvidence),
        m,
        p,
        t,
    ))
}
