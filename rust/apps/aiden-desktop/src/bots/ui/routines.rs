//! A Bot's routines and wake-ups as the person changes them: the editor, the switches, Cancel and
//! Fix with Aiden.

use aiden_feature_bots_pages::chat_pane::BotCard;

use super::*;

pub(in crate::bots) fn handle_routine_editor_change(app: &mut App, change: RoutineEditorChange) {
    if let Some(draft) = &mut app.bots_ui.routine_editor {
        match change {
            RoutineEditorChange::Name(value) => draft.name = value,
            RoutineEditorChange::Prompt(value) => draft.prompt = value,
            RoutineEditorChange::Time(value) => draft.time = value,
            RoutineEditorChange::Date(value) => draft.date = value,
            RoutineEditorChange::Timezone(value) => draft.timezone = value,
            RoutineEditorChange::MonthDay(value) => draft.month_day = value,
            RoutineEditorChange::ApprovedReads(value) => draft.approved_reads = value,
            RoutineEditorChange::Kind(kind) => {
                draft.kind = kind;
                draft.error = None;
            }
            RoutineEditorChange::ToggleDay(day) => draft.toggle_day(day),
        }
    }
    app.sync();
}

pub(super) fn routine_create_payload(bot_id: &str, draft: &RoutineEditorDraft) -> Result<serde_json::Value, String> {
    let schedule = draft.validate()?;
    let reads = draft.approved_read_actions()?;
    let mut payload = serde_json::json!({
        "botId": bot_id,
        "name": draft.name.trim(),
        "schedule": schedule,
        "prompt": draft.prompt.trim(),
    });
    let timezone = draft.timezone.trim();
    if !timezone.is_empty() {
        payload["timezone"] = serde_json::json!(timezone);
    }
    if draft.had_approved_reads || !reads.is_empty() {
        payload["approvedReadActions"] = serde_json::json!(reads);
    }
    Ok(payload)
}

pub(super) fn routine_update_payload(bot_id: &str, draft: &RoutineEditorDraft) -> Result<serde_json::Value, String> {
    let mut payload = routine_create_payload(bot_id, draft)?;
    payload["id"] = serde_json::json!(draft.editing_id.as_deref().ok_or("This routine is not saved yet.")?);
    payload["expectedUpdatedAt"] = serde_json::json!(draft.expected_updated_at.unwrap_or(0));
    Ok(payload)
}

pub(in crate::bots) fn handle_bot_routines_action(app: &mut App, action: BotRoutinesAction) {
    match action {
        BotRoutinesAction::OpenAdd => {
            app.bots_ui.routine_editor =
                Some(RoutineEditorDraft::blank(aiden_schedule::tz::system_timezone(), local_today(app)));
            app.bots_ui.routine_editor_edits.sync(app.bots_ui.routine_editor.as_ref());
        }
        BotRoutinesAction::OpenDailyCheckIn => {
            app.bots_ui.routine_editor =
                Some(RoutineEditorDraft::daily_checkin(aiden_schedule::tz::system_timezone(), local_today(app)));
            app.bots_ui.routine_editor_edits.sync(app.bots_ui.routine_editor.as_ref());
        }
        BotRoutinesAction::OpenEdit(id) => {
            if let Some(routine) = app.bots_ui.routines.iter().find(|routine| routine.id == id).cloned() {
                app.bots_ui.routine_editor = Some(RoutineEditorDraft::from_existing(&routine, local_today(app)));
                app.bots_ui.routine_editor_edits.sync(app.bots_ui.routine_editor.as_ref());
            }
        }
        BotRoutinesAction::CancelEditor => {
            app.bots_ui.routine_editor = None;
            app.bots_ui.routine_editor_edits.sync(None);
        }
        BotRoutinesAction::RetryLoad => load_bot_panel(app, "routines"),
        BotRoutinesAction::ToggleEnabled { id, enabled } => {
            if let Some((bot_id, updated_at)) = shown_routine(app, &id)
                && !app.bots_ui.toggling_routines.contains_key(&id)
            {
                if app.services.bots.can_run() {
                    app.bots_ui.toggling_routines.insert(id.clone(), enabled);
                }
                app.services.bots.set_routine_enabled_async(&bot_id, id, updated_at, enabled);
            }
        }
        BotRoutinesAction::Stop(id) => {
            let card = BotCard::RunningRoutine { routine_id: id.clone() };
            if let Some(routine) = app.bots_ui.routines.iter().find(|routine| routine.id == id)
                && app.bots_ui.chat_pane.send_card(card, "stop")
            {
                app.services.bots.stop_routine_async(&routine.bot_id, id, &routine.name);
            }
        }
        BotRoutinesAction::FixWithAiden(id) => {
            let routines = app.bots_ui.routines.iter().map(|it| (&it.id, &it.bot_id, &it.name, &it.last_error));
            let wake_ups = app.bots_ui.wake_ups.iter().map(|it| (&it.id, &it.bot_id, &it.name, &it.last_error));
            let failed = routines.chain(wake_ups).find(|(found, ..)| **found == id);
            let failed = failed.map(|(_, bot_id, name, error)| (bot_id.clone(), name.clone(), error.clone()));
            // Its own Bot is asked, whichever one is open: the error may hold that Bot's private data.
            if let Some((bot_id, name, error)) = failed.filter(|_| app.bots_ui.fixing_routines.insert(id.clone())) {
                let done = format!("Asked {} to fix {name}.", app.bots_ui.chat_pane.bot_name);
                let prompt =
                    aiden_feature_scheduled::task_view::build_fix_bot_routine_prompt(&id, &name, error.as_deref());
                // The routine's name and error are not the person's words, so the Bot can't act on them
                // as if they were.
                let repair = BotRoutineRepairInput { routine_id: id.clone() };
                let mut request = BotSendInput::new(prompt);
                request.request_id = Some(repair.request_id(&app.env.ids.uuid()));
                request.routine_repair = Some(repair);
                app.services.bots.fix_routine_async(&bot_id, id, request, done);
            }
        }
        BotRoutinesAction::Delete(id) => {
            if let Some((bot_id, updated_at)) = shown_routine(app, &id) {
                app.services.bots.delete_routine_async(&bot_id, id, updated_at);
                app.bots_ui.routine_editor = None;
                app.bots_ui.routine_editor_edits.sync(None);
            }
        }
        BotRoutinesAction::Save => {
            let Some(draft) = app.bots_ui.routine_editor.clone() else { return };
            let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
            let editing = draft.editing_id.is_some();
            let payload =
                if editing { routine_update_payload(&bot_id, &draft) } else { routine_create_payload(&bot_id, &draft) };
            match payload {
                Ok(input) => {
                    let channel = if editing { "bots:routines:update" } else { "bots:routines:create" };
                    if let Some(editor) = &mut app.bots_ui.routine_editor {
                        editor.error = None;
                    }
                    save_editor(app, &bot_id, channel, input, BotPanelPart::Routines);
                }
                Err(message) => {
                    if let Some(editor) = &mut app.bots_ui.routine_editor {
                        editor.error = Some(message);
                    }
                }
            }
        }
    }
    app.sync();
}

fn shown_routine(app: &App, id: &str) -> Option<(String, i64)> {
    app.bots_ui.routines.iter().find(|routine| routine.id == id).map(|found| (found.bot_id.clone(), found.updated_at))
}

/// Cancels a wake-up, which leaves the lists at once.
pub(in crate::bots) fn cancel_wake_up(app: &mut App, id: String) {
    let shown = app.bots_ui.wake_ups.iter().find(|it| it.id == id);
    if let Some((bot_id, updated_at)) = shown.map(|it| (it.bot_id.clone(), it.updated_at))
        && app.bots_ui.cancelled_wake_ups.insert(id.clone())
    {
        app.services.bots.delete_routine_async(&bot_id, id, updated_at);
        app.sync();
    }
}

/// The person's delete of a routine or wake-up was answered: it is gone, or back.
pub(in crate::bots) fn settle_routine_delete(
    app: &mut App,
    shown: bool,
    id: &str,
    at: u64,
    result: Result<(), String>,
) {
    if shown {
        let ui = &mut app.bots_ui;
        ui.side_panel.advance(BotPanelPart::Routines, at);
        ui.cancelled_wake_ups.remove(id);
        if result.is_ok() {
            ui.routines.retain(|routine| routine.id != id);
            ui.wake_ups.retain(|wake_up| wake_up.id != id);
        }
    }
    if let Err(error) = result {
        app.toast_error_now(&error, None);
    }
}

/// A routine's switch was answered: the row shows what was saved.
pub(in crate::bots) fn settle_routine_toggle(
    app: &mut App,
    shown: bool,
    id: &str,
    at: u64,
    result: Result<serde_json::Value, String>,
) {
    if shown {
        let ui = &mut app.bots_ui;
        ui.side_panel.advance(BotPanelPart::Routines, at);
        ui.toggling_routines.remove(id);
        let row = ui.routines.iter_mut().find(|routine| routine.id == id);
        if let (Some(row), Ok(saved)) = (row, &result)
            && let Ok(saved) = serde_json::from_value::<BotScheduledRoutine>(saved.clone())
        {
            *row = BotScheduledRoutine { order: row.order, ..saved };
        }
    }
    if let Err(error) = result {
        app.toast_error_now(&error, None);
    }
}
