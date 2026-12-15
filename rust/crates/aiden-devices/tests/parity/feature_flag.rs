//! port-of: main/services/devices/feature-flag.test.ts

use std::collections::HashMap;

use aiden_devices::feature_flag::{DEVICES_FEATURE_FLAG, devices_enabled};

fn env_with(val: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    m.insert(DEVICES_FEATURE_FLAG.to_string(), val.to_string());
    m
}

/// ts: simulator devices ship on for macOS with an explicit kill switch
#[test]
fn simulator_devices_ship_on_macos_with_kill_switch() {
    assert!(devices_enabled(&HashMap::new(), "darwin"));
    assert!(devices_enabled(&env_with("1"), "darwin"));
    assert!(devices_enabled(&env_with(" TRUE "), "darwin"));
    assert!(!devices_enabled(&env_with("0"), "darwin"));
    assert!(!devices_enabled(&env_with(" false "), "darwin"));
    assert!(!devices_enabled(&env_with(""), "darwin"));
    assert!(!devices_enabled(&env_with("yes"), "darwin"));
}

/// ts: simulator devices stay off outside macOS whatever the flag says
#[test]
fn simulator_devices_stay_off_outside_macos() {
    assert!(!devices_enabled(&HashMap::new(), "linux"));
    assert!(!devices_enabled(&env_with("1"), "linux"));
    assert!(!devices_enabled(&HashMap::new(), "win32"));
    assert!(!devices_enabled(&env_with("1"), "win32"));
}
