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
use aiden_updater::{AppUpdateCheckOutcome, AppUpdateRestartResult, AppUpdateSnapshot, UpdateCapabilities};

use crate::Look;
use crate::host::{
    AppInfo, AppInfoState, GlobalShortcutState, MemoryWorkspaceSwitchView, SettingsHost, SettingsUi, ShortcutMutation,
    SidebarView, UsageDataStatus,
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
    /// Recorded `set_shortcut_recording(bool)` calls.
    pub shortcut_recording_calls: Vec<bool>,
    pub info: AppInfoState,
    pub update: AppUpdateSnapshot,
    pub update_caps: Option<UpdateCapabilities>,
    pub check_result: Result<AppUpdateCheckOutcome, String>,
    pub checks: usize,
    /// NOTE(S-final3): what `restart_to_update` answers (`None`: the trait default) and how often it ran.
    pub restart_result: Option<AppUpdateRestartResult>,
    pub restarts: usize,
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
    /// Workspaces with their memory switches (`MemorySettings`' Workspaces group).
    pub memory_switches: Vec<MemoryWorkspaceSwitchView>,
    /// Accepted `workspacesApi.update(id, { memoryEnabled })` calls.
    pub workspace_memory_updates: Vec<(String, bool)>,
    /// Approval model choices (`(providerId, providerLabel, model)`).
    pub approval_model_choices: Vec<(String, String, String)>,
    /// Approval rules rows (`None` while loading).
    pub approval_rules_rows: Option<Vec<aiden_approvals::rules_page::ApprovalRuleRow>>,
    /// Approval rules error banner.
    pub approval_rules_error: Option<String>,
    /// Whether `approval-rules.json` is unreadable.
    pub approval_rules_unreadable: bool,
    /// Pending approval rule row key.
    pub approval_rules_pending: Option<String>,
    /// Picker options for Add rule (`None` while loading).
    pub approval_rules_picker_options: Option<Vec<aiden_approvals::rules_page::ApprovalRulePickerOption>>,
    /// Whether Computer Use is supported on this host.
    pub approval_rules_computer_use: Option<bool>,
    /// Recorded approval rules calls (`"decide ..."`, `"handoff ..."`, `"remove ..."`, `"add ..."`, `"open ..."`, `"retry"`, `"refresh"`, `"set aside"`).
    pub approval_rules_calls: Vec<String>,
    /// Recorded `ApprovalRuleAddInput` values.
    pub approval_rules_added: Vec<aiden_approvals::approval_rules::ApprovalRuleAddInput>,
    /// Optional error returned by `approval_rules_add`.
    pub approval_rules_add_error: Option<String>,
    /// Providers for Context & Limits (`None` while loading).
    pub limits_providers: Option<Vec<crate::limits::LimitsProviderView>>,
    /// Whether `settings:get` failed for Context & Limits.
    pub limits_settings_error: bool,
    /// Whether `providers:list` failed for Context & Limits.
    pub limits_providers_error: bool,
    /// When true, `start_limits_save` holds each save in `held_limits_saves` until settled.
    pub hold_limits_saves: bool,
    /// Held Context & Limits saves `(patch, lane)`.
    pub held_limits_saves: Vec<(Value, crate::limits::LimitsSaveLane)>,
    /// Recorded `settings:setCompactionModelBudget(modelKey, budget)` calls.
    pub compaction_budget_saves: Vec<(String, Option<Object>)>,
    /// Whether Appearance → Sidebar offers Inbox (Beta) (the v0.2 desktop's `sidebar.caps.inbox`).
    pub sidebar_inbox: bool,
    /// Settings → Hooks overview (`None` while loading).
    pub hooks_overview: Option<aiden_hooks::HooksOverview>,
    /// Settings → Hooks run logs per hook id (`None` value means still loading).
    pub hooks_run_logs: std::collections::BTreeMap<String, Option<Vec<aiden_hooks::HookRunRecord>>>,
    /// Optional error returned by `hooks_set_paused`.
    pub hooks_pause_error: Option<String>,
    /// Optional error returned by `hooks_save`.
    pub hooks_save_error: Option<String>,
    /// Optional result returned by `hooks_test`.
    pub hooks_test_result: Option<aiden_hooks::HookTestResult>,
    /// Recorded hooks calls (`"paused true"`, `"enabled id false"`, `"approve id digest"`, etc.).
    pub hooks_calls: Vec<String>,
    /// Recorded `SaveHookInput` payloads.
    pub hooks_saved: Vec<crate::hooks::SaveHookInput>,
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
            shortcut_recording_calls: Vec::new(),
            info: AppInfoState::Ready(AppInfo {
                name: "Aiden Agent".to_owned(),
                version: "0.67.0".to_owned(),
                environment: "production".to_owned(),
            }),
            update: aiden_updater::IDLE_APP_UPDATE_SNAPSHOT,
            update_caps: None,
            check_result: Ok(AppUpdateCheckOutcome::UpToDate),
            checks: 0,
            restart_result: None,
            restarts: 0,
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
            memory_switches: Vec::new(),
            workspace_memory_updates: Vec::new(),
            approval_model_choices: Vec::new(),
            approval_rules_rows: Some(Vec::new()),
            approval_rules_error: None,
            approval_rules_unreadable: false,
            approval_rules_pending: None,
            approval_rules_picker_options: Some(Vec::new()),
            approval_rules_computer_use: None,
            approval_rules_calls: Vec::new(),
            approval_rules_added: Vec::new(),
            approval_rules_add_error: None,
            limits_providers: Some(Vec::new()),
            limits_settings_error: false,
            limits_providers_error: false,
            hold_limits_saves: false,
            held_limits_saves: Vec::new(),
            compaction_budget_saves: Vec::new(),
            sidebar_inbox: false,
            hooks_overview: None,
            hooks_run_logs: std::collections::BTreeMap::new(),
            hooks_pause_error: None,
            hooks_save_error: None,
            hooks_test_result: None,
            hooks_calls: Vec::new(),
            hooks_saved: Vec::new(),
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

    fn memory_workspace_switches(&self) -> Vec<MemoryWorkspaceSwitchView> {
        self.memory_switches.clone()
    }

    fn set_workspace_memory_enabled(&mut self, workspace_id: &str, enabled: bool) -> Result<(), String> {
        self.workspace_memory_updates.push((workspace_id.to_owned(), enabled));
        for workspace in &mut self.memory_switches {
            if workspace.id == workspace_id {
                workspace.memory_enabled = enabled;
            }
        }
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

    fn sidebar_inbox_enabled(&self) -> bool {
        self.sidebar_inbox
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

    fn restart_to_update(&mut self) -> Result<AppUpdateRestartResult, String> {
        self.restarts += 1;
        Ok(self
            .restart_result
            .unwrap_or(AppUpdateRestartResult::Refused(aiden_updater::AppUpdateRestartRefusal::Unavailable)))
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

    fn set_shortcut_recording(&mut self, recording: bool) {
        self.shortcut_recording_calls.push(recording);
    }

    fn approval_model_choices(&self) -> Vec<(String, String, String)> {
        self.approval_model_choices.clone()
    }

    fn approval_rules_rows(&self) -> Option<&[aiden_approvals::rules_page::ApprovalRuleRow]> {
        self.approval_rules_rows.as_deref()
    }

    fn approval_rules_error(&self) -> Option<&str> {
        self.approval_rules_error.as_deref()
    }

    fn approval_rules_unreadable(&self) -> bool {
        self.approval_rules_unreadable
    }

    fn approval_rules_pending(&self) -> Option<&str> {
        self.approval_rules_pending.as_deref()
    }

    fn approval_rules_picker_options(&self) -> Option<&[aiden_approvals::rules_page::ApprovalRulePickerOption]> {
        self.approval_rules_picker_options.as_deref()
    }

    fn approval_rules_computer_use(&self) -> bool {
        self.approval_rules_computer_use.unwrap_or(self.platform == Platform::MacOs)
    }

    fn approval_rules_open_add(&mut self, decision: aiden_approvals::approval_rules::ApprovalRuleDecision) {
        self.approval_rules_calls.push(format!("add {}", decision.as_str()));
    }

    fn approval_rules_decide(
        &mut self,
        row: &aiden_approvals::rules_page::ApprovalRuleRow,
        decision: aiden_approvals::approval_rules::ApprovalRuleDecision,
    ) {
        self.approval_rules_calls.push(format!("decide {} {}", row.title, decision.as_str()));
    }

    fn approval_rules_hand_off(&mut self, row: &aiden_approvals::rules_page::ApprovalRuleRow, on: bool) {
        self.approval_rules_calls.push(format!("handoff {} {on}", row.title));
    }

    fn approval_rules_remove(&mut self, row: &aiden_approvals::rules_page::ApprovalRuleRow) {
        self.approval_rules_calls.push(format!("remove {}", row.title));
    }

    fn approval_rules_add(
        &mut self,
        input: aiden_approvals::approval_rules::ApprovalRuleAddInput,
    ) -> Result<(), String> {
        if let Some(err) = &self.approval_rules_add_error {
            return Err(err.clone());
        }
        self.approval_rules_added.push(input);
        Ok(())
    }

    fn approval_rules_retry(&mut self) {
        self.approval_rules_calls.push("retry".to_owned());
    }

    fn approval_rules_refresh(&mut self) {
        self.approval_rules_calls.push("refresh".to_owned());
    }

    fn approval_rules_set_aside(&mut self) {
        self.approval_rules_calls.push("set aside".to_owned());
    }

    fn approval_rules_open_section(&mut self, section: SettingsSection, tx: &mut rune::Tx) {
        self.approval_rules_calls.push(format!("open {}", section.id()));
        crate::shell::open_section(self, section, tx);
    }

    fn limits_providers(&self) -> Option<Vec<crate::limits::LimitsProviderView>> {
        self.limits_providers.clone()
    }

    fn limits_settings_error(&self) -> bool {
        self.limits_settings_error
    }

    fn limits_providers_error(&self) -> bool {
        self.limits_providers_error
    }

    fn start_limits_save(&mut self, patch: &Value, lane: crate::limits::LimitsSaveLane) -> Option<Result<(), String>> {
        if self.hold_limits_saves {
            self.held_limits_saves.push((patch.clone(), lane));
            return None;
        }
        Some(self.save_settings(patch))
    }

    fn set_compaction_model_budget(&mut self, model_key: &str, budget: Option<&Object>) -> Result<(), String> {
        self.compaction_budget_saves.push((model_key.to_owned(), budget.cloned()));
        let mut stored = self.stored.clone().unwrap_or_default();
        let mut overrides =
            stored.get("compactionModelOverrides").and_then(Value::as_object).cloned().unwrap_or_default();
        if let Some(b) = budget {
            overrides.insert(model_key.to_owned(), Value::Object(b.clone()));
        } else {
            overrides.remove(model_key);
        }
        if overrides.is_empty() {
            stored.remove("compactionModelOverrides");
        } else {
            stored.insert("compactionModelOverrides", Value::Object(overrides));
        }
        self.set_stored(stored);
        Ok(())
    }

    fn hooks_overview(&self) -> Option<aiden_hooks::HooksOverview> {
        self.hooks_overview.clone()
    }

    fn hooks_run_log(&self, hook_id: &str) -> Option<Vec<aiden_hooks::HookRunRecord>> {
        match self.hooks_run_logs.get(hook_id) {
            Some(entry) => entry.clone(),
            None => Some(Vec::new()),
        }
    }

    fn hooks_set_paused(&mut self, paused: bool) -> Result<(), String> {
        self.hooks_calls.push(format!("paused {paused}"));
        if let Some(err) = &self.hooks_pause_error {
            return Err(err.clone());
        }
        if let Some(ov) = &mut self.hooks_overview {
            ov.paused = paused;
        }
        Ok(())
    }

    fn hooks_set_enabled(&mut self, id: &str, enabled: bool) -> Result<(), String> {
        self.hooks_calls.push(format!("enabled {id} {enabled}"));
        if let Some(ov) = &mut self.hooks_overview
            && let Some(h) = ov.hooks.iter_mut().find(|h| h.id == id)
        {
            h.status = if enabled { aiden_hooks::HookStatus::Active } else { aiden_hooks::HookStatus::Disabled };
        }
        Ok(())
    }

    fn hooks_approve_digest(&mut self, id: &str, digest: &str) -> Result<(), String> {
        self.hooks_calls.push(format!("approve {id} {digest}"));
        if let Some(ov) = &mut self.hooks_overview
            && let Some(h) = ov.hooks.iter_mut().find(|h| h.id == id)
        {
            h.status = aiden_hooks::HookStatus::Active;
        }
        Ok(())
    }

    fn hooks_approve_proposal(&mut self, id: &str) -> Result<(), String> {
        self.hooks_calls.push(format!("approve-proposal {id}"));
        if let Some(ov) = &mut self.hooks_overview {
            ov.proposals.retain(|p| p.id != id);
        }
        Ok(())
    }

    fn hooks_reject_proposal(&mut self, id: &str) -> Result<(), String> {
        self.hooks_calls.push(format!("reject-proposal {id}"));
        if let Some(ov) = &mut self.hooks_overview {
            ov.proposals.retain(|p| p.id != id);
        }
        Ok(())
    }

    fn hooks_save(&mut self, input: crate::hooks::SaveHookInput) -> Result<(), String> {
        self.hooks_calls.push(format!("save {}", input.event.as_str()));
        if let Some(err) = &self.hooks_save_error {
            return Err(err.clone());
        }
        self.hooks_saved.push(input);
        Ok(())
    }

    fn hooks_test(&mut self, id: &str, digest: &str) -> Result<aiden_hooks::HookTestResult, String> {
        self.hooks_calls.push(format!("test {id} {digest}"));
        Ok(self.hooks_test_result.clone().unwrap_or(aiden_hooks::HookTestResult {
            hook_id: Some(id.to_owned()),
            matched: true,
            payload: aiden_hooks::types::HookPayload::new(aiden_hooks::HookEvent::PreToolUse, "settings-test", "/"),
            exit_code: Some(0),
            timed_out: false,
            duration_ms: 12,
            stdout: "ok\n".to_owned(),
            stderr: String::new(),
            result: aiden_hooks::HookHandlerResult::default(),
            outcome: aiden_hooks::types::HookOutcome::default(),
        }))
    }

    fn hooks_delete(&mut self, id: &str) -> Result<(), String> {
        self.hooks_calls.push(format!("delete {id}"));
        if let Some(ov) = &mut self.hooks_overview {
            ov.hooks.retain(|h| h.id != id);
        }
        Ok(())
    }
}
