//! port-of: renderer/components/chat-find-bar.test.tsx
//!
//! Find in a long chat while a reply streams (main #1269): the messages above keep their counts,
//! only what changed is built again, and the result is always the one a new scan gives.

use aiden_feature_transcript::chat_find_bar::RowMatches;
use aiden_feature_transcript::fakes::FakeHost;
use aiden_feature_transcript::find_scan::{FindScanCache, refresh_find_matches};
use aiden_feature_transcript::list::SCROLL_KEY;
use aiden_feature_transcript::{sync, view};
use aiden_protocol::ChatMessage;
use aiden_rune_test::Harness;
use aiden_theme::ChatViewStyle;
use serde_json::{Value, json};

const TURNS: usize = 60;

fn history() -> Vec<ChatMessage> {
    let items = (0..TURNS)
        .flat_map(|i| {
            [
                json!({ "id": format!("u{i}"), "role": "user", "content": format!("Question {i}"), "createdAt": i * 2 + 1 }),
                json!({ "id": format!("a{i}"), "role": "assistant", "createdAt": i * 2 + 2,
                    "content": if i % 20 == 0 { format!("The **needle** of turn {i}.") } else { format!("Answer {i}.") } }),
            ]
        })
        .collect();
    FakeHost::messages(Value::Array(items))
}

/// The chat with one more prompt, whose reply is `streamed` so far, searched for `query`.
fn searched(style: ChatViewStyle, streamed: &str, query: &str) -> FakeHost {
    let mut messages = history();
    messages.extend(FakeHost::messages(json!([
        { "id": "last", "role": "user", "content": "Explain the rollout", "createdAt": 1000 }
    ])));
    let mut host = FakeHost::new("long", messages);
    host.reduced = true;
    host.chat_view_style = style;
    host.snapshot.streaming_text = Some(streamed.to_owned());
    sync(&mut host);
    host.ui.find.open = true;
    host.ui.find.query.text = query.to_owned();
    refresh_find_matches(&mut host, true, None);
    host
}

/// Streams `text` as the whole reply so far; gives the rows built to count its matches.
fn stream(host: &mut FakeHost, text: &str) -> usize {
    let before = host.ui.find.scan_cache.built_rows;
    host.snapshot.streaming_text = Some(text.to_owned());
    host.now += 200.0;
    sync(host);
    host.ui.find.scan_cache.built_rows - before
}

fn row(key: &str, start: usize, count: usize) -> RowMatches {
    RowMatches { row_key: key.to_owned(), start, count }
}

/// ts: ChatFindBar with localSearch preserves match order, paints active highlight, reveals target, and highlights unpersisted streaming rows
#[test]
fn a_streaming_reply_is_searched_in_order_without_building_the_messages_above_again() {
    let mut host = searched(ChatViewStyle::default(), "Nothing yet.", "needle");
    assert_eq!(host.ui.find.scan_cache.built_rows, TURNS * 2 + 5, "a new query builds every row and slot once");

    let built = stream(&mut host, "A needle and a needle");
    assert!(built <= 4, "only the live reply and the slots after it are built, not {built}");
    let old = [row("reply:u0", 0, 1), row("reply:u20", 1, 1), row("reply:u40", 2, 1)];
    assert_eq!(host.ui.find.rows, [&old[..], &[row("reply:last", 3, 2)]].concat(), "in the order they are read");

    // An edited message is searched again, and only that one; the ones below it move up.
    host.snapshot.messages[1].content = "No match any more.".into();
    let built = stream(&mut host, "A needle and a needle");
    assert!(built <= 5, "one edited message is built with the live reply, not {built}");
    let moved = [row("reply:u20", 0, 1), row("reply:u40", 1, 1), row("reply:last", 2, 2)];
    assert_eq!(host.ui.find.rows, moved);

    // Stepping into the reply that has no saved message marks its match and brings it on screen.
    let mut h = Harness::mount(host, |s, cx| view(s, cx), (800.0, 600.0), true);
    h.update(|s, tx| {
        s.ui.find.current = 2;
        s.ui.find.step(1, tx);
    });
    h.settle();
    let info = h.by_key(SCROLL_KEY).expect("the transcript").info;
    let live = h.by_key("reply:last").expect("the live reply is mounted").info;
    assert!(live.visible[3] > 0.0 && live.rect[1] < info.rect[1] + info.rect[3], "the live reply is on screen");
    let marks: Vec<_> =
        h.elements().into_iter().filter(|e| e.role == "mark" && e.path.contains("reply:last")).collect();
    let [other, current] = marks.as_slice() else { panic!("both matches of the live reply are marked: {marks:?}") };
    assert!(current.fill.a > other.fill.a, "the current match is the solid one");
}

/// ts: TurnDeck findCardsRef memoizes array reference on unchanged snapshots and patches only the live card on stream updates
#[test]
fn cards_keep_their_counts_and_only_the_live_card_is_built_for_a_streamed_word() {
    let mut host = searched(ChatViewStyle::Cards, "Nothing yet.", "needle");
    assert_eq!(host.ui.find.scan_cache.built_rows, TURNS + 1, "a new query builds every card once");
    assert_eq!(host.ui.find.rows.len(), 3);

    assert_eq!(stream(&mut host, "Nothing yet."), 0, "an unchanged chat builds nothing");
    assert_eq!(stream(&mut host, "A needle"), 1);
    assert_eq!(host.ui.find.total, 4);
    assert_eq!(host.ui.find.rows.last().map(|r| (r.start, r.count)), Some((3, 1)));

    host.ui.find.query.text = "answer".to_owned();
    refresh_find_matches(&mut host, true, None);
    assert_eq!(host.ui.find.total, TURNS - 3, "another query takes nothing from the last one's counts");
}

/// `renderer/lib/turn-deck.test.ts`, "maintains exact live streaming find parity across monotonic
/// growth, non-monotonic edits, and markdown boundary constructs": what is kept between two words
/// never makes the result differ from a new scan of the same reply.
#[test]
fn a_reply_searched_while_it_streams_matches_a_new_search_of_the_same_reply() {
    let p1 = "First paragraph with **needle** and [Visible](https://hidden.example/needle).";
    let grown = format!("{p1}\n\nSecond paragraph mentioning Needle again.");
    let code = format!("{grown}\n\n```ts\nconst raw = '**needle**';\n```");
    let open_fence = format!("{p1}\n\n```md\nstill **needle** inside\n\nsecond line inside fence");
    let closed_fence = format!("{open_fence}\n```\n\nAfter fence **needle** bold.");
    let comment = format!("{p1}\n\n<!-- hidden-comment needle\n\nstill hidden needle");
    let after_comment = format!("{comment} -->\n\nVisible after comment needle.");
    let reference = format!("{p1}\n\nSee [Doc Label][ref-1].\n\n[ref-1]: https://secret-ref.example/needle");
    let steps =
        [p1, p1, &grown, &code, &open_fence, &closed_fence, &comment, &after_comment, &reference, "Shorter needle"];
    for style in [ChatViewStyle::default(), ChatViewStyle::Cards] {
        for query in ["needle", "**needle**", "hidden", "doc label"] {
            let mut streamed = searched(style, "", query);
            for text in steps {
                stream(&mut streamed, text);
                let kept = streamed.ui.find.rows.clone();
                streamed.ui.find.scan_cache = FindScanCache::default();
                refresh_find_matches(&mut streamed, false, None);
                assert_eq!(kept, streamed.ui.find.rows, "{query:?} in {text:?}");
            }
        }
    }
}

/// Matches past the limit: the row that was cut short is counted anew when room comes free.
#[test]
fn a_row_cut_short_by_the_match_limit_is_counted_again_when_there_is_room() {
    let many = |n: usize| "needle ".repeat(n);
    let mut host = FakeHost::new(
        "many",
        FakeHost::messages(json!([
            { "id": "u", "role": "user", "content": many(900), "createdAt": 1 },
            { "id": "a", "role": "assistant", "content": many(400), "createdAt": 2 },
        ])),
    );
    host.reduced = true;
    sync(&mut host);
    host.ui.find.open = true;
    host.ui.find.query.text = "needle".to_owned();
    refresh_find_matches(&mut host, true, None);
    assert_eq!(host.ui.find.rows, [row("message:u", 0, 900), row("reply:u", 900, 100)]);
    host.snapshot.messages[0].content = many(10).into();
    refresh_find_matches(&mut host, false, None);
    assert_eq!(host.ui.find.rows, [row("message:u", 0, 10), row("reply:u", 10, 400)]);
}
