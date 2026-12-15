//! Bot Browser tab & panel integration (`renderer/main/bots/bot-browser-tab.test.tsx`).

use std::collections::HashSet;

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, col, el, row, text};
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

/// History item (shown in workspace browsers, NEVER in an empty Bot browser).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserHistoryEntry {
    pub url: String,
    pub title: String,
    pub visited_at: i64,
}

/// Browser panel variant: full workspace browser vs stripped-down Bot browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BrowserPanelVariant {
    #[default]
    Workspace,
    Bot,
}

/// Browser menu items enabled for a variant (`bot-browser-tab.test.tsx:124-158`).
pub fn browser_menu_items(variant: BrowserPanelVariant) -> Vec<&'static str> {
    match variant {
        BrowserPanelVariant::Workspace => vec![
            "Hard reload",
            "Open in system browser",
            "Open DevTools",
            "Capture screenshot",
            "Record browser",
            "Float browser over chat",
            "Open separate preview window",
            "Clear cookies",
            "Browser settings",
        ],
        BrowserPanelVariant::Bot => vec!["Hard reload", "Open in system browser"],
    }
}

/// State machine for the Bot panel's Browser tab visibility, held-tab auto-reveal,
/// focus preservation, and popup menu dismissal on tab switch.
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
    pub history: Vec<BrowserHistoryEntry>,
    pub menu_open: bool,
    pub menu_generation: u64,
    pub dismissed_menu_count: usize,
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
            history: Vec::new(),
            menu_open: false,
            menu_generation: 0,
            dismissed_menu_count: 0,
            seen_held_tabs: HashSet::new(),
            focus_moved_to_panel: false,
        }
    }

    pub fn active_browser_tab(&self) -> Option<&BotBrowserTabInfo> {
        let id = self.active_browser_tab_id.as_deref()?;
        self.tabs.iter().find(|t| t.id == id)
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
        let tab_switched = self.active_browser_tab_id != active_tab_id;
        self.tabs = tabs;
        self.active_browser_tab_id = active_tab_id.or_else(|| self.tabs.first().map(|t| t.id.clone()));

        if tab_switched && self.menu_open {
            self.menu_open = false;
            self.menu_generation += 1;
            self.dismissed_menu_count += 1;
        }

        // Saved Browser tab comes back once there is a tab to show.
        if !self.tabs.is_empty() && self.saved_tab == BotPanelTab::Browser && !self.browser_revealed {
            self.browser_revealed = true;
            self.active_tab = BotPanelTab::Browser;
        }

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

    pub fn open_menu(&mut self) -> u64 {
        self.menu_open = true;
        self.menu_generation += 1;
        self.menu_generation
    }

    /// Returns `true` only if the delayed menu choice still belongs to the open menu generation.
    pub fn accept_menu_choice(&mut self, generation: u64) -> bool {
        if !self.menu_open || self.menu_generation != generation {
            return false;
        }
        self.menu_open = false;
        true
    }
}

/// Renders the browser panel view for either `Workspace` or `Bot` variant (`bot-browser-tab.test.tsx`).
pub fn bot_browser_panel<S: 'static>(
    state: &BotBrowserTabState,
    variant: BrowserPanelVariant,
    on_back: crate::SimpleCallback<S>,
    on_toggle_menu: crate::SimpleCallback<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut root = col().key("bot-browser-panel").gap(8.0);
    if variant == BrowserPanelVariant::Bot {
        let cb = on_back;
        root = root.child(
            row()
                .items_center()
                .gap(8.0)
                .child(
                    Button::new("bot-browser-back", format!("Back to {}", state.bot_name))
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cb(s))
                        .build(p, t),
                )
                .child(text("Browser").font(t.strong).color(p.text)),
        );
    }

    let mut toolbar = row().items_center().gap(6.0);
    if variant == BrowserPanelVariant::Workspace {
        toolbar = toolbar
            .child(Button::<S>::new("bp-profile", "Choose browser profile").size(Size::Small).build(p, t))
            .child(Button::<S>::new("bp-grab", "Grab element").size(Size::Small).build(p, t))
            .child(Button::<S>::new("bp-annotate", "Annotate").size(Size::Small).build(p, t));
    }
    let cb_menu = on_toggle_menu;
    toolbar = toolbar.child(
        Button::new("bp-menu", "Browser menu")
            .size(Size::Small)
            .expanded(state.menu_open)
            .on_press(move |s: &mut S, _tx| cb_menu(s))
            .build(p, t),
    );
    root = root.child(toolbar);

    if state.tabs.is_empty() {
        match variant {
            BrowserPanelVariant::Bot => {
                root = root.child(
                    text(format!("{} opens pages here, with its own sign-ins.", state.bot_name))
                        .font(t.small)
                        .color(p.text2),
                );
            }
            BrowserPanelVariant::Workspace => {
                for entry in &state.history {
                    root = root.child(text(entry.title.clone()).font(t.small).color(p.text2));
                }
            }
        }
        return root;
    }

    let mut tabs_row = row().role("tablist").gap(4.0);
    for tab in &state.tabs {
        let selected = state.active_browser_tab_id.as_deref() == Some(tab.id.as_str());
        tabs_row = tabs_row.child(
            el().key(format!("bp-tab-{}", tab.id))
                .role("tab")
                .label(tab.title.clone())
                .focus_selected(selected)
                .child(text(tab.title.clone()).font(t.small).color(p.text)),
        );
    }
    root = root.child(tabs_row);

    if let Some(active) = state.active_browser_tab() {
        if active.agent_controlling && variant == BrowserPanelVariant::Bot {
            root = root.child(text(format!("{} is using this browser", state.bot_name)).font(t.small).color(p.text2));
        }
        if active.held_for_person.is_some() && variant == BrowserPanelVariant::Bot {
            root = root.child(
                el().key("bp-held-notice").role("status").child(
                    text(format!("This tab is yours: sign in, then choose I’m done on {}’s card.", state.bot_name))
                        .font(t.small)
                        .color(p.text),
                ),
            );
        }
    }

    root
}

/// Renders the Activity overview's Browser card when the Bot's browser has open tabs
/// (`BotPanelOverview` → `BrowserOverviewSection`).
pub fn bot_browser_activity_card<S: 'static>(
    bot_id: &str,
    bot_name: &str,
    browser_shown: bool,
    on_open: crate::SimpleCallback<S>,
    p: &Pal,
    t: &Type,
) -> El {
    if !browser_shown {
        return el();
    }
    let title = format!("{bot_name}’s browser");
    el().key(format!("bot-browser-card-{bot_id}"))
        .role("button")
        .label(title.clone())
        .focusable(true)
        .on_press(move |s: &mut S| on_open(s))
        .child(text(title).font(t.regular).color(p.text))
        .child(text("Open browser view".to_owned()).font(t.small).color(p.text2))
}

impl BotBrowserTabState {
    /// True when the Bot's browser has at least one open tab, as the Activity overview checks.
    pub fn browser_shown(&self) -> bool {
        !self.tabs.is_empty()
    }
}

/// Renders the Activity overview's Browser card for a bot.
pub fn bot_browser_activity_card_for<S: 'static>(
    bot_id: &str,
    state: &BotBrowserTabState,
    on_open: crate::SimpleCallback<S>,
    p: &Pal,
    t: &Type,
) -> El {
    bot_browser_activity_card(bot_id, &state.bot_name, state.browser_shown(), on_open, p, t)
}
