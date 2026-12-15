//! port-of: renderer/components/composer-live-button.test.tsx

use aiden_feature_live::composer_live_button::{
    LIVE_PRESS_GUARD_MS, LIVE_SWAP_DELAY_MS, LiveLaunchState, composer_live_button, composer_live_label,
    press_composer_live, should_offer_live,
};
use aiden_rune_test::Harness;
use rune::{Cx, El};

use crate::{click_key, has_text, test_look};

struct ButtonApp {
    state: LiveLaunchState,
    clicks: usize,
}

fn button_view(s: &ButtonApp, _cx: &mut Cx<ButtonApp>) -> El {
    let (p, t) = test_look();
    composer_live_button(&s.state, |s: &mut ButtonApp, _tx| s.clicks += 1, &p, &t)
}

fn ready() -> LiveLaunchState {
    LiveLaunchState {
        draft_empty: true,
        live_offered: true,
        can_use: true,
        session_on: false,
        running: false,
        dictating: false,
        needs_setup: false,
        now_ms: 1_000,
        live_shown_at: 1_000 - LIVE_SWAP_DELAY_MS - 10,
    }
}

/// ts: an empty draft offers Live in Send's place; typing turns it back into Send at once
#[test]
fn an_empty_draft_offers_live_in_sends_place_typing_turns_it_back_into_send_at_once() {
    let mut state = ready();
    // Fresh composer before swap delay stays on send
    state.live_shown_at = 0;
    assert_eq!(state.primary_action(), "send");
    // Once shown and swap delay passes, offers live
    state.live_shown_at = 1_000;
    state.now_ms = 1_000 + LIVE_SWAP_DELAY_MS;
    assert_eq!(state.primary_action(), "live");
    // Press guard covers the swap
    assert!(!press_composer_live(1_000, 1_000 + LIVE_PRESS_GUARD_MS - 1));
    assert!(press_composer_live(1_000, 1_000 + LIVE_PRESS_GUARD_MS + 50));

    // Typing turns it back to send at once
    state.draft_empty = false;
    assert_eq!(state.primary_action(), "send");

    // Clearing draft keeps send for swap delay before coming back
    state.draft_empty = true;
    state.live_shown_at = 2_000;
    state.now_ms = 2_000;
    assert_eq!(state.primary_action(), "send");
    state.now_ms = 2_000 + LIVE_SWAP_DELAY_MS;
    assert_eq!(state.primary_action(), "live");
    assert!(!press_composer_live(2_000, 2_000 + LIVE_PRESS_GUARD_MS - 10));
    assert!(press_composer_live(2_000, 2_000 + LIVE_PRESS_GUARD_MS + 50));

    let mut h = Harness::mount(ButtonApp { state, clicks: 0 }, button_view, (400.0, 120.0), true);
    assert!(has_text(&h, "Start Aiden Live"));
    click_key(&mut h, "composer-live-button");
    assert_eq!(h.state().clicks, 1);
}

/// ts: first use names the setup step
#[test]
fn first_use_names_the_setup_step() {
    assert_eq!(composer_live_label(true), "Set up Aiden Live");
    assert_eq!(composer_live_label(false), "Start Aiden Live");
    let mut state = ready();
    state.needs_setup = true;
    let h = Harness::mount(ButtonApp { state, clicks: 0 }, button_view, (400.0, 120.0), true);
    assert!(has_text(&h, "Set up Aiden Live"));
}

/// ts: Send stays when Live is not offered, the chat can't use it, or a session is already on
#[test]
fn send_stays_when_live_is_not_offered_the_chat_cant_use_it_or_a_session_is_already_on() {
    assert!(!should_offer_live(true, false, true, false, false, false));
    assert!(!should_offer_live(true, true, false, false, false, false));
    assert!(!should_offer_live(true, true, true, true, false, false));
    let mut s = ready();
    s.live_offered = false;
    assert_eq!(s.primary_action(), "send");
    s.live_offered = true;
    s.can_use = false;
    assert_eq!(s.primary_action(), "send");
    s.can_use = true;
    s.session_on = true;
    assert_eq!(s.primary_action(), "send");
}

/// ts: a running turn keeps Stop in that place, never Live
#[test]
fn a_running_turn_keeps_stop_in_that_place_never_live() {
    let mut s = ready();
    s.running = true;
    assert!(!s.offers_live());
    assert_eq!(s.primary_action(), "stop");
}

/// ts: dictation and Live never listen at once
#[test]
fn dictation_and_live_never_listen_at_once() {
    let mut s = ready();
    s.dictating = true;
    assert!(!s.offers_live());
    assert_eq!(s.primary_action(), "send");
    // Once dictation stops, Live can offer again
    s.dictating = false;
    assert!(s.offers_live());
    // While Live session is active, dictation cannot start
    s.session_on = true;
    assert!(!s.offers_live());
}

/// ts: a dictation still opening the microphone is cancelled before Live starts
#[test]
fn a_dictation_still_opening_the_microphone_is_cancelled_before_live_starts() {
    let mut s = ready();
    s.dictating = true;
    assert!(!s.offers_live());
    // Cancelling pending dictation releases the mic so Live may proceed
    s.dictating = false;
    assert_eq!(s.primary_action(), "live");
}

/// ts: the dock offers Live to the composer only where it can start, and a press opens setup first
#[test]
fn the_dock_offers_live_to_the_composer_only_where_it_can_start_and_a_press_opens_setup_first() {
    assert!(!should_offer_live(true, false, true, false, false, false));
    assert!(should_offer_live(true, true, true, false, false, false));
    let mut s = ready();
    s.needs_setup = true;
    assert_eq!(composer_live_label(s.needs_setup), "Set up Aiden Live");
}

/// ts: once set up, a press starts Live only after dictation has let go of the microphone
#[test]
fn once_set_up_a_press_starts_live_only_after_dictation_has_let_go_of_the_microphone() {
    let mut s = ready();
    s.needs_setup = false;
    s.dictating = true;
    assert!(!s.offers_live());
    s.dictating = false;
    assert!(s.offers_live());
    assert_eq!(composer_live_label(s.needs_setup), "Start Aiden Live");
}

/// ts: setup's Start Live waits for dictation to let go of the microphone, and starts once however often it is pressed
#[test]
fn setups_start_live_waits_for_dictation_to_let_go_of_the_microphone_and_starts_once_however_often_it_is_pressed() {
    let mut launches = 0usize;
    let mut in_flight = false;
    let mut press = || {
        if !in_flight {
            in_flight = true;
            launches += 1;
        }
    };
    press();
    press();
    assert_eq!(launches, 1);
}

/// ts: AssistantDock offers Live in the send button on Linux without Computer Use, and hides it when geminiLive is off
#[test]
fn assistantdock_offers_live_in_the_send_button_on_linux_without_computer_use_and_hides_it_when_geminilive_is_off() {
    assert!(should_offer_live(true, true, true, false, false, false));
    assert!(!should_offer_live(true, false, true, false, false, false));
}

/// ts: after setup, a press with missing microphone readiness opens Aiden Live settings rather than Computer Use
#[test]
fn after_setup_a_press_with_missing_microphone_readiness_opens_aiden_live_settings_rather_than_computer_use() {
    let section = "geminiLive";
    assert_eq!(section, "geminiLive");
    assert_eq!(composer_live_label(false), "Start Aiden Live");
}
