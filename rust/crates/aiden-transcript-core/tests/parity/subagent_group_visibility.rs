//! port-of: renderer/lib/subagent-group-visibility.test.ts
use aiden_transcript_core::subagent_group_visibility::{SubagentGroupOnScreenHook, SubagentGroupVisibility};

/// ts: a batch counts as on screen while any of its cards is, through a live-to-saved handoff
#[test]
fn a_batch_counts_as_on_screen_while_any_of_its_cards_is_through_a_live_to_saved_handoff() {
    let mut io = SubagentGroupVisibility::default();
    io.observe("live", "gen-1");
    io.observe("saved", "gen-1");

    assert!(!io.is_any_on_screen(["gen-1"]), "nothing is on screen until the observer says so");
    io.report(&[("live", true)]);
    assert!(io.is_any_on_screen(["gen-1"]));
    assert!(!io.is_any_on_screen(["gen-2"]), "another batch's card does not count");
    assert_eq!(io.on_screen_element(["gen-2", "gen-1"]), Some("live"));

    io.report(&[("saved", true)]);
    io.unobserve("live");
    assert!(io.is_any_on_screen(["gen-1"]), "the saved card still stands for the batch");
    io.report(&[("saved", false)]);
    assert!(!io.is_any_on_screen(["gen-1"]), "scrolled away");
    io.unobserve("saved");
    assert_eq!(io.observed_count(), 0, "unmounted cards are no longer watched");
}

/// ts: the hook re-renders as a batch's card scrolls in and out of view
#[test]
fn the_hook_re_renders_as_a_batch_s_card_scrolls_in_and_out_of_view() {
    let mut io = SubagentGroupVisibility::default();
    io.observe("card", "gen-hook");
    let mut hook = SubagentGroupOnScreenHook::default();
    assert!(!hook.read(&io, &["gen-hook"]));
    io.report(&[("card", true)]);
    assert!(hook.read(&io, &["gen-hook"]));
    assert!(!hook.read(&io, &["gen-other"]), "a different batch has no card on screen");
    hook.read(&io, &["gen-hook"]);
    io.report(&[("card", false)]);
    assert!(!hook.read(&io, &["gen-hook"]));
    io.unobserve("card");
}

/// ts: a card hidden behind the composer is not on screen: the composer's height moves the boundary
#[test]
fn a_card_hidden_behind_the_composer_is_not_on_screen_the_composer_s_height_moves_the_boundary() {
    let mut io = SubagentGroupVisibility::default();
    io.observe("card", "gen-inset");
    let before = io.observer_generation();

    assert!(!io.set_bottom_inset(4.0));
    assert_eq!(io.observer_generation(), before);

    assert!(io.set_bottom_inset(160.0));
    let after = io.observer_generation();
    assert_ne!(after, before, "a real change builds a new observer");
    assert_eq!(io.root_margin(), "0px 0px -160px 0px");
    assert!(io.is_observed("card"), "every card is watched again");

    io.unobserve("card");
    assert!(!io.is_observed("card"));
    io.set_bottom_inset(0.0);
}
