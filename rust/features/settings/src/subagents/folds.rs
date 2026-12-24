//! The Subagents pages' `SettingsDisclosure defaultOpen` groups. A group that opened by itself stays
//! open once its reason is gone, so a change made inside it never folds it shut.

use aiden_json::{Object, Value};

use super::{SubagentAgentItem, approved_custom_agents, current_subagent_models, effective_scope, override_stats};
use crate::host::SettingsHost;

/// Whether each group of the Models page opens by itself.
pub(super) struct ModelFolds {
    pub roles: bool,
    pub allowed: bool,
    pub advanced: bool,
}

impl ModelFolds {
    pub(super) fn of(current: &Object, approved_custom: &[SubagentAgentItem]) -> Self {
        let (mode, _, strict) = effective_scope(current);
        let turned_off = |key: &str| current.get(key).and_then(Value::as_bool) == Some(false);
        let aliases = current.get("modelResponseAliases").and_then(Value::as_object);
        Self {
            roles: override_stats(current, approved_custom).0 > 0,
            allowed: mode == "selected" || strict,
            advanced: turned_off("verifyResponseModel")
                || turned_off("autoResumeOnReopen")
                || aliases.is_some_and(|aliases| aliases.iter().next().is_some()),
        }
    }
}

/// Records which groups are open by themselves; call it before a change that may end the reason.
pub(crate) fn keep_open(host: &mut dyn SettingsHost) {
    let models = ModelFolds::of(&current_subagent_models(host), &approved_custom_agents(host));
    let guidance = crate::subagents_watchdog::guidance_opens(host);
    let ui = &mut host.settings_ui_mut().subagents;
    ui.roles_fold.sync_default(models.roles, false);
    ui.allowed_fold.sync_default(models.allowed, false);
    ui.advanced_fold.sync_default(models.advanced, false);
    ui.guidance_fold.sync_default(guidance, false);
}
