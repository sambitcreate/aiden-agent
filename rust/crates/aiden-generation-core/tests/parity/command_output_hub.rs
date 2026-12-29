//! rust-only: the cases of `main/services/command-output-hub.test.ts` as of main #1157.

use std::sync::{Arc, Mutex};

use aiden_generation_core::command_output_hub::{
    COMMAND_OUTPUT_APPEND_INTERVAL_MS, COMMAND_OUTPUT_OVERFLOW_BACKOFF_MS, CommandOutputHub, CommandOutputHubOptions,
    CommandOutputHubStats, CommandOutputStream, CommandOutputSubscriber, MAX_FINISHED_COMMANDS, MAX_LIVE_COMMANDS,
    MAX_PENDING_APPEND_BYTES,
};
use aiden_shared::command_output::{
    CommandOutputFrame, CommandOutputFrameKind, CommandOutputStatus, MAX_COMMAND_TAIL_BYTES,
    apply_command_output_frame, apply_command_output_snapshot, initial_command_output_view_state,
};

use CommandOutputFrameKind::{Append, Evicted, Finished, Replace, Unavailable};
use CommandOutputStream::{Stderr, Stdout};

/// The frames one panel received.
#[derive(Clone, Default)]
struct Panel(Arc<Mutex<Vec<CommandOutputFrame>>>);

impl Panel {
    fn subscriber(&self, id: &str) -> CommandOutputSubscriber {
        let frames = Arc::clone(&self.0);
        CommandOutputSubscriber { id: id.to_owned(), send: Arc::new(move |frame| frames.lock().unwrap().push(frame)) }
    }

    fn frames(&self) -> Vec<CommandOutputFrame> {
        self.0.lock().unwrap().clone()
    }

    /// Kind, text, truncated and finished of every frame.
    fn seen(&self) -> Vec<(CommandOutputFrameKind, String, bool, bool)> {
        self.frames().into_iter().map(|frame| (frame.kind, frame.text, frame.truncated, frame.finished)).collect()
    }
}

fn stats(live: usize, finished: usize, subscribers: usize) -> CommandOutputHubStats {
    CommandOutputHubStats { live, finished, subscribers }
}

// rust-only: main's "unsubscribed running commands buffer bounded tails and emit zero frames"
#[test]
fn a_command_that_nobody_watches_is_kept_and_sends_nothing() {
    let hub = CommandOutputHub::default();
    hub.begin("stream-1", "call-1");
    assert_eq!(hub.append("stream-1", "call-1", Stdout, "line 1\n", 0), None, "nothing to wake up for");
    assert_eq!(hub.append("stream-1", "call-1", Stdout, "line 2\n", 0), None);
    assert_eq!(hub.stats(), stats(1, 0, 0));
    assert_eq!(hub.flush_due(1_000), None);
    assert_eq!(hub.stats(), stats(1, 0, 0));
}

// rust-only: main's "subscribing delivers immediate bounded replace frame then coalesces appends on interval"
#[test]
fn a_panel_opens_with_the_tail_and_then_gets_joined_pieces() {
    let hub = CommandOutputHub::default();
    let panel = Panel::default();
    hub.begin("stream-1", "call-1");
    hub.append("stream-1", "call-1", Stdout, "initial line\n", 0);
    // Rust returns main's first `replace` frame as the snapshot, and only there.
    let snapshot = hub.subscribe("stream-1", "call-1", panel.subscriber("sub-1"), false);
    assert_eq!(snapshot.status, CommandOutputStatus::Live);
    assert_eq!(snapshot.text, "initial line\n");
    assert!(!snapshot.finished && !snapshot.truncated);

    // Two writes within one interval become one frame, and arm one timer.
    assert_eq!(hub.append("stream-1", "call-1", Stdout, "chunk A\n", 1_000), Some(COMMAND_OUTPUT_APPEND_INTERVAL_MS));
    assert_eq!(hub.append("stream-1", "call-1", Stdout, "chunk B\n", 1_050), None);
    assert_eq!(hub.flush_due(1_060), Some(40), "not due yet");
    assert!(panel.seen().is_empty());
    assert_eq!(hub.flush_due(1_100), None);
    let expected = CommandOutputFrame {
        stream_id: "stream-1".into(),
        tool_call_id: "call-1".into(),
        kind: Append,
        text: "chunk A\nchunk B\n".into(),
        truncated: false,
        finished: false,
    };
    assert_eq!(panel.frames(), vec![expected]);

    // The end sends what still waits, without a timer.
    hub.append("stream-1", "call-1", Stdout, "final line\n", 1_110);
    hub.finish("stream-1", "call-1");
    assert_eq!(panel.seen()[1..], [(Append, "final line\n".to_owned(), false, true)]);
    assert_eq!(hub.stats(), stats(0, 1, 0));
    hub.flush_due(9_000);
    assert_eq!(panel.seen().len(), 2);
}

// rust-only: main's "command output redacts env secrets, tokens, URL credentials, and multiline PEM blocks BEFORE truncation and emission"
#[test]
fn secrets_are_masked_before_the_tail_is_cut_or_sent() {
    let hub = CommandOutputHub::new(CommandOutputHubOptions { max_tail_bytes: 128, ..Default::default() });
    let panel = Panel::default();
    hub.begin("s", "call-1");
    hub.subscribe("s", "call-1", panel.subscriber("sub-1"), false);
    let long = "z".repeat(140);
    for (now, chunk) in [
        "OPENAI_API_KEY=sk-proj-TOPSECRET12345678\n",
        "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n",
        "secretBodyLineInsidePem\n-----END OPENSSH PRIVATE KEY-----\n",
        &format!("{long}\nDB_PASSWORD=hunter2-never-leak\nhttps://alice:pa55@host.local?token=tok999\n"),
    ]
    .into_iter()
    .enumerate()
    {
        hub.append("s", "call-1", Stdout, chunk, now as u64);
        hub.flush_due(now as u64 * 1_000 + 500);
    }
    let snapshot = hub.subscribe("s", "call-1", Panel::default().subscriber("sub-2"), false);
    let sent: String = panel.frames().iter().map(|frame| frame.text.as_str()).collect();
    for leaked in [
        "sk-proj-TOPSECRET12345678",
        "b3BlbnNzaC1rZXktdjE",
        "secretBodyLineInsidePem",
        "hunter2-never-leak",
        "alice:pa55",
        "tok999",
    ] {
        assert!(!sent.contains(leaked), "frame leaked {leaked}");
        assert!(!snapshot.text.contains(leaked), "snapshot leaked {leaked}");
    }
    assert!(snapshot.text.contains("DB_PASSWORD=[REDACTED]"));
    assert!(snapshot.text.contains("https://***@host.local?token=***"));
    assert!(snapshot.truncated);
    assert!(snapshot.text.len() <= 128);
}

// rust-only: main's "split-chunk bare token triggers retroactive redaction rewrite without leaking or faking truncation"
#[test]
fn a_token_that_arrives_in_two_pieces_is_replaced() {
    let hub = CommandOutputHub::default();
    let panel = Panel::default();
    hub.begin("s", "call-1");
    hub.subscribe("s", "call-1", panel.subscriber("sub-1"), false);
    // Two letters may be the start of any word, so they are shown until more comes.
    hub.append("s", "call-1", Stdout, "found gh", 0);
    hub.flush_due(100);
    hub.append("s", "call-1", Stdout, "p_1234567890abcdef123456\n", 200);
    hub.flush_due(300);
    assert_eq!(panel.seen().last(), Some(&(Replace, "found [REDACTED]\n".to_owned(), false, false)));
    // The start of a token is hidden before its end has come.
    hub.append("s", "call-1", Stdout, "found ghp_12345678", 400);
    hub.flush_due(500);
    hub.append("s", "call-1", Stdout, "90abcdef123456\n", 600);
    hub.flush_due(700);
    assert!(panel.seen().iter().all(|(_, text, ..)| !text.contains("1234")), "{:?}", panel.seen());
    let snapshot = hub.subscribe("s", "call-1", panel.subscriber("sub-2"), false);
    assert_eq!(snapshot.text, "found [REDACTED]\nfound [REDACTED]\n");
}

// rust-only: main's "flooding above 16 KiB triggers replace frame with truncated: true and applies 500 ms backoff"
#[test]
fn a_flood_is_sent_as_the_whole_tail_and_slows_the_next_frame() {
    assert_eq!(MAX_COMMAND_TAIL_BYTES, 64 * 1024);
    assert_eq!(COMMAND_OUTPUT_APPEND_INTERVAL_MS, 100);
    assert_eq!(MAX_PENDING_APPEND_BYTES, 16 * 1024);
    assert_eq!(COMMAND_OUTPUT_OVERFLOW_BACKOFF_MS, 500);
    let hub = CommandOutputHub::new(CommandOutputHubOptions { max_tail_bytes: 32 * 1024, ..Default::default() });
    let panel = Panel::default();
    hub.begin("s", "call-1");
    hub.subscribe("s", "call-1", panel.subscriber("sub-1"), false);
    let flood = "x".repeat(20 * 1024);
    hub.append("s", "call-1", Stdout, &flood, 0);
    hub.flush_due(100);
    // Main says `truncated: true` here (command-output-hub.ts, flushSubscriber), so its panel shows
    // "Showing latest output (truncated)" above output that is complete.
    assert_eq!(panel.seen(), [(Replace, flood, false, false)]);

    assert_eq!(hub.append("s", "call-1", Stdout, "after-flood\n", 110), Some(COMMAND_OUTPUT_OVERFLOW_BACKOFF_MS));
    assert_eq!(hub.flush_due(400), Some(210));
    assert_eq!(panel.seen().len(), 1, "must still be in overflow backoff window");
    hub.flush_due(610);
    assert_eq!(panel.seen()[1..], [(Append, "after-flood\n".to_owned(), false, false)]);
    assert_eq!(hub.append("s", "call-1", Stdout, "calm\n", 700), Some(COMMAND_OUTPUT_APPEND_INTERVAL_MS));

    // More than the tail holds: now something is gone, and the label is true.
    hub.append("s", "call-1", Stdout, &"y".repeat(33 * 1024), 710);
    hub.finish("s", "call-1");
    let (kind, text, truncated, finished) = panel.seen().pop().unwrap();
    assert_eq!((kind, text.len(), truncated, finished), (Replace, 32 * 1024, true, true));
}

// rust-only: main's "multiple subscribers in the same document do not collide and clean up independently or by owner"
#[test]
fn two_panels_of_one_window_are_independent() {
    let hub = CommandOutputHub::default();
    let (a, b) = (Panel::default(), Panel::default());
    hub.begin("s", "call-1");
    hub.append("s", "call-1", Stdout, "boot\n", 0);
    hub.subscribe("s", "call-1", a.subscriber("sub-a"), false);
    hub.subscribe("s", "call-1", b.subscriber("sub-b"), false);
    assert_eq!(hub.stats().subscribers, 2);
    hub.append("s", "call-1", Stdout, "step 1\n", 0);
    hub.flush_due(100);
    assert_eq!((a.seen().len(), b.seen().len()), (1, 1));

    hub.unsubscribe("s", "call-1", "sub-a");
    assert_eq!(hub.stats().subscribers, 1);
    hub.append("s", "call-1", Stdout, "step 2\n", 200);
    hub.flush_due(300);
    assert_eq!(a.seen().len(), 1);
    assert_eq!(b.seen()[1..], [(Append, "step 2\n".to_owned(), false, false)]);

    hub.unsubscribe("s", "call-1", "sub-b");
    assert_eq!(hub.stats().subscribers, 0);
}

// rust-only: main's "LRU eviction notifies live subscribers explicitly and reports evicted vs unavailable without leaking"
#[test]
fn the_oldest_commands_give_way_and_say_so() {
    assert_eq!((MAX_LIVE_COMMANDS, MAX_FINISHED_COMMANDS), (64, 16));
    let hub = CommandOutputHub::default();
    let panel = Panel::default();
    let look = |stream: &str, id: &str, may_begin: bool| {
        hub.subscribe(stream, id, Panel::default().subscriber("look"), may_begin)
    };
    hub.begin("s", "call-1");
    hub.append("s", "call-1", Stdout, "output-1\n", 0);
    hub.subscribe("s", "call-1", panel.subscriber("sub-1"), false);
    for i in 2..=80 {
        hub.begin("s", &format!("call-{i}"));
        hub.append("s", &format!("call-{i}"), Stdout, &format!("output-{i}\n"), 0);
    }
    assert_eq!(hub.stats(), stats(64, 0, 0));
    assert_eq!(panel.seen(), [(Evicted, String::new(), false, true)]);

    let evicted = look("s", "call-1", true);
    assert_eq!((evicted.status, evicted.finished), (CommandOutputStatus::Evicted, true));
    let unknown = look("old", "call-999", false);
    assert_eq!((unknown.status, unknown.finished), (CommandOutputStatus::Unavailable, true));
    assert_eq!(hub.stats().subscribers, 0);

    let newest = look("s", "call-80", false);
    assert_eq!((newest.status, newest.text.as_str()), (CommandOutputStatus::Live, "output-80\n"));
    hub.unsubscribe("s", "call-80", "look");

    for i in 17..=40 {
        hub.finish("s", &format!("call-{i}"));
    }
    assert_eq!(hub.stats().finished, 16);
    assert_eq!(look("s", "call-17", false).status, CommandOutputStatus::Evicted);
    let recent = look("s", "call-40", false);
    assert_eq!((recent.status, recent.text.as_str()), (CommandOutputStatus::Finished, "output-40\n"));
    assert!(recent.finished);
}

// rust-only: main's "waiting subscriber settles cleanly when releaseStream ends a generation without begin()"
#[test]
fn a_panel_that_waits_ends_with_the_generation() {
    let hub = CommandOutputHub::default();
    let panel = Panel::default();
    let snapshot = hub.subscribe("s", "call-1", panel.subscriber("sub-1"), true);
    assert_eq!((snapshot.status, snapshot.finished), (CommandOutputStatus::Live, false));
    assert_eq!(hub.stats().subscribers, 1);
    hub.release_stream("other");
    assert_eq!(hub.stats().subscribers, 1);
    hub.release_stream("s");
    assert_eq!(hub.stats().subscribers, 0);
    // Main sends `finished` (command-output-hub.ts, releaseStream), which reads "Command finished
    // with no output." for a command that never ran.
    assert_eq!(panel.seen(), [(Unavailable, String::new(), false, true)]);
}

// rust-only: main's "closing a subscribed window removes its subscriber and clears timers"
#[test]
fn a_closed_window_gets_nothing_more() {
    let hub = CommandOutputHub::default();
    let panel = Panel::default();
    hub.begin("s", "call-1");
    hub.subscribe("s", "call-1", panel.subscriber("sub-1"), false);
    hub.append("s", "call-1", Stdout, "pending before close\n", 0);
    // Main forgets a window by its owner. In Rust each panel ends its own subscription when it goes.
    hub.unsubscribe("s", "call-1", "sub-1");
    assert_eq!(hub.stats().subscribers, 0);
    assert_eq!(hub.flush_due(1_000), None);
    assert!(panel.seen().is_empty());
}

// rust-only: main's "rebindOwner and releaseStream clean up old window subscribers and timers"
#[test]
fn another_window_can_take_over_a_running_command() {
    // Entries have no owner in Rust: every window belongs to the same process and user.
    let hub = CommandOutputHub::default();
    let (old, new) = (Panel::default(), Panel::default());
    hub.begin("s", "call-1");
    hub.subscribe("s", "call-1", old.subscriber("sub-old"), false);
    hub.append("s", "call-1", Stdout, "before handoff\n", 0);
    hub.unsubscribe("s", "call-1", "sub-old");
    hub.flush_due(1_000);
    assert!(old.seen().is_empty());

    let snapshot = hub.subscribe("s", "call-1", new.subscriber("sub-new"), false);
    assert_eq!(snapshot.text, "before handoff\n");
    hub.release_stream("s");
    assert_eq!(hub.stats(), stats(0, 1, 0));
    assert_eq!(new.seen(), [(Finished, String::new(), false, true)]);
}

// rust-only: a real defect of main (coding-tools.ts sends `replaceTailChars` for one stream, and
// the hub applies it to the joined text of both).
#[test]
fn stderr_between_two_pieces_of_a_stdout_secret_does_not_uncover_it() {
    let hub = CommandOutputHub::default();
    let panel = Panel::default();
    hub.begin("s", "call-1");
    let snapshot = hub.subscribe("s", "call-1", panel.subscriber("sub-1"), false);
    let mut now = 0;
    for (stream, chunk) in [
        (Stdout, "found ghp_12345678"),
        (Stderr, "warning: slow\n"),
        (Stderr, "DB_PASS"),
        (Stdout, "90abcdef123456\ndone"),
        (Stderr, "WORD=q7Zp0xW3\n"),
    ] {
        hub.append("s", "call-1", stream, chunk, now);
        now += 100;
        hub.flush_due(now);
    }
    hub.finish("s", "call-1");
    let mut state =
        apply_command_output_snapshot(&initial_command_output_view_state(), &snapshot, MAX_COMMAND_TAIL_BYTES);
    for frame in panel.frames() {
        state = apply_command_output_frame(&state, &frame, MAX_COMMAND_TAIL_BYTES);
    }
    assert_eq!(state.text, "warning: slow\nfound [REDACTED]\nDB_PASSWORD=[REDACTED]\ndone");
    let late = hub.subscribe("s", "call-1", Panel::default().subscriber("late"), false);
    assert_eq!(late.text, state.text);
}

// rust-only: main opens a new entry for a late piece, whose redactor is outside the key block.
#[test]
fn an_evicted_command_does_not_come_back_inside_its_private_key() {
    let options = CommandOutputHubOptions { max_live_commands: 1, ..Default::default() };
    let hub = CommandOutputHub::new(options);
    hub.begin("s", "call-1");
    hub.append("s", "call-1", Stdout, "-----BEGIN PRIVATE KEY-----\n", 0);
    hub.begin("s", "call-2");
    assert_eq!(hub.append("s", "call-1", Stdout, "q7Zp0xW3\n", 0), None);
    let again = hub.subscribe("s", "call-1", Panel::default().subscriber("again"), true);
    assert_eq!((again.status, again.text.as_str()), (CommandOutputStatus::Evicted, ""));
    assert_eq!(hub.stats(), stats(1, 0, 0));
}

// rust-only: what a panel builds from its frames is what a panel opened later shows, at any size.
#[test]
fn frames_and_a_new_panel_show_the_same_tail() {
    let hub = CommandOutputHub::new(CommandOutputHubOptions { max_tail_bytes: 1_000, ..Default::default() });
    let panel = Panel::default();
    hub.begin("s", "call-1");
    let snapshot = hub.subscribe("s", "call-1", panel.subscriber("sub-1"), false);
    let mut state = apply_command_output_snapshot(&initial_command_output_view_state(), &snapshot, 1_000);
    let mut applied = 0;
    for step in 0..400_u64 {
        let stream = if step % 7 == 0 { Stderr } else { Stdout };
        let piece = format!("{}é{}", step, if step % 5 == 0 { "\n" } else { "🎉" });
        hub.append("s", "call-1", stream, &piece.repeat((step % 11) as usize), step * 40);
        hub.flush_due(step * 40);
        if step % 50 == 49 {
            hub.flush_due(step * 40 + 100);
            for frame in &panel.frames()[applied..] {
                state = apply_command_output_frame(&state, frame, 1_000);
            }
            applied = panel.frames().len();
            let other = hub.subscribe("s", "call-1", Panel::default().subscriber("other"), false);
            hub.unsubscribe("s", "call-1", "other");
            assert_eq!((&state.text, state.truncated), (&other.text, other.truncated), "step {step}");
            assert!(state.text.len() <= 1_000);
        }
    }
}

// rust-only: a real defect of main (llm-client.ts begins at `tool_execution_start`, before the
// approval, and finishes at the end of any call), so a denied command "finished with no output".
#[test]
fn a_command_that_never_ran_is_unavailable() {
    let hub = CommandOutputHub::default();
    let panel = Panel::default();
    hub.begin("s", "call-1");
    hub.subscribe("s", "call-1", panel.subscriber("sub-1"), true);
    hub.never_ran("s", "call-1");
    assert_eq!(panel.seen(), [(Unavailable, String::new(), false, true)]);
    // The turn goes on: a panel opened now does not wait for the command.
    let late = hub.subscribe("s", "call-1", Panel::default().subscriber("late"), true);
    assert_eq!((late.status, late.finished), (CommandOutputStatus::Unavailable, true));
    assert_eq!(hub.stats(), stats(0, 0, 0));

    // A call whose end nobody announced, because the turn stopped while its approval waited.
    hub.begin("s", "call-2");
    hub.begin("s", "call-3");
    hub.append("s", "call-3", Stdout, "printed\n", 0);
    hub.release_stream("s");
    let look = |id: &str| hub.subscribe("s", id, Panel::default().subscriber("look"), false).status;
    assert_eq!((look("call-2"), look("call-3")), (CommandOutputStatus::Unavailable, CommandOutputStatus::Finished));

    // One that ran and printed nothing did finish.
    hub.begin("s", "call-4");
    hub.finish("s", "call-4");
    assert_eq!(look("call-4"), CommandOutputStatus::Finished);
}

// rust-only: a real defect of main: a secret at the cut of a line over 64 Ki characters.
#[test]
fn a_secret_in_a_long_line_never_reaches_a_panel() {
    let secret = "\"access_token\":\"q7Zp0xW3SecretValueAbCdEfGhIjKlMnOpQrStUvWxYz0123456789\"";
    for shift in 0..secret.len() {
        let filler: String = "{\"id\":12},".chars().cycle().take(81_920 - shift).collect();
        let line = format!("{filler}{secret},{}\n", "\"next\":12,".repeat(2_000));
        let hub = CommandOutputHub::default();
        let panel = Panel::default();
        hub.begin("s", "call-1");
        let snapshot = hub.subscribe("s", "call-1", panel.subscriber("sub-1"), false);
        let mut state =
            apply_command_output_snapshot(&initial_command_output_view_state(), &snapshot, MAX_COMMAND_TAIL_BYTES);
        for (step, at) in (0..line.len()).step_by(8192).enumerate() {
            let now = step as u64 * 1_000;
            hub.append("s", "call-1", Stdout, &line[at..line.len().min(at + 8192)], now);
            hub.flush_due(now + 500);
        }
        hub.finish("s", "call-1");
        for frame in panel.frames() {
            state = apply_command_output_frame(&state, &frame, MAX_COMMAND_TAIL_BYTES);
        }
        assert!(state.text.contains("\"access_token\":[REDACTED],\"next\""), "shift {shift}");
        assert!(panel.frames().iter().all(|frame| !frame.text.contains("0123456789")), "shift {shift}");
        let late = hub.subscribe("s", "call-1", Panel::default().subscriber("late"), false);
        assert_eq!(late.text, state.text);
    }
}
