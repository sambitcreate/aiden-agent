//! rust-only: the live command output cases of `renderer/components/activity-feed.test.tsx` as of main
//! #1157 (the others are in `activity_feed.rs`), plus what Rust has to check itself: panels close with their row, and only a panel's own row draws again.
//!
//! port-of: renderer/components/activity-feed.test.tsx

use aiden_feature_transcript::activity_feed::{self, FeedModel, FeedSlots};
use aiden_feature_transcript::command_output_panel::{panel_key, scroll_key, text_key, toggle_key};
use aiden_feature_transcript::fakes::FakeHost;
use aiden_protocol::GenerationTimeline;
use aiden_rune_test::Harness;
use aiden_shared::command_output::{
    CommandOutputFrame, CommandOutputFrameKind, CommandOutputSnapshot, CommandOutputStatus, MAX_COMMAND_TAIL_BYTES,
};
use aiden_transcript_core::work_details::WorkDetailsMode;
use rune::{Cx, El, col};
use serde_json::{Value, json};

use crate::support::{change, clean, host, mount as mount_chat, press, timeline_of, tool};

/// Two feeds of one timeline, as a reply and its work trace show it.
struct Feeds {
    host: FakeHost,
    timeline: GenerationTimeline,
}

aiden_feature_transcript::delegate_transcript_host!(Feeds, host);

const FEEDS: [&str; 2] = ["feed-a", "feed-b"];

fn view(s: &Feeds, _: &mut Cx<Feeds>) -> El {
    use aiden_feature_transcript::TranscriptHost as _;
    let slots = FeedSlots { command_outputs: Some(&s.host.ui.command_outputs), ..FeedSlots::default() };
    let mut out = col().w(700.0);
    for key in FEEDS {
        let model = FeedModel::new(Some(&s.timeline), WorkDetailsMode::Detailed, true, None).expect("feed");
        out = out.child(activity_feed::view_with_slots::<Feeds>(key, &model, false, &s.host.markdown_theme(), &slots));
    }
    out
}

fn command(status: &str, extra: Value) -> GenerationTimeline {
    timeline_of(status, vec![tool(0, "run_command", status, extra)], json!({}))
}

fn mount(host: FakeHost, timeline: GenerationTimeline) -> Harness<Feeds> {
    Harness::mount(Feeds { host, timeline }, view, (800.0, 2000.0), false)
}

fn snapshot(status: CommandOutputStatus, text: &str) -> CommandOutputSnapshot {
    let finished = status != CommandOutputStatus::Live;
    CommandOutputSnapshot { status, text: text.to_owned(), truncated: false, finished }
}

fn answering(status: CommandOutputStatus, text: &str) -> FakeHost {
    let mut host = FakeHost::default();
    host.command_outputs.insert(("generation-1".into(), "call-1".into()), snapshot(status, text));
    host
}

fn frame(kind: CommandOutputFrameKind, text: &str) -> CommandOutputFrame {
    let finished = !matches!(kind, CommandOutputFrameKind::Append | CommandOutputFrameKind::Replace);
    CommandOutputFrame {
        stream_id: "generation-1".into(),
        tool_call_id: "call-1".into(),
        kind,
        text: text.to_owned(),
        truncated: false,
        finished,
    }
}

/// The text as it is drawn: without the line break that ends it (main's `<pre>`,
/// `renderer/components/activity-feed.tsx:190-197`, gives that one no line).
fn shown(h: &Harness<Feeds>, feed: &str) -> Option<String> {
    h.by_key(&text_key(feed, "tool-1")).and_then(|n| n.info.text.clone()).map(|t| clean(&t))
}

fn says(h: &Harness<Feeds>, words: &str) -> bool {
    h.elements().iter().any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| clean(t) == words))
}

/// ts: run_command rows stay collapsed by default with a non-details output toggle for valid call-N ids only
#[test]
fn only_a_command_with_a_public_id_offers_its_output() {
    let toggles = |timeline: GenerationTimeline| {
        mount(FakeHost::default(), timeline).all_by_role("button").iter().fold((0, 0), |(show, hide), n| {
            match n.name() {
                Some("Show command output") => (show + 1, hide),
                Some("Hide command output") => (show, hide + 1),
                _ => (show, hide),
            }
        })
    };
    assert_eq!(toggles(command("running", json!({ "detail": "npm test" }))), (2, 0), "one in each feed, closed");
    assert_eq!(toggles(command("running", json!({ "toolCallId": "tool-cmd-1" }))), (0, 0));
    let read = timeline_of("running", vec![tool(0, "read_file", "running", json!({}))], json!({}));
    assert_eq!(toggles(read), (0, 0));
}

/// ts: expanding a run_command row subscribes with a unique subscriptionId, caps appended output at 64 KiB, and unsubscribes on collapse
#[test]
fn a_panel_follows_its_command_until_it_closes() {
    let mut h = mount(answering(CommandOutputStatus::Live, "initial\n"), command("running", json!({})));
    h.click(&toggle_key("feed-a", "tool-1"));
    assert_eq!(shown(&h, "feed-a").as_deref(), Some("initial"));
    assert_eq!(h.state().host.command_output_subscribes, [("generation-1".to_owned(), "call-1".to_owned())]);

    let chunk = "a".repeat(20 * 1024);
    h.update(|s, _| {
        for i in 0..4 {
            assert!(
                s.host
                    .ui
                    .apply_command_output_frame(1, &frame(CommandOutputFrameKind::Append, &format!("{chunk}-{i}\n")))
            );
        }
    });
    let text = shown(&h, "feed-a").unwrap();
    assert!(text.len() <= MAX_COMMAND_TAIL_BYTES && text.ends_with("-3"));
    assert!(says(&h, "Showing latest output (truncated)"));

    h.update(|s, _| {
        s.host.ui.apply_command_output_frame(1, &frame(CommandOutputFrameKind::Evicted, ""));
    });
    assert!(says(&h, "Live output buffer was evicted."));

    assert!(h.state().host.command_output_unsubscribes.borrow().is_empty());
    h.click(&toggle_key("feed-a", "tool-1"));
    assert_eq!(*h.state().host.command_output_unsubscribes.borrow(), [1]);
    assert_eq!(shown(&h, "feed-a"), None);
}

/// ts: two expanded panels for the same command receive distinct subscriptionIds and demux frames without clobbering
#[test]
fn two_panels_of_one_command_keep_their_own_frames() {
    let mut h = mount(answering(CommandOutputStatus::Live, "hello\n"), command("running", json!({})));
    for feed in FEEDS {
        h.click(&toggle_key(feed, "tool-1"));
    }
    h.update(|s, _| {
        s.host.ui.apply_command_output_frame(1, &frame(CommandOutputFrameKind::Append, "only-a\n"));
        s.host.ui.apply_command_output_frame(2, &frame(CommandOutputFrameKind::Append, "only-b\n"));
    });
    assert_eq!(shown(&h, "feed-a").as_deref(), Some("hello\nonly-a"));
    assert_eq!(shown(&h, "feed-b").as_deref(), Some("hello\nonly-b"));
}

/// ts: command output panel distinguishes unavailable, finished-empty, and live-empty states
#[test]
fn an_empty_panel_says_why() {
    for (status, words) in [
        (CommandOutputStatus::Unavailable, "Output is no longer available."),
        (CommandOutputStatus::Finished, "Command finished with no output."),
        (CommandOutputStatus::Live, "No output yet."),
        (CommandOutputStatus::Evicted, "Command output is no longer buffered."),
    ] {
        let mut h = mount(answering(status, ""), command("completed", json!({})));
        h.click(&toggle_key("feed-a", "tool-1"));
        assert_eq!(shown(&h, "feed-a").as_deref(), Some(words));
        assert_eq!(says(&h, "Live output buffer was evicted."), status == CommandOutputStatus::Evicted);
    }
}

// rust-only: frames wait in the app's queue, so one can arrive after its panel closed.
#[test]
fn a_late_frame_of_a_closed_panel_changes_nothing() {
    let mut h = mount(answering(CommandOutputStatus::Live, "now\n"), command("running", json!({})));
    let toggle = toggle_key("feed-a", "tool-1");
    h.click(&toggle);
    h.click(&toggle);
    h.click(&toggle);
    h.update(|s, _| {
        assert!(!s.host.ui.apply_command_output_frame(1, &frame(CommandOutputFrameKind::Append, "late\n")));
        assert!(s.host.ui.apply_command_output_frame(2, &frame(CommandOutputFrameKind::Append, "next\n")));
    });
    assert_eq!(shown(&h, "feed-a").as_deref(), Some("now\nnext"));
}

/// A settled chat with one command in its reply.
fn settled_chat() -> FakeHost {
    let timeline = command("completed", json!({ "detail": "npm test" }));
    let mut host = host(json!([
        { "id": "user-1", "role": "user", "content": "Test it", "createdAt": 1 },
        { "id": "assistant-1", "role": "assistant", "content": "Done.", "createdAt": 2, "timeline": timeline },
    ]));
    host.snapshot.work_details = WorkDetailsMode::Detailed;
    host.snapshot.retain_latest_work_details = true;
    host.command_outputs
        .insert(("generation-1".into(), "call-1".into()), snapshot(CommandOutputStatus::Live, "first\n"));
    host
}

// rust-only: main's `<pre>` keeps its place among its siblings when a notice comes in above it.
#[test]
fn a_notice_does_not_move_a_reader_of_the_output() {
    let lines = |from: usize| (from..from + 200).map(|i| format!("line {i}\n")).collect::<String>();
    for (kind, truncated, notice) in [
        (CommandOutputFrameKind::Append, true, "Showing latest output (truncated)"),
        (CommandOutputFrameKind::Evicted, false, "Live output buffer was evicted."),
    ] {
        let mut h = mount(answering(CommandOutputStatus::Live, &lines(0)), command("running", json!({})));
        h.click(&toggle_key("feed-a", "tool-1"));
        h.settle();
        // How far the text is scrolled in its box, wherever the box is.
        let offset = |h: &Harness<Feeds>| {
            let top = |key: String| h.by_key(&key).expect("the open panel").info.rect[1];
            top(scroll_key("feed-a", "tool-1")) - top(text_key("feed-a", "tool-1"))
        };
        assert_eq!(offset(&h), 0.0);
        assert!(h.wheel(&scroll_key("feed-a", "tool-1"), -600.0));
        h.settle();
        let scrolled = offset(&h);
        assert!(scrolled > 300.0, "{scrolled}");
        h.update(|s, _| {
            let text = if truncated { "more\n" } else { "" };
            s.host.ui.apply_command_output_frame(1, &CommandOutputFrame { truncated, ..frame(kind, text) });
        });
        h.settle();
        assert!(says(&h, notice));
        assert_eq!(offset(&h), scrolled, "{notice}");
    }
}

// rust-only: a browser gives the line break that ends a `<pre>`'s text no line of its own.
#[test]
fn the_last_line_break_draws_no_empty_line() {
    let height = |text: &str| {
        let mut h = mount(answering(CommandOutputStatus::Finished, text), command("completed", json!({})));
        h.click(&toggle_key("feed-a", "tool-1"));
        h.by_key(&text_key("feed-a", "tool-1")).expect("the open panel").info.rect[3]
    };
    let line = height("a");
    assert!(line > 0.0);
    assert_eq!(height("a\n"), line);
    assert_eq!(height("a\r\n"), line);
    assert_eq!(height("\n"), line);
    assert_eq!(height("a\nb\n"), 2.0 * line);
    assert_eq!(height("a\n\n"), 2.0 * line, "only one is left out");
}

// rust-only: no redraw of the whole chat for a command's output (`stamp_cache.rs`).
#[test]
fn a_frame_draws_only_its_own_row_again() {
    let mut host = settled_chat();
    let reply = |id: &str| {
        json!({ "id": id, "role": "assistant", "content": "Done.", "createdAt": 4,
                "timeline": command("completed", json!({ "detail": "npm test" })) })
    };
    host.snapshot.messages.extend(crate::support::messages(json!([
        { "id": "user-2", "role": "user", "content": "Again", "createdAt": 3 },
        reply("assistant-2"),
    ])));
    // Each settled row asks for its fork summary once when it is built, and nothing else does.
    host.fork_summary_fp = Some(1);
    let mut h = mount_chat(host);
    press(&mut h, "Show command output");
    change(&mut h, |_| {});
    let builds = |h: &crate::support::H| h.state().fork_summary_calls.get();
    let settled = builds(&h);
    change(&mut h, |_| {});
    assert_eq!(builds(&h), settled, "a frame without news builds no row");
    for step in 1..=3 {
        change(&mut h, |s| {
            assert!(s.ui.apply_command_output_frame(1, &frame(CommandOutputFrameKind::Append, "next\n")));
        });
        assert_eq!(builds(&h), settled + step, "one row for each frame");
    }
    assert!(crate::support::all_text(&h).contains("first\nnext\nnext\nnext"), "{}", crate::support::all_text(&h));
}

// rust-only: a settled row reuses its elements until its stamp changes (`stamp_cache.rs`).
#[test]
fn a_frame_shows_in_a_settled_row() {
    let mut h = mount_chat(settled_chat());
    press(&mut h, "Show command output");
    change(&mut h, |s| {
        assert!(s.ui.apply_command_output_frame(1, &frame(CommandOutputFrameKind::Append, "second\n")));
    });
    assert!(crate::support::all_text(&h).contains("first\nsecond\n"), "{}", crate::support::all_text(&h));
}

// rust-only: React ends a subscription when its component leaves the page; here the state does.
#[test]
fn a_panel_closes_when_its_reply_or_its_chat_goes() {
    for leave in [(|s: &mut FakeHost| s.snapshot.messages.truncate(1)) as fn(&mut FakeHost), |s| {
        s.snapshot.chat_id = "chat-2".to_owned()
    }] {
        let mut h = mount_chat(settled_chat());
        press(&mut h, "Show command output");
        change(&mut h, |_| {});
        let open: Vec<String> = h.state().ui.command_outputs.keys().cloned().collect();
        assert_eq!(open.len(), 1);
        assert!(open[0].ends_with(&panel_key("", "tool-1")));
        change(&mut h, leave);
        assert!(h.state().ui.command_outputs.is_empty());
        assert_eq!(*h.state().command_output_unsubscribes.borrow(), [1]);
    }
}
