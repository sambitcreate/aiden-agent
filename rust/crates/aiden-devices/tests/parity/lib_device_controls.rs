//! port-of: renderer/lib/device-controls.test.ts
//!
//! Port of `renderer/lib/device-controls.test.ts`. The TS controls own the read and the action as
//! promises; here the host starts each one and answers with its revision.

use aiden_devices::client::{DeviceActionSettled, DeviceControls, DeviceControlsState};
use aiden_devices::shared::{DeviceAppearance, DeviceSettings};

fn appearance(value: DeviceAppearance) -> DeviceSettings {
    DeviceSettings { appearance: Some(value), ..DeviceSettings::default() }
}

fn settled(settings: Option<DeviceSettings>, error: Option<&str>) -> DeviceControlsState {
    DeviceControlsState { settings, pending: false, error: error.map(str::to_owned) }
}

/// Controls that are shown and have read a light appearance.
fn light_controls() -> DeviceControls {
    let mut controls = DeviceControls::default();
    let read = controls.show();
    controls.finish_read(read, Ok(appearance(DeviceAppearance::Light)));
    controls
}

/// ts: actions wait for settings, run one at a time, and adopt the confirmed settings
#[test]
fn actions_wait_for_settings_run_one_at_a_time_and_adopt_the_confirmed_settings() {
    let mut controls = DeviceControls::default();
    assert_eq!(controls.begin_action(), None);
    let read = controls.show();
    assert_eq!(controls.begin_action(), None);
    controls.finish_read(read, Ok(appearance(DeviceAppearance::Light)));
    assert_eq!(*controls.state(), settled(Some(appearance(DeviceAppearance::Light)), None));

    let first = controls.begin_action().unwrap();
    assert_eq!(controls.begin_action(), None);
    assert!(controls.state().pending);
    assert_eq!(controls.finish_action(first, Ok(appearance(DeviceAppearance::Dark))), DeviceActionSettled::Done);
    assert_eq!(*controls.state(), settled(Some(appearance(DeviceAppearance::Dark)), None));
}

/// ts: a failed action keeps the last confirmed settings and reports the error
#[test]
fn a_failed_action_keeps_the_last_confirmed_settings_and_reports_the_error() {
    let mut controls = light_controls();
    let action = controls.begin_action().unwrap();
    let error = "The simulator could not open the link: bad scheme";
    assert_eq!(controls.finish_action(action, Err(error.to_owned())), DeviceActionSettled::Done);
    assert_eq!(*controls.state(), settled(Some(appearance(DeviceAppearance::Light)), Some(error)));
}

/// ts: an action that settles after hide and reopen re-reads instead of trusting a stale read
#[test]
fn an_action_that_settles_after_hide_and_reopen_rereads() {
    let mut controls = light_controls();
    let action = controls.begin_action().unwrap();
    controls.hide();
    let reopened = controls.show();
    // The reopened read raced the host command and saw the old value.
    controls.finish_read(reopened, Ok(appearance(DeviceAppearance::Light)));
    let settled = controls.finish_action(action, Ok(appearance(DeviceAppearance::Dark)));
    let DeviceActionSettled::Reread(confirm) = settled else { panic!("expected a third read, got {settled:?}") };
    assert!(controls.state().pending, "the action settles only once the read confirms it");
    controls.finish_read(confirm, Ok(appearance(DeviceAppearance::Dark)));
    assert!(!controls.state().pending);
    assert_eq!(controls.state().settings, Some(appearance(DeviceAppearance::Dark)));
}

/// ts: a read that fails leaves settings unknown so controls stay disabled
#[test]
fn a_read_that_fails_leaves_settings_unknown_so_controls_stay_disabled() {
    let mut controls = DeviceControls::default();
    let read = controls.show();
    controls.finish_read(read, Err("Simulator is not booted".to_owned()));
    assert_eq!(*controls.state(), settled(None, Some("Simulator is not booted")));
    assert!(controls.disabled());
    // A read that lands after hide is ignored.
    let late = controls.show();
    controls.hide();
    controls.finish_read(late, Ok(appearance(DeviceAppearance::Dark)));
    assert_eq!(controls.state().settings, None);
}
