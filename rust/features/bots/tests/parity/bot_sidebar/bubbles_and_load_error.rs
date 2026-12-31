//! port-of: renderer/main/bots/bot-sidebar.test.tsx

use super::*;

/// ts: a bubbled Bot's row says Bubble, and the row menus bring it back, or bubble a recent one again
#[test]
fn a_bubbled_bots_row_says_bubble_and_the_row_menus_bring_it_back_or_bubble_a_recent_one_again() {
    let host = TestHost::with_bots(vec![planner(), inbox_helper()]);
    host.set_bubbles(bubble_state(BotBubbleHost::Overlay, &["bot-1"], &["bot-2"]));
    host.set_bring_back_state(bubble_state(BotBubbleHost::Overlay, &[], &["bot-1", "bot-2"]));
    host.set_bubble_result_state(bubble_state(BotBubbleHost::Overlay, &["bot-2"], &["bot-1"]));
    let m = mount_bots(host.clone());
    let mut h = m.h;
    assert!(row_has_text(&h, "bot-1", "Bubble"));
    assert!(!row_has_text(&h, "bot-2", "Bubble"));

    h.context_click(&aiden_feature_bots::bot_sidebar::row_key("bot-1"));
    h.settle();
    assert_eq!(
        menu_item_labels(&h),
        vec!["Pin to top", "Pause Bot", "Open bubble", "Bring back to window", "Delete Bot"]
    );
    send_key(&mut h, Key::Escape, Mods::default());

    h.focus(&aiden_feature_bots::bot_sidebar::more_key("bot-1"));
    h.press("Enter");
    h.settle();
    click_menu_item(&mut h, "Bring back to window");
    assert_eq!(host.data.borrow().bring_back_calls, vec!["bot-1"]);
    assert!(!row_has_text(&h, "bot-1", "Bubble"));

    h.focus(&aiden_feature_bots::bot_sidebar::more_key("bot-2"));
    h.press("Enter");
    h.settle();
    click_menu_item(&mut h, "Bubble again");
    assert_eq!(host.data.borrow().bubble_calls, vec![("bot-2".to_owned(), None)]);
    assert!(row_has_text(&h, "bot-2", "Bubble"));
}

/// ts: a keyring failure says the same safe guidance as the Bots page, without a Try again
#[test]
fn bot_sidebar_secret_service_load_error_shows_safe_guidance_without_try_again() {
    use aiden_shared::bots::secret_service_errors::{BOTS_LOAD_GENERIC_DETAIL, SECRET_SERVICE_LOCKED_GUIDANCE};

    let host = TestHost::new();
    host.set_list_fail(true);
    host.data.borrow_mut().list_error = SECRET_SERVICE_LOCKED_GUIDANCE.to_owned();
    let m = mount_bots(host);
    let text = m.h.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join(" ");
    assert!(text.contains(SECRET_SERVICE_LOCKED_GUIDANCE), "expected Secret Service guidance in {text:?}");
    assert!(m.h.by_key(aiden_feature_bots::bot_sidebar::RETRY_KEY).is_none(), "Try again should be hidden");

    let host2 = TestHost::new();
    host2.set_list_fail(true);
    host2.data.borrow_mut().list_error = "raw unix:path=/run/user/1000/bus".to_owned();
    let m2 = mount_bots(host2);
    let text2 = m2.h.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join(" ");
    assert!(text2.contains(BOTS_LOAD_GENERIC_DETAIL), "expected generic error copy in {text2:?}");
    assert!(!text2.contains("/run/user/1000/bus"));
    assert!(
        m2.h.by_key(aiden_feature_bots::bot_sidebar::RETRY_KEY).is_some(),
        "Try again should show for generic error"
    );
}
