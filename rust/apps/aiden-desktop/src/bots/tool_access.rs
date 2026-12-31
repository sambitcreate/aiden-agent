//! What a Bot may use, as its Settings show and save it: its tools, apps and skills, and its models.

use aiden_bots::application_service::{AppBotAccessUpdate, UpdateBotAccessInput};
use aiden_bots::capability::shared::{self, BotCustomSelection, BotNoticeStatus};
use aiden_feature_bots::bot_access_draft::{
    BotAccessDraft, BotAccessState, BotAccessViewAccess, BotCapabilityCatalog, BotCapabilityOption, BotCustomAccess,
    BotFileScopeKind, BotFileScopeOption, BotModelOption, BotModelSelection, BotProviderOption, BotToolRef,
    access_draft_from_state,
};
use aiden_feature_bots::bot_model_choice::BotModelChoice;
use aiden_feature_bots::bot_tool_changes::{
    BotToolChange, BotToolStatus, bot_tool_list, switch_files, switch_tool, use_every_tool, with_tool_changes,
};
use aiden_feature_bots_pages::advanced_tools::{BotFilesRow, BotToolRow};

use super::runtime::DESKTOP_AUDIENCE_ID;
use super::ui::RecordedBotAccessUpdate;
use crate::app::App;

/// The access the open Bot has, with the switches waiting for Save.
#[derive(Default)]
pub struct BotToolAccess {
    read: Option<SavedAccess>,
    changes: Vec<BotToolChange>,
}

/// A Bot's saved access, and what this computer offers it now.
#[derive(Clone)]
struct SavedAccess {
    catalog: BotCapabilityCatalog,
    access: BotAccessDraft,
    revision: String,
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

fn read(app: &App, bot_id: &str) -> Result<SavedAccess, String> {
    let runtime = &app.services.bots.runtime;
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
    let access = &app.bots_ui.tool_access;
    access.read.as_ref().map(|read| bot_tool_list(&read.catalog, &read.access, &access.changes)).unwrap_or_default()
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
    let ui = &mut app.bots_ui;
    let access = &ui.tool_access;
    let draft =
        access.read.as_ref().map(|read| (read, with_tool_changes(&read.catalog, &read.access, &access.changes)));
    ui.advanced.tools.full = draft.as_ref().is_some_and(|(_, draft)| draft.uses_full_access);
    ui.advanced.tools.files = draft.map_or_else(Vec::new, |(read, draft)| {
        let places = read.catalog.file_scopes.iter().map(|place| BotFilesRow {
            id: place.id.clone(),
            label: place.label.clone(),
            description: place.description.clone(),
            on: draft.file_scope_ids.contains(&place.id),
            available: place.available,
        });
        places.collect()
    });
    ui.advanced.tools.rows = rows;
    ui.advanced.tools.about = about;
    ui.advanced.draft.tools_changed = !access.changes.is_empty();
}

/// Reads the open Bot's access again. Switches that wait for Save stay.
pub(super) fn load(app: &mut App) {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    let read = read(app, &bot_id);
    let ui = &mut app.bots_ui;
    ui.advanced.tools.error = read.as_ref().err().cloned();
    ui.tool_access.read = read.ok();
    show(app);
}

/// Drops the switches that wait for Save.
pub(super) fn revert(app: &mut App) {
    app.bots_ui.tool_access.changes.clear();
    show(app);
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
    let found = list(app).into_iter().find(|status| row_id(&BotToolRef::from(&status.tool)) == id);
    let access = &mut app.bots_ui.tool_access;
    if let (Some(status), Some(read)) = (found, &access.read) {
        switch_tool(&read.catalog, &read.access, &mut access.changes, &status.tool, on);
    }
    app.bots_ui.advanced.tools.picking = false;
    show(app);
}

/// Lets the Bot use the files of the place `id`, or not.
pub(super) fn switch_place(app: &mut App, id: &str, on: bool) {
    let access = &mut app.bots_ui.tool_access;
    if let Some(read) = &access.read {
        switch_files(&read.catalog, &read.access, &mut access.changes, id, on);
    }
    show(app);
}

/// "Use everything".
pub(super) fn use_everything(app: &mut App) {
    let access = &mut app.bots_ui.tool_access;
    if let Some(read) = &access.read {
        use_every_tool(&read.access, &mut access.changes);
    }
    show(app);
}

/// The switches waiting for Save, made to the access the Bot has now.
pub(super) fn save_changes(app: &mut App) -> Result<(), String> {
    let changes = app.bots_ui.tool_access.changes.clone();
    if changes.is_empty() {
        return Ok(());
    }
    save(app, None, None, &changes)?;
    app.bots_ui.tool_access.changes.clear();
    load(app);
    Ok(())
}

/// Saves the Bot's model and its model for photos; a choice without one for photos takes the saved one
/// away. Switches that wait for Save stay waiting.
pub(super) fn save_model(app: &mut App, choice: &BotModelChoice) -> Result<(), String> {
    let choice = choice.clone();
    let photos = choice.vision_provider_id.zip(choice.vision_model_id);
    save(app, choice.provider_id.zip(choice.model_id), Some(photos), &[])
}

/// Full access needs the person's yes to its notice, which "Use everything" is
/// (`saveAccessDraft` in `renderer/main/bots/bot-advanced.tsx`).
fn accept_full_access(app: &App) -> Result<(), String> {
    let accepted = matches!(
        app.services.bots.access_notice()?,
        BotNoticeStatus::Acknowledged { accepted_decision, .. } if accepted_decision.as_str() == "continue_full"
    );
    if !accepted {
        app.services.bots.acknowledge_notice("continue_full", false)?;
    }
    Ok(())
}

fn save(
    app: &mut App,
    model: Option<(String, String)>,
    photo_model: Option<Option<(String, String)>>,
    changes: &[BotToolChange],
) -> Result<(), String> {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return Ok(()) };
    let SavedAccess { catalog, access: saved, revision } = read(app, &bot_id)?;
    let access = with_tool_changes(&catalog, &saved, changes);
    if access == saved && model.is_none() && photo_model.is_none() {
        return Ok(());
    }
    let away: Vec<String> = bot_tool_list(&catalog, &saved, changes)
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
    let own = app.services.bots.runtime.app_service.model_selection(DESKTOP_AUDIENCE_ID, &bot_id);
    let (provider_id, model_id) =
        model.or(own.map_err(|e| e.to_string())?).ok_or("Choose a model for this Bot first.")?;
    let full = access.uses_full_access;
    if full && !saved.uses_full_access {
        accept_full_access(app)?;
    }
    let web_search = if full {
        access.web_search_enabled
    } else {
        let web = aiden_feature_bots::bot_access_draft::BOT_WEB_SEARCH_CAPABILITY_LABEL;
        catalog.other_capabilities.iter().any(|o| o.label == web && access.other_capability_ids.contains(&o.id))
    };
    let record = RecordedBotAccessUpdate {
        bot_id: bot_id.clone(),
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
    app.services
        .bots
        .runtime
        .app_service
        .update_bot_access(&UpdateBotAccessInput {
            audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
            bot_id,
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
    app.bots_ui.recorded_access_updates.push(record);
    Ok(())
}
