//! Environment Subagents panel (`renderer/components/subagents-panel.tsx` and
//! `subagent-roster.tsx`): the roster tree with Active and Done groups, workflow pipelines with
//! their lanes and stages, and the compact detail navigation. The selected run's detail and its
//! helper chat with a saved conversation is the host's ([`panel::SubagentsPanelHost`]); the
//! summary detail ([`detail`]) and its `CopyButton` ([`copy`]) are here.

pub mod announcer;
pub mod copy;
pub mod detail;
pub mod helper_chat;
pub mod panel;
pub mod panel_state;

pub use panel::{
    ENVIRONMENT_SUBAGENTS_PANEL_KEY, SubagentsPanelHost, SubagentsPanelProps, roster_row_key, roster_toggle_key,
    standby, view,
};
