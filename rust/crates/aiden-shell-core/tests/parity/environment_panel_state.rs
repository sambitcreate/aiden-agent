//! port-of: renderer/lib/environment-panel-state.test.ts

use std::cell::Cell;
use std::collections::HashSet;

use aiden_shell_core::environment_panel::EnvironmentPanelTab::{
    self, Artifacts, Browser, Context, Devices, Files, NewTab, Review, Subagents, Terminal,
};
use aiden_shell_core::environment_panel::{
    ENVIRONMENT_PANEL_TABS, EnvironmentSurface, EnvironmentSurfaceAction, EnvironmentSurfaceState,
    available_environment_panel_tabs, environment_panel_view_order, normalize_environment_panel_tab,
    parse_environment_open_tabs, parse_environment_panel_tab, reduce_environment_surface_state,
    stored_environment_panel_tab,
};
use pretty_assertions::assert_eq;

fn state(tools_open: bool, quick_view_open: bool, tab: EnvironmentPanelTab) -> EnvironmentSurfaceState {
    EnvironmentSurfaceState {
        navigation_owner: None,
        quick_view_open,
        tools_open,
        tools_tab: tab,
        open_tabs: None,
        front_surface: Some(if tools_open { EnvironmentSurface::Tools } else { EnvironmentSurface::QuickView }),
    }
}

/// ts: Simulator tab sits after Browser only when the devices capability is on
#[test]
fn simulator_tab_sits_after_browser_only_when_the_devices_capability_is_on() {
    assert_eq!(
        available_environment_panel_tabs(true, true),
        [Review, Subagents, Files, Browser, Devices, NewTab, Context, Terminal, Artifacts]
    );
    assert_eq!(
        available_environment_panel_tabs(false, true),
        [Review, Files, Browser, Devices, NewTab, Context, Terminal, Artifacts]
    );
    assert_eq!(
        available_environment_panel_tabs(true, false),
        [Review, Subagents, Files, Browser, NewTab, Context, Terminal, Artifacts]
    );
}

/// ts: a disabled Simulator tab normalizes to Review without rewriting storage
#[test]
fn a_disabled_simulator_tab_normalizes_to_review_without_rewriting_storage() {
    assert_eq!(normalize_environment_panel_tab(Devices, true, false, Review), Review);
    assert_eq!(normalize_environment_panel_tab(Devices, false, true, Review), Devices);
    // The reader only gets `getItem`, so the same stored value answers again once devices are on.
    let reads = Cell::new(0);
    let get_item = |key: &str| {
        reads.set(reads.get() + 1);
        (key == "tab").then(|| "devices".to_owned())
    };
    assert_eq!(stored_environment_panel_tab(&get_item, "tab", true, false), Review);
    assert_eq!(stored_environment_panel_tab(&get_item, "tab", true, true), Devices);
    assert_eq!(reads.get(), 2);
}

/// ts: stored tab parsing accepts every known tab and rejects anything else
#[test]
fn stored_tab_parsing_accepts_every_known_tab_and_rejects_anything_else() {
    for (raw, tab) in
        [("review", Review), ("subagents", Subagents), ("files", Files), ("browser", Browser), ("devices", Devices)]
    {
        assert_eq!(parse_environment_panel_tab(Some(raw)), Some(tab));
    }
    for raw in [Some("overview"), Some("Devices"), Some(""), None] {
        assert_eq!(parse_environment_panel_tab(raw), None);
    }
    assert_eq!(stored_environment_panel_tab(&|_| Some("bogus".to_owned()), "tab", true, true), Review);
    assert_eq!(stored_environment_panel_tab(&|_| None, "tab", true, true), Review);
}

/// ts: launcher replaces itself with a tool; repeat opens select a singleton and closing the last tab returns home
#[test]
fn launcher_replaces_itself_and_closing_the_last_tab_returns_home() {
    let show = |tab| EnvironmentSurfaceAction::ShowTools { tab };
    let close = |tab| EnvironmentSurfaceAction::CloseTab { tab };
    let state = reduce_environment_surface_state(&state(false, true, Review), &show(None));
    assert_eq!(state.tools_tab, NewTab);
    assert!(state.quick_view_open);
    let state = reduce_environment_surface_state(&state, &show(Some(Files)));
    assert_eq!(state.open_tabs, Some(vec![Review, Files]));
    let state = reduce_environment_surface_state(&state, &show(Some(Files)));
    assert_eq!(state.open_tabs, Some(vec![Review, Files]));
    let state = reduce_environment_surface_state(&state, &close(Files));
    assert_eq!(state.tools_tab, Review);
    let state = reduce_environment_surface_state(&state, &close(Review));
    assert_eq!(state.open_tabs, Some(vec![NewTab]));
    assert_eq!(state.tools_tab, NewTab);
}

/// ts: hide preserves open tabs, and generic reopening returns to the launcher
#[test]
fn hide_preserves_open_tabs_and_generic_reopening_returns_to_the_launcher() {
    let open = EnvironmentSurfaceState { open_tabs: Some(vec![Context]), ..state(true, false, Context) };
    let hidden = reduce_environment_surface_state(&open, &EnvironmentSurfaceAction::CloseTools);
    assert_eq!(hidden.open_tabs, Some(vec![Context]));
    let reopened = reduce_environment_surface_state(&hidden, &EnvironmentSurfaceAction::ToggleTools { tab: NewTab });
    assert_eq!(reopened.tools_tab, NewTab);
    assert_eq!(reopened.open_tabs, Some(vec![Context, NewTab]));
}

/// ts: tab storage filters unknown and duplicate values and migrates malformed/legacy storage
#[test]
fn tab_storage_filters_unknown_and_duplicate_values_and_migrates_legacy_storage() {
    let stored = r#"{"version":1,"tabs":["files","files","unknown","context",null]}"#;
    assert_eq!(parse_environment_open_tabs(Some(stored), Review), [Files, Context]);
    assert_eq!(parse_environment_open_tabs(Some(r#"{"version":2,"tabs":["context"]}"#), Files), [Files]);
    assert_eq!(parse_environment_open_tabs(Some("broken"), Review), [Review]);
}

/// ts: the tools surface mounts workspace views in a fixed order and leaves out disabled ones
#[test]
fn the_tools_surface_mounts_workspace_views_in_a_fixed_order_and_leaves_out_disabled_ones() {
    assert_eq!(
        environment_panel_view_order(false, false),
        [NewTab, Context, Terminal, Review, Files, Browser, Artifacts]
    );
    assert_eq!(
        environment_panel_view_order(true, false),
        [NewTab, Context, Terminal, Review, Subagents, Files, Browser, Artifacts]
    );
    assert_eq!(
        environment_panel_view_order(false, true),
        [NewTab, Context, Terminal, Review, Files, Browser, Devices, Artifacts]
    );
    assert_eq!(
        environment_panel_view_order(true, true),
        [NewTab, Context, Terminal, Review, Subagents, Files, Browser, Devices, Artifacts]
    );
}

/// ts: the view order is a permutation of the tab list, so every tab has a mounted view
#[test]
fn the_view_order_is_a_permutation_of_the_tab_list() {
    let mounted = environment_panel_view_order(true, true);
    assert_eq!(mounted.len(), ENVIRONMENT_PANEL_TABS.len());
    assert_eq!(mounted.into_iter().collect::<HashSet<_>>(), HashSet::from(ENVIRONMENT_PANEL_TABS));
}
