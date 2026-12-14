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
