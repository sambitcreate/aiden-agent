//! "When something happens": a row per event routine, its link once, and the editor in the same card.

use std::rc::Rc;

use aiden_bots::routine_label::{ROUTINE_LINK_OFF_DESCRIPTION, routine_link_description};
use aiden_icons::lucide;
use aiden_shared::bots::computer_noun::local_computer_noun_str;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, col, row, text, text_input};

use super::{
    BotEventRoutineAction, BotEventRoutineTrigger, BotEventRoutineView, EventRoutineDraft, EventRoutineEditorChange,
    EventRoutineEditorEdits, EventRoutineKind, WatchLineTone, bot_event_routine_label,
};
use crate::ActionCallback;
use crate::panel_fields::{PanelLook, SelectAccess, SelectField, entry, filled, group, radio, select, stacked, words};
use crate::routines::model_button;

/// `WATCH_INTERVALS`.
const WATCH_INTERVALS: [u32; 6] = [5, 15, 30, 60, 360, 1_440];

/// A link routine's link, shown once; none while remote access is off.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventRoutineLink {
    pub routine_id: String,
    pub url: Option<String>,
}

/// `BotEventRoutines` props.
pub struct EventRoutinesProps<'a, S> {
    pub bot_name: &'a str,
    pub routines: &'a [BotEventRoutineView],
    pub draft: Option<&'a EventRoutineDraft>,
    pub link: Option<&'a EventRoutineLink>,
    pub saving: bool,
    pub now: i64,
    /// `darwin`, `linux` or `win32`.
    pub platform: Option<&'a str>,
    pub edits: (&'a EventRoutineEditorEdits, fn(&mut S) -> &mut EventRoutineEditorEdits),
    pub select: SelectAccess<'a, S>,
}

/// What the rows and the editor report.
pub struct EventRoutinesHandlers<S> {
    pub on_action: ActionCallback<S, BotEventRoutineAction>,
    pub on_change: ActionCallback<S, EventRoutineEditorChange>,
    pub on_copy_link: ActionCallback<S, String>,
    /// "Model": the routine's id and name.
    pub on_model: ActionCallback<S, (String, String)>,
}

/// `BotEventRoutines`.
pub fn bot_event_routines_view<S: 'static>(
    props: &EventRoutinesProps<'_, S>,
    handlers: &EventRoutinesHandlers<S>,
    look: PanelLook<'_>,
) -> El {
    let PanelLook { p, t, .. } = look;
    let mut rows: Vec<El> = props.routines.iter().map(|routine| routine_row(routine, props, handlers, look)).collect();
    if let Some(link) = props.link {
        rows.push(link_row(link, props, handlers, look));
    }
    rows.push(match props.draft {
        Some(draft) => {
            let title = if draft.editing_id.is_some() { "Edit routine" } else { "New routine" };
            filled("er-form", title, None, Form { props, handlers, look }.view(draft), p, t)
        }
        None => {
            let add = handlers.on_action.clone();
            let label = if props.routines.is_empty() {
                "Run a routine when a file changes, a link is called or a page changes"
            } else {
                "Add another"
            };
            let add = Button::new("er-open-add", "Add")
                .size(Size::Small)
                .icon(&lucide::PLUS)
                .on_press(move |s: &mut S, _tx| add(s, BotEventRoutineAction::OpenAdd))
                .build(p, t);
            stacked("er-add-row", label, None, add, p, t)
        }
    });
    group("bot-event-routines", "When something happens", None, rows, p, t)
}

/// A small button that carries only a picture or a quiet word.
fn quiet<S: 'static>(
    key: String,
    name: &str,
    on_action: &ActionCallback<S, BotEventRoutineAction>,
    action: BotEventRoutineAction,
) -> Button<S> {
    let on_action = on_action.clone();
    Button::new(key, "")
        .aria_label(name)
        .size(Size::Small)
        .variant(Variant::Transparent)
        .on_press(move |s: &mut S, _tx| on_action(s, action.clone()))
}

fn routine_row<S: 'static>(
    routine: &BotEventRoutineView,
    props: &EventRoutinesProps<'_, S>,
    handlers: &EventRoutinesHandlers<S>,
    PanelLook { p, t, .. }: PanelLook<'_>,
) -> El {
    let (id, name, act) = (&routine.id, &routine.name, &handlers.on_action);
    let toggle = {
        let (act, id, enabled) = (act.clone(), id.clone(), !routine.enabled);
        switch(
            &format!("er-switch-{id}"),
            &format!("{name} on"),
            routine.enabled,
            move |s: &mut S| act(s, BotEventRoutineAction::ToggleEnabled { id: id.clone(), enabled }),
            p,
        )
    };
    let new_link = matches!(routine.trigger, BotEventRoutineTrigger::Webhook).then(|| {
        let (act, id) = (act.clone(), id.clone());
        Button::new(format!("er-rotate-{id}"), "New link")
            .aria_label(format!("New link for {name}"))
            .size(Size::Small)
            .variant(Variant::Transparent)
            .on_press(move |s: &mut S, _tx| act(s, BotEventRoutineAction::RotateLink(id.clone())))
            .build(p, t)
    });
    let edit = matches!(routine.trigger, BotEventRoutineTrigger::Watch { .. }).then(|| {
        quiet(format!("er-edit-{id}"), &format!("Edit {name}"), act, BotEventRoutineAction::OpenEdit(id.clone()))
            .icon(&lucide::PENCIL)
            .icon_only()
            .build(p, t)
    });
    let remove =
        quiet(format!("er-remove-{id}"), &format!("Remove {name}"), act, BotEventRoutineAction::Remove(id.clone()))
            .icon(&lucide::TRASH_2)
            .icon_only()
            .build(p, t);
    let controls = row()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap(8.0)
        .child(toggle)
        .children(new_link)
        .children(edit)
        .child(model_button(format!("er-model-{id}"), id, name, &handlers.on_model, p, t))
        .child(remove);
    let when = bot_event_routine_label(&routine.trigger);
    let line = routine.watch_line(props.bot_name, props.now);
    let words = col()
        .grow(1.0)
        .w(0.0)
        .min_w(0.0)
        .child(text(name.clone()).font(t.strong_plain).color(p.text).wrap())
        .child(text(when).font(t.small).color(p.text2).wrap().mt(2.0))
        .children(line.map(|line| {
            let ink = if line.tone == WatchLineTone::Error { p.status(Tone::Red).ink } else { p.text3 };
            text(line.text).font(t.small).color(ink).wrap().mt(2.0)
        }));
    row()
        .key(format!("er-row-{id}"))
        .role("group")
        .label(name.clone())
        .w_full()
        .min_w(0.0)
        .min_h(64.0)
        .items_center()
        .gap(16.0)
        .px(aiden_theme::generated::SETTINGS.row_inset)
        .py(12.0)
        .child(words)
        .child(controls.max_w(300.0))
}

fn link_row<S: 'static>(
    link: &EventRoutineLink,
    props: &EventRoutinesProps<'_, S>,
    handlers: &EventRoutinesHandlers<S>,
    PanelLook { p, t, .. }: PanelLook<'_>,
) -> El {
    let named = props.routines.iter().find(|routine| routine.id == link.routine_id);
    let label = named.map_or_else(|| "The routine's link".to_owned(), |routine| format!("{}'s link", routine.name));
    let Some(url) = &link.url else {
        return words("er-webhook-link", &label, Some(ROUTINE_LINK_OFF_DESCRIPTION), p, t);
    };
    let (copy, url) = (handlers.on_copy_link.clone(), url.clone());
    let copy = Button::new("er-copy-link", "Copy link")
        .size(Size::Small)
        .icon(&lucide::COPY)
        .on_press(move |s: &mut S, _tx| copy(s, url.clone()))
        .build(p, t);
    stacked("er-webhook-link", &label, Some(&routine_link_description(props.platform)), copy, p, t)
}

struct Form<'a, S> {
    props: &'a EventRoutinesProps<'a, S>,
    handlers: &'a EventRoutinesHandlers<S>,
    look: PanelLook<'a>,
}

/// One text field of the form.
struct Field {
    key: &'static str,
    label: &'static str,
    placeholder: String,
    of: fn(&mut EventRoutineEditorEdits) -> &mut TextEdit,
    change: fn(String) -> EventRoutineEditorChange,
}

impl<S: 'static> Form<'_, S> {
    fn field(&self, field: Field, edit: &TextEdit, lines: f32) -> El {
        let PanelLook { p, t, .. } = self.look;
        let (access, of, change) = (self.props.edits.1, field.of, field.change);
        let on_change = self.handlers.on_change.clone();
        let mut input = text_input(edit, t.regular)
            .key(field.key)
            .label(field.label)
            .placeholder(field.placeholder, p.text2)
            .caret(p.text, p.list_selection)
            .on_edit(move |s: &mut S| of(access(s)))
            .on_input_change(move |s: &mut S, _tx| {
                let typed = of(access(s)).text.clone();
                on_change(s, change(typed));
            });
        if lines <= 1.0 {
            input = input.single_line();
        }
        entry(input, lines, p, t)
    }

    fn note(&self, words: impl Into<String>, wrong: bool) -> El {
        let PanelLook { p, t, .. } = self.look;
        let ink = if wrong { p.status(Tone::Red).ink } else { p.text3 };
        text(words.into()).font(t.small).color(ink).wrap().w_full().min_w(0.0)
    }

    fn choice(&self, key: &str, label: &str, checked: bool, change: EventRoutineEditorChange) -> El {
        let on_change = self.handlers.on_change.clone();
        radio(key, label, checked, move |s: &mut S| on_change(s, change.clone()), self.look.p, self.look.t)
    }

    fn view(&self, draft: &EventRoutineDraft) -> El {
        let PanelLook { p, t, .. } = self.look;
        let edits = self.props.edits.0;
        let name = Field {
            key: "er-name",
            label: "Routine name",
            placeholder: "Name".to_owned(),
            of: |edits| &mut edits.name,
            change: EventRoutineEditorChange::Name,
        };
        let prompt = Field {
            key: "er-prompt",
            label: "What to do",
            placeholder: format!("What {} should do", self.props.bot_name),
            of: |edits| &mut edits.prompt,
            change: EventRoutineEditorChange::Prompt,
        };
        let mut form = col().w_full().min_w(0.0).gap(12.0).child(self.field(name, &edits.name, 1.0)).child(self.field(
            prompt,
            &edits.prompt,
            2.0,
        ));
        if draft.editing_id.is_none() {
            let kinds = [
                (EventRoutineKind::FileChange, "er-kind-file", "Files change in a folder"),
                (EventRoutineKind::Webhook, "er-kind-link", "Its link is called"),
                (EventRoutineKind::Watch, "er-kind-watch", "A page or script gives a new answer"),
            ];
            let kinds = kinds.map(|(kind, key, label)| {
                self.choice(key, label, draft.kind == kind, EventRoutineEditorChange::Kind(kind))
            });
            form =
                form.child(col().role("radiogroup").label("Starts when").w_full().min_w(0.0).gap(8.0).children(kinds));
        }
        if draft.kind == EventRoutineKind::FileChange {
            let folder = Field {
                key: "er-folder",
                label: "Folder inside the Bot's folder",
                placeholder: "Folder, for example Inbox".to_owned(),
                of: |edits| &mut edits.folder,
                change: EventRoutineEditorChange::Folder,
            };
            form = form.child(self.field(folder, &edits.folder, 1.0));
        }
        if draft.kind == EventRoutineKind::Watch {
            let watch = self.watch(draft);
            form = form.child(if draft.editing_id.is_some() { watch } else { watch.pl(24.0) });
        }
        let (cancel, submit) = (self.handlers.on_action.clone(), self.handlers.on_action.clone());
        let saving = self.props.saving;
        let submit_label = match (draft.editing_id.is_some(), saving) {
            (true, false) => "Save",
            (true, true) => "Saving…",
            (false, false) => "Add routine",
            (false, true) => "Adding…",
        };
        form.child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    Button::new("er-cancel", "Cancel")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cancel(s, BotEventRoutineAction::CancelEditor))
                        .build(p, t),
                )
                .child(
                    Button::new("er-submit", submit_label)
                        .size(Size::Small)
                        .variant(Variant::Accent)
                        .disabled(saving || !draft.can_submit())
                        .on_press(move |s: &mut S, _tx| submit(s, BotEventRoutineAction::Submit))
                        .build(p, t),
                ),
        )
    }

    /// What a watch checks, and how often.
    fn watch(&self, draft: &EventRoutineDraft) -> El {
        let PanelLook { p, t, .. } = self.look;
        let edits = self.props.edits.0;
        let sources =
            [(false, "er-source-url", "A web address"), (true, "er-source-script", "A script in the Bot’s folder")]
                .map(|(script, key, label)| {
                    self.choice(
                        key,
                        label,
                        draft.watch_is_script == script,
                        EventRoutineEditorChange::WatchIsScript(script),
                    )
                });
        let sources =
            row().role("radiogroup").label("What to check").w_full().min_w(0.0).flex_wrap().gap(16.0).children(sources);
        let mut form = col().w_full().min_w(0.0).gap(12.0).child(sources);
        if draft.watch_is_script {
            let script = Field {
                key: "er-watch-script",
                label: "Script inside the Bot's folder",
                placeholder: "scripts/check-build.sh".to_owned(),
                of: |edits| &mut edits.watch_script,
                change: EventRoutineEditorChange::WatchScript,
            };
            let note = "Runs in the Bot’s folder for up to a minute. What it prints is compared with last time.";
            form = form.child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .child(self.field(script, &edits.watch_script, 1.0))
                    .child(self.note(note, false)),
            );
        } else {
            let url = Field {
                key: "er-watch-url",
                label: "Address to check",
                placeholder: "https://status.example.com/api".to_owned(),
                of: |edits| &mut edits.watch_url,
                change: EventRoutineEditorChange::WatchUrl,
            };
            let wrong = draft.url_error(local_computer_noun_str(self.props.platform));
            let note = match &wrong {
                Some(wrong) => self.note(wrong.clone(), true),
                None => self.note(
                    "Read with no sign-in or cookies, and never redirected: use the address the page ends up at.",
                    false,
                ),
            };
            form = form
                .child(col().w_full().min_w(0.0).gap(4.0).child(self.field(url, &edits.watch_url, 1.0)).child(note));
            if draft.shows_private_approval_switch() {
                form = form.child(self.approval(draft));
            }
        }
        let on_change = self.handlers.on_change.clone();
        let mut intervals = WATCH_INTERVALS.to_vec();
        if !intervals.contains(&draft.every_minutes) {
            intervals.push(draft.every_minutes);
            intervals.sort_unstable();
        }
        let every = select(
            SelectField {
                key: "er-every-minutes",
                label: "Check every",
                value: &draft.every_minutes.to_string(),
                choices: intervals.into_iter().map(|minutes| (minutes.to_string(), interval_option(minutes))).collect(),
                small: true,
                ..Default::default()
            },
            self.props.select,
            Rc::new(move |s: &mut S, id: &str| {
                if let Ok(minutes) = id.parse() {
                    on_change(s, EventRoutineEditorChange::EveryMinutes(minutes));
                }
            }),
            self.look,
        );
        form.child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(text("Check every").font(t.small_strong_plain).color(p.text).a11y_hidden())
                .child(every.w(144.0)),
        )
        .child(self.note(
            format!(
                "A check doesn’t use the model. {} runs only when the answer differs from the last check.",
                self.props.bot_name
            ),
            false,
        ))
    }

    fn approval(&self, draft: &EventRoutineDraft) -> El {
        let PanelLook { p, t, .. } = self.look;
        let (act, next) = (self.handlers.on_action.clone(), !draft.approve_owner_url);
        let allow = switch(
            "er-approve-private-switch",
            "Allow local or private network",
            draft.approve_owner_url,
            move |s: &mut S| act(s, BotEventRoutineAction::ToggleApproveOwnerUrl(next)),
            p,
        );
        let about = "Approve this address if you chose it yourself. Otherwise it only checks public web addresses.";
        let words = col()
            .grow(1.0)
            .w(0.0)
            .min_w(0.0)
            .gap(2.0)
            .child(text("Allow local or private network").font(t.small_strong_plain).color(p.text).wrap().a11y_hidden())
            .child(self.note(about, false));
        row().w_full().min_w(0.0).gap(12.0).child(words).child(allow)
    }
}

/// "15 minutes", "1 hour", "6 hours", "1 day" (`intervalOption`).
fn interval_option(minutes: u32) -> String {
    let (count, word) = match minutes {
        minutes if minutes.is_multiple_of(1_440) => (minutes / 1_440, "day"),
        minutes if minutes.is_multiple_of(60) => (minutes / 60, "hour"),
        minutes => (minutes, "minute"),
    };
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}
