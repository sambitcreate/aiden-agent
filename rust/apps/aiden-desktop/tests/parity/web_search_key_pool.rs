//! port-of: main/handlers/web-search-key-pool.test.ts
//!
//! The TS cases drive the IPC handlers over a fake secret port; here the real app's key store
//! encrypts through a process-local keyring.

use aiden_core::{EnvSnapshot, Platform};
use aiden_desktop::App;
use aiden_desktop::hosts::web_search::{
    web_search_key_pool_add, web_search_key_pool_get, web_search_key_pool_remove, web_search_key_pool_reorder,
    web_search_key_pool_reset_cooldown, web_search_key_pool_set_strategy,
};
use aiden_desktop::launch::{bootstrap, launch_env, test_profile};
use aiden_desktop::providers::services::install_memory_keyring_for_test;
use aiden_web::search::key_pool::{CooldownReason, KeyPoolStrategy, KeyPoolTracker, RendererState};
use tempfile::TempDir;

fn app(env: EnvSnapshot) -> (TempDir, App) {
    install_memory_keyring_for_test();
    let root = tempfile::tempdir().unwrap();
    let paths = test_profile(root.path());
    bootstrap(&paths).unwrap();
    let app = App::new(paths, launch_env(&env, Platform::MacOs, (1280.0, 800.0)));
    (root, app)
}

/// The process-wide tracker the search turns and Settings share.
fn tracker() -> std::sync::Arc<KeyPoolTracker> {
    KeyPoolTracker::shared(|| std::sync::Arc::new(|| 5_000))
}

fn ids(state: &RendererState) -> Vec<&str> {
    state.entries.iter().map(|entry| entry.id.as_str()).collect()
}

/// ts: renderer round trip adds, reorders, and removes keys and only ever returns redacted state
#[test]
fn round_trip_adds_reorders_and_removes_with_redacted_state() {
    let (_root, mut app) = app(EnvSnapshot::default());
    assert!(web_search_key_pool_get(&app, "tavily").unwrap().entries.is_empty());

    web_search_key_pool_add(&mut app, "tavily", "tvly-secret-one", Some("Personal")).unwrap();
    let added = web_search_key_pool_add(&mut app, "tavily", "tvly-secret-two", None).unwrap();
    let second = added.entries[1].id.clone();
    assert_eq!(ids(&added), ["primary", second.as_str()]);
    let labels: Vec<_> = added.entries.iter().map(|entry| entry.label.as_str()).collect();
    assert_eq!(labels, ["Personal", "Key 2"]);
    assert_eq!(added.max_entries, 8);

    let order = [second.clone(), "primary".to_owned()];
    let reordered = web_search_key_pool_reorder(&mut app, "tavily", &order).unwrap();
    assert_eq!(ids(&reordered), [second.as_str(), "primary"]);
    let strategy = web_search_key_pool_set_strategy(&mut app, "tavily", KeyPoolStrategy::RoundRobin).unwrap();
    assert_eq!(strategy.strategy, KeyPoolStrategy::RoundRobin);

    let removed = web_search_key_pool_remove(&mut app, "tavily", &second).unwrap();
    assert_eq!(ids(&removed), ["primary"]);

    for state in [added, reordered, strategy, removed] {
        assert!(!format!("{state:?}").contains("tvly-secret"));
    }
}

/// ts: cooldowns are visible to the renderer and can be cleared manually
#[test]
fn cooldowns_are_visible_and_can_be_cleared() {
    let (_root, mut app) = app(EnvSnapshot::default());
    web_search_key_pool_add(&mut app, "tavily", "tvly-a", None).unwrap();
    let second = web_search_key_pool_add(&mut app, "tavily", "tvly-b", None).unwrap().entries[1].id.clone();
    tracker().record_failure("tavily", &second, CooldownReason::Quota);

    let cooling = web_search_key_pool_get(&app, "tavily").unwrap();
    assert!(cooling.entries[0].cooldown.is_none());
    let cooldown = cooling.entries[1].cooldown.as_ref().unwrap();
    assert_eq!(cooldown.reason, CooldownReason::Quota);
    assert!(cooldown.until > cooling.observed_at);

    let reset = web_search_key_pool_reset_cooldown(&mut app, "tavily", &second).unwrap();
    assert!(reset.entries[1].cooldown.is_none());

    // Removing a cooling key forgets its cooldown so a reused id starts clean.
    tracker().record_failure("tavily", &second, CooldownReason::Auth);
    web_search_key_pool_remove(&mut app, "tavily", &second).unwrap();
    assert!(tracker().cooldown("tavily", &second).is_none());
}

/// ts: foreign senders, unsupported providers, rollout fences, and closed documents are refused
#[test]
fn unsupported_providers_bad_entries_and_rollout_fences_are_refused() {
    let (_root, mut open) = app(EnvSnapshot::default());
    assert!(web_search_key_pool_get(&open, "brave").unwrap_err().contains("does not support"));
    let refused = web_search_key_pool_reset_cooldown(&mut open, "tavily", "../escape").unwrap_err();
    assert!(refused.contains("Invalid Web Search key entry"));

    // The provider zoo switched off for this launch fences credential changes, not reads.
    let off = EnvSnapshot::from_pairs([("AIDEN_WEB_SEARCH_PROVIDER_ZOO_ENABLED", "0")]);
    let (_root, mut fenced) = app(off);
    assert!(web_search_key_pool_add(&mut fenced, "tavily", "tvly-a", None).is_err());
    assert!(web_search_key_pool_get(&fenced, "tavily").unwrap().entries.is_empty());
}
