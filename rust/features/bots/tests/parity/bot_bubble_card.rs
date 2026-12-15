//! port-of: renderer/main/bots/bot-bubble-card.test.tsx

use aiden_feature_bots::Look;
use aiden_feature_bots::bot_bubble_card::{
    BotBubbleBot, BotBubbleHost, BotBubbleState, BotBubbleStore, BotChatSurface, BotLiveSummary, bot_menu_items,
};
use aiden_feature_bots::sprite::DEFAULT_BOT_AVATAR;
use aiden_rune_test::Harness;
use rune::{Cx, El};
use serde_json::{Value, json};

fn bubbled() -> BotBubbleState {
    BotBubbleState::with_bubbles(BotBubbleHost::Overlay, &["bot-1"])
}

fn surface_view(s: &BotChatSurface, _: &mut Cx<BotChatSurface>) -> El {
    let look = Look::fallback(false);
    s.view(&look.p, &look.t)
}

fn mount_chat(state: BotBubbleState, summary: Option<BotLiveSummary>) -> Harness<BotChatSurface> {
    let store = BotBubbleStore::new();
    // The window already knows main's bubble state (as the Aiden window does from startup).
    store.accept(state);
    let mut surface = BotChatSurface::new(store, BotBubbleBot::new("bot-1", "Planner", DEFAULT_BOT_AVATAR));
    surface.live_messages = vec!["Here is your plan.".to_owned()];
    surface.summary = summary;
    Harness::mount(surface, surface_view, (900.0, 700.0), false)
}

fn texts<S: 'static>(h: &Harness<S>) -> Vec<String> {
    h.elements().into_iter().filter_map(|e| e.text).collect()
}

fn has_text<S: 'static>(h: &Harness<S>, target: &str) -> bool {
    texts(h).iter().any(|t| t == target)
}

fn states<S: 'static>(h: &Harness<S>, key: &str) -> Vec<String> {
    fn walk(v: &Value, key: &str) -> Option<Value> {
        if v.get("key").and_then(Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))) {
            return Some(v.clone());
        }
        v.get("children").and_then(Value::as_array)?.iter().find_map(|c| walk(c, key))
    }
    walk(&h.a11y(), key)
        .and_then(|n| n.get("states").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

fn is_disabled<S: 'static>(h: &Harness<S>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "disabled")
}

fn call_args(h: &Harness<BotChatSurface>, channel: &str) -> Option<Value> {
    h.state().calls.iter().find(|call| call.channel == channel).map(|call| call.args())
}

/// ts: a bubbled Bot's chat shows the bubble card instead of the chat, without opening its live feed
#[test]
fn a_bubbled_bots_chat_shows_the_bubble_card_instead_of_the_chat_without_opening_its_live_feed() {
    let h = mount_chat(bubbled(), None);
    assert!(has_text(&h, "Planner is in a bubble"));
    assert!(h.by_role("button", "Planner settings").is_some(), "the header and its menus stay");
    assert!(!has_text(&h, "Here is your plan."));
    assert!(h.by_key("bot-chat-composer").is_none(), "no composer while the chat lives in its bubble");
    assert!(
        !h.state().live_subscribe_calls.iter().any(|call| call == "bots:live:subscribe"),
        "no live subscribe call while bubbled"
    );
}

/// ts: Bring back here and Open bubble ask main to bring the chat back or open its bubble
#[test]
fn bring_back_here_and_open_bubble_ask_main_to_bring_the_chat_back_or_open_its_bubble() {
    let mut h = mount_chat(bubbled(), None);
    assert!(h.click("bot-bubble-open"));
    h.settle();
    assert_eq!(call_args(&h, "bots:bubbles:open"), Some(json!([{ "botId": "bot-1" }])));
    // The card's actions stay disabled until main answers the open.
    assert!(is_disabled(&h, "bot-bubble-bring-back"), "Bring back here is disabled while open is pending");
    let open_id = h.state().pending_action_id().expect("pending open");
    h.update(|s, _| {
        s.complete_bubble_action(open_id, Ok(BotBubbleState { open_bot_id: Some("bot-1".to_owned()), ..bubbled() }));
    });
    let bring_back = h.by_role("button", "Bring back here").expect("Bring back here button");
    assert!(!is_disabled(&h, bring_back.key()), "Bring back here is enabled once main answers the open");
    assert!(h.click(bring_back.key()));
    h.settle();
    assert_eq!(call_args(&h, "bots:bubbles:bringBack"), Some(json!([{ "botId": "bot-1" }])));
    let bring_id = h.state().pending_action_id().expect("pending bring back");
    // Main's answer says the Bot is no longer bubbled: its chat is back here.
    h.update(|s, _| {
        s.complete_bubble_action(bring_id, Ok(BotBubbleState { bubbles: Vec::new(), ..bubbled() }));
    });
    assert!(has_text(&h, "Here is your plan."));
}

/// ts: with bubbles turned off, a Bot left in the list still shows its chat here
#[test]
fn with_bubbles_turned_off_a_bot_left_in_the_list_still_shows_its_chat_here() {
    let h = mount_chat(BotBubbleState { host: BotBubbleHost::Off, ..bubbled() }, None);
    assert!(has_text(&h, "Here is your plan."));
    assert!(!has_text(&h, "Planner is in a bubble"));
}

/// ts: a bubbled Bot's side panel opens no live feed either
#[test]
fn a_bubbled_bots_side_panel_opens_no_live_feed_either() {
    let mut h = mount_chat(bubbled(), None);
    assert!(has_text(&h, "Planner is in a bubble"));
    assert!(h.click("bot-panel-toggle"));
    h.settle();
    assert!(h.by_role("tab", "Activity").is_some());
    assert!(
        !h.state().live_subscribe_calls.iter().any(|call| call == "bots:live:subscribe"),
        "opening the side panel opens no live feed while bubbled"
    );
}

/// ts: while bubbled, the ••• menu knows the Bot is paused from its summary
#[test]
fn while_bubbled_the_more_menu_knows_the_bot_is_paused_from_its_summary() {
    let summary = BotLiveSummary::paused("bot-1");
    assert!(
        bot_menu_items(Some(&summary)).iter().any(|item| item.label == "Resume Bot"),
        "the real menu helper offers Resume Bot when paused"
    );
    let mut h = mount_chat(bubbled(), Some(summary));
    assert!(has_text(&h, "Planner is in a bubble"));
    h.focus("bot-more-trigger");
    h.press("Enter");
    h.settle();
    assert!(
        h.all_by_role("menuitem").into_iter().any(|item| item.name().is_some_and(|name| name.contains("Resume Bot"))),
        "the ••• menu offers Resume Bot"
    );
}
