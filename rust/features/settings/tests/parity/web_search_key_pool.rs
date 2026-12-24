//! port-of: renderer/components/settings/web-search-key-pool.test.tsx

use std::rc::Rc;

use aiden_feature_settings::Look;
use aiden_feature_settings::web_search::{
    KeyPoolListCallbacks, web_search_key_pool_entry_status, web_search_key_pool_list,
};
use aiden_rune_test::Harness;
use aiden_ui::components::text::BadgeColor;
use aiden_web::search::key_pool::{Cooldown, CooldownReason, KeyPoolStrategy, RendererEntry, RendererState};
use rune::{Cx, El, col};

use crate::{has_text, states, texts};

const NOW: i64 = 1_000_000;

struct PoolListState {
    entries: Vec<RendererEntry>,
}

fn entry(id: &str, label: &str, cooldown: Option<Cooldown>) -> RendererEntry {
    RendererEntry { id: id.to_owned(), label: label.to_owned(), added_at: 1, cooldown }
}

fn mount(entries: Vec<RendererEntry>) -> Harness<PoolListState> {
    fn view(s: &PoolListState, _cx: &mut Cx<PoolListState>) -> El {
        let look = Look::fallback(false);
        let state = RendererState {
            provider_id: "tavily".to_owned(),
            strategy: KeyPoolStrategy::Ordered,
            max_entries: 8,
            observed_at: NOW,
            entries: s.entries.clone(),
        };
        let list = web_search_key_pool_list::<PoolListState>(
            "test-pool",
            "Tavily",
            &state,
            NOW,
            false,
            KeyPoolListCallbacks {
                on_move: Rc::new(|_, _, _| {}),
                on_remove: Rc::new(|_, _| {}),
                on_reset_cooldown: Rc::new(|_, _| {}),
            },
            &look,
        );
        col().w_full().padding(16.0).child(list)
    }
    Harness::mount(PoolListState { entries }, view, (900.0, 600.0), false)
}

fn button_disabled(h: &Harness<PoolListState>, label: &str) -> bool {
    let key = h.by_role("button", label).unwrap_or_else(|| panic!("button {label} rendered")).key().to_owned();
    states(h, &key).iter().any(|s| s == "disabled")
}

/// ts: pooled keys render in use order with their cooldown state and a retry action only while cooling
#[test]
fn pooled_keys_render_in_use_order_with_their_cooldown_state_and_a_retry_action_only_while_cooling() {
    let h = mount(vec![
        entry("primary", "Personal", None),
        entry(
            "team1",
            "Team",
            Some(Cooldown { reason: CooldownReason::Quota, until: NOW + 45_000, consecutive_failures: 1 }),
        ),
        entry(
            "team2",
            "Old",
            Some(Cooldown { reason: CooldownReason::Auth, until: NOW + 15 * 60_000, consecutive_failures: 1 }),
        ),
    ]);

    let all_text = texts(&h).join("\n");
    assert!(all_text.find("Personal").unwrap() < all_text.find("Team").unwrap());
    assert!(all_text.find("Team").unwrap() < all_text.find("Old").unwrap());
    assert!(h.by_role("list", "Tavily API keys, in use order").is_some());

    assert!(has_text(&h, "Active"));
    assert!(h.by_role("button", "Retry Personal now").is_none());

    assert!(has_text(&h, "Rate limited · retry in 45s"));
    assert!(h.by_role("button", "Retry Team now").is_some());

    assert!(has_text(&h, "Rejected · retry in 15m"));
    assert!(h.by_role("button", "Retry Old now").is_some());
}

/// ts: move controls are disabled at the ends of the list
#[test]
fn move_controls_are_disabled_at_the_ends_of_the_list() {
    let h = mount(vec![entry("a", "First", None), entry("b", "Last", None)]);
    assert!(button_disabled(&h, "Move First up"));
    assert!(!button_disabled(&h, "Move First down"));
    assert!(!button_disabled(&h, "Move Last up"));
    assert!(button_disabled(&h, "Move Last down"));
    assert!(!button_disabled(&h, "Remove First"));
}

/// ts: an empty pool explains how to add a key
#[test]
fn an_empty_pool_explains_how_to_add_a_key() {
    let h = mount(vec![]);
    assert!(has_text(&h, "No Tavily keys saved yet. Add one below."));
    assert!(h.by_role("list", "Tavily API keys, in use order").is_none());
}

/// ts: an expired cooldown is shown as active again without a refresh from main
#[test]
fn an_expired_cooldown_is_shown_as_active_again_without_a_refresh_from_main() {
    let expired =
        entry("a", "Key", Some(Cooldown { reason: CooldownReason::Quota, until: NOW - 1, consecutive_failures: 1 }));
    assert_eq!(web_search_key_pool_entry_status(&expired, NOW), ("Active".to_owned(), BadgeColor::Green));
}

/// rust-only: key pool actions expose keyboard focus tooltips without native title and hide decorative icons
#[test]
fn key_pool_actions_say_what_they_do_and_keep_their_own_names() {
    let h = mount(vec![
        entry(
            "primary",
            "Personal",
            Some(Cooldown { reason: CooldownReason::Quota, until: NOW + 45_000, consecutive_failures: 1 }),
        ),
        entry("backup", "Backup", None),
    ]);
    for (name, says) in [
        ("Retry Personal now", "Clear the cooldown so the next search may use this key"),
        ("Move Personal up", "Move up"),
        ("Move Personal down", "Move down"),
        ("Remove Personal", "Remove key"),
    ] {
        let button = h.by_role("button", name).unwrap_or_else(|| panic!("{name}"));
        assert_eq!(crate::field(&h, button.key(), "description").as_deref(), Some(says), "{name}");
    }
    assert!(button_disabled(&h, "Move Personal up"));
}
