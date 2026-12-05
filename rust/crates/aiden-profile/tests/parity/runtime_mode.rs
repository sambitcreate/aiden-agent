//! port-of: main/runtime-mode.test.ts

use aiden_core::EnvSnapshot;
use aiden_profile::is_development_runtime;

/// ts: unpackaged apps default to development without relying on a renderer URL
#[test]
fn unpackaged_apps_default_to_development_without_relying_on_a_renderer_url() {
    assert!(is_development_runtime(&EnvSnapshot::empty(), false));
    assert!(is_development_runtime(&EnvSnapshot::from_pairs([("AIDEN_RENDERER_URL", "")]), false));
}

/// ts: packaged apps default to production
#[test]
fn packaged_apps_default_to_production() {
    assert!(!is_development_runtime(&EnvSnapshot::empty(), true));
}

/// ts: an explicit profile wins over packaging state
#[test]
fn an_explicit_profile_wins_over_packaging_state() {
    assert!(is_development_runtime(&EnvSnapshot::from_pairs([("AIDEN_RUNTIME_PROFILE", "development")]), true));
    assert!(!is_development_runtime(&EnvSnapshot::from_pairs([("AIDEN_RUNTIME_PROFILE", "production")]), false));
}
