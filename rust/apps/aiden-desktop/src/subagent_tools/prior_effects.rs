//! `findPriorUnknownEffect` (`subagent-foreground-persistence-v2.ts`): whether a helper's exact
//! connector call was sent before with no answer, so its next card can warn that the action may
//! already have happened.

use std::sync::Arc;

use aiden_subagent_tools::mcp::mutation::{FindPriorUnknownFn, PriorUnknownSubagentMcpMutationQueryV2};
use aiden_subagents::effect_v2::{DurableSubagentEffectKindV2, DurableSubagentEffectStateV2, DurableSubagentEffectV2};
use aiden_subagents::run_store_v2::SubagentRunStoreV2;

/// Looks the call up among the chat's saved effects. A store that cannot be read refuses the call,
/// as in main: a card must not leave the warning out.
pub(super) fn find_prior_unknown_mutation(store: Option<Arc<SubagentRunStoreV2>>) -> FindPriorUnknownFn {
    Arc::new(move |query| {
        let store = store.clone();
        Box::pin(async move {
            let Some(store) = store else { return Ok(false) };
            let effects = store.list_effects_by_chat(&query.chat_id).await.map_err(|error| error.to_string())?;
            Ok(effects.iter().any(|effect| is_same_unanswered_call(effect, &query)))
        })
    })
}

fn is_same_unanswered_call(effect: &DurableSubagentEffectV2, query: &PriorUnknownSubagentMcpMutationQueryV2) -> bool {
    effect.state == DurableSubagentEffectStateV2::Unknown
        && effect.effect_kind == DurableSubagentEffectKindV2::McpMutation
        && effect.run_id == query.run_id
        && effect.chat_id == query.chat_id
        && effect.child_id == query.child_id
        && effect.tool_name == query.agent_tool_name
        && effect.argument_digest == query.argument_digest
        && effect.effect_digest == query.effect_digest
}
