//! `aiden_system_proposals`.

use std::sync::Arc;
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;
use aiden_chat_orchestration::app_tools::system::{
    SearchProviderState, ShortcutPreview, SystemProposalsPort, UpdateState,
};
use aiden_json::{Value, json};
use aiden_keymap::command::command;
use aiden_keymap::overrides::{apply_keybinding_mutation, effective_bindings};
use aiden_limits::spending::SpendingLimitsSettings;
use aiden_updater::AppUpdateSnapshot;
use aiden_web::search::adapters::web_search_adapter_available;
use aiden_web::search::registry::{Selection, WebSearchSettings};
use aiden_web::search::rollout::web_search_provider_visible;

use super::super::commit::parse_shortcut;
use super::super::host::{AppAction, Host, unless_stopped};
use super::record;
use crate::app::App;
use crate::hosts::web_search;

const CHECK_STOPPED: &str = "Update check was cancelled.";

/// Spending limits, shortcuts, Web Search and updates.
pub struct SystemPort {
    pub host: Arc<Host>,
}

fn route(settings: &WebSearchSettings) -> Vec<String> {
    match &settings.selection {
        Selection::Fixed { provider_id, .. } => vec![provider_id.clone()],
        Selection::Automatic { route, .. } => route.iter().map(|entry| entry.provider_id.clone()).collect(),
    }
}

fn search_status(settings: &WebSearchSettings) -> Value {
    let fixed = matches!(settings.selection, Selection::Fixed { .. });
    let route = route(settings);
    let configured: Vec<&str> = settings.provider_config.iter().map(|(id, _)| id.as_str()).collect();
    record([
        ("enabled", Some(settings.enabled.into())),
        ("mode", Some(if fixed { "fixed" } else { "automatic" }.into())),
        ("selectedProvider", route.first().filter(|_| fixed).map(|id| id.as_str().into())),
        ("activeRouteProviders", Some(json!(route))),
        ("configuredProviders", Some(json!(configured))),
    ])
}

fn version(snapshot: &AppUpdateSnapshot) -> Option<String> {
    snapshot.to_value().get("version").and_then(Value::as_str).map(str::to_owned)
}

fn update_state(s: &App) -> UpdateState {
    let updater = &s.services.updater;
    let (snapshot, capabilities) = (updater.snapshot(), updater.capabilities());
    UpdateState {
        supported: capabilities.app_updates,
        status: snapshot.status_name().to_owned(),
        version: version(&snapshot),
        current_version: s.env.version.clone(),
        can_install_now: updater.can_install_downloaded_update(),
        needs_password: capabilities.app_update_needs_password,
    }
}

impl SystemProposalsPort for SystemPort {
    fn status(&self) -> Result<Value, String> {
        let limits = self.spending_limits()?;
        self.host.window.call(move |s| {
            let shortcuts = s.menu.shortcut_status();
            let shortcuts: Vec<Value> = s
                .bindings()
                .iter()
                .filter(|(id, _)| command(*id).global)
                .map(|(id, binding)| {
                    let state = match (binding, shortcuts.get(&id)) {
                        (None, _) => "disabled",
                        (Some(_), Some(false)) => "unavailable",
                        (Some(_), _) => "active",
                    };
                    json!({
                        "commandId": id.as_str(),
                        "title": command(id).title,
                        "binding": binding.map_or(Value::Null, Value::from),
                        "state": state,
                    })
                })
                .collect();
            let update = update_state(s);
            Ok(json!({
                "spendingLimits": limits.to_value(),
                "globalShortcuts": shortcuts,
                "webSearch": search_status(&web_search::resolve_settings(s)?),
                "appUpdate": record([
                    ("supported", Some(update.supported.into())),
                    ("status", Some(update.status.into())),
                    ("version", update.version.map(Value::from)),
                    ("currentVersion", Some(update.current_version.into())),
                ]),
            }))
        })
    }

    fn spending_limits(&self) -> Result<SpendingLimitsSettings, String> {
        let settings = self.host.settings()?;
        let saved = settings.get("spendingLimits");
        Ok(saved.and_then(aiden_limits::spending::parse_spending_limits_settings).unwrap_or_default())
    }

    fn preview_shortcut(&self, mutation: &Value) -> Result<ShortcutPreview, String> {
        let mutation = parse_shortcut(Some(mutation))?;
        self.host.window.call(move |s| {
            let id = mutation.command_id();
            let next = apply_keybinding_mutation(&s.keybinding_overrides, &mutation, None)
                .map_err(|error| error.to_string())?;
            let next = effective_bindings(&next, None);
            let lost = |(other, had): &(_, Option<&str>)| *other != id && had.is_some() && next.get(*other).is_none();
            Ok(ShortcutPreview {
                binding: next.get(id).map(str::to_owned),
                command_title: command(id).title.to_owned(),
                is_global: command(id).global,
                displaced: s.bindings().iter().filter(lost).map(|(other, _)| command(other).title.to_owned()).collect(),
            })
        })
    }

    fn search_provider(&self, id: &str) -> Result<SearchProviderState, String> {
        let id = id.to_owned();
        self.host.window.call(move |s| {
            let settings = web_search::resolve_settings(s)?;
            let config = settings.config(&id);
            let credentials = web_search::web_search_credentials(s);
            let reference = credentials.reference(&id, config);
            Ok(SearchProviderState {
                visible: web_search_provider_visible(&id, s.services.web_tools.rollout()),
                adapter_available: web_search_adapter_available(&id),
                has_credential: reference.is_ok_and(|reference| credentials.has(&reference)),
                endpoint: config.and_then(|config| config.endpoint.clone()),
            })
        })
    }

    fn active_search_providers(&self) -> Result<Vec<String>, String> {
        self.host.window.call(|s| Ok(route(&web_search::resolve_settings(s)?)))
    }

    fn app_update(&self, trigger: bool, signal: Option<&AbortSignal>) -> Result<UpdateState, String> {
        let state = self.host.window.call(|s| Ok(update_state(s)))?;
        if !trigger || !state.supported {
            return Ok(state);
        }
        self.host.check(AppAction::Open)?;
        unless_stopped(signal, CHECK_STOPPED)?;
        if let Some(check) = self.host.window.call(|s| Ok(s.services.updater.check_now_async(false)))? {
            while check.wait_timeout(Duration::from_millis(100)).is_none() {
                unless_stopped(signal, CHECK_STOPPED)?;
            }
        }
        self.host.window.call(|s| Ok(update_state(s)))
    }
}
