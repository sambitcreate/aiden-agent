//! What the app tools read and run Aiden through.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_approvals::coordinator::AbortSignal;
use aiden_chat_orchestration::app_tools::chats::Privilege;
use aiden_chat_orchestration::mcp::McpManager;
use aiden_chats::ChatStore;
use aiden_chats::triage::ChatTriageStore;
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, IdSource};
use aiden_git::GitService;
use aiden_github::workspace_pull_request::GitHubServices;
use aiden_hooks::HookService;
use aiden_json::{Object, Value};
use aiden_settings_service::app_controls::app_control_policy;
use aiden_settings_service::runtime_settings_from;

use super::window::Window;
use crate::app::App;
use crate::bots::DesktopBots;
use crate::providers::services::ProviderServices;
use crate::turns::limits::Limits;
use crate::worktree_delete::ManagedWorktrees;

/// The workspace a chat with none belongs to.
pub use aiden_chats::DEFAULT_WORKSPACE_ID;

/// The services a tool call uses off the window's thread, and its way to the window for a change.
pub struct Host {
    pub window: Window,
    pub ids: Arc<dyn IdSource>,
    pub stores: Arc<PortableConfigStores>,
    pub chats: Arc<ChatStore>,
    pub triage: Arc<ChatTriageStore>,
    pub git: Arc<GitService>,
    pub github: Arc<GitHubServices>,
    pub mcp: Arc<McpManager>,
    pub providers: ProviderServices,
    pub bots: Arc<DesktopBots>,
    pub hooks: HookService,
    pub worktrees: ManagedWorktrees,
    pub limits: Limits,
    pub clock: Arc<dyn Clock>,
    pub home: PathBuf,
    pub config_dir: PathBuf,
    pub user_data: PathBuf,
}

/// What a call wants to do under Settings → Approvals → Controls in chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppAction {
    /// Opens a page or looks for an update.
    Open,
    /// Changes something without a card.
    Change,
}

/// `appControlRefusal`: why the person's app-control setting stops `action`.
pub fn app_control_refusal(policy: &str, action: AppAction) -> Option<&'static str> {
    match (policy, action) {
        ("disabled", _) => Some("App control is turned off in Settings. Ask the user to make this change directly."),
        ("ask", AppAction::Change) => {
            Some("App control is set to \"Ask every time\" in Settings. Ask the user to make this change directly.")
        }
        _ => None,
    }
}

/// The settings in force.
pub fn settings_in_force(stores: &PortableConfigStores) -> Result<Object, String> {
    let document = stores.settings.load().map_err(|error| error.to_string())?;
    let settings = document.get("settings").and_then(Value::as_object).cloned().unwrap_or_default();
    Ok(runtime_settings_from(&settings))
}

/// A chat's or workspace's stored text field.
pub fn text<'a>(record: &'a Object, name: &str) -> Option<&'a str> {
    record.get(name).and_then(Value::as_str).filter(|text| !text.is_empty())
}

impl Host {
    /// Over the running app.
    pub fn open(s: &App) -> Self {
        let services = &s.services;
        Self {
            window: Window::new(services.ui.clone()),
            ids: Arc::clone(&s.env.ids),
            stores: Arc::clone(&services.stores),
            chats: Arc::clone(&services.chats),
            triage: Arc::clone(&s.inbox.triage_store),
            git: Arc::clone(&services.git),
            github: Arc::clone(&services.github.services),
            mcp: Arc::clone(&services.mcp),
            providers: services.provider_services.clone(),
            bots: Arc::clone(&services.bots),
            hooks: s.hooks.clone(),
            worktrees: ManagedWorktrees::of(s),
            limits: services.limits.clone(),
            clock: Arc::clone(&s.env.clock),
            home: s.paths.home.clone(),
            config_dir: s.paths.config_dir.clone(),
            user_data: s.paths.user_data.clone(),
        }
    }

    /// The settings in force.
    pub fn settings(&self) -> Result<Object, String> {
        settings_in_force(&self.stores)
    }

    /// Refuses what Controls in chat does not allow right now.
    pub fn check(&self, action: AppAction) -> Result<(), String> {
        app_control_refusal(app_control_policy(&self.settings()?), action).map_or(Ok(()), |why| Err(why.to_owned()))
    }

    /// Every stored workspace.
    pub fn workspaces(&self) -> Result<Vec<Object>, String> {
        let list = self.stores.list_workspaces().map_err(|error| error.to_string())?;
        Ok(list.iter().filter_map(Value::as_object).cloned().collect())
    }

    /// One stored workspace.
    pub fn workspace(&self, id: &str) -> Result<Option<Object>, String> {
        let found = self.stores.get_workspace(id).map_err(|error| error.to_string())?;
        Ok(found.as_ref().and_then(Value::as_object).cloned())
    }

    /// The access `workspace`'s own chats run with now, which is what a chat elsewhere is held to.
    /// Main compares the stored `permission`, which stays "ask" when the workspace never asks.
    pub fn access(&self, workspace: &Object) -> Privilege {
        if text(workspace, "permission").is_none() {
            return Privilege::Full;
        }
        let settings = self.stores.settings.load().ok();
        let workspace = Value::Object(workspace.clone());
        Privilege::parse(crate::turns::access::workspace_access(&workspace, settings.as_ref(), None))
    }

    /// Shows a chat: `{ status }`.
    pub fn open_chat(&self, chat_id: String) -> Result<Value, String> {
        self.window.call(move |s| {
            let status = if s.modal_open() || s.held_by_open_work() {
                "blocked"
            } else {
                s.navigate(aiden_shell_core::route::Route::Chat { chat_id });
                "opened"
            };
            Ok(aiden_json::json!({ "status": status }))
        })
    }

    /// Whether a file is there, given its path under `root`.
    pub fn exists(root: Option<&Path>, relative: &str) -> bool {
        root.is_some_and(|root| root.join(relative).try_exists().unwrap_or(false))
    }
}

/// Refuses a stopped call with `message`.
pub fn unless_stopped(signal: Option<&AbortSignal>, message: &str) -> Result<(), String> {
    if signal.is_some_and(AbortSignal::aborted) { Err(message.to_owned()) } else { Ok(()) }
}

/// Cancels work when a tool call is stopped, until it is dropped.
pub struct StopLink<'a>(Option<(&'a AbortSignal, u64)>);

impl<'a> StopLink<'a> {
    /// Runs `cancel` once `signal` aborts, at once when it already has.
    pub fn new(signal: Option<&'a AbortSignal>, cancel: impl Fn() + Send + Sync + 'static) -> Self {
        let Some(signal) = signal else { return Self(None) };
        if signal.aborted() {
            cancel();
            return Self(None);
        }
        Self(Some((signal, signal.add_listener(cancel))))
    }
}

impl Drop for StopLink<'_> {
    fn drop(&mut self) {
        if let Some((signal, listener)) = self.0.take() {
            signal.remove_listener(listener);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // port: "app-control policy blocks direct app changes and navigation when it says so"
    #[test]
    fn the_controls_in_chat_setting_stops_changes_first_then_everything() {
        assert_eq!(app_control_refusal("safe", AppAction::Change), None);
        assert_eq!(app_control_refusal("ask", AppAction::Open), None);
        assert!(app_control_refusal("ask", AppAction::Change).is_some_and(|why| why.contains("Ask every time")));
        for action in [AppAction::Open, AppAction::Change] {
            assert!(app_control_refusal("disabled", action).is_some_and(|why| why.contains("turned off")));
        }
    }
}
