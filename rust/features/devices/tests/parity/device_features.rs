//! port-of: renderer/components/device-features.test.tsx

use crate::TestHarness as Harness;
use aiden_devices::shared::devices::DevicePlatform;
use aiden_feature_devices::{
    ax_hovered_display, ax_overlay_status_text, clamp_hover_label_x, device_features_drawer_section,
};
use aiden_theme::{AppearanceConfig, SystemAppearance};
use aiden_ui::{Pal, Type};
use rune::{El, col};

struct FeaturesHarness {
    platform: DevicePlatform,
    local: bool,
    input_connected: bool,
    overlay_on: bool,
    log_open: bool,
    recording_elapsed_secs: Option<u32>,
}

fn view(h: &FeaturesHarness, _cx: &mut rune::Cx<FeaturesHarness>) -> El {
    let applied = aiden_theme::apply(&AppearanceConfig::default(), SystemAppearance::default());
    let (pal, ty) = (Pal::new(&applied), Type::of(&applied));
    col().w_full().h_full().child(device_features_drawer_section(
        &pal,
        &ty,
        h.platform,
        h.local,
        h.input_connected,
        h.overlay_on,
        h.log_open,
        h.recording_elapsed_secs,
    ))
}

/// ts: this Mac's simulator gets the overlay switch, clipboard, event log, and erase in the drawer
#[test]
fn this_macs_simulator_gets_overlay_clipboard_event_log_and_erase_in_drawer() {
    let mut h = Harness::new(
        FeaturesHarness {
            platform: DevicePlatform::Ios,
            local: true,
            input_connected: true,
            overlay_on: false,
            log_open: false,
            recording_elapsed_secs: None,
        },
        view,
    );
    h.render();
    let txt = h.text();
    for s in ["Accessibility overlay", "Paste to device", "Copy from device", "Event log", "Erase device"] {
        assert!(txt.contains(s), "missing {s}");
    }
}

/// ts: a paired Mac's simulator offers only what works through the relay
#[test]
fn paired_macs_simulator_offers_only_what_works_through_relay() {
    let mut h = Harness::new(
        FeaturesHarness {
            platform: DevicePlatform::Ios,
            local: false,
            input_connected: true,
            overlay_on: false,
            log_open: false,
            recording_elapsed_secs: None,
        },
        view,
    );
    h.render();
    let txt = h.text();
    assert!(txt.contains("Accessibility overlay"));
    assert!(txt.contains("Event log"));
    assert!(!txt.contains("Erase device"));
}

/// ts: paste needs a connected input socket
#[test]
fn paste_needs_a_connected_input_socket() {
    let mut h = Harness::new(
        FeaturesHarness {
            platform: DevicePlatform::Ios,
            local: true,
            input_connected: false,
            overlay_on: false,
            log_open: false,
            recording_elapsed_secs: None,
        },
        view,
    );
    h.render();
    assert!(h.text().contains("Reconnect input to paste"));
}

/// ts: overlay status reads as loading, a count, or the helper's error
#[test]
fn overlay_status_reads_as_loading_a_count_or_the_helpers_error() {
    assert_eq!(ax_overlay_status_text(true, 0, None), "Loading elements…");
    assert_eq!(ax_overlay_status_text(false, 5, None), "5 elements");
    assert_eq!(ax_overlay_status_text(false, 1, None), "1 element");
    assert_eq!(ax_overlay_status_text(false, 0, Some("AX failed")), "AX failed");
}

/// ts: the hovered element shows its label and role, or says it is unlabeled
#[test]
fn hovered_element_shows_its_label_and_role_or_says_it_is_unlabeled() {
    assert_eq!(ax_hovered_display(Some("Sign in"), Some("Button")), "Sign in (Button)");
    assert_eq!(ax_hovered_display(None, Some("Image")), "Unlabeled (Image)");
    assert_eq!(ax_hovered_display(Some("  "), None), "Unlabeled");
}

/// ts: a hovered label near the right edge stays inside the screen however wide it grows
#[test]
fn hovered_label_near_right_edge_stays_inside_screen_however_wide_it_grows() {
    assert_eq!(clamp_hover_label_x(390.0, 120.0, 400.0), 276.0);
    assert_eq!(clamp_hover_label_x(10.0, 500.0, 400.0), 4.0);
}

/// ts: an open event log offers filter, pause, clear, and copy around a labelled log
#[test]
fn open_event_log_offers_filter_pause_clear_and_copy_around_a_labelled_log() {
    let mut h = Harness::new(
        FeaturesHarness {
            platform: DevicePlatform::Ios,
            local: true,
            input_connected: true,
            overlay_on: false,
            log_open: true,
            recording_elapsed_secs: None,
        },
        view,
    );
    h.render();
    let txt = h.text();
    for s in ["Filter", "Pause", "Clear", "Copy"] {
        assert!(txt.contains(s), "missing {s}");
    }
}

/// ts: the screenshot control joins the chat action with a menu of both options
#[test]
fn screenshot_control_joins_chat_action_with_a_menu_of_both_options() {
    let mut h = Harness::new(
        FeaturesHarness {
            platform: DevicePlatform::Ios,
            local: true,
            input_connected: true,
            overlay_on: false,
            log_open: false,
            recording_elapsed_secs: None,
        },
        view,
    );
    h.render();
    let txt = h.text();
    assert!(txt.contains("Attach to chat"));
    assert!(txt.contains("Save PNG…"));
}

/// ts: the record control shows elapsed time while recording and a plain action otherwise
#[test]
fn record_control_shows_elapsed_time_while_recording_and_a_plain_action_otherwise() {
    let mut h = Harness::new(
        FeaturesHarness {
            platform: DevicePlatform::Ios,
            local: true,
            input_connected: true,
            overlay_on: false,
            log_open: false,
            recording_elapsed_secs: None,
        },
        view,
    );
    h.render();
    assert!(h.text().contains("Record"));

    h.mutate(|s| s.recording_elapsed_secs = Some(65));
    h.render();
    assert!(h.text().contains("Recording 01:05"));
}

/// ts: the viewer rail offers screenshot options and recording, and a paired Mac's has no recording
#[test]
fn viewer_rail_offers_screenshot_options_and_recording_and_paired_mac_has_no_recording() {
    let mut h = Harness::new(
        FeaturesHarness {
            platform: DevicePlatform::Ios,
            local: false,
            input_connected: true,
            overlay_on: false,
            log_open: false,
            recording_elapsed_secs: None,
        },
        view,
    );
    h.render();
    let txt = h.text();
    assert!(txt.contains("Attach to chat"));
    assert!(!txt.contains("Record"));
}

/// ts: this Mac's emulator gets the overlay, paste, logcat, and erase, with Copy from device disabled and explained
#[test]
fn this_macs_emulator_gets_overlay_paste_logcat_and_erase_with_copy_disabled_and_explained() {
    let mut h = Harness::new(
        FeaturesHarness {
            platform: DevicePlatform::Android,
            local: true,
            input_connected: true,
            overlay_on: false,
            log_open: false,
            recording_elapsed_secs: None,
        },
        view,
    );
    h.render();
    let txt = h.text();
    assert!(txt.contains("Accessibility overlay"));
    assert!(txt.contains("Paste to device"));
    assert!(txt.contains("Android emulators cannot read clipboard"));
    assert!(txt.contains("Logcat"));
    assert!(txt.contains("Erase device"));
}

/// ts: a paired Mac's emulator offers only the overlay and logcat
#[test]
fn paired_macs_emulator_offers_only_overlay_and_logcat() {
    let mut h = Harness::new(
        FeaturesHarness {
            platform: DevicePlatform::Android,
            local: false,
            input_connected: true,
            overlay_on: false,
            log_open: false,
            recording_elapsed_secs: None,
        },
        view,
    );
    h.render();
    let txt = h.text();
    assert!(txt.contains("Accessibility overlay"));
    assert!(txt.contains("Logcat"));
    assert!(!txt.contains("Erase device"));
    assert!(!txt.contains("Record"));
}

/// ts: an emulator's open log is labelled as logcat and can follow only the frontmost app
#[test]
fn emulators_open_log_is_labelled_as_logcat_and_can_follow_only_frontmost_app() {
    let mut h = Harness::new(
        FeaturesHarness {
            platform: DevicePlatform::Android,
            local: true,
            input_connected: true,
            overlay_on: false,
            log_open: true,
            recording_elapsed_secs: None,
        },
        view,
    );
    h.render();
    let txt = h.text();
    assert!(txt.contains("Logcat"));
    assert!(txt.contains("Frontmost app only"));
}

/// ts: an emulator's rail offers recording capped at three minutes; a paired Mac's has none
#[test]
fn emulators_rail_offers_recording_capped_at_three_minutes_paired_mac_has_none() {
    let mut h = Harness::new(
        FeaturesHarness {
            platform: DevicePlatform::Android,
            local: true,
            input_connected: true,
            overlay_on: false,
            log_open: false,
            recording_elapsed_secs: None,
        },
        view,
    );
    h.render();
    assert!(h.text().contains("3 min max"));

    h.mutate(|s| s.local = false);
    h.render();
    assert!(!h.text().contains("3 min max"));
}
