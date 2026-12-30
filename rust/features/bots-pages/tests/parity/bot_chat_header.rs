//! port-of: renderer/main/bots/bot-chat-header.test.tsx

use std::rc::Rc;

use aiden_feature_bots_pages::chat_header::{
    BotBubbleHost, BotChatHeaderState, BotHeaderAction, BotHeaderBubbleState, BotHeaderMenuItem, bot_chat_actions,
    bot_chat_name_pill, bot_header_menu_items, bot_menu_item_key,
};
use rune::{Cx, El, Key, Tx, row};

use super::{has_role_name, kit, mount_with, role_names};

struct State {
    header: BotChatHeaderState,
    calls: Vec<&'static str>,
    bubble_ipc_calls: Vec<String>,
    fail_on_action: bool,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let (p, t, _) = kit();
    let pill = bot_chat_name_pill(&s.header.bot_name, None, |st: &mut State, _tx| st.calls.push("profile"), &p, &t);
    let actions = bot_chat_actions(
        &s.header,
        Rc::new(|st: &mut State, open: bool| {
            if open {
                st.header.open_menu();
            } else {
                st.header.close_menu();
            }
        }),
        Rc::new(|st: &mut State, key: Key, tx: &mut Tx| match key {
            Key::Down | Key::Enter => {
                if !st.header.menu_open {
                    st.header.open_menu();
                } else if key == Key::Down {
                    st.header.move_next();
                } else if let Some(act) = st.header.activate_current() {
                    record_action(st, act);
                }
                if st.header.menu_open {
                    tx.focus_when_shown(bot_menu_item_key(&st.header, st.header.active_index), false);
                }
            }
            Key::Up => {
                st.header.move_prev();
                tx.focus_when_shown(bot_menu_item_key(&st.header, st.header.active_index), false);
            }
            Key::Escape => st.header.close_menu(),
            _ => {}
        }),
        Rc::new(|st: &mut State, action: BotHeaderAction| {
            if action == BotHeaderAction::BubbleButtonClick {
                st.bubble_ipc_calls.push(st.header.bot_id.clone());
                st.header.bubbles.bubbled_bot_ids.push(st.header.bot_id.clone());
                return;
            }
            st.header.close_menu();
            if !st.fail_on_action {
                record_action(st, action);
            }
        }),
        &p,
        &t,
    );
    row().child(pill).child(actions)
}

fn record_action(st: &mut State, action: BotHeaderAction) {
    let tag = match action {
        BotHeaderAction::OpenProfile => "profile",
        BotHeaderAction::Pin => "pin",
        BotHeaderAction::Pause => "pause",
        BotHeaderAction::Unpause => "unpause",
        BotHeaderAction::Bubble => "bubble",
        BotHeaderAction::OpenBubble => "openBubble",
        BotHeaderAction::BringBack => "bringBack",
        BotHeaderAction::Delete => "delete",
        BotHeaderAction::BubbleButtonClick => "bubbleButton",
    };
    st.calls.push(tag);
}

fn make_state(pinned: bool, paused: bool, bubbles: BotHeaderBubbleState) -> State {
    State {
        header: BotChatHeaderState {
            bot_id: "b1".to_owned(),
            bot_name: "SLMob".to_owned(),
            pinned,
            paused,
            bubbles,
            menu_open: false,
            active_index: 0,
            focus_returned_to_trigger: false,
        },
        calls: Vec::new(),
        bubble_ipc_calls: Vec::new(),
        fail_on_action: false,
    }
}

fn open_menu_from_keyboard(h: &mut super::Harness<State>) {
    h.focus("bot-more-trigger");
    h.press("Enter");
    h.settle();
}

/// ts: the name pill opens the Bot's settings
#[test]
fn the_name_pill_opens_the_bots_settings() {
    let mut h = mount_with(make_state(false, false, BotHeaderBubbleState::default()), view);
    let pill = h.by_role("button", "SLMob settings").expect("name pill");
    assert!(h.hittable(&pill));
    h.click_node(&pill);
    h.settle();
    assert_eq!(h.state().calls, vec!["profile"]);
}

/// ts: the ••• menu offers only Pin to top, Pause Bot and Delete Bot, in that order
#[test]
fn the_more_menu_offers_only_pin_to_top_pause_bot_and_delete_bot_in_that_order() {
    let mut h = mount_with(make_state(false, false, BotHeaderBubbleState::default()), view);
    open_menu_from_keyboard(&mut h);
    assert_eq!(role_names(&h, "menuitem"), vec!["Pin to top", "Pause Bot", "Delete Bot"]);
    let pause = h.by_role("menuitem", "Pause Bot").expect("Pause Bot item");
    h.click_node(&pause);
    h.settle();
    assert_eq!(h.state().calls, vec!["pause"]);
}

/// ts: a pinned Bot's menu offers Unpin instead
#[test]
fn a_pinned_bots_menu_offers_unpin_instead() {
    let mut h = mount_with(make_state(true, false, BotHeaderBubbleState::default()), view);
    open_menu_from_keyboard(&mut h);
    let items = role_names(&h, "menuitem");
    assert!(items.iter().any(|i| i == "Unpin"));
    assert!(!items.iter().any(|i| i == "Pin to top"));
    let unpin = h.by_role("menuitem", "Unpin").expect("Unpin item");
    h.click_node(&unpin);
    h.settle();
    assert_eq!(h.state().calls, vec!["pin"]);
}

/// ts: a paused Bot's menu offers Resume Bot instead of Pause Bot
#[test]
fn a_paused_bots_menu_offers_resume_bot_instead_of_pause_bot() {
    let mut h = mount_with(make_state(false, true, BotHeaderBubbleState::default()), view);
    open_menu_from_keyboard(&mut h);
    let items = role_names(&h, "menuitem");
    assert!(!items.iter().any(|i| i == "Pause Bot"));
    assert!(items.iter().any(|i| i == "Resume Bot"));
    let resume = h.by_role("menuitem", "Resume Bot").expect("Resume Bot item");
    h.click_node(&resume);
    h.settle();
    assert_eq!(h.state().calls, vec!["unpause"]);
}

/// ts: the ••• menu opens from the keyboard, moves with arrows and runs the highlighted item on Enter
#[test]
fn the_more_menu_opens_from_the_keyboard_moves_with_arrows_and_runs_the_highlighted_item_on_enter() {
    let mut h = mount_with(make_state(false, false, BotHeaderBubbleState::default()), view);
    h.focus("bot-more-trigger");
    h.press("Down");
    h.settle();
    let items = h.all_by_role("menuitem");
    assert_eq!(items.len(), 3);
    let first_key = items[0].key().to_owned();
    assert_eq!(h.focused().as_deref().map(last_segment), Some(first_key.as_str()), "focus lands on the first item");
    h.press("Down");
    h.settle();
    let second_key = h.all_by_role("menuitem")[1].key().to_owned();
    assert_eq!(h.focused().as_deref().map(last_segment), Some(second_key.as_str()), "ArrowDown moves to the second");
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().calls, vec!["pause"]);
    assert_eq!(h.focused().as_deref().map(last_segment), Some("bot-more-trigger"), "focus returns to •••");
}

fn last_segment(key: &str) -> &str {
    key.rsplit('/').next().unwrap_or(key)
}

/// ts: Delete Bot is the last item, set apart from the others by a separator
#[test]
fn delete_bot_is_the_last_item_set_apart_from_the_others_by_a_separator() {
    let items = bot_header_menu_items("b1", false, false, &BotHeaderBubbleState::default());
    let sep_idx = items.iter().position(|i| matches!(i, BotHeaderMenuItem::Separator)).unwrap();
    let pin_idx =
        items.iter().position(|i| matches!(i, BotHeaderMenuItem::Action { label: "Pin to top", .. })).unwrap();
    let del_idx =
        items.iter().position(|i| matches!(i, BotHeaderMenuItem::Action { label: "Delete Bot", .. })).unwrap();
    assert!(pin_idx < sep_idx && sep_idx < del_idx);
    assert_eq!(del_idx, items.len() - 1);

    let mut h = mount_with(make_state(false, false, BotHeaderBubbleState::default()), view);
    open_menu_from_keyboard(&mut h);
    let texts = role_names(&h, "separator");
    assert!(texts.is_empty());
    let order: Vec<String> = h
        .tree()
        .as_array()
        .map(|nodes| {
            nodes
                .iter()
                .filter_map(|n| {
                    let role = n.get("role").and_then(|r| r.as_str())?;
                    if role == "menuitem" || role == "separator" {
                        n.get("name").and_then(|v| v.as_str()).map(str::to_owned).or_else(|| Some(role.to_owned()))
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(order.last().map(String::as_str), Some("Delete Bot"));
    assert_eq!(order.get(order.len().saturating_sub(2)).map(String::as_str), Some("separator"));
}

/// ts: closing the menu by Pin to top or Escape gives focus back to •••
#[test]
fn closing_the_menu_by_pin_to_top_or_escape_gives_focus_back_to_more() {
    let mut h = mount_with(make_state(false, false, BotHeaderBubbleState::default()), view);
    open_menu_from_keyboard(&mut h);
    let pin = h.by_role("menuitem", "Pin to top").expect("Pin to top item");
    h.click_node(&pin);
    h.settle();
    assert!(!h.state().header.menu_open);
    assert_eq!(h.focused().as_deref().map(last_segment), Some("bot-more-trigger"));

    open_menu_from_keyboard(&mut h);
    assert!(h.by_role("menu", "More for SLMob").is_some());
    h.press("Escape");
    h.settle();
    assert!(h.by_role("menu", "More for SLMob").is_none());
    assert_eq!(h.focused().as_deref().map(last_segment), Some("bot-more-trigger"));
}

/// ts: a menu whose action fails still gives focus back to •••
#[test]
fn a_menu_whose_action_fails_still_gives_focus_back_to_more() {
    let mut st = make_state(false, false, BotHeaderBubbleState::default());
    st.fail_on_action = true;
    let mut h = mount_with(st, view);
    open_menu_from_keyboard(&mut h);
    let pin = h.by_role("menuitem", "Pin to top").expect("Pin to top item");
    h.click_node(&pin);
    h.settle();
    assert!(h.by_role("menu", "More for SLMob").is_none());
    assert_eq!(h.focused().as_deref().map(last_segment), Some("bot-more-trigger"));
}

/// ts: with bubbles off there is no bubble button and the menu offers no bubble items
#[test]
fn with_bubbles_off_there_is_no_bubble_button_and_the_menu_offers_no_bubble_items() {
    let bubbles = BotHeaderBubbleState {
        host: BotBubbleHost::Off,
        bubbled_bot_ids: vec!["b1".to_owned()],
        recent_bot_ids: Vec::new(),
    };
    let mut h = mount_with(make_state(false, false, bubbles), view);
    assert!(!has_role_name(&h, "button", "Bubble SLMob"));
    open_menu_from_keyboard(&mut h);
    assert_eq!(role_names(&h, "menuitem"), vec!["Pin to top", "Pause Bot", "Delete Bot"]);
}

/// ts: the bubble button shrinks this Bot's chat into a head and hides once it is bubbled
#[test]
fn the_bubble_button_shrinks_this_bots_chat_into_a_head_and_hides_once_it_is_bubbled() {
    let bubbles =
        BotHeaderBubbleState { host: BotBubbleHost::Window, bubbled_bot_ids: Vec::new(), recent_bot_ids: Vec::new() };
    let mut h = mount_with(make_state(false, false, bubbles), view);
    let bubble = h.by_role("button", "Bubble SLMob").expect("bubble button");
    h.click_node(&bubble);
    h.settle();
    assert_eq!(h.state().bubble_ipc_calls, vec!["b1"]);
    assert!(!has_role_name(&h, "button", "Bubble SLMob"));
}

/// ts: the menu offers Bubble, and for a bubbled Bot Open bubble and Bring back to window
#[test]
fn the_menu_offers_bubble_and_for_a_bubbled_bot_open_bubble_and_bring_back_to_window() {
    let bubbles =
        BotHeaderBubbleState { host: BotBubbleHost::Window, bubbled_bot_ids: Vec::new(), recent_bot_ids: Vec::new() };
    let mut h = mount_with(make_state(false, false, bubbles), view);
    open_menu_from_keyboard(&mut h);
    assert_eq!(role_names(&h, "menuitem"), vec!["Pin to top", "Pause Bot", "Bubble", "Delete Bot"]);
    let bubble = h.by_role("menuitem", "Bubble").expect("Bubble item");
    h.click_node(&bubble);
    h.settle();
    assert_eq!(h.state().calls, vec!["bubble"]);

    h.update(|s, _| s.header.bubbles.bubbled_bot_ids = vec!["b1".to_owned()]);
    open_menu_from_keyboard(&mut h);
    assert_eq!(
        role_names(&h, "menuitem"),
        vec!["Pin to top", "Pause Bot", "Open bubble", "Bring back to window", "Delete Bot"]
    );
    let bring_back = h.by_role("menuitem", "Bring back to window").expect("Bring back item");
    h.click_node(&bring_back);
    h.settle();
    open_menu_from_keyboard(&mut h);
    let open_bubble = h.by_role("menuitem", "Open bubble").expect("Open bubble item");
    h.click_node(&open_bubble);
    h.settle();
    assert_eq!(h.state().calls, vec!["bubble", "bringBack", "openBubble"]);
}

/// ts: a Bot in the recent list is offered Bubble again
#[test]
fn a_bot_in_the_recent_list_is_offered_bubble_again() {
    let bubbles = BotHeaderBubbleState {
        host: BotBubbleHost::Window,
        bubbled_bot_ids: Vec::new(),
        recent_bot_ids: vec!["b1".to_owned()],
    };
    let mut h = mount_with(make_state(false, false, bubbles), view);
    open_menu_from_keyboard(&mut h);
    assert_eq!(role_names(&h, "menuitem"), vec!["Pin to top", "Pause Bot", "Bubble again", "Delete Bot"]);
    let again = h.by_role("menuitem", "Bubble again").expect("Bubble again item");
    h.click_node(&again);
    h.settle();
    assert_eq!(h.state().calls, vec!["bubble"]);
}
