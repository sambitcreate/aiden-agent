//! A helper that waits for an answer of the person reads as waiting on them, not as working
//! (`shownSubagentViews`, chat-pane.tsx:1591-1597, and `resolveShownLiveSubagents`,
//! message-list.tsx:448-461).

use aiden_subagents::wire::SubagentRunSnapshot;
use aiden_transcript_core::subagent_helper_chat::{
    PendingSubagentEscalation, SubagentHelperPeer, with_subagent_approval_wait_snapshots,
    with_subagent_approval_wait_views,
};
use aiden_transcript_core::subagent_view::SubagentRunView;

use crate::app::App;

fn escalations(s: &App) -> Vec<PendingSubagentEscalation> {
    let open = s.subagents_ui.escalations.iter();
    open.map(|e| PendingSubagentEscalation { run_id: e.run_id.clone(), activity: e.activity.clone() }).collect()
}

pub(super) fn shown_views(s: &App, views: Vec<SubagentRunView>) -> Vec<SubagentRunView> {
    let approvals = &s.subagents_ui.helper_store.state().approvals;
    with_subagent_approval_wait_views(&views, approvals, &escalations(s)).into_owned()
}

pub(super) fn shown_runs(s: &App, runs: Vec<SubagentRunSnapshot>) -> Vec<SubagentRunSnapshot> {
    let approvals = &s.subagents_ui.helper_store.state().approvals;
    let pending = escalations(s);
    if runs.is_empty() || (approvals.is_empty() && pending.is_empty()) {
        return runs;
    }
    let views = s.open_chat_subagent_views();
    let helpers: Vec<SubagentHelperPeer> =
        views.iter().filter_map(|view| view.snapshot.as_ref().map(SubagentHelperPeer::from_snapshot)).collect();
    with_subagent_approval_wait_snapshots(&runs, approvals, Some(&helpers), &pending).into_owned()
}
