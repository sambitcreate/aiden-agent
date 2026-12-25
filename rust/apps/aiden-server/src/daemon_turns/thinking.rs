//! How much a turn's model thinks: what `createAgentSession` of Pi's coding agent does with the
//! `thinkingLevel` that `packages/cli/src/daemon-chats.ts` hands it.

use std::path::Path;

use aiden_json::Value;
use aiden_pi_ai::models::clamp_thinking_level;
use aiden_pi_ai::types::Model;

use super::{model_settings_key, read_json_optional};

/// Pi's `DEFAULT_THINKING_LEVEL`.
const DEFAULT_THINKING_LEVEL: &str = "medium";

/// The level of one turn: the one that was asked for, else the profile's for this model, else its
/// default for every model, moved to one the model has. `None` when it does not think.
pub(super) fn turn_thinking_level(agent_dir: &Path, model: &Model, asked: Option<&str>) -> Option<String> {
    let level = match asked.filter(|level| !level.is_empty()) {
        Some(level) => clamp_thinking_level(model, level),
        None => {
            let settings = read_json_optional(&agent_dir.join("settings.json")).ok().flatten();
            let saved = settings.as_ref().and_then(|settings| {
                let own = settings.get("modelThinkingLevels").and_then(|all| all.get(&model_settings_key(model)));
                own.and_then(Value::as_str)
                    .filter(|level| !level.is_empty())
                    .or_else(|| settings.get("defaultThinkingLevel").and_then(Value::as_str))
            });
            clamp_thinking_level(model, saved.unwrap_or(DEFAULT_THINKING_LEVEL))
        }
    };
    (level != "off").then(|| level.to_owned())
}
