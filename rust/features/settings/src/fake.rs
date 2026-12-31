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
    AppInfo, AppInfoState, DiagnosticsStatusView, GlobalShortcutState, MemoryWorkspaceSwitchView, SettingsHost,
    SettingsUi, ShortcutMutation, SidebarView, UsageDataStatus,
};
use crate::registry::PageRegistry;

/// A toast the fake recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeToast {
    Info(String),
    Success(String),
    Error(String),
}

/// Something asked of the Computer Use helper, and the answer it still keeps back.
pub type HeldComputerUseAnswer =
    (crate::computer_use::ComputerUseWork, Result<aiden_computer_use::platform::ComputerUseStatus, String>);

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
    /// Every attempted `settings:set` patch, including those rejected when `fail_settings_save` is true.
    pub settings_save_attempts: Vec<Value>,
    pub appearance: Option<AppearanceConfig>,
    pub previews: Vec<AppearanceConfig>,
    pub appearance_saves: Vec<AppearanceConfig>,
    pub fail_appearance_save: Option<String>,
    pub system_dark: bool,
    /// Optional dev/experimental text renderer selector override (None = hidden by default).
    pub experimental_text_renderer: Option<aiden_ui::platform::TextRendererPref>,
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
    /// How many times a reset was confirmed, and what the host answers.
    pub resets: usize,
    pub reset_answer: Result<bool, String>,
    /// The diagnostics status; `None` is a host without local diagnostics.
    pub diagnostics: Option<DiagnosticsStatusView>,
    /// The status is still being read.
    pub diagnostics_checking: bool,
    /// How many times crash capture was confirmed, and what the host answers.
    pub crash_capture_requests: usize,
    pub crash_capture_answer: Result<(), String>,
    pub fail_reopen: Option<String>,
    pub usage: Option<UsageDataStatus>,
    pub fail_usage_save: bool,
    pub usage_calls: Vec<bool>,
    pub toasts: Vec<FakeToast>,
    pub navigations: Vec<SettingsLocation>,
    pub left: usize,
    pub sidebar_persists: Vec<(String, String)>,
    /// `browser:link-preference`; `None` hides the v0.4 "Open chat links in" row (v0.1-v0.3 fixtures).
    pub browser_link_opening: Option<&'static str>,
    /// Why the link choice can't be saved.
    pub fail_link_save: Option<String>,
    pub reduced_motion: bool,
    /// What `app_icon` answers.
    pub app_icon: Option<rune::Pixels>,
    /// Configured skills (`skills:list`), updated by `save_skill`/`remove_skill`.
    pub skills: Vec<crate::skills::ConfiguredSkillView>,
    /// Built-in and discovered skills (`skills:catalog`).
    pub discovered: Vec<crate::skills::DiscoveredSkillView>,
    /// `skills:save` rejects with this message.
    pub fail_skill_save: Option<String>,
    /// `skills:remove` rejects with this message.
    pub fail_skill_remove: Option<String>,
    /// The next edit of an agent's notes rejects with this message.
    pub fail_memory_edit: Option<String>,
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
    /// The row the list gains once a rule is added.
    pub approval_rules_added_row: Option<aiden_approvals::rules_page::ApprovalRuleRow>,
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
    /// `dockBadge`: the app icon shows the Inbox count.
    pub dock_badge: bool,
    /// `remote:peersList`, its live statuses, and the Add device sheet's scan.
    pub peers: Result<Vec<aiden_peer::types::PeerHostView>, String>,
    pub peer_statuses: Vec<aiden_peer::types::PeerHostStatus>,
    pub peer_discovery: aiden_peer::types::PeerDiscoveryState,
    /// How often the paired computers were read again.
    pub peer_refreshes: usize,
    /// What changing a paired computer answers, and what was asked.
    pub peer_change: Result<(), String>,
    pub peer_changes: Vec<String>,
    /// Settings → Hooks overview (`None` while loading).
    pub hooks_overview: Option<aiden_hooks::HooksOverview>,
    /// Settings → Hooks run logs per hook id (`None` value means still loading).
    pub hooks_run_logs: std::collections::BTreeMap<String, Option<Vec<aiden_hooks::HookRunRecord>>>,
    /// Optional error returned by `hooks_set_paused`.
    pub hooks_pause_error: Option<String>,
    /// Optional error returned by `hooks_save`.
    pub hooks_save_error: Option<String>,
    /// Optional error returned by `hooks_set_enabled`.
    pub hooks_enabled_error: Option<String>,
    /// Optional error returned by `hooks_approve_digest`, the two proposal answers and `hooks_delete`.
    pub hooks_decision_error: Option<String>,
    /// Why `hooks_overview` has nothing.
    pub hooks_overview_error: Option<String>,
    /// Optional error returned by `hooks_run_log`.
    pub hooks_run_log_error: Option<String>,
    /// Optional result returned by `hooks_test`.
    pub hooks_test_result: Option<aiden_hooks::HookTestResult>,
    /// Optional error returned by `hooks_test`.
    pub hooks_test_error: Option<String>,
    /// Keeps `hooks_test` running; the test finishes the slot it finds in `hooks_test_held`.
    pub hooks_test_hold: bool,
    pub hooks_test_held: Vec<crate::hooks::HookTestSlot>,
    /// Recorded hooks calls (`"paused true"`, `"enabled id false"`, `"approve id digest"`, etc.).
    pub hooks_calls: Vec<String>,
    /// Recorded `SaveHookInput` payloads.
    pub hooks_saved: Vec<crate::hooks::SaveHookInput>,
    /// Latest Computer Use status (`None` while loading).
    pub computer_use_status: Option<Result<aiden_computer_use::platform::ComputerUseStatus, String>>,
    /// Recorded Computer Use calls (`"setEnabled true"`, `"refresh"`, `"requestPermissions"`, `"resetChatGrants"`, `"formFillRemove"`).
    pub computer_use_calls: Vec<String>,
    /// While set, the helper keeps its answers back ([`Self::computer_use_let_go`]).
    pub computer_use_held: Option<Vec<HeldComputerUseAnswer>>,
    /// Number of chats reported cleared by `computer_use_reset_chat_grants`.
    pub computer_use_reset_cleared: usize,
    /// Optional Form Fill model state string (`"not-downloaded"`, `"ready"`, etc.).
    pub form_fill_model_state: Option<String>,
    /// Dedicated `settings:setSubagentModels` payloads.
    pub subagent_models_saves: Vec<Option<Value>>,
    /// Why changes of the two subagent pages can't be saved.
    pub fail_subagent_save: Option<String>,
    /// Dedicated `settings:setSubagentWatchdog` payloads.
    pub subagent_watchdog_saves: Vec<Option<Value>>,
    /// Titles of Subagents success toasts that offered Undo (`subagent_undo_toast`).
    pub subagent_undo_toasts: Vec<String>,
    /// `subagents:agents:list` response.
    pub subagent_agents: crate::subagents::SubagentAgentsListView,
    /// Recorded `subagents:agents:approve` requests.
    pub subagent_agents_approvals: Vec<crate::subagents::ApproveCustomAgentRequest>,
    /// Recorded `subagents:agents:revoke` requests.
    pub subagent_agents_revocations: Vec<crate::subagents::RevokeCustomAgentRequest>,
    /// `subagents:memory:get` view.
    pub subagent_memory: crate::subagents::SubagentMemoryView,
    /// Recorded `subagents:memory:edit` calls `(agent_name, scope_key, action)`.
    pub subagent_memory_edits: Vec<(String, String, crate::subagents::SubagentMemoryEditAction)>,
    /// `subagents:refinements:get` view.
    pub subagent_refinement: crate::subagents::SubagentRefinementView,
    /// `subagents:refinements:suggest` result.
    pub subagent_refinement_proposal: Option<crate::subagents::SubagentRefinementProposal>,
    /// Recorded `subagents:refinements:apply` calls `(agent_name, scope_key, text, summary)`.
    pub subagent_refinement_applies: Vec<(String, String, String, String)>,
    /// Recorded `subagents:refinements:rollback` calls `(agent_name, scope_key, revision_id)`.
    pub subagent_refinement_rollbacks: Vec<(String, String, String)>,
    /// Recorded `subagents:refinements:clear` calls `(agent_name, scope_key)`.
    pub subagent_refinement_clears: Vec<(String, String)>,
    /// `subagents:watchdog:list` response.
    pub subagent_watchdog_guidance: crate::subagents::WatchdogGuidanceListView,
    /// Recorded `subagents:watchdog:approve` requests.
    pub subagent_watchdog_approvals: Vec<crate::subagents::ApproveWatchdogRequest>,
    /// Recorded `subagents:watchdog:revoke` requests.
    pub subagent_watchdog_revocations: Vec<crate::subagents::RevokeWatchdogRequest>,
    /// Bot computers capability & status for Settings → Bot computers tests.
    pub bot_computers_status: Option<Result<aiden_bot_computers::shared::BotComputersStatus, String>>,
    pub bot_computers_status_reads: std::cell::Cell<usize>,
    pub bot_computers_calls: Vec<String>,
    /// Every Image Generation call, in order, with its id.
    pub image_generation_requests: Vec<(u64, crate::image_generation::ImageGenerationRequest)>,
    pub bot_computers_settings_patches: Vec<aiden_bot_computers::shared::BotComputersSettingsPatch>,
    pub bot_computers_settings_error: Option<String>,
    /// Every change the Bot computers page asked for, in order.
    pub bot_computers_changes: Vec<crate::bot_computers::BotComputersChange>,
    pub bot_computers_bot_names: std::collections::BTreeMap<String, String>,
    /// `bots:bubbles:state` `floatOverAppsAvailable` flag.
    pub bot_bubbles_float_over_apps_available: bool,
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
            settings_save_attempts: Vec::new(),
            appearance: Some(AppearanceConfig::default()),
            previews: Vec::new(),
            appearance_saves: Vec::new(),
            fail_appearance_save: None,
            system_dark: false,
            experimental_text_renderer: None,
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
            resets: 0,
            reset_answer: Ok(true),
            diagnostics: None,
            diagnostics_checking: false,
            crash_capture_requests: 0,
            crash_capture_answer: Ok(()),
            fail_reopen: None,
            usage: Some(UsageDataStatus { enabled: true, env_disabled: false, has_key: true, notice_pending: false }),
            fail_usage_save: false,
            usage_calls: Vec::new(),
            toasts: Vec::new(),
            navigations: Vec::new(),
            left: 0,
            sidebar_persists: Vec::new(),
            browser_link_opening: None,
            fail_link_save: None,
            reduced_motion: true,
            app_icon: None,
            skills: Vec::new(),
            discovered: Vec::new(),
            fail_skill_save: None,
            fail_skill_remove: None,
            fail_memory_edit: None,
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
            approval_rules_added_row: None,
            approval_rules_add_error: None,
            limits_providers: Some(Vec::new()),
            limits_settings_error: false,
            limits_providers_error: false,
            hold_limits_saves: false,
            held_limits_saves: Vec::new(),
            compaction_budget_saves: Vec::new(),
            sidebar_inbox: false,
            dock_badge: true,
            peers: Ok(Vec::new()),
            peer_statuses: Vec::new(),
            peer_discovery: aiden_peer::types::PeerDiscoveryState::default(),
            peer_refreshes: 0,
            peer_change: Ok(()),
            peer_changes: Vec::new(),
            hooks_overview: None,
            hooks_run_logs: std::collections::BTreeMap::new(),
            hooks_pause_error: None,
            hooks_save_error: None,
            hooks_enabled_error: None,
            hooks_decision_error: None,
            hooks_overview_error: None,
            hooks_run_log_error: None,
            hooks_test_result: None,
            hooks_test_error: None,
            hooks_test_hold: false,
            hooks_test_held: Vec::new(),
            hooks_calls: Vec::new(),
            hooks_saved: Vec::new(),
            computer_use_status: None,
            computer_use_calls: Vec::new(),
            computer_use_held: None,
            computer_use_reset_cleared: 2,
            form_fill_model_state: None,
            subagent_models_saves: Vec::new(),
            fail_subagent_save: None,
            subagent_watchdog_saves: Vec::new(),
            subagent_undo_toasts: Vec::new(),
            subagent_agents: crate::subagents::SubagentAgentsListView::default(),
            subagent_agents_approvals: Vec::new(),
            subagent_agents_revocations: Vec::new(),
            subagent_memory: crate::subagents::SubagentMemoryView::default(),
            subagent_memory_edits: Vec::new(),
            subagent_refinement: crate::subagents::SubagentRefinementView::default(),
            subagent_refinement_proposal: None,
            subagent_refinement_applies: Vec::new(),
            subagent_refinement_rollbacks: Vec::new(),
            subagent_refinement_clears: Vec::new(),
            subagent_watchdog_guidance: crate::subagents::WatchdogGuidanceListView::default(),
            subagent_watchdog_approvals: Vec::new(),
            subagent_watchdog_revocations: Vec::new(),
            bot_computers_status: None,
            bot_computers_status_reads: std::cell::Cell::new(0),
            bot_computers_calls: Vec::new(),
            image_generation_requests: Vec::new(),
            bot_computers_settings_patches: Vec::new(),
            bot_computers_settings_error: None,
            bot_computers_changes: Vec::new(),
            bot_computers_bot_names: std::collections::BTreeMap::new(),
            bot_bubbles_float_over_apps_available: false,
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
                    *id != *command_id
                        && effective_from_overrides(overrides, *id).as_deref() == Some(binding.as_str())
                        && aiden_keymap::command_scopes_overlap(
                            aiden_keymap::command(*command_id),
                            aiden_keymap::command(*id),
                        )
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
        self.reduced_motion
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

impl FakeSettingsHost {
    fn change_peer(&mut self, change: String) -> Result<(), String> {
        self.peer_changes.push(change);
        self.peer_change.clone()
    }
}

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
        if let Some(message) = &self.fail_skill_remove {
            return Err(message.clone());
        }
        self.skills.retain(|s| s.id != id);
        Ok(())
    }

    fn settings_ui_mut(&mut self) -> &mut SettingsUi {
        &mut self.ui
    }

    fn settings_look(&self) -> Look {
        Look { m: aiden_ui::Motion::new(self.reduced_motion), ..Look::fallback(self.dark) }
    }

    fn experimental_text_renderer(&self) -> Option<aiden_ui::platform::TextRendererPref> {
        self.experimental_text_renderer
    }

    fn set_experimental_text_renderer(&mut self, pref: aiden_ui::platform::TextRendererPref) {
        self.experimental_text_renderer = Some(pref);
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
        self.settings_save_attempts.push(patch.clone());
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
    fn inbox_dock_badge(&self) -> bool {
        self.dock_badge
    }
    fn set_inbox_dock_badge(&mut self, enabled: bool) {
        self.dock_badge = enabled;
    }
    fn peer_hosts_list(&self) -> Result<Vec<aiden_peer::types::PeerHostView>, String> {
        self.peers.clone()
    }
    fn peer_hosts_statuses(&self) -> Vec<aiden_peer::types::PeerHostStatus> {
        self.peer_statuses.clone()
    }
    fn peer_hosts_discovery(&self) -> aiden_peer::types::PeerDiscoveryState {
        self.peer_discovery.clone()
    }
    fn peer_hosts_refresh(&mut self) {
        self.peer_refreshes += 1;
    }
    fn peer_host_set_enabled(&mut self, host_id: &str, enabled: bool) -> Result<(), String> {
        self.change_peer(format!("enabled {host_id} {enabled}"))
    }
    fn peer_host_reconnect(&mut self, host_id: &str) -> Result<(), String> {
        self.change_peer(format!("reconnect {host_id}"))
    }
    fn peer_host_rename(&mut self, host_id: &str, name: &str) -> Result<(), String> {
        self.change_peer(format!("rename {host_id} {name}"))
    }
    fn peer_host_remove(&mut self, host_id: &str) -> Result<(), String> {
        self.change_peer(format!("remove {host_id}"))
    }
    fn peer_host_remove_route(&mut self, host_id: &str, route_id: &str) -> Result<(), String> {
        self.change_peer(format!("remove route {host_id} {route_id}"))
    }
    fn peer_host_restore_routes(&mut self, host_id: &str) -> Result<(), String> {
        self.change_peer(format!("restore routes {host_id}"))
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

    fn reset_onboarding(&mut self, _tx: &mut rune::Tx) -> Result<bool, String> {
        self.resets += 1;
        self.reset_answer.clone()
    }

    fn diagnostics_supported(&self) -> bool {
        self.diagnostics.is_some() || self.diagnostics_checking
    }

    fn diagnostics_status(&self) -> Option<DiagnosticsStatusView> {
        self.diagnostics.clone()
    }

    fn diagnostics_load_failed(&self) -> bool {
        self.ui.about.diagnostics_load_failed
    }

    fn enable_crash_capture(&mut self) -> Result<(), String> {
        self.crash_capture_requests += 1;
        self.crash_capture_answer.clone()?;
        if let Some(status) = &mut self.diagnostics {
            status.crash_capture_active = true;
        }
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
        if let Some(row) = self.approval_rules_added_row.take() {
            self.approval_rules_rows.get_or_insert_default().push(row);
        }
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

    fn hooks_overview_error(&self) -> Option<String> {
        self.hooks_overview_error.clone()
    }

    fn hooks_run_log(&self, hook_id: &str) -> Option<Result<Vec<aiden_hooks::HookRunRecord>, String>> {
        if let Some(error) = &self.hooks_run_log_error {
            return Some(Err(error.clone()));
        }
        match self.hooks_run_logs.get(hook_id) {
            Some(entry) => entry.clone().map(Ok),
            None => Some(Ok(Vec::new())),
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
        if let Some(err) = &self.hooks_enabled_error {
            return Err(err.clone());
        }
        if let Some(ov) = &mut self.hooks_overview
            && let Some(h) = ov.hooks.iter_mut().find(|h| h.id == id)
        {
            h.status = if enabled { aiden_hooks::HookStatus::Active } else { aiden_hooks::HookStatus::Disabled };
        }
        Ok(())
    }

    fn hooks_approve_digest(&mut self, id: &str, digest: &str) -> Result<(), String> {
        self.hooks_calls.push(format!("approve {id} {digest}"));
        if let Some(err) = &self.hooks_decision_error {
            return Err(err.clone());
        }
        if let Some(ov) = &mut self.hooks_overview
            && let Some(h) = ov.hooks.iter_mut().find(|h| h.id == id)
        {
            h.status = aiden_hooks::HookStatus::Active;
        }
        Ok(())
    }

    fn hooks_approve_proposal(&mut self, id: &str) -> Result<(), String> {
        self.hooks_calls.push(format!("approve-proposal {id}"));
        if let Some(err) = &self.hooks_decision_error {
            return Err(err.clone());
        }
        if let Some(ov) = &mut self.hooks_overview {
            ov.proposals.retain(|p| p.id != id);
        }
        Ok(())
    }

    fn hooks_reject_proposal(&mut self, id: &str) -> Result<(), String> {
        self.hooks_calls.push(format!("reject-proposal {id}"));
        if let Some(err) = &self.hooks_decision_error {
            return Err(err.clone());
        }
        if let Some(ov) = &mut self.hooks_overview {
            ov.proposals.retain(|p| p.id != id);
        }
        Ok(())
    }

    fn hooks_save(&mut self, input: crate::hooks::SaveHookInput) -> Result<Option<String>, String> {
        self.hooks_calls.push(format!("save {}", input.event.as_str()));
        if let Some(err) = &self.hooks_save_error {
            return Err(err.clone());
        }
        let name = input.name.clone().unwrap_or_else(|| input.command.clone());
        self.hooks_saved.push(input);
        Ok(Some(name))
    }

    fn hooks_test(&mut self, id: &str, digest: &str, result: crate::hooks::HookTestSlot) {
        self.hooks_calls.push(format!("test {id} {digest}"));
        if self.hooks_test_hold {
            self.hooks_test_held.push(result);
            return;
        }
        if let Some(error) = &self.hooks_test_error {
            result.finish(Err(error.clone()));
            return;
        }
        result.finish(Ok(self.hooks_test_result.clone().unwrap_or(aiden_hooks::HookTestResult {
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
        })));
    }

    fn hooks_delete(&mut self, id: &str) -> Result<(), String> {
        self.hooks_calls.push(format!("delete {id}"));
        if let Some(err) = &self.hooks_decision_error {
            return Err(err.clone());
        }
        if let Some(ov) = &mut self.hooks_overview {
            ov.hooks.retain(|h| h.id != id);
        }
        Ok(())
    }

    fn computer_use_status(&self) -> Option<Result<aiden_computer_use::platform::ComputerUseStatus, String>> {
        self.computer_use_status.clone()
    }

    fn computer_use_start(&mut self, work: crate::computer_use::ComputerUseWork) -> Result<(), String> {
        use crate::computer_use::{ComputerUseWork, finish};
        let answer = match work {
            ComputerUseWork::SetEnabled(enabled) => self.computer_use_set_enabled(enabled),
            ComputerUseWork::Refresh(_) => self.computer_use_ask("refresh"),
            ComputerUseWork::RequestPermissions(_) => self.computer_use_ask("requestPermissions"),
        };
        match &mut self.computer_use_held {
            Some(held) => held.push((work, answer)),
            None => finish(self, work, answer),
        }
        Ok(())
    }

    fn computer_use_reset_chat_grants(&mut self) -> Result<usize, String> {
        self.computer_use_calls.push("resetChatGrants".to_owned());
        let patch = aiden_json::json!({ "computerUseAlwaysAllow": false });
        self.save_settings(&patch)?;
        Ok(self.computer_use_reset_cleared)
    }

    fn form_fill_model_state(&self) -> Option<String> {
        self.form_fill_model_state.clone()
    }

    fn form_fill_remove_model(&mut self) -> Result<(), String> {
        self.computer_use_calls.push("formFillRemove".to_owned());
        self.form_fill_model_state = Some("not-downloaded".to_owned());
        Ok(())
    }

    fn settings_raw(&self) -> Option<Value> {
        self.stored.clone().map(Value::Object)
    }

    fn subagent_undo_toast(&mut self, title: &str) {
        self.toasts.push(FakeToast::Success(title.to_owned()));
        self.subagent_undo_toasts.push(title.to_owned());
    }

    fn set_subagent_models(&mut self, payload: Option<Value>) -> Result<(), String> {
        if let Some(message) = &self.fail_subagent_save {
            return Err(message.clone());
        }
        self.subagent_models_saves.push(payload.clone());
        let mut stored = self.stored.clone().unwrap_or_default();
        match payload {
            Some(v) => {
                stored.insert("subagentModels".to_owned(), v);
            }
            None => {
                stored.remove("subagentModels");
            }
        }
        self.set_stored(stored);
        Ok(())
    }

    fn set_subagent_watchdog(&mut self, payload: Option<Value>) -> Result<(), String> {
        if let Some(message) = &self.fail_subagent_save {
            return Err(message.clone());
        }
        self.subagent_watchdog_saves.push(payload.clone());
        let mut stored = self.stored.clone().unwrap_or_default();
        match payload {
            Some(v) => {
                stored.insert("subagentWatchdog".to_owned(), v);
            }
            None => {
                stored.remove("subagentWatchdog");
            }
        }
        self.set_stored(stored);
        Ok(())
    }

    fn subagent_agents_list(&self) -> crate::subagents::SubagentAgentsListView {
        self.subagent_agents.clone()
    }

    fn subagent_agents_approve(&mut self, req: crate::subagents::ApproveCustomAgentRequest) -> Result<(), String> {
        for item in &mut self.subagent_agents.agents {
            if item.relative_path.as_deref() == Some(req.relative_path.as_str())
                && item.workspace_id == req.workspace_id
            {
                item.status = crate::subagents::AgentApprovalStatus::Approved;
            }
        }
        self.subagent_agents_approvals.push(req);
        Ok(())
    }

    fn subagent_agents_revoke(&mut self, req: crate::subagents::RevokeCustomAgentRequest) -> Result<(), String> {
        for item in &mut self.subagent_agents.agents {
            if item.relative_path.as_deref() == Some(req.relative_path.as_str())
                && item.workspace_id == req.workspace_id
            {
                item.status = crate::subagents::AgentApprovalStatus::WaitingForApproval;
            }
        }
        self.subagent_agents_revocations.push(req);
        Ok(())
    }

    fn subagent_memory_view(&self, _agent_name: &str, _scope_key: &str) -> crate::subagents::SubagentMemoryView {
        self.subagent_memory.clone()
    }

    fn subagent_memory_edit(
        &mut self,
        agent_name: &str,
        scope_key: &str,
        action: crate::subagents::SubagentMemoryEditAction,
    ) -> Result<(), String> {
        match &action {
            _ if self.fail_memory_edit.is_some() => return Err(self.fail_memory_edit.take().unwrap_or_default()),
            crate::subagents::SubagentMemoryEditAction::Add { content } => {
                let next_id = format!("{:016x}", self.subagent_memory.entries.len() + 2);
                self.subagent_memory
                    .entries
                    .push(crate::subagents::SubagentMemoryEntry { id: next_id, text: content.clone() });
            }
            crate::subagents::SubagentMemoryEditAction::Update { id, content } => {
                for entry in &mut self.subagent_memory.entries {
                    if &entry.id == id {
                        entry.text = content.clone();
                    }
                }
            }
            crate::subagents::SubagentMemoryEditAction::Delete { id } => {
                self.subagent_memory.entries.retain(|e| &e.id != id);
            }
            crate::subagents::SubagentMemoryEditAction::Clear => {
                self.subagent_memory.entries.clear();
            }
            crate::subagents::SubagentMemoryEditAction::Restore { texts } => {
                self.subagent_memory.entries = texts
                    .iter()
                    .enumerate()
                    .map(|(i, text)| crate::subagents::SubagentMemoryEntry {
                        id: format!("{:016x}", i + 1),
                        text: text.clone(),
                    })
                    .collect();
            }
        }
        let joined = self.subagent_memory.entries.iter().map(|e| e.text.as_str()).collect::<Vec<_>>().join("\n§\n");
        self.subagent_memory.used_bytes = joined.len();
        self.subagent_memory.used_lines = if joined.is_empty() { 0 } else { joined.lines().count() };
        self.subagent_memory_edits.push((agent_name.to_owned(), scope_key.to_owned(), action));
        Ok(())
    }

    fn subagent_refinement_view(
        &self,
        _agent_name: &str,
        _scope_key: &str,
    ) -> crate::subagents::SubagentRefinementView {
        self.subagent_refinement.clone()
    }

    fn subagent_refinement_suggest(
        &mut self,
        _agent_name: &str,
        _scope_key: &str,
    ) -> Option<Result<crate::subagents::SubagentRefinementProposal, String>> {
        Some(self.subagent_refinement_proposal.clone().ok_or_else(|| "No proposal available.".to_owned()))
    }

    fn subagent_refinement_apply(
        &mut self,
        agent_name: &str,
        scope_key: &str,
        text: &str,
        summary: &str,
    ) -> Result<(), String> {
        let rev_id = format!("rev-{:04}", self.subagent_refinement.revisions.len() + 1);
        self.subagent_refinement.active_text = Some(text.to_owned());
        self.subagent_refinement.active_revision_id = Some(rev_id.clone());
        self.subagent_refinement.revisions.insert(
            0,
            crate::subagents::SubagentRefinementRevision {
                revision_id: rev_id,
                created_at: 1_700_000_005_000,
                summary: summary.to_owned(),
                char_count: text.len(),
            },
        );
        self.subagent_refinement_applies.push((
            agent_name.to_owned(),
            scope_key.to_owned(),
            text.to_owned(),
            summary.to_owned(),
        ));
        Ok(())
    }

    fn subagent_refinement_rollback(
        &mut self,
        agent_name: &str,
        scope_key: &str,
        revision_id: &str,
    ) -> Result<(), String> {
        self.subagent_refinement.active_revision_id = Some(revision_id.to_owned());
        self.subagent_refinement_rollbacks.push((agent_name.to_owned(), scope_key.to_owned(), revision_id.to_owned()));
        Ok(())
    }

    fn subagent_refinement_clear(&mut self, agent_name: &str, scope_key: &str) -> Result<(), String> {
        self.subagent_refinement.readable = true;
        self.subagent_refinement.unreadable_reason = None;
        self.subagent_refinement.active_text = None;
        self.subagent_refinement.active_revision_id = None;
        self.subagent_refinement_clears.push((agent_name.to_owned(), scope_key.to_owned()));
        Ok(())
    }

    fn subagent_watchdog_guidance_list(&self) -> crate::subagents::WatchdogGuidanceListView {
        self.subagent_watchdog_guidance.clone()
    }

    fn subagent_watchdog_approve(&mut self, req: crate::subagents::ApproveWatchdogRequest) -> Result<(), String> {
        for item in &mut self.subagent_watchdog_guidance.items {
            if item.workspace_id == req.workspace_id
                && item.relative_path == req.relative_path
                && item.digest.as_deref() == Some(req.expected_digest.as_str())
            {
                item.status = crate::subagents::AgentApprovalStatus::Approved;
            }
        }
        self.subagent_watchdog_approvals.push(req);
        Ok(())
    }

    fn browser_link_opening(&self) -> Option<&'static str> {
        self.browser_link_opening
    }
    fn set_browser_link_opening(&mut self, value: &str) -> Result<(), String> {
        if let Some(message) = &self.fail_link_save {
            return Err(message.clone());
        }
        self.browser_link_opening = ["browser", "external", "ask"].into_iter().find(|known| *known == value);
        Ok(())
    }
    fn subagent_watchdog_revoke(&mut self, req: crate::subagents::RevokeWatchdogRequest) -> Result<(), String> {
        for item in &mut self.subagent_watchdog_guidance.items {
            if item.workspace_id == req.workspace_id && item.relative_path == req.relative_path {
                item.status = crate::subagents::AgentApprovalStatus::WaitingForApproval;
            }
        }
        self.subagent_watchdog_revocations.push(req);
        Ok(())
    }

    fn image_generation_request(&mut self, id: u64, request: crate::image_generation::ImageGenerationRequest) {
        self.image_generation_requests.push((id, request));
    }

    fn bot_computers_supported(&self) -> bool {
        self.capabilities.bot_computers
    }

    fn bot_computers_status(&self) -> Option<Result<aiden_bot_computers::shared::BotComputersStatus, String>> {
        self.bot_computers_status_reads.set(self.bot_computers_status_reads.get() + 1);
        self.bot_computers_status.clone()
    }

    fn bot_computers_set_up(&mut self) -> Result<(), String> {
        self.bot_computers_calls.push("set_up".to_owned());
        if let Some(Ok(st)) = &mut self.bot_computers_status {
            st.setup = aiden_bot_computers::shared::BotComputerSetupState::Downloading {
                received_bytes: 0,
                total_bytes: st.requirements.download_bytes,
            };
        }
        Ok(())
    }

    fn bot_computers_cancel_set_up(&mut self) -> Result<(), String> {
        self.bot_computers_calls.push("cancel_set_up".to_owned());
        if let Some(Ok(st)) = &mut self.bot_computers_status {
            st.setup = aiden_bot_computers::shared::BotComputerSetupState::NotSetUp;
        }
        Ok(())
    }

    fn bot_computers_update_base(&mut self) -> Result<(), String> {
        self.bot_computers_calls.push("update_base".to_owned());
        if let Some(Ok(st)) = &mut self.bot_computers_status {
            st.setup = aiden_bot_computers::shared::BotComputerSetupState::BuildingBase {
                step: aiden_bot_computers::shared::BotComputerBuildStep::Create,
            };
        }
        Ok(())
    }

    fn bot_computers_retry_status(&mut self) {
        self.bot_computers_calls.push("retry_status".to_owned());
    }

    fn bot_computers_update_settings(
        &mut self,
        patch: aiden_bot_computers::shared::BotComputersSettingsPatch,
    ) -> Result<(), String> {
        self.bot_computers_settings_patches.push(patch);
        if let Some(err) = &self.bot_computers_settings_error {
            return Err(err.clone());
        }
        if let Some(Ok(st)) = &mut self.bot_computers_status {
            if let Some(mr) = patch.max_running {
                st.settings.max_running = mr;
            }
            if let Some(idle) = patch.idle_stop_minutes {
                st.settings.idle_stop_minutes = idle;
            }
            if let Some(mode) = patch.default_computer_mode {
                st.settings.default_computer_mode = mode;
            }
        }
        Ok(())
    }

    fn bot_computers_change(&mut self, change: crate::bot_computers::BotComputersChange) {
        self.bot_computers_changes.push(change);
    }

    fn bot_computers_bot_names(&self) -> std::collections::BTreeMap<String, String> {
        self.bot_computers_bot_names.clone()
    }

    fn bot_bubbles_float_over_apps_available(&self) -> bool {
        self.bot_bubbles_float_over_apps_available
    }
}

impl FakeSettingsHost {
    fn computer_use_set_enabled(
        &mut self,
        enabled: bool,
    ) -> Result<aiden_computer_use::platform::ComputerUseStatus, String> {
        self.computer_use_calls.push(format!("setEnabled {enabled}"));
        let patch = aiden_json::json!({ "computerUseEnabled": enabled });
        self.save_settings(&patch)?;
        let next = aiden_computer_use::platform::ComputerUseStatus {
            enabled,
            beta: true,
            state: if enabled {
                aiden_computer_use::platform::ComputerUseState::Ready
            } else {
                aiden_computer_use::platform::ComputerUseState::Disabled
            },
            detail: if enabled { "Computer Use is ready.".to_owned() } else { "Computer Use is off.".to_owned() },
            ready: enabled,
            available: true,
            retryable: false,
            can_request_permissions: false,
            driver_version: None,
            permissions: aiden_computer_use::platform::ComputerUsePermissions {
                accessibility: Some(enabled),
                screen_recording: Some(enabled),
            },
        };
        self.computer_use_status = Some(Ok(next.clone()));
        Ok(next)
    }

    fn computer_use_ask(&mut self, call: &str) -> Result<aiden_computer_use::platform::ComputerUseStatus, String> {
        self.computer_use_calls.push(call.to_owned());
        self.computer_use_status.clone().unwrap_or_else(|| Err("Computer Use is unavailable.".to_owned()))
    }

    /// The helper answers what it was asked while [`Self::computer_use_held`] was set.
    pub fn computer_use_let_go(&mut self) {
        for (work, answer) in self.computer_use_held.take().unwrap_or_default() {
            crate::computer_use::finish(self, work, answer);
        }
    }
}
