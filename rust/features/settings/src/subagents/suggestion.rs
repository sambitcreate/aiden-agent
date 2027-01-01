//! "Suggest refinement" in an agent's sheet: a model is asked, so its answer comes later.

use aiden_ui::components::button::{Button, Size, Variant};
use rune::{El, Tx};

use super::{SubagentAgentItem, SubagentRefinementView, error_message};
use crate::Look;
use crate::host::SettingsHost;

/// Evidence-backed refinement proposal awaiting review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentRefinementProposal {
    pub agent_name: String,
    pub scope_key: String,
    pub current_text: Option<String>,
    pub proposed_text: String,
    pub rationale: String,
    pub run_count: usize,
    pub model_label: String,
}

/// The suggestion asked for in `agent_id`'s sheet came, or failed. A sheet closed meanwhile has no use for it.
pub fn refinement_suggested<H: SettingsHost + ?Sized>(
    host: &mut H,
    agent_id: &str,
    answer: Result<SubagentRefinementProposal, String>,
) {
    let ui = &mut host.settings_ui_mut().subagents;
    let waits = ui.refinement_suggesting.take_if(|asked| asked == agent_id).is_some()
        && ui.inspecting_agent_id.as_deref() == Some(agent_id);
    match answer {
        Ok(proposal) if waits => ui.refinement_proposal = Some(proposal),
        Ok(_) => {}
        Err(err) => host.toast_error(&error_message(&err, "Could not generate a refinement suggestion."), None),
    }
}

/// The button that asks, and says so while it waits (`suggesting`).
pub(super) fn button<H: SettingsHost + 'static>(
    host: &H,
    agent: &SubagentAgentItem,
    refinement: &SubagentRefinementView,
    scope_key: &str,
    look: &Look,
) -> El {
    let (name, scope, id) = (agent.name.clone(), scope_key.to_owned(), agent.id.clone());
    let suggesting = host.settings_ui().subagents.refinement_suggesting.as_deref() == Some(&*agent.id);
    let label = if suggesting { "Suggesting…" } else { "Suggest refinement from recent runs…" };
    Button::new("agent-refinement-suggest", label)
        .variant(Variant::Filled)
        .size(Size::Small)
        .disabled(suggesting || !refinement.enabled || refinement.recent_run_count == 0)
        .on_press(move |h: &mut H, _tx: &mut Tx| {
            h.settings_ui_mut().subagents.refinement_suggesting = Some(id.clone());
            if let Some(answer) = h.subagent_refinement_suggest(&name, &scope) {
                refinement_suggested(h, &id, answer);
            }
        })
        .build(&look.p, &look.t)
}
