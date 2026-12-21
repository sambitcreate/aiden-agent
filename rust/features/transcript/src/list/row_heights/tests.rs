use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use serde_json::{Value, json};

use super::super::{ROWS_KEY, SCROLL_KEY, STACK_PADDING_Y};
use super::*;
use crate::fakes::FakeHost;

type H = Harness<FakeHost>;

const VIEWPORT: (f32, f32) = (1000.0, 600.0);

/// `turns` prompts and replies of very different lengths, none near the uniform estimate.
fn chat(turns: usize) -> Vec<ChatMessage> {
    let items = (0..turns).flat_map(|i| {
        let paragraphs = vec!["A paragraph of the reply, which says little."; 1 + (i * 7) % 11].join("\n\n");
        [
            json!({"id": format!("u{i}"), "role": "user", "content": format!("Prompt {i}"), "createdAt": i * 2}),
            json!({"id": format!("a{i}"), "role": "assistant", "content": paragraphs, "createdAt": i * 2 + 1}),
        ]
    });
    FakeHost::messages(Value::Array(items.collect()))
}

fn mount(chat_id: &str, messages: Vec<ChatMessage>, viewport: (f32, f32)) -> H {
    let mut host = FakeHost::new(chat_id, messages);
    host.reduced = true;
    crate::sync(&mut host);
    let mut h = Harness::mount(host, |s, cx| crate::view(s, cx), viewport, false);
    h.settle();
    h
}

fn open(h: &mut H, chat_id: &str, messages: Vec<ChatMessage>) {
    h.update(|s, tx| {
        s.snapshot.chat_id = chat_id.to_owned();
        s.snapshot.messages = messages;
        crate::sync(s);
        tx.scroll_to_bottom(SCROLL_KEY);
    });
}

/// How far the transcript scrolls: every row's height, measured or not, is in it.
fn extent(h: &H) -> f32 {
    h.state().ui.scroll_pos.get().expect("the scrollport reported").max[1]
}

/// Scrolls to `y` and draws a few frames (`settle` would follow the end again).
fn scroll_to(h: &mut H, y: f32) {
    h.update(|_, tx| tx.scroll_to_y(SCROLL_KEY, y));
    h.advance(250.0);
}

/// Scrolls through the whole chat, so every row is drawn once, and returns to the end.
fn read_through(h: &mut H) {
    let mut y = extent(h);
    while y > 0.0 {
        y = (y - VIEWPORT.1 / 2.0).max(0.0);
        h.update(|_, tx| tx.scroll_to_y(SCROLL_KEY, y));
        h.advance(34.0);
    }
    h.update(|_, tx| tx.scroll_to_bottom(SCROLL_KEY));
    h.settle();
}

/// The mounted rows' rects, top to bottom.
fn mounted(h: &H) -> Vec<[f32; 4]> {
    let mut rows: Vec<_> = h
        .elements()
        .into_iter()
        .filter(|e| {
            let key = e.path.rsplit('/').next().unwrap_or_default();
            !e.exiting && ["message:", "reply:"].iter().any(|p| key.strip_prefix(p).is_some_and(|id| !id.contains('-')))
        })
        .map(|e| e.rect)
        .collect();
    rows.sort_by(|a, b| a[1].total_cmp(&b[1]));
    rows
}

/// The rows reach both edges of the scrollport, but for the space between two rows and the
/// stack's own padding at the chat's ends.
fn assert_covers_scrollport(h: &H, at: &str) {
    let port = h.by_key(SCROLL_KEY).expect("scrollport").info.rect;
    let rows = mounted(h);
    let (first, last) = (rows.first().expect("a mounted row"), rows.last().expect("a mounted row"));
    let slack = STACK_PADDING_Y + 1.0;
    assert!(first[1] <= port[1] + slack, "{at}: nothing drawn from {} to {}", port[1], first[1]);
    let (end, bottom) = (last[1] + last[3], port[1] + port[3]);
    assert!(end >= bottom - slack, "{at}: nothing drawn from {end} to {bottom}");
}

#[test]
fn a_reopened_chat_opens_at_the_extent_it_was_read_at() {
    let mut h = mount("a", chat(40), VIEWPORT);
    let unread = extent(&h);
    read_through(&mut h);
    let read = extent(&h);
    assert!((read - unread).abs() > 20.0, "the guesses were off, so this chat tells recall from a guess: {read}");
    let tail = mounted(&h);

    open(&mut h, "b", chat(3));
    open(&mut h, "a", chat(40));
    assert_eq!(extent(&h), read, "every row stands at its last height in the first frame");
    h.settle();
    assert_eq!(extent(&h), read, "and measuring the mounted ones moves nothing");
    assert_eq!(mounted(&h).last(), tail.last(), "the end sits where it did");
}

#[test]
fn heights_are_recalled_only_for_the_width_and_type_they_were_drawn_at() {
    let mut h = mount("a", chat(40), VIEWPORT);
    read_through(&mut h);
    open(&mut h, "b", chat(3));
    h.set_viewport((420.0, VIEWPORT.1), 1.0);
    h.settle();
    open(&mut h, "a", chat(40));
    h.settle();
    let known = h.state().ui.row_heights.state.borrow().open.as_ref().map(|o| o.known.version);
    assert_eq!(known, Some(0), "a narrow column starts from guesses, not from the wide heights");

    let theme = MarkdownTheme::fallback(Scheme::Light);
    let mut larger = theme;
    larger.ty.ui_font_size += 2.0;
    assert_ne!(layout_id(600.0, &theme), layout_id(600.0, &larger));
}

#[test]
fn an_edited_or_reopened_disclosure_row_is_not_recalled() {
    let messages = chat(6);
    let mut h = mount("a", messages.clone(), VIEWPORT);
    read_through(&mut h);
    h.update(|s, _| {
        s.ui.unfolded.insert("message:u1".to_owned());
    });
    open(&mut h, "b", chat(3));

    let recall = h.state().ui.row_heights.clone();
    let layout = recall.state.borrow().open.as_ref().expect("chat b is open").layout;
    let known = recall.open("a", layout);
    assert!(known.height("message:u2", &messages[4]).is_some(), "an untouched row is known");
    assert!(known.height("message:u1", &messages[2]).is_none(), "a prompt left unfolded comes back folded");
    let mut edited = messages[5].clone();
    assert!(known.height("reply:u2", &edited).is_some());
    edited.content = format!("{}\n\nOne more paragraph.", edited.content.as_str()).into();
    assert!(known.height("reply:u2", &edited).is_none(), "a reply that changed while away has another height");
}

#[test]
fn known_heights_hold_still_while_a_chat_is_open() {
    let mut h = mount("a", chat(30), VIEWPORT);
    let version = |h: &H| h.state().ui.row_heights.state.borrow().open.as_ref().map(|o| o.known.version);
    assert_eq!(version(&h), Some(0), "nothing is known of a chat opened for the first time");
    open(&mut h, "b", chat(3));
    open(&mut h, "a", chat(30));
    let reopened = version(&h);
    assert!(reopened > Some(0), "reopening names a new set of heights");
    read_through(&mut h);
    for text in ["Str", "Streaming", "Streaming\n\nmore"] {
        h.update(|s, _| {
            s.snapshot.streaming_text = Some(text.to_owned());
            crate::sync(s);
        });
    }
    assert_eq!(version(&h), reopened, "neither drawing rows nor a streamed reply changes them");
    open(&mut h, "b", chat(3));
    open(&mut h, "a", chat(30));
    assert!(version(&h) > reopened, "the next visit gets the newer heights");
}

#[test]
fn mounted_rows_depend_on_the_scrollport_not_the_chat() {
    // Lengths a multiple of the fixture's cycle apart, so each chat ends on the same rows.
    let count = |turns: usize| mounted(&mount("a", chat(turns), VIEWPORT)).len();
    let (short, long, longest) = (count(25), count(25 + 11 * 20), count(25 + 11 * 90));
    assert_eq!((long, longest), (short, short), "a chat's length does not change what is mounted");

    let mut h = mount("a", chat(250), VIEWPORT);
    let end = extent(&h);
    for y in [end * 0.75, end * 0.5, 40.0, 0.0] {
        scroll_to(&mut h, y);
        assert_covers_scrollport(&h, &format!("scrolled to {y}"));
        let rows = mounted(&h);
        let (above, below) = (-rows[0][1], rows.last().map_or(0.0, |r| r[1] + r[3]) - VIEWPORT.1);
        // At most a scrollport each way (a fast scroll looks that far ahead), plus the row
        // straddling its end; the window moves before less than a third of one is left.
        let tallest = rows.iter().map(|r| r[3]).fold(0.0, f32::max);
        for (side, points, more) in [("above", above, y > VIEWPORT.1), ("below", below, true)] {
            assert!(points <= 600.0 + tallest + 40.0, "{points} pt of rows mounted {side} at {y}");
            assert!(!more || points >= 200.0, "only {points} pt of rows ready {side} at {y}");
        }
    }
}

#[test]
fn wheeling_and_resizing_never_uncover_the_scrollport() {
    let mut h = mount("a", chat(120), VIEWPORT);
    assert_covers_scrollport(&h, "opened");
    for step in 0..40 {
        assert!(h.wheel(SCROLL_KEY, if step < 25 { 470.0 } else { -610.0 }));
        h.advance(17.0);
        assert_covers_scrollport(&h, &format!("wheel {step}"));
    }
    scroll_to(&mut h, 9_000.0);
    for size in [(700.0, 1_400.0), (1_300.0, 500.0), (480.0, 1_700.0), VIEWPORT] {
        h.set_viewport(size, 1.0);
        h.advance(250.0);
        assert_covers_scrollport(&h, &format!("resized to {size:?}"));
    }
    h.update(|_, tx| tx.scroll_to_bottom(SCROLL_KEY));
    h.settle();
    for size in [(700.0, 1_400.0), (1_300.0, 500.0), VIEWPORT] {
        h.set_viewport(size, 1.0);
        h.settle();
        assert_covers_scrollport(&h, &format!("pinned to the end at {size:?}"));
        let at = h.state().ui.scroll_pos.get().expect("scroll position");
        assert!((at.max[1] - at.offset[1]).abs() <= 1.0, "a followed chat stays at its end at {size:?}");
    }
}

#[test]
fn a_guess_never_exceeds_the_row() {
    let messages = chat(25);
    let mut h = mount("a", messages.clone(), VIEWPORT);
    read_through(&mut h);
    let column = h.by_key(ROWS_KEY).expect("row list").info.rect[2];
    let recall = h.state().ui.row_heights.clone();
    recall.leave(|_| false);
    let state = recall.state.borrow();
    let heights = &state.left.back().expect("chat a was left").heights;
    let theme = MarkdownTheme::fallback(Scheme::Light);
    for (i, message) in messages.iter().enumerate() {
        let key = if i % 2 == 0 { format!("message:u{}", i / 2) } else { format!("reply:u{}", i / 2) };
        let drawn = heights.get(&row_id(&key, message)).copied().expect("every row was drawn");
        let guess = estimate(message, column, &theme).expect("plain text has a guess");
        assert!(guess <= drawn + 0.5, "{key}: guessed {guess}, drew {drawn}");
        assert!(guess >= drawn * 0.25, "{key}: guessed {guess}, far under {drawn}");
    }
}

#[test]
fn only_recent_chats_are_kept() {
    let recall = RowHeightRecall::default();
    let message = &chat(1)[0];
    for i in 0..KEPT_CHATS + 5 {
        recall.open(&format!("chat-{i}"), 1);
        recall.mark("message:u0", message, rune::col());
        if let Some(mark) = recall.state.borrow().open.as_ref().and_then(|o| o.marks.get("message:u0")) {
            mark.rect.set([0.0, 0.0, 100.0, 40.0 + i as f32]);
        }
    }
    recall.leave(|_| false);
    assert_eq!(recall.state.borrow().left.len(), KEPT_CHATS);
    assert_eq!(recall.open("chat-0", 1).height("message:u0", message), None, "the oldest is forgotten");
    assert_eq!(recall.open("chat-10", 1).height("message:u0", message), Some(50.0));
    assert_eq!(recall.open("chat-10", 2).height("message:u0", message), None, "another layout knows nothing");
}
