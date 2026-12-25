//! Settings → Subagents → Models and → Watchdog & Verification save through calls of their own
//! (`setSubagentModels` and `setSubagentWatchdog`, `main/services/config-store-core.ts`): the
//! general settings patch does not know them.

use aiden_json::Value;
use aiden_subagent_tools::watchdog::core::parse_subagent_watchdog_settings_strict;
use aiden_subagents::model_selection::parse_subagent_model_settings_strict;

use crate::app::App;

/// Replaces the helpers' model settings; `None` removes them.
pub(super) fn save_models(app: &mut App, models: Option<Value>) -> Result<(), String> {
    if let Some(models) = &models {
        parse_subagent_model_settings_strict(&serde_json::to_value(models).map_err(|error| error.to_string())?)?;
    }
    replace(app, "subagentModels", models)
}

/// Replaces the watchdog's settings; `None` and the defaults remove them.
pub(super) fn save_watchdog(app: &mut App, watchdog: Option<Value>) -> Result<(), String> {
    let watchdog = parse_subagent_watchdog_settings_strict(watchdog.as_ref())?;
    let watchdog = watchdog.map(|settings| aiden_json::to_value(&settings)).transpose();
    replace(app, "subagentWatchdog", watchdog.map_err(|error| error.to_string())?)
}

fn replace(app: &mut App, key: &str, value: Option<Value>) -> Result<(), String> {
    let value = value.filter(|value| value.as_object().is_some_and(|settings| !settings.is_empty()));
    let stores = &app.services.stores;
    if !stores.writable() {
        return Err(aiden_config::stores::SettingsWriteError::ReadOnly.to_string());
    }
    let saved = stores.settings.mutate(|document| {
        let settings =
            document.as_object_mut().and_then(|root| root.get_mut("settings")).and_then(Value::as_object_mut);
        let Some(settings) = settings else {
            return Err(aiden_fs::StoreError::other("Invalid settings document."));
        };
        match value.clone() {
            Some(value) => drop(settings.insert(key, value)),
            None => drop(settings.remove(key)),
        }
        Ok(())
    });
    saved.map_err(|error| error.to_string())?;
    app.reload_settings();
    let mut changed = aiden_json::Object::new();
    changed.insert(key, value.unwrap_or(Value::Null));
    app.broadcast_notification(crate::shell_wiring::SETTINGS_CHANGED_CHANNEL, &Value::Object(changed));
    app.sync();
    Ok(())
}
