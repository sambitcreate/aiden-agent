//! The panel's Routines view (`BotRoutinesView`): scheduled routines, event routines and
//! connected-app watches, and the dialogs they open.

use std::rc::Rc;

use aiden_feature_bots::bot_access_draft::{BotCapabilityCatalog, BotModelOption, BotProviderOption};
use aiden_feature_bots::bot_model_picker::{BotModelPickerPlace, BotModelPickerProps, bot_model_picker_at};
use aiden_feature_bots_pages::connector_watches::{
    ConnectorWatchAction, ConnectorWatchEdit, ConnectorWatchesHandlers, ConnectorWatchesProps,
    bot_connector_watch_remove_dialog, bot_connector_watches_view,
};
use aiden_feature_bots_pages::event_routines::{
    BotEventRoutineAction, EventRoutineEditorChange, EventRoutinesHandlers, EventRoutinesProps, bot_event_routines_view,
};
use aiden_feature_bots_pages::panel_fields::{PanelLook, SelectAccess};
use aiden_feature_bots_pages::panel_overview::{ADD_ROUTINE_KEY, BotOverviewRoutines};
use aiden_feature_bots_pages::routine_models::{
    BotRoutineModelChoice, BotRoutineModelUiAction, BotRoutineThinkingLevel, RoutineModelChoiceTarget,
    RoutineModelParts, RoutineModelProps, bot_routine_model_dialog,
};
use aiden_feature_bots_pages::routines::{
    BotRoutinesAction, BotRoutinesHandlers, BotRoutinesProps, RoutineEditorChange, RoutineEditorProps,
    bot_routine_editor_dialog, bot_routines_view,
};
use aiden_feature_bots_pages::wake_ups::BotWakeUpRoutine;
use aiden_ui::{Pal, Type};
use rune::{El, col};

use super::super::ui;
use super::{overview, shown_view, sync_editor_fields};
use crate::app::App;
use crate::hosts::kit;

/// The triggers of the routine model dialog's two choosers.
const PRIMARY_MODEL: &str = "rm-primary-btn";
const FALLBACK_MODEL: &str = "rm-fallback-btn";

fn act(app: &mut App, action: BotRoutinesAction) {
    ui::handle_bot_routines_action(app, action);
}

/// The wake-ups that were not cancelled here.
pub(super) fn wake_ups(s: &App) -> Vec<BotWakeUpRoutine> {
    let bots = &s.bots_ui;
    bots.wake_ups.iter().filter(|wake_up| !bots.cancelled_wake_ups.contains(&wake_up.id)).cloned().collect()
}

/// What was read of the Bot's routines.
pub(super) fn loaded<'a>(s: &'a App, wake_ups: &'a [BotWakeUpRoutine]) -> BotOverviewRoutines<'a> {
    let bots = &s.bots_ui;
    if bots.routines_load_error {
        BotOverviewRoutines::Failed
    } else if bots.side_panel.overview.routines_read() {
        BotOverviewRoutines::Ready { routines: &bots.routines, wake_ups, toggling: &bots.toggling_routines }
    } else {
        BotOverviewRoutines::Loading
    }
}

pub(super) fn view(s: &App, p: &Pal, t: &Type) -> El {
    let m = kit(s).2;
    let look = PanelLook { m: &m, p, t };
    let bots = &s.bots_ui;
    let bot_name = bots.chat_pane.bot_name.as_str();
    let platform = Some(ui::host_platform(s));
    let on_model: aiden_feature_bots_pages::ActionCallback<App, (String, String)> =
        Rc::new(|app: &mut App, (id, name): (String, String)| ui::open_routine_model_dialog(app, &id, &name));
    let wake_ups = wake_ups(s);
    let scheduled = bot_routines_view::<App>(
        &BotRoutinesProps {
            bot_name,
            routines: loaded(s, &wake_ups),
            fixing: &bots.fixing_routines,
            running: &bots.chat_pane.stoppable_routines(),
            now: s.now(),
            to_local: &overview::to_local,
        },
        &BotRoutinesHandlers {
            on_action: Rc::new(act),
            on_model: on_model.clone(),
            on_cancel_wake_up: Rc::new(ui::cancel_wake_up),
        },
        p,
        t,
    );
    let select: SelectAccess<'_, App> = (&bots.panel_select, |app: &mut App| &mut app.bots_ui.panel_select);
    let events = bot_event_routines_view::<App>(
        &EventRoutinesProps {
            bot_name,
            routines: &bots.event_routines,
            draft: bots.event_routine_draft.as_ref(),
            link: bots.event_routine_shown_link.as_ref(),
            saving: bots.saving.is_some(),
            now: s.now(),
            platform,
            edits: (&bots.event_routine_edits, |app: &mut App| &mut app.bots_ui.event_routine_edits),
            select,
        },
        &EventRoutinesHandlers {
            on_action: Rc::new(|app: &mut App, action: BotEventRoutineAction| {
                ui::handle_bot_event_routine_action(app, action);
            }),
            on_change: Rc::new(|app: &mut App, change: EventRoutineEditorChange| {
                ui::handle_event_routine_editor_change(app, change);
            }),
            on_copy_link: Rc::new(|app: &mut App, url: String| {
                app.bots_ui.copy_next = Some(url);
                app.sync();
            }),
            on_model,
        },
        look,
    );
    let watches = bot_connector_watches_view::<App>(
        &ConnectorWatchesProps {
            bot_name,
            state: &bots.connector_watches,
            pending: bots.pending_connector_watch.as_ref(),
            busy: bots.connector_watch_change.is_some(),
            loading: bots.connector_watches.now_ms.is_none(),
            platform,
            edits: (&bots.connector_watch_edits, |app: &mut App| &mut app.bots_ui.connector_watch_edits),
            select,
        },
        &ConnectorWatchesHandlers {
            on_action: Rc::new(|app: &mut App, action: ConnectorWatchAction| {
                ui::handle_bot_connector_watch_action(app, action);
            }),
            on_edit: Rc::new(|app: &mut App, edit: ConnectorWatchEdit| ui::handle_connector_watch_edit(app, edit)),
        },
        look,
    );
    col().w_full().min_w(0.0).child(scheduled).child(events).child(watches)
}

/// The routine editor, a routine's model and "Remove this watch?", over the window.
pub(super) fn dialogs(s: &App) -> Vec<El> {
    let (p, t, m) = kit(s);
    let look = PanelLook { m: &m, p: &p, t: &t };
    let bots = &s.bots_ui;
    let mut shown: Vec<El> = editor(s, look).into_iter().chain(model(s, look)).collect();
    if shown_view(s) == "routines" {
        let act = Rc::new(|app: &mut App, action: ConnectorWatchAction| {
            ui::handle_bot_connector_watch_action(app, action);
        }) as _;
        shown.extend(bot_connector_watch_remove_dialog::<App>(
            &bots.connector_watches,
            false,
            &act,
            s.viewport(),
            look,
        ));
    }
    shown
}

fn editor(s: &App, look: PanelLook<'_>) -> Option<El> {
    let bots = &s.bots_ui;
    let draft = bots.routine_editor.as_ref()?;
    let opener = match (shown_view(s), &draft.editing_id) {
        ("activity", Some(id)) => format!("bot-overview-routine-open-{id}"),
        ("activity", None) => ADD_ROUTINE_KEY.to_owned(),
        ("routines", Some(id)) => format!("routine-btn-{id}"),
        ("routines", None) => "bot-routines-add".to_owned(),
        _ => return None,
    };
    let props = RoutineEditorProps::<App> {
        bot_name: &bots.chat_pane.bot_name,
        draft,
        edits: (&bots.routine_editor_edits, sync_editor_fields),
        select: (&bots.panel_select, |app: &mut App| &mut app.bots_ui.panel_select),
        busy: bots.saving.is_some(),
        opener: Some(opener),
        viewport: s.viewport(),
        on_action: Rc::new(act),
        on_change: Rc::new(|app: &mut App, change: RoutineEditorChange| ui::handle_routine_editor_change(app, change)),
    };
    Some(bot_routine_editor_dialog(&props, look))
}

fn model(s: &App, look: PanelLook<'_>) -> Vec<El> {
    let bots = &s.bots_ui;
    let (Some(state), Some(id)) = (&bots.routine_model_dialog, &bots.routine_model_routine_id) else {
        return Vec::new();
    };
    // The same dialog opens from a routine, an event routine and a watch.
    let kind = if bots.connector_watches.watches.iter().any(|watch| watch.id == *id) {
        "cw"
    } else if bots.event_routines.iter().any(|routine| routine.id == *id) {
        "er"
    } else {
        "routine"
    };
    let frozen = state.busy || !bots.routine_model_pending.is_empty();
    let catalog = state.catalog.as_ref().map(|catalog| BotCapabilityCatalog {
        providers: catalog
            .providers
            .iter()
            .map(|provider| {
                let models = provider.models.iter().map(|model| {
                    BotModelOption::new(&model.id, &model.label, model.available).supports_images(model.supports_images)
                });
                BotProviderOption::new(&provider.id, &provider.label, provider.available, models.collect())
            })
            .collect(),
        ..Default::default()
    });
    let picker = |trigger_key: &'static str, label: &str, choice: Option<&BotRoutineModelChoice>| {
        let catalog = catalog.as_ref()?;
        let providers = super::settings::marks(s);
        let props = BotModelPickerProps {
            catalog,
            label,
            provider_id: choice.map(|choice| choice.provider_id.as_str()),
            model_id: choice.map(|choice| choice.model_id.as_str()),
            images_only: false,
            recommended: None,
            disabled: frozen,
        };
        Some(bot_model_picker_at(s, &props, &providers, BotModelPickerPlace { trigger_key, m: look.m }, look.p, look.t))
    };
    let props = RoutineModelProps::<App> {
        state,
        pending: &bots.routine_model_pending,
        parts: RoutineModelParts {
            primary: picker(PRIMARY_MODEL, "Primary model", state.primary.as_ref()),
            fallback: picker(FALLBACK_MODEL, "Fallback model", state.fallback.as_ref()),
        },
        select: (&bots.panel_select, |app: &mut App| &mut app.bots_ui.panel_select),
        opener: Some(format!("{kind}-model-{id}")),
        viewport: s.viewport(),
        on_action: Rc::new(|app: &mut App, action: BotRoutineModelUiAction| {
            ui::handle_bot_routine_model_ui_action(app, action);
        }),
    };
    bot_routine_model_dialog(props, look)
}

/// A model was chosen in the routine model dialog; `false` when `trigger` is not one of its choosers.
pub(in crate::bots) fn pick_model(app: &mut App, trigger: &str, provider_id: &str, model_id: &str) -> bool {
    let target = match trigger {
        PRIMARY_MODEL => RoutineModelChoiceTarget::Primary,
        FALLBACK_MODEL => RoutineModelChoiceTarget::Fallback,
        _ => return false,
    };
    let catalog = app.bots_ui.routine_model_dialog.as_ref().and_then(|dialog| dialog.catalog.as_ref());
    let model = catalog.and_then(|catalog| {
        let provider = catalog.providers.iter().find(|provider| provider.id == provider_id)?;
        provider.models.iter().find(|model| model.id == model_id)
    });
    if let Some(model) = model {
        let choice = BotRoutineModelChoice {
            provider_id: provider_id.to_owned(),
            model_id: model_id.to_owned(),
            thinking_level: model.thinking_levels.first().copied().unwrap_or(BotRoutineThinkingLevel::Off),
        };
        ui::handle_bot_routine_model_ui_action(app, BotRoutineModelUiAction::SelectModel { target, choice });
    }
    true
}
