//! port-of: renderer/components/browser-panel.test.tsx
//!
//! The one browser-panel case that is pure Environment navigation state: Browser survives as a
//! stored destination and opens beside an open Quick View (the rest of the file is the Rune panel
//! in `features/browser/tests/parity/browser_panel.rs`).

use aiden_shell_core::environment_panel::{
    EnvironmentPanelTab, EnvironmentSurface, EnvironmentSurfaceAction, EnvironmentSurfaceState,
    reduce_environment_surface_state, stored_environment_panel_tab,
};

/// ts: Browser is a restorable Environment destination while Quick View stays open
#[test]
fn browser_is_a_restorable_environment_destination_while_quick_view_stays_open() {
    assert_eq!(
        stored_environment_panel_tab(&|_| Some("browser".to_owned()), "tab", false, false),
        EnvironmentPanelTab::Browser
    );
    let state = reduce_environment_surface_state(
        &EnvironmentSurfaceState {
            navigation_owner: None,
            quick_view_open: true,
            tools_open: false,
            tools_tab: EnvironmentPanelTab::Review,
            open_tabs: None,
            front_surface: Some(EnvironmentSurface::QuickView),
        },
        &EnvironmentSurfaceAction::ShowTools { tab: Some(EnvironmentPanelTab::Browser) },
    );
    assert!(state.quick_view_open);
    assert_eq!(state.tools_tab, EnvironmentPanelTab::Browser);
    assert!(state.tools_open);
}
