//! `FakeSettingsHost`: an in-memory [`SettingsHost`] for tests, goldens and the gallery. Saves
//! run through the real settings patch parser and merge into a stored object, so a test sees
//! the same validation the settings service applies; every write is recorded.

use aiden_core::Platform;
use aiden_json::{Object, Value};
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_keymap::{CommandCapability, CommandId};
use aiden_settings_core::section::SettingsLocation;
use aiden_settings_core::{AppSettings, SettingsCapabilities, SettingsSection, parse_settings_patch};
use aiden_theme::{AppearanceConfig, AppearanceMode};
use aiden_updater::{AppUpdateCheckOutcome, AppUpdateSnapshot, UpdateCapabilities};

use crate::Look;
use crate::host::{
    AppInfo, AppInfoState, GlobalShortcutState, SettingsHost, SettingsUi, ShortcutMutation, SidebarView,
    UsageDataStatus,
};
use crate::registry::PageRegistry;

/// A toast the fake recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeToast {
    Info(String),
    Success(String),
    Error(String),
}

/// An in-memory Settings host.
#[derive(Debug)]
pub struct FakeSettingsHost {
    pub ui: SettingsUi,
    pub dark: bool,
    pub platform: Platform,
    pub now: i64,
    pub capabilities: SettingsCapabilities,
    pub registry: Option<PageRegistry<Self>>,
    /// The stored settings object (`settings:get`); `None` while loading.
    pub stored: Option<Object>,
    pub settings: Option<AppSettings>,
    pub fail_settings_save: bool,
    /// Every accepted `settings:set` patch.
    pub settings_saves: Vec<Value>,
    pub appearance: Option<AppearanceConfig>,
    pub previews: Vec<AppearanceConfig>,
    pub appearance_saves: Vec<AppearanceConfig>,
    pub fail_appearance_save: Option<String>,
    pub system_dark: bool,
    pub theme_requests: Vec<AppearanceMode>,
    pub bots_detailed: bool,
    pub sidebar: SidebarView,
    pub usable: Option<bool>,
    pub capabilities_on: Vec<CommandCapability>,
    pub global_states: Vec<(CommandId, GlobalShortcutState)>,
    /// Overridden effective bindings (`None` means disabled).
    pub binding_overrides: std::collections::BTreeMap<CommandId, Option<String>>,
    /// When true, `start_shortcut_mutation` holds the save open until `finish_shortcut_mutation` is called.
    pub hold_shortcut_saves: bool,
    /// Recorded shortcut mutations.
    pub shortcut_mutations: Vec<ShortcutMutation>,
    pub info: AppInfoState,
    pub update: AppUpdateSnapshot,
    pub update_caps: Option<UpdateCapabilities>,
    pub check_result: Result<AppUpdateCheckOutcome, String>,
    pub checks: usize,
    pub opened: Vec<String>,
    pub reopened: usize,
    pub fail_reopen: Option<String>,
    pub usage: Option<UsageDataStatus>,
    pub fail_usage_save: bool,
    pub usage_calls: Vec<bool>,
    pub toasts: Vec<FakeToast>,
    pub navigations: Vec<SettingsLocation>,
    pub left: usize,
    pub sidebar_persists: Vec<(String, String)>,
    /// What `app_icon` answers.
    pub app_icon: Option<rune::Pixels>,
    /// Configured skills (`skills:list`), updated by `save_skill`/`remove_skill`.
    pub skills: Vec<crate::skills::ConfiguredSkillView>,
    /// Built-in and discovered skills (`skills:catalog`).
    pub discovered: Vec<crate::skills::DiscoveredSkillView>,
    /// `skills:save` rejects with this message.
    pub fail_skill_save: Option<String>,
}

impl FakeSettingsHost {
    /// A loaded host on macOS opened at `section`.
    pub fn new(section: SettingsSection) -> Self {
        let mut host = Self {
            ui: SettingsUi::new(section, 1280.0),
            dark: false,
            platform: Platform::MacOs,
            now: 1_000,
            capabilities: SettingsCapabilities::v0_1(),
            registry: None,
            stored: None,
            settings: None,
            fail_settings_save: false,
            settings_saves: Vec::new(),
            appearance: Some(AppearanceConfig::default()),
            previews: Vec::new(),
            appearance_saves: Vec::new(),
            fail_appearance_save: None,
            system_dark: false,
            theme_requests: Vec::new(),
            bots_detailed: false,
            sidebar: SidebarView::Projects,
            usable: Some(true),
            capabilities_on: Vec::new(),
            global_states: Vec::new(),
            binding_overrides: std::collections::BTreeMap::new(),
            hold_shortcut_saves: false,
            shortcut_mutations: Vec::new(),
            info: AppInfoState::Ready(AppInfo {
                name: "Aiden Agent".to_owned(),
                version: "0.67.0".to_owned(),
                environment: "production".to_owned(),
            }),
            update: aiden_updater::IDLE_APP_UPDATE_SNAPSHOT,
            update_caps: None,
            check_result: Ok(AppUpdateCheckOutcome::UpToDate),
            checks: 0,
            opened: Vec::new(),
            reopened: 0,
            fail_reopen: None,
            usage: Some(UsageDataStatus { enabled: true, env_disabled: false, has_key: true, notice_pending: false }),
            fail_usage_save: false,
            usage_calls: Vec::new(),
            toasts: Vec::new(),
            navigations: Vec::new(),
            left: 0,
            sidebar_persists: Vec::new(),
            app_icon: None,
            skills: Vec::new(),
            discovered: Vec::new(),
            fail_skill_save: None,
        };
        host.set_stored(Object::new());
        host
    }

    /// Replaces the stored settings object.
    pub fn set_stored(&mut self, stored: Object) {
        self.settings = Some(AppSettings::from_object(&stored));
        self.stored = Some(stored);
    }

    /// Stored settings from a JSON object literal (test sugar).
    pub fn with_settings(mut self, settings: &Value) -> Self {
        self.set_stored(settings.as_object().cloned().unwrap_or_default());
        self
    }

    /// The error toasts so far.
    pub fn errors(&self) -> Vec<&str> {
        self.toasts
            .iter()
            .filter_map(|t| match t {
                FakeToast::Error(m) => Some(m.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Applies a shortcut mutation to `binding_overrides`.
    pub fn apply_shortcut_mutation(&mut self, mutation: &ShortcutMutation) {
        apply_to_overrides(&mut self.binding_overrides, mutation);
    }

    /// The effective map after `mutation`, checked with the real keymap rules
    /// (`validateEffectiveBindings`: conflicts and reserved chords), as `shortcut:set` refuses.
    fn validate_shortcut_mutation(&self, mutation: &ShortcutMutation) -> Result<(), String> {
        let mut next = self.binding_overrides.clone();
        apply_to_overrides(&mut next, mutation);
        let mut bindings = aiden_keymap::overrides::effective_bindings(aiden_keymap::overrides::Undefined, None);
        for command in aiden_keymap::COMMANDS {
            bindings.set(command.id, effective_from_overrides(&next, command.id).as_deref());
        }
        aiden_keymap::overrides::validate_effective_bindings(&bindings).map_err(|error| error.message)
    }
}

type FakeOverrides = std::collections::BTreeMap<CommandId, Option<String>>;

/// The fake's `snapshot.effective[id]`: an override, else the default when enabled by default.
fn effective_from_overrides(overrides: &FakeOverrides, id: CommandId) -> Option<String> {
    if let Some(ov) = overrides.get(&id) {
        return ov.clone();
    }
    let cmd = aiden_keymap::command(id);
    if cmd.default_enabled == Some(false) { None } else { cmd.default_binding.map(str::to_owned) }
}

/// `applyKeybindingMutation` over the fake's override map.
fn apply_to_overrides(overrides: &mut FakeOverrides, mutation: &ShortcutMutation) {
    match mutation {
        ShortcutMutation::SetBinding { command_id, binding } => {
            overrides.insert(*command_id, binding.clone());
        }
        ShortcutMutation::SetDisabled { command_id, disabled } => {
            let next =
                if *disabled { None } else { aiden_keymap::command(*command_id).default_binding.map(str::to_owned) };
            overrides.insert(*command_id, next);
        }
        ShortcutMutation::Replace { command_id, binding } => {
            let owners: Vec<CommandId> = aiden_keymap::COMMANDS
                .iter()
                .map(|c| c.id)
                .filter(|id| {
                    *id != *command_id && effective_from_overrides(overrides, *id).as_deref() == Some(binding.as_str())
                })
                .collect();
            for owner in owners {
                overrides.insert(owner, None);
            }
            overrides.insert(*command_id, Some(binding.clone()));
        }
        ShortcutMutation::Reset { command_id } => {
            overrides.remove(command_id);
        }
    }
}

impl AppEnv for FakeSettingsHost {
    fn now_ms(&self) -> i64 {
        self.now
    }

    fn platform(&self) -> Platform {
        self.platform
    }

    fn reduced_motion(&self) -> bool {
        true
    }
}

impl AppFeedback for FakeSettingsHost {
    fn toast(&mut self, title: &str, _description: Option<&str>) {
        self.toasts.push(FakeToast::Info(title.to_owned()));
    }

    fn toast_success(&mut self, title: &str, _description: Option<&str>) {
        self.toasts.push(FakeToast::Success(title.to_owned()));
    }

    fn toast_error(&mut self, title: &str, _description: Option<&str>) {
        self.toasts.push(FakeToast::Error(title.to_owned()));
    }
}

impl AppOverlays for FakeSettingsHost {}

impl SettingsHost for FakeSettingsHost {
    fn settings_ui(&self) -> &SettingsUi {
        &self.ui
    }
    fn configured_skills(&self) -> Vec<crate::skills::ConfiguredSkillView> {
        self.skills.clone()
    }
    fn discovered_skills(&self) -> Vec<crate::skills::DiscoveredSkillView> {
        self.discovered.clone()
    }
    fn save_skill(&mut self, skill: &crate::skills::ConfiguredSkillView) -> Result<(), String> {
        if let Some(message) = &self.fail_skill_save {
            return Err(message.clone());
        }
        match self.skills.iter_mut().find(|s| s.id == skill.id) {
            Some(existing) => *existing = skill.clone(),
            None => self.skills.push(skill.clone()),
        }
        Ok(())
    }
    fn remove_skill(&mut self, id: &str) -> Result<(), String> {
        self.skills.retain(|s| s.id != id);
        Ok(())
    }

    fn settings_ui_mut(&mut self) -> &mut SettingsUi {
        &mut self.ui
    }

    fn settings_look(&self) -> Look {
        Look::fallback(self.dark)
    }

    fn settings_capabilities(&self) -> SettingsCapabilities {
        self.capabilities
    }

    fn viewport_width(&self) -> f32 {
        self.ui.split.state().viewport_width
    }

    fn leave_settings(&mut self, _tx: &mut rune::Tx) {
        self.left += 1;
    }

    fn settings_navigated(&mut self, location: SettingsLocation) {
        self.navigations.push(location);
    }

    fn app_icon(&self) -> Option<rune::Pixels> {
        self.app_icon.clone()
    }

    fn persist_sidebar(&mut self, key: &str, value: String) {
        self.sidebar_persists.push((key.to_owned(), value));
    }

    fn page_registry(&self) -> Option<&PageRegistry<Self>> {
        self.registry.as_ref()
    }

    fn app_settings(&self) -> Option<&AppSettings> {
        self.settings.as_ref()
    }

    fn save_settings(&mut self, patch: &Value) -> Result<(), String> {
        if self.fail_settings_save {
            return Err("disk full".to_owned());
        }
        let parsed = parse_settings_patch(Some(patch), self.platform).map_err(|e| e.to_string())?;
        let mut stored = self.stored.clone().unwrap_or_default();
        for (key, value) in parsed.settings.iter() {
            stored.insert(key.clone(), value.clone());
        }
        for key in parsed.removed {
            stored.remove(key);
        }
        self.settings_saves.push(patch.clone());
        self.set_stored(stored);
        Ok(())
    }

    fn appearance_config(&self) -> Option<&AppearanceConfig> {
        self.appearance.as_ref()
    }

    fn preview_appearance(&mut self, config: &AppearanceConfig) {
        // The preview is the live appearance every window reads.
        self.previews.push(config.clone());
        self.appearance = Some(config.clone());
    }

    fn save_appearance(&mut self, config: &AppearanceConfig) -> Result<(), String> {
        if let Some(message) = &self.fail_appearance_save {
            return Err(message.clone());
        }
        self.appearance_saves.push(config.clone());
        self.appearance = Some(config.clone());
        Ok(())
    }

    fn system_dark(&self) -> bool {
        self.system_dark
    }

    fn request_theme_source(&mut self, mode: AppearanceMode) {
        self.theme_requests.push(mode);
    }

    fn bots_detailed_activity(&self) -> bool {
        self.bots_detailed
    }

    fn sidebar_view(&self) -> SidebarView {
        self.sidebar
    }

    fn set_sidebar_view(&mut self, view: SidebarView) {
        self.sidebar = view;
    }

    fn usable_model(&self) -> Option<bool> {
        self.usable
    }

    fn effective_binding(&self, id: CommandId) -> Option<String> {
        effective_from_overrides(&self.binding_overrides, id)
    }

    fn binding_overridden(&self, id: CommandId) -> bool {
        self.binding_overrides.contains_key(&id)
    }

    fn global_shortcut_state(&self, id: CommandId) -> GlobalShortcutState {
        self.global_states.iter().find(|(c, _)| *c == id).map(|(_, s)| s.clone()).unwrap_or_default()
    }

    fn command_capability(&self, capability: CommandCapability) -> bool {
        self.capabilities_on.contains(&capability)
    }

    fn start_shortcut_mutation(&mut self, mutation: ShortcutMutation) -> Option<Result<(), String>> {
        self.shortcut_mutations.push(mutation.clone());
        if self.hold_shortcut_saves {
            return None;
        }
        if let Err(message) = self.validate_shortcut_mutation(&mutation) {
            return Some(Err(message));
        }
        self.apply_shortcut_mutation(&mutation);
        Some(Ok(()))
    }

    fn app_info(&self) -> AppInfoState {
        self.info.clone()
    }

    fn update_snapshot(&self) -> AppUpdateSnapshot {
        self.update.clone()
    }

    fn update_capabilities(&self) -> UpdateCapabilities {
        self.update_caps.unwrap_or_else(|| UpdateCapabilities::v0_1(self.platform))
    }

    fn check_for_updates(&mut self) -> Result<AppUpdateCheckOutcome, String> {
        self.checks += 1;
        self.check_result.clone()
    }

    fn open_external(&mut self, url: &str) -> Result<(), String> {
        self.opened.push(url.to_owned());
        Ok(())
    }

    fn reopen_onboarding(&mut self) -> Result<(), String> {
        if let Some(message) = &self.fail_reopen {
            return Err(message.clone());
        }
        self.reopened += 1;
        Ok(())
    }

    fn usage_data_status(&self) -> Option<UsageDataStatus> {
        self.usage
    }

    fn set_usage_data_enabled(&mut self, enabled: bool) -> Result<(), String> {
        self.usage_calls.push(enabled);
        if self.fail_usage_save {
            return Err("disk full".to_owned());
        }
        if let Some(status) = &mut self.usage {
            status.enabled = enabled;
            status.notice_pending = false;
        }
        Ok(())
    }
}
