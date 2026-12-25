//! One turn's app tools: where they work, and what its cards pinned (`pinnedGitApprovals`,
//! `pinnedStudioApprovals` and `turnToolRefusals`, which main keeps per generation).

use std::sync::Arc;

use aiden_chat_orchestration::app_tools::{self, terminal_panel};
use aiden_tools::seam::{ToolError, ToolSpec};

use super::pins::Pins;
use super::ports::{GitPin, StudioPin};

/// `DESKTOP_ONLY_APP_TOOL_NAMES`: declared on every turn, so its prompt prefix stays the same, and
/// refused where no one sits at this computer's own window.
pub const DESKTOP_ONLY_TOOL_NAMES: [&str; 12] = [
    app_tools::app_window::TOOL_NAME,
    app_tools::terminal_panel::TOOL_NAME,
    app_tools::studio::TOOL_NAME,
    app_tools::mcp::TOOL_NAME,
    app_tools::providers::TOOL_NAME,
    app_tools::chats::TOOL_NAME,
    app_tools::workspaces::TOOL_NAME,
    app_tools::bots::TOOL_NAME,
    app_tools::skill::TOOL_NAME,
    app_tools::automation::TOOL_NAME,
    app_tools::voice::TOOL_NAME,
    app_tools::system::TOOL_NAME,
];

/// The turn's tools hold it, so what its cards pinned goes with the turn.
#[derive(Default)]
pub struct AppTurn {
    /// Someone at one of this computer's own windows asked.
    pub on_this_computer: bool,
    /// They asked in Quick Chat, which shows no terminals.
    pub quick_chat: bool,
    pub git: Pins<GitPin>,
    pub studio: Pins<StudioPin>,
}

impl AppTurn {
    /// Why this turn cannot run `tool_name`, though it declares it.
    pub fn refusal(&self, tool_name: &str) -> Option<String> {
        if !self.on_this_computer && DESKTOP_ONLY_TOOL_NAMES.contains(&tool_name) {
            return Some(format!("{tool_name} is only available in an attended desktop Aiden window."));
        }
        (self.quick_chat && tool_name == terminal_panel::TOOL_NAME)
            .then(|| "Terminal panel is only available in the main Aiden window.".to_owned())
    }

    /// Leaves a tool this turn cannot run declared as it is, and has it answer why. The turn says
    /// so before hooks and cards already (`ToolCatalog::call_refusal`); nothing gets past this one.
    pub fn guard(self: &Arc<Self>, spec: &mut ToolSpec) {
        if self.refusal(&spec.name).is_some() {
            let (turn, name) = (Arc::clone(self), spec.name.clone());
            spec.execute = Arc::new(move |_, _| Err(ToolError::new(turn.refusal(&name).unwrap_or_default())));
        }
    }
}
