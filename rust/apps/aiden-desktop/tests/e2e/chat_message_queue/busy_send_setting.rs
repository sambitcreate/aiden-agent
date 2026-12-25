//! Settings → Appearance → "Send behavior while busy" decides what a message sent during a reply
//! does (`busyDefault` in `renderer/components/composer.tsx`).

use aiden_feature_settings::appearance::BUSY_SEND_KEY;
use aiden_rune_test::Harness;
use aiden_theme::BusySend;

use super::*;

/// Chooses Steer in Settings and comes back.
pub(crate) fn steer_by_default(app: &mut AppHarness) {
    crate::open_settings_section(app, aiden_settings_core::SettingsSection::Appearance);
    crate::settings_unification::click_revealed(app, BUSY_SEND_KEY);
    let option = format!("{BUSY_SEND_KEY}-menu-steer");
    app.wait_until("the setting's menu", |a| a.h.by_key(&option).is_some());
    app.click_key(&option);
    app.wait_until("the setting", |a| a.state().appearance.busy_send_behavior == BusySend::Steer);
    app.click_button("Back to app");
}

fn escape_menu(h: &Harness<aiden_desktop::app::App>) -> bool {
    h.by_role("menu", "Choose message action").is_none()
}

/// rust-only (renderer/components/composer.tsx:656 and 853): the saved setting is what Enter does
/// while a reply runs, and a mode picked in the button's menu lasts for that reply only.
#[test]
fn a_message_sent_during_a_reply_follows_the_send_behavior_setting() {
    let mut app = launched();
    steer_by_default(&mut app);

    hold(&app);
    send_and_hold(&mut app, "First response with steer as the setting");
    app.wait_until("the Steer pill", |a| a.button("Steer response").is_some());
    app.fill(COMPOSER_INPUT_KEY, "Use a shorter answer");
    app.press("Enter");
    app.wait_until("the steer receipt", |a| a.has_text_containing("Guidance sent"));
    assert!(queued(&app).is_empty(), "Enter steers the reply instead of queueing: {:?}", queued(&app));

    // Queue, for this reply only.
    app.fill(COMPOSER_INPUT_KEY, "Then translate it");
    app.click_button("Choose message action");
    app.click_role("menuitemradio", "Queue Run after this response");
    app.wait_until("the message to queue", |a| queued(a) == ["Then translate it"]);
    assert!(escape_menu(&app.h));
    assert!(app.button("Queue message").is_some(), "the choice holds while the reply runs");
    release(&app);
    app.wait_until("the queued message to run", |a| requests_with(a, "Then translate it") == 1);
    app.wait_until("the replies to finish", |a| !queue_visible(a) && a.button(STOP).is_none());

    hold(&app);
    send_and_hold(&mut app, "Second response");
    app.wait_until("the setting again", |a| a.button("Steer response").is_some());
    release(&app);
    app.wait_until("the second reply", |a| a.button(STOP).is_none());
}
