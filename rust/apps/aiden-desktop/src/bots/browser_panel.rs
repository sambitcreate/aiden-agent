//! A Bot's own browser in its panel: the app's one browser panel in its Bot variant, live while the
//! panel shows it (`BotBrowserTab`, `bot-browser-tab.tsx:103-120`). What the person had in their
//! chat's browser waits meanwhile and comes back with the chat.

use aiden_browser::types::BrowserState;
use aiden_feature_browser::BrowserUiState;

use crate::app::App;

/// The Bot's browser the panel shows, and the chat's browser that waits for it.
#[derive(Debug, Clone)]
pub struct BotBrowserPanel {
    workspace_id: String,
    chat_ui: BrowserUiState,
    chat_state: Option<BrowserState>,
}

impl App {
    /// The Bot's browser workspace, while its panel shows that browser.
    pub(crate) fn bot_browser_workspace(&self) -> Option<&str> {
        self.browser.bot_panel.as_ref().map(|panel| panel.workspace_id.as_str())
    }

    /// The browser panel is the open Bot's while its Browser view is on screen, else the chat's.
    pub(crate) fn follow_bot_browser(&mut self) {
        let shown = crate::bots::side_panel::shown_browser(self).map(str::to_owned);
        if shown.as_deref() == self.bot_browser_workspace() {
            return;
        }
        if let Some(left) = self.browser.bot_panel.take() {
            self.services.browser.hide_all(&left.workspace_id);
            self.browser.ui = left.chat_ui;
            self.browser.strip_state = left.chat_state;
            if self.browser.strip_state.is_some() {
                let now = self.services.browser.get_state(&self.active_browser_workspace_id());
                self.accept_browser_snapshot(now);
            }
        }
        if let Some(workspace_id) = shown {
            let chat_ui = std::mem::take(&mut self.browser.ui);
            let chat_state = self.browser.strip_state.take();
            let now = self.services.browser.get_state(&workspace_id);
            self.browser.bot_panel = Some(BotBrowserPanel { workspace_id, chat_ui, chat_state });
            self.accept_browser_snapshot(now);
            self.present_bot_page();
        }
    }

    /// Shows the Bot's active page in the panel; `false` when the panel is the chat's.
    pub(crate) fn present_bot_page(&mut self) -> bool {
        let Some(workspace_id) = self.bot_browser_workspace().map(str::to_owned) else { return false };
        if let Some(tab) = self.visible_browser_active_tab() {
            let shown = self.services.browser.present_tab(&workspace_id, &tab.id, true, None, None);
            self.accept_browser_snapshot(shown.state);
            self.pump_browser_frames();
        }
        true
    }
}
