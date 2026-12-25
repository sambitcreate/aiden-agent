//! Settings from chat on the desktop (`main/services/bot-settings-changes/service-main.ts`): the real
//! Bot and access stores, the Bot computers and Scheduled tasks behind `update_bot`.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_bot_computers::host::{BotComputerHostService, DeleteComputerOptions};
use aiden_bot_computers::shared::{
    BOT_COMPUTER_SET_UP_OFF, BOT_COMPUTER_SHARED_ID, BotComputerAssignTarget, BotComputerKind, BotComputerSetupState,
    BotComputerUnsupportedReason,
};
use aiden_bot_computers::types::{BotComputerError, BotComputerErrorCode};
use aiden_bots::application_service::{AppBotAccessUpdate, BotApplicationService, UpdateBotAccessInput};
use aiden_bots::bot_store::BotStore;
use aiden_bots::capability::shared::{BotAccessUpdate, BotAccessView, BotCapabilityCatalog};
use aiden_bots::capability::store::BotCapabilityStore;
use aiden_bots::settings_changes::{
    BotSettingsChangeError, BotSettingsComputer, BotSettingsComputers, BotSettingsModelOption, BotSettingsModelRef,
    BotSettingsPortDeps, BotSettingsSchedules, CreatedBotComputer,
};
use aiden_bots::types::{BotDefinition, BotUpdateInput};
use aiden_config::{PortableConfigStores, SettingsWriteError};
use aiden_json::{Object, Value};

use super::{DESKTOP_AUDIENCE_ID, DesktopBotCatalog, DesktopBotToolContext, SettingsChangesHub, host_for_profile};
use crate::bot_computers::DesktopBotComputers;
use crate::schedule_runtime::{block_on, scheduler_for};

/// `BOT_SCHEDULES_CAPABILITY_LABEL`: the capability's id is opaque.
const SCHEDULES_LABEL: &str = "Schedules";
/// Scheduled tasks in Settings.
const ENABLED: &str = "scheduledTasksEnabled";
const NO_COMPUTERS_HERE: &str = "Bot computers need a Mac with Apple silicon.";

/// The Bot computers, as `update_bot` may use them.
pub(super) struct ChatComputers(Arc<DesktopBotComputers>);

impl ChatComputers {
    /// Asks the Bot computers service, which only exists on a Mac that can have them.
    fn ask<T, F>(&self, work: impl FnOnce(BotComputerHostService) -> F) -> Result<T, String>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, BotComputerError>> + Send + 'static,
    {
        if !self.0.supported() {
            return Err(NO_COMPUTERS_HERE.to_owned());
        }
        self.0.run(work(self.0.host()))
    }
}

impl BotSettingsComputers for ChatComputers {
    fn read(&self, bot_id: &str) -> Result<Option<BotComputerAssignTarget>, String> {
        if !self.0.supported() {
            return Ok(None);
        }
        let bot_id = bot_id.to_owned();
        let computer = self.ask(|host| async move { Ok(host.computer(&bot_id).await) })?;
        Ok(computer.map(|computer| match computer.computer_id {
            id if id == BOT_COMPUTER_SHARED_ID => BotComputerAssignTarget::Shared,
            computer_id => BotComputerAssignTarget::Existing { computer_id },
        }))
    }

    fn list(&self, bot_id: &str) -> Result<Vec<BotSettingsComputer>, String> {
        if !self.0.supported() {
            return Ok(Vec::new());
        }
        let vms = self.ask(|host| async move { host.status().await })?.vms;
        let usable = vms.into_iter().filter(|vm| {
            // Another Bot's own computer is that Bot's business.
            vm.kind == BotComputerKind::Shared || vm.assigned_bot_ids.iter().any(|id| id == bot_id)
        });
        Ok(usable.map(|vm| BotSettingsComputer { id: vm.id, name: vm.name, kind: vm.kind }).collect())
    }

    fn refusal(&self, bot_id: &str, target: &BotComputerAssignTarget) -> Result<Option<String>, String> {
        if !self.0.supported() {
            return Ok(Some(NO_COMPUTERS_HERE.to_owned()));
        }
        let status = self.ask(|host| async move { host.status().await })?;
        match status.setup {
            BotComputerSetupState::Ready { .. } => {}
            BotComputerSetupState::Unsupported { reason: BotComputerUnsupportedReason::SetUpOff } => {
                return Ok(Some(BOT_COMPUTER_SET_UP_OFF.to_owned()));
            }
            _ => return Ok(Some("Set up Bot computers in Settings first.".to_owned())),
        }
        let BotComputerAssignTarget::Existing { computer_id } = target else { return Ok(None) };
        let Some(vm) = status.vms.iter().find(|vm| vm.id == *computer_id) else {
            return Ok(Some(format!("No Bot computer with id \"{computer_id}\" exists.")));
        };
        let usable = vm.kind == BotComputerKind::Shared || vm.assigned_bot_ids.iter().any(|id| id == bot_id);
        Ok((!usable).then(|| {
            "You can't attach to another Bot's dedicated computer from chat. Only the person changes that in settings."
                .to_owned()
        }))
    }

    fn assign(&self, bot_id: &str, target: &BotComputerAssignTarget) -> Result<Option<CreatedBotComputer>, String> {
        let (bot_id, target) = (bot_id.to_owned(), target.clone());
        let assigned = self.ask(|host| async move { host.assign_computer_with_provenance(&bot_id, target).await })?;
        Ok(assigned
            .created_computer
            .map(|made| CreatedBotComputer { computer_id: made.computer_id, creation_token: made.creation_token }))
    }

    fn unassign(&self, bot_id: &str) -> Result<(), String> {
        let bot_id = bot_id.to_owned();
        self.ask(|host| async move { host.delete_for_bot(&bot_id).await })
    }

    fn delete_created(&self, created: &CreatedBotComputer) -> Result<(), String> {
        let created = created.clone();
        self.ask(|host| async move {
            let options = DeleteComputerOptions { force: false, creation_token: Some(created.creation_token) };
            match host.delete_computer(&created.computer_id, options).await {
                // Gone already, or another Bot joined it: theirs to keep (`isSafeDeleteRollbackSkip`).
                Err(error) if matches!(error.code, BotComputerErrorCode::NoComputer | BotComputerErrorCode::Busy) => {
                    Ok(())
                }
                result => result,
            }
        })
    }
}

/// Scheduled tasks in Settings, and the Bot's own grant to use them.
pub(super) struct ChatSchedules {
    stores: Arc<PortableConfigStores>,
    app_service: BotApplicationService,
    catalog: DesktopBotCatalog,
}

impl ChatSchedules {
    fn save(&self, enabled: bool) -> Result<(), String> {
        if !self.stores.writable() {
            return Err(SettingsWriteError::ReadOnly.to_string());
        }
        let saved = self.stores.settings.mutate(|document| {
            let Some(root) = document.as_object_mut() else { return Ok(()) };
            if root.get("settings").and_then(Value::as_object).is_none() {
                root.insert("settings", Value::Object(Object::new()));
            }
            if let Some(settings) = root.get_mut("settings").and_then(Value::as_object_mut) {
                settings.insert(ENABLED, Value::Bool(enabled));
            }
            Ok(())
        });
        saved.map_err(|error| error.to_string())
    }

    /// `configStore.setSettings`, then `scheduleService.setGlobalEnabled`. A scheduler that hasn't
    /// started yet reads the setting when it does.
    fn switch(&self, enabled: bool) -> Result<(), String> {
        self.save(enabled)?;
        let Some(scheduler) = scheduler_for(&self.stores) else { return Ok(()) };
        let core = Arc::clone(&scheduler.core);
        let switched = block_on(&scheduler.handle, async move { core.set_global_enabled(enabled).await });
        if switched.is_err() {
            // What Settings shows stays what the scheduler does.
            drop(self.save(!enabled));
        }
        scheduler.rearm.notify_one();
        switched
    }
}

impl BotSettingsSchedules for ChatSchedules {
    fn granted(&self, bot_id: &str) -> Result<bool, String> {
        if !self.on_for_all()? {
            return Ok(false);
        }
        let access = self.app_service.bot_access(bot_id).map_err(|error| error.to_string())?;
        if access.access_mode == "full" {
            return Ok(true);
        }
        let catalog = self.catalog.runtime_snapshot(Some(bot_id), None, &[])?.catalog;
        let schedules = catalog.other_capabilities.iter().find(|option| option.label == SCHEDULES_LABEL);
        let granted = access.custom.map(|custom| custom.other_capability_ids).unwrap_or_default();
        Ok(schedules.is_some_and(|option| granted.contains(&option.id)))
    }

    fn on_for_all(&self) -> Result<bool, String> {
        let document = self.stores.settings.load().map_err(|error| error.to_string())?;
        let setting = document.get("settings").and_then(|settings| settings.get(ENABLED));
        Ok(setting.and_then(Value::as_bool) != Some(false))
    }

    fn turn_on_for_all(&self) -> Result<bool, String> {
        if self.on_for_all()? {
            return Ok(false);
        }
        self.switch(true).map(|()| true)
    }

    fn turn_off_for_all(&self) -> Result<(), String> {
        self.switch(false)
    }
}

/// The stores behind `update_bot`.
pub(super) struct DesktopSettingsPortDeps {
    profile_dir: PathBuf,
    bot_store: Arc<BotStore>,
    app_service: BotApplicationService,
    catalog: DesktopBotCatalog,
    capability_store: Arc<BotCapabilityStore>,
    broadcast: Arc<SettingsChangesHub>,
    pub(super) computers: Arc<ChatComputers>,
    pub(super) schedules: Arc<ChatSchedules>,
}

impl DesktopSettingsPortDeps {
    pub(super) fn of(ctx: &DesktopBotToolContext, broadcast: Arc<SettingsChangesHub>) -> Self {
        Self {
            profile_dir: ctx.profile_dir.clone(),
            bot_store: Arc::clone(&ctx.bot_store),
            app_service: ctx.app_service.clone(),
            catalog: ctx.catalog.clone(),
            capability_store: Arc::clone(&ctx.capability_store),
            broadcast,
            computers: Arc::new(ChatComputers(Arc::clone(&ctx.bot_computers))),
            schedules: Arc::new(ChatSchedules {
                stores: Arc::clone(&ctx.stores),
                app_service: ctx.app_service.clone(),
                catalog: ctx.catalog.clone(),
            }),
        }
    }
}

/// Models from providers already connected on this device.
pub(super) fn settings_models(
    catalog: &DesktopBotCatalog,
    bot_id: &str,
) -> Result<Vec<BotSettingsModelOption>, String> {
    let catalog = catalog.runtime_snapshot(Some(bot_id), None, &[])?.catalog;
    Ok(catalog
        .providers
        .into_iter()
        .filter(|provider| provider.available)
        .flat_map(|provider| {
            let (provider_id, provider_label) = (provider.id, provider.label);
            provider.models.into_iter().map(move |model| BotSettingsModelOption {
                provider_id: provider_id.clone(),
                model_id: model.id,
                label: format!("{} ({provider_label})", model.label),
            })
        })
        .collect())
}

fn settings_change_error(error: aiden_bots::application_service::BotApplicationError) -> BotSettingsChangeError {
    match error {
        aiden_bots::application_service::BotApplicationError::RevisionConflict { .. } => {
            BotSettingsChangeError::Conflict
        }
        other => BotSettingsChangeError::Invalid(other.to_string()),
    }
}

impl BotSettingsPortDeps for DesktopSettingsPortDeps {
    fn get_bot(&self, bot_id: &str) -> Result<Option<BotDefinition>, String> {
        self.bot_store.get(bot_id).map_err(|e| e.to_string())
    }

    fn model_selection(&self, bot_id: &str) -> Result<Option<BotSettingsModelRef>, String> {
        self.app_service
            .model_selection(DESKTOP_AUDIENCE_ID, bot_id)
            .map(|opt| opt.map(|(provider_id, model_id)| BotSettingsModelRef { provider_id, model_id }))
            .map_err(|e| e.to_string())
    }

    fn get_bot_access(&self, bot_id: &str) -> Result<BotAccessView, String> {
        let view = self.app_service.bot_access(bot_id).map_err(|e| e.to_string())?;
        let val = serde_json::to_value(&view).map_err(|e| e.to_string())?;
        serde_json::from_value(val).map_err(|e| e.to_string())
    }

    fn capability_catalog(&self, bot_id: &str) -> Result<BotCapabilityCatalog, String> {
        self.catalog.runtime_snapshot(Some(bot_id), None, &[]).map(|s| s.catalog)
    }

    fn bot_web_search_enabled(&self, bot_id: &str) -> Result<bool, String> {
        self.capability_store.get_bot_web_search_enabled(bot_id).map_err(|error| error.to_string())
    }

    fn update_bot_access_refusing_drifted_grants(
        &self,
        bot_id: &str,
        expected_revision: &str,
        access: BotAccessUpdate,
    ) -> Result<(), BotSettingsChangeError> {
        let app_access = match access {
            BotAccessUpdate::Full { catalog_revision, provider_id, model_id, web_search_enabled, .. } => {
                AppBotAccessUpdate {
                    access_mode: "full".to_owned(),
                    catalog_revision,
                    confirmed_foreground: Some(true),
                    provider_id,
                    model_id,
                    vision_model: None,
                    web_search_enabled,
                    custom: None,
                }
            }
            BotAccessUpdate::Custom { catalog_revision, custom, .. } => AppBotAccessUpdate {
                access_mode: "custom".to_owned(),
                catalog_revision,
                confirmed_foreground: None,
                provider_id: None,
                model_id: None,
                vision_model: None,
                web_search_enabled: None,
                custom: Some(custom),
            },
        };
        self.app_service
            .update_bot_access(&UpdateBotAccessInput {
                audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
                bot_id: bot_id.to_owned(),
                expected_revision: expected_revision.to_owned(),
                access: app_access,
                refuse_drifted_grants: Some("Some of this Bot's access changed.".to_owned()),
                no_wider_than_full: false,
            })
            .map(drop)
            .map_err(settings_change_error)
    }

    fn update_bot(&self, input: BotUpdateInput) -> Result<String, BotSettingsChangeError> {
        self.app_service.update_bot(&input).map(|b| b.revision).map_err(settings_change_error)
    }

    fn cancel_wake_ups(&self, bot_id: &str) -> Result<(), String> {
        match host_for_profile(&self.profile_dir) {
            Some(host) => host.wake_ups().cancel_all(bot_id).map(drop),
            None => Err("Routines are still starting. Try again.".to_owned()),
        }
    }

    fn computers(&self) -> Option<&dyn BotSettingsComputers> {
        Some(&*self.computers)
    }

    fn schedules(&self) -> Option<&dyn BotSettingsSchedules> {
        Some(&*self.schedules)
    }

    fn broadcast_changed(&self, bot_id: &str) {
        self.broadcast.notify(bot_id);
    }
}
