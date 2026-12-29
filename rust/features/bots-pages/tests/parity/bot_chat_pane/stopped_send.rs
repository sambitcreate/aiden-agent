//! Stop while a message is still being sent.

use super::*;

/// rust-only: a message the Bot has yet to take, as while it waits for a connector, can be stopped: the
/// words come back and nothing failed
#[test]
fn a_send_that_the_bot_has_yet_to_take_can_be_stopped_and_its_words_come_back() {
    let mut h = mount_pane(base_pane());
    set_text(&mut h, "bcp-composer", "Plan dinner");
    assert!(!has_role_name(&h, "button", "Stop generating"));
    click_send(&mut h);
    let id = send_effects(&h)[0].0.clone();
    assert!(!has_role_name(&h, "button", "Send message"), "there is nothing to send");
    set_text(&mut h, "bcp-composer", "And lunch");
    assert!(has_role_name(&h, "button", "Send message"), "more words go out as before");
    set_text(&mut h, "bcp-composer", "");
    assert!(click_role(&mut h, "button", "Stop generating"));
    h.settle();
    assert!(h.state().effects.iter().any(|effect| matches!(effect, BotChatEffect::Stop { .. })));
    h.update(|s, _| {
        s.pane.on_send_stopped(&id);
        s.sync_edit();
    });
    h.settle();
    assert!(h.by_key(&format!("bcp-pending-send-{id}")).is_none());
    assert_eq!(field(&h, "bcp-composer", "value").unwrap_or_default(), "Plan dinner");
    assert!(h.state().pane.error.is_none());
    assert!(!has_role_name(&h, "button", "Stop generating"));
}
