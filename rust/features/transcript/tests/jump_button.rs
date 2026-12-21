//! rust-only: the jump button is an island. Its show delay ends without the transcript being
//! rebuilt, and leaving or reaching the end still redraws the view.

use std::cell::Cell;

use aiden_feature_transcript::fakes::FakeHost;
use aiden_feature_transcript::jump_button::JUMP_ISLAND_KEY;
use aiden_feature_transcript::list::SCROLL_KEY;
use aiden_feature_transcript::{TranscriptHost, sync, view};
use aiden_rune_test::Harness;
use aiden_transcript_core::follow::JUMP_BUTTON_SHOW_DELAY_MS;
use rune::{Cx, El, Tx};
use serde_json::json;

const FRAME_MS: f64 = 1_000.0 / 60.0;

thread_local! {
    static VIEWS: Cell<u32> = const { Cell::new(0) };
}

fn counted(host: &FakeHost, cx: &mut Cx<FakeHost>) -> El {
    VIEWS.set(VIEWS.get() + 1);
    view(host, cx)
}

/// The app's transcript deadline: when `sync`'s time comes, what is due is redrawn.
fn poll(host: &mut FakeHost, _now: f64, tx: &mut Tx) -> bool {
    let before = host.now;
    host.now += FRAME_MS;
    sync(host);
    let ui = host.transcript_ui();
    let due = ui.far_since.map(|since| since + JUMP_BUTTON_SHOW_DELAY_MS);
    due.filter(|due| before < *due && *due <= host.now).is_some_and(|due| ui.redraw_due(due, tx))
}

fn mounted() -> Harness<FakeHost> {
    let messages: Vec<_> = (0..40)
        .map(|i| {
            json!({
                "id": format!("m{i}"),
                "role": if i % 2 == 0 { "user" } else { "assistant" },
                "content": format!("Line {i}. {}", "Some words to fill it. ".repeat(8)),
                "createdAt": i + 1
            })
        })
        .collect();
    let mut host = FakeHost::new("jump", FakeHost::messages(json!(messages)));
    host.reduced = true;
    sync(&mut host);
    let mut h = Harness::mount(host, counted, (800.0, 500.0), false);
    h.settle();
    h.rt.poll = Some(poll);
    h.advance(100.0);
    h
}

fn scroll_up(h: &mut Harness<FakeHost>) {
    h.update(|_, tx| tx.scroll_to_y(SCROLL_KEY, 0.0));
    h.advance(50.0);
    assert!(h.state().transcript_ui().far, "the reader stands far from the end");
}

fn button(h: &Harness<FakeHost>) -> bool {
    h.by_role("button", "Scroll to bottom").is_some()
}

#[test]
fn the_button_appears_after_its_delay_without_rebuilding_the_transcript() {
    let _verify = rune::memo::verify::guard_region_verify(rune::memo::MemoVerifyMode::WARN);
    let mut h = mounted();
    assert!(h.by_key(JUMP_ISLAND_KEY).is_none(), "nothing floats over a transcript at its end");
    scroll_up(&mut h);
    let place = h.by_key(JUMP_ISLAND_KEY).expect("the button's place").info.rect;
    assert!(!button(&h), "not before the delay");

    let (views, before) = (VIEWS.get(), h.rt.retained_stats());
    h.advance(JUMP_BUTTON_SHOW_DELAY_MS + 100.0);
    let after = h.rt.retained_stats();
    assert!(button(&h));
    assert_eq!(VIEWS.get(), views, "only the island was drawn: {after:?}");
    assert_eq!((after.splices, after.fallbacks), (before.splices + 1, before.fallbacks), "{after:?}");
    assert_eq!(h.rt.verify_retained_regions(), Vec::<String>::new());

    let drawn = h.by_key("transcript-jump").expect("button").info.rect;
    assert_eq!(drawn, place, "the button fills the place kept for it");
}

#[test]
fn the_button_works_from_its_island_and_goes_when_the_end_is_reached() {
    let mut h = mounted();
    scroll_up(&mut h);
    h.advance(JUMP_BUTTON_SHOW_DELAY_MS + 100.0);
    h.focus("transcript-jump");
    assert_eq!(h.focused().as_deref(), Some("transcript-jump"), "reachable by keyboard");
    let jump = h.by_role("button", "Scroll to bottom").expect("button");
    h.click_node(&jump);
    h.advance(100.0);
    assert_eq!(h.rt.scroll_at_bottom(SCROLL_KEY), Some(true));
    assert!(!button(&h));

    // A reader who comes back by hand before the delay never sees it.
    scroll_up(&mut h);
    h.update(|_, tx| tx.scroll_to_bottom_instant(SCROLL_KEY));
    h.advance(JUMP_BUTTON_SHOW_DELAY_MS + 100.0);
    assert!(!button(&h));
}

#[test]
fn an_idle_transcript_redraws_no_island() {
    let mut h = mounted();
    scroll_up(&mut h);
    h.advance(JUMP_BUTTON_SHOW_DELAY_MS + 100.0);
    let (views, before) = (VIEWS.get(), h.rt.retained_stats());
    h.advance(1_000.0);
    assert_eq!((VIEWS.get(), h.rt.retained_stats()), (views, before));
    assert!(button(&h), "the button stays while the reader does");
}
