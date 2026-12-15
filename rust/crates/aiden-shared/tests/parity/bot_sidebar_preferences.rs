//! port-of: renderer/lib/bot-sidebar-preferences.test.ts

use std::collections::HashSet;

use aiden_shared::bots::sidebar_preferences::{
    BOT_LAST_VIEWED_LIMIT, BotSidebarPreferences, is_bot_unread, last_viewed_bot_id, parse_bot_sidebar_preferences,
    serialize_bot_sidebar_preferences, with_bot_reply_seen, with_bot_viewed, with_pinned_bot, without_missing_bots,
};
use indexmap::IndexMap;

const NOW: i64 = 1_800_000_000_000;

fn entries(pairs: &[(&str, i64)]) -> IndexMap<String, i64> {
    pairs.iter().map(|(key, value)| ((*key).to_owned(), *value)).collect()
}

fn prefs(
    since: i64,
    pinned_bot_id: Option<&str>,
    last_viewed: &[(&str, i64)],
    seen_reply_at: &[(&str, i64)],
) -> BotSidebarPreferences {
    BotSidebarPreferences {
        since,
        pinned_bot_id: pinned_bot_id.map(str::to_owned),
        last_viewed: entries(last_viewed),
        seen_reply_at: entries(seen_reply_at),
    }
}

fn fresh(now: i64) -> BotSidebarPreferences {
    prefs(now, None, &[], &[])
}

fn live(ids: &[&str]) -> HashSet<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

/// ts: a stored record that is missing, malformed or from a newer build reads as no pin and nothing viewed
#[test]
fn a_stored_record_that_is_missing_malformed_or_from_a_newer_build_reads_as_no_pin_and_nothing_viewed() {
    let newer = r#"{"version":2,"pinnedBotId":"b1"}"#;
    for raw in [None, Some(""), Some("not json"), Some("[]"), Some("42"), Some(newer)] {
        assert_eq!(parse_bot_sidebar_preferences(raw, NOW), fresh(NOW), "{raw:?}");
    }
    let odd = r#"{"version":1,"since":-5,"pinnedBotId":7,"lastViewed":{"b1":10,"b2":"soon","b3":null,"":4,"b4":-1},"seenReplyAt":{"b1":8,"b2":null}}"#;
    assert_eq!(parse_bot_sidebar_preferences(Some(odd), NOW), prefs(NOW, None, &[("b1", 10)], &[("b1", 8)]));
}

/// ts: a record round-trips, and only the most recent views are kept
#[test]
fn a_record_round_trips_and_only_the_most_recent_views_are_kept() {
    let stored = prefs(5, Some("b1"), &[("b1", 10), ("b2", 20)], &[("b1", 9)]);
    assert_eq!(parse_bot_sidebar_preferences(Some(&serialize_bot_sidebar_preferences(&stored)), NOW), stored);
    let mut map_entries = Vec::new();
    for index in 0..BOT_LAST_VIEWED_LIMIT + 50 {
        map_entries.push((format!("b{index}"), (index + 1) as i64));
    }
    let last_viewed: IndexMap<String, i64> = map_entries.into_iter().collect();
    let many = BotSidebarPreferences { since: 1, pinned_bot_id: None, last_viewed, seen_reply_at: IndexMap::new() };
    let trimmed = parse_bot_sidebar_preferences(Some(&serialize_bot_sidebar_preferences(&many)), NOW);
    assert_eq!(trimmed.last_viewed.len(), BOT_LAST_VIEWED_LIMIT);
    assert_eq!(
        trimmed.last_viewed.get(&format!("b{}", BOT_LAST_VIEWED_LIMIT + 49)),
        Some(&(BOT_LAST_VIEWED_LIMIT as i64 + 50)),
        "the newest view survives"
    );
    assert_eq!(trimmed.last_viewed.get("b0"), None, "the oldest view goes");
}

/// ts: a Bot is unread only for a reply newer than the newest one its chat showed, or than the record's start when it never showed one
#[test]
fn a_bot_is_unread_only_for_a_reply_newer_than_the_newest_one_its_chat_showed_or_than_the_records_start_when_it_never_showed_one()
 {
    let preferences = prefs(1_000, None, &[("seen", 9_000)], &[("seen", 5_000)]);
    assert!(
        is_bot_unread(&preferences, "seen", Some(6_000)),
        "a reply that started before the chat was left, but finished after"
    );
    assert!(!is_bot_unread(&preferences, "seen", Some(5_000)));
    assert!(!is_bot_unread(&preferences, "never", Some(500)), "an old reply from before the update is not news");
    assert!(is_bot_unread(&preferences, "never", Some(1_500)));
    assert!(!is_bot_unread(&preferences, "seen", None));
    let old = parse_bot_sidebar_preferences(
        Some(r#"{"version":1,"since":1000,"pinnedBotId":null,"lastViewed":{"b1":9000}}"#),
        NOW,
    );
    assert_eq!(old.seen_reply_at, IndexMap::<String, i64>::new());
    assert!(!is_bot_unread(&old, "b1", Some(900)));
}

/// ts: viewing and the seen reply only move forward, pinning replaces the one pin, and pruning drops deleted Bots
#[test]
fn viewing_and_the_seen_reply_only_move_forward_pinning_replaces_the_one_pin_and_pruning_drops_deleted_bots() {
    let start = prefs(1, None, &[("b1", 50)], &[("b1", 30)]);
    assert_eq!(with_bot_viewed(&start, "b1", 40, Some(20)), start, "an older view and reply change nothing");
    assert_eq!(with_bot_viewed(&start, "b1", 60, None).last_viewed["b1"], 60);
    assert_eq!(
        with_bot_viewed(&start, "b1", 60, None).seen_reply_at["b1"],
        30,
        "a chat with no reply leaves the seen reply alone"
    );
    let later = with_bot_viewed(&start, "b1", 40, Some(45));
    assert_eq!((later.last_viewed["b1"], later.seen_reply_at["b1"]), (50, 45));
    let pinned = with_pinned_bot(&with_pinned_bot(&start, Some("b1")), Some("b2"));
    assert_eq!(pinned.pinned_bot_id.as_deref(), Some("b2"));
    assert_eq!(with_pinned_bot(&pinned, Some("b2")), pinned);
    let live_ids = live(&["b1"]);
    let pruned = without_missing_bots(
        &BotSidebarPreferences {
            pinned_bot_id: pinned.pinned_bot_id.clone(),
            last_viewed: entries(&[("b1", 50), ("gone", 70)]),
            seen_reply_at: entries(&[("gone", 60)]),
            ..pinned.clone()
        },
        &live_ids,
    );
    assert_eq!(pruned, prefs(1, None, &[("b1", 50)], &[]));
    assert_eq!(without_missing_bots(&pruned, &live_ids), pruned, "nothing to prune keeps the same record");
}

/// ts: marking a reply read clears unread without changing which Bot was last viewed
#[test]
fn marking_a_reply_read_clears_unread_without_changing_which_bot_was_last_viewed() {
    let start = prefs(1, None, &[("b1", 90), ("b2", 50)], &[("b2", 30)]);
    let live_ids = live(&["b1", "b2"]);
    assert!(is_bot_unread(&start, "b2", Some(70)));
    let seen = with_bot_reply_seen(&start, "b2", Some(70));
    assert!(!is_bot_unread(&seen, "b2", Some(70)));
    assert_eq!(
        last_viewed_bot_id(&seen, &live_ids).as_deref(),
        Some("b1"),
        "`/bots` still opens the Bot the person last viewed"
    );
    assert_eq!(seen.last_viewed, start.last_viewed);
    assert!(is_bot_unread(&seen, "b2", Some(80)), "a reply newer than the one marked read is news");
    assert_eq!(with_bot_reply_seen(&seen, "b2", Some(60)), seen, "an older reply changes nothing");
    assert_eq!(with_bot_reply_seen(&seen, "b2", None), seen, "no reply changes nothing");
}

/// ts: the last viewed Bot is the newest view among Bots that still exist
#[test]
fn the_last_viewed_bot_is_the_newest_view_among_bots_that_still_exist() {
    let preferences = prefs(1, None, &[("b1", 10), ("gone", 99), ("b2", 30)], &[("b1", 80)]);
    assert_eq!(last_viewed_bot_id(&preferences, &live(&["b1", "b2"])).as_deref(), Some("b2"));
    assert_eq!(last_viewed_bot_id(&preferences, &live(&["b3"])), None);
}

/// ts: an empty live set never prunes, since it means the list is not loaded
#[test]
fn an_empty_live_set_never_prunes_since_it_means_the_list_is_not_loaded() {
    let preferences = prefs(1, Some("b1"), &[("b1", 50)], &[]);
    assert_eq!(without_missing_bots(&preferences, &HashSet::new()), preferences);
}

/// ts: a valid start time survives a lastViewed that is an array or a string
#[test]
fn a_valid_start_time_survives_a_lastviewed_that_is_an_array_or_a_string() {
    for last_viewed in ["[1,2]", "\"oops\"", "7", "null"] {
        let raw = format!(r#"{{"version":1,"since":900,"pinnedBotId":"b1","lastViewed":{last_viewed}}}"#);
        let parsed = parse_bot_sidebar_preferences(Some(&raw), NOW);
        assert_eq!(parsed, prefs(900, Some("b1"), &[], &[]));
    }
}

/// ts: times in the future are clamped so they cannot hide later replies
#[test]
fn times_in_the_future_are_clamped_so_they_cannot_hide_later_replies() {
    let raw = format!(
        r#"{{"version":1,"since":{},"pinnedBotId":null,"lastViewed":{{"b1":{},"b2":{}}},"seenReplyAt":{{"b1":{}}}}}"#,
        NOW + 9_000,
        NOW + 5_000,
        NOW - 5,
        NOW + 7_000
    );
    let parsed = parse_bot_sidebar_preferences(Some(&raw), NOW);
    assert_eq!(parsed, prefs(NOW, None, &[("b1", NOW), ("b2", NOW - 5)], &[("b1", NOW)]));
    assert!(is_bot_unread(&parsed, "b1", Some(NOW + 1)));
}
