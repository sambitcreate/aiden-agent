//! Desktop host wiring for G-sched:
//! - Settings → Storage (`aiden-storage-usage` + `aiden-feature-scheduled::storage_page`)
//! - Settings → Scheduled tasks (`aiden-schedule` + `aiden-feature-scheduled::settings_page`)
//! - Settings → Connections → Apps using Aiden (`aiden-mcp-server` + `aiden-feature-scheduled::mcp_apps_page`)
//! - Scheduled tasks view & editor (`aiden-schedule` + `aiden-feature-scheduled::task_view`)

use std::sync::Arc;

use aiden_core::Platform;
use aiden_feature_scheduled::editor::CodemodeTarget;
use aiden_feature_scheduled::host::{ScheduledBotRoutineItem, ScheduledSaveError, ScheduledSettingChange};
use aiden_feature_scheduled::{
    KeepAwakeStatusView, ScheduledFilterTab, ScheduledLook, ScheduledSettingsHost, ScheduledSettingsPageState,
    ScheduledViewHost, ScheduledViewState,
};
use aiden_json::Value;
use aiden_schedule::ScheduleStore;
use aiden_schedule::application::AppTestCodemodeInput;
use aiden_schedule::trigger::{ScheduledTaskTrigger, ScheduledTaskWatchSource};
use aiden_schedule::types::{ScheduledTaskMode, ScheduledTaskPermission, ScheduledTaskQuietHours};
use aiden_settings_core::SettingsSection;
use aiden_shell_core::route::Route;
use rune::El;

use crate::app::{App, AppPaths};

/// All G-sched desktop state owned by `App`.
pub(crate) struct DesktopScheduledState {
    pub(crate) schedule_store: Arc<ScheduleStore>,
    pub(crate) settings_state: ScheduledSettingsPageState,
    pub(crate) view_state: ScheduledViewState,
    /// NOTE R-sched-B: Settings → Connections → Apps using Aiden (hosts/apps_mcp.rs).
    pub(crate) mcp: super::apps_mcp::DesktopMcpApps,
    pub(crate) runtime_handle: Option<tokio::runtime::Handle>,
    /// NOTE R-sched-A1: the running scheduler (timer, runs, notifications).
    pub(crate) runtime: crate::schedule_runtime::ScheduleRuntime,
    /// NOTE H2K-bots-routine-events: real Bot routine events, watches, notes, recovery and
    /// wake-ups host started with the desktop scheduler (`bots::routine_events`).
    pub(crate) bot_routines: Option<Arc<crate::bots::routine_events::DesktopBotEventRoutinesHost>>,
}

impl Drop for DesktopScheduledState {
    fn drop(&mut self) {
        if let Some(host) = self.bot_routines.take() {
            host.shutdown();
        }
    }
}

impl DesktopScheduledState {
    /// `schedule_store` is the app's one store: it keeps the file in memory, so a second one opened
    /// over the same file would overwrite the other's changes.
    pub(crate) fn new(paths: &AppPaths, platform: Platform, schedule_store: Arc<ScheduleStore>) -> Self {
        let supported = matches!(platform, Platform::MacOs | Platform::Linux);

        // NOTE R-sched-C: no startup scan; Settings → Storage measures off the UI thread when it
        // opens (hosts/storage.rs, `App::storage`).

        let mut settings_state = ScheduledSettingsPageState::default();
        settings_state.keep_awake = KeepAwakeStatusView {
            supported,
            enabled: settings_state.settings.keep_awake_while_working,
            ..KeepAwakeStatusView::default()
        };

        Self {
            schedule_store,
            settings_state,
            view_state: ScheduledViewState::default(),
            mcp: super::apps_mcp::DesktopMcpApps::new(&paths.user_data, platform),
            runtime_handle: None,
            runtime: crate::schedule_runtime::ScheduleRuntime::default(),
            bot_routines: None,
        }
    }

    pub(crate) fn attach_runtime(&mut self, handle: tokio::runtime::Handle) {
        self.runtime_handle = Some(handle);
    }

    pub(crate) fn run_async<F, T>(&self, fut: F) -> T
    where
        F: std::future::Future<Output = T>,
    {
        if let Some(handle) = &self.runtime_handle {
            tokio::task::block_in_place(|| handle.block_on(fut))
        } else {
            match tokio::runtime::Runtime::new() {
                Ok(rt) => rt.block_on(fut),
                Err(_) => panic!("tokio runtime unavailable"),
            }
        }
    }
}

pub(crate) fn to_scheduled_look(look: &aiden_feature_settings::Look) -> ScheduledLook {
    ScheduledLook::new(look.p, look.t)
}

/// NOTE R-sched-A2: the Scheduled view's route (`/scheduled`).
pub(crate) const SCHEDULED_PATH: &str = "/scheduled";

/// Re-reads the selected link task's link state and recent calls (`schedule:updated`).
pub(crate) fn refresh_selected_link_state(app: &mut App) {
    let Some(task_id) = app.scheduled.view_state.selected_task_id.clone() else { return };
    let is_webhook = app
        .scheduled
        .view_state
        .tasks
        .iter()
        .any(|task| task.id == task_id && matches!(task.trigger, Some(ScheduledTaskTrigger::Webhook { .. })));
    if !is_webhook {
        return;
    }
    if let Ok(state) = crate::scheduled::task_trigger_link_state(app, &task_id) {
        app.scheduled.view_state.link_state = Some(state);
    }
}

/// Leaving the Scheduled view ends the one showing of a new link and its signing secret, and the
/// busy mark of a run that goes on (its end still says so in a toast).
pub(crate) fn leave_scheduled_view(app: &mut App) {
    let st = &mut app.scheduled.view_state;
    st.link_revealed = None;
    st.link_error = None;
    st.busy_task_id = None;
}

/// NOTE R-sched-A2: open the Scheduled view (sidebar, Go → Scheduled, `scheduled.open`, Settings).
pub(crate) fn open_scheduled_view(app: &mut App) {
    sync_scheduled_view_inputs(app);
    app.go_to(Route::parse(SCHEDULED_PATH));
}

/// NOTE R-sched-A2: the Scheduled view's look at the window size.
pub(crate) fn scheduled_view_look(app: &App, p: aiden_ui::Pal, t: aiden_ui::Type) -> ScheduledLook {
    // The app's own Reduce Motion setting counts, not only the system's.
    let (_, _, motion) = crate::hosts::kit(app);
    let (left, right) = page_header_pads(app);
    ScheduledLook::new(p, t).with_motion(motion).with_viewport(app.viewport()).with_header_pads(left, right)
}

/// Where a page's own header starts and ends as the window's top bar (`ScrollArea title`): after
/// the collapsed sidebar's buttons and before the window's.
/// Where a page's title and its actions stand in the header band, beside the window's own buttons.
pub(crate) fn page_header_pads(app: &App) -> (f32, f32) {
    use aiden_shell::host::ShellUiAccess as _;
    let ui = app.ui();
    let right = aiden_shell::look::window_controls_inset(ui.window_chrome, ui.window_full_screen);
    (ui.collapsed_header_inset().unwrap_or(16.0) + 12.0, 16.0 + right)
}

/// Settings → Storage page view registered in `hosts/settings.rs`.
pub(crate) fn storage_settings_page(app: &App, _section: SettingsSection, look: &aiden_feature_settings::Look) -> El {
    aiden_feature_scheduled::storage_page::page_without_overlays(app, &to_scheduled_look(look))
}

/// Settings → Scheduled tasks page view registered in `hosts/settings.rs`.
pub(crate) fn scheduled_tasks_settings_page(
    app: &App,
    _section: SettingsSection,
    look: &aiden_feature_settings::Look,
) -> El {
    aiden_feature_scheduled::settings_page::page(app, &to_scheduled_look(look))
}

/// Settings → Connections → Apps using Aiden page view registered in `hosts/settings.rs`.
pub(crate) fn connections_other_apps_page(
    app: &App,
    _section: SettingsSection,
    look: &aiden_feature_settings::Look,
) -> El {
    // NOTE R-sched-B: the page's dialogs centre in the real window (a default 1280×860 viewport
    // put the Add dialog's buttons under its scrim in smaller windows).
    aiden_feature_scheduled::mcp_apps_page::page(app, &scheduled_view_look(app, look.p, look.t))
}

impl ScheduledSettingsHost for App {
    fn scheduled_settings_state(&self) -> &ScheduledSettingsPageState {
        &self.scheduled.settings_state
    }

    fn scheduled_settings_state_mut(&mut self) -> &mut ScheduledSettingsPageState {
        &mut self.scheduled.settings_state
    }

    /// NOTE R-sched-A2: Current tasks → Delete, through the scheduler like the Scheduled view.
    fn scheduled_settings_delete_task(&mut self, task_id: String) {
        ScheduledViewHost::scheduled_delete_task(self, task_id);
    }

    /// The kill switch (`scheduledTasksEnabled`): saved, then the scheduler stops or re-arms.
    fn scheduled_settings_set_enabled(&mut self, enabled: bool) {
        let patch = [("scheduledTasksEnabled", Some(Value::Bool(enabled)))];
        if save_scheduled_settings(self, ScheduledSettingChange::Enabled(enabled), patch) {
            self.scheduled.settings_state.settings.enabled = enabled;
            crate::schedule_runtime::set_globally_enabled(self, enabled);
        }
    }

    fn scheduled_settings_set_mode(&mut self, mode: ScheduledTaskMode) {
        let patch = [("scheduledDefaultMode", Some(Value::from(mode.as_str())))];
        if save_scheduled_settings(self, ScheduledSettingChange::Mode(mode), patch) {
            self.scheduled.settings_state.settings.default_mode = mode;
        }
    }

    /// Read-only takes connector access away in the same save.
    fn scheduled_settings_set_permission(&mut self, permission: ScheduledTaskPermission) {
        let mut patch = vec![("scheduledDefaultPermission", Some(Value::from(permission.as_str())))];
        let read_only = permission == ScheduledTaskPermission::ReadOnly;
        if read_only {
            patch.push(("scheduledDefaultMcpEnabled", Some(Value::Bool(false))));
        }
        if save_scheduled_settings(self, ScheduledSettingChange::Permission(permission), patch) {
            let settings = &mut self.scheduled.settings_state.settings;
            settings.default_permission = permission;
            settings.default_mcp_enabled &= !read_only;
        }
    }

    /// Connector access needs Full, saved together with it.
    fn scheduled_settings_set_default_mcp(&mut self, enabled: bool) {
        let mut patch = vec![("scheduledDefaultMcpEnabled", Some(Value::Bool(enabled)))];
        if enabled {
            patch.push(("scheduledDefaultPermission", Some(Value::from("full"))));
        }
        if save_scheduled_settings(self, ScheduledSettingChange::DefaultMcp(enabled), patch) {
            let settings = &mut self.scheduled.settings_state.settings;
            settings.default_mcp_enabled = enabled;
            if enabled {
                settings.default_permission = ScheduledTaskPermission::Full;
            }
        }
    }

    fn scheduled_settings_set_default_notify(&mut self, enabled: bool) {
        let patch = [("scheduledDefaultNotify", Some(Value::Bool(enabled)))];
        if save_scheduled_settings(self, ScheduledSettingChange::DefaultNotify(enabled), patch) {
            self.scheduled.settings_state.settings.default_notify = enabled;
        }
    }

    /// `defaultTimezone` is validated (`validateTimezone`) before it is saved.
    fn scheduled_settings_set_timezone(&mut self, tz: String) {
        let change = ScheduledSettingChange::Timezone(tz.clone());
        match aiden_schedule::validate_timezone(&tz) {
            Ok(valid) => {
                let patch = [("scheduledDefaultTimezone", Some(Value::from(valid.as_str())))];
                if save_scheduled_settings(self, change, patch) {
                    let state = &mut self.scheduled.settings_state;
                    state.show_settings(aiden_schedule::types::ScheduledTaskSettings {
                        default_timezone: valid,
                        ..state.settings.clone()
                    });
                }
            }
            Err(error) => {
                self.scheduled.settings_state.save_error = Some(ScheduledSaveError::new(change, &error));
            }
        }
    }

    fn scheduled_settings_set_check_backs(&mut self, enabled: bool) {
        // NOTE R-github: saves `settings.chatCheckBacks`; off cancels every pending check-back.
        if let Err(error) = crate::github_pr::chat_check_backs_switched(self, enabled) {
            let change = ScheduledSettingChange::CheckBacks(enabled);
            self.scheduled.settings_state.save_error = Some(ScheduledSaveError::new(change, &error));
        }
        self.scheduled.settings_state.settings.chat_check_backs = self.github_pr.chat_check_backs;
    }

    /// On is the default, so only `false` is stored; turning it back on clears the key.
    fn scheduled_settings_set_keep_awake(&mut self, enabled: bool) {
        let patch = [("keepAwakeWhileWorking", (!enabled).then_some(Value::Bool(false)))];
        if save_scheduled_settings(self, ScheduledSettingChange::KeepAwake(enabled), patch) {
            self.scheduled.settings_state.settings.keep_awake_while_working = enabled;
            self.scheduled.settings_state.keep_awake.enabled = enabled;
            self.github_pr.keep_awake_while_working = enabled;
            // NOTE D-remote-d: `applyKeepAwakeEnabled` — the switch reaches the controller now,
            // not at the next settings re-read, so the row can report the hold that follows.
            self.keep_awake.set_enabled(enabled);
            crate::keep_awake::refresh_view(self);
        }
    }

    /// Off is the default, so only `true` is stored; turning it back off clears the key.
    fn scheduled_settings_set_keep_awake_for_bot_routines(&mut self, enabled: bool) {
        let patch = [("keepAwakeForBotRoutines", enabled.then_some(Value::Bool(true)))];
        if save_scheduled_settings(self, ScheduledSettingChange::KeepAwakeForBotRoutines(enabled), patch) {
            self.scheduled.settings_state.settings.keep_awake_for_bot_routines = enabled;
            self.keep_awake.refresh();
            crate::keep_awake::refresh_view(self);
        }
    }

    /// NOTE R-sched-A2: "Manage <task>" opens the Scheduled view (`navigate({ to: "/scheduled" })`).
    fn scheduled_settings_open_tasks_view(&mut self) {
        open_scheduled_view(self);
    }

    fn scheduled_settings_retry(&mut self) {
        self.scheduled.settings_state.error = None;
        load_scheduled_settings(self);
    }
}

/// TS `scheduledTaskApplicationService.settings()`: Settings → Scheduled tasks from
/// `settings.json` (`scheduledTasksEnabled`, `scheduledDefault*`, `keepAwakeWhileWorking`).
pub(crate) fn load_scheduled_settings(app: &mut App) {
    let doc = app.services.stores.settings.load().ok();
    let settings = doc.as_ref().and_then(|d| d.get("settings"));
    let loaded = aiden_schedule::settings::scheduled_settings_value(|key| {
        serde_json::from_str(&aiden_json::to_string(settings?.get(key)?)).ok()
    });
    let state = &mut app.scheduled.settings_state;
    state.keep_awake.enabled = loaded.keep_awake_while_working;
    // The check-backs switch follows the setting its own page reads.
    let chat_check_backs = state.settings.chat_check_backs;
    state.show_settings(aiden_schedule::types::ScheduledTaskSettings { chat_check_backs, ..loaded });
    // Wire the real Bot routine events, connector watches and Bot routines at launch, and keep
    // the remote task-link webhook port pointed at the running scheduler's trigger book.
    let _ = crate::bots::routine_events::ensure_desktop_bot_routines(app);
}

/// `useMcpServers()` on Settings → Scheduled tasks: how many connectors are on.
pub(crate) fn sync_connector_count(app: &mut App) {
    if app.settings_ui.section == SettingsSection::ScheduledTasks && matches!(app.route(), Route::Settings { .. }) {
        let on = app.services.mcp.configured_servers().iter().filter(|server| server.enabled).count();
        app.scheduled.settings_state.enabled_mcp_count = on;
    }
}

/// `configStore.setSettings(scheduledSettingsPatch(input))`: `Some` sets a key, `None` clears it, all
/// in one write. A failure stays in the page's banner, which can save `change` again.
fn save_scheduled_settings(
    app: &mut App,
    change: ScheduledSettingChange,
    patch: impl IntoIterator<Item = (&'static str, Option<Value>)>,
) -> bool {
    let stores = &app.services.stores;
    let saved = if stores.writable() {
        stores
            .settings
            .mutate(|document| {
                let Some(root) = document.as_object_mut() else { return Ok(()) };
                if root.get("settings").and_then(Value::as_object).is_none() {
                    root.insert("settings", Value::Object(aiden_json::Object::new()));
                }
                let Some(settings) = root.get_mut("settings").and_then(Value::as_object_mut) else { return Ok(()) };
                for (key, value) in patch {
                    match value {
                        Some(value) => settings.insert(key, value),
                        None => settings.remove(key),
                    };
                }
                Ok(())
            })
            .map_err(|error| error.to_string())
    } else {
        Err(aiden_config::SettingsWriteError::ReadOnly.to_string())
    };
    match saved {
        Ok(()) => {
            // Other pages show these settings too (Aiden Live's Scheduled tasks badge).
            app.reload_settings();
            true
        }
        Err(error) => {
            app.scheduled.settings_state.save_error = Some(ScheduledSaveError::new(change, &error));
            false
        }
    }
}

/// After a task change: refresh the lists, or toast the scheduler's refusal.
fn finish_task_change(app: &mut App, result: Option<Result<(), String>>) {
    match result {
        Some(Err(error)) => app.toast_error_now(&error, None),
        None => app.toast_error_now("Aiden is still starting. Try again in a moment.", None),
        Some(Ok(())) => {}
    }
    crate::scheduled_ext::view::refresh_tasks(app);
}

/// NOTE R-sched-A2: what the Scheduled view and its editor read from the rest of the app: the
/// workspaces, connectors, providers, hidden models and the chat's model, refreshed whenever the
/// view or the editor opens.
pub(crate) fn sync_scheduled_view_inputs(app: &mut App) {
    use aiden_feature_scheduled::task_view::{
        EditorMcpServer, EditorProvider, EditorWorkspace, ProviderModelSelection,
    };
    crate::scheduled_ext::view::refresh_tasks(app);
    let workspaces = app
        .workspaces
        .iter()
        .map(|w| EditorWorkspace { id: w.id.clone(), name: w.name.clone(), no_workspace: w.no_workspace })
        .collect();
    let mcp = app.services.mcp.configured_servers();
    let mcp_servers = mcp
        .iter()
        // A server kept for some workspaces is never a schedule's.
        .filter(|s| !s.is_workspace_only())
        .map(|s| EditorMcpServer {
            id: s.id.clone(),
            name: s.name.clone(),
            enabled: s.enabled,
            hidden: s.exposure == aiden_mcp::exposure::McpExposure::Hidden,
        })
        .collect();
    let providers = app
        .providers
        .list
        .iter()
        .map(|p| EditorProvider {
            id: p.id.clone(),
            label: p.label.clone(),
            models: p.models.clone(),
            default_model: p.default_model.clone(),
            needs_key: p.needs_key,
            has_key: p.has_key,
            attended_only: false,
        })
        .collect();
    let model_names = app
        .providers
        .models_info
        .as_ref()
        .map(|by_provider| {
            by_provider
                .iter()
                .map(|(provider, models)| {
                    let names = models
                        .iter()
                        .filter_map(|(model, info)| info.name.clone().map(|name| (model.clone(), name)))
                        .collect();
                    (provider.clone(), names)
                })
                .collect()
        })
        .unwrap_or_default();
    let hidden_models = app.settings.as_ref().and_then(|s| s.extra.get("hiddenModelsByProvider").cloned());
    let last_provider_id = app.settings.as_ref().and_then(|s| s.last_provider_id.clone());
    let selection = &app.providers.selection;
    let live_selection = (!selection.provider_id.is_empty())
        .then(|| ProviderModelSelection { provider_id: selection.provider_id.clone(), model: selection.model.clone() });
    let active_workspace_id = app
        .top_bar_workspace_entry()
        .or_else(|| {
            app.composer_snap.active_workspace_id.as_deref().and_then(|id| app.workspaces.iter().find(|w| w.id == id))
        })
        .filter(|w| !w.no_workspace)
        .map(|w| w.id.clone());
    let settings = app.scheduled.settings_state.settings.clone();
    let st = &mut app.scheduled.view_state;
    st.workspaces = workspaces;
    st.mcp_servers = mcp_servers;
    st.mcp_loading = false;
    st.providers = providers;
    st.model_names = model_names;
    st.hidden_models = hidden_models;
    st.last_provider_id = last_provider_id;
    st.live_selection = live_selection;
    st.active_workspace_id = active_workspace_id;
    st.settings = Some(settings);
}

/// What the editor's script list follows: the task's workspace, and whether it runs a script.
fn editor_script_scope(app: &App) -> Option<(Option<String>, bool)> {
    let ed = app.scheduled.view_state.editor.as_ref()?;
    let watches_script = matches!(
        ed.draft.trigger,
        Some(Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { .. }, .. }))
    );
    Some((ed.draft.workspace_id.clone(), watches_script || ed.draft.mode == Some(ScheduledTaskMode::Script)))
}

/// The revision the view last read for `task_id` (`expectedUpdatedAt` on a lifecycle call).
impl App {
    fn scheduled_task_updated_at(&self, task_id: &str) -> Option<i64> {
        self.scheduled.view_state.tasks.iter().find(|t| t.id == task_id).map(|t| t.updated_at)
    }
}

impl ScheduledViewHost for App {
    fn scheduled_view_state(&self) -> &ScheduledViewState {
        &self.scheduled.view_state
    }

    fn scheduled_view_state_mut(&mut self) -> &mut ScheduledViewState {
        &mut self.scheduled.view_state
    }

    fn scheduled_set_tab(&mut self, tab: ScheduledFilterTab) {
        self.scheduled.view_state.filter_tab = tab;
    }

    fn scheduled_open_new(&mut self) {
        sync_scheduled_view_inputs(self);
        aiden_feature_scheduled::editor::open_new(&mut self.scheduled.view_state);
        crate::scheduled_ext::view::load_editor_scripts(self);
    }

    fn scheduled_open_edit(&mut self, task_id: String) {
        sync_scheduled_view_inputs(self);
        aiden_feature_scheduled::editor::open_edit(&mut self.scheduled.view_state, &task_id);
        let origin =
            self.scheduled.view_state.tasks.iter().find(|t| t.id == task_id).and_then(|t| t.origin_chat_id.as_ref());
        let title = origin
            .map(|chat| self.known_titles.get(chat).cloned().unwrap_or_else(|| "the chat it was made in".to_owned()));
        if let Some(ed) = self.scheduled.view_state.editor.as_mut() {
            ed.posts_in_chat_title = title;
        }
        crate::scheduled_ext::view::load_editor_scripts(self);
    }

    /// `requestAssistantAutomationComposer`: Aiden drafts the automation in a new chat (the
    /// desktop has no Assistant dock yet), with the suggestion or the starter sentence.
    fn scheduled_create_with_aiden(&mut self, suggestion: Option<String>) {
        let draft =
            suggestion.unwrap_or_else(|| aiden_shell_core::automation_compose::ASSISTANT_AUTOMATION_DRAFT.to_owned());
        App::new_chat(self, None);
        self.composer.edit = rune::TextEdit::new(&draft);
    }

    /// NOTE R-sched-A1: through the scheduler, so a running run stops and the timer disarms.
    /// NOTE DS-sched: through `schedule:pause` (`main/handlers/scheduled-tasks.ts`), which checks
    /// the exact revision the view saw before it commits.
    fn scheduled_pause_task(&mut self, task_id: String) {
        if self.scheduled.view_state.busy_task_id.is_some() {
            return;
        }
        let updated_at = self.scheduled_task_updated_at(&task_id);
        let result = crate::scheduled_handlers::schedule_pause(self, &task_id, updated_at).map(drop);
        finish_task_change(self, Some(result));
    }

    /// NOTE R-sched-A1: a task turned back on is armed for its next time and starts a new
    /// failure streak.
    fn scheduled_resume_task(&mut self, task_id: String) {
        if self.scheduled.view_state.busy_task_id.is_some() {
            return;
        }
        let updated_at = self.scheduled_task_updated_at(&task_id);
        let result = crate::scheduled_handlers::schedule_resume(self, &task_id, updated_at).map(drop);
        finish_task_change(self, Some(result));
    }

    /// NOTE R-sched-A1: Run now runs the task (`scheduleService.runNow`); the run lands in its chat.
    /// NOTE DS-sched: through `schedule:runNow`, so a stale view cannot run a changed task.
    fn scheduled_run_now(&mut self, task_id: String) {
        let updated_at = self.scheduled_task_updated_at(&task_id);
        crate::scheduled_ext::view::run_now(self, task_id, updated_at);
    }

    /// `scheduleApi.useOwnChat`: later runs post into the task's own chat (the editor's opened task
    /// is the one that changes, on the revision it opened).
    fn scheduled_use_own_chat(&mut self) -> Result<(), String> {
        let (task_id, updated_at) = {
            let Some(ed) = self.scheduled.view_state.editor.as_ref() else {
                return Err("Couldn’t change where this task posts.".to_owned());
            };
            let Some(id) = ed.initial.id.clone() else {
                return Err("Couldn’t change where this task posts.".to_owned());
            };
            (id, ed.opened_updated_at)
        };
        match crate::scheduled_handlers::schedule_use_own_chat(self, &task_id, updated_at) {
            Ok(task) => {
                if let Some(ed) = self.scheduled.view_state.editor.as_mut() {
                    ed.opened_updated_at = Some(task.updated_at);
                    ed.initial.origin_chat_id = None;
                }
                crate::scheduled_ext::view::refresh_tasks(self);
                let said = format!("{} will run in its own chat.", task.name);
                self.toast_now(aiden_ui::toast::ToastKind::Success, &said, None);
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    fn scheduled_delete_task(&mut self, task_id: String) {
        let updated_at = self.scheduled_task_updated_at(&task_id);
        let result = crate::scheduled_handlers::schedule_remove(self, &task_id, updated_at);
        finish_task_change(self, Some(result));
    }

    fn scheduled_open_chat(&mut self, task_id: String) {
        let task = self.scheduled.view_state.tasks.iter().find(|t| t.id == task_id);
        match task.and_then(|t| t.origin_chat_id.clone().or_else(|| t.chat_id.clone())) {
            Some(chat_id) => self.navigate(Route::Chat { chat_id }),
            None => self.toast_now(
                aiden_ui::toast::ToastKind::Info,
                "Run this task once to create its dedicated chat.",
                None,
            ),
        }
    }

    fn scheduled_enable_all(&mut self) {
        self.scheduled.view_state.enabling_all = true;
        ScheduledSettingChange::Enabled(true).save(self);
        // The Scheduled view has no banner of its own.
        if let Some(failed) = self.scheduled.settings_state.save_error.take() {
            self.toast_error_now(&failed.message, None);
        }
        self.scheduled.view_state.enabling_all = false;
        sync_scheduled_view_inputs(self);
    }

    fn scheduled_retry(&mut self) {
        self.scheduled.view_state.tasks_error = None;
        self.scheduled.view_state.settings_error = None;
        load_scheduled_settings(self);
        crate::scheduled_ext::view::refresh_tasks(self);
        sync_scheduled_view_inputs(self);
    }

    fn scheduled_editor_action(&mut self, action: aiden_feature_scheduled::editor::EditorAction) {
        let now = self.scheduled_now_ms();
        let listed_for = editor_script_scope(self);
        aiden_feature_scheduled::editor::apply(&mut self.scheduled.view_state, now, action);
        if editor_script_scope(self) != listed_for {
            crate::scheduled_ext::view::load_editor_scripts(self);
        }
    }

    /// `scheduleApi.prepareScript`: bind the reviewed file; the binding rides on the draft so the
    /// store keeps exactly the reviewed file.
    fn scheduled_prepare_script(
        &mut self,
        script: &str,
        workspace_id: Option<&str>,
    ) -> Result<aiden_feature_scheduled::editor::PreparedScript, String> {
        let prepared = crate::scheduled_handlers::schedule_prepare_script(self, script, workspace_id)?;
        Ok(aiden_feature_scheduled::editor::PreparedScript { selection: prepared.selection, label: prepared.label })
    }

    /// `schedule:trigger-link:state`: whether a link task has a link, whether it needs a new one,
    /// and its recent calls (never the link).
    fn scheduled_trigger_link_state(
        &mut self,
        task_id: &str,
    ) -> Result<aiden_feature_scheduled::host::TaskLinkStateView, String> {
        crate::scheduled::task_trigger_link_state(self, task_id)
    }

    /// `schedule:trigger-link:rotate`: a new link (and signing secret) shown once.
    fn scheduled_rotate_trigger_link(
        &mut self,
        task_id: &str,
    ) -> Result<aiden_feature_scheduled::host::TaskLinkRevealView, String> {
        crate::scheduled::rotate_task_trigger_link(self, task_id)
    }

    /// `schedule:trigger-connector:find-sources`: the foreground Find sources step over the open
    /// connections (`scheduled-task-connector-main.ts` `findTaskConnectorSources`).
    fn scheduled_find_connector_sources(
        &mut self,
    ) -> Result<aiden_feature_scheduled::editor::ConnectorSourceList, String> {
        let found = crate::scheduled_handlers::schedule_find_connector_sources(self)?;
        Ok(aiden_feature_scheduled::editor::ConnectorSourceList {
            choices: found
                .choices
                .into_iter()
                .map(|choice| aiden_feature_scheduled::editor::ConnectorSourceChoice {
                    id: choice.id,
                    template_id: choice.template_id,
                    provider_label: choice.provider_label,
                    account_label: choice.account_label,
                    resource_label: choice.resource_label,
                    available: choice.available,
                })
                .collect(),
            unavailable_reasons: found.unavailable_reasons,
        })
    }

    fn scheduled_start_codemode_test(&mut self, target: CodemodeTarget, run: u64, input: AppTestCodemodeInput) {
        crate::scheduled_ext::view::start_codemode_test(self, target, run, input);
    }

    fn scheduled_start_mcp_events(&mut self, run: u64, server_id: String) {
        crate::scheduled_ext::view::start_mcp_events(self, run, server_id);
    }

    /// `scheduleApi.settings({ quietHours, dailyNotificationLimit })`.
    fn scheduled_save_notification_settings(&mut self, quiet_hours: ScheduledTaskQuietHours, limit: u32) -> bool {
        let mut quiet = aiden_json::Object::new();
        quiet.insert("enabled", quiet_hours.enabled.into());
        quiet.insert("start", quiet_hours.start.as_str().into());
        quiet.insert("end", quiet_hours.end.as_str().into());
        let mut patch = aiden_json::Object::new();
        patch.insert("scheduledQuietHours", Value::Object(quiet));
        patch.insert("scheduledDailyNotificationLimit", Value::from(f64::from(limit)));
        if let Err(error) = self.services.stores.patch_settings(patch) {
            self.toast_error_now(&error.to_string(), None);
            return false;
        }
        load_scheduled_settings(self);
        self.scheduled.view_state.settings = Some(self.scheduled.settings_state.settings.clone());
        // Quiet hours that were just turned off let go of what they held now.
        if let Some(scheduler) = self.scheduled.runtime.scheduler.as_ref() {
            scheduler.rearm.notify_one();
        }
        self.toast_now(aiden_ui::toast::ToastKind::Success, "Notification settings saved.", None);
        true
    }

    fn scheduled_run_bot_routine(&mut self, routine: &ScheduledBotRoutineItem) {
        crate::scheduled_ext::view::run_bot_routine(self, routine);
    }

    fn scheduled_toggle_bot_routine(&mut self, routine: &ScheduledBotRoutineItem, enabled: bool) {
        crate::scheduled_ext::view::toggle_bot_routine(self, routine, enabled);
    }

    fn scheduled_open_bot(&mut self, bot_id: &str) {
        self.open_bot_route(bot_id);
    }

    fn scheduled_now_ms(&self) -> i64 {
        self.env.clock.now_ms()
    }

    /// NOTE R-sched-A1: saved through the scheduler (`schedule_runtime::save_task`), which arms
    /// the task's timer.
    /// NOTE DS-sched: through `schedule:save` (`main/handlers/scheduled-tasks.ts`): the editor's
    /// payload is parsed by `parse_scheduled_task_input`, then saved on the caller's revision.
    fn scheduled_editor_save(&mut self) {
        let Some(ed) = self.scheduled.view_state.editor.as_ref() else { return };
        let payload = match serde_json::to_value(ed.save_input()) {
            Ok(payload) => payload,
            Err(error) => {
                if let Some(ed) = self.scheduled.view_state.editor.as_mut() {
                    ed.save_error = Some(error.to_string());
                }
                return;
            }
        };
        let updated_at = ed.opened_updated_at;
        let editing = ed.initial.id.is_some();
        if let Some(ed) = self.scheduled.view_state.editor.as_mut() {
            ed.saving = true;
        }
        let result = crate::scheduled_handlers::schedule_save(self, &payload, updated_at);
        match result {
            Ok(_) => {
                self.scheduled.view_state.editor = None;
                crate::scheduled_ext::view::refresh_tasks(self);
                self.toast_now(
                    aiden_ui::toast::ToastKind::Success,
                    if editing { "Scheduled task updated." } else { "Scheduled task created." },
                    None,
                );
            }
            Err(err) => {
                if let Some(ed) = self.scheduled.view_state.editor.as_mut() {
                    ed.saving = false;
                    ed.save_error = Some(err.clone());
                }
                self.toast_error_now(&err, None);
            }
        }
    }
}
