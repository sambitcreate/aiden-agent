//! port-of: main/services/studio/feature-flags.test.ts

use std::collections::BTreeMap;

use aiden_design_core::feature_flags::{
    CREATE_IMAGES_FEATURE_FLAG, DESIGN_LIVE_KILL_SWITCH, DESIGN_MODE_KILL_SWITCH, StudioCapabilities,
    design_live_enabled, design_mode_enabled, studio_assets_enabled, studio_capabilities,
};

const RETIRED_DESIGN_STUDIO_FLAG: &str = "AIDEN_EXPERIMENTAL_DESIGN_STUDIO";
const OLD_DESIGN_MODE_FLAG: &str = "AIDEN_EXPERIMENTAL_DESIGN_MODE";
const OLD_DESIGN_LIVE_FLAG: &str = "AIDEN_EXPERIMENTAL_DESIGN_LIVE";

fn env_from(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|&(k, v)| (k.to_owned(), v.to_owned())).collect()
}

/// ts: Create Images stays off unless its own experimental flag is set
#[test]
fn create_images_stays_off_unless_its_own_experimental_flag_is_set() {
    let caps = studio_capabilities(&[(DESIGN_MODE_KILL_SWITCH, "0")]);
    assert!(!caps.create_images);
    assert!(!caps.design_mode);

    let caps = studio_capabilities(&[(DESIGN_MODE_KILL_SWITCH, "0"), (CREATE_IMAGES_FEATURE_FLAG, " TRUE ")]);
    assert!(caps.create_images);
    assert!(!caps.design_mode);

    for value in ["0", "", "yes", "on", "false"] {
        let caps = studio_capabilities(&[(DESIGN_MODE_KILL_SWITCH, "0"), (CREATE_IMAGES_FEATURE_FLAG, value)]);
        assert!(!caps.create_images, "{value}");
        assert!(!caps.design_mode, "{value}");
    }
}

/// ts: the retired Design Studio flag turns nothing on
#[test]
fn the_retired_design_studio_flag_turns_nothing_on() {
    let env = env_from(&[(DESIGN_MODE_KILL_SWITCH, "0"), (RETIRED_DESIGN_STUDIO_FLAG, "1")]);
    let caps = studio_capabilities(&env);
    assert_eq!(caps, StudioCapabilities { create_images: false, design_mode: false, design_live: false });
    assert!(!studio_assets_enabled(&[(RETIRED_DESIGN_STUDIO_FLAG, "1")]));
}

/// ts: the shared asset store opens only while Create Images is on
#[test]
fn the_shared_asset_store_opens_only_while_create_images_is_on() {
    assert!(!studio_assets_enabled(&env_from(&[])));
    assert!(studio_assets_enabled(&[(CREATE_IMAGES_FEATURE_FLAG, "1")]));
    assert!(studio_assets_enabled(&[(CREATE_IMAGES_FEATURE_FLAG, "true")]));
}

/// ts: design mode is on unless AIDEN_DESIGN_MODE turns it off
#[test]
fn design_mode_is_on_unless_aiden_design_mode_turns_it_off() {
    assert_eq!(DESIGN_MODE_KILL_SWITCH, "AIDEN_DESIGN_MODE");
    assert!(design_mode_enabled(&env_from(&[])));
    for value in ["0", " false ", "OFF", "no"] {
        assert!(!design_mode_enabled(&[(DESIGN_MODE_KILL_SWITCH, value)]), "{value}");
    }
    for value in ["1", "", "true", "yes", "maybe"] {
        assert!(design_mode_enabled(&[(DESIGN_MODE_KILL_SWITCH, value)]), "{value}");
    }
    assert!(design_mode_enabled(&[(OLD_DESIGN_MODE_FLAG, "0")]));
    assert!(!design_mode_enabled(&[(DESIGN_MODE_KILL_SWITCH, "0"), (OLD_DESIGN_MODE_FLAG, "1")]));
    assert!(design_mode_enabled(&[(RETIRED_DESIGN_STUDIO_FLAG, "0")]));
}

/// ts: design mode and Create Images are independent capabilities
#[test]
fn design_mode_and_create_images_are_independent_capabilities() {
    let caps = studio_capabilities(&env_from(&[]));
    assert!(!caps.create_images && caps.design_mode);
    let caps = studio_capabilities(&[(CREATE_IMAGES_FEATURE_FLAG, "1")]);
    assert!(caps.create_images && caps.design_mode);
    let caps = studio_capabilities(&[(DESIGN_MODE_KILL_SWITCH, "0"), (CREATE_IMAGES_FEATURE_FLAG, "1")]);
    assert!(caps.create_images && !caps.design_mode);
}

/// ts: design mode does not open the shared asset store
#[test]
fn design_mode_does_not_open_the_shared_asset_store() {
    assert!(!studio_assets_enabled(&env_from(&[])));
}

/// ts: live apps are on by default unless AIDEN_DESIGN_LIVE turns them off
#[test]
fn live_apps_are_on_by_default_unless_aiden_design_live_turns_them_off() {
    assert_eq!(DESIGN_LIVE_KILL_SWITCH, "AIDEN_DESIGN_LIVE");
    assert!(design_live_enabled(&env_from(&[])));
    for value in ["0", " false ", "OFF", "no"] {
        assert!(!design_live_enabled(&[(DESIGN_LIVE_KILL_SWITCH, value)]), "{value}");
    }
    for value in ["1", "", "true", "yes", "maybe"] {
        assert!(design_live_enabled(&[(DESIGN_LIVE_KILL_SWITCH, value)]), "{value}");
    }
    assert!(design_live_enabled(&[(OLD_DESIGN_LIVE_FLAG, "0")]));
    assert!(!design_live_enabled(&[(DESIGN_LIVE_KILL_SWITCH, "0"), (OLD_DESIGN_LIVE_FLAG, "1")]));
}

/// ts: live apps stay off whenever design mode is off, and studioCapabilities reports both
#[test]
fn live_apps_stay_off_whenever_design_mode_is_off_and_studio_capabilities_reports_both() {
    assert!(!design_live_enabled(&[(DESIGN_MODE_KILL_SWITCH, "0")]));
    assert!(!design_live_enabled(&[(DESIGN_MODE_KILL_SWITCH, "0"), (DESIGN_LIVE_KILL_SWITCH, "1")]));
    assert!(!design_live_enabled(&[(DESIGN_MODE_KILL_SWITCH, "0"), (OLD_DESIGN_LIVE_FLAG, "1")]));
    assert_eq!(
        studio_capabilities(&env_from(&[])),
        StudioCapabilities { create_images: false, design_mode: true, design_live: true }
    );
    assert_eq!(
        studio_capabilities(&[(DESIGN_LIVE_KILL_SWITCH, "0")]),
        StudioCapabilities { create_images: false, design_mode: true, design_live: false }
    );
    assert_eq!(
        studio_capabilities(&[(DESIGN_MODE_KILL_SWITCH, "0")]),
        StudioCapabilities { create_images: false, design_mode: false, design_live: false }
    );
}
