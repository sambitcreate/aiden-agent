//! port-of: renderer/lib/selection-quote.test.ts

use std::cell::Cell;

use aiden_composer_core::text_quotes::{QuoteRole, QuoteSource, TextQuoteInput};
use aiden_feature_transcript::fakes::FakeHost;
use aiden_feature_transcript::list::SCROLL_KEY;
use aiden_feature_transcript::selection_quote::{
    Area, Placement, PlacementInput, QUOTE_BUTTON_KEY, QUOTE_TOOLBAR_KEY, Side, place_toolbar, poll,
};
use aiden_feature_transcript::sync;
use aiden_rune_test::Harness;
use aiden_transcript_core::effects::TranscriptEffect;
use pretty_assertions::assert_eq;
use rune::{Cx, El, Key, KeyEvent, Mods};
use serde_json::{Value, json};

use crate::support::{H, change, host, mount, view};

const VIEWPORT: Area = Area { left: 0.0, top: 100.0, right: 800.0, bottom: 700.0 };
pub const TOOLBAR: [f32; 2] = [86.0, 30.0];
pub const REPLY: &str = "Workers persist dead-letter events for later.";
const PROMPT: &str = "Where do the lost events go?";

fn place(selection: [f32; 4], backward: bool, multi_line: bool) -> Option<Placement> {
    let [top, bottom, left, right] = selection;
    let selection = Area { left, top, right, bottom };
    place_toolbar(PlacementInput { selection, viewport: VIEWPORT, toolbar: TOOLBAR, backward, multi_line })
}

fn side_and_top(placed: Option<Placement>) -> (Side, f32) {
    let placed = placed.expect("a place");
    (placed.side, placed.top)
}

/// ts: computeQuoteToolbarPlacement places toolbar above short or backward selections and below multi-line forward selections
#[test]
fn compute_quote_toolbar_placement_places_toolbar_above_short_or_backward_selections_and_below_multi_line_ones() {
    assert_eq!(side_and_top(place([300.0, 320.0, 200.0, 360.0], false, false)), (Side::Above, 262.0));
    assert_eq!(side_and_top(place([300.0, 380.0, 200.0, 500.0], false, true)), (Side::Below, 388.0));
    assert_eq!(side_and_top(place([300.0, 380.0, 200.0, 500.0], true, true)), (Side::Above, 262.0));
}

/// ts: computeQuoteToolbarPlacement flips when near viewport edges, clamps horizontally, and hides when scrolled out of view
#[test]
fn compute_quote_toolbar_placement_flips_near_edges_clamps_horizontally_and_hides_when_scrolled_out() {
    let near_top = place([105.0, 125.0, 10.0, 50.0], false, false).expect("a place");
    assert_eq!((near_top.side, near_top.left), (Side::Below, 8.0));
    assert_eq!(place([20.0, 80.0, 200.0, 400.0], false, false), None);

    // Rust only: the other edges, and a selection that leaves no room on either side.
    let near_bottom = place([640.0, 690.0, 760.0, 799.0], false, true).expect("a place");
    assert_eq!((near_bottom.side, near_bottom.left, near_bottom.top), (Side::Above, 706.0, 602.0));
    assert_eq!(side_and_top(place([90.0, 710.0, 200.0, 400.0], false, true)), (Side::Below, 662.0));
    assert_eq!(side_and_top(place([90.0, 710.0, 200.0, 400.0], true, true)), (Side::Above, 108.0));
}

fn prompt() -> Value {
    json!({ "id": "u1", "role": "user", "content": PROMPT, "createdAt": 1 })
}

fn reply(text: &str) -> Value {
    json!({ "id": "a1", "role": "assistant", "content": text, "createdAt": 2 })
}

pub fn chat(text: &str) -> H {
    mount(forkable(json!([prompt(), reply(text)])))
}

/// A chat whose messages can be forked, all but its first prompt.
fn forkable(messages: Value) -> FakeHost {
    let mut host = host(messages);
    host.snapshot.can_fork = true;
    host.snapshot.unforkable_first_prompt = true;
    host
}

/// The box of the element drawing exactly `text`.
pub fn rect_of(h: &H, text: &str) -> [f32; 4] {
    let drawn = h.elements().into_iter().find(|e| !e.inert && e.text.as_deref() == Some(text));
    drawn.unwrap_or_else(|| panic!("{text:?} is drawn")).rect
}

fn start_drag(h: &mut H, from: (f32, f32), to: (f32, f32)) {
    h.rt.pointer_move(from.0, from.1);
    h.rt.pointer_down(from.0, from.1);
    h.settle();
    h.rt.pointer_move(to.0, to.1);
    h.settle();
}

/// Drags over the whole of the one line `text`.
pub fn select(h: &mut H, text: &str) {
    let [x, y, w, height] = rect_of(h, text);
    let (from, to) = ((x + 1.0, y + height / 2.0), (x + w - 1.0, y + height / 2.0));
    start_drag(h, from, to);
    h.rt.pointer_up(to.0, to.1);
    h.settle();
}

pub fn button_shows(h: &H) -> bool {
    h.by_key(QUOTE_BUTTON_KEY).is_some()
}

pub fn quote_of(role: QuoteRole, id: &str, text: &str) -> TextQuoteInput {
    let source = QuoteSource::Message { role, message_id: Some(id.to_owned()) };
    TextQuoteInput { source, text: text.to_owned() }
}

pub fn press_button(h: &mut H, name: &str) {
    let button = h.by_role("button", name).unwrap_or_else(|| panic!("the {name} button"));
    h.click_node(&button);
    h.settle();
}

/// ts: resolveSelectionWithinScope rejects selections inside streaming replies or ignored containers
#[test]
fn resolve_selection_within_scope_rejects_selections_inside_streaming_replies_or_ignored_containers() {
    let mut host = host(json!([prompt()]));
    host.snapshot.streaming_text = Some("Streaming sentence".to_owned());
    host.reduced = true;
    let mut h = mount(host);
    select(&mut h, "Streaming sentence");
    assert!(h.rt.text_selection().is_some(), "the text of a running reply can be selected");
    assert!(!button_shows(&h));

    let mut h = chat("Settled sentence");
    select(&mut h, "Settled sentence");
    let selected = h.state().ui.selected_quote.clone().expect("the selection");
    assert_eq!(selected.quote, quote_of(QuoteRole::Assistant, "a1", "Settled sentence"));
    assert!(!selected.backward);
    assert!(button_shows(&h));
}

/// rust-only: what Aiden wrote into the chat itself is not quoted.
#[test]
fn a_notice_of_aiden_cannot_be_quoted() {
    let notice = json!({
        "id": "n1", "role": "assistant", "content": "The model was changed.", "createdAt": 3,
        "notice": { "kind": "info" },
    });
    let mut h = mount(host(json!([prompt(), reply(REPLY), notice])));
    select(&mut h, "The model was changed.");
    assert!(h.rt.text_selection().is_some());
    assert!(!button_shows(&h));
}

/// rust-only: the button waits for the end of the drag.
#[test]
fn the_button_appears_when_the_drag_ends_and_goes_when_the_selection_does() {
    let mut h = chat(REPLY);
    let [x, y, w, height] = rect_of(&h, REPLY);
    let (left, right, middle) = (x + 1.0, x + w - 1.0, y + height / 2.0);
    // Dragged to the left, over text of the person's own message too.
    start_drag(&mut h, (right, middle), (left, middle));
    h.settle();
    assert!(!button_shows(&h));
    h.rt.pointer_up(left, middle);
    h.settle();
    assert!(button_shows(&h));
    assert!(h.state().ui.selected_quote.as_ref().is_some_and(|selected| selected.backward));

    h.click_at(right + 40.0, middle + 200.0);
    h.settle();
    assert!(!button_shows(&h));

    select(&mut h, PROMPT);
    press_button(&mut h, "Quote");
    assert_eq!(h.state().quoted, [quote_of(QuoteRole::User, "u1", PROMPT)]);
}

/// Escape in the transcript, and the app's poll after it.
fn escape(h: &mut H) {
    h.focus(SCROLL_KEY);
    h.press("Escape");
    h.update(|s, _| assert!(poll(s) && !poll(s)));
}

/// rust-only: Escape hides the button, not the selection.
#[test]
fn escape_hides_the_button_until_the_selection_changes() {
    let mut h = chat(REPLY);
    select(&mut h, REPLY);
    escape(&mut h);
    h.settle();
    assert!(!button_shows(&h));
    assert!(h.rt.text_selection().is_some());

    select(&mut h, PROMPT);
    assert!(button_shows(&h));
}

/// rust-only: a quote names one message, so text of two has none.
#[test]
fn a_selection_over_two_messages_offers_no_quote() {
    let mut h = chat(REPLY);
    let (from, to) = (rect_of(&h, PROMPT), rect_of(&h, REPLY));
    let end = (to[0] + to[2] / 2.0, to[1] + to[3] / 2.0);
    start_drag(&mut h, (from[0] + 2.0, from[1] + from[3] / 2.0), end);
    h.rt.pointer_up(end.0, end.1);
    h.settle();
    assert!(!button_shows(&h));
}

/// rust-only: another chat starts without the last one's selection.
#[test]
fn opening_another_chat_takes_the_button_away() {
    let mut h = chat(REPLY);
    select(&mut h, REPLY);
    change(&mut h, |s| {
        s.snapshot.chat_id = "chat-2".to_owned();
        s.snapshot.messages = FakeHost::messages(json!([reply("Another chat.")]));
    });
    h.settle();
    assert!(!button_shows(&h));
    assert!(h.state().ui.selected_quote.is_none());
}

fn menu_items(h: &H) -> Vec<String> {
    h.all_by_role("menuitem").iter().filter_map(|item| item.name().map(str::to_owned)).collect()
}

pub fn choose(h: &mut H, name: &str) {
    let item = h.by_role("menuitem", name).unwrap_or_else(|| panic!("the {name} entry"));
    h.click_node(&item);
    h.settle();
}

pub fn open_menu_at(h: &mut H, text: &str) {
    let [x, y, w, height] = rect_of(h, text);
    h.rt.secondary_down(x + w / 2.0, y + height / 2.0);
    h.rt.secondary_up(x + w / 2.0, y + height / 2.0);
    h.settle();
}

/// rust-only: `ForkMenuContent`'s entries, with and without selected text.
#[test]
fn the_message_menu_offers_copy_and_quote_for_selected_text_above_the_forks() {
    let mut h = chat(REPLY);
    open_menu_at(&mut h, REPLY);
    let forks = menu_items(&h);
    assert_eq!(forks.first().map(String::as_str), Some("Fork from here"));
    h.press("Escape");
    h.settle();

    select(&mut h, REPLY);
    open_menu_at(&mut h, REPLY);
    let with_text: Vec<String> = ["Copy", "Quote"].map(str::to_owned).into_iter().chain(forks.clone()).collect();
    assert_eq!(menu_items(&h), with_text);
    assert!(!button_shows(&h), "the menu stands in for the button");
    choose(&mut h, "Copy");
    assert!(h.state().effects.contains(&TranscriptEffect::CopyText(REPLY.to_owned())));
    assert!(button_shows(&h));

    open_menu_at(&mut h, REPLY);
    choose(&mut h, "Quote");
    assert_eq!(h.state().quoted, [quote_of(QuoteRole::Assistant, "a1", REPLY)]);
}

/// rust-only: Shift+F10 is the keyboard's way to Quote, also after Escape hid the button.
#[test]
fn shift_f10_opens_the_menu_of_the_selected_text() {
    let mut h = chat(REPLY);
    select(&mut h, REPLY);
    escape(&mut h);
    h.rt.key(KeyEvent { key: Key::Function(10), mods: Mods { shift: true, ..Mods::default() } });
    h.settle();
    assert_eq!(menu_items(&h).get(..3), Some(&["Copy", "Quote", "Fork from here"].map(str::to_owned)[..]));
    h.press("ArrowDown");
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().quoted, [quote_of(QuoteRole::Assistant, "a1", REPLY)]);
    assert!(menu_items(&h).is_empty() && !button_shows(&h));
}

/// rust-only: the first prompt has no fork, so its menu is there for its selected text alone.
#[test]
fn a_message_without_a_fork_has_a_menu_for_its_selected_text() {
    let mut h = chat(REPLY);
    select(&mut h, PROMPT);
    open_menu_at(&mut h, PROMPT);
    assert_eq!(menu_items(&h), ["Copy", "Quote"]);
    choose(&mut h, "Quote");
    assert_eq!(h.state().quoted, [quote_of(QuoteRole::User, "u1", PROMPT)]);
}

thread_local! {
    static VIEWS: Cell<usize> = const { Cell::new(0) };
}

fn counted_view(s: &FakeHost, cx: &mut Cx<FakeHost>) -> El {
    VIEWS.with(|views| views.set(views.get() + 1));
    view(s, cx)
}

fn long_chat() -> H {
    let mut long: Vec<Value> = (0..400)
        .flat_map(|n| {
            [
                json!({ "id": format!("u{n}"), "role": "user", "content": format!("Question {n}"), "createdAt": n * 2 }),
                json!({ "id": format!("a{n}"), "role": "assistant", "content": format!("Answer {n}"), "createdAt": n * 2 + 1 }),
            ]
        })
        .collect();
    long.push(json!({ "id": "a-last", "role": "assistant", "content": REPLY, "createdAt": 900 }));
    let mut host = host(Value::Array(long));
    host.fork_summary_fp = Some(1);
    sync(&mut host);
    let mut h = Harness::mount(host, counted_view, (900.0, 900.0), false);
    h.settle();
    h
}

/// rust-only: several paragraphs of one reply are one quote, and its button is below them.
#[test]
fn a_selection_over_paragraphs_of_one_reply_is_one_quote() {
    let mut h = chat("Workers persist events.\n\nThey keep them for a week.");
    let (from, to) = (rect_of(&h, "Workers persist events."), rect_of(&h, "They keep them for a week."));
    let end = (to[0] + to[2] - 1.0, to[1] + to[3] / 2.0);
    start_drag(&mut h, (from[0] + 1.0, from[1] + from[3] / 2.0), end);
    h.rt.pointer_up(end.0, end.1);
    h.settle();
    let bar = h.by_key(QUOTE_TOOLBAR_KEY).expect("the toolbar").info.rect;
    assert!(bar[1] >= to[1] + to[3], "{bar:?} is below {to:?}");
    press_button(&mut h, "Quote");
    let text = "Workers persist events.\n\nThey keep them for a week.";
    assert_eq!(h.state().quoted, [quote_of(QuoteRole::Assistant, "a1", text)]);
}

/// rust-only: a drag stays with the text it selects, however long the chat is.
#[test]
fn dragging_over_a_long_chat_never_draws_the_view_again() {
    let mut h = long_chat();
    let [x, y, w, height] = rect_of(&h, REPLY);
    let middle = y + height / 2.0;
    h.rt.pointer_move(x + 1.0, middle);
    h.rt.pointer_down(x + 1.0, middle);
    h.settle();
    let before = VIEWS.with(Cell::get);
    for step in 1..=20_u8 {
        h.rt.pointer_move(x + w * f32::from(step) / 21.0, middle);
        h.advance(16.0);
    }
    assert_eq!(VIEWS.with(Cell::get) - before, 0, "views drawn during the drag");
    h.rt.pointer_up(x + w - 1.0, middle);
    h.settle();
    assert!(button_shows(&h));
}

/// rust-only: the button stays with its text while the chat scrolls, and leaves with it.
#[test]
fn the_button_follows_its_text_and_leaves_when_that_scrolls_out() {
    let mut messages: Vec<Value> = (0..60)
        .map(
            |n| json!({ "id": format!("a{n}"), "role": "assistant", "content": format!("Answer {n}"), "createdAt": n }),
        )
        .collect();
    messages.push(json!({ "id": "a-last", "role": "assistant", "content": REPLY, "createdAt": 900 }));
    let mut host = host(Value::Array(messages));
    sync(&mut host);
    let mut h = Harness::mount(host, view, (900.0, 600.0), false);
    h.settle();
    select(&mut h, REPLY);
    let top = |h: &H| h.by_key(QUOTE_TOOLBAR_KEY).map(|bar| bar.info.rect[1]);
    let before = top(&h).expect("the toolbar");

    h.wheel(SCROLL_KEY, 60.0);
    h.advance(100.0);
    let after = top(&h).expect("the toolbar");
    assert!((after - before).abs() > 20.0, "{before} -> {after}");
    h.wheel(SCROLL_KEY, 900.0);
    h.advance(100.0);
    assert_eq!(top(&h), None);

    h.rt.key(KeyEvent { key: Key::Function(10), mods: Mods { shift: true, ..Mods::default() } });
    h.advance(100.0);
    assert_eq!(menu_items(&h), ["Copy", "Quote"]);
}
