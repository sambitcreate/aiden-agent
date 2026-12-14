//! port-of: renderer/components/message-list-settle.test.tsx
//!
//! React's "the same DOM element" is Rune's "the same element path": a row that kept its key
//! and position was never remounted.

use aiden_feature_transcript::fakes::FakeHost;
use aiden_protocol::GenerationTimeline;
use aiden_transcript_core::activity::{ActivityMark, AgentActivity, AgentActivityPhase};
use aiden_transcript_core::effects::{ForkPosition, TranscriptEffect};
use aiden_transcript_core::reveal::{
    STREAMING_REVEAL_FADE_MS, STREAMING_REVEAL_MAX_WAIT_MS, STREAMING_REVEAL_RELEASE_MS,
};
use aiden_transcript_core::work_details::WorkDetailsMode;
use rune::ElementInfo;
use serde_json::{Value, json};

use crate::support::{H, all_text, change, clean, messages, mount, timeline, wait};

fn prompt() -> Value {
    json!({ "id": "user-1", "role": "user", "content": "Show me", "createdAt": 1 })
}

fn reply(id: &str, content: &str, created: u32) -> Value {
    json!({ "id": id, "role": "assistant", "content": content, "createdAt": created })
}

/// One `transcript({...})` frame.
#[derive(Default)]
struct Frame {
    messages: Value,
    streaming: Option<String>,
    complete: bool,
    handoff: Option<String>,
    timeline: Option<GenerationTimeline>,
    reasoning: Option<String>,
    activity: Option<AgentActivity>,
    live_subagents: Vec<aiden_subagents::wire::SubagentRunSnapshot>,
    subagents_enabled: bool,
}

fn apply(host: &mut FakeHost, f: Frame) {
    let s = &mut host.snapshot;
    s.messages = messages(f.messages);
    s.streaming_text = f.streaming;
    s.stream_complete = f.complete;
    s.persisted_handoff_message_id = f.handoff;
    s.timeline = f.timeline;
    s.streaming_reasoning = f.reasoning;
    s.agent_activity = f.activity;
    s.live_subagents = f.live_subagents;
    s.subagents_enabled = f.subagents_enabled;
}

fn render(f: Frame, reduced: bool) -> H {
    let mut host = FakeHost::new("chat-settle", Vec::new());
    host.reduced = reduced;
    host.snapshot.can_fork = true;
    apply(&mut host, f);
    mount(host)
}

fn rerender(h: &mut H, f: Frame) {
    change(h, |s| apply(s, f));
}

fn live(text: &str) -> Option<String> {
    Some(text.to_owned())
}

/// The live element showing `needle`.
fn shown(h: &H, needle: &str) -> ElementInfo {
    find(h, needle).unwrap_or_else(|| panic!("no element shows {needle:?}:\n{}", all_text(h)))
}

fn find(h: &H, needle: &str) -> Option<ElementInfo> {
    h.elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting)
        .find(|e| e.text.as_deref().is_some_and(|t| clean(t).contains(needle)))
}

/// Live elements showing `needle`.
fn copies(h: &H, needle: &str) -> usize {
    h.elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && e.text.as_deref().is_some_and(|t| clean(t).contains(needle)))
        .count()
}

/// The reply's copy action (the last Copy message button), inert or not.
fn reply_copy(h: &H) -> ElementInfo {
    h.elements()
        .into_iter()
        .rev()
        .find(|e| e.role == "button" && e.label.as_deref() == Some("Copy message") && !e.exiting)
        .expect("a copy button")
}

/// An AccessKit node by element key.
fn a11y_node(h: &H, key: &str) -> Option<Value> {
    fn walk(n: &Value, key: &str) -> Option<Value> {
        if n["key"] == key {
            return Some(n.clone());
        }
        n["children"].as_array().into_iter().flatten().find_map(|c| walk(c, key))
    }
    walk(&h.a11y(), key)
}

fn expanded(h: &H, key: &str) -> bool {
    a11y_node(h, key).is_some_and(|n| {
        n["expanded"] == true || n["states"].as_array().is_some_and(|s| s.iter().any(|x| x == "expanded"))
    })
}

/// Activity feed headers (unlabelled `…-header` elements).
fn feed_header(h: &H) -> Option<ElementInfo> {
    h.elements().into_iter().find(|e| {
        !e.inert
            && e.role == "button"
            && e.key.as_deref().is_some_and(|k| k.ends_with("-header") && !k.ends_with("-reasoning-header"))
    })
}

fn tool_step(offset: usize, status: &str, target: Option<&str>) -> Value {
    let mut step = json!({ "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": "read_file",
        "label": "Read file", "status": status, "startedAt": 1, "updatedAt": 1, "contentOffset": offset });
    if let Some(t) = target {
        step["target"] = json!(t);
        step["finishedAt"] = json!(2);
    }
    step
}

fn running(steps: Vec<Value>) -> Option<GenerationTimeline> {
    Some(timeline(
        json!({ "version": 3, "generationId": "generation-1", "status": "running", "startedAt": 1, "steps": steps }),
    ))
}

/// ts: a finished reply settles in place: one copy during the handoff, the same elements after
#[test]
fn a_finished_reply_settles_in_place() {
    // The live HTML artifact card in the TS case lands with HTML artifacts (v0.4).
    let intro = "Here is the snippet you asked for.";
    let saved_text = format!("{intro}\n\n```ts\nconst answer = 42;\n```\n");
    let mut h = render(
        Frame {
            messages: json!([prompt()]),
            streaming: live(&format!("{intro}\n\n```ts\nconst answer = 42;\n")),
            ..Frame::default()
        },
        true,
    );
    let paragraph = shown(&h, intro).path;
    let code = shown(&h, "const answer = 42;").path;
    // The action row is already laid out, just hidden, so settling never shifts the reply.
    let copy = reply_copy(&h);
    assert!(copy.inert, "hidden from assistive tech while streaming");

    // chat:done: the saved message joins the transcript while the reveal finishes.
    let saved = reply("assistant-1", &saved_text, 2);
    rerender(
        &mut h,
        Frame {
            messages: json!([prompt(), saved]),
            streaming: live(&saved_text),
            complete: true,
            handoff: live("assistant-1"),
            ..Frame::default()
        },
    );
    assert_eq!(copies(&h, intro), 1, "exactly one copy of the reply during the handoff");

    // The handoff ends and the live state clears: the saved row is the same row.
    rerender(&mut h, Frame { messages: json!([prompt(), saved]), ..Frame::default() });
    assert_eq!(copies(&h, intro), 1);
    assert_eq!(shown(&h, intro).path, paragraph, "the paragraph is the same element");
    assert_eq!(
        shown(&h, "const answer = 42;").path,
        code,
        "the code block highlights in place instead of being replaced"
    );
    let settled = reply_copy(&h);
    assert_eq!(settled.path, copy.path, "the reserved actions appear in place");
    assert!(!settled.inert);
    assert!(h.by_role("button", "Fork from here").is_some(), "and the settled reply gains its fork action");
}

/// ts: a streamed reply settles into exactly what the same reply renders from history
#[test]
fn a_streamed_reply_settles_into_exactly_what_history_renders() {
    let text = [
        "Read the [design notes][notes] first.[^review]",
        "",
        "- The first point",
        "",
        "  It has a second paragraph.",
        "",
        "- The second point",
        "",
        "[notes]: https://example.com/notes",
        "[^review]: Written during the review.",
        "",
    ]
    .join("\n");
    let saved = reply("assistant-1", &text, 2);
    let history = render(Frame { messages: json!([prompt(), saved]), ..Frame::default() }, true);
    let expected = all_text(&history);
    assert!(expected.contains("Written during the review."), "{expected}");

    let mut h = render(Frame { messages: json!([prompt()]), streaming: live(&text[..40]), ..Frame::default() }, true);
    for end in [80, 120, text.len()] {
        rerender(&mut h, Frame { messages: json!([prompt()]), streaming: live(&text[..end]), ..Frame::default() });
    }
    rerender(
        &mut h,
        Frame {
            messages: json!([prompt(), saved]),
            streaming: live(&text),
            complete: true,
            handoff: live("assistant-1"),
            ..Frame::default()
        },
    );
    wait(&mut h, STREAMING_REVEAL_FADE_MS + 50.0);
    assert_eq!(all_text(&h), expected, "the finished reveal");
    rerender(&mut h, Frame { messages: json!([prompt(), saved]), ..Frame::default() });
    assert_eq!(all_text(&h), expected, "the settled reply");
}

/// ts: a reply settling behind a queued prompt keeps its place and its elements
#[test]
fn a_reply_settling_behind_a_queued_prompt_keeps_its_place() {
    let text = "The first answer.";
    let saved = reply("assistant-1", text, 2);
    let queued = json!({ "id": "user-2", "role": "user", "content": "And then?", "createdAt": 3 });
    let mut h = render(
        Frame { messages: json!([prompt()]), streaming: live(&format!("{text}\n\n")), ..Frame::default() },
        true,
    );
    let paragraph = shown(&h, text).path;

    // The queued prompt is saved after the reply while the reply still hands over.
    rerender(
        &mut h,
        Frame {
            messages: json!([prompt(), saved, queued]),
            streaming: live(text),
            complete: true,
            handoff: live("assistant-1"),
            ..Frame::default()
        },
    );
    assert_eq!(shown(&h, text).path, paragraph, "the reply is not remounted");
    assert!(shown(&h, text).rect[1] < shown(&h, "And then?").rect[1], "and it stays above the queued prompt");

    rerender(&mut h, Frame { messages: json!([prompt(), saved, queued]), ..Frame::default() });
    assert_eq!(shown(&h, text).path, paragraph, "the saved reply is the same element");
}

/// ts: a new answer to a prompt that already has one starts with its own sections closed
#[test]
fn a_new_answer_starts_with_its_own_sections_closed() {
    let answered = json!({ "id": "assistant-1", "role": "assistant", "content": "The first answer.", "reasoning": "Earlier thinking.", "createdAt": 2 });
    let mut h = render(Frame { messages: json!([prompt(), answered]), ..Frame::default() }, true);
    let header =
        h.elements().into_iter().find(|e| e.role == "button" && e.label.as_deref() == Some("Thought")).or_else(|| {
            h.elements()
                .into_iter()
                .find(|e| e.role == "button" && e.key.as_deref().is_some_and(|k| k.ends_with("-reasoning-header")))
        });
    let header = header.expect("the saved reasoning has a disclosure").key.unwrap();
    let saved_states = a11y_node(&h, &header).and_then(|n| n["states"].as_array().cloned()).unwrap_or_default();
    assert!(saved_states.iter().any(|s| s == "collapsed"), "a disclosure, closed at first: {saved_states:?}");
    h.click(&header);
    assert!(expanded(&h, &header), "the reader opened it");

    // The saved answer is replaced by a fresh one streaming in its place.
    rerender(
        &mut h,
        Frame {
            messages: json!([prompt()]),
            streaming: live(""),
            reasoning: live("Fresh thinking."),
            ..Frame::default()
        },
    );
    let live_header = h
        .elements()
        .into_iter()
        .find(|e| e.role == "button" && e.key.as_deref().is_some_and(|k| k.ends_with("-reasoning-header")))
        .expect("the live reasoning")
        .key
        .unwrap();
    assert!(!expanded(&h, &live_header), "the new reasoning starts closed");
    // `aria-expanded="false"`: the header still reports a collapsed disclosure, not no state.
    let live_states = a11y_node(&h, &live_header).and_then(|n| n["states"].as_array().cloned()).unwrap_or_default();
    assert!(live_states.iter().any(|s| s == "collapsed"), "the live header is a collapsed disclosure: {live_states:?}");
    assert!(!all_text(&h).contains("Earlier thinking."));
}

/// ts: text closed by a tool step joins whole at the next release
#[test]
fn text_closed_by_a_tool_step_joins_whole_at_the_next_release() {
    let text = "Checked the config.\n\nNow reading the file that defines";
    let mut h = render(
        Frame { messages: json!([prompt()]), streaming: live(text), timeline: running(vec![]), ..Frame::default() },
        false,
    );
    assert!(all_text(&h).contains("Checked the config."));
    assert!(!all_text(&h).contains("Now reading"), "an unfinished sentence waits");

    // A tool call starts: this text can no longer grow, so its end is a boundary that joins at
    // the next release instead of all at once.
    rerender(
        &mut h,
        Frame {
            messages: json!([prompt()]),
            streaming: live(text),
            timeline: running(vec![tool_step(text.len(), "running", None)]),
            ..Frame::default()
        },
    );
    assert!(!all_text(&h).contains("Now reading"), "the release interval still holds");
    wait(&mut h, STREAMING_REVEAL_RELEASE_MS + 20.0);
    assert!(all_text(&h).contains("Now reading the file that defines"));
}

/// ts: tool-closed text keeps its release slot when follow-up prose starts
#[test]
fn tool_closed_text_keeps_its_release_slot_when_follow_up_prose_starts() {
    let first = "Checked the config.\n\nNow reading the file that defines";
    let closed = || running(vec![tool_step(first.len(), "running", None)]);
    let mut h = render(
        Frame { messages: json!([prompt()]), streaming: live(first), timeline: running(vec![]), ..Frame::default() },
        false,
    );
    rerender(
        &mut h,
        Frame { messages: json!([prompt()]), streaming: live(first), timeline: closed(), ..Frame::default() },
    );
    assert!(!all_text(&h).contains("Now reading"), "the release interval holds");

    // The next prose row starts before the closed row's slot comes round.
    let both = format!("{first}\n\nThe follow-up");
    rerender(
        &mut h,
        Frame { messages: json!([prompt()]), streaming: live(&both), timeline: closed(), ..Frame::default() },
    );
    assert!(!all_text(&h).contains("Now reading"), "newer prose does not flush the closed tail");
    wait(&mut h, STREAMING_REVEAL_RELEASE_MS + 20.0);
    assert!(all_text(&h).contains("Now reading the file that defines"), "the tail joins at its slot");

    // The end of the turn shows every row in full.
    rerender(
        &mut h,
        Frame {
            messages: json!([prompt()]),
            streaming: live(&both),
            timeline: closed(),
            complete: true,
            ..Frame::default()
        },
    );
    assert!(all_text(&h).contains("The follow-up"));
}

/// ts: a streaming reply keeps one hidden action row after its last row, so new paragraphs never move it
#[test]
fn a_streaming_reply_keeps_one_hidden_action_row_after_its_last_row() {
    let first = "Checked the config.\n\n";
    let t = running(vec![tool_step(first.len(), "running", None)]);
    let mut h = render(
        Frame { messages: json!([prompt()]), streaming: live(first), timeline: t.clone(), ..Frame::default() },
        true,
    );
    let copy = reply_copy(&h);
    assert!(copy.inert, "laid out but hidden while streaming");
    let tool =
        feed_header(&h).or_else(|| find(&h, "Read file")).or_else(|| find(&h, "Reading")).expect("the tool step shows");
    assert!(tool.rect[1] < copy.rect[1], "the row sits after the tool step, not under the paragraph above it");

    let both = format!("{first}The follow-up paragraph.\n\n");
    rerender(&mut h, Frame { messages: json!([prompt()]), streaming: live(&both), timeline: t, ..Frame::default() });
    let follow_up = shown(&h, "The follow-up paragraph.");
    let moved = reply_copy(&h);
    assert_eq!(moved.path, copy.path, "the same row stays put as a new paragraph starts");
    assert!(follow_up.rect[1] < moved.rect[1]);
    assert!(moved.key.as_deref().is_some_and(|k| k.contains("-actions")), "it belongs to the turn, not a paragraph");
}

/// ts: max-wait timeout releases pending heading and prose tails while turn still runs
#[test]
fn max_wait_timeout_releases_a_pending_heading_while_the_turn_runs() {
    let mut h = render(
        Frame {
            messages: json!([prompt()]),
            streaming: live("Intro paragraph.\n\n## Next section"),
            ..Frame::default()
        },
        false,
    );
    assert!(all_text(&h).contains("Intro paragraph."));
    assert!(!all_text(&h).contains("Next section"), "unfinished heading waits");
    wait(&mut h, STREAMING_REVEAL_MAX_WAIT_MS + 50.0);
    assert!(all_text(&h).contains("Next section"), "heading visible after timeout");
    assert!(all_text(&h).contains("Intro paragraph."), "intro still present");
    assert!(reply_copy(&h).inert, "still streaming (turn not complete)");
}

/// ts: max-wait timeout shows unfinished prose sentence while turn still runs
#[test]
fn max_wait_timeout_shows_an_unfinished_sentence_while_the_turn_runs() {
    let prose = "Here is the intro.\n\nShort unfinished sentence";
    let mut h = render(Frame { messages: json!([prompt()]), streaming: live(prose), ..Frame::default() }, false);
    assert!(all_text(&h).contains("Here is the intro."));
    assert!(!all_text(&h).contains("Short unfinished"), "incomplete prose waits");
    wait(&mut h, STREAMING_REVEAL_MAX_WAIT_MS + 50.0);
    assert!(all_text(&h).contains("Short unfinished sentence"), "prose visible after timeout");
    // More of the same sentence arriving never hides what the deadline showed.
    rerender(
        &mut h,
        Frame { messages: json!([prompt()]), streaming: live(&format!("{prose} keeps going")), ..Frame::default() },
    );
    assert!(all_text(&h).contains("Short unfinished sentence"), "flushed prose stays visible");
    assert!(reply_copy(&h).inert, "turn still running");
}

/// ts: a streaming reply joins a paragraph at a time and stops fading once settled
#[test]
fn a_streaming_reply_joins_a_paragraph_at_a_time_and_stops_fading_once_settled() {
    let first = "The first paragraph is ready.";
    let second = "The second paragraph follows.";
    let mut h = render(
        Frame {
            messages: json!([prompt()]),
            streaming: live(&format!("{first}\n\n{}", &second[..10])),
            ..Frame::default()
        },
        false,
    );
    assert!(all_text(&h).contains(first), "the first block shows at once");
    let text = format!("{first}\n\n{second}\n\n");
    rerender(&mut h, Frame { messages: json!([prompt()]), streaming: live(&text), ..Frame::default() });
    assert!(!all_text(&h).contains(second), "the next block waits its turn");
    wait(&mut h, STREAMING_REVEAL_RELEASE_MS + 20.0);
    assert!(all_text(&h).contains(second), "then joins whole");
    let reveal = shown(&h, first).path;

    let saved = reply("assistant-1", &text, 2);
    rerender(
        &mut h,
        Frame {
            messages: json!([prompt(), saved]),
            streaming: live(&text),
            complete: true,
            handoff: live("assistant-1"),
            ..Frame::default()
        },
    );
    wait(&mut h, STREAMING_REVEAL_FADE_MS + 50.0);
    rerender(&mut h, Frame { messages: json!([prompt(), saved]), ..Frame::default() });
    assert_eq!(shown(&h, first).path, reveal, "the settled reply keeps its tree");
    h.settle();
    assert!(shown(&h, second).opacity > 0.99, "and no longer fades anything in");
}

/// ts: with reduced motion streamed text shows whole at each release, unfinished blocks included
#[test]
fn with_reduced_motion_streamed_text_shows_whole_at_each_release() {
    let mut h = render(Frame { messages: json!([prompt()]), streaming: live("One.\n\n"), ..Frame::default() }, true);
    assert!(all_text(&h).contains("One."), "the first text shows at once");
    rerender(
        &mut h,
        Frame { messages: json!([prompt()]), streaming: live("One.\n\nTwo.\n\n- three\n- four"), ..Frame::default() },
    );
    wait(&mut h, STREAMING_REVEAL_RELEASE_MS + 20.0);
    for text in ["One.", "Two.", "three", "four"] {
        assert!(all_text(&h).contains(text), "{text}");
    }
}

/// ts: a reply that settles gives way to the next run's reply
#[test]
fn a_reply_that_settles_gives_way_to_the_next_runs_reply() {
    let first = reply("assistant-1", "The first answer.", 2);
    let next = json!({ "id": "user-2", "role": "user", "content": "And then?", "createdAt": 3 });
    let second = reply("assistant-2", "The second answer.", 4);
    let mut h = render(
        Frame { messages: json!([prompt()]), streaming: live("The first answer.\n\n"), ..Frame::default() },
        true,
    );
    rerender(
        &mut h,
        Frame {
            messages: json!([prompt(), first]),
            streaming: live("The first answer."),
            complete: true,
            handoff: live("assistant-1"),
            ..Frame::default()
        },
    );
    let settled = shown(&h, "The first answer.").path;
    // The queued prompt starts its run as the first one settles, with no idle frame between.
    rerender(
        &mut h,
        Frame {
            messages: json!([prompt(), first, next]),
            streaming: live("The second answer.\n\n"),
            ..Frame::default()
        },
    );
    let streamed = shown(&h, "The second answer.").path;
    rerender(
        &mut h,
        Frame {
            messages: json!([prompt(), first, next, second]),
            streaming: live("The second answer."),
            complete: true,
            handoff: live("assistant-2"),
            ..Frame::default()
        },
    );
    rerender(&mut h, Frame { messages: json!([prompt(), first, next, second]), ..Frame::default() });
    assert_eq!(
        ["The first answer.", "And then?", "The second answer."].map(|t| copies(&h, t)),
        [1, 1, 1],
        "each message shows once"
    );
    let keys = aiden_feature_transcript::list::row_keys(&h.state().snapshot, &h.state().ui);
    let unique: std::collections::BTreeSet<&String> = keys.iter().collect();
    assert_eq!(unique.len(), keys.len(), "every row keeps its own key: {keys:?}");
    assert_eq!(shown(&h, "The first answer.").path, settled, "the first reply stays put");
    assert_eq!(shown(&h, "The second answer.").path, streamed, "the second settles in place");
    assert!(shown(&h, "And then?").rect[1] < shown(&h, "The second answer.").rect[1], "below the prompt it answers");
}

/// ts: a saved reply that differs from the live one never shares the live row's key
#[test]
fn a_saved_reply_that_differs_from_the_live_one_never_shares_its_key() {
    let streamed = "The streamed answer, cut short.";
    // The saved copy is not what streamed (a failure note, a trimmed partial), so it cannot take
    // the live row's place: both rows show until the live one ends.
    let saved = reply("assistant-1", "The saved answer.", 2);
    let mut h = render(
        Frame { messages: json!([prompt()]), streaming: live(&format!("{streamed}\n\n")), ..Frame::default() },
        true,
    );
    rerender(
        &mut h,
        Frame { messages: json!([prompt(), saved]), streaming: live(streamed), complete: true, ..Frame::default() },
    );
    assert_eq!(
        [copies(&h, streamed), copies(&h, "The saved answer.")],
        [1, 1],
        "the live reply and the saved reply each show once"
    );
    let keys = aiden_feature_transcript::list::row_keys(&h.state().snapshot, &h.state().ui);
    let unique: std::collections::BTreeSet<&String> = keys.iter().collect();
    assert_eq!(unique.len(), keys.len(), "every row keeps its own key: {keys:?}");
    rerender(&mut h, Frame { messages: json!([prompt(), saved]), ..Frame::default() });
    assert_eq!(copies(&h, streamed), 0, "the live reply leaves");
    assert_eq!(copies(&h, "The saved answer."), 1, "the saved reply stays");
}

/// ts: a prompt a hook refused shows it was not sent, with the hook's reason; other prompts show no mark
#[test]
fn a_prompt_a_hook_refused_shows_it_was_not_sent() {
    let blocked = json!({ "id": "user-blocked", "role": "user", "content": "Deploy to prod", "createdAt": 3,
        "hookBlocked": { "reason": "guard: deploys need a ticket" } });
    let h = render(Frame { messages: json!([prompt(), blocked]), ..Frame::default() }, false);
    assert!(all_text(&h).contains("Deploy to prod"), "the person still sees what they typed");
    let marks: Vec<String> = h
        .elements()
        .into_iter()
        .filter_map(|e| e.text)
        .filter(|t| t.contains("Not sent: blocked by a hook."))
        .collect();
    assert_eq!(marks.len(), 1, "only the refused prompt is marked");
    assert!(marks[0].contains("deploys need a ticket"));
}

fn details_mode(h: &mut H) {
    change(h, |s| {
        s.snapshot.work_details = WorkDetailsMode::Detailed;
        s.snapshot.retain_latest_work_details = true;
    });
}

/// ts: latest work details retain on completion, fold on an admitted prompt, and preserve answer identity
#[test]
fn latest_work_details_retain_on_completion_and_fold_on_an_admitted_prompt() {
    let completed = json!({ "version": 3, "generationId": "details-run", "status": "completed", "startedAt": 1, "finishedAt": 2,
        "steps": [tool_step(0, "completed", Some("preferences.json"))] });
    let saved = json!({ "id": "details-answer", "role": "assistant", "content": "Preferences checked.",
        "reasoning": "Inspecting the saved preference.", "createdAt": 2, "timeline": completed });
    let mut h = render(Frame { messages: json!([prompt(), saved]), ..Frame::default() }, true);
    details_mode(&mut h);
    let answer = shown(&h, "Preferences checked.").path;
    // Thinking is the steady one-line row in every mode; only the reader opens it.
    let reasoning = h
        .elements()
        .into_iter()
        .find(|e| {
            e.role == "button"
                && e.label.as_deref().is_some_and(|l| l.starts_with("Thought") || l.starts_with("Thinking"))
        })
        .expect("a reasoning row");
    assert!(!expanded(&h, reasoning.key.as_deref().unwrap()));
    let feed = feed_header(&h).expect("an activity feed").key.unwrap();
    assert!(expanded(&h, &feed));
    rerender(
        &mut h,
        Frame {
            messages: json!([prompt(), saved, { "id": "next-user", "role": "user", "content": "Continue", "createdAt": 3 }]),
            ..Frame::default()
        },
    );
    assert!(!expanded(&h, &feed));
    assert_eq!(shown(&h, "Preferences checked.").path, answer);
}

/// ts: a next prompt admitted during handoff folds the old automatic preview once
#[test]
fn a_next_prompt_admitted_during_handoff_folds_the_old_preview_once() {
    let finished = timeline(
        json!({ "version": 3, "generationId": "handoff-run", "status": "completed", "startedAt": 1, "finishedAt": 2,
        "steps": [tool_step(0, "completed", Some("first.txt"))] }),
    );
    let saved = json!({ "id": "handoff-details", "role": "assistant", "content": "First answer.", "createdAt": 2, "timeline": finished });
    let next = json!({ "id": "handoff-next", "role": "user", "content": "Next request", "createdAt": 3 });
    let mut h = render(
        Frame {
            messages: json!([prompt()]),
            streaming: live("First answer."),
            timeline: Some(finished.clone()),
            ..Frame::default()
        },
        true,
    );
    details_mode(&mut h);
    let feed = feed_header(&h).expect("an activity feed").key.unwrap();
    assert!(expanded(&h, &feed), "Detailed keeps the live exchange's steps open");
    rerender(
        &mut h,
        Frame {
            messages: json!([prompt(), saved, next]),
            streaming: live("First answer."),
            timeline: Some(finished),
            complete: true,
            handoff: live("handoff-details"),
            ..Frame::default()
        },
    );
    assert!(!feed_header(&h).and_then(|e| e.key).is_some_and(|k| expanded(&h, &k)));
    rerender(&mut h, Frame { messages: json!([prompt(), saved, next]), ..Frame::default() });
    assert!(!feed_header(&h).and_then(|e| e.key).is_some_and(|k| expanded(&h, &k)));
}

/// ts: settled fork actions follow the chat's busy reason as a turn starts and ends
#[test]
fn settled_fork_actions_follow_the_chats_busy_reason() {
    let mut h = render(
        Frame { messages: json!([prompt(), reply("assistant-1", "First answer.", 2)]), ..Frame::default() },
        true,
    );
    let disabled = |h: &H, name: &str| crate::support::has_state(h, "button", name, "disabled");
    assert!(!disabled(&h, "Fork from here"));
    assert!(!disabled(&h, "Edit in fork"));
    let answer = shown(&h, "First answer.").path;

    // A turn starts: the same settled rows now refuse to fork and say why.
    change(&mut h, |s| s.snapshot.fork_busy_reason = Some("Finish the current response".into()));
    assert_eq!(shown(&h, "First answer.").path, answer, "the settled reply keeps its elements");
    for name in ["Fork from here", "Edit in fork"] {
        assert!(disabled(&h, name));
        // TS `aria-disabled`, not `disabled`: the control stays a tab stop.
        assert!(h.by_role("button", name).is_some_and(|n| n.info.focusable), "{name} stays focusable while busy");
        crate::support::press(&mut h, name);
    }
    assert!(h.state().effects.is_empty());
    assert_eq!(h.a11y().to_string().matches("Finish the current response").count(), 2);

    // The turn ends: forking works again from the same rows.
    change(&mut h, |s| s.snapshot.fork_busy_reason = None);
    assert!(!disabled(&h, "Fork from here"));
    crate::support::press(&mut h, "Fork from here");
    crate::support::press(&mut h, "Edit in fork");
    let forks: Vec<(String, ForkPosition)> = h
        .state()
        .effects
        .iter()
        .filter_map(|e| match e {
            TranscriptEffect::Fork { message_id, position, .. } => Some((message_id.clone(), *position)),
            _ => None,
        })
        .collect();
    assert_eq!(forks, [("assistant-1".to_owned(), ForkPosition::At), ("user-1".to_owned(), ForkPosition::Before)]);
}

/// ts: a running reply keeps one status slot as steps hand off, and gives it up when the turn ends
#[test]
fn a_running_reply_keeps_one_status_slot_as_steps_hand_off() {
    let activity =
        |phase, label: &str, mark| Some(AgentActivity { phase, label: label.to_owned(), mark, can_retry_now: None });
    let frame = |a: Option<AgentActivity>| Frame {
        messages: json!([prompt()]),
        streaming: live("Looking into it."),
        activity: a,
        ..Frame::default()
    };
    let mut h = render(frame(activity(AgentActivityPhase::Thinking, "Thinking", ActivityMark::TriStep)), true);
    let slot = h.by_key("agent-activity-slot").expect("a slot").info.path;
    let status = |h: &H| -> Vec<String> {
        let slot = h.by_key("agent-activity-slot").unwrap().info.rect;
        h.all_by_role("status")
            .iter()
            .filter(|n| n.info.rect[1] >= slot[1] - 0.5 && n.info.rect[1] <= slot[1] + slot[3])
            .map(|n| {
                let prefix = format!("{}/", n.info.path);
                h.elements()
                    .into_iter()
                    .find(|e| e.path.starts_with(&prefix) && e.text.is_some())
                    .and_then(|e| e.text)
                    .unwrap_or_default()
            })
            .collect()
    };
    assert_eq!(status(&h), ["Thinking"]);

    // A tool or reasoning row takes over the phase: the line leaves, its place stays.
    rerender(&mut h, frame(None));
    assert_eq!(h.by_key("agent-activity-slot").unwrap().info.path, slot);
    assert!(status(&h).is_empty());

    rerender(&mut h, frame(activity(AgentActivityPhase::Responding, "Responding…", ActivityMark::Compose)));
    assert_eq!(h.by_key("agent-activity-slot").unwrap().info.path, slot);
    assert_eq!(status(&h), ["Responding…"]);

    rerender(&mut h, Frame { messages: json!([prompt()]), ..Frame::default() });
    assert!(h.by_key("agent-activity-slot").is_none());
}

fn rich_previews(h: &H) -> usize {
    h.elements()
        .into_iter()
        .filter(|e| {
            !e.inert
                && !e.exiting
                && e.key.as_deref().is_some_and(|k| k.contains("-rich-link-"))
                && e.help.as_deref().is_some_and(|m| m.starts_with("rich-link:github:"))
        })
        .count()
}

/// ts: a reply settling into its saved message shows its rich preview once
#[test]
fn a_reply_settling_into_its_saved_message_shows_its_rich_preview_once() {
    let link = "[PR](https://github.com/openai/codex/pull/247)";
    let saved = reply("assistant-1", link, 2);
    let mut h = render(
        Frame { messages: json!([prompt()]), streaming: live(&format!("{link}\n\n")), ..Frame::default() },
        true,
    );
    assert_eq!(rich_previews(&h), 1, "the live reply previews its link");
    rerender(
        &mut h,
        Frame {
            messages: json!([prompt(), saved]),
            streaming: live(link),
            complete: true,
            handoff: live("assistant-1"),
            ..Frame::default()
        },
    );
    assert_eq!(rich_previews(&h), 1);
    rerender(&mut h, Frame { messages: json!([prompt(), saved]), ..Frame::default() });
    assert_eq!(rich_previews(&h), 1);
}

/// ts: an earlier reply with the same text keeps its own preview while a new one streams
#[test]
fn an_earlier_reply_with_the_same_text_keeps_its_own_preview_while_a_new_one_streams() {
    let repeated = "[PR](https://github.com/openai/codex/pull/247)";
    let msgs = json!([
        prompt(),
        { "id": "assistant-old", "role": "assistant", "content": repeated, "createdAt": 2 },
        { "id": "user-2", "role": "user", "content": "Again?", "createdAt": 3 },
    ]);
    for handoff in [None, Some("missing-current-response".to_owned())] {
        let h = render(
            Frame {
                messages: msgs.clone(),
                streaming: live(repeated),
                complete: true,
                handoff: handoff.clone(),
                ..Frame::default()
            },
            true,
        );
        assert_eq!(rich_previews(&h), 2, "{handoff:?}");
    }
}

/// ts: a reply steered mid-run stays the same reply through guidance, handoff and settlement
#[test]
fn a_reply_steered_mid_run_stays_the_same_reply_through_guidance_handoff_and_settlement() {
    let text = "The reply with reasoning.";
    let reasoning = "Let me think about this.";
    let mut h = render(
        Frame {
            messages: json!([prompt()]),
            streaming: live(&format!("{text}\n\n")),
            reasoning: live(reasoning),
            ..Frame::default()
        },
        true,
    );
    let paragraph = shown(&h, text).path;
    let reasoning_header = |h: &H| {
        h.elements()
            .into_iter()
            .find(|e| {
                !e.inert
                    && e.role == "button"
                    && e.key.as_deref().is_some_and(|k| k.contains("-reasoning") && k.ends_with("-header"))
            })
            .expect("reasoning header")
    };
    let header_key = reasoning_header(&h).key.expect("header key");
    h.click(&header_key);
    let expanded_after_click = h.tree().to_string().contains("\"expanded\"");

    let steered = json!([
        prompt(),
        { "id": "user-steer-1", "role": "user", "content": "Use examples", "createdAt": 2 },
    ]);
    let saved =
        json!({ "id": "assistant-1", "role": "assistant", "content": text, "reasoning": reasoning, "createdAt": 3 });
    let frames = [
        Frame {
            messages: steered.clone(),
            streaming: live(&format!("{text}\n\n")),
            reasoning: live(reasoning),
            ..Frame::default()
        },
        Frame {
            messages: json!([prompt(), { "id": "user-steer-1", "role": "user", "content": "Use examples", "createdAt": 2 }, saved]),
            streaming: live(text),
            reasoning: live(reasoning),
            complete: true,
            handoff: live("assistant-1"),
            ..Frame::default()
        },
        Frame {
            messages: json!([prompt(), { "id": "user-steer-1", "role": "user", "content": "Use examples", "createdAt": 2 }, saved]),
            ..Frame::default()
        },
    ];
    for frame in frames {
        rerender(&mut h, frame);
        assert_eq!(shown(&h, text).path, paragraph, "the reply is not remounted");
        assert_eq!(
            h.tree().to_string().contains("\"expanded\""),
            expanded_after_click,
            "the reader's choice on its reasoning holds"
        );
    }
}

/// ts: a generated image shows exactly once through handoff and settlement
#[test]
fn a_generated_image_shows_exactly_once_through_handoff_and_settlement() {
    let attachment_json = json!({
        "id": "attachment-image-1",
        "name": "generated.png",
        "kind": "image",
        "mimeType": "image/png",
        "size": 1024,
        "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="
    });
    let attachment: aiden_protocol::Attachment = serde_json::from_value(attachment_json.clone()).unwrap();
    let prose = "Here is the generated image.";
    let saved = json!({
        "id": "assistant-1",
        "role": "assistant",
        "content": prose,
        "createdAt": 2,
        "attachments": [attachment_json]
    });

    let mut fake = FakeHost::new("chat-settle", messages(json!([prompt()])));
    fake.reduced = true;
    fake.snapshot.can_fork = true;
    fake.snapshot.streaming_text = live(&format!("{prose}\n\n"));
    fake.snapshot.streaming_artifacts = vec![attachment.clone()];
    fake.images.insert("attachment-image-1".to_owned(), Some(aiden_feature_transcript::fakes::solid_image(4, 4)));
    let mut h = mount(fake);

    let previews = |h: &H| -> Vec<String> {
        h.elements()
            .into_iter()
            .filter(|e| {
                !e.inert
                    && !e.exiting
                    && e.key.as_deref().is_some_and(|k| k.ends_with("-attachment-attachment-image-1-preview"))
            })
            .filter_map(|e| e.key)
            .collect()
    };
    let live_previews = previews(&h);
    assert_eq!(live_previews.len(), 1, "the live reply shows its image");
    let key = live_previews[0].clone();

    change(&mut h, |s| {
        s.snapshot.messages = messages(json!([prompt(), saved]));
        s.snapshot.streaming_text = live(prose);
        s.snapshot.stream_complete = true;
        s.snapshot.persisted_handoff_message_id = live("assistant-1");
        s.snapshot.streaming_artifacts = vec![attachment.clone()];
    });
    assert_eq!(previews(&h), std::slice::from_ref(&key), "one image, the same one, while the reply hands over");

    change(&mut h, |s| {
        s.snapshot.messages = messages(json!([prompt(), saved]));
        s.snapshot.streaming_text = None;
        s.snapshot.stream_complete = false;
        s.snapshot.persisted_handoff_message_id = None;
        s.snapshot.streaming_artifacts.clear();
    });
    assert_eq!(previews(&h), [key], "and once the saved reply settles");
}

/// ts: links a reparsed reply replaces keep their previews, as the saved reply shows them
#[test]
fn links_a_reparsed_reply_replaces_keep_their_previews_as_the_saved_reply_shows_them() {
    let tight = (0..50)
        .map(|i| format!("- [Link {}](https://github.com/org/repo/pull/{})", i + 1, 1000 + i))
        .collect::<Vec<_>>()
        .join("\n");
    let loose = format!("{tight}\n\n  More details.\n");
    let saved = reply("assistant-1", &loose, 2);

    let history = render(Frame { messages: json!([prompt(), saved]), ..Frame::default() }, true);
    let from_history = rich_previews(&history);
    assert_eq!(from_history, 50, "the saved reply previews all its links");

    let mut h =
        render(Frame { messages: json!([prompt()]), streaming: live(&format!("{tight}\n")), ..Frame::default() }, true);
    assert_eq!(rich_previews(&h), 50, "the tight list previews its links while streaming");

    rerender(&mut h, Frame { messages: json!([prompt()]), streaming: live(&loose), ..Frame::default() });
    wait(&mut h, STREAMING_REVEAL_RELEASE_MS + 20.0);
    assert_eq!(rich_previews(&h), 50, "the replaced links keep their previews");

    rerender(
        &mut h,
        Frame {
            messages: json!([prompt(), saved]),
            streaming: live(&loose),
            complete: true,
            handoff: live("assistant-1"),
            ..Frame::default()
        },
    );
    assert_eq!(rich_previews(&h), 50);

    rerender(&mut h, Frame { messages: json!([prompt(), saved]), ..Frame::default() });
    assert_eq!(rich_previews(&h), from_history, "the settled reply shows what history shows");
}

fn live_subagent_run(run_id: &str, generation_id: &str) -> aiden_subagents::wire::SubagentRunSnapshot {
    serde_json::from_value(json!({
        "version": 1,
        "runId": run_id,
        "groupId": "group-1",
        "generationId": generation_id,
        "childId": format!("child-{run_id}"),
        "chatId": "chat-settle",
        "workspaceId": "workspace-1",
        "revision": 1,
        "role": "scout",
        "label": "Code scout",
        "taskPreview": "Review the renderer integration",
        "state": "running",
        "activity": "Reading component boundaries",
        "startedAt": 1,
        "updatedAt": 2,
        "modelId": "test-model",
        "turns": 1,
        "tools": 1,
        "tokens": 10,
        "warnings": [],
    }))
    .unwrap()
}

fn chip_run_ids(h: &H) -> Vec<String> {
    let mut ids: Vec<String> = h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting)
        .filter_map(|e| e.key.and_then(|k| k.strip_prefix("subagent-chip:").map(str::to_owned)))
        .collect();
    ids.sort();
    ids
}

/// ts: subagent chips show on live and saved replies only while subagents are enabled
#[test]
fn subagent_chips_show_on_live_and_saved_replies_only_while_subagents_are_enabled() {
    let earlier = json!({
        "id": "assistant-0",
        "role": "assistant",
        "content": "Earlier answer.",
        "createdAt": 0,
        "subagents": {
            "version": 1,
            "generationId": "generation-0",
            "runIds": ["saved-run"],
            "total": 1,
            "completed": 1,
            "failed": 0,
            "timedOut": 0,
            "interrupted": 0,
        },
    });
    let frame = |enabled: bool| Frame {
        messages: json!([earlier, prompt()]),
        streaming: live("Working on it.\n\n"),
        live_subagents: vec![live_subagent_run("live-run", "generation-1")],
        subagents_enabled: enabled,
        ..Frame::default()
    };

    let mut h = render(frame(true), true);
    assert_eq!(chip_run_ids(&h), vec!["live-run".to_owned(), "saved-run".to_owned()]);

    rerender(&mut h, frame(false));
    assert!(chip_run_ids(&h).is_empty(), "a disabled capability hides every chip");
}

/// ts: keyboard focus on a subagent group's header follows the group when it moves under its tool row
#[test]
fn keyboard_focus_on_a_subagent_groups_header_follows_the_group_when_it_moves_under_its_tool_row() {
    let text = "Splitting the work.\n\n";
    let frame = |steps: Vec<Value>| Frame {
        messages: json!([prompt()]),
        streaming: live(text),
        timeline: Some(timeline(json!({
            "version": 3,
            "generationId": "generation-focus",
            "status": "running",
            "startedAt": 1,
            "steps": steps,
        }))),
        live_subagents: vec![live_subagent_run("focus-run", "generation-focus")],
        subagents_enabled: true,
        ..Frame::default()
    };
    let mut h = render(frame(vec![]), true);
    let find_header = |h: &H| {
        h.elements()
            .into_iter()
            .find(|e| {
                !e.inert
                    && !e.exiting
                    && e.role == "button"
                    && e.label.as_deref().is_some_and(|l| l.starts_with("Kicked off 1 scout."))
            })
            .expect("subagent group header")
    };
    let before = find_header(&h);
    let header_key = before.key.clone().expect("header key");
    h.update(|_, tx| tx.focus(header_key.clone(), true));
    assert_eq!(h.focused().as_deref(), Some(header_key.as_str()), "header focused before move");

    // The subagent tool call's row arrives, and the group moves beneath it.
    let mut launch = tool_step(text.len(), "running", None);
    launch["toolName"] = json!("subagent");
    launch["label"] = json!("Subagent");
    rerender(&mut h, frame(vec![launch]));
    h.settle();

    let after = find_header(&h);
    assert_ne!(after.path, before.path, "the group remounted in its new place");
    assert_eq!(h.focused().as_deref(), after.key.as_deref(), "focus moved with it instead of dropping to the page");
}

/// ts: the call that started subagents has no row of its own while their card stands for it
#[test]
fn the_call_that_started_subagents_has_no_row_of_its_own_while_their_card_stands_for_it() {
    let text = "Splitting the work.\n\n";
    let frame = |enabled: bool, steps: Vec<Value>| Frame {
        messages: json!([prompt()]),
        streaming: live(text),
        timeline: Some(timeline(json!({
            "version": 3,
            "generationId": "generation-launch",
            "status": "running",
            "startedAt": 1,
            "steps": steps,
        }))),
        live_subagents: vec![live_subagent_run("launch-run", "generation-launch")],
        subagents_enabled: enabled,
        ..Frame::default()
    };
    let mut launch = tool_step(text.len(), "running", None);
    launch["toolName"] = json!("subagent");
    launch["label"] = json!("Subagent");

    let mut h = render(frame(true, vec![launch.clone()]), true);
    assert!(
        h.elements().iter().any(|e| {
            !e.inert && e.role == "button" && e.label.as_deref().is_some_and(|l| l.starts_with("Kicked off 1 scout."))
        }),
        "the card shows"
    );
    assert!(find(&h, "Subagent").is_none(), "no bare launch row above the card");

    // Other work in the same stretch keeps its activity row; only the launch call leaves it.
    let mut read = tool_step(text.len(), "running", None);
    read["id"] = json!("step-read");
    read["toolName"] = json!("read_file");
    read["label"] = json!("Read notes.md");
    rerender(&mut h, frame(true, vec![read, launch.clone()]));
    assert!(feed_header(&h).is_some(), "the read keeps its row");
    assert!(find(&h, "Subagent").is_none(), "launch row stays hidden");

    // With subagents off there is no card, so the call shows as an ordinary row.
    rerender(&mut h, frame(false, vec![launch]));
    assert!(chip_run_ids(&h).is_empty());
    assert!(
        h.elements()
            .iter()
            .any(|e| !e.inert && !e.exiting && e.text.as_deref().map(clean).as_deref() == Some("Subagent")),
        "the launch row is back:\n{}",
        all_text(&h)
    );
}
