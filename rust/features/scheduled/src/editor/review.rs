//! The editor's review step, its footer, and the dialog around both.

use aiden_schedule::trigger::{ScheduledTaskTrigger, ScheduledTaskWatchSource, format_scheduled_task_trigger_label};
use aiden_schedule::types::{ScheduledTaskMode, ScheduledTaskPermission};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{DialogActions, DialogFrame, DialogLayer, DialogSize, dialog, dialog_footer};
use aiden_ui::components::settings::{Chrome, FieldLayout, field_set};
use rune::{El, Tx, col, el, row, text};

use super::controls::MENUS;
use super::controls::{red_callout, row_field};
use super::form::edit_form;
use super::schedule::preview_for;
use super::validation::editor_valid;
use super::{EDITOR_KEY, ScheduledEditorState};
use crate::host::{ScheduledLook, ScheduledViewHost};
use crate::task_view::{
    format_expiry_label, format_one_shot_schedule, format_schedule, scheduled_task_mcp_server_choices,
};

fn review_body<H: ScheduledViewHost>(host: &H, ed: &ScheduledEditorState, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.scheduled_view_state();
    let d = ed.effective();
    let trigger = d.trigger.clone().flatten();
    let selected = d.mcp_server_ids.clone().unwrap_or_default();
    let choices = scheduled_task_mcp_server_choices(&st.mcp_servers, &selected);
    let local = aiden_schedule::tz::system_timezone();
    let zone = d.timezone.as_deref().unwrap_or(&local);
    let when = match &trigger {
        Some(t @ ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { .. }, .. }) => {
            match &ed.script_label {
                Some(label) => format!("{} ({label})", format_scheduled_task_trigger_label(t)),
                None => format_scheduled_task_trigger_label(t),
            }
        }
        Some(t) => format_scheduled_task_trigger_label(t),
        None => match d.run_at.flatten() {
            Some(at) => format_one_shot_schedule(at, zone),
            None => format_schedule(&d.cron, zone),
        },
    };
    let mut when = vec![when];
    if trigger.is_none() && d.precheck.as_ref().is_some_and(Option::is_some) {
        when.push("JS pre-check".to_owned());
    }
    if let Some(at) = d.expires_at.flatten() {
        when.push(format_expiry_label(at, zone));
    }
    let when = when.join(" · ");
    let what = if d.mode == Some(ScheduledTaskMode::Script) {
        ed.script_label.clone().or(d.script.clone()).unwrap_or_default()
    } else {
        d.prompt.clone().unwrap_or_default()
    };
    let workspace = d
        .workspace_id
        .as_ref()
        .and_then(|id| st.workspaces.iter().find(|w| &w.id == id))
        .map_or("No selected workspace".to_owned(), |w| w.name.clone());
    let connectors = if selected.is_empty() {
        "No connections".to_owned()
    } else {
        selected
            .iter()
            .map(|id| {
                choices
                    .visible_mcp_servers
                    .iter()
                    .find(|s| &s.id == id)
                    .map_or("Unavailable connection".to_owned(), |s| s.name.clone())
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let full = d.permission == Some(ScheduledTaskPermission::Full);
    let mut rows = vec![
        row_field(
            "sched-review-name",
            &d.name,
            Some(&when),
            row().w_full().child(
                Button::<H>::new("sched-review-edit", "Edit choices")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .on_press(|h, _| h.scheduled_editor_back_to_edit())
                    .build(p, t),
            ),
            FieldLayout::Split,
            look,
        ),
        row_field(
            "sched-review-what",
            "What Aiden will do",
            None,
            text(what).font(t.regular).color(p.text).wrap(),
            FieldLayout::Vertical,
            look,
        ),
        row_field(
            "sched-review-access",
            "Access",
            None,
            col()
                .child(
                    text(if full {
                        "Full access · Runs without asking you each time."
                    } else {
                        "Read-only · Can inspect information without making changes."
                    })
                    .font(t.regular)
                    .color(p.text)
                    .wrap(),
                )
                .child(
                    text(format!(
                        "{workspace} · {connectors} · Web search {}",
                        if d.web_search_enabled.unwrap_or(false) { "on" } else { "off" }
                    ))
                    .font(t.regular)
                    .color(p.text2)
                    .wrap(),
                ),
            FieldLayout::Vertical,
            look,
        ),
    ];
    if ed.script_to_prepare().is_some() {
        rows.push(
            text("Edits to this file take effect on the next run. Replacing the file requires review again. Aiden credentials are withheld; tooling environment variables remain available.")
                .key("sched-review-script-note")
                .font(t.regular)
                .color(p.text2)
                .wrap()
                .px(16.0)
                .py(12.0),
        );
    }
    let results = match &ed.posts_in_chat_title {
        Some(title) => format!("Results appear in “{title}”."),
        None => "Results appear in the task’s chat.".to_owned(),
    };
    rows.push(row_field(
        "sched-review-awake",
        "Keep this device awake",
        None,
        text(format!("Aiden must be open on this device for the task to run. {results}"))
            .font(t.regular)
            .color(p.text2)
            .wrap(),
        FieldLayout::Vertical,
        look,
    ));
    if let Some(err) = &ed.save_error {
        rows.push(red_callout(err, look).role("alert").label(err.clone()).mx(16.0).mb(12.0));
    }
    field_set("sched-review", "Review your task", None, rows, Chrome::Default, p, t)
}

/// Enter in one of the editor's single-line fields: the footer's action, only while it is enabled.
pub(super) fn editor_submit<H: ScheduledViewHost>(h: &mut H, _tx: &mut Tx) {
    let st = h.scheduled_view_state();
    let Some(ed) = st.editor.as_ref() else { return };
    let preview = preview_for(&*h, &ed.effective());
    let valid = editor_valid(ed, st, preview.as_ref().err().map(String::as_str), h.scheduled_now_ms());
    if valid && !ed.preparing_script && !ed.saving && !st.busy {
        editor_confirm(h);
    }
}

/// The editor footer's action: Review task, then Create/Save task.
fn editor_confirm<H: ScheduledViewHost>(h: &mut H) {
    let reviewing = h.scheduled_view_state().editor.as_ref().is_some_and(|ed| ed.reviewing);
    if reviewing {
        if let Some(ed) = h.scheduled_view_state_mut().editor.as_mut() {
            ed.save_error = None;
        }
        h.scheduled_editor_save();
    } else {
        h.scheduled_editor_review();
    }
}

/// Render the editor dialog (`ScheduledTaskEditor`), or nothing while closed.
pub fn render_scheduled_task_editor<H: ScheduledViewHost>(host: &H, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.scheduled_view_state();
    let Some(ed) = st.editor.as_ref() else {
        return el();
    };
    let d = ed.effective();
    let preview = preview_for(host, &d);
    let valid = editor_valid(ed, st, preview.as_ref().err().map(String::as_str), host.scheduled_now_ms());
    let editing = d.id.is_some();
    let confirm = if ed.reviewing { if editing { "Save task" } else { "Create task" } } else { "Review task" };
    let body = if ed.reviewing { review_body(host, ed, look) } else { edit_form(host, ed, look) };
    // NOTE S-final2: `submitOnEnter` (`shouldSubmitDialogOnEnter`): Enter in a single-line field
    // (each field's `on_submit`, [`editor_submit`]), or Mod+Enter on a focused control in the
    // dialog, runs the footer's action while it is enabled. Plain Enter stays the focused button's
    // or select's; Shift/Alt+Enter never submit. Rune keeps every key typed into the prompt's
    // textarea, so Mod+Enter there is the field's (React submits it).
    let can_confirm = valid && !ed.preparing_script && !ed.saving && !st.busy;
    let body = body.on_key(move |h: &mut H, key: &rune::KeyEvent, _tx: &mut Tx| {
        if key.key != rune::Key::Enter || !key.mods.cmd || key.mods.shift || key.mods.alt || !can_confirm {
            return false;
        }
        editor_confirm(h);
        true
    });
    let mut state = ed.dialog.clone();
    state.busy = ed.saving || st.busy;
    let footer = dialog_footer(
        DialogActions {
            key: EDITOR_KEY,
            cancel_label: None,
            confirm_label: Some(confirm),
            confirm_hidden: false,
            confirm_disabled: !valid || ed.preparing_script,
            confirm_destructive: false,
            on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| h.scheduled_editor_close()),
            on_confirm: Box::new(|h: &mut H, _tx: &mut Tx| editor_confirm(h)),
        },
        &state,
        p,
        t,
    );
    dialog(
        DialogFrame {
            key: EDITOR_KEY,
            title: if editing { "Edit scheduled task" } else { "Create scheduled task" },
            description: Some("Aiden runs this task on your device while the app is open."),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport: look.viewport,
        },
        &state,
        body,
        Some(footer),
        |h: &mut H, _tx: &mut Tx| h.scheduled_editor_close(),
        &look.m,
        p,
        t,
    )
    .overlay_target(MENUS)
}
