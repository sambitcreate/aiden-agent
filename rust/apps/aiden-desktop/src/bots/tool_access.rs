//! What a Bot may use, as its Settings show and save it: its tools, apps and skills, and its models.

pub(crate) mod new_bot;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use aiden_bots::application_service::{AppBotAccessUpdate, UpdateBotAccessInput};
use aiden_bots::capability::shared::{self, BotCustomSelection, BotNoticeStatus};
use aiden_feature_bots::bot_access_draft::{
    BotAccessDraft, BotAccessState, BotAccessViewAccess, BotCapabilityCatalog, BotCapabilityOption, BotCustomAccess,
    BotFileScopeKind, BotFileScopeOption, BotModelOption, BotModelSelection, BotProviderOption, BotToolRef,
    access_draft_from_state,
};
use aiden_feature_bots::bot_model_choice::{BotModelChoice, same_bot_model_choice};
use aiden_feature_bots::bot_tool_changes::{
    BotToolChange, BotToolStatus, bot_tool_list, switch_files, switch_tool, use_every_tool, with_tool_changes,
};
use aiden_feature_bots_pages::advanced::UnsavedBotSettingsDraft;
use aiden_feature_bots_pages::advanced_tools::{BotFilesRow, BotToolRow};
use aiden_feature_bots_pages::routine_models::BotRoutineThinkingLevel;

pub(crate) use new_bot::NewBotCatalog;
pub(super) use new_bot::follow as follow_new_bot;

use super::DesktopBots;
use super::runtime::DESKTOP_AUDIENCE_ID;
use super::ui::{BotsUiState, RecordedBotAccessUpdate};
use crate::app::App;

/// The access of the Bots, as their Settings show it, with the switches waiting for Save. Reading it asks
/// the connectors, which may take seconds, so it is read apart from the window and drawn from here.
#[derive(Default)]
pub struct BotToolAccess {
    /// What was read of each Bot last.
    read: HashMap<String, SettingsRead>,
    /// The Bots that are being read, and whether something changed since that began.
    reading: HashMap<String, bool>,
    /// The Bots whose access is being saved.
    saving: HashSet<String>,
    /// `BotRuntime::offers_revision` at the last read of the open Bot.
    seen: u64,
    changes: Vec<BotToolChange>,
    /// The models picked in the open Bot's Settings that wait for Save.
    models: Option<BotModelChoice>,
    /// How much the model that waits can think, once that was read.
    levels: Option<ModelLevels>,
    /// What waits for Save in the Settings of the Bots that aren't open (`unsavedDrafts` and
    /// `lastDailyLimit`, `bot-advanced.tsx:545-613`).
    kept: HashMap<String, KeptSettings>,
    /// What New bot and Templates may choose from.
    pub(crate) new_bot: NewBotCatalog,
}

/// A model by its provider's id and its own, with its thinking levels.
type ModelLevels = ((String, String), Option<Vec<BotRoutineThinkingLevel>>);

#[derive(Default)]
struct KeptSettings {
    draft: UnsavedBotSettingsDraft,
    changes: Vec<BotToolChange>,
    models: Option<BotModelChoice>,
    remembered_daily_limit: u32,
}

/// What the Settings of a Bot show of its access.
struct SettingsRead {
    saved: SavedAccess,
    model: Option<(String, String)>,
    photo_model: Option<(String, String)>,
    thinking_levels: Option<Vec<BotRoutineThinkingLevel>>,
}

/// A Bot's saved access, and what this computer offers it now.
struct SavedAccess {
    catalog: BotCapabilityCatalog,
    access: BotAccessDraft,
    revision: String,
}

/// Another Bot opened: what waits for Save in `last`'s Settings is kept, and what waited in `next`'s is back.
pub(super) fn change_bot(ui: &mut BotsUiState, last: &str, next: &str) {
    let (advanced, access) = (&mut ui.advanced, &mut ui.tool_access);
    let left = KeptSettings {
        draft: std::mem::take(&mut advanced.draft),
        changes: std::mem::take(&mut access.changes),
        models: access.models.take(),
        remembered_daily_limit: advanced.remembered_daily_limit,
    };
    if left.draft.is_dirty() || left.remembered_daily_limit > 0 {
        access.kept.insert(last.to_owned(), left);
    }
    let back = access.kept.remove(next).unwrap_or_default();
    advanced.draft = back.draft;
    advanced.remembered_daily_limit = back.remembered_daily_limit;
    access.changes = back.changes;
    access.models = back.models;
    advanced.saving = access.saving.contains(next);
    advanced.tools = Default::default();
}

/// `bot_id` is gone, and with it what was known of it.
pub(super) fn forget(ui: &mut BotsUiState, bot_id: &str) {
    ui.tool_access.read.remove(bot_id);
    ui.tool_access.kept.remove(bot_id);
    if ui.active_bot_id.as_deref() == Some(bot_id) {
        ui.tool_access.changes.clear();
        ui.tool_access.models = None;
        ui.advanced.draft = UnsavedBotSettingsDraft::default();
        ui.advanced.remembered_daily_limit = 0;
    }
}

/// What the person changed in the Settings of `bot_id` and has not saved.
pub(super) fn unsaved<'a>(ui: &'a mut BotsUiState, bot_id: &str) -> Option<&'a mut UnsavedBotSettingsDraft> {
    if ui.active_bot_id.as_deref() == Some(bot_id) {
        return Some(&mut ui.advanced.draft);
    }
    ui.tool_access.kept.get_mut(bot_id).map(|kept| &mut kept.draft)
}

/// What this computer offers the open Bot, as last read.
pub(super) fn catalog(app: &App) -> Option<&BotCapabilityCatalog> {
    open_read(app).map(|read| &read.saved.catalog)
}

fn open_read(app: &App) -> Option<&SettingsRead> {
    app.bots_ui.tool_access.read.get(app.bots_ui.active_bot_id.as_ref()?)
}

fn options(options: Vec<shared::BotCapabilityOption>) -> Vec<BotCapabilityOption> {
    options
        .into_iter()
        .map(|option| BotCapabilityOption {
            id: option.id,
            label: option.label,
            available: option.available,
            description: option.description,
        })
        .collect()
}

/// `catalog` as the Bot pages read it.
pub(super) fn page_catalog(catalog: shared::BotCapabilityCatalog) -> BotCapabilityCatalog {
    let models = |models: Vec<shared::BotModelOption>| {
        let models = models.into_iter().map(|model| BotModelOption {
            id: model.id,
            label: model.label,
            available: model.available,
            supports_images: model.supports_images,
        });
        models.collect()
    };
    BotCapabilityCatalog {
        revision: catalog.revision,
        providers: catalog
            .providers
            .into_iter()
            .map(|provider| {
                BotProviderOption::new(provider.id, provider.label, provider.available, models(provider.models))
            })
            .collect(),
        file_scopes: catalog
            .file_scopes
            .into_iter()
            .map(|scope| BotFileScopeOption {
                id: scope.id,
                label: scope.label,
                kind: match scope.kind {
                    shared::BotFileScopeKind::FullMac => BotFileScopeKind::FullMac,
                    shared::BotFileScopeKind::BotHome => BotFileScopeKind::BotHome,
                    shared::BotFileScopeKind::ApprovedLocation => BotFileScopeKind::ApprovedLocation,
                },
                available: scope.available,
                description: scope.description,
            })
            .collect(),
        shell_available: catalog.shell_available,
        connections: options(catalog.connections),
        skills: options(catalog.skills),
        skills_enabled: catalog.skills_enabled,
        other_capabilities: options(catalog.other_capabilities),
        ..Default::default()
    }
}

/// Everything the Settings of `bot_id` show of its access. Waits for connectors.
fn read_settings(bots: &DesktopBots, bot_id: &str) -> Result<SettingsRead, String> {
    let saved = read(bots, bot_id)?;
    let runtime = &bots.runtime;
    let service = &runtime.app_service;
    let model = service.model_selection(DESKTOP_AUDIENCE_ID, bot_id).ok().flatten();
    let photo_model = runtime.capability_store.get_bot_vision_model_authority(bot_id).ok().flatten();
    let thinking_levels = model.as_ref().and_then(|model| read_levels(bots, bot_id, model));
    Ok(SettingsRead {
        saved,
        model,
        photo_model: photo_model.map(|stored| (stored.selection.provider_id, stored.selection.model_id)),
        thinking_levels,
    })
}

/// How much `model` can think, when that is known. Waits for connectors.
fn read_levels(bots: &DesktopBots, bot_id: &str, model: &(String, String)) -> Option<Vec<BotRoutineThinkingLevel>> {
    let service = &bots.runtime.app_service;
    let levels = service.model_thinking_levels(DESKTOP_AUDIENCE_ID, Some(bot_id), &model.0, &model.1).ok()??;
    let levels: Vec<BotRoutineThinkingLevel> = serde_json::from_value(serde_json::json!(levels)).ok()?;
    Some(levels).filter(|levels| !levels.is_empty())
}

fn read(bots: &DesktopBots, bot_id: &str) -> Result<SavedAccess, String> {
    let runtime = &bots.runtime;
    let service = &runtime.app_service;
    service.initialize().map_err(|e| e.to_string())?;
    let policy = service.bot_access(bot_id).map_err(|e| e.to_string())?;
    let web_search = runtime.capability_store.get_bot_web_search_enabled(bot_id).map_err(|e| e.to_string())?;
    let catalog = service.capability_catalog(DESKTOP_AUDIENCE_ID, Some(bot_id)).map_err(|e| e.to_string())?;
    let catalog = page_catalog(catalog);
    let access = match policy.custom {
        Some(custom) => BotAccessViewAccess::Custom(BotCustomAccess {
            provider_id: custom.provider_id,
            model_id: custom.model_id,
            file_scope_ids: custom.file_scope_ids,
            shell_enabled: custom.shell_enabled,
            connection_ids: custom.connection_ids,
            skill_ids: custom.skill_ids,
            other_capability_ids: custom.other_capability_ids,
        }),
        None if policy.access_mode == "full" => BotAccessViewAccess::Full,
        None => return Err("This Bot’s access could not be read.".to_owned()),
    };
    let model = service.model_selection(DESKTOP_AUDIENCE_ID, bot_id).map_err(|e| e.to_string())?;
    let state = BotAccessState {
        access,
        model_selection: model.map(|(provider, model)| BotModelSelection::new(provider, model)),
        vision_model_selection: None,
        web_search_enabled: Some(web_search),
    };
    Ok(SavedAccess { access: access_draft_from_state(Some(&state), &catalog), catalog, revision: policy.revision })
}

fn row_id(tool: &BotToolRef) -> String {
    format!("{}:{}", tool.key.as_str(), tool.id)
}

fn list(app: &App) -> Vec<BotToolStatus> {
    let changes = &app.bots_ui.tool_access.changes;
    open_read(app).map(|read| bot_tool_list(&read.saved.catalog, &read.saved.access, changes)).unwrap_or_default()
}

/// Shows the tools as they are with the waiting switches.
fn show(app: &mut App) {
    let list = list(app);
    let about = list.iter().filter_map(|status| {
        Some((
            row_id(&BotToolRef::from(&status.tool)),
            status.tool.description.clone().filter(|about| !about.is_empty())?,
        ))
    });
    let about = about.collect();
    let rows = list
        .into_iter()
        .map(|status| BotToolRow {
            id: row_id(&BotToolRef::from(&status.tool)),
            label: status.tool.label,
            group: status.tool.group.to_owned(),
            on: status.on,
            available: status.available,
        })
        .collect();
    let changes = &app.bots_ui.tool_access.changes;
    let draft = open_read(app).map(|read| {
        let saved = &read.saved;
        (&saved.catalog, with_tool_changes(&saved.catalog, &saved.access, changes))
    });
    let (loading, changed) = (draft.is_none(), !changes.is_empty());
    let full = draft.as_ref().is_some_and(|(_, draft)| draft.uses_full_access);
    let files = draft.map_or_else(Vec::new, |(catalog, draft)| {
        let places = catalog.file_scopes.iter().map(|place| BotFilesRow {
            id: place.id.clone(),
            label: place.label.clone(),
            description: place.description.clone(),
            on: draft.file_scope_ids.contains(&place.id),
            available: place.available,
        });
        places.collect()
    });
    let advanced = &mut app.bots_ui.advanced;
    advanced.tools.loading = loading && advanced.tools.error.is_none();
    advanced.tools.full = full;
    advanced.tools.files = files;
    advanced.tools.rows = rows;
    advanced.tools.about = about;
    advanced.draft.tools_changed = changed;
}

/// Lets `choice` wait for Save as the open Bot's model and its model for photos
/// (`onChange` at renderer/main/bots/bot-advanced.tsx:222 and :267).
pub(super) fn pick_models(app: &mut App, choice: BotModelChoice) {
    if app.bots_ui.advanced.saving || choice.model_id.is_none() {
        return;
    }
    app.bots_ui.tool_access.models = Some(choice);
    show_models(app);
}

/// Shows the open Bot's models as they were read, or as picked since then, or that they aren't known yet.
fn show_models(app: &mut App) {
    let saved = open_read(app).map(|read| choice_of(read.model.clone(), read.photo_model.clone()));
    let models = &mut app.bots_ui.tool_access.models;
    if models.as_ref().zip(saved.as_ref()).is_some_and(|(picked, saved)| same_bot_model_choice(picked, saved)) {
        *models = None;
    }
    let picked = models.clone();
    app.bots_ui.advanced.draft.model_id = picked.as_ref().and_then(|picked| picked.model_id.clone());
    if let Some(BotModelChoice { provider_id, model_id, vision_provider_id, vision_model_id }) = picked
        && saved.is_some()
    {
        let model = provider_id.zip(model_id);
        app.bots_ui.advanced.supported_thinking_levels = model.clone().and_then(|model| levels_of(app, model));
        show_choice(app, model, vision_provider_id.zip(vision_model_id));
        return;
    }
    let read = open_read(app).map(|read| (read.model.clone(), read.photo_model.clone(), read.thinking_levels.clone()));
    let (model, photo_model, levels) = read.unwrap_or_default();
    app.bots_ui.advanced.supported_thinking_levels = levels;
    show_choice(app, model, photo_model);
}

fn choice_of(model: Option<(String, String)>, photo_model: Option<(String, String)>) -> BotModelChoice {
    let ((provider_id, model_id), (vision_provider_id, vision_model_id)) = (model.unzip(), photo_model.unzip());
    BotModelChoice { provider_id, model_id, vision_provider_id, vision_model_id }
}

/// How much a picked model can think; asked apart from the window when it is not known.
fn levels_of(app: &mut App, model: (String, String)) -> Option<Vec<BotRoutineThinkingLevel>> {
    if let Some(read) = open_read(app).filter(|read| read.model.as_ref() == Some(&model)) {
        return read.thinking_levels.clone();
    }
    if let Some((_, levels)) = app.bots_ui.tool_access.levels.as_ref().filter(|(of, _)| *of == model) {
        return levels.clone();
    }
    app.bots_ui.tool_access.levels = Some((model.clone(), None));
    let bot_id = app.bots_ui.active_bot_id.clone()?;
    let bots = Arc::clone(&app.services.bots);
    let asked = model.clone();
    let started = app.run_apart(
        move || Ok(read_levels(&bots, &bot_id, &asked)),
        move |app, levels| {
            let known = &mut app.bots_ui.tool_access.levels;
            if known.as_ref().is_some_and(|(of, _)| *of == model) {
                *known = Some((model, levels.ok().flatten()));
                show_models(app);
                app.sync();
            }
        },
    );
    if started.is_err() {
        app.bots_ui.tool_access.levels = None;
    }
    None
}

/// Shows these as the open Bot's model and its model for photos.
fn show_choice(app: &mut App, model: Option<(String, String)>, photo_model: Option<(String, String)>) {
    let known = model.as_ref().zip(catalog(app)).and_then(|((provider_id, model_id), catalog)| {
        let provider = catalog.providers.iter().find(|provider| provider.id == *provider_id)?;
        let model = provider.models.iter().find(|model| model.id == *model_id)?;
        Some((model.label.clone(), model.supports_images != Some(false)))
    });
    let (label, reads_images) = known.unwrap_or_else(|| ("Choose a model".to_owned(), true));
    let ui = &mut app.bots_ui;
    ui.advanced.saved_model_id = model.as_ref().map(|(_, id)| id.clone()).unwrap_or_default();
    ui.advanced.saved_model_label = label;
    ui.advanced.saved_model_supports_images = reads_images;
    ui.model_choice = model;
    ui.photo_model_choice = photo_model;
}

/// Reads the open Bot's access again. What was read before stays on screen meanwhile, and so do the switches
/// that wait for Save.
pub(super) fn load(app: &mut App) {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    show(app);
    show_models(app);
    let seen = app.services.bots.runtime.offers_revision();
    let access = &mut app.bots_ui.tool_access;
    access.seen = seen;
    if let Some(changed) = access.reading.get_mut(&bot_id) {
        *changed = true;
        return;
    }
    access.reading.insert(bot_id.clone(), false);
    let (bots, asked, read_of) = (Arc::clone(&app.services.bots), bot_id.clone(), bot_id.clone());
    let started = app.run_apart(move || read_settings(&bots, &asked), move |app, read| landed(app, &read_of, read));
    if let Err(error) = started {
        landed(app, &bot_id, Err(error));
    }
}

fn landed(app: &mut App, bot_id: &str, read: Result<SettingsRead, String>) {
    let ui = &mut app.bots_ui;
    let changed = ui.tool_access.reading.remove(bot_id) == Some(true);
    let open = ui.active_bot_id.as_deref() == Some(bot_id);
    if open && changed && ui.tool_access.read.contains_key(bot_id) {
        // This answer may be from before the change.
        return load(app);
    }
    keep(app, bot_id, read);
    if open && changed {
        load(app);
    }
    app.sync();
}

/// `read` is what is known of `bot_id` now, and shows when that Bot is open.
fn keep(app: &mut App, bot_id: &str, read: Result<SettingsRead, String>) {
    let ui = &mut app.bots_ui;
    let error = read.as_ref().err().cloned();
    match read {
        Ok(read) => drop(ui.tool_access.read.insert(bot_id.to_owned(), read)),
        Err(_) => drop(ui.tool_access.read.remove(bot_id)),
    }
    if ui.active_bot_id.as_deref() == Some(bot_id) {
        ui.advanced.tools.error = error;
        ui.tool_access.levels = None;
        show(app);
        show_models(app);
    }
}

/// Reads the Settings on screen again once what this computer offers its Bots changed: the providers were
/// read, a connector came up, a sign-in or a setting changed.
pub(super) fn follow(app: &mut App) {
    if app.bots_ui.tool_access.seen != app.services.bots.runtime.offers_revision() {
        load(app);
    }
}

/// Drops the switches and the models that wait for Save.
pub(super) fn revert(app: &mut App) {
    app.bots_ui.tool_access.changes.clear();
    app.bots_ui.tool_access.models = None;
    show(app);
    show_models(app);
}

/// Opens or closes "Disable a tool", with the apps and skills that are here now.
pub(super) fn pick(app: &mut App, open: bool) {
    if open {
        load(app);
    }
    app.bots_ui.advanced.tools.picking = open;
    app.bots_ui.advanced_edits.tool_search = Default::default();
}

/// Switches the tool of row `id`.
pub(super) fn switch(app: &mut App, id: &str, on: bool) {
    if let Some(found) = list(app).into_iter().find(|status| row_id(&BotToolRef::from(&status.tool)) == id) {
        change(app, |saved, changes| switch_tool(&saved.catalog, &saved.access, changes, &found.tool, on));
    }
    app.bots_ui.advanced.tools.picking = false;
}

/// Lets the Bot use the files of the place `id`, or not.
pub(super) fn switch_place(app: &mut App, id: &str, on: bool) {
    change(app, |saved, changes| switch_files(&saved.catalog, &saved.access, changes, id, on));
}

/// "Use everything".
pub(super) fn use_everything(app: &mut App) {
    change(app, |saved, changes| use_every_tool(&saved.access, changes));
}

fn change(app: &mut App, make: impl FnOnce(&SavedAccess, &mut Vec<BotToolChange>)) {
    let ui = &mut app.bots_ui;
    let access = &mut ui.tool_access;
    if let Some(read) = ui.active_bot_id.as_ref().and_then(|bot_id| access.read.get(bot_id)) {
        make(&read.saved, &mut access.changes);
    }
    show(app);
}

/// What a Save changes in a Bot's access.
#[derive(Default)]
struct AccessChange {
    model: Option<(String, String)>,
    photo_model: Option<Option<(String, String)>>,
    tools: Vec<BotToolChange>,
}

/// Saves the models and the switches of the open Bot that wait, made to the access it has now, then runs `done` for that Bot.
pub(super) fn save_changes(app: &mut App, done: fn(&mut App, &str, Result<(), String>)) {
    let tools = app.bots_ui.tool_access.changes.clone();
    let picked = app.bots_ui.tool_access.models.clone();
    if tools.is_empty() && picked.is_none() {
        if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
            done(app, &bot_id, Ok(()));
        }
        return;
    }
    let mut change = AccessChange { tools, ..Default::default() };
    if let Some(picked) = picked {
        change.model = picked.provider_id.zip(picked.model_id);
        // A choice without a model for photos takes the saved one away.
        change.photo_model = Some(picked.vision_provider_id.zip(picked.vision_model_id));
    }
    save(app, change, move |app, bot_id, saved| {
        if saved.is_ok() {
            let ui = &mut app.bots_ui;
            if ui.active_bot_id.as_deref() == Some(bot_id) {
                ui.tool_access.changes.clear();
                ui.tool_access.models = None;
                ui.advanced.draft.model_id = None;
            } else if let Some(kept) = ui.tool_access.kept.get_mut(bot_id) {
                kept.changes.clear();
                kept.models = None;
                kept.draft.tools_changed = false;
                kept.draft.model_id = None;
            }
        }
        done(app, bot_id, saved);
    });
}

/// Saves `change` for the open Bot apart from the window; its controls rest until `done` runs. What was
/// saved is read back with it, so that the page never shows the old access in between.
fn save(app: &mut App, change: AccessChange, done: impl FnOnce(&mut App, &str, Result<(), String>) + Send + 'static) {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    app.bots_ui.tool_access.saving.insert(bot_id.clone());
    app.bots_ui.advanced.saving = true;
    let (bots, asked, saved_of) = (Arc::clone(&app.services.bots), bot_id.clone(), bot_id.clone());
    let started = app.run_apart(
        move || write(&bots, &asked, change).map(|record| (record, read_settings(&bots, &asked))),
        move |app, saved| {
            rest_ends(app, &saved_of);
            let (saved, read) = match saved {
                Ok((record, read)) => {
                    app.bots_ui.recorded_access_updates.extend(record);
                    (Ok(()), Some(read))
                }
                Err(error) => (Err(error), None),
            };
            done(app, &saved_of, saved);
            if let Some(read) = read {
                if let Some(changed) = app.bots_ui.tool_access.reading.get_mut(&saved_of) {
                    *changed = true;
                }
                keep(app, &saved_of, read);
            }
            app.sync();
        },
    );
    if let Err(error) = started {
        rest_ends(app, &bot_id);
        load(app);
        app.toast_error_now(&error, None);
    }
}

/// The Settings of `bot_id` can be used again.
fn rest_ends(app: &mut App, bot_id: &str) {
    let ui = &mut app.bots_ui;
    ui.tool_access.saving.remove(bot_id);
    if ui.active_bot_id.as_deref() == Some(bot_id) {
        ui.advanced.saving = false;
    }
}

/// Full access needs the person's yes to its notice, which "Use everything" is
/// (`saveAccessDraft` in `renderer/main/bots/bot-advanced.tsx`).
fn accept_full_access(bots: &DesktopBots) -> Result<(), String> {
    let accepted = matches!(
        bots.access_notice()?,
        BotNoticeStatus::Acknowledged { accepted_decision, .. } if accepted_decision.as_str() == "continue_full"
    );
    if !accepted {
        bots.acknowledge_notice("continue_full", false)?;
    }
    Ok(())
}

/// Waits for connectors. Returns what was saved, if anything changed.
fn write(bots: &DesktopBots, bot_id: &str, change: AccessChange) -> Result<Option<RecordedBotAccessUpdate>, String> {
    let AccessChange { model, photo_model, tools: changes } = change;
    let SavedAccess { catalog, access: saved, revision } = read(bots, bot_id)?;
    let access = with_tool_changes(&catalog, &saved, &changes);
    if access == saved && model.is_none() && photo_model.is_none() {
        return Ok(None);
    }
    let away: Vec<String> = bot_tool_list(&catalog, &saved, &changes)
        .into_iter()
        .filter(|status| status.on && !status.available)
        .map(|status| status.tool.label)
        .collect();
    if !away.is_empty() {
        // Custom access is saved whole, and only with tools that are here.
        let (are, them) = if away.len() == 1 { ("isn’t", "it") } else { ("aren’t", "them") };
        let names = away.join(", ");
        return Err(format!(
            "{names} {are} available right now. Turn {them} off under Tools, or bring {them} back first."
        ));
    }
    let own = bots.runtime.app_service.model_selection(DESKTOP_AUDIENCE_ID, bot_id);
    let (provider_id, model_id) =
        model.or(own.map_err(|e| e.to_string())?).ok_or("Choose a model for this Bot first.")?;
    let full = access.uses_full_access;
    if full && !saved.uses_full_access {
        accept_full_access(bots)?;
    }
    let web_search = if full {
        access.web_search_enabled
    } else {
        let web = aiden_feature_bots::bot_access_draft::BOT_WEB_SEARCH_CAPABILITY_LABEL;
        catalog.other_capabilities.iter().any(|o| o.label == web && access.other_capability_ids.contains(&o.id))
    };
    let record = RecordedBotAccessUpdate {
        bot_id: bot_id.to_owned(),
        expected_revision: revision.clone(),
        access_mode: if full { "full" } else { "custom" }.to_owned(),
        provider_id: provider_id.clone(),
        model_id: model_id.clone(),
        shell_enabled: access.shell_enabled,
        file_scope_ids: access.file_scope_ids.clone(),
        connection_ids: access.connection_ids.clone(),
        skill_ids: access.skill_ids.clone(),
        other_capability_ids: access.other_capability_ids.clone(),
    };
    let custom = BotCustomSelection {
        provider_id: provider_id.clone(),
        model_id: model_id.clone(),
        shell_enabled: access.shell_enabled,
        file_scope_ids: access.file_scope_ids,
        connection_ids: access.connection_ids,
        skill_ids: access.skill_ids,
        other_capability_ids: access.other_capability_ids,
    };
    bots.runtime
        .app_service
        .update_bot_access(&UpdateBotAccessInput {
            audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
            bot_id: bot_id.to_owned(),
            expected_revision: revision,
            refuse_drifted_grants: None,
            no_wider_than_full: saved.uses_full_access && !web_search,
            access: AppBotAccessUpdate {
                access_mode: record.access_mode.clone(),
                catalog_revision: catalog.revision,
                confirmed_foreground: full.then_some(true),
                web_search_enabled: full.then_some(web_search),
                provider_id: full.then_some(provider_id),
                model_id: full.then_some(model_id),
                custom: (!full).then_some(custom),
                vision_model: photo_model, // none keeps the saved one
            },
        })
        .map_err(|e| e.to_string())?;
    Ok(Some(record))
}
