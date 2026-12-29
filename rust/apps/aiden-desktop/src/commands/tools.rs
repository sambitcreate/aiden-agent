//! `tools.*`: the Environment panel's tabs, as the chat header's own buttons open them
//! (`WorkspaceToolbar` in `chat-top-bar.tsx`).

use aiden_kernel::CommandHandler;
use aiden_keymap::CommandId;
use aiden_shell::host::TopBarToolTab;
use aiden_shell::top_bar::tool_available;
use rune::Tx;

use super::on_chat_page;
use crate::app::App;
use crate::environment_ui::EnvironmentTab;

macro_rules! tools {
    ($($id:ident => $tab:ident),* $(,)?) => {
        vec![$(
            CommandHandler::new(CommandId::$id, |s: &mut App, tx: &mut Tx| {
                s.show_environment_tools(TopBarToolTab::$tab, None, None, tx);
            })
            .enabled_when(|s| ready(s, TopBarToolTab::$tab))
        ),*]
    };
}

pub(super) fn handlers() -> Vec<CommandHandler<App>> {
    let mut out = tools![
        ToolsReview => Review,
        ToolsFiles => Files,
        ToolsBrowser => Browser,
        ToolsDevices => Devices,
        ToolsContext => Context,
    ];
    out.push(
        CommandHandler::new(CommandId::ToolsSubagents, |s: &mut App, tx| s.open_subagents_panel(None, None, tx))
            .enabled_when(|s| ready(s, TopBarToolTab::Subagents)),
    );
    out.push(
        CommandHandler::new(CommandId::ToolsArtifacts, |s: &mut App, tx| {
            s.open_environment_tab(EnvironmentTab::Artifacts, tx);
        })
        .enabled_when(|s| {
            // The tab needs what the Context tab needs: a workspace.
            ready(s, TopBarToolTab::Context) && s.artifacts_tab.launcher_offers_artifacts()
        }),
    );
    out
}

/// `commandReady`: the tool exists here, and no Git work holds the panel.
fn ready(s: &App, tab: TopBarToolTab) -> bool {
    on_chat_page(s) && s.top_bar_tools().is_some_and(|tools| tool_available(&tools, tab) && !tools.git_busy)
}
