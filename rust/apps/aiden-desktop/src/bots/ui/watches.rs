//! A Bot's connected-app watches as the person changes them.

use super::*;

/// How far a change of a watch is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::bots) enum ListChange {
    Sent,
    /// The answer is here; the list is read again.
    Answered,
}

fn connector_watch_condition_json(draft: &ConnectorWatchDraft) -> Result<serde_json::Value, String> {
    serde_json::to_value(draft.build_condition()).map_err(|error| error.to_string())
}

pub(super) fn connector_watch_change(
    bot_id: &str,
    draft: &ConnectorWatchDraft,
    mutation_id: &str,
) -> Result<PendingConnectorWatchOp, String> {
    let (bot_id, mutation_id) = (bot_id.to_owned(), mutation_id.to_owned());
    let (name, prompt) = (draft.name.trim().to_owned(), draft.prompt.trim().to_owned());
    let (condition, every_minutes) = (draft.build_condition(), draft.every_minutes);
    Ok(match &draft.editing_id {
        Some(id) => PendingConnectorWatchOp::Update(BotConnectorWatchUpdateInput {
            bot_id,
            id: id.clone(),
            expected_revision: draft.expected_revision.clone().unwrap_or_default(),
            mutation_id,
            name,
            prompt,
            source_choice_id: draft.source_choice_id.clone(),
            condition,
            every_minutes,
        }),
        None => PendingConnectorWatchOp::Create(BotConnectorWatchCreateInput {
            bot_id,
            mutation_id,
            name,
            prompt,
            source_choice_id: draft.source_choice_id.clone().ok_or("Choose a connected source first.")?,
            condition,
            every_minutes,
        }),
    })
}

/// Sends a watch change, saving it first. Returns whether it went out.
fn send_watch_change(app: &mut App, op: &PendingConnectorWatchOp, retry: bool) -> bool {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return false };
    app.bots_ui.connector_watches.notice = None;
    let editor = matches!(op, PendingConnectorWatchOp::Create(_) | PendingConnectorWatchOp::Update(_));
    let sent = send_change(
        app,
        &bot_id,
        OutgoingChange {
            slot: ChangeSlot::Watch,
            channel: op.channel(),
            mutation_id: op.mutation_id(),
            request: serde_json::json!(op),
            input: op.input(),
            part: BotPanelPart::Watches,
            retry,
            editor,
        },
    );
    if sent && app.services.bots.can_run() {
        app.bots_ui.connector_watch_change = Some(ListChange::Sent);
    }
    sent
}

fn connector_watch_test_payload(bot_id: &str, draft: &ConnectorWatchDraft) -> Result<serde_json::Value, String> {
    if let Some(id) = &draft.editing_id {
        Ok(serde_json::json!({
            "botId": bot_id,
            "id": id,
            "expectedRevision": draft.expected_revision.clone().unwrap_or_default(),
        }))
    } else {
        let source = draft.source_choice_id.clone().ok_or("Choose a connected source first.")?;
        Ok(serde_json::json!({
            "botId": bot_id,
            "sourceChoiceId": source,
            "condition": connector_watch_condition_json(draft)?,
        }))
    }
}

pub(in crate::bots) fn handle_bot_connector_watch_action(app: &mut App, action: ConnectorWatchAction) {
    let bot_id = app.bots_ui.active_bot_id.clone();
    match action {
        ConnectorWatchAction::OpenAdd => {
            app.bots_ui.connector_watches.draft = Some(ConnectorWatchDraft {
                timezone: aiden_schedule::tz::system_timezone(),
                ..ConnectorWatchDraft::default()
            });
            app.bots_ui.connector_watch_edits.sync(app.bots_ui.connector_watches.draft.as_ref());
            app.bots_ui.connector_watches.discovered.clear();
            app.bots_ui.connector_watches.preview.clear();
            app.bots_ui.connector_watches.preview_meta = None;
            app.bots_ui.connector_watches.error = None;
            app.bots_ui.connector_watches.notice = None;
        }
        ConnectorWatchAction::OpenEdit(id) => {
            if let Some(watch) = app.bots_ui.connector_watches.watches.iter().find(|watch| watch.id == id).cloned() {
                app.bots_ui.connector_watches.draft = Some(ConnectorWatchDraft::from_existing(&watch));
                app.bots_ui.connector_watch_edits.sync(app.bots_ui.connector_watches.draft.as_ref());
                app.bots_ui.connector_watches.preview.clear();
                app.bots_ui.connector_watches.preview_meta = None;
                app.bots_ui.connector_watches.error = None;
                app.bots_ui.connector_watches.notice = None;
            }
        }
        ConnectorWatchAction::DiscoverSources => {
            if let Some(bot_id) = bot_id {
                app.bots_ui.connector_watches.error = None;
                app.services.bots.watch_discover_async(&bot_id);
            }
        }
        ConnectorWatchAction::TestCheck => {
            if let (Some(bot_id), Some(draft)) = (bot_id, app.bots_ui.connector_watches.draft.clone()) {
                match connector_watch_test_payload(&bot_id, &draft) {
                    Ok(input) => {
                        app.bots_ui.connector_watches.preview.clear();
                        app.bots_ui.connector_watches.preview_meta = None;
                        app.services.bots.watch_test_async(&bot_id, input);
                    }
                    Err(error) => app.bots_ui.connector_watches.error = Some(error),
                }
            }
        }
        ConnectorWatchAction::TestWatch(id) => {
            let Some(watch) = app.bots_ui.connector_watches.watches.iter().find(|watch| watch.id == id).cloned() else {
                return;
            };
            let Some(bot_id) = bot_id else { return };
            app.bots_ui.connector_watches.error = None;
            app.bots_ui.connector_watches.preview.clear();
            app.bots_ui.connector_watches.preview_meta = None;
            let input = serde_json::json!({
                "botId": bot_id,
                "id": watch.id,
                "expectedRevision": watch.revision,
            });
            app.services.bots.watch_test_async(&bot_id, input);
        }
        ConnectorWatchAction::OpenModel(id) => {
            if let Some(watch) = app.bots_ui.connector_watches.watches.iter().find(|watch| watch.id == id).cloned() {
                open_routine_model_dialog(app, &watch.id, &watch.name);
            }
        }
        ConnectorWatchAction::LoadSavedVersion => {
            if let Some(conflict) =
                app.bots_ui.connector_watches.draft.as_mut().and_then(|draft| draft.conflict_watch.take())
            {
                app.bots_ui.connector_watches.draft = Some(ConnectorWatchDraft::from_existing(&conflict));
                app.bots_ui.connector_watch_edits.sync(app.bots_ui.connector_watches.draft.as_ref());
                app.bots_ui.connector_watches.preview.clear();
                app.bots_ui.connector_watches.preview_meta = None;
                app.bots_ui.connector_watches.error = None;
            }
        }
        ConnectorWatchAction::Refresh => {
            app.bots_ui.connector_watches.error = None;
            load_bot_panel(app, "watches");
        }
        ConnectorWatchAction::Submit => {
            let Some(draft) = app.bots_ui.connector_watches.draft.clone() else { return };
            if !draft.can_submit(false) {
                return;
            }
            let Some(bot_id) = bot_id else { return };
            let mutation_id = app.env.ids.uuid();
            match connector_watch_change(&bot_id, &draft, &mutation_id) {
                Ok(op) => {
                    send_watch_change(app, &op, false);
                }
                Err(error) => app.bots_ui.connector_watches.error = Some(error),
            }
        }
        ConnectorWatchAction::KeepEditsAgainstNewer => {
            if let Some(draft) = &mut app.bots_ui.connector_watches.draft
                && let Some(conflict) = draft.conflict_watch.take()
            {
                draft.expected_revision = Some(conflict.revision);
            }
        }
        ConnectorWatchAction::ToggleEnabled { id, enabled } => {
            let Some(watch) = app.bots_ui.connector_watches.watches.iter().find(|watch| watch.id == id).cloned() else {
                return;
            };
            let Some(bot_id) = bot_id else { return };
            let op = PendingConnectorWatchOp::SetEnabled(BotConnectorWatchEnableInput {
                bot_id,
                id: id.clone(),
                mutation_id: app.env.ids.uuid(),
                expected_revision: watch.revision,
                enabled,
            });
            if send_watch_change(app, &op, false)
                && let Some(current) = app.bots_ui.connector_watches.watches.iter_mut().find(|watch| watch.id == id)
            {
                current.enabled = enabled;
            }
        }
        ConnectorWatchAction::RunNow(id) => {
            let Some(watch) = app.bots_ui.connector_watches.watches.iter().find(|watch| watch.id == id).cloned() else {
                return;
            };
            let Some(bot_id) = bot_id else { return };
            let op = PendingConnectorWatchOp::RunNow(BotConnectorWatchIdentityInput {
                bot_id,
                id,
                mutation_id: app.env.ids.uuid(),
                expected_revision: watch.revision,
            });
            send_watch_change(app, &op, false);
        }
        ConnectorWatchAction::RequestRemove(id) => {
            app.bots_ui.connector_watches.confirm_remove_id = Some(id);
        }
        ConnectorWatchAction::CancelRemove => {
            app.bots_ui.connector_watches.confirm_remove_id = None;
        }
        ConnectorWatchAction::ConfirmRemove => {
            let Some(id) = app.bots_ui.connector_watches.confirm_remove_id.take() else { return };
            let Some(watch) = app.bots_ui.connector_watches.watches.iter().find(|watch| watch.id == id).cloned() else {
                return;
            };
            let Some(bot_id) = bot_id else { return };
            let op = PendingConnectorWatchOp::Remove(BotConnectorWatchIdentityInput {
                bot_id,
                id: id.clone(),
                mutation_id: app.env.ids.uuid(),
                expected_revision: watch.revision,
            });
            if send_watch_change(app, &op, false) {
                app.bots_ui.connector_watches.watches.retain(|watch| watch.id != id);
            }
        }
        ConnectorWatchAction::RetryPending => {
            if let Some(op) = app.bots_ui.pending_connector_watch.clone() {
                send_watch_change(app, &op, true);
            }
        }
    }
    app.sync();
}

pub(in crate::bots) fn handle_connector_watch_edit(app: &mut App, edit: ConnectorWatchEdit) {
    let mut resynced = false;
    if let Some(draft) = &mut app.bots_ui.connector_watches.draft {
        match edit {
            ConnectorWatchEdit::Name(value) => draft.name = value,
            ConnectorWatchEdit::Prompt(value) => draft.prompt = value,
            ConnectorWatchEdit::Sender(value) => draft.sender = value,
            ConnectorWatchEdit::Subject(value) => draft.subject = value,
            ConnectorWatchEdit::Timezone(value) => draft.timezone = value,
            ConnectorWatchEdit::LookAheadMinutes(value) => {
                if let Ok(minutes) = value.trim().parse::<u32>() {
                    draft.look_ahead_minutes = minutes.max(1);
                }
            }
            ConnectorWatchEdit::Template(id) => {
                if draft.template_id != id {
                    draft.template_id = id.clone();
                    draft.source_choice_id = None;
                    if id == "calendar_upcoming" {
                        draft.look_ahead_minutes = 60;
                        if draft.timezone.trim().is_empty() {
                            draft.timezone = aiden_schedule::tz::system_timezone();
                        }
                    } else {
                        draft.unread_only = false;
                    }
                    resynced = true;
                }
            }
            ConnectorWatchEdit::SourceChoice(id) => draft.source_choice_id = Some(id),
            ConnectorWatchEdit::SetInterval(minutes) => draft.every_minutes = minutes,
            ConnectorWatchEdit::SetUnreadOnly(value) => draft.unread_only = value,
            ConnectorWatchEdit::CancelDraft => {
                app.bots_ui.connector_watches.draft = None;
                app.bots_ui.connector_watch_edits.sync(None);
            }
        }
    }
    if resynced {
        app.bots_ui.connector_watch_edits.sync(app.bots_ui.connector_watches.draft.as_ref());
    }
    app.sync();
}
