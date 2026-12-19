//! Ports renderer/lib/environment-panel-state.ts (source port; its test file renderer/lib/environment-panel-state.test.ts is a separate ledger row).
//!
//! Environment (tools) and Quick View navigation state: which tabs a capability set offers, how a
//! stored destination is presented without erasing it, and the two-surface reducer.

use serde_json::Value;

/// `EnvironmentPanelTab`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EnvironmentPanelTab {
    Review,
    Subagents,
    Files,
    Browser,
    Devices,
    NewTab,
    Context,
    Terminal,
    Artifacts,
}

impl EnvironmentPanelTab {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Review => "review",
            Self::Subagents => "subagents",
            Self::Files => "files",
            Self::Browser => "browser",
            Self::Devices => "devices",
            Self::NewTab => "new-tab",
            Self::Context => "context",
            Self::Terminal => "terminal",
            Self::Artifacts => "artifacts",
        }
    }
}

/// `EnvironmentSurface`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvironmentSurface {
    QuickView,
    Tools,
}

impl EnvironmentSurface {
    pub const fn id(self) -> &'static str {
        match self {
            Self::QuickView => "quick-view",
            Self::Tools => "tools",
        }
    }
}

/// `EnvironmentSurfaceMode`: the explicit non-modal states of the tools surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvironmentSurfaceMode {
    Closed,
    ToolsPinned,
    ToolsFloating,
}

impl EnvironmentSurfaceMode {
    pub const ALL: [Self; 3] = [Self::Closed, Self::ToolsPinned, Self::ToolsFloating];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::ToolsPinned => "tools-pinned",
            Self::ToolsFloating => "tools-floating",
        }
    }
}

/// `EnvironmentSurfaceState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentSurfaceState {
    pub navigation_owner: Option<Option<String>>,
    pub quick_view_open: bool,
    pub tools_open: bool,
    pub tools_tab: EnvironmentPanelTab,
    pub open_tabs: Option<Vec<EnvironmentPanelTab>>,
    pub front_surface: Option<EnvironmentSurface>,
}

/// `EnvironmentSurfaceAction`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvironmentSurfaceAction {
    RestoreNavigation { owner: Option<String>, tools_tab: EnvironmentPanelTab, open_tabs: Vec<EnvironmentPanelTab> },
    ToggleQuickView,
    ShowQuickView,
    CloseQuickView,
    ToggleTools { tab: EnvironmentPanelTab },
    OpenTools,
    ShowTools { tab: Option<EnvironmentPanelTab> },
    CloseTab { tab: EnvironmentPanelTab },
    CloseTools,
    Activate { surface: EnvironmentSurface },
    CloseAll,
}

/// `ENVIRONMENT_PANEL_TABS`.
pub const ENVIRONMENT_PANEL_TABS: [EnvironmentPanelTab; 9] = [
    EnvironmentPanelTab::Review,
    EnvironmentPanelTab::Subagents,
    EnvironmentPanelTab::Files,
    EnvironmentPanelTab::Browser,
    EnvironmentPanelTab::Devices,
    EnvironmentPanelTab::NewTab,
    EnvironmentPanelTab::Context,
    EnvironmentPanelTab::Terminal,
    EnvironmentPanelTab::Artifacts,
];

/// The unsuffixed keys an earlier release kept one global navigation under; every chat now has its
/// own, after a `.` and its [`environment_navigation_owner`].
pub const ENVIRONMENT_TABS_STORAGE_KEY: &str = "aiden-agent.environment.open-tabs-v1";
pub const ENVIRONMENT_TAB_STORAGE_KEY: &str = "aiden-agent.environment.tab";
pub const ENVIRONMENT_REVIEW_MODE_STORAGE_KEY: &str = "aiden-agent.environment.review-mode";
pub const ENVIRONMENT_CHAT_NAVIGATION_MIGRATED_STORAGE_KEY: &str =
    "aiden-agent.environment.chat-navigation-migrated-v1";

/// Where the panel keeps its preferences (`localStorage`).
pub trait EnvironmentNavigationStorage {
    fn get_item(&self, key: &str) -> Option<String>;
    fn set_item(&mut self, key: &str, value: &str);
    fn remove_item(&mut self, key: &str);
}

/// Review's two modes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EnvironmentReviewMode {
    #[default]
    Changes,
    Compare,
}

impl EnvironmentReviewMode {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Changes => "changes",
            Self::Compare => "compare",
        }
    }
}

/// One chat's panel navigation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentChatNavigation {
    pub tools_tab: EnvironmentPanelTab,
    pub open_tabs: Vec<EnvironmentPanelTab>,
    pub review_mode: EnvironmentReviewMode,
}

/// Whose navigation it is: `JSON.stringify([workspaceId, chatId])`.
pub fn environment_navigation_owner(workspace_id: Option<&str>, chat_id: &str) -> String {
    serde_json::json!([workspace_id, chat_id]).to_string()
}

fn owned_key(key: &str, owner: Option<&str>) -> String {
    owner.map_or_else(|| key.to_owned(), |owner| format!("{key}.{owner}"))
}

/// `restoreEnvironmentChatNavigation`: one chat's navigation. The first chat after an upgrade takes
/// over the navigation the earlier release kept for all of them.
pub fn restore_environment_chat_navigation(
    storage: &mut dyn EnvironmentNavigationStorage,
    owner: Option<&str>,
    terminal_side_open: bool,
) -> EnvironmentChatNavigation {
    let mut saved_tab = storage.get_item(&owned_key(ENVIRONMENT_TAB_STORAGE_KEY, owner));
    let mut saved_tabs = storage.get_item(&owned_key(ENVIRONMENT_TABS_STORAGE_KEY, owner));
    let mut saved_review = storage.get_item(&owned_key(ENVIRONMENT_REVIEW_MODE_STORAGE_KEY, owner));
    if owner.is_some() && storage.get_item(ENVIRONMENT_CHAT_NAVIGATION_MIGRATED_STORAGE_KEY).as_deref() != Some("1") {
        if saved_tab.is_none() && saved_tabs.is_none() {
            let legacy_tab = storage.get_item(ENVIRONMENT_TAB_STORAGE_KEY);
            let legacy_tabs = storage.get_item(ENVIRONMENT_TABS_STORAGE_KEY);
            let legacy_review = storage.get_item(ENVIRONMENT_REVIEW_MODE_STORAGE_KEY);
            if legacy_tab.is_some() || legacy_tabs.is_some() {
                saved_tab = legacy_tab;
                saved_tabs = legacy_tabs;
                if saved_review.is_none()
                    && let Some(review) = legacy_review
                {
                    storage.set_item(&owned_key(ENVIRONMENT_REVIEW_MODE_STORAGE_KEY, owner), &review);
                    saved_review = Some(review);
                }
                storage.remove_item(ENVIRONMENT_TAB_STORAGE_KEY);
                storage.remove_item(ENVIRONMENT_TABS_STORAGE_KEY);
                storage.remove_item(ENVIRONMENT_REVIEW_MODE_STORAGE_KEY);
            }
        }
        storage.set_item(ENVIRONMENT_CHAT_NAVIGATION_MIGRATED_STORAGE_KEY, "1");
    }
    let parsed = parse_environment_panel_tab(saved_tab.as_deref());
    let mut open_tabs =
        parse_environment_open_tabs(saved_tabs.as_deref(), parsed.unwrap_or(EnvironmentPanelTab::NewTab));
    let last = |tabs: &[EnvironmentPanelTab]| tabs.last().copied().unwrap_or(EnvironmentPanelTab::NewTab);
    let mut tools_tab = parsed.unwrap_or_else(|| last(&open_tabs));
    if !terminal_side_open {
        open_tabs.retain(|tab| *tab != EnvironmentPanelTab::Terminal);
        if open_tabs.is_empty() {
            open_tabs.push(EnvironmentPanelTab::NewTab);
        }
        if tools_tab == EnvironmentPanelTab::Terminal {
            tools_tab = last(&open_tabs);
        }
    }
    let review_mode = if saved_review.as_deref() == Some("compare") {
        EnvironmentReviewMode::Compare
    } else {
        EnvironmentReviewMode::Changes
    };
    EnvironmentChatNavigation { tools_tab, open_tabs, review_mode }
}

/// Saves `owner`'s tabs; its review mode is saved only when it is chosen.
pub fn save_environment_chat_tabs(
    storage: &mut dyn EnvironmentNavigationStorage,
    owner: &str,
    tools_tab: EnvironmentPanelTab,
    open_tabs: &[EnvironmentPanelTab],
) {
    let ids: Vec<&str> = open_tabs.iter().map(|tab| tab.id()).collect();
    let tabs = serde_json::json!({ "version": 1, "tabs": ids }).to_string();
    storage.set_item(&owned_key(ENVIRONMENT_TABS_STORAGE_KEY, Some(owner)), &tabs);
    storage.set_item(&owned_key(ENVIRONMENT_TAB_STORAGE_KEY, Some(owner)), tools_tab.id());
}

/// Saves `owner`'s review mode.
pub fn save_environment_review_mode(
    storage: &mut dyn EnvironmentNavigationStorage,
    owner: &str,
    mode: EnvironmentReviewMode,
) {
    storage.set_item(&owned_key(ENVIRONMENT_REVIEW_MODE_STORAGE_KEY, Some(owner)), mode.id());
}

/// A page shown for a chat that is not in front: that chat opens on Browser when it returns, and
/// the panel in front stays as it is.
pub fn reveal_browser_for_chat(storage: &mut dyn EnvironmentNavigationStorage, owner: &str) {
    let previous =
        parse_environment_panel_tab(storage.get_item(&owned_key(ENVIRONMENT_TAB_STORAGE_KEY, Some(owner))).as_deref())
            .unwrap_or(EnvironmentPanelTab::NewTab);
    let saved = storage.get_item(&owned_key(ENVIRONMENT_TABS_STORAGE_KEY, Some(owner)));
    let tabs =
        open_environment_tab(&parse_environment_open_tabs(saved.as_deref(), previous), EnvironmentPanelTab::Browser);
    save_environment_chat_tabs(storage, owner, EnvironmentPanelTab::Browser, &tabs);
}

/// `shouldRestoreEnvironmentFocus`: `closest` stands in for `activeElement.closest(selector)`.
pub fn should_restore_environment_focus(closest: Option<&dyn Fn(&str) -> bool>, surface: EnvironmentSurface) -> bool {
    closest.is_some_and(|closest| closest(&format!("[data-environment-surface=\"{}\"]", surface.id())))
}

/// `parseEnvironmentPanelTab`.
pub fn parse_environment_panel_tab(value: Option<&str>) -> Option<EnvironmentPanelTab> {
    let value = value?;
    ENVIRONMENT_PANEL_TABS.into_iter().find(|tab| tab.id() == value)
}

fn environment_panel_tab_enabled(tab: EnvironmentPanelTab, subagents_enabled: bool, devices_enabled: bool) -> bool {
    match tab {
        EnvironmentPanelTab::Subagents => subagents_enabled,
        EnvironmentPanelTab::Devices => devices_enabled,
        _ => true,
    }
}

/// `availableEnvironmentPanelTabs`.
pub fn available_environment_panel_tabs(subagents_enabled: bool, devices_enabled: bool) -> Vec<EnvironmentPanelTab> {
    ENVIRONMENT_PANEL_TABS
        .into_iter()
        .filter(|tab| environment_panel_tab_enabled(*tab, subagents_enabled, devices_enabled))
        .collect()
}

/// `normalizeEnvironmentPanelTab` (fallback `"review"` by default).
pub fn normalize_environment_panel_tab(
    tab: EnvironmentPanelTab,
    subagents_enabled: bool,
    devices_enabled: bool,
    fallback: EnvironmentPanelTab,
) -> EnvironmentPanelTab {
    if environment_panel_tab_enabled(tab, subagents_enabled, devices_enabled) { tab } else { fallback }
}

/// `storedEnvironmentPanelTab`: capability bootstrap starts fail-closed and can become
/// authoritative later, so the raw destination is presented, never repaired in storage.
pub fn stored_environment_panel_tab(
    get_item: &dyn Fn(&str) -> Option<String>,
    key: &str,
    subagents_enabled: bool,
    devices_enabled: bool,
) -> EnvironmentPanelTab {
    let parsed = parse_environment_panel_tab(get_item(key).as_deref()).unwrap_or(EnvironmentPanelTab::Review);
    normalize_environment_panel_tab(parsed, subagents_enabled, devices_enabled, EnvironmentPanelTab::Review)
}

/// `openEnvironmentTab`: navigation descriptors only.
pub fn open_environment_tab(tabs: &[EnvironmentPanelTab], tab: EnvironmentPanelTab) -> Vec<EnvironmentPanelTab> {
    if tabs.contains(&tab) {
        return tabs.to_vec();
    }
    let launcher = tabs.iter().position(|t| *t == EnvironmentPanelTab::NewTab);
    if let (true, Some(launcher)) = (tab != EnvironmentPanelTab::NewTab, launcher) {
        return tabs.iter().enumerate().map(|(i, t)| if i == launcher { tab } else { *t }).collect();
    }
    let mut out = tabs.to_vec();
    out.push(tab);
    out
}

/// `parseEnvironmentOpenTabs`.
pub fn parse_environment_open_tabs(value: Option<&str>, legacy: EnvironmentPanelTab) -> Vec<EnvironmentPanelTab> {
    if let Some(Value::Object(data)) = value.and_then(|v| serde_json::from_str::<Value>(v).ok())
        && data.get("version").and_then(Value::as_f64) == Some(1.0)
        && let Some(Value::Array(raw)) = data.get("tabs")
    {
        let mut tabs: Vec<EnvironmentPanelTab> = Vec::new();
        for tab in raw.iter().take(8).filter_map(|t| parse_environment_panel_tab(t.as_str())) {
            if !tabs.contains(&tab) {
                tabs.push(tab);
            }
        }
        if !tabs.is_empty() {
            return tabs;
        }
    }
    vec![legacy]
}

/// `reduceEnvironmentSurfaceState`.
pub fn reduce_environment_surface_state(
    state: &EnvironmentSurfaceState,
    action: &EnvironmentSurfaceAction,
) -> EnvironmentSurfaceState {
    use EnvironmentSurfaceAction as A;
    let tabs = state.open_tabs.clone().unwrap_or_else(|| vec![state.tools_tab]);
    let tools_front = |s: &EnvironmentSurfaceState| s.tools_open.then_some(EnvironmentSurface::Tools);
    let quick_front = |s: &EnvironmentSurfaceState| s.quick_view_open.then_some(EnvironmentSurface::QuickView);
    match action {
        A::RestoreNavigation { owner, tools_tab, open_tabs } => EnvironmentSurfaceState {
            navigation_owner: Some(owner.clone()),
            tools_tab: *tools_tab,
            open_tabs: Some(open_tabs.clone()),
            ..state.clone()
        },
        A::ToggleQuickView if state.quick_view_open => {
            EnvironmentSurfaceState { quick_view_open: false, front_surface: tools_front(state), ..state.clone() }
        }
        A::ToggleQuickView | A::ShowQuickView => EnvironmentSurfaceState {
            quick_view_open: true,
            front_surface: Some(EnvironmentSurface::QuickView),
            ..state.clone()
        },
        A::CloseQuickView => {
            EnvironmentSurfaceState { quick_view_open: false, front_surface: tools_front(state), ..state.clone() }
        }
        A::ToggleTools { .. } if state.tools_open => {
            EnvironmentSurfaceState { tools_open: false, front_surface: quick_front(state), ..state.clone() }
        }
        A::ToggleTools { tab } => EnvironmentSurfaceState {
            tools_open: true,
            tools_tab: *tab,
            open_tabs: Some(open_environment_tab(&tabs, *tab)),
            front_surface: Some(EnvironmentSurface::Tools),
            ..state.clone()
        },
        A::OpenTools => EnvironmentSurfaceState {
            tools_open: true,
            front_surface: Some(EnvironmentSurface::Tools),
            ..state.clone()
        },
        A::ShowTools { tab } => {
            let tab = tab.unwrap_or(EnvironmentPanelTab::NewTab);
            EnvironmentSurfaceState {
                tools_open: true,
                tools_tab: tab,
                open_tabs: Some(open_environment_tab(&tabs, tab)),
                front_surface: Some(EnvironmentSurface::Tools),
                ..state.clone()
            }
        }
        A::CloseTab { tab } => {
            let remaining: Vec<EnvironmentPanelTab> = tabs.iter().copied().filter(|t| t != tab).collect();
            let open_tabs = if remaining.is_empty() { vec![EnvironmentPanelTab::NewTab] } else { remaining };
            let tools_tab = if state.tools_tab == *tab {
                let closed_at = tabs.iter().position(|t| t == tab).map_or(-1, |i| i as isize);
                let index = (closed_at - 1).max(0) as usize;
                open_tabs.get(index).copied().unwrap_or(open_tabs[0])
            } else {
                state.tools_tab
            };
            EnvironmentSurfaceState { open_tabs: Some(open_tabs), tools_tab, ..state.clone() }
        }
        A::CloseTools => {
            EnvironmentSurfaceState { tools_open: false, front_surface: quick_front(state), ..state.clone() }
        }
        A::Activate { surface } => {
            if (*surface == EnvironmentSurface::Tools && !state.tools_open)
                || (*surface == EnvironmentSurface::QuickView && !state.quick_view_open)
                || state.front_surface == Some(*surface)
            {
                return state.clone();
            }
            EnvironmentSurfaceState { front_surface: Some(*surface), ..state.clone() }
        }
        A::CloseAll => {
            EnvironmentSurfaceState { quick_view_open: false, tools_open: false, front_surface: None, ..state.clone() }
        }
    }
}

/// `ENVIRONMENT_PANEL_VIEW_ORDER`.
const ENVIRONMENT_PANEL_VIEW_ORDER: [EnvironmentPanelTab; 9] = [
    EnvironmentPanelTab::NewTab,
    EnvironmentPanelTab::Context,
    EnvironmentPanelTab::Terminal,
    EnvironmentPanelTab::Review,
    EnvironmentPanelTab::Subagents,
    EnvironmentPanelTab::Files,
    EnvironmentPanelTab::Browser,
    EnvironmentPanelTab::Devices,
    EnvironmentPanelTab::Artifacts,
];

/// `environmentPanelViewOrder`: a disabled capability's view is not mounted at all.
pub fn environment_panel_view_order(subagents_enabled: bool, devices_enabled: bool) -> Vec<EnvironmentPanelTab> {
    ENVIRONMENT_PANEL_VIEW_ORDER
        .into_iter()
        .filter(|tab| environment_panel_tab_enabled(*tab, subagents_enabled, devices_enabled))
        .collect()
}
