//! port-of: renderer/components/device-tools-panel.test.tsx
//!
//! The drawer and the fold controls are only drawn inside the viewer, so every case renders the
//! whole Devices panel with a device open.

use aiden_devices::client::{
    AndroidFoldSnapshot, AndroidFoldState, DuoCommand, DuoControlState, DuoFold, DuoPose, DuoScreen, FoldPosture,
};
use aiden_devices::shared::devices::{
    DeviceActionKind, DeviceAppearance, DeviceColorFilter, DeviceLiquidGlass, DeviceOrientationValue, DeviceSettings,
    DeviceTextSize,
};
use aiden_feature_devices::{
    DevicesCommand, duo_fold_commands, duo_fold_icon, duo_fold_label, finish_device_action, parse_coordinates,
};
use pretty_assertions::assert_eq;

use crate::{Page, Spoken, TestHost, iphone, pixel};

fn ios_settings() -> DeviceSettings {
    DeviceSettings {
        appearance: Some(DeviceAppearance::Dark),
        text_size: Some(DeviceTextSize::Large),
        reduce_motion: Some(true),
        liquid_glass: Some(DeviceLiquidGlass::Clear),
        color_filter: Some(DeviceColorFilter::None),
        ..DeviceSettings::default()
    }
}

fn ios_drawer() -> Page {
    let mut host = TestHost::viewing(iphone());
    host.ui.tools_drawer_open = true;
    host.ui.foreground_app = Some("com.example.app".to_owned());
    Page::viewer(host, Some(ios_settings()))
}

/// ts: the drawer shows every section with labelled, stateful controls
#[test]
fn the_drawer_shows_every_section_with_labelled_stateful_controls() {
    let page = ios_drawer();
    for title in ["App", "Simulator", "Location", "Permissions", "Push notification"] {
        assert!(page.role("heading", title).is_some(), "{title}");
    }
    for name in
        ["Close device tools", "Reduce Motion", "VoiceOver", "Latitude", "Longitude", "Bundle ID for permissions"]
    {
        assert!(page.has(name), "{name}");
    }
    assert!(page.shows("com.example.app"));
    assert!(page.control("radio", "Dark").on());
    assert!(!page.control("radio", "Light").on());
    let drawer = page.at("device-tools-drawer").expect("the drawer");
    assert_eq!((drawer.name.as_str(), drawer.is("busy")), ("Device tools", false));
    assert!(page.roles("alert").is_empty());
}

/// ts: the drawer reports errors inline and asks for an app before a push
#[test]
fn the_drawer_reports_errors_inline_and_asks_for_an_app_before_a_push() {
    let mut host = TestHost::viewing(iphone());
    host.ui.tools_drawer_open = true;
    let mut page = Page::viewer(host, Some(ios_settings()));
    page.click("tools-appearance-light");
    let revision = page.host().actions.last().expect("the change was sent").0;
    page.update(|host| {
        let failed = Err("Could not change the appearance: boom".to_owned());
        finish_device_action(&mut host.ui, revision, failed);
    });
    assert!(page.alerts("Could not change the appearance: boom"));
    assert!(page.shows("Open an app first"));
}

/// ts: coordinates must both be finite and within range
#[test]
fn coordinates_must_both_be_finite_and_within_range() {
    assert_eq!(parse_coordinates("51.5", "-0.12"), Some((51.5, -0.12)));
    assert_eq!(parse_coordinates("", "1"), None);
    assert_eq!(parse_coordinates("91", "0"), None);
    assert_eq!(parse_coordinates("0", "-181"), None);
    assert_eq!(parse_coordinates("north", "0"), None);
}

fn duo_screen(orientation: DeviceOrientationValue, angle: f64, pose: Option<DuoPose>) -> DuoScreen {
    DuoScreen { screen_id: Some(3), orientation, hinge_angle: Some(angle), hinge_pose: pose }
}

fn duo(screen: DuoScreen, state: DuoControlState) -> Page {
    let mut host = TestHost::viewing(iphone());
    host.ui.set_duo_screen(Some(screen));
    host.ui.duo = state;
    Page::viewer(host, None)
}

fn pressed(node: &Spoken) -> bool {
    node.on()
}

/// ts: a half fold reads as a book when the phone is held upright and as a laptop when it is held sideways
#[test]
fn a_half_fold_reads_as_a_book_when_the_phone_is_held_upright_and_as_a_laptop_when_it_is_held_sideways() {
    // The inner display is mounted a quarter turn, so landscape_left is an upright phone.
    let upright = duo(duo_screen(DeviceOrientationValue::LandscapeLeft, 90.0, None), DuoControlState::default());
    assert!(pressed(&upright.button("Book")));
    assert!(!upright.has("Laptop"));
    let sideways = duo(duo_screen(DeviceOrientationValue::PortraitUpsideDown, 90.0, None), DuoControlState::default());
    assert!(pressed(&sideways.button("Laptop")));
    // The fold glyphs turn with the phone; the stance glyphs have one drawing.
    for fold in [DuoFold::Closed, DuoFold::Half, DuoFold::Open] {
        assert!(!duo_fold_icon(fold, true).name.ends_with("-turned"), "{fold:?}");
        assert!(duo_fold_icon(fold, false).name.ends_with("-turned"), "{fold:?}");
    }
    assert_eq!(duo_fold_label(DuoFold::Half, true), "Book");
    assert_eq!(duo_fold_label(DuoFold::Half, false), "Laptop");
}

/// ts: a stand is pressed on its own, and folds wait while a stand is landing
#[test]
fn a_stand_is_pressed_on_its_own_and_folds_wait_while_a_stand_is_landing() {
    let standing = duo_screen(DeviceOrientationValue::Portrait, 90.0, Some(DuoPose::Laptop));
    let laptop = duo(standing, DuoControlState::default());
    assert!(pressed(&laptop.button("Laptop stand")));
    // A sideways laptop stand's half fold is labelled Laptop; no fold shape claims the stand.
    for label in ["Closed", "Laptop", "Open"] {
        assert!(!pressed(&laptop.button(label)), "{label}");
    }
    for label in ["Closed", "Open"] {
        assert!(!laptop.button(label).disabled(), "{label}");
    }
    let requested = Some(DuoCommand::Pose(DuoPose::Laptop));
    let landing = duo(standing, DuoControlState { pending: true, requested, error: None });
    for label in ["Closed", "Open"] {
        assert!(landing.button(label).disabled(), "{label}");
    }
    assert!(!landing.button("Tent stand").disabled());
}

/// ts: leaving a stand turns the phone back to how it was held before the hinge moves
#[test]
fn leaving_a_stand_turns_the_phone_back_to_how_it_was_held_before_the_hinge_moves() {
    let turn = DuoCommand::Orientation(DeviceOrientationValue::LandscapeLeft);
    assert_eq!(duo_fold_commands(180.0, false, true, Some(3)), [DuoCommand::Angle(180.0)]);
    assert_eq!(duo_fold_commands(0.0, true, true, Some(3)), [turn, DuoCommand::Angle(0.0)]);
    assert_eq!(duo_fold_commands(90.0, true, false, Some(1)), [turn, DuoCommand::Angle(90.0)]);
}

/// ts: Duo controls render both groups and surface a failed command
#[test]
fn duo_controls_render_both_groups_and_surface_a_failed_command() {
    let mut host = TestHost::viewing(iphone());
    host.ui.input_connected = false;
    host.ui
        .set_duo_screen(Some(DuoScreen { screen_id: None, ..duo_screen(DeviceOrientationValue::Portrait, 0.0, None) }));
    host.ui.duo.error = Some("Device is disconnected.".to_owned());
    let page = Page::viewer(host, None);
    assert!(page.role("group", "Fold shape").is_some());
    assert!(page.role("group", "Device stance").is_some());
    assert!(pressed(&page.button("Closed")));
    assert!(page.button("Closed").disabled());
    assert!(page.alerts("Device is disconnected."));
}

fn android_drawer() -> Page {
    let mut host = TestHost::viewing(pixel());
    host.ui.tools_drawer_open = true;
    host.ui.foreground_app = Some("com.example.shop".to_owned());
    let settings = DeviceSettings {
        appearance: Some(DeviceAppearance::Light),
        text_size: Some(DeviceTextSize::Default),
        reduce_motion: Some(false),
        network_enabled: Some(true),
        ..DeviceSettings::default()
    };
    Page::viewer(host, Some(settings))
}

/// ts: an Android drawer offers only what an emulator can do
#[test]
fn an_android_drawer_offers_only_what_an_emulator_can_do() {
    let page = android_drawer();
    for title in ["App", "Emulator", "Location", "Permissions"] {
        assert!(page.role("heading", title).is_some(), "{title}");
    }
    assert!(page.role("heading", "Push notification").is_none());
    for absent in ["Liquid Glass", "Color filter", "VoiceOver", "Increase Contrast"] {
        assert!(!page.shows(absent), "{absent}");
    }
    assert!(page.switch("Network (Wi-Fi and data)").on());
    assert!(page.role("radiogroup", "Orientation").is_some());
    assert!(page.line("Landscape").is_some());
    assert!(page.has("Package name to launch"));
    assert!(page.has("Package name for permissions"));
    assert!(page.shows("com.example.shop"));
    // Android has no permission reset, and the emulator keeps its last location fix.
    assert!(!page.has("Reset"));
    assert!(!page.has("Clear"));
}

fn folding(fold: AndroidFoldSnapshot) -> Page {
    let mut host = TestHost::viewing(pixel());
    host.ui.android_fold = fold;
    Page::viewer(host, None)
}

/// ts: Android fold controls show the reported posture and a failed command
#[test]
fn android_fold_controls_show_the_reported_posture_and_a_failed_command() {
    let opened = AndroidFoldSnapshot {
        fold: Some(AndroidFoldState { supported: true, posture: Some(FoldPosture::Opened), hinge_angle: Some(180.0) }),
        angle: Some(180.0),
        pending: false,
        error: None,
    };
    let failed = AndroidFoldSnapshot { error: Some("Fold command timed out.".to_owned()), ..opened.clone() };
    let mut page = folding(failed);
    assert!(page.role("group", "Android fold controls").is_some());
    assert!(!pressed(&page.button("Fold device")));
    assert!(pressed(&page.button("Unfold device")));
    assert!(page.alerts("Fold command timed out."));
    page.click("android-fold-closed");
    let (host_id, device_id) = ("local".to_owned(), "emulator-5554".to_owned());
    let expected = DevicesCommand::SetAndroidFold { host_id, device_id, posture: "closed".to_owned() };
    assert_eq!(page.host().commands, [expected]);

    let pending = folding(AndroidFoldSnapshot { pending: true, ..opened });
    for name in ["Fold device", "Unfold device"] {
        assert!(pending.button(name).disabled(), "{name}");
    }
    let unsupported = folding(AndroidFoldSnapshot::default());
    assert!(!unsupported.has("Android fold controls"));
}

/// Not in the TS suite: every drawer control starts the action it names, one at a time.
#[test]
fn drawer_controls_start_their_actions() {
    let mut page = ios_drawer();
    page.click("tools-appearance-light");
    assert_eq!(page.host().actions(), [&DeviceActionKind::SetAppearance { value: DeviceAppearance::Light }]);
    // A second change waits for the first.
    page.click("tools-quit");
    assert_eq!(page.host().actions.len(), 1);
    let revision = page.host().actions[0].0;
    page.update(|host| {
        finish_device_action(&mut host.ui, revision, Ok(ios_settings()));
    });
    page.click("tools-quit");
    let quit = DeviceActionKind::TerminateApp { app_id: "com.example.app".to_owned() };
    assert_eq!(page.host().actions().last(), Some(&&quit));
    let revision = page.host().actions[1].0;
    page.update(|host| {
        finish_device_action(&mut host.ui, revision, Ok(ios_settings()));
        host.ui.tools.latitude = rune::TextEdit::new("51.5".to_owned());
        host.ui.tools.longitude = rune::TextEdit::new("-0.12".to_owned());
    });
    page.click("tools-set-location");
    let set = DeviceActionKind::SetLocation { latitude: 51.5, longitude: -0.12 };
    assert_eq!(page.host().actions().last(), Some(&&set));
}

/// Not in the TS suite: a Duo fold button sends the turn back and then the hinge, in order.
#[test]
fn folding_out_of_a_stand_sends_both_commands() {
    let standing = duo_screen(DeviceOrientationValue::Portrait, 90.0, Some(DuoPose::Laptop));
    let mut page = duo(standing, DuoControlState::default());
    page.update(|host| host.ui.duo_hold.stand_vertical = Some(true));
    page.click("duo-fold-open");
    let turn = DuoCommand::Orientation(DeviceOrientationValue::LandscapeLeft);
    assert_eq!(page.host().duo, [turn, DuoCommand::Angle(180.0)]);
}
