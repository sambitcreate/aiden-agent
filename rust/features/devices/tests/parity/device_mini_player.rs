//! port-of: renderer/components/device-mini-player.test.tsx

use aiden_devices::shared::devices::{DeviceHostStatus, DeviceSummary};
use aiden_feature_devices::{
    DeviceMiniPlayerRect, DevicesCommand, ViewerStreamStatus, device_mini_player, simulator_settings,
};
use pretty_assertions::assert_eq;
use rune::{Cx, El, col};

use crate::{CHAT, Page, TestHost, iphone, pixel, service_state, session};

fn player(host: &TestHost, _cx: &mut Cx<TestHost>) -> El {
    let rect = DeviceMiniPlayerRect { x: 40.0, y: 40.0, width: 240.0, height: 480.0 };
    col().w_full().h_full().children(device_mini_player(host, rect))
}

fn floating(device: DeviceSummary, status: ViewerStreamStatus) -> TestHost {
    let mut host = TestHost::viewing(device.clone());
    host.ui.stream_status = status;
    host.ui.floating_session = Some((device.host_id, device.id));
    host.ui.selected_session.clone_from(&host.ui.floating_session);
    host.ui.mini_player_area = Some([0.0, 0.0, 900.0, 900.0]);
    host
}

fn button_names(page: &Page) -> Vec<String> {
    page.roles("button").into_iter().map(|node| node.name).collect()
}

/// ts: the floating player is a labelled, keyboard-reachable surface with Home, Rotate, Dock and Close
#[test]
fn the_floating_player_is_a_labelled_keyboard_reachable_surface_with_home_rotate_dock_and_close() {
    let mut host = floating(iphone(), ViewerStreamStatus::Connecting);
    host.ui.workspace.update_tabs(CHAT, |tabs| {
        let key = aiden_devices::client::device_tab_key("local", "UDID-1");
        tabs.open(&key);
        tabs.rename(&key, "Checkout flow");
    });
    let mut page = Page::new(host, player);
    // The region names the device and says it floats and how to dock it.
    let region = page.at("device-mini-player").expect("the player");
    assert_eq!(region.role, "region");
    assert!(region.name.contains("Checkout flow, floating device"), "{}", region.name);
    assert!(region.name.contains("Escape to put it back in its tab"));
    assert!(page.line("Checkout flow").is_some());
    for name in ["Home", "Rotate", "Dock device in its tab", "Close floating device"] {
        assert!(page.has(name), "{name}");
    }
    // The move handle and the screen both take focus; the screen takes touches and keys.
    let handle = page.h.by_key("mini-move-handle").expect("the move handle");
    assert_eq!((handle.info.role, handle.name()), ("group", Some("Move Checkout flow")));
    assert!(handle.info.focusable);
    let screen = page.h.by_key("mini-screen").expect("the screen");
    assert_eq!(screen.info.role, "group", "described below, as Rune has no `application` role");
    assert!(screen.info.focusable);
    assert_eq!(page.role_descriptions(), ["floating device", "simulator screen"]);
    // The focused screen keeps what is typed, Escape included, so nothing else acts on it.
    page.h.focus("mini-screen");
    page.h.type_text("a");
    page.h.press("escape");
    let typed = |command: &DevicesCommand| matches!(command, DevicesCommand::ViewerKey { .. });
    let commands = &page.host().commands;
    assert!(!commands.is_empty() && commands.iter().all(typed), "{commands:?}");
    // Home and Rotate wait for a live stream.
    assert!(page.button("Home").disabled());
    assert!(page.button("Rotate").disabled());
    // Eight resize grips, no decorative colored borders.
    let grips = page.h.elements().into_iter().filter(|e| e.key.as_deref().is_some_and(|k| k.contains("mini-resize-")));
    assert_eq!(grips.count(), 8);
    page.assert_no_coloured_borders();
}

/// ts: a floating Android emulator offers Back, Home and Recents instead of the iOS Rotate
#[test]
fn a_floating_android_emulator_offers_back_home_and_recents_instead_of_the_ios_rotate() {
    let android = Page::new(floating(pixel(), ViewerStreamStatus::Connecting), player);
    let expected = ["Back", "Home", "Recents", "Dock device in its tab", "Close floating device"];
    assert_eq!(button_names(&android), expected);
    let ios = Page::new(floating(iphone(), ViewerStreamStatus::Connecting), player);
    assert_eq!(button_names(&ios), ["Home", "Rotate", "Dock device in its tab", "Close floating device"]);
}

/// ts: Settings offers the auto-show floating device switch
#[test]
fn settings_offers_the_auto_show_floating_device_switch() {
    let mut host = TestHost::with_state(service_state(DeviceHostStatus::Ready));
    host.ui.auto_show_floating = true;
    let mut page = Page::new(host, |host, _cx| simulator_settings(host, true));
    assert!(page.switch("Auto-show floating device").on());
    assert!(page.shows("Environment tab instead"));
    page.click("sim-settings-auto-float");
    assert_eq!(page.host().commands, [DevicesCommand::SetAutoShowFloating { enabled: false }]);
    page.update(|host| host.ui.auto_show_floating = false);
    assert!(!page.switch("Auto-show floating device").on());
}

/// Not in the TS suite: a drag that ends past the slop moves the player and stops following the
/// pointer, and Dock and Close send their own commands.
#[test]
fn a_drag_places_the_player_and_then_lets_go() {
    let mut page = Page::new(floating(iphone(), ViewerStreamStatus::Live), player);
    let before = page.h.by_key("device-mini-player").expect("the player").info.rect;
    let (x, y) = page.h.by_key("mini-move-handle").expect("the handle").center();
    page.h.rt.pointer_move(x, y);
    page.h.rt.pointer_down(x, y);
    page.h.rt.pointer_move(x - 120.0, y - 60.0);
    page.settle();
    page.h.rt.pointer_up(x - 120.0, y - 60.0);
    page.settle();
    let placed = page.h.by_key("device-mini-player").expect("the player").info.rect;
    assert_ne!(placed[0], before[0]);
    assert!(page.host().ui.mini_player_drag.is_none());
    page.h.rt.pointer_move(x + 50.0, y + 50.0);
    page.settle();
    assert_eq!(page.h.by_key("device-mini-player").expect("the player").info.rect, placed);
    page.click("mini-dock");
    page.click("mini-close");
    let (host_id, device_id) = ("local".to_owned(), "UDID-1".to_owned());
    let dock = DevicesCommand::DockSession { host_id: host_id.clone(), device_id: device_id.clone() };
    assert_eq!(page.host().commands, [dock, DevicesCommand::HideFloating { host_id, device_id }]);
}

/// Not in the TS suite: a session that ended, or belongs to another chat, floats nothing.
#[test]
fn the_player_follows_its_chats_session() {
    let mut page = Page::new(floating(iphone(), ViewerStreamStatus::Live), player);
    assert!(page.at("device-mini-player").is_some());
    page.update(|host| host.state.as_mut().unwrap().sessions = vec![session("chat-2", "local", "UDID-1")]);
    assert!(page.at("device-mini-player").is_none());
}
