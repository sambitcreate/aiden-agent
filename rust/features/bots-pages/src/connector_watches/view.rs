//! "Connected-app watches": a field per watch, the editor in the same card, and the question before
//! one is removed.

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_shared::bots::computer_noun::local_computer_noun_str;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use rune::{El, TextEdit, col, row, text, text_input};

use super::{
    BotConnectorWatchView, BotConnectorWatchesState, ConnectorWatchAction, ConnectorWatchDraft, ConnectorWatchEdit,
    ConnectorWatchEdits, PendingConnectorWatchOp,
};
use crate::ActionCallback;
use crate::panel_fields::{
    Ask, PanelLook, SelectAccess, SelectField, ask, entry, failure, filled, group, loading_row, select, stacked, words,
};
use crate::routines::model_button;

/// `BotConnectorWatches` props.
pub struct ConnectorWatchesProps<'a, S> {
    pub bot_name: &'a str,
    pub state: &'a BotConnectorWatchesState,
    /// A change whose outcome isn't known yet; nothing else can be asked for.
    pub pending: Option<&'a PendingConnectorWatchOp>,
    /// A change is being saved, or the list after it isn't read yet: what is shown is out of date.
    pub busy: bool,
    pub loading: bool,
    /// `darwin`, `linux` or `win32`.
    pub platform: Option<&'a str>,
    pub edits: (&'a ConnectorWatchEdits, fn(&mut S) -> &mut ConnectorWatchEdits),
    pub select: SelectAccess<'a, S>,
}

/// What the rows and the editor report.
pub struct ConnectorWatchesHandlers<S> {
    pub on_action: ActionCallback<S, ConnectorWatchAction>,
    pub on_edit: ActionCallback<S, ConnectorWatchEdit>,
}

/// `BotConnectorWatches`.
pub fn bot_connector_watches_view<S: 'static>(
    props: &ConnectorWatchesProps<'_, S>,
    handlers: &ConnectorWatchesHandlers<S>,
    look: PanelLook<'_>,
) -> El {
    let PanelLook { p, t, .. } = look;
    let view = View { props, handlers, look };
    let state = props.state;
    let computer = local_computer_noun_str(props.platform);
    let about = format!(
        "Checks continue away from the Bots screen while this {computer} is awake. Connect and grant the app in this Bot’s Access settings first."
    );
    let mut rows = vec![words("cw-about", "Watch while Aiden is running", Some(&about), p, t)];
    if let Some(error) = &state.error {
        let refresh = view.button("cw-refresh", "Refresh watches", ConnectorWatchAction::Refresh).build(p, t);
        rows.push(filled(
            "cw-error-row",
            "Watch needs attention",
            None,
            failure("cw-error", error, refresh, p, t),
            p,
            t,
        ));
    }
    if let Some(notice) = &state.notice {
        rows.push(words("cw-notice", notice, None, p, t).role("status"));
    }
    if props.pending.is_some() {
        let about = "The original request is saved on this device. Retry it to confirm the outcome before making another change.";
        let retry = view
            .button("cw-retry-pending", "Retry same request", ConnectorWatchAction::RetryPending)
            .disabled(props.busy)
            .build(p, t);
        rows.push(filled("cw-pending", "Change waiting for confirmation", Some(about), row().child(retry), p, t));
    }
    if let Some(conflict) = state.draft.as_ref().and_then(|draft| draft.conflict_watch.as_ref()) {
        rows.push(view.conflict(conflict));
    }
    if props.loading && state.error.is_none() {
        rows.push(loading_row("cw-loading", "Loading watches", p));
    } else if !state.supported {
        let why =
            state.unavailable_reason.as_deref().unwrap_or("Connected-app watches are not available on this host.");
        rows.push(words("cw-unavailable", "Watches unavailable", Some(why), p, t));
    }
    rows.extend(state.watches.iter().map(|watch| view.watch(watch)));
    let ready = state.supported && !props.loading;
    if ready && state.watches.is_empty() && state.draft.is_none() {
        let about = "Choose a mailbox or calendar and tell your Bot what to do when something meaningful changes.";
        rows.push(words("cw-none", "No connected-app watches", Some(about), p, t));
    }
    if let Some(draft) = &state.draft {
        let title = if draft.editing_id.is_some() { "Edit connected-app watch" } else { "New connected-app watch" };
        rows.push(filled("cw-form", title, None, view.form(draft), p, t));
    }
    if state.preview_meta.is_some() || !state.preview.is_empty() {
        let about = state.preview_meta.as_ref().map(super::BotConnectorWatchPreviewMeta::description);
        let list = col().role("list").w_full().min_w(0.0).gap(4.0).children(
            state.preview.iter().map(|line| text(line.clone()).role("listitem").font(t.small).color(p.text2).wrap()),
        );
        rows.push(filled("cw-preview", "Test check result", about.as_deref(), list, p, t));
    }
    if ready && state.draft.is_none() {
        let add = view.button("cw-open-add", "Add watch", ConnectorWatchAction::OpenAdd);
        let add = add.icon(&lucide::PLUS).disabled(view.frozen()).build(p, t);
        rows.push(stacked("cw-add-row", "Add a connected-app watch", None, add, p, t));
    }
    group("bot-connector-watches", "Connected-app watches", None, rows, p, t)
}

struct View<'a, S> {
    props: &'a ConnectorWatchesProps<'a, S>,
    handlers: &'a ConnectorWatchesHandlers<S>,
    look: PanelLook<'a>,
}

/// One text field of the form.
struct Field {
    key: &'static str,
    role: &'static str,
    label: &'static str,
    placeholder: String,
    of: fn(&mut ConnectorWatchEdits) -> &mut TextEdit,
    change: fn(String) -> ConnectorWatchEdit,
}

impl<S: 'static> View<'_, S> {
    /// `disabled` (`bot-connector-watches.tsx:345`).
    fn frozen(&self) -> bool {
        self.props.busy || self.props.pending.is_some()
    }

    fn button(&self, key: impl Into<String>, label: &str, action: ConnectorWatchAction) -> Button<S> {
        let on_action = self.handlers.on_action.clone();
        Button::new(key.into(), label).size(Size::Small).on_press(move |s: &mut S, _tx| on_action(s, action.clone()))
    }

    fn quiet(&self, key: String, label: &str, action: ConnectorWatchAction) -> Button<S> {
        self.button(key, label, action).variant(Variant::Transparent).disabled(self.frozen())
    }

    fn watch(&self, watch: &BotConnectorWatchView) -> El {
        let PanelLook { p, t, .. } = self.look;
        let (id, name) = (&watch.id, &watch.name);
        let (on_action, toggled, enabled) = (self.handlers.on_action.clone(), id.clone(), !watch.enabled);
        let toggle = switch(
            &format!("cw-switch-{id}"),
            &format!("{name} on"),
            watch.enabled,
            move |s: &mut S| on_action(s, ConnectorWatchAction::ToggleEnabled { id: toggled.clone(), enabled }),
            p,
        );
        let toggle = if self.frozen() { toggle.disabled(true) } else { toggle };
        let on_model = self.handlers.on_action.clone();
        let on_model: ActionCallback<S, (String, String)> =
            Rc::new(move |s: &mut S, (id, _)| on_model(s, ConnectorWatchAction::OpenModel(id)));
        let model = model_button(format!("cw-model-{id}"), id, name, &on_model, p, t);
        let edit = self
            .quiet(format!("cw-edit-{id}"), "", ConnectorWatchAction::OpenEdit(id.clone()))
            .aria_label(format!("Edit watch {name}"))
            .icon(&lucide::PENCIL)
            .icon_only();
        let remove = self
            .quiet(format!("cw-remove-{id}"), "", ConnectorWatchAction::RequestRemove(id.clone()))
            .aria_label(format!("Remove watch {name}"))
            .icon(&lucide::TRASH_2)
            .icon_only();
        let actions = row()
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_center()
            .gap(8.0)
            .child(toggle)
            .child(
                self.quiet(
                    format!("cw-test-{id}"),
                    &format!("Test {name}"),
                    ConnectorWatchAction::TestWatch(id.clone()),
                )
                .build(p, t),
            )
            .child(
                self.quiet(
                    format!("cw-run-{id}"),
                    &format!("Run {name} now"),
                    ConnectorWatchAction::RunNow(id.clone()),
                )
                .build(p, t),
            )
            .child(if self.frozen() { model.disabled(true) } else { model })
            .child(edit.build(p, t))
            .child(remove.build(p, t));
        let small = |line: String| text(line).font(t.small).color(p.text2).wrap().mt(2.0);
        let about = col()
            .w_full()
            .min_w(0.0)
            .child(text(name.clone()).font(t.strong_plain).color(p.text).wrap())
            .children(watch.source.display_line().map(|line| small(line).key(format!("cw-source-line-{id}"))))
            .child(small(watch.schedule_status_line_at(self.props.state.now_ms)).key(format!("cw-status-{id}")));
        filled(&format!("cw-row-{id}"), "", None, col().gap(12.0).child(about).child(actions), p, t).label(name.clone())
    }

    fn conflict(&self, conflict: &BotConnectorWatchView) -> El {
        let PanelLook { p, t, .. } = self.look;
        let saved = [&conflict.name, &conflict.source.account_label, &conflict.source.resource_label];
        let saved: Vec<&str> = saved.into_iter().map(|part| part.trim()).filter(|part| !part.is_empty()).collect();
        let about = format!("Latest saved version: {}", saved.join(" · "));
        let keep = self
            .button("cw-keep-edits", "Keep my edits against this version", ConnectorWatchAction::KeepEditsAgainstNewer)
            .disabled(self.frozen());
        let load = self.quiet("cw-load-saved".to_owned(), "Load saved version", ConnectorWatchAction::LoadSavedVersion);
        let choices = col()
            .items_start()
            .gap(8.0)
            .child(text(conflict.prompt.clone()).font(t.small).color(p.text).wrap())
            .child(keep.build(p, t))
            .child(load.build(p, t));
        filled("cw-conflict", "Watch changed elsewhere", Some(&about), choices, p, t)
    }

    fn field(&self, field: Field, edit: &TextEdit, lines: f32) -> El {
        let PanelLook { p, t, .. } = self.look;
        let (access, of, change) = (self.props.edits.1, field.of, field.change);
        let on_edit = self.handlers.on_edit.clone();
        let mut input = text_input(edit, t.regular)
            .key(field.key)
            .role(field.role)
            .label(field.label)
            .placeholder(field.placeholder, p.text2)
            .caret(p.text, p.list_selection)
            .disabled(self.frozen())
            .on_edit(move |s: &mut S| of(access(s)))
            .on_input_change(move |s: &mut S, _tx| {
                let typed = of(access(s)).text.clone();
                on_edit(s, change(typed));
            });
        if lines <= 1.0 {
            input = input.single_line();
        }
        entry(input, lines, p, t)
    }

    fn label(&self, words: &'static str) -> El {
        text(words).font(self.look.t.regular).color(self.look.p.text).a11y_hidden()
    }

    fn note(&self, words: impl Into<String>) -> El {
        text(words.into()).font(self.look.t.small).color(self.look.p.text3).wrap().w_full().min_w(0.0)
    }

    fn choose(&self, field: SelectField<'_>, change: impl Fn(&str) -> Option<ConnectorWatchEdit> + 'static) -> El {
        let on_edit = self.handlers.on_edit.clone();
        let field = SelectField { disabled: self.frozen(), ..field };
        let pick = Rc::new(move |s: &mut S, id: &str| {
            if let Some(change) = change(id) {
                on_edit(s, change);
            }
        });
        select(field, self.props.select, pick, self.look).w_full()
    }

    fn form(&self, draft: &ConnectorWatchDraft) -> El {
        let (p, t, edits, state) = (self.look.p, self.look.t, self.props.edits.0, self.props.state);
        let new = draft.editing_id.is_none();
        let name = Field {
            key: "cw-name",
            role: "textbox",
            label: "Watch name",
            placeholder: "Watch name".to_owned(),
            of: |edits| &mut edits.name,
            change: ConnectorWatchEdit::Name,
        };
        let prompt = Field {
            key: "cw-prompt",
            role: "textbox",
            label: "What the Bot should do",
            placeholder: format!("What {} should do when something changes", self.props.bot_name),
            of: |edits| &mut edits.prompt,
            change: ConnectorWatchEdit::Prompt,
        };
        let mut form = col().w_full().min_w(0.0).gap(12.0).child(self.field(name, &edits.name, 1.0)).child(self.field(
            prompt,
            &edits.prompt,
            2.0,
        ));
        if new {
            let closed = |available: bool| if available { "" } else { " — unavailable" };
            let field = SelectField {
                key: "cw-template",
                label: "What to watch",
                value: &draft.template_id,
                choices: state
                    .templates
                    .iter()
                    .map(|item| (item.id.clone(), format!("{}{}", item.label, closed(item.available))))
                    .collect(),
                unavailable: state
                    .templates
                    .iter()
                    .filter(|item| !item.available)
                    .map(|item| item.id.clone())
                    .collect(),
                ..Default::default()
            };
            form = form
                .child(self.label("What to watch"))
                .child(self.choose(field, |id| Some(ConnectorWatchEdit::Template(id.to_owned()))));
            let unavailable = state.templates.iter().filter(|item| !item.available);
            form = form
                .children(unavailable.filter_map(|item| item.unavailable_reason.as_ref()).map(|why| self.note(why)));
        }
        let find = if new { "Find sources" } else { "Find a different source" };
        let find = self.button("cw-discover", find, ConnectorWatchAction::DiscoverSources).disabled(self.frozen());
        form = form.child(find.build(p, t).w_full()).children(self.sources(draft));
        form = if draft.template_id == "calendar_upcoming" { self.calendar(form) } else { self.mail(form, draft) };
        let field = SelectField {
            key: "cw-interval",
            label: "Check every",
            value: &draft.every_minutes.to_string(),
            choices: [15, 30, 60].map(|minutes| (minutes.to_string(), format!("{minutes} minutes"))).to_vec(),
            ..Default::default()
        };
        let every = self.choose(field, |id| id.parse().ok().map(ConnectorWatchEdit::SetInterval));
        let first = if draft.template_id == "calendar_upcoming" {
            "The first Calendar check can report events already in the upcoming window."
        } else {
            "The first successful Mail check records a baseline without waking the Bot."
        };
        form.child(self.label("Check every"))
            .child(every)
            .child(self.note(format!(
                "{first} Test check previews matching metadata without saving that baseline or running the Bot."
            )))
            .child(self.buttons(draft))
    }

    /// "Connected source", once sources were looked for.
    fn sources(&self, draft: &ConnectorWatchDraft) -> Vec<El> {
        let found = &self.props.state.discovered;
        if found.is_empty() {
            return Vec::new();
        }
        let matching = || found.iter().filter(|choice| choice.template_id == draft.template_id);
        let field = SelectField {
            key: "cw-source",
            label: "Connected source",
            value: draft.source_choice_id.as_deref().unwrap_or_default(),
            choices: matching().map(|choice| (choice.id.clone(), choice.display_label())).collect(),
            unavailable: matching().filter(|choice| !choice.available).map(|choice| choice.id.clone()).collect(),
            placeholder: "Choose a source",
            ..Default::default()
        };
        vec![
            self.label("Connected source"),
            self.choose(field, |id| Some(ConnectorWatchEdit::SourceChoice(id.to_owned()))),
        ]
    }

    fn calendar(&self, form: El) -> El {
        let edits = self.props.edits.0;
        let ahead = Field {
            key: "cw-lookahead",
            role: "spinbutton",
            label: "Look ahead (minutes)",
            placeholder: "60".to_owned(),
            of: |edits| &mut edits.look_ahead_minutes,
            change: ConnectorWatchEdit::LookAheadMinutes,
        };
        let zone = Field {
            key: "cw-timezone",
            role: "textbox",
            label: "Time zone",
            placeholder: "UTC".to_owned(),
            of: |edits| &mut edits.timezone,
            change: ConnectorWatchEdit::Timezone,
        };
        form.child(self.label("Look ahead (minutes)"))
            .child(self.field(ahead, &edits.look_ahead_minutes, 1.0))
            .child(self.label("Time zone"))
            .child(self.field(zone, &edits.timezone, 1.0))
    }

    fn mail(&self, form: El, draft: &ConnectorWatchDraft) -> El {
        let (p, edits) = (self.look.p, self.props.edits.0);
        let sender = Field {
            key: "cw-sender",
            role: "textbox",
            label: "Sender filter",
            placeholder: "Sender contains (optional)".to_owned(),
            of: |edits| &mut edits.sender,
            change: ConnectorWatchEdit::Sender,
        };
        let subject = Field {
            key: "cw-subject",
            role: "textbox",
            label: "Subject filter",
            placeholder: "Subject contains (optional)".to_owned(),
            of: |edits| &mut edits.subject,
            change: ConnectorWatchEdit::Subject,
        };
        let (on_edit, next) = (self.handlers.on_edit.clone(), !draft.unread_only);
        let unread = switch(
            "cw-unread",
            "Unread messages only",
            draft.unread_only,
            move |s: &mut S| on_edit(s, ConnectorWatchEdit::SetUnreadOnly(next)),
            p,
        );
        let unread = if self.frozen() { unread.disabled(true) } else { unread };
        form.child(self.field(sender, &edits.sender, 1.0)).child(self.field(subject, &edits.subject, 1.0)).child(
            row()
                .key("cw-unread-row")
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(self.label("Unread messages only"))
                .child(unread),
        )
    }

    fn buttons(&self, draft: &ConnectorWatchDraft) -> El {
        let (p, t, frozen) = (self.look.p, self.look.t, self.frozen());
        let new = draft.editing_id.is_none();
        let save = self
            .button("cw-submit", if new { "Add watch" } else { "Save watch" }, ConnectorWatchAction::Submit)
            .variant(Variant::Accent)
            .disabled(!draft.can_submit(frozen));
        let saved_source = !new && draft.source_choice_id.is_none();
        let test = self
            .button(
                "cw-test",
                if saved_source { "Test saved watch" } else { "Test check" },
                ConnectorWatchAction::TestCheck,
            )
            .disabled(frozen || (new && draft.source_choice_id.is_none()));
        let on_edit = self.handlers.on_edit.clone();
        let cancel = Button::new("cw-cancel", "Cancel")
            .size(Size::Small)
            .variant(Variant::Transparent)
            .disabled(frozen)
            .on_press(move |s: &mut S, _tx| on_edit(s, ConnectorWatchEdit::CancelDraft));
        let buttons = [save, test, cancel].map(|button| button.build(p, t));
        row().w_full().min_w(0.0).flex_wrap().gap(8.0).children(buttons)
    }
}

/// "Remove this watch?", over the whole window.
pub fn bot_connector_watch_remove_dialog<S: 'static>(
    state: &BotConnectorWatchesState,
    busy: bool,
    on_action: &ActionCallback<S, ConnectorWatchAction>,
    viewport: (f32, f32),
    look: PanelLook<'_>,
) -> Option<El> {
    let id = state.confirm_remove_id.as_ref()?;
    let watch = state.watches.iter().find(|watch| watch.id == *id)?;
    let (cancel, confirm) = (on_action.clone(), on_action.clone());
    let source = &watch.source;
    let about = format!("“{}” will stop checking {} · {}.", watch.name, source.provider_label, source.resource_label);
    let question = Ask {
        key: "cw-confirm-remove",
        buttons: "cw-rm",
        title: "Remove this watch?",
        description: &about,
        confirm: "Remove watch",
        destructive: true,
        busy,
        opener: Some(format!("cw-remove-{id}")),
        viewport,
    };
    Some(ask(
        question,
        move |s: &mut S| cancel(s, ConnectorWatchAction::CancelRemove),
        move |s: &mut S| confirm(s, ConnectorWatchAction::ConfirmRemove),
        look,
    ))
}
