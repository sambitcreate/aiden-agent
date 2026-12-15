//! port-of: main/services/bot-bubbles/bot-bubbles-core.test.ts

use std::collections::HashSet;

use aiden_feature_bot_bubbles::core::{
    BotBubbleAppSettings, BotBubbleList, BotBubblePlatform, BubbleOptions, bot_bubble_settings_from,
    bot_bubble_state_from, bubble_bot, close_bubble, forget_recent_bubble, move_bubble,
    move_bubbles_off_missing_displays, open_bubble, parse_bot_bubble_file, prune_bubbles, resolve_bot_bubble_host,
    serialize_bot_bubble_file,
};
use aiden_feature_bot_bubbles::shared::{
    BOT_BUBBLE_LIMIT, BOT_BUBBLE_RECENT_LIMIT, BotBubbleHost, BotBubblePlacement, BotBubbleSettings, BotBubbleSide,
};
use serde_json::{Value, json};

fn ids(list: &BotBubbleList) -> Vec<&str> {
    list.bubbles.iter().map(|b| b.bot_id.as_str()).collect()
}

fn bubble_all(bot_ids: &[&str]) -> BotBubbleList {
    bot_ids.iter().fold(BotBubbleList::empty(), |list, id| bubble_bot(&list, id, BubbleOptions::default()))
}

/// ts: a sixth head pushes the oldest to the front of recents
#[test]
fn a_sixth_head_pushes_the_oldest_to_the_front_of_recents() {
    let five = bubble_all(&["a", "b", "c", "d", "e"]);
    assert_eq!(five.bubbles.len(), BOT_BUBBLE_LIMIT);
    let six = bubble_bot(&five, "f", BubbleOptions::default());
    assert_eq!(ids(&six), ["b", "c", "d", "e", "f"]);
    assert_eq!(six.recents, ["a"]);
}

/// ts: bubbling a Bot that is already out changes nothing
#[test]
fn bubbling_a_bot_that_is_already_out_changes_nothing() {
    let list = bubble_all(&["a", "b"]);
    assert_eq!(bubble_bot(&list, "a", BubbleOptions { side: Some(BotBubbleSide::Left), display_id: None }), list);
}

/// ts: bubbling a recent Bot takes it out of recents
#[test]
fn bubbling_a_recent_bot_takes_it_out_of_recents() {
    let closed = close_bubble(&bubble_all(&["a", "b"]), "a");
    assert_eq!(closed.recents, ["a"]);
    let again = bubble_bot(&closed, "a", BubbleOptions::default());
    assert!(again.recents.is_empty());
    assert_eq!(ids(&again), ["b", "a"]);
}

/// ts: new heads stack below the lowest head on their side and start fresh on the other side
#[test]
fn new_heads_stack_below_the_lowest_head_on_their_side_and_start_fresh_on_the_other_side() {
    let list = bubble_all(&["a", "b"]);
    let a = &list.bubbles[0];
    let b = &list.bubbles[1];
    assert_eq!(a.placement.side, BotBubbleSide::Right);
    assert!(b.placement.y > a.placement.y, "the second head sits below the first");
    let left = bubble_bot(&list, "c", BubbleOptions { side: Some(BotBubbleSide::Left), display_id: None });
    assert_eq!(left.bubbles[2].placement.side, BotBubbleSide::Left);
    assert_eq!(left.bubbles[2].placement.y, a.placement.y, "an empty side starts at the same height");
}

/// ts: a side that is full to the bottom wraps the new head to a free gap
#[test]
fn a_side_that_is_full_to_the_bottom_wraps_the_new_head_to_a_free_gap() {
    let mut list = bubble_all(&["a", "b"]);
    list = move_bubble(&list, "a", BotBubblePlacement { side: BotBubbleSide::Right, y: 0.5, display_id: None });
    list = move_bubble(&list, "b", BotBubblePlacement { side: BotBubbleSide::Right, y: 1.0, display_id: None });
    let placed = bubble_bot(&list, "c", BubbleOptions::default()).bubbles[2].placement;
    for other in [0.5_f64, 1.0_f64] {
        assert!((placed.y - other).abs() >= 0.06, "{} sits on {other}", placed.y);
    }
    assert!((0.0..=1.0).contains(&placed.y));
}

/// ts: heads on another display don't count when finding a free height
#[test]
fn heads_on_another_display_dont_count_when_finding_a_free_height() {
    let list = bubble_bot(
        &bubble_bot(&BotBubbleList::empty(), "a", BubbleOptions { side: None, display_id: Some(2) }),
        "b",
        BubbleOptions { side: None, display_id: Some(3) },
    );
    assert_eq!(list.bubbles[0].placement.y, list.bubbles[1].placement.y);
    assert_eq!(list.bubbles[1].placement.display_id, Some(3));
}

/// ts: closing a head clears its open mini chat and makes it the most recent
#[test]
fn closing_a_head_clears_its_open_mini_chat_and_makes_it_the_most_recent() {
    let mut list = open_bubble(&bubble_all(&["a", "b"]), Some("a"), None);
    assert_eq!(list.open_bot_id.as_deref(), Some("a"));
    list = close_bubble(&list, "b");
    assert_eq!(list.open_bot_id.as_deref(), Some("a"), "closing another head leaves the open chat");
    list = close_bubble(&list, "a");
    assert_eq!(list.open_bot_id, None);
    assert_eq!(list.recents, ["a", "b"]);
}

/// ts: only a bubbled Bot can open, and null tucks the chat away
#[test]
fn only_a_bubbled_bot_can_open_and_null_tucks_the_chat_away() {
    let list = bubble_all(&["a"]);
    assert_eq!(open_bubble(&list, Some("ghost"), None), list);
    assert_eq!(open_bubble(&open_bubble(&list, Some("a"), None), None, None).open_bot_id, None);
}

/// ts: a change made only if a given chat is open does nothing once another one is
#[test]
fn a_change_made_only_if_a_given_chat_is_open_does_nothing_once_another_one_is() {
    let list = open_bubble(&bubble_all(&["a", "b"]), Some("b"), None);
    assert_eq!(open_bubble(&list, None, Some("a")), list);
    assert_eq!(open_bubble(&list, None, Some("b")).open_bot_id, None);
    assert_eq!(open_bubble(&list, Some("a"), Some("b")).open_bot_id.as_deref(), Some("a"));
}

/// ts: a pushed-out head that was open closes its chat
#[test]
fn a_pushed_out_head_that_was_open_closes_its_chat() {
    let list = open_bubble(&bubble_all(&["a", "b", "c", "d", "e"]), Some("a"), None);
    assert_eq!(bubble_bot(&list, "f", BubbleOptions::default()).open_bot_id, None);
}

/// ts: recents stay deduplicated and bounded
#[test]
fn recents_stay_deduplicated_and_bounded() {
    let mut list = BotBubbleList::empty();
    for index in 0..(BOT_BUBBLE_RECENT_LIMIT + 3) {
        let id = format!("bot-{index}");
        list = close_bubble(&bubble_bot(&list, &id, BubbleOptions::default()), &id);
    }
    list = close_bubble(&bubble_bot(&list, "bot-12", BubbleOptions::default()), "bot-12");
    assert_eq!(list.recents.len(), BOT_BUBBLE_RECENT_LIMIT);
    assert_eq!(list.recents[0], "bot-12");
    let unique: HashSet<&String> = list.recents.iter().collect();
    assert_eq!(unique.len(), list.recents.len());
    assert!(!forget_recent_bubble(&list, "bot-12").recents.iter().any(|id| id == "bot-12"));
}

/// ts: moving a head that isn't out does nothing
#[test]
fn moving_a_head_that_isnt_out_does_nothing() {
    let list = bubble_all(&["a"]);
    assert_eq!(
        move_bubble(&list, "b", BotBubblePlacement { side: BotBubbleSide::Left, y: 0.4, display_id: None }),
        list
    );
    let moved = move_bubble(&list, "a", BotBubblePlacement { side: BotBubbleSide::Left, y: 0.4, display_id: Some(7) });
    assert_eq!(
        moved.bubbles[0].placement,
        BotBubblePlacement { side: BotBubbleSide::Left, y: 0.4, display_id: Some(7) }
    );
}

/// ts: pruning drops heads, recents and the open chat of deleted Bots
#[test]
fn pruning_drops_heads_recents_and_the_open_chat_of_deleted_bots() {
    let mut list = open_bubble(&bubble_all(&["a", "b", "c"]), Some("b"), None);
    list = close_bubble(&list, "c");
    let pruned = prune_bubbles(&list, &HashSet::from(["a".to_owned()]));
    assert_eq!(ids(&pruned), ["a"]);
    assert!(pruned.recents.is_empty());
    assert_eq!(pruned.open_bot_id, None);
    assert_eq!(
        prune_bubbles(&pruned, &HashSet::from(["a".to_owned(), "z".to_owned()])),
        pruned,
        "nothing to drop keeps the same list"
    );
}

/// ts: heads on a removed or unknown display move to the primary display with the same side and height
#[test]
fn heads_on_a_removed_or_unknown_display_move_to_the_primary_display_with_the_same_side_and_height() {
    let mut list = bubble_bot(
        &BotBubbleList::empty(),
        "a",
        BubbleOptions { side: Some(BotBubbleSide::Left), display_id: Some(2) },
    );
    list = bubble_bot(&list, "b", BubbleOptions { side: None, display_id: Some(1) });
    list = bubble_bot(&list, "c", BubbleOptions::default());
    let moved = move_bubbles_off_missing_displays(&list, &HashSet::from([1]), 1);
    assert_eq!(moved.bubbles[0].placement, BotBubblePlacement { display_id: Some(1), ..list.bubbles[0].placement });
    assert_eq!(moved.bubbles[1], list.bubbles[1]);
    assert_eq!(moved.bubbles[2].placement.display_id, Some(1), "a head with no display yet lands on the primary");
    assert_eq!(move_bubbles_off_missing_displays(&moved, &HashSet::from([1]), 1), moved);
}

/// ts: host follows the two switches and the platform
#[test]
fn host_follows_the_two_switches_and_the_platform() {
    let on = bot_bubble_settings_from(BotBubbleAppSettings::default());
    assert_eq!(on, BotBubbleSettings { enabled: true, float_over_apps: true });
    assert_eq!(resolve_bot_bubble_host(on, BotBubblePlatform::Darwin), BotBubbleHost::Overlay);
    assert_eq!(resolve_bot_bubble_host(on, BotBubblePlatform::Linux), BotBubbleHost::Window);
    assert_eq!(
        resolve_bot_bubble_host(
            bot_bubble_settings_from(BotBubbleAppSettings {
                bot_bubbles_enabled: None,
                bot_bubbles_float_over_apps: Some(false),
            }),
            BotBubblePlatform::Darwin
        ),
        BotBubbleHost::Window
    );
    assert_eq!(
        resolve_bot_bubble_host(
            bot_bubble_settings_from(BotBubbleAppSettings {
                bot_bubbles_enabled: Some(false),
                bot_bubbles_float_over_apps: None,
            }),
            BotBubblePlatform::Darwin
        ),
        BotBubbleHost::Off
    );
    assert!(!bot_bubble_state_from(&BotBubbleList::empty(), on, BotBubblePlatform::Linux).float_over_apps_available);
    assert!(bot_bubble_state_from(&BotBubbleList::empty(), on, BotBubblePlatform::Darwin).float_over_apps_available);
}

/// ts: the saved file round-trips order, side, height and display but not the open chat
#[test]
fn the_saved_file_round_trips_order_side_height_and_display_but_not_the_open_chat() {
    let mut list = bubble_bot(
        &BotBubbleList::empty(),
        "a",
        BubbleOptions { side: Some(BotBubbleSide::Left), display_id: Some(4) },
    );
    list = bubble_bot(&list, "b", BubbleOptions::default());
    list = close_bubble(&bubble_bot(&list, "c", BubbleOptions::default()), "c");
    list = open_bubble(&list, Some("a"), None);
    let json_val: Value =
        serde_json::from_str(&serde_json::to_string(&serialize_bot_bubble_file(&list)).unwrap()).unwrap();
    let restored = parse_bot_bubble_file(&json_val);
    assert_eq!(restored.bubbles, list.bubbles);
    assert_eq!(restored.recents, ["c"]);
    assert_eq!(restored.open_bot_id, None);
}

/// ts: a damaged or unknown saved file starts empty
#[test]
fn a_damaged_or_unknown_saved_file_starts_empty() {
    let good = serde_json::to_value(serialize_bot_bubble_file(&bubble_all(&["a", "b"]))).unwrap();
    let good_bubbles = good["bubbles"].as_array().unwrap();
    let mut dup_bubbles = good_bubbles.clone();
    dup_bubbles.push(good_bubbles[0].clone());

    let six_bubbles: Vec<Value> =
        (0..6).map(|i| json!({ "botId": format!("b{i}"), "side": "left", "y": 0, "displayId": null })).collect();

    let cases: Vec<Value> = vec![
        Value::Null,
        json!("text"),
        json!([]),
        json!({ "version": 2, "bubbles": good["bubbles"], "recents": good["recents"] }),
        json!({ "version": 1, "bubbles": "nope", "recents": good["recents"] }),
        json!({ "version": 1, "bubbles": dup_bubbles, "recents": good["recents"] }),
        json!({ "version": 1, "bubbles": [{ "botId": "a", "side": "top", "y": 0.2, "displayId": null }], "recents": [] }),
        json!({ "version": 1, "bubbles": [{ "botId": "a", "side": "left", "y": 4, "displayId": null }], "recents": [] }),
        json!({ "version": 1, "bubbles": [{ "botId": "../x", "side": "left", "y": 0.2, "displayId": null }], "recents": [] }),
        json!({ "version": 1, "bubbles": good["bubbles"], "recents": ["a"] }),
        json!({ "version": 1, "bubbles": good["bubbles"], "recents": ["z", "z"] }),
        json!({ "version": 1, "bubbles": six_bubbles, "recents": [] }),
    ];
    for raw in cases {
        assert_eq!(parse_bot_bubble_file(&raw), BotBubbleList::empty(), "{raw}");
    }
}
