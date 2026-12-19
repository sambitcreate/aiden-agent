//! port-of: renderer/components/settings/sidebar-view-picker.test.tsx
//!
//! The setting itself; what reaches the Dock is checked over the real app in the desktop's module
//! of the same name.

use aiden_core::Platform;
use aiden_feature_settings::appearance::{DOCK_BADGE_KEY, SIDEBAR_GROUP_KEY};
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::host::SidebarView;
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;

use crate::{checked_in, mount_appearance, radios_in, states};

const DOCK_SWITCH: &str = "Show Needs you count on the Dock icon";

fn picker(view: SidebarView, platform: Platform) -> Harness<FakeSettingsHost> {
    mount_appearance(FakeSettingsHost {
        sidebar_inbox: true,
        sidebar: view,
        platform,
        ..FakeSettingsHost::new(SettingsSection::Appearance)
    })
}

fn choice(view: SidebarView) -> String {
    format!("{SIDEBAR_GROUP_KEY}-{}", view.as_str())
}

fn focused(h: &Harness<FakeSettingsHost>, view: SidebarView) -> bool {
    h.focused().is_some_and(|key| key.ends_with(&choice(view)))
}

/// ts: the Sidebar setting offers the three views, checks the stored one and keeps one tab stop
#[test]
fn the_sidebar_setting_offers_the_three_views_checks_the_stored_one_and_keeps_one_tab_stop() {
    let h = picker(SidebarView::Recent, Platform::MacOs);
    assert_eq!(h.by_key(SIDEBAR_GROUP_KEY).and_then(|n| n.name().map(str::to_owned)).as_deref(), Some("Sidebar"));
    assert_eq!(radios_in(&h, SIDEBAR_GROUP_KEY), ["By workspace", "Recent only", "Inbox (Beta)"]);
    assert_eq!(checked_in(&h, SIDEBAR_GROUP_KEY).as_deref(), Some("Recent only"));

    // One tab stop: Tab from the choice leaves the group, and Shift+Tab comes back to it.
    let mut h = h;
    h.focus(&choice(SidebarView::Recent));
    h.press("Tab");
    for view in [SidebarView::Projects, SidebarView::Recent, SidebarView::Inbox] {
        assert!(!focused(&h, view), "Tab left the group");
    }
    h.press("Shift+Tab");
    assert!(focused(&h, SidebarView::Recent), "{:?}", h.focused());
}

/// ts: choosing Inbox switches the sidebar's view, and the Organize menu's change shows here
#[test]
fn choosing_inbox_switches_the_sidebars_view_and_the_organize_menus_change_shows_here() {
    let mut h = picker(SidebarView::Projects, Platform::MacOs);
    h.click(&choice(SidebarView::Inbox));
    assert_eq!(h.state().sidebar, SidebarView::Inbox);
    assert_eq!(checked_in(&h, SIDEBAR_GROUP_KEY).as_deref(), Some("Inbox (Beta)"));
    // The sidebar's Organize menu writes the same view.
    h.update(|s, _| s.sidebar = SidebarView::Recent);
    assert_eq!(checked_in(&h, SIDEBAR_GROUP_KEY).as_deref(), Some("Recent only"));
}

/// ts: arrow keys move the choice and focus together, wrapping at the ends
#[test]
fn arrow_keys_move_the_choice_and_focus_together_wrapping_at_the_ends() {
    let mut h = picker(SidebarView::Projects, Platform::MacOs);
    h.focus(&choice(SidebarView::Projects));
    h.press("Left");
    assert_eq!(h.state().sidebar, SidebarView::Inbox);
    assert!(focused(&h, SidebarView::Inbox));
    h.press("Home");
    assert_eq!(h.state().sidebar, SidebarView::Projects);
    assert!(focused(&h, SidebarView::Projects));
}

/// ts: ArrowRight and ArrowDown move forward, wrapping past the last choice, and End jumps to it
#[test]
fn arrow_right_and_arrow_down_move_forward_wrapping_past_the_last_choice_and_end_jumps_to_it() {
    let mut h = picker(SidebarView::Projects, Platform::MacOs);
    h.focus(&choice(SidebarView::Projects));
    for (key, view) in [
        ("Right", SidebarView::Recent),
        ("Down", SidebarView::Inbox),
        ("Down", SidebarView::Projects),
        ("End", SidebarView::Inbox),
    ] {
        h.press(key);
        assert_eq!(h.state().sidebar, view, "{key}");
        assert!(focused(&h, view), "{key}");
    }
    assert_eq!(checked_in(&h, SIDEBAR_GROUP_KEY).as_deref(), Some("Inbox (Beta)"));
}

/// ts: the Dock badge switch shows only while Inbox is the view, on by default, and its choice is stored
#[test]
fn the_dock_badge_switch_shows_only_while_inbox_is_the_view_on_by_default_and_its_choice_is_stored() {
    let mut h = picker(SidebarView::Projects, Platform::MacOs);
    let on = |h: &Harness<FakeSettingsHost>| states(h, DOCK_BADGE_KEY).iter().any(|state| state == "checked");
    assert!(h.by_role("switch", DOCK_SWITCH).is_none());

    h.click(&choice(SidebarView::Inbox));
    assert!(h.by_role("switch", DOCK_SWITCH).is_some() && on(&h));
    h.click(DOCK_BADGE_KEY);
    assert!(!on(&h) && !h.state().dock_badge);

    // Leaving the Inbox hides the switch but keeps the choice for coming back.
    h.click(&choice(SidebarView::Recent));
    assert!(h.by_role("switch", DOCK_SWITCH).is_none());
    h.click(&choice(SidebarView::Inbox));
    assert!(h.by_role("switch", DOCK_SWITCH).is_some() && !on(&h));
}

/// ts: Linux names the app icon, and a host with no badge shows no switch
#[test]
fn linux_names_the_app_icon_and_a_host_with_no_badge_shows_no_switch() {
    let linux = picker(SidebarView::Inbox, Platform::Linux);
    assert!(linux.by_role("switch", "Show Needs you count on the app icon").is_some());
    let other = picker(SidebarView::Inbox, Platform::Other);
    assert!(other.by_key(DOCK_BADGE_KEY).is_none());
}
