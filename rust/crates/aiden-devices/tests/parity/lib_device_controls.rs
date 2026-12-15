//! port-of: renderer/lib/device-controls.test.ts

use aiden_devices::client::DeviceControlsState;
use aiden_devices::shared::{DeviceAppearance, DeviceSettings};

/// ts: actions wait for settings, run one at a time, and adopt the confirmed settings
#[test]
fn actions_adopt_confirmed_settings() {
    let mut st = DeviceControlsState::default();
    assert!(st.settings.is_none());
    st.apply_read(0, Ok(DeviceSettings { appearance: Some(DeviceAppearance::Light), ..DeviceSettings::default() }));
    assert_eq!(st.settings.as_ref().unwrap().appearance, Some(DeviceAppearance::Light));
    assert!(st.last_error.is_none());
    st.apply_action_result(
        0,
        Ok(DeviceSettings { appearance: Some(DeviceAppearance::Dark), ..DeviceSettings::default() }),
    );
    assert_eq!(st.settings.as_ref().unwrap().appearance, Some(DeviceAppearance::Dark));
    assert!(st.last_error.is_none());
}

/// ts: a failed action keeps the last confirmed settings and reports the error
#[test]
fn failed_action_keeps_last_confirmed_settings() {
    let mut st = DeviceControlsState::default();
    st.apply_read(0, Ok(DeviceSettings { appearance: Some(DeviceAppearance::Light), ..DeviceSettings::default() }));
    st.apply_action_result(0, Err("simctl failed".to_string()));
    assert_eq!(st.settings.as_ref().unwrap().appearance, Some(DeviceAppearance::Light));
    assert_eq!(st.last_error.as_deref(), Some("simctl failed"));
    st.apply_action_result(
        0,
        Ok(DeviceSettings { appearance: Some(DeviceAppearance::Dark), ..DeviceSettings::default() }),
    );
    assert_eq!(st.settings.as_ref().unwrap().appearance, Some(DeviceAppearance::Dark));
    assert!(st.last_error.is_none());
}

/// ts: an action that settles after hide and reopen re-reads instead of trusting a stale read
#[test]
fn stale_read_after_hide_ignored() {
    let mut st = DeviceControlsState::default();
    let old_gen = st.generation;
    st.hide();
    assert!(st.generation > old_gen);
    st.apply_read(
        old_gen,
        Ok(DeviceSettings { appearance: Some(DeviceAppearance::Dark), ..DeviceSettings::default() }),
    );
    assert!(st.settings.is_none());
    st.apply_action_result(
        old_gen,
        Ok(DeviceSettings { appearance: Some(DeviceAppearance::Dark), ..DeviceSettings::default() }),
    );
    assert!(st.settings.is_none());
}

/// ts: a read that fails leaves settings unknown so controls stay disabled
#[test]
fn failed_read_leaves_settings_unknown() {
    let mut st = DeviceControlsState::default();
    st.apply_read(0, Err("offline".to_string()));
    assert!(st.settings.is_none());
    assert_eq!(st.last_error.as_deref(), Some("offline"));
}
