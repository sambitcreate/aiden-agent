//! How much a turn's model thinks: what `createAgentSession` of Pi's coding agent does with the
//! `thinkingLevel` that `packages/cli/src/daemon-chats.ts` hands it, and what it leaves in the
//! chat's session.

use std::path::Path;

use aiden_agent_runtime::journal::JournalSession;
use aiden_agent_runtime::session::{EntryKind, SessionPort as _};
use aiden_json::{Value, json};
use aiden_pi_ai::models::clamp_thinking_level;
use aiden_pi_ai::types::Model;

use super::{model_settings_key, read_json_optional};

/// Pi's `DEFAULT_THINKING_LEVEL`.
const DEFAULT_THINKING_LEVEL: &str = "medium";

/// Where the session of a chat keeps Pi's `thinking_level_change`, as a session converted from Pi's
/// older format does.
const LEVEL_CHANGE: &str = "aiden.pi-legacy.thinking_level_change";

/// The level of one turn, moved to one the model has: the one that was asked for, else the chat's last
/// one, else for a new chat the profile's for this model, else its default for every model. `None` when
/// it does not think. A level the chat did not have yet is recorded in `session`.
pub(super) async fn turn_thinking_level(
    agent_dir: &Path,
    session: &JournalSession,
    model: &Model,
    asked: Option<&str>,
) -> Result<Option<String>, String> {
    let recorded = session.branch().await.map_err(|error| error.0)?.iter().rev().find_map(|entry| match &entry.kind {
        EntryKind::Custom { custom_type, data } if custom_type == LEVEL_CHANGE => {
            data.get("thinkingLevel").and_then(Value::as_str).map(str::to_owned)
        }
        _ => None,
    });
    let begun = !session.build_context().await.map_err(|error| error.0)?.messages.is_empty();
    let level = match (asked.filter(|level| !level.is_empty()), recorded.as_deref()) {
        (Some(level), _) => clamp_thinking_level(model, level),
        (None, Some(level)) if begun => clamp_thinking_level(model, level),
        _ => clamp_thinking_level(model, &profile_level(agent_dir, model, begun)),
    };
    // A level this model lacks stays the chat's own, for a model that has it (`_recordThinkingLevel`).
    if recorded.as_deref().is_none_or(|recorded| clamp_thinking_level(model, recorded) != level) {
        let change = json!({ "type": "thinking_level_change", "thinkingLevel": level });
        session.append_custom_entry(LEVEL_CHANGE, change).await.map_err(|error| error.0)?;
    }
    Ok((level != "off").then(|| level.to_owned()))
}

/// What the profile says for `model`. A chat that has `begun` without a level takes the default for every
/// model.
fn profile_level(agent_dir: &Path, model: &Model, begun: bool) -> String {
    let settings = read_json_optional(&agent_dir.join("settings.json")).ok().flatten().unwrap_or(Value::Null);
    let own = settings.get("modelThinkingLevels").and_then(|all| all.get(&model_settings_key(model)));
    own.filter(|_| !begun)
        .and_then(Value::as_str)
        .filter(|level| !level.is_empty())
        .or_else(|| settings.get("defaultThinkingLevel").and_then(Value::as_str))
        .unwrap_or(DEFAULT_THINKING_LEVEL)
        .to_owned()
}
