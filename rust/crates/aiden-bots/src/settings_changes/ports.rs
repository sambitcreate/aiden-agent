//! The read and write ports behind settings from chat, over the Bot and access stores
//! (`main/services/bot-settings-changes/ports.ts`).

use super::computer::{BotSettingsComputers, MovedBot};
use super::model::{BotSettingsLook, BotSettingsModelRef, BotSettingsPatch, BotSettingsValues};
use super::service::{BotSettingsChangeError, BotSettingsModelOption};
use crate::capability::shared::{BotAccessUpdate, BotAccessView, BotCapabilityCatalog};
use crate::types::{BotAvatarAppearance, BotDefinition, BotUpdateInput, default_bot_interruptions};

/// The capability a custom-access Bot needs to run routines, by its label: its id is opaque.
const BOT_SCHEDULES_CAPABILITY_LABEL: &str = "Schedules";

/// Whether Bots, and this Bot, may run routines.
pub trait BotSettingsSchedules: Send + Sync {
    /// Whether this Bot may, and routines run at all.
    fn granted(&self, bot_id: &str) -> Result<bool, String>;
    /// Whether routines run at all (Scheduled tasks in Settings).
    fn on_for_all(&self) -> Result<bool, String>;
    /// Turns Scheduled tasks on; whether they were off.
    fn turn_on_for_all(&self) -> Result<bool, String>;
    /// Turns Scheduled tasks off again.
    fn turn_off_for_all(&self) -> Result<(), String>;
}

/// The stores the ports read and write, already bound to the desktop audience.
pub trait BotSettingsPortDeps: Send + Sync {
    /// The Bot.
    fn get_bot(&self, bot_id: &str) -> Result<Option<BotDefinition>, String>;
    /// The Bot's own model, if it has one; may fail.
    fn model_selection(&self, bot_id: &str) -> Result<Option<BotSettingsModelRef>, String>;
    /// The Bot's access view (where its model lives); fails when unreadable.
    fn get_bot_access(&self, bot_id: &str) -> Result<BotAccessView, String>;
    /// The current catalog.
    fn capability_catalog(&self, bot_id: &str) -> Result<BotCapabilityCatalog, String>;
    /// Whether the person turned web search on for the Bot.
    fn bot_web_search_enabled(&self, bot_id: &str) -> Result<bool, String>;
    /// Compare-and-swap on `expected_revision`; `Conflict` when it moved. The implementation must set
    /// `refuseDriftedGrants`: a model switch never re-grants folders or apps that drifted since.
    fn update_bot_access_refusing_drifted_grants(
        &self,
        bot_id: &str,
        expected_revision: &str,
        access: BotAccessUpdate,
    ) -> Result<(), BotSettingsChangeError>;
    /// Compare-and-swap on the input's `expected_revision`; `Conflict` when it moved. Returns the
    /// revision this write made.
    fn update_bot(&self, input: BotUpdateInput) -> Result<String, BotSettingsChangeError>;
    /// Cancels every pending wake-up.
    fn cancel_wake_ups(&self, bot_id: &str) -> Result<(), String>;
    /// The Bot computers; none where Bots can't have one.
    fn computers(&self) -> Option<&dyn BotSettingsComputers> {
        None
    }
    /// The schedules; none where routines can't be turned on from chat.
    fn schedules(&self) -> Option<&dyn BotSettingsSchedules> {
        None
    }
    /// Tells open windows the Bot changed.
    fn broadcast_changed(&self, bot_id: &str);
}

/// `createBotSettingsPorts`.
pub struct BotSettingsPorts<D: BotSettingsPortDeps> {
    deps: D,
}

/// `createBotSettingsPorts`.
pub fn create_bot_settings_ports<D: BotSettingsPortDeps>(deps: D) -> BotSettingsPorts<D> {
    BotSettingsPorts { deps }
}

/// The revision a change is decided on: the Bot's identity revision and its access revision (the model
/// lives there), so a desktop edit to either since the read refuses the write.
fn join_revision(bot: &str, access: &str) -> String {
    serde_json::json!([bot, access]).to_string()
}

/// Anything that isn't one of ours matches nothing.
fn split_revision(revision: &str) -> (String, String) {
    serde_json::from_str(revision).unwrap_or_default()
}

impl<D: BotSettingsPortDeps> BotSettingsPorts<D> {
    fn bot_of(&self, bot_id: &str) -> Result<BotDefinition, String> {
        self.deps.get_bot(bot_id)?.ok_or_else(|| "This Bot is no longer available.".to_owned())
    }

    /// The settings and the revision they were read at. Unreadable access leaves an empty revision,
    /// which no model write matches.
    pub fn read(&self, bot_id: &str) -> Result<(BotSettingsValues, String), String> {
        let bot = self.bot_of(bot_id)?;
        let model = self.deps.model_selection(bot_id).unwrap_or_default();
        let access = self.deps.get_bot_access(bot_id).map(|view| view.revision).unwrap_or_default();
        let revision = join_revision(&bot.revision, &access);
        let values = BotSettingsValues {
            name: bot.name,
            description: bot.description.unwrap_or_default(),
            look: BotSettingsLook { color: bot.avatar.color, shape: bot.avatar.shape },
            instructions: bot.instructions,
            daily_check_ins: bot.self_wake_ups != Some(false),
            notifications: bot.interruptions.unwrap_or_else(default_bot_interruptions),
            model,
            computer: self.deps.computers().map(|computers| computers.read(bot_id).unwrap_or_default()),
            schedules: self.deps.schedules().map(|schedules| schedules.granted(bot_id).unwrap_or(false)),
        };
        Ok((values, revision))
    }

    /// Models from providers already connected on this device.
    pub fn models(&self, bot_id: &str) -> Result<Vec<BotSettingsModelOption>, String> {
        let catalog = self.deps.capability_catalog(bot_id)?;
        Ok(catalog
            .providers
            .iter()
            .filter(|provider| provider.available)
            .flat_map(|provider| {
                provider.models.iter().filter(|model| model.available).map(|model| BotSettingsModelOption {
                    provider_id: provider.id.clone(),
                    model_id: model.id.clone(),
                    label: format!("{} ({})", model.label, provider.label),
                })
            })
            .collect())
    }

    /// Writes the model, and for a custom-access Bot the Schedules grant: full access already has
    /// every capability.
    fn write_access(
        &self,
        bot_id: &str,
        model: Option<&BotSettingsModelRef>,
        schedules: bool,
        view: &BotAccessView,
    ) -> Result<(), BotSettingsChangeError> {
        let full = view.access_mode == "full";
        if model.is_none() && (full || !schedules) {
            return Ok(());
        }
        let catalog = self.deps.capability_catalog(bot_id)?;
        let catalog_revision = catalog.revision;
        let access = if let (true, Some(model)) = (full, model) {
            BotAccessUpdate::Full {
                catalog_revision,
                provider_id: Some(model.provider_id.clone()),
                model_id: Some(model.model_id.clone()),
                web_search_enabled: Some(self.deps.bot_web_search_enabled(bot_id)?),
                vision_model: None,
            }
        } else {
            let Some(mut custom) = view.custom.clone() else {
                return Err("This Bot's access could not be read.".to_owned().into());
            };
            if schedules {
                let option =
                    catalog.other_capabilities.iter().find(|option| option.label == BOT_SCHEDULES_CAPABILITY_LABEL);
                let id = &option.ok_or("Schedules capability is not available for this Bot.".to_owned())?.id;
                if !custom.other_capability_ids.contains(id) {
                    custom.other_capability_ids.push(id.clone());
                } else if model.is_none() {
                    return Ok(());
                }
            }
            if let Some(model) = model {
                custom.provider_id = model.provider_id.clone();
                custom.model_id = model.model_id.clone();
            }
            BotAccessUpdate::Custom { catalog_revision, custom, vision_model: None }
        };
        self.deps.update_bot_access_refusing_drifted_grants(bot_id, &view.revision, access)
    }

    /// The access half: routines are turned on for all first, since the grant is only offered then, and
    /// off again when the rest is refused.
    fn write_access_and_schedules(
        &self,
        bot_id: &str,
        model: Option<&BotSettingsModelRef>,
        schedules: bool,
        view: &BotAccessView,
    ) -> Result<(), BotSettingsChangeError> {
        let for_all = self.deps.schedules().filter(|_| schedules);
        let turned_on = for_all.map_or(Ok(false), |for_all| for_all.turn_on_for_all())?;
        let written = self.write_access(bot_id, model, schedules, view);
        if let (Err(_), true, Some(for_all)) = (&written, turned_on, for_all) {
            // The refusal is what the person needs to read, whether or not this worked.
            drop(for_all.turn_off_for_all());
        }
        written
    }

    /// Writes a patch while the Bot is still at `expected_revision`. A change is all or nothing. The
    /// computer goes first: making one is what fails most, and the Bot can be put back on the one it had.
    /// The identity half is next because it can be put back exactly when the model half is refused.
    pub fn write(
        &self,
        bot_id: &str,
        patch: &BotSettingsPatch,
        expected_revision: &str,
    ) -> Result<(), BotSettingsChangeError> {
        if patch.model == Some(None) {
            return Err("update_bot can't take a Bot's model away.".to_owned().into());
        }
        if patch.schedules == Some(false) {
            return Err("update_bot can't turn Schedules off from chat.".to_owned().into());
        }
        let model = patch.model.as_ref().and_then(Option::as_ref);
        let schedules = patch.schedules == Some(true);
        let identity = BotSettingsPatch { model: None, computer: None, schedules: None, ..patch.clone() }
            != BotSettingsPatch::default();
        let (expected_bot, expected_access) = split_revision(expected_revision);
        // Both revisions are checked before anything is written: an edit to either since wins, whole.
        let bot = self.bot_of(bot_id)?;
        if bot.revision != expected_bot {
            return Err(BotSettingsChangeError::Conflict);
        }
        let access = if model.is_some() || schedules {
            let view = self.deps.get_bot_access(bot_id)?;
            if view.revision != expected_access {
                return Err(BotSettingsChangeError::Conflict);
            }
            Some(view)
        } else {
            None
        };
        let moved = match &patch.computer {
            Some(Some(target)) => {
                let computers =
                    self.deps.computers().ok_or("Bot computers aren't available on this device.".to_owned())?;
                Some(MovedBot::put_on(computers, bot_id, target)?)
            }
            _ => None,
        };
        let mut wrote = false;
        let result = self.write_identity_and_access(bot_id, patch, &bot, identity, access.as_ref(), &mut wrote);
        if let (Err(_), Some(moved)) = (&result, moved) {
            wrote |= !moved.put_back();
        }
        // All of it is written by now: a wake-up that can't be cancelled is reported, not undone.
        let result = match result {
            Ok(()) if patch.daily_check_ins == Some(false) => self.deps.cancel_wake_ups(bot_id).map_err(Into::into),
            result => result,
        };
        // Whatever landed is shown, even when a later half was refused.
        if result.is_ok() || wrote {
            self.deps.broadcast_changed(bot_id);
        }
        result
    }

    fn write_identity_and_access(
        &self,
        bot_id: &str,
        patch: &BotSettingsPatch,
        bot: &BotDefinition,
        identity: bool,
        access: Option<&BotAccessView>,
        wrote: &mut bool,
    ) -> Result<(), BotSettingsChangeError> {
        let base = BotUpdateInput {
            id: bot_id.to_owned(),
            expected_revision: bot.revision.clone(),
            name: bot.name.clone(),
            description: bot.description.clone().filter(|text| !text.is_empty()),
            instructions: bot.instructions.clone(),
            avatar: bot.avatar,
            chat_activity: None,
            interruptions: None,
            self_wake_ups: None,
            accepts_bot_messages: None,
            messages_other_bots: None,
            thinking_level: None,
        };
        // The revision this write made, not a fresh read: a desktop edit landing after it moves the
        // revision, so the undo below is refused and that edit stands.
        let mut written = None;
        if identity {
            written = Some(self.deps.update_bot(BotUpdateInput {
                name: patch.name.clone().unwrap_or_else(|| base.name.clone()),
                description: match &patch.description {
                    Some(text) => Some(text.clone()).filter(|text| !text.is_empty()),
                    None => base.description.clone(),
                },
                instructions: patch.instructions.clone().unwrap_or_else(|| base.instructions.clone()),
                avatar: patch.look.map_or(base.avatar, |look| BotAvatarAppearance {
                    version: 1,
                    color: look.color,
                    shape: look.shape,
                }),
                interruptions: patch.notifications.clone(),
                self_wake_ups: patch.daily_check_ins,
                ..base.clone()
            })?);
            *wrote = true;
        }
        if let Some(view) = access {
            let model = patch.model.as_ref().and_then(Option::as_ref);
            let written_access = self.write_access_and_schedules(bot_id, model, patch.schedules == Some(true), view);
            if let Err(error) = written_access {
                if let Some(revision) = written {
                    let restored = self.deps.update_bot(BotUpdateInput {
                        expected_revision: revision,
                        interruptions: Some(bot.interruptions.clone().unwrap_or_else(default_bot_interruptions)),
                        self_wake_ups: Some(bot.self_wake_ups != Some(false)),
                        ..base
                    });
                    *wrote = restored.is_err();
                }
                return Err(error);
            }
            *wrote = true;
        }
        Ok(())
    }
}
