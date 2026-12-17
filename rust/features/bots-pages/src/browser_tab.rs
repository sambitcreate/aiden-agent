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
    /// The tab's history has a page to go back to.
    #[serde(default)]
    pub can_go_back: bool,
    /// The tab's history has a page to go forward to.
    #[serde(default)]
    pub can_go_forward: bool,
    /// The page is still loading, so Reload is Stop loading.
    #[serde(default)]
    pub loading: bool,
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

/// Actions emitted by the Bot browser panel toolbar and tab strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotBrowserToolbarAction {
    /// Navigate back to the Bot's Activity tab.
    BackToActivity,
    /// Toggle the Browser popup menu.
    ToggleMenu,
    /// Navigate back in the active browser tab's history.
    GoBack { tab_id: String },
    /// Navigate forward in the active browser tab's history.
    GoForward { tab_id: String },
    /// Reload the active browser tab (`ignore_cache: true` for Hard reload).
    Reload { tab_id: String, ignore_cache: bool },
    /// Stop loading the active browser tab.
    Stop { tab_id: String },
    /// Open the active browser tab's URL in the system browser.
    OpenExternal { tab_id: String, url: String },
    /// Switch to a browser tab.
    SelectTab { tab_id: String },
    /// Close a browser tab.
    CloseTab { tab_id: String },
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

    /// Applies one toolbar or tab-strip action to the local browser panel state.
    ///
    /// Hosts should call this alongside dispatching the corresponding command to the live browser
    /// service (e.g. `back`, `forward`, `reload`, `open_external`, `close`).
    pub fn apply_toolbar_action(&mut self, action: &BotBrowserToolbarAction) {
        match action {
            BotBrowserToolbarAction::BackToActivity => self.back_to_activity(),
            BotBrowserToolbarAction::ToggleMenu => {
                if self.menu_open {
                    self.menu_open = false;
                } else {
                    self.open_menu();
                }
            }
            BotBrowserToolbarAction::GoBack { .. }
            | BotBrowserToolbarAction::GoForward { .. }
            | BotBrowserToolbarAction::Reload { .. }
            | BotBrowserToolbarAction::Stop { .. }
            | BotBrowserToolbarAction::OpenExternal { .. } => {
                self.menu_open = false;
            }
            BotBrowserToolbarAction::SelectTab { tab_id } => {
                if self.tabs.iter().any(|t| t.id == *tab_id) {
                    let switched = self.active_browser_tab_id.as_deref() != Some(tab_id.as_str());
                    self.active_browser_tab_id = Some(tab_id.clone());
                    if switched && self.menu_open {
                        self.menu_open = false;
                        self.menu_generation += 1;
                        self.dismissed_menu_count += 1;
                    }
                }
            }
            BotBrowserToolbarAction::CloseTab { tab_id } => {
                let was_active = self.active_browser_tab_id.as_deref() == Some(tab_id.as_str());
                self.tabs.retain(|t| t.id != *tab_id);
                self.seen_held_tabs.remove(tab_id);
                if was_active {
                    self.active_browser_tab_id = self.tabs.first().map(|t| t.id.clone());
                    if self.menu_open {
                        self.menu_open = false;
                        self.menu_generation += 1;
                        self.dismissed_menu_count += 1;
                    }
                }
            }
        }
    }
}

/// Renders the browser panel view for either `Workspace` or `Bot` variant (`bot-browser-tab.test.tsx`).
///
/// Forwards toolbar actions (`BackToActivity`, `ToggleMenu`) to the legacy callbacks. Prefer
/// [`bot_browser_panel_with_actions`] when mounting in `aiden-desktop` so every toolbar and tab
/// action reaches the host.
pub fn bot_browser_panel<S: 'static>(
    state: &BotBrowserTabState,
    variant: BrowserPanelVariant,
    on_back: crate::SimpleCallback<S>,
    on_toggle_menu: crate::SimpleCallback<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let on_action: crate::ActionCallback<S, BotBrowserToolbarAction> =
        std::rc::Rc::new(move |s: &mut S, action: BotBrowserToolbarAction| match action {
            BotBrowserToolbarAction::BackToActivity => on_back(s),
            BotBrowserToolbarAction::ToggleMenu => on_toggle_menu(s),
            _ => {}
        });
    bot_browser_panel_with_actions(state, variant, on_action, p, t)
}

/// Renders the browser panel view with every toolbar button (back, forward, reload or stop,
/// menu items) and tab control (select, close) wired to `on_action`.
pub fn bot_browser_panel_with_actions<S: 'static>(
    state: &BotBrowserTabState,
    variant: BrowserPanelVariant,
    on_action: crate::ActionCallback<S, BotBrowserToolbarAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut root = col().key("bot-browser-panel").gap(8.0);
    if variant == BrowserPanelVariant::Bot {
        let cb = on_action.clone();
        root = root.child(
            row()
                .items_center()
                .gap(8.0)
                .child(
                    Button::new("bot-browser-back", format!("Back to {}", state.bot_name))
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cb(s, BotBrowserToolbarAction::BackToActivity))
                        .build(p, t),
                )
                .child(text("Browser").font(t.strong).color(p.text)),
        );
    }

    let active_tab = state.active_browser_tab();
    let mut toolbar = row().key("bp-toolbar").items_center().gap(6.0);
    if let Some(active) = active_tab {
        let cb_back = on_action.clone();
        let tab_id = active.id.clone();
        toolbar = toolbar.child(
            Button::new("bp-nav-back", "Back")
                .aria_label("Back")
                .icon(&aiden_icons::lucide::ARROW_LEFT)
                .icon_only()
                .size(Size::Small)
                .variant(Variant::Transparent)
                .disabled(!active.can_go_back)
                .on_press(move |s: &mut S, _tx| cb_back(s, BotBrowserToolbarAction::GoBack { tab_id: tab_id.clone() }))
                .build(p, t),
        );
        let cb_fwd = on_action.clone();
        let tab_id = active.id.clone();
        toolbar = toolbar.child(
            Button::new("bp-nav-forward", "Forward")
                .aria_label("Forward")
                .icon(&aiden_icons::lucide::ARROW_RIGHT)
                .icon_only()
                .size(Size::Small)
                .variant(Variant::Transparent)
                .disabled(!active.can_go_forward)
                .on_press(move |s: &mut S, _tx| {
                    cb_fwd(s, BotBrowserToolbarAction::GoForward { tab_id: tab_id.clone() })
                })
                .build(p, t),
        );
        let cb_reload = on_action.clone();
        let loading = active.loading;
        let reload_label = if loading { "Stop loading" } else { "Reload" };
        let tab_id = active.id.clone();
        toolbar = toolbar.child(
            Button::new("bp-nav-reload", reload_label)
                .aria_label(reload_label)
                .icon(if loading { &aiden_icons::lucide::SQUARE } else { &aiden_icons::lucide::ROTATE_CW })
                .icon_only()
                .size(Size::Small)
                .variant(Variant::Transparent)
                .disabled(active.url.is_empty())
                .on_press(move |s: &mut S, _tx| {
                    let tab_id = tab_id.clone();
                    cb_reload(
                        s,
                        if loading {
                            BotBrowserToolbarAction::Stop { tab_id }
                        } else {
                            BotBrowserToolbarAction::Reload { tab_id, ignore_cache: false }
                        },
                    )
                })
                .build(p, t),
        );
    }
    if variant == BrowserPanelVariant::Workspace {
        toolbar = toolbar
            .child(Button::<S>::new("bp-profile", "Choose browser profile").size(Size::Small).build(p, t))
            .child(Button::<S>::new("bp-grab", "Grab element").size(Size::Small).build(p, t))
            .child(Button::<S>::new("bp-annotate", "Annotate").size(Size::Small).build(p, t));
    }
    let cb_menu = on_action.clone();
    toolbar = toolbar.child(
        Button::new("bp-menu", "Browser menu")
            .size(Size::Small)
            .expanded(state.menu_open)
            .on_press(move |s: &mut S, _tx| cb_menu(s, BotBrowserToolbarAction::ToggleMenu))
            .build(p, t),
    );
    root = root.child(toolbar);

    if state.menu_open
        && let Some(active) = active_tab
    {
        let cb_hard = on_action.clone();
        let tab_id = active.id.clone();
        let hard_reload = el()
            .key("bp-menu-hard-reload")
            .role("menuitem")
            .label("Hard reload")
            .focusable(true)
            .on_press(move |s: &mut S| {
                cb_hard(s, BotBrowserToolbarAction::Reload { tab_id: tab_id.clone(), ignore_cache: true })
            })
            .child(text("Hard reload").font(t.small).color(p.text));
        let cb_ext = on_action.clone();
        let tab_id = active.id.clone();
        let url = active.url.clone();
        let open_ext = el()
            .key("bp-menu-open-external")
            .role("menuitem")
            .label("Open in system browser")
            .focusable(true)
            .on_press(move |s: &mut S| {
                cb_ext(s, BotBrowserToolbarAction::OpenExternal { tab_id: tab_id.clone(), url: url.clone() })
            })
            .child(text("Open in system browser").font(t.small).color(p.text));
        root = root.child(
            col().key("bp-menu-popup").role("menu").label("Browser menu").gap(2.0).child(open_ext).child(hard_reload),
        );
    }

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
        let cb_select = on_action.clone();
        let select_id = tab.id.clone();
        let tab_el = el()
            .key(format!("bp-tab-{}", tab.id))
            .role("tab")
            .label(tab.title.clone())
            .focusable(true)
            .focus_selected(selected)
            .on_press(move |s: &mut S| cb_select(s, BotBrowserToolbarAction::SelectTab { tab_id: select_id.clone() }))
            .child(text(tab.title.clone()).font(t.small).color(p.text));
        let cb_close = on_action.clone();
        let close_id = tab.id.clone();
        let close_label = format!("Close {}", if tab.title.is_empty() { "new tab" } else { tab.title.as_str() });
        let close_btn = Button::new(format!("bp-tab-close-{}", tab.id), close_label.clone())
            .aria_label(close_label)
            .icon(&aiden_icons::lucide::X)
            .icon_only()
            .size(Size::Small)
            .variant(Variant::Transparent)
            .on_press(move |s: &mut S, _tx| cb_close(s, BotBrowserToolbarAction::CloseTab { tab_id: close_id.clone() }))
            .build(p, t);
        tabs_row = tabs_row.child(row().items_center().gap(2.0).child(tab_el).child(close_btn));
    }
    root = root.child(tabs_row);

    if let Some(active) = active_tab {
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
