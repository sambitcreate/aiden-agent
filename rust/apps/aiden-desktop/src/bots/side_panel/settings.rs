//! The panel's Settings view: the page, its Save bar and the dialogs it opens
//! (`BotAdvancedTab`, `renderer/main/bots/bot-advanced.tsx`).

use std::rc::Rc;

use aiden_feature_bots::bot_access_draft::{BotCapabilityCatalog, first_available_model};
use aiden_feature_bots::bot_model_choice::{
    BotModelChoice, choose_bot_model, choose_bot_vision_model, recommended_bot_model_choice, same_bot_model_choice,
};
use aiden_feature_bots::bot_model_picker::{
    BotModelPickerPlace, BotModelPickerProps, ModelPickerProvider, bot_model_picker_at,
};
use aiden_feature_bots_pages::advanced::{
    BotAdvancedAction, BotAdvancedParts, BotModelParts, bot_advanced_page, bot_advanced_save_bar,
};
use aiden_feature_bots_pages::advanced_tools::bot_disable_tool_dialog;
use aiden_feature_bots_pages::computer_section::{BotComputerSectionView, bot_computer_section};
use aiden_feature_bots_pages::health_section::bot_health_group;
use aiden_feature_bots_pages::interruptions_page::{BotInterruptions, bot_interruptions_fields};
use aiden_feature_bots_pages::panel_fields::PanelLook;
use aiden_feature_bots_pages::wake_ups::bot_self_wake_ups_switch;
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer,
};
use aiden_ui::{Pal, Type};
use rune::{El, Tx};

use super::super::{computers, spending, tool_access, ui};
use super::overview;
use crate::app::App;
use crate::hosts::kit;

const QUIET_HOURS_ROW: &str = "ba-quiet-hours-btn";

fn act(app: &mut App, action: BotAdvancedAction) {
    ui::handle_bot_advanced_action(app, action);
}

fn catalog(s: &App) -> BotCapabilityCatalog {
    let snapshot = s.services.bots.runtime.capability_catalog_snapshot();
    snapshot.map(|snapshot| tool_access::page_catalog(snapshot.catalog)).unwrap_or_default()
}

/// The first model that is set up, with one for photos when it reads text only.
pub(super) fn recommended(s: &App) -> BotModelChoice {
    recommended_bot_model_choice(&catalog(s))
}

/// The open Bot's model and its model for photos, as saved.
pub(super) fn models_now(s: &App) -> BotModelChoice {
    let id = |choice: &Option<(String, String)>| choice.clone().unzip();
    let ((provider_id, model_id), (vision_provider_id, vision_model_id)) =
        (id(&s.bots_ui.model_choice), id(&s.bots_ui.photo_model_choice));
    BotModelChoice { provider_id, model_id, vision_provider_id, vision_model_id }
}

/// Both models after the person picked one of them.
pub(super) fn chosen(s: &App, photos: bool, provider_id: &str, model_id: &str) -> BotModelChoice {
    let choose = if photos { choose_bot_vision_model } else { choose_bot_model };
    choose(&catalog(s), &models_now(s), provider_id, model_id)
}

/// The app's connections, for the mark of each service's models: the catalog's own ids are opaque.
pub(super) fn marks(s: &App) -> Vec<ModelPickerProvider> {
    let picture = |artwork| crate::providers::artwork::provider_artwork_pixels(artwork);
    let listed = s.providers.list.iter();
    listed
        .map(|it| ModelPickerProvider::new(&it.id, &it.label).with_picture(it.artwork.as_ref().and_then(picture)))
        .collect()
}

/// The choosers of the Bot's model and of its model for photos.
fn models(s: &App, look: PanelLook<'_>) -> BotModelParts {
    let catalog = catalog(s);
    if first_available_model(&catalog).is_none() {
        return BotModelParts { none_set_up: true, ..Default::default() };
    }
    let providers = marks(s);
    let best = recommended_bot_model_choice(&catalog);
    let bots = &s.bots_ui;
    let now = models_now(s);
    let picker = |photos: bool| {
        let (provider_id, model_id) = if photos {
            (now.vision_provider_id.as_deref(), now.vision_model_id.as_deref())
        } else {
            (now.provider_id.as_deref(), now.model_id.as_deref())
        };
        let props = BotModelPickerProps {
            catalog: &catalog,
            label: if photos { "Model for photos" } else { "AI model" },
            provider_id,
            model_id,
            images_only: photos,
            recommended: best.provider_id.as_deref().zip(best.model_id.as_deref()).filter(|_| !photos),
            disabled: bots.advanced.saving,
        };
        let place =
            BotModelPickerPlace { trigger_key: if photos { ui::PHOTO_MODEL_KEY } else { "ba-model-btn" }, m: look.m };
        bot_model_picker_at(s, &props, &providers, place, look.p, look.t)
    };
    let sees = |provider: &aiden_feature_bots::bot_access_draft::BotProviderOption| {
        provider.available && provider.models.iter().any(|model| model.available && model.supports_images == Some(true))
    };
    BotModelParts {
        none_set_up: false,
        picker: Some(picker(false)),
        photo_picker: catalog.providers.iter().any(sees).then(|| picker(true)),
        uses_recommended: same_bot_model_choice(&best, &now),
    }
}

pub(super) fn view(s: &App, p: &Pal, t: &Type) -> El {
    let m = kit(s).2;
    let look = PanelLook { m: &m, p, t };
    let bots = &s.bots_ui;
    let health = bot_health_group::<App>(
        bots.health_report.as_ref(),
        bots.health_status,
        bots.health_checking,
        |app: &mut App, _| {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                app.bots_ui.health_checking = true;
                app.services.bots.check_health_async(&bot_id);
            }
            app.sync();
        },
        p,
        t,
    );
    let check_ins = bot_self_wake_ups_switch::<App>(
        &bots.advanced.saved_name,
        bots.self_wake_ups_enabled,
        Rc::new(|app: &mut App, enabled: bool| {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                match app.services.bots.set_self_wake_ups(&bot_id, enabled) {
                    Ok(saved) => app.bots_ui.self_wake_ups_enabled = saved,
                    Err(error) => app.toast_error_now(&error, None),
                }
            }
            app.sync();
        }),
        p,
        t,
    );
    let computer = bots.computer_section.supported.then(|| {
        bot_computer_section::<App>(
            &bots.computer_section,
            &computers::section_actions(),
            BotComputerSectionView { viewport: s.viewport(), m: &m, p, t },
        )
    });
    let parts = BotAdvancedParts {
        edits: Some((&bots.advanced_edits, |app: &mut App| &mut app.bots_ui.advanced_edits)),
        select: Some((&bots.panel_select, |app: &mut App| &mut app.bots_ui.panel_select)),
        model: models(s, look),
        open_work: Some(overview::open_work_count(s)),
        memory: overview::memory_words(s),
        daily_check_ins: Some(check_ins),
        health: Some(health),
        computer,
        spending: spending::view(s, look),
    };
    bot_advanced_page(&bots.advanced, parts, Rc::new(act), look)
}

/// The Save bar, under the scrolling page.
pub(super) fn save_bar(s: &App, p: &Pal, t: &Type) -> Option<El> {
    bot_advanced_save_bar(&s.bots_ui.advanced, Rc::new(act), p, t)
}

/// The dialogs the open Settings view shows over the window.
pub(super) fn dialogs(s: &App) -> Vec<El> {
    let bots = &s.bots_ui;
    let (p, t, m) = kit(s);
    let picker = bots.advanced.tools.picking.then(|| {
        bot_disable_tool_dialog::<App>(
            &bots.advanced.tools,
            Some((&bots.advanced_edits.tool_search, |app: &mut App| &mut app.bots_ui.advanced_edits.tool_search)),
            Rc::new(act),
            s.viewport(),
            PanelLook { m: &m, p: &p, t: &t },
        )
    });
    picker.into_iter().chain(bots.quiet_hours_open.then(|| quiet_hours(s))).collect()
}

fn close_quiet_hours(app: &mut App) {
    app.bots_ui.quiet_hours_open = false;
    app.sync();
}

/// `QuietHoursDialog`.
fn quiet_hours(s: &App) -> El {
    let (p, t, m) = kit(s);
    let bots = &s.bots_ui;
    let fields = bot_interruptions_fields::<App>(
        &bots.advanced.interruptions,
        &bots.quiet_hours_edits,
        |app: &mut App| &mut app.bots_ui.quiet_hours_edits,
        Rc::new(|app: &mut App, next: BotInterruptions| {
            ui::save_interruptions(app, &next);
            app.sync();
        }),
        &p,
        &t,
    );
    let mut state = DialogState::new();
    state.open = true;
    state.opener = Some(QUIET_HOURS_ROW.to_owned());
    let footer = dialog_footer(
        DialogActions {
            key: "ba-quiet-hours",
            cancel_label: Some("Done"),
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|app: &mut App, tx: &mut Tx| {
                close_quiet_hours(app);
                tx.return_focus(QUIET_HOURS_ROW, tx.focus_visible());
            }),
            on_confirm: Box::new(|_: &mut App, _: &mut Tx| {}),
        },
        &state,
        &p,
        &t,
    );
    let about =
        format!("When {} may send you messages on its own. Changes save as you make them.", bots.advanced.saved_name);
    dialog(
        DialogFrame {
            key: "ba-quiet-hours-dialog",
            title: "Quiet hours",
            description: Some(&about),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &state,
        fields,
        Some(footer),
        |app: &mut App, _: &mut Tx| close_quiet_hours(app),
        &m,
        &p,
        &t,
    )
}
