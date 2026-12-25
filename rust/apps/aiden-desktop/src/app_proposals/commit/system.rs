//! `system.*`: spending limits, shortcuts, Web Search and updates.

use aiden_app_proposals::web_search_proposal_uses_custom_endpoint;
use aiden_chat_orchestration::app_tools::system::check_search_endpoint;
use aiden_feature_settings::SettingsHost as _;
use aiden_json::{Object, Value};
use aiden_keymap::commands::CommandId;
use aiden_keymap::overrides::KeybindingMutation;
use aiden_limits::spending::parse_spending_limits_settings;
use aiden_updater::{AppUpdateRestartRefusal, AppUpdateRestartResult};
use aiden_web::search::registry::{
    CredentialKind, CredentialMode, ProviderConfig, Selection, WebSearchSettings, web_search_provider_definition,
};
use aiden_web::search::rollout::WebSearchRolloutMutation as Fence;

use super::{Approved, Committed, done};
use crate::app::App;
use crate::app_proposals::host::Host;
use crate::hosts::settings::restart_refusal;
use crate::hosts::web_search;

pub fn spending(s: &mut App, change: &Approved) -> Committed {
    let limits = change
        .payload
        .get("spendingLimits")
        .and_then(parse_spending_limits_settings)
        .ok_or("Invalid spending limits payload.")?;
    let mut patch = Object::new();
    patch.insert("spendingLimits", limits.to_value());
    s.save_settings(&Value::Object(patch))?;
    s.services.limits.spending.settings_changed();
    done("Updated spending limits.")
}

/// The stored `KeybindingMutation`, as the shortcut commands take it.
pub fn parse_shortcut(raw: Option<&Value>) -> Result<KeybindingMutation, String> {
    let raw = raw.filter(|raw| raw.is_object()).ok_or("Invalid shortcut proposal payload.")?;
    let command_id =
        raw.get("commandId").and_then(Value::as_str).and_then(CommandId::parse).ok_or("Unknown shortcut command.")?;
    let flag = |name: &str| raw.get(name).and_then(Value::as_bool);
    if flag("reset") == Some(true) {
        return Ok(KeybindingMutation::Reset { command_id });
    }
    if let Some(disabled) = flag("disabled") {
        return Ok(KeybindingMutation::SetDisabled { command_id, disabled });
    }
    let binding = raw
        .get("binding")
        .and_then(Value::as_str)
        .ok_or("Shortcut proposal is missing a binding, disabled state, or reset.")?;
    Ok(KeybindingMutation::Bind { command_id, binding: binding.to_owned(), replace: flag("replace") == Some(true) })
}

pub fn shortcut(s: &mut App, change: &Approved) -> Committed {
    let raw = change.payload.get("mutation");
    let mutation = parse_shortcut(raw)?;
    crate::menu::save_keybinding_override(s, mutation)?;
    s.sync();
    let id = raw.and_then(|raw| raw.get("commandId")).and_then(Value::as_str).unwrap_or_default();
    done(format!("Updated keyboard shortcut for \"{id}\" live."))
}

/// A provider's saved setup with the proposed address in it.
fn effective_config(settings: &WebSearchSettings, provider: &str, endpoint: Option<&str>) -> Option<ProviderConfig> {
    let saved = settings.config(provider).cloned();
    let Some(endpoint) = endpoint else { return saved };
    Some(ProviderConfig { endpoint: Some(endpoint.to_owned()), ..saved.unwrap_or_default() })
}

pub fn web_search(s: &mut App, change: &Approved) -> Committed {
    const ON_COMPUTER: &str = "Custom Web Search endpoints must be confirmed on your desktop computer.";
    let provider = change.text("providerId");
    let definition = provider
        .map(|id| web_search_provider_definition(id).ok_or_else(|| format!("Unknown Web Search provider \"{id}\".")))
        .transpose()?;
    let endpoint = match (provider, change.text("endpoint")) {
        (Some(id), Some(raw)) => Some(check_search_endpoint(id, raw)?.0),
        _ => None,
    };
    let enabled = change.payload.get("enabled").and_then(Value::as_bool);
    let activated = provider.filter(|_| change.flag("setActiveProvider"));
    let key = change.secrets.filled("apiKey").map(str::trim);

    // Everything that can refuse the change is asked before anything is written.
    let mut settings = web_search::resolve_settings_for_write(s)?;
    if change.remote && web_search_proposal_uses_custom_endpoint(&change.payload, &settings) {
        return Err(ON_COMPUTER.to_owned());
    }
    if enabled.is_some() {
        web_search::fence(s, Fence::SetEnabled, None)?;
    }
    if endpoint.is_some() {
        web_search::fence(s, Fence::SetProviderConfig, provider)?;
    }
    if activated.is_some() {
        web_search::fence(s, Fence::SetSelection, provider)?;
    }
    if key.is_some() {
        if provider.is_none() {
            return Err("A Web Search provider is required to store an API key.".to_owned());
        }
        web_search::fence(s, Fence::SetCredential, provider)?;
    }

    // The key goes first, bound to the address it was typed for, so a refused key changes nothing.
    let mut has_key = false;
    if let Some(id) = provider {
        let config = effective_config(&settings, id, endpoint.as_deref());
        let credentials = web_search::web_search_credentials(s);
        let reference = credentials.reference(id, config.as_ref());
        match key {
            Some(key) => {
                credentials.set(&reference?, &Value::from(key))?;
                web_search::shared_tracker(s).clear(id, None);
                has_key = true;
            }
            None => has_key = reference.is_ok_and(|reference| credentials.has(&reference)),
        }
        if endpoint.is_some()
            && let Some(config) = config
        {
            settings.provider_config.retain(|(saved, _)| saved != id);
            settings.provider_config.push((id.to_owned(), config));
        }
    }
    if let Some(id) = activated {
        let optional_key = definition.is_some_and(|def| def.credential_kind == CredentialKind::OptionalApiKey);
        settings.selection = fixed_selection(id, optional_key && has_key)?;
    }
    if let Some(enabled) = enabled {
        settings.enabled = enabled;
    }
    if enabled.is_some() || endpoint.is_some() || activated.is_some() {
        web_search::persist_web_search(s, &settings)?;
    }
    s.sync();
    done(match provider {
        Some(id) => format!("Updated Web Search settings for \"{id}\"."),
        None => "Updated Web Search settings.".to_owned(),
    })
}

/// `{ mode: "fixed", providerId }`, whose credential mode the settings rules fill in.
fn fixed_selection(provider: &str, with_key: bool) -> Result<Selection, String> {
    let mut selection = Object::new();
    selection.insert("mode", "fixed".into());
    selection.insert("providerId", provider.into());
    if with_key {
        selection.insert("credentialMode", CredentialMode::ApiKey.as_str().into());
    }
    let mut settings = Object::new();
    settings.insert("version", 2.into());
    settings.insert("enabled", true.into());
    settings.insert("selection", Value::Object(selection));
    settings.insert("providerConfig", Value::Object(Object::new()));
    aiden_web::search::registry::normalize_web_search_settings(&Value::Object(settings))
        .map(|settings| settings.selection)
}

const RESTART_BUSY: &str = "Aiden is busy shutting down or checking active tasks. Try again in a moment.";
const RESTART_NOT_READY: &str = "No matching downloaded update is ready to install right now.";

/// Checks that the update can be installed. The restart itself starts once the card's answer is
/// saved (`super::super::after_approval`), so Aiden never quits with the card still open.
pub fn restart(s: &mut App, change: &Approved) -> Committed {
    let version = change.text("expectedVersion").map(str::trim).filter(|version| !version.is_empty());
    let version = version.ok_or("Missing target update version.")?;
    match restart_refusal(s) {
        Some(AppUpdateRestartRefusal::Busy) => return Err(RESTART_BUSY.to_owned()),
        Some(_) => return Err(RESTART_NOT_READY.to_owned()),
        None => {}
    }
    if s.services.updater.snapshot().to_value().get("version").and_then(Value::as_str) != Some(version) {
        return Err(RESTART_NOT_READY.to_owned());
    }
    done("Restarting Aiden safely to finish installing the update.")
}

/// [`restart`] for a Linux package. It is installed here first, behind the system's password
/// prompt, so closing that prompt fails the card instead of leaving it "Restarting". `None` for
/// any other build.
pub fn install_package_update(host: &Host, change: &Approved) -> Option<Committed> {
    let asked = change.clone();
    let checked = host.window.call(move |s| {
        let service = s.services.updater.app_service().filter(|_| s.services.updater.is_linux_package_install());
        let Some(service) = service.cloned() else { return Ok(None) };
        if s.settings_ui.update_watch.restarting {
            return Err(RESTART_BUSY.to_owned());
        }
        let ready = restart(s, &asked)?;
        s.settings_ui.update_watch.restarting = true;
        Ok(Some((service, s.post_exit_update.clone(), ready)))
    });
    let (service, post_exit, ready) = match checked {
        Ok(Some(checked)) => checked,
        Ok(None) => return None,
        Err(error) => return Some(Err(error)),
    };
    let result = service.install_update_with_relaunch(false);
    if result == AppUpdateRestartResult::Accepted {
        post_exit.arm_relaunch_executable(std::env::current_exe().unwrap_or_default());
        return Some(Ok(ready));
    }
    host.window.post(|s| s.settings_ui.update_watch.restarting = false);
    Some(Err(match result {
        AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::InstallCancelled) => {
            "Update installation was cancelled."
        }
        AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Busy) => RESTART_BUSY,
        _ => RESTART_NOT_READY,
    }
    .to_owned()))
}

#[cfg(test)]
mod tests {
    use aiden_json::json;

    use super::*;

    #[test]
    fn a_shortcut_change_is_read_strictly() {
        let read = |raw: Value| parse_shortcut(Some(&raw));
        assert_eq!(parse_shortcut(None), Err("Invalid shortcut proposal payload.".to_owned()));
        assert_eq!(read(json!({ "commandId": "nope", "reset": true })), Err("Unknown shortcut command.".to_owned()));
        let id = "chat.new";
        assert!(matches!(read(json!({ "commandId": id, "reset": true })), Ok(KeybindingMutation::Reset { .. })));
        assert!(matches!(
            read(json!({ "commandId": id, "disabled": false })),
            Ok(KeybindingMutation::SetDisabled { disabled: false, .. })
        ));
        assert!(matches!(
            read(json!({ "commandId": id, "binding": "Mod+N", "replace": "yes" })),
            Ok(KeybindingMutation::Bind { replace: false, .. })
        ));
        assert!(read(json!({ "commandId": id })).is_err());
    }
}
