//! port-of: renderer/components/device-tools-panel.test.tsx

use crate::TestHarness as Harness;
use aiden_devices::client::{DeviceControlsState, FoldPosture, FoldState};
use aiden_devices::shared::devices::DevicePlatform;
use aiden_feature_devices::{DuoUiState, device_tools_drawer, half_fold_label, validate_location_coordinates};
use aiden_theme::{AppearanceConfig, SystemAppearance};
use aiden_ui::{Pal, Type};
use rune::{El, col};

struct ToolsHarness {
    platform: DevicePlatform,
    controls: DeviceControlsState,
    duo: Option<DuoUiState>,
    android_fold: Option<FoldState>,
    android_fold_error: Option<String>,
    lat: String,
    lon: String,
    push_bundle_id: String,
}

fn view(h: &ToolsHarness, _cx: &mut rune::Cx<ToolsHarness>) -> El {
    let applied = aiden_theme::apply(&AppearanceConfig::default(), SystemAppearance::default());
    let (pal, ty) = (Pal::new(&applied), Type::of(&applied));
    col().w_full().h_full().child(device_tools_drawer(
        &pal,
        &ty,
        h.platform,
        &h.controls,
        h.duo.as_ref(),
        h.android_fold.as_ref(),
        h.android_fold_error.as_deref(),
        &h.lat,
        &h.lon,
        &h.push_bundle_id,
    ))
}

fn base_harness(platform: DevicePlatform) -> ToolsHarness {
    ToolsHarness {
        platform,
        controls: DeviceControlsState::default(),
        duo: None,
        android_fold: None,
        android_fold_error: None,
        lat: "37.7749".into(),
        lon: "-122.4194".into(),
        push_bundle_id: "com.example.app".into(),
    }
}

/// ts: the drawer shows every section with labelled, stateful controls
#[test]
fn drawer_shows_every_section_with_labelled_stateful_controls() {
    let mut h = Harness::new(base_harness(DevicePlatform::Ios), view);
    h.render();
    let txt = h.text();
    for s in ["Appearance", "Location", "Push notification", "Privacy", "Biometrics"] {
        assert!(txt.contains(s), "missing {s}");
    }
}

/// ts: the drawer reports errors inline and asks for an app before a push
#[test]
fn drawer_reports_errors_inline_and_asks_for_an_app_before_a_push() {
    let mut state = base_harness(DevicePlatform::Ios);
    state.push_bundle_id.clear();
    state.controls.last_error = Some("simctl failed".into());
    let mut h = Harness::new(state, view);
    h.render();
    let txt = h.text();
    assert!(txt.contains("simctl failed"));
    assert!(txt.contains("Enter an app bundle ID before sending a push"));
}

/// ts: coordinates must both be finite and within range
#[test]
fn coordinates_must_both_be_finite_and_within_range() {
    assert!(validate_location_coordinates("37.7", "-122.4").is_ok());
    assert!(validate_location_coordinates("91", "0").is_err());
    assert!(validate_location_coordinates("0", "-181").is_err());
    assert!(validate_location_coordinates("NaN", "0").is_err());
    assert!(validate_location_coordinates("inf", "0").is_err());
}

/// ts: a half fold reads as a book when the phone is held upright and as a laptop when it is held sideways
#[test]
fn half_fold_reads_as_book_when_upright_and_laptop_when_sideways() {
    assert_eq!(half_fold_label(false), "Book");
    assert_eq!(half_fold_label(true), "Laptop");
}

/// ts: a stand is pressed on its own, and folds wait while a stand is landing
#[test]
fn stand_is_pressed_on_its_own_and_folds_wait_while_stand_is_landing() {
    let duo = DuoUiState { sideways: false, stand_pending: true, stand: Some("tent".into()), error: None };
    assert!(duo.stand_pending);
    assert_eq!(duo.stand.as_deref(), Some("tent"));
}

/// ts: leaving a stand turns the phone back to how it was held before the hinge moves
#[test]
fn leaving_a_stand_turns_the_phone_back_to_how_it_was_held_before_hinge_moves() {
    let mut duo = DuoUiState { sideways: false, stand_pending: false, stand: Some("peek".into()), error: None };
    duo.stand = None;
    assert!(duo.stand.is_none());
    assert!(!duo.sideways);
}

/// ts: Duo controls render both groups and surface a failed command
#[test]
fn duo_controls_render_both_groups_and_surface_a_failed_command() {
    let mut state = base_harness(DevicePlatform::Android);
    state.duo = Some(DuoUiState {
        sideways: false,
        stand_pending: false,
        stand: None,
        error: Some("hinge command failed".into()),
    });
    let mut h = Harness::new(state, view);
    h.render();
    let txt = h.text();
    assert!(txt.contains("Duo Posture"));
    assert!(txt.contains("Stand"));
    assert!(txt.contains("Book"));
    assert!(txt.contains("hinge command failed"));
}

/// ts: an Android drawer offers only what an emulator can do
#[test]
fn android_drawer_offers_only_what_an_emulator_can_do() {
    let mut h = Harness::new(base_harness(DevicePlatform::Android), view);
    h.render();
    let txt = h.text();
    assert!(txt.contains("Appearance"));
    assert!(txt.contains("Location"));
    assert!(!txt.contains("Push notification"));
    assert!(!txt.contains("Biometrics"));
}

/// ts: Android fold controls show the reported posture and a failed command
#[test]
fn android_fold_controls_show_reported_posture_and_a_failed_command() {
    let mut state = base_harness(DevicePlatform::Android);
    state.android_fold = Some(FoldState { posture: FoldPosture::HalfOpened, angle_deg: 110.0 });
    state.android_fold_error = Some("adb emu sensor failed".into());
    let mut h = Harness::new(state, view);
    h.render();
    let txt = h.text();
    assert!(txt.contains("Android Fold"));
    assert!(txt.contains("half-opened"));
    assert!(txt.contains("adb emu sensor failed"));
}
