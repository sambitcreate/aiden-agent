//! port-of: main/runtime-profile-core.test.ts

use std::path::{Path, PathBuf};

use aiden_core::EnvSnapshot;
use aiden_profile::{
    AIDEN_CONFIG_DIR_ENV, AIDEN_DEV_GLOBAL_SHORTCUTS_ENV, AIDEN_RUNTIME_PROFILE_ENV, RuntimeProfile, RuntimeProfileId,
    RuntimeProfileInput, resolve_runtime_profile,
};

fn app_data_path() -> PathBuf {
    Path::new("/Users/person/Library/Application Support").to_path_buf()
}

fn home_path() -> PathBuf {
    Path::new("/Users/person").to_path_buf()
}

fn resolve(is_packaged: bool, env: &EnvSnapshot, explicit: Option<&str>) -> Result<RuntimeProfile, String> {
    let app_data = app_data_path();
    let home = home_path();
    resolve_runtime_profile(&RuntimeProfileInput {
        app_data_path: &app_data,
        explicit_user_data_path: explicit,
        home_path: &home,
        is_packaged,
        environment: env,
    })
    .map_err(|e| e.to_string())
}

/// ts: packaged production preserves the production name and storage roots
#[test]
fn packaged_production_preserves_the_production_name_and_storage_roots() {
    let profile = resolve(true, &EnvSnapshot::empty(), None).unwrap();
    assert_eq!(profile.id, RuntimeProfileId::Production);
    assert_eq!(profile.app_name, "Aiden Agent");
    assert_eq!(profile.user_data_path, app_data_path().join("Aiden Agent"));
    assert_eq!(profile.session_data_path, profile.user_data_path);
    assert_eq!(profile.config_dir, home_path().join(".aiden"));
    assert!(profile.global_shortcuts_enabled);
    assert!(profile.updates_enabled);
}

/// ts: unpackaged development has a visible name and entirely separate roots
#[test]
fn unpackaged_development_has_a_visible_name_and_entirely_separate_roots() {
    let production = resolve(true, &EnvSnapshot::empty(), None).unwrap();
    let development = resolve(false, &EnvSnapshot::empty(), None).unwrap();
    assert_eq!(development.id, RuntimeProfileId::Development);
    assert_eq!(development.app_name, "Aiden Agent Dev");
    assert_eq!(development.user_data_path, app_data_path().join("Aiden Agent Dev"));
    assert_eq!(development.session_data_path, development.user_data_path);
    assert_eq!(development.config_dir, home_path().join(".aiden-dev"));
    assert!(!development.global_shortcuts_enabled);
    assert!(!development.updates_enabled);
    assert_ne!(development.user_data_path, production.user_data_path);
    assert_ne!(development.config_dir, production.config_dir);
    assert_ne!(development.logs_path, production.logs_path);
    assert_ne!(development.crash_dumps_path, production.crash_dumps_path);
}

/// ts: an explicit profile wins over packaging state
#[test]
fn an_explicit_profile_wins_over_packaging_state() {
    let dev = EnvSnapshot::from_pairs([(AIDEN_RUNTIME_PROFILE_ENV, "development")]);
    assert_eq!(resolve(true, &dev, None).unwrap().id, RuntimeProfileId::Development);
    let prod = EnvSnapshot::from_pairs([(AIDEN_RUNTIME_PROFILE_ENV, "production")]);
    assert_eq!(resolve(false, &prod, None).unwrap().id, RuntimeProfileId::Production);
}

/// ts: invalid profiles and relative portable roots fail closed
#[test]
fn invalid_profiles_and_relative_portable_roots_fail_closed() {
    let staging = EnvSnapshot::from_pairs([(AIDEN_RUNTIME_PROFILE_ENV, "staging")]);
    let error = resolve(false, &staging, None).unwrap_err();
    assert!(error.contains("must be \"production\" or \"development\""), "{error}");
    assert_eq!(error, "AIDEN_RUNTIME_PROFILE must be \"production\" or \"development\"; received \"staging\".");
    let relative = EnvSnapshot::from_pairs([(AIDEN_CONFIG_DIR_ENV, "relative/config")]);
    let error = resolve(false, &relative, None).unwrap_err();
    assert!(error.contains("must be an absolute path"), "{error}");
}

/// ts: an absolute portable override is preserved for either profile
#[test]
fn an_absolute_portable_override_is_preserved_for_either_profile() {
    let env = EnvSnapshot::from_pairs([(AIDEN_CONFIG_DIR_ENV, "/Volumes/Aiden Config/")]);
    assert_eq!(resolve(false, &env, None).unwrap().config_dir, Path::new("/Volumes/Aiden Config"));
}

/// ts: development global shortcuts are opt-in
#[test]
fn development_global_shortcuts_are_opt_in() {
    let env = EnvSnapshot::from_pairs([(AIDEN_DEV_GLOBAL_SHORTCUTS_ENV, "1")]);
    assert!(resolve(false, &env, None).unwrap().global_shortcuts_enabled);
}

/// ts: an explicit Electron user-data root is preserved and contains all derived state
#[test]
fn an_explicit_electron_user_data_root_is_preserved_and_contains_all_derived_state() {
    let explicit = Path::new("/private/soak/user-data");
    let profile = resolve(true, &EnvSnapshot::empty(), Some("/private/soak/user-data/")).unwrap();
    assert_eq!(profile.user_data_path, explicit);
    assert_eq!(profile.session_data_path, explicit);
    assert_eq!(profile.logs_path, explicit.join("logs"));
    assert_eq!(profile.crash_dumps_path, explicit.join("Crashpad"));
}

/// ts: a relative explicit Electron user-data root fails closed
#[test]
fn a_relative_explicit_electron_user_data_root_fails_closed() {
    let error = resolve(true, &EnvSnapshot::empty(), Some("relative/user-data")).unwrap_err();
    assert!(error.contains("user-data directory must be absolute"), "{error}");
}

/// ts: an empty explicit Electron user-data switch fails closed
#[test]
fn an_empty_explicit_electron_user_data_switch_fails_closed() {
    let error = resolve(true, &EnvSnapshot::empty(), Some("")).unwrap_err();
    assert!(error.contains("user-data directory cannot be empty"), "{error}");
}
