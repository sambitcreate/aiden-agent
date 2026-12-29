//! The model a background helper runs on (`launchResolvedTasks`, `subagent-background-bridge.ts:566-586`).

use std::sync::Arc;

use aiden_subagent_tools::background::launch::ResolvedSubagentModelRuntime;
use aiden_subagents::contracts::SubagentTaskRequest;
use aiden_subagents::eligibility::is_acp_harness_provider;
use aiden_subagents::model_selection::is_generation_thinking_level;
use aiden_subagents::supervisor::{ResolvedSupervisorChildModel, SupervisorModelSelector};
use aiden_subagents::wire::{SubagentModelSelectionSource, SubagentRunSnapshotV2};
use tokio_util::sync::CancellationToken;

use super::DesktopSubagentRuntime;
use super::{chat_meta_str, resolve_model_runtime_on};
use crate::subagent_model_policy::DesktopSubagentModelSelector;

/// What the turn's policy picked for one task (`resolvedModel`).
pub(super) struct ChosenModel {
    pub runtime: ResolvedSubagentModelRuntime,
    pub thinking_level: String,
    pub source: SubagentModelSelectionSource,
}

/// `selectChildModel(task)` of the chat's turn. `None` without a policy, which leaves the turn's own
/// model and refuses a task that asks for another.
pub(super) async fn background_child_model(
    runtime: &DesktopSubagentRuntime,
    chat_id: &str,
    task: &SubagentTaskRequest,
) -> Result<Option<ChosenModel>, String> {
    let Some(binding) = runtime.model_policies.get(chat_id) else {
        if task.model.is_some() || task.effort.is_some() {
            return Err("Subagent model and effort overrides are not available for this response; omit them to use the current model.".to_owned());
        }
        return Ok(None);
    };
    let resolver = Arc::clone(&binding.resolver);
    let selector = DesktopSubagentModelSelector { resolver, signal: CancellationToken::new() };
    let model = selector.select(task.clone()).await?;
    if is_acp_harness_provider(&model.provider_id) {
        return Err("ACP harness providers cannot run background subagents.".to_owned());
    }
    Ok(Some(ChosenModel {
        runtime: resolve_model_runtime_on(runtime, &model.provider_id, &model.model_id)?,
        thinking_level: model.thinking_level,
        source: model.selection_source,
    }))
}

/// `resolvedModel?.selection.effort ?? input.thinkingLevel`: the parent turn's level.
pub(super) fn child_thinking(runtime: &DesktopSubagentRuntime, chat_id: &str, chosen: Option<&ChosenModel>) -> String {
    if let Some(chosen) = chosen {
        return chosen.thinking_level.clone();
    }
    let meta = runtime.chats.get_meta(chat_id).ok().flatten();
    meta.and_then(|meta| chat_meta_str(&meta, "thinkingLevel"))
        .filter(|level| is_generation_thinking_level(level))
        .unwrap_or_else(|| "medium".to_owned())
}

/// The model a saved run was started with.
pub(super) fn background_child(snapshot: &SubagentRunSnapshotV2, thinking_level: &str) -> ResolvedSupervisorChildModel {
    ResolvedSupervisorChildModel {
        provider_id: snapshot.provider_id.clone().unwrap_or_default(),
        model_id: snapshot.model_id.clone(),
        thinking_level: thinking_level.to_owned(),
        selection_source: snapshot.model_selection.unwrap_or(SubagentModelSelectionSource::Inherited),
        context_window: None,
    }
}
