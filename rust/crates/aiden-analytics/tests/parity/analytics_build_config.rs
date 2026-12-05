//! port-of: scripts/analytics-build-config.test.mjs
//!
//! The Rust build carries the key the same way: only the `distribution` cargo feature reads
//! `AIDEN_POSTHOG_PROJECT_KEY` at compile time, every other build compiles the keyless config.

use aiden_analytics::build_config::{
    ANALYTICS_BUILD_CONFIG, AnalyticsBuildConfig, Channel, KEYLESS_BUILD_CONFIG, resolve_analytics_build_config,
};
use aiden_analytics::{TransportKind, available_transports};
use aiden_testkit::{repo_file, repo_root};

const KEY: &str = "phc_abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG";

/// ts: only a distribution build carries the project key
#[test]
fn only_a_distribution_build_carries_the_project_key() {
    assert_eq!(resolve_analytics_build_config(false, Some(KEY), "1.40.0"), Ok(None));
    let padded = format!(" {KEY}\n");
    let resolved = resolve_analytics_build_config(true, Some(&padded), "1.40.0").unwrap().unwrap();
    assert_eq!(resolved.config, AnalyticsBuildConfig { project_key: Some(KEY), channel: Channel::Release });
    assert_eq!(resolved.warning, None);
    let beta = resolve_analytics_build_config(true, Some(KEY), "1.41.0-beta.2").unwrap().unwrap();
    assert_eq!(beta.config.channel, Channel::Beta);
}

/// ts: a distribution build without a key warns and stays keyless; a malformed key fails
#[test]
fn a_distribution_build_without_a_key_warns_and_stays_keyless() {
    let resolved = resolve_analytics_build_config(true, None, "1.40.0").unwrap().unwrap();
    assert_eq!(resolved.config, AnalyticsBuildConfig { project_key: None, channel: Channel::Release });
    assert!(resolved.warning.is_some_and(|w| w.contains("AIDEN_POSTHOG_PROJECT_KEY")));
    let error = resolve_analytics_build_config(true, Some("sk-live-secret"), "1.40.0").unwrap_err();
    let message = error.to_string();
    assert!(message.contains("not a PostHog project key"));
    assert!(!message.contains("sk-live-secret"));
}

/// ts: the bundle carries the key only when the plugin supplies it
#[test]
fn the_bundle_carries_the_key_only_when_the_plugin_supplies_it() {
    // The committed (default-feature) build is keyless and on the dev channel.
    assert_eq!(KEYLESS_BUILD_CONFIG, AnalyticsBuildConfig { project_key: None, channel: Channel::Dev });
    #[cfg(not(feature = "distribution"))]
    assert_eq!(ANALYTICS_BUILD_CONFIG, KEYLESS_BUILD_CONFIG);
    #[cfg(feature = "distribution")]
    assert_ne!(ANALYTICS_BUILD_CONFIG.channel, Channel::Dev);
}

/// ts: the ordinary build options keep the committed keyless module
#[test]
fn the_ordinary_build_options_keep_the_committed_keyless_module() {
    // The crate's default feature set never includes `distribution`, so only the two network-free
    // transports exist in an ordinary build.
    let manifest = repo_file("rust/crates/aiden-analytics/Cargo.toml");
    let default_line = manifest.lines().find(|line| line.trim_start().starts_with("default"));
    assert!(default_line.is_none_or(|line| !line.contains("distribution")), "{default_line:?}");
    #[cfg(not(feature = "distribution"))]
    assert_eq!(available_transports(), &[TransportKind::Noop, TransportKind::Log]);
    #[cfg(feature = "distribution")]
    assert!(available_transports().contains(&TransportKind::Noop));

    // No other crate turns the feature on unconditionally through a dependency declaration.
    let crates = repo_root().join("rust/crates");
    for entry in std::fs::read_dir(crates).unwrap().flatten() {
        let path = entry.path().join("Cargo.toml");
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        for line in text.lines().filter(|line| line.contains("aiden-analytics") && line.contains('{')) {
            assert!(!line.contains("\"distribution\""), "{} enables distribution: {line}", path.display());
        }
    }
}

/// ts: product analytics ships no renderer SDK, feature flags or replay
#[test]
fn product_analytics_ships_no_renderer_sdk_feature_flags_or_replay() {
    let lock = repo_file("rust/Cargo.lock");
    let offending: Vec<&str> = lock
        .lines()
        .filter_map(|line| line.strip_prefix("name = \""))
        .map(|name| name.trim_end_matches('"'))
        .filter(|name| name.contains("posthog") || name.contains("replay") || name.contains("rrweb"))
        .collect();
    assert!(offending.is_empty(), "Cargo.lock may carry no analytics SDK: {offending:?}");
}
