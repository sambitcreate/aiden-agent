//! The saves of Models & Scope and of Watchdog & Verification: each writes one field into the
//! latest settings through its page's queue, and the watchdog's stored form.

use aiden_json::{Object, Value};

use super::{
    DEFAULT_MID_RUN_EVERY_TOOL_CALLS, SubagentUndo, current_subagent_models, current_subagent_watchdog, folds,
    normalize_models_for_save,
};
use crate::host::SettingsHost;
use crate::save_banner::save_task;

/// The scopes of the two pages' save banners.
pub(crate) const MODELS_SAVES: &str = "subagent-models";
pub(crate) const WATCHDOG_SAVES: &str = "subagent-watchdog";

/// One change of a subagent page (`commit(field, updater, summary, failure, allowUndo)`).
#[derive(Clone, Copy)]
pub(crate) struct FieldSave<'a> {
    /// The settings field it writes. A later change of the same field replaces it.
    pub(crate) field: &'a str,
    pub(crate) summary: &'a str,
    pub(crate) failure: &'a str,
}

/// The value of `field` in `settings` as a change writes it (`None` removes it). A scope also
/// takes the place of the older `allowedModels` list.
fn field_values(settings: &Object, field: &str) -> Vec<(&'static str, Option<Value>)> {
    let fields: &[&'static str] = match field {
        "modelScope" => &["modelScope", "allowedModels"],
        _ => SAVED_FIELDS.iter().find(|name| **name == field).map_or(&[], std::slice::from_ref),
    };
    fields.iter().map(|name| (*name, settings.get(name).cloned())).collect()
}

/// Every field the two pages write.
const SAVED_FIELDS: [&str; 15] = [
    "defaultModel",
    "defaultEffort",
    "allowCostlierModels",
    "roles",
    "customAgents",
    "verifyResponseModel",
    "autoResumeOnReopen",
    "modelResponseAliases",
    "lspPrepass",
    "enabled",
    "model",
    "effort",
    "cadence",
    "midRunEveryToolCalls",
    "failClosedOnError",
];

/// `values` put into the latest `settings`, so a change never brings back other fields' old values.
fn with_values(mut settings: Object, values: &[(&'static str, Option<Value>)]) -> Object {
    for (field, value) in values {
        match value {
            Some(value) => {
                settings.insert(*field, value.clone());
            }
            None => {
                settings.remove(field);
            }
        }
    }
    settings
}

pub(super) fn save_models(
    host: &mut dyn SettingsHost,
    values: Vec<(&'static str, Option<Value>)>,
    save: FieldSave<'_>,
    undo: bool,
) {
    let summary = save.summary.to_owned();
    save_task(host, MODELS_SAVES, &[save.field], save.failure, move |host| {
        let latest = current_subagent_models(host);
        let before = values.iter().map(|(field, _)| (*field, latest.get(field).cloned())).collect();
        let payload = normalize_models_for_save(&with_values(latest, &values));
        folds::keep_open(host);
        host.set_subagent_models(payload)?;
        if undo {
            host.settings_ui_mut().subagents.pending_undo = Some(SubagentUndo::Models(before));
            host.subagent_undo_toast(&summary);
        } else {
            host.toast_success(&summary, None);
        }
        Ok(())
    });
}

/// Saves what `draft` holds for the field `save` names.
pub(super) fn commit_models(host: &mut dyn SettingsHost, draft: &Object, save: FieldSave<'_>) {
    save_models(host, field_values(draft, save.field), save, true);
}

pub(super) fn save_watchdog(
    host: &mut dyn SettingsHost,
    values: Vec<(&'static str, Option<Value>)>,
    save: FieldSave<'_>,
    undo: bool,
) {
    let summary = save.summary.to_owned();
    save_task(host, WATCHDOG_SAVES, &[save.field], save.failure, move |host| {
        let latest = current_subagent_watchdog(host);
        let before = values.iter().map(|(field, _)| (*field, latest.get(field).cloned())).collect();
        let payload = normalize_watchdog_for_save(&with_values(latest, &values));
        folds::keep_open(host);
        host.set_subagent_watchdog(payload)?;
        let ui = &mut host.settings_ui_mut().subagents;
        // `useEffect(() => setToolCountDraft(...), [current.midRunEveryToolCalls])`.
        ui.mid_run_interval_dirty = false;
        if undo {
            ui.pending_undo = Some(SubagentUndo::Watchdog(before));
            host.subagent_undo_toast(&summary);
        }
        Ok(())
    });
}

/// Saves what `draft` holds for the field `save` names (`subagent-watchdog-settings.tsx`).
pub(crate) fn commit_watchdog(host: &mut dyn SettingsHost, draft: &Object, save: FieldSave<'_>) {
    save_watchdog(host, field_values(draft, save.field), save, true);
}

fn normalize_watchdog_for_save(draft: &Object) -> Option<Value> {
    let mut next = Object::new();
    if draft.get("enabled").and_then(Value::as_bool) == Some(true) {
        next.insert("enabled", Value::Bool(true));
    }
    if let Some(m) = draft.get("model").and_then(Value::as_str).filter(|s| s.contains('/')) {
        next.insert("model", Value::from(m));
    }
    if let Some(e) = draft.get("effort").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        next.insert("effort", Value::from(e));
    }
    if draft.get("cadence").and_then(Value::as_str) == Some("mid_run") {
        next.insert("cadence", Value::from("mid_run"));
    }
    if let Some(n) = draft.get("midRunEveryToolCalls").and_then(Value::as_i64)
        && (1..=64).contains(&n)
        && n != DEFAULT_MID_RUN_EVERY_TOOL_CALLS
    {
        next.insert("midRunEveryToolCalls", Value::from(n));
    }
    if draft.get("lspPrepass").and_then(Value::as_bool) == Some(false) {
        next.insert("lspPrepass", Value::Bool(false));
    }
    if draft.get("failClosedOnError").and_then(Value::as_bool) == Some(true) {
        next.insert("failClosedOnError", Value::Bool(true));
    }
    (!next.is_empty()).then_some(Value::Object(next))
}
