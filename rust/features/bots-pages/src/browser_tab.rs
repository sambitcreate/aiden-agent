//! Bot Browser tab & panel integration (`renderer/main/bots/bot-browser-tab.test.tsx`).

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

/// Active tab/subview in the Bot side panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotPanelTab {
    #[default]
    Activity,
    Library,
    Settings,
    Browser,
    Computer,
    Routines,
    Memory,
}

impl BotPanelTab {
    pub fn label(self) -> &'static str {
        match self {
            Self::Activity => "Activity",
            Self::Library => "Library",
            Self::Settings => "Settings",
            Self::Browser => "Browser",
            Self::Computer => "Computer",
            Self::Routines => "Routines",
            Self::Memory => "Memory",
        }
    }
}

/// Reason a Bot browser tab is held for the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTabHold {
    pub reason: String,
}

/// One browser tab in the Bot's browser (`BrowserTab`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotBrowserTabInfo {
    pub id: String,
    pub workspace_id: String,
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub agent_controlling: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_for_person: Option<BrowserTabHold>,
}

/// State machine for the Bot panel's Browser tab visibility, held-tab auto-reveal,
/// and focus preservation.
#[derive(Debug, Clone)]
pub struct BotBrowserTabState {
    pub bot_name: String,
    pub workspace_id: String,
    pub panel_open: bool,
    pub saved_tab: BotPanelTab,
    pub active_tab: BotPanelTab,
    pub browser_revealed: bool,
    pub tabs: Vec<BotBrowserTabInfo>,
    pub active_browser_tab_id: Option<String>,
    pub seen_held_tabs: HashSet<String>,
    pub focus_moved_to_panel: bool,
}

impl BotBrowserTabState {
    pub fn new(
        bot_name: impl Into<String>,
        workspace_id: impl Into<String>,
        panel_open: bool,
        saved_tab: BotPanelTab,
    ) -> Self {
        let active_tab = if saved_tab == BotPanelTab::Browser { BotPanelTab::Activity } else { saved_tab };
        Self {
            bot_name: bot_name.into(),
            workspace_id: workspace_id.into(),
            panel_open,
            saved_tab,
            active_tab,
            browser_revealed: false,
            tabs: Vec::new(),
            active_browser_tab_id: None,
            seen_held_tabs: HashSet::new(),
            focus_moved_to_panel: false,
        }
    }

    /// Applies a `browser:event` state update for `workspace_id`.
    pub fn on_browser_state(
        &mut self,
        workspace_id: &str,
        tabs: Vec<BotBrowserTabInfo>,
        active_tab_id: Option<String>,
    ) {
        if workspace_id != self.workspace_id {
            return;
        }
        self.tabs = tabs;
        self.active_browser_tab_id = active_tab_id.or_else(|| self.tabs.first().map(|t| t.id.clone()));

        // Saved Browser tab comes back once there is a tab to show.
        if !self.tabs.is_empty() && self.saved_tab == BotPanelTab::Browser && !self.browser_revealed {
            self.browser_revealed = true;
            self.active_tab = BotPanelTab::Browser;
        }

        // A hold that ended is forgotten: the same tab held again for another sign-in shows again.
        self.seen_held_tabs.retain(|id| self.tabs.iter().any(|tab| tab.id == *id && tab.held_for_person.is_some()));
        // A newly held sign-in tab opens the Browser view once (never pulls back on reload/focus).
        for tab in &self.tabs {
            if tab.held_for_person.is_some() && !self.seen_held_tabs.contains(&tab.id) {
                self.seen_held_tabs.insert(tab.id.clone());
                self.panel_open = true;
                self.browser_revealed = true;
                self.active_tab = BotPanelTab::Browser;
                self.focus_moved_to_panel = false;
            }
        }
    }

    /// Handles `browser:event` `{ type: "show", workspaceId, tabId }`.
    /// Reveals the Browser tab without stealing focus from the composer.
    pub fn on_browser_show(&mut self, workspace_id: &str, tab_id: &str) {
        if workspace_id != self.workspace_id {
            return;
        }
        self.panel_open = true;
        self.browser_revealed = true;
        self.active_tab = BotPanelTab::Browser;
        self.active_browser_tab_id = Some(tab_id.to_owned());
        self.focus_moved_to_panel = false;
    }

    /// Called when the person explicitly clicks "Take control to sign in" on a sign-in card.
    /// Focus follows the person into the Browser tab's Back button.
    pub fn on_person_open_sign_in(&mut self) {
        self.panel_open = true;
        self.browser_revealed = true;
        self.active_tab = BotPanelTab::Browser;
        self.focus_moved_to_panel = true;
    }

    pub fn back_to_activity(&mut self) {
        self.active_tab = BotPanelTab::Activity;
    }

    /// True when the Bot's browser has at least one open tab, as the Activity overview checks.
    pub fn browser_shown(&self) -> bool {
        !self.tabs.is_empty()
    }
}
