//! port-of: renderer/lib/hosts/remote-bot-session.test.ts

use std::collections::{HashMap, VecDeque};

use aiden_feature_bots_pages::chat_pause::BotSessionState;
use aiden_feature_bots_pages::remote_bot_session::{
    RemoteBotSessionEntriesPage, RemoteBotSessionEvent, RemoteBotSessionGap, RemoteBotSessionView,
    RemoteBotSessionWire, apply_remote_bot_session_event, carry_older_remote_bot_entries, host_serves_bot_handoffs,
    host_shares_bot_sessions, remote_bot_session_gap, remote_bot_session_gap_description, remote_bot_session_view,
    with_older_remote_bot_entries, with_reread_older_remote_bot_entries,
};
use aiden_feature_bots_pages::remote_bot_session_follower::{
    RemoteBotFollowerRequest, RemoteBotOlderOutcome, RemoteBotSessionFollower, RemoteBotStream, RemoteCallError,
};
use aiden_feature_bots_pages::transcript_rows::{
    BotChatActivityLevel, BotQueuedMode, BotTranscriptRow, BotTranscriptRowOptions, bot_transcript_rows,
};
use aiden_feature_bots_pages::turns::BotTranscriptEntry;
use serde_json::{Value, json};

/// A session as the host sends it, with `change`'s fields over the base.
fn session(change: Value) -> Value {
    let mut base = json!({
        "botId": "bot_1", "epoch": "e1", "seq": 4, "state": "idle", "interrupted": false, "hasOlder": false,
        "question": null, "approval": null,
        "entries": [
            { "type": "message", "id": "m1", "role": "user", "text": "Plan my week", "createdAt": "2026-10-20T09:00:00.000Z" },
            { "type": "message", "id": "m2", "role": "assistant", "text": "Here is the plan.", "createdAt": "2026-10-20T09:00:05.000Z" },
        ],
    });
    let Value::Object(change) = change else { panic!("a change is an object") };
    base.as_object_mut().unwrap().extend(change);
    base
}

fn view(session: &Value) -> RemoteBotSessionView {
    remote_bot_session_view(&RemoteBotSessionWire::from_wire(session).expect("a readable session"))
}

fn event_in(epoch: &str, seq: u64, kind: &str, payload: Value) -> RemoteBotSessionEvent {
    frame(&json!({
        "protocolVersion": 1, "botId": "bot_1", "epoch": epoch, "seq": seq, "type": kind, "payload": payload,
    }))
}

fn event(seq: u64, kind: &str, payload: Value) -> RemoteBotSessionEvent {
    event_in("e1", seq, kind, payload)
}

fn frame(raw: &Value) -> RemoteBotSessionEvent {
    RemoteBotSessionEvent::from_wire(raw).expect("a readable frame")
}

fn message(id: &str, text: &str) -> Value {
    json!({ "type": "message", "id": id, "role": "assistant", "text": text })
}

fn messages<I: AsRef<str>>(ids: impl IntoIterator<Item = I>) -> Vec<Value> {
    ids.into_iter().map(|id| message(id.as_ref(), id.as_ref())).collect()
}

fn unreachable_host() -> RemoteCallError {
    RemoteCallError::new("unavailable", "Studio isn't reachable.")
}

fn stale() -> RemoteCallError {
    RemoteCallError::new("http_error", "This Bot's chat changed. Read it again.")
        .with_status(409)
        .with_remote_code("operation_stale")
}

type ReadAnswer = Result<Value, RemoteCallError>;
/// Answers one page request; `None` holds it.
type Older = Box<dyn FnMut(&str, Option<usize>) -> Option<ReadAnswer>>;

/// A follower and the host it talks to. Requests are answered as they are made, unless held.
struct Fake {
    follower: RemoteBotSessionFollower,
    /// The answers to `read`, in order; the last one repeats.
    reads: Vec<ReadAnswer>,
    read_count: usize,
    hold_reads: bool,
    held_reads: VecDeque<u64>,
    joins: usize,
    /// How many joins fail before one works.
    failing_joins: usize,
    unsubscribed: Vec<String>,
    older: Older,
    asked: Vec<(String, Option<usize>)>,
    held_older: Option<u64>,
}

impl Fake {
    fn new(reads: Vec<ReadAnswer>) -> Self {
        Self {
            follower: RemoteBotSessionFollower::default(),
            reads,
            read_count: 0,
            hold_reads: false,
            held_reads: VecDeque::new(),
            joins: 0,
            failing_joins: 0,
            unsubscribed: Vec::new(),
            older: Box::new(|_, _| panic!("no older page was expected")),
            asked: Vec::new(),
            held_older: None,
        }
    }

    fn with_older(session: Value, older: impl FnMut(&str, Option<usize>) -> Option<ReadAnswer> + 'static) -> Self {
        Self { older: Box::new(older), ..Self::new(vec![Ok(session)]) }
    }

    /// A host that pages through `host`; ids starting with one of `hidden` are kinds this Mac can't show.
    fn paging(shown: Vec<Value>, host: &std::rc::Rc<std::cell::RefCell<Vec<String>>>, hidden: &'static str) -> Self {
        let host = host.clone();
        Self::with_older(session(json!({ "hasOlder": true, "entries": shown })), move |before, limit| {
            Some(page_of(&host.borrow(), before, limit.unwrap_or(2), hidden))
        })
    }

    fn serve(&mut self, requests: Vec<RemoteBotFollowerRequest>) {
        let mut queue = VecDeque::from(requests);
        while let Some(request) = queue.pop_front() {
            let more = match request {
                RemoteBotFollowerRequest::Subscribe => {
                    self.joins += 1;
                    let joined = if self.joins <= self.failing_joins {
                        Err("Studio isn't reachable.".to_owned())
                    } else {
                        Ok((format!("sub_{}", self.joins), RemoteBotStream::Streaming))
                    };
                    self.follower.on_subscribed(joined)
                }
                RemoteBotFollowerRequest::Unsubscribe { subscription_id } => {
                    self.unsubscribed.push(subscription_id);
                    Vec::new()
                }
                RemoteBotFollowerRequest::Read { request } => {
                    let answer = self.reads[self.read_count.min(self.reads.len() - 1)].clone();
                    self.read_count += 1;
                    if self.hold_reads {
                        self.held_reads.push_back(request);
                        Vec::new()
                    } else {
                        self.follower.on_read(request, answer.map(|session| wire(&session)))
                    }
                }
                RemoteBotFollowerRequest::Older { request, before, limit } => {
                    self.asked.push((before.clone(), limit));
                    match (self.older)(&before, limit) {
                        Some(answer) => self.follower.on_older(request, answer.map(|page| entries_page(&page))),
                        None => {
                            self.held_older = Some(request);
                            Vec::new()
                        }
                    }
                }
            };
            queue.extend(more);
        }
    }

    fn start(mut self) -> Self {
        let requests = self.follower.start();
        self.serve(requests);
        self
    }

    fn reload(&mut self) {
        let requests = self.follower.reload();
        self.serve(requests);
    }

    fn stop(&mut self) {
        let requests = self.follower.stop();
        self.serve(requests);
    }

    fn push(&mut self, event: &RemoteBotSessionEvent) {
        let requests = self.follower.on_event(event);
        self.serve(requests);
    }

    fn snapshot(&mut self, seq: u64, session: Value) {
        self.push(&event(seq, "snapshot", json!({ "session": session })));
    }

    fn resync(&mut self) {
        let requests = self.follower.on_resync();
        self.serve(requests);
    }

    fn release_read(&mut self, session: &Value) {
        let request = self.held_reads.pop_front().expect("a read is out");
        let requests = self.follower.on_read(request, Ok(wire(session)));
        self.serve(requests);
    }

    fn load_older(&mut self) -> Option<RemoteBotOlderOutcome> {
        let requests = self.follower.load_older();
        self.serve(requests);
        self.follower.take_older_outcome()
    }

    fn view(&self) -> &RemoteBotSessionView {
        self.follower.view.as_ref().expect("a session is shown")
    }

    fn ids(&self) -> Vec<String> {
        ids(self.view())
    }

    fn texts(&self) -> Vec<String> {
        let text = |entry: &BotTranscriptEntry| match entry {
            BotTranscriptEntry::Assistant { text, .. } => text.clone(),
            other => panic!("not a reply: {other:?}"),
        };
        self.view().snapshot.entries.iter().map(text).collect()
    }

    fn partial(&self) -> Option<&str> {
        self.view().snapshot.partial.as_deref()
    }
}

fn wire(session: &Value) -> RemoteBotSessionWire {
    RemoteBotSessionWire::from_wire(session).expect("a readable session")
}

fn entries_page(page: &Value) -> RemoteBotSessionEntriesPage {
    RemoteBotSessionEntriesPage::from_wire(page).expect("a readable page")
}

fn ids(view: &RemoteBotSessionView) -> Vec<String> {
    view.snapshot.entries.iter().map(|entry| entry.id().to_owned()).collect()
}

/// The page of `host` that ends before `before`, as a host that knows every entry kind sends it.
fn page_of(host: &[String], before: &str, limit: usize, hidden: &str) -> ReadAnswer {
    let end = host.iter().position(|id| id == before).ok_or_else(stale)?;
    let start = end.saturating_sub(limit);
    let sent = &host[start..end];
    let shown = messages(sent.iter().filter(|id| hidden.is_empty() || !id.starts_with(hidden)));
    Ok(json!({
        "botId": "bot_1", "epoch": "e1", "hasOlder": start > 0, "olderCursor": sent.first(), "hostCount": sent.len(),
        "entries": shown,
    }))
}

fn host(ids: &[&str]) -> std::rc::Rc<std::cell::RefCell<Vec<String>>> {
    std::rc::Rc::new(std::cell::RefCell::new(ids.iter().map(|id| (*id).to_owned()).collect()))
}

fn newer(seq: u64, entries: Vec<Value>) -> Value {
    session(json!({ "seq": seq, "hasOlder": true, "entries": entries }))
}

fn contract() -> Value {
    let text = include_str!("../../../../../protocol/aiden-remote/v1/fixtures/contract.json");
    serde_json::from_str(text).expect("the shared fixture")
}

/// The shared fixture's frames, applied in order as the follower would.
fn apply_all(view: &RemoteBotSessionView, events: &Value) -> Vec<RemoteBotSessionView> {
    let mut steps: Vec<RemoteBotSessionView> = Vec::new();
    for raw in events.as_array().unwrap() {
        let next = apply_remote_bot_session_event(steps.last().unwrap_or(view), &frame(raw));
        steps.push(next.expect("every fixture frame follows the one before it"));
    }
    steps
}

/// ts: the host's session draws as the same transcript rows a local Bot chat shows
#[test]
fn the_hosts_session_draws_as_the_same_transcript_rows_a_local_bot_chat_shows() {
    let view = view(&session(json!({
        "state": "running",
        "partial": "Checking your calendar",
        "entries": [
            { "type": "message", "id": "m1", "role": "user", "text": "Daily check-in", "label": "Morning routine" },
            { "type": "message", "id": "m2", "role": "assistant", "text": "Cut off", "interrupted": true },
            { "type": "failed_turn", "id": "m2:failed", "retryText": "Try again" },
            { "type": "connect_card", "id": "c1", "pluginId": "notion", "name": "Notion", "iconId": "notion", "reason": "To read your notes", "status": "pending" },
        ],
        "queued": [{ "submissionId": "s9", "mode": "queue", "text": "and Friday?" }],
        "activity": { "phase": "a_phase_from_a_newer_mac", "startedAt": 5 },
    })));
    let rows = bot_transcript_rows(
        &view.snapshot.entries,
        view.snapshot.partial.as_deref(),
        &BotTranscriptRowOptions {
            running: view.snapshot.state.is_running(),
            level: BotChatActivityLevel::Summary,
            queued: view.snapshot.queued.clone(),
        },
    );
    let kinds: Vec<&str> = rows.iter().map(BotTranscriptRow::kind_name).collect();
    assert!(kinds.contains(&"routine"), "a routine's input shows its label");
    assert!(kinds.contains(&"failed"), "a failed reply offers Retry");
    assert!(kinds.contains(&"connect"));
    let streaming = |row: &BotTranscriptRow| matches!(row, BotTranscriptRow::Assistant { text, .. } if text == "Checking your calendar");
    assert!(rows.iter().any(streaming), "the reply being written shows as it streams");
    let queued = |row: &BotTranscriptRow| match row {
        BotTranscriptRow::Queued { submission_id, .. } => Some(submission_id.clone()),
        _ => None,
    };
    assert_eq!(rows.iter().find_map(queued).as_deref(), Some("s9"));
    assert_eq!(view.snapshot.activity.as_ref().unwrap().phase, "working", "an unknown phase reads as working");
    assert_eq!(view.snapshot.queued[0].mode, BotQueuedMode::FollowUp);
}

/// ts: a follower reads the session, then applies live events in order
#[test]
fn a_follower_reads_the_session_then_applies_live_events_in_order() {
    let mut fake = Fake::new(vec![Ok(session(json!({})))]).start();
    assert_eq!(fake.view().snapshot.entries.len(), 2);

    fake.push(&event(5, "state", json!({ "state": "running", "interrupted": false })));
    fake.push(&event(6, "partial", json!({ "text": "Thinking about" })));
    let approval = json!({ "waitId": "w1", "toolCallId": "t1", "toolName": "bash", "summary": "ls", "canAllow": true });
    fake.push(&event(7, "approval", json!({ "approval": approval })));
    assert!(fake.view().snapshot.state.is_running());
    assert_eq!(fake.partial(), Some("Thinking about"));
    assert_eq!(fake.view().approval.as_ref().unwrap().wait_id, "w1");

    fake.push(&event(8, "entry", json!({ "entry": message("m3", "Done.") })));
    fake.push(&event(9, "partial", json!({ "text": "" })));
    assert_eq!(fake.ids().last().unwrap(), "m3");
    assert_eq!(fake.partial(), None);
    assert_eq!(fake.read_count, 1);
    fake.stop();
    assert_eq!(fake.unsubscribed, ["sub_1"]);
    let stopped = fake.follower.clone();
    fake.push(&event(10, "partial", json!({ "text": "late" })));
    assert_eq!(fake.follower.view, stopped.view, "nothing is heard after stop");
}

/// ts: an entry the host updates keeps its place in the transcript
#[test]
fn an_entry_the_host_updates_keeps_its_place_in_the_transcript() {
    let mut fake = Fake::new(vec![Ok(session(json!({})))]).start();
    let edited = json!({ "type": "message", "id": "m1", "role": "user", "text": "Plan my whole week" });
    fake.push(&event(5, "entry", json!({ "entry": edited })));
    fake.push(&event(6, "entry", json!({ "entry": message("m3", "Done.") })));
    assert_eq!(fake.ids(), ["m1", "m2", "m3"]);
    let first = &fake.view().snapshot.entries[0];
    assert!(matches!(first, BotTranscriptEntry::User { text, .. } if text == "Plan my whole week"));
}

/// ts: a gap or a new epoch makes the follower read the session again; a snapshot replaces it outright
#[test]
fn a_gap_or_a_new_epoch_makes_the_follower_read_the_session_again_a_snapshot_replaces_it_outright() {
    let after = session(json!({ "seq": 12, "entries": [] }));
    let mut fake = Fake::new(vec![Ok(session(json!({}))), Ok(after)]).start();
    fake.push(&event(7, "partial", json!({ "text": "skipped ahead" })));
    assert_eq!(fake.read_count, 2);
    assert_eq!(fake.view().snapshot.seq, 12);
    assert_eq!(fake.partial(), None, "the skipped-ahead event was not applied");

    let fresh = session(json!({ "epoch": "e2", "seq": 0, "entries": [] }));
    fake.push(&event_in("e2", 0, "snapshot", json!({ "session": fresh })));
    assert_eq!(fake.view().snapshot.epoch, "e2");
    assert_eq!(fake.read_count, 2, "a snapshot needs no read");
}

/// ts: events that arrive while the first read is in flight apply on top of it
#[test]
fn events_that_arrive_while_the_first_read_is_in_flight_apply_on_top_of_it() {
    let mut fake = Fake { hold_reads: true, ..Fake::new(vec![Ok(session(json!({})))]) }.start();
    fake.push(&event(4, "partial", json!({ "text": "already folded" })));
    fake.push(&event(5, "partial", json!({ "text": "new" })));
    fake.release_read(&session(json!({})));
    assert_eq!(fake.partial(), Some("new"));
    assert_eq!(fake.view().snapshot.seq, 5);
}

/// ts: RemoteBotSessionFollower flushes a pending frame-delayed partial before resync or gap recovery reads
/// rust-only: a gap among the events held back during a read makes the follower read once more
#[test]
fn a_gap_among_held_back_events_reads_the_session_again() {
    let after = session(json!({ "seq": 9 }));
    let mut fake = Fake { hold_reads: true, ..Fake::new(vec![Ok(session(json!({})))]) }.start();
    fake.push(&event(7, "partial", json!({ "text": "skipped ahead" })));
    fake.release_read(&session(json!({})));
    assert_eq!(fake.read_count, 2, "the gap is not papered over");
    fake.release_read(&after);
    assert_eq!(fake.view().snapshot.seq, 9);
}

/// ts: a host that says the Bot is gone, or failed to answer, is reported, and reload retries
#[test]
fn a_host_that_says_the_bot_is_gone_or_failed_to_answer_is_reported_and_reload_retries() {
    let gone = |status| Err(RemoteCallError::new("request_failed", "Not found.").with_status(status));
    assert!(Fake::new(vec![gone(404)]).start().follower.gone);

    let mut fake = Fake::new(vec![Err(unreachable_host()), Ok(session(json!({})))]).start();
    assert_eq!(fake.follower.failed.as_deref(), Some("Studio isn't reachable."));
    fake.reload();
    assert_eq!(fake.follower.failed, None);
    assert_eq!(fake.view().snapshot.entries.len(), 2);

    fake.follower.on_stream(RemoteBotStream::Gone);
    assert!(fake.follower.gone);
}

/// rust-only: a host that no longer lets this Mac read the Bot reads as gone too
#[test]
fn a_refused_read_reads_as_gone() {
    let refused = RemoteCallError::new("request_failed", "Forbidden.").with_status(403);
    assert!(Fake::new(vec![Err(refused)]).start().follower.gone);
}

/// ts: Try again after the stream could not be joined joins it again
#[test]
fn try_again_after_the_stream_could_not_be_joined_joins_it_again() {
    // The first read comes with Try again: joining the stream is all `start` does
    // (`remote-bot-session-follower.ts` `follow`), so the host answers it (main's test `:305`).
    let mut fake = Fake { failing_joins: 1, ..Fake::new(vec![Ok(session(json!({})))]) }.start();
    assert_eq!(fake.read_count, 0);
    assert_eq!(fake.follower.failed.as_deref(), Some("Studio isn't reachable."));
    fake.reload();
    assert_eq!(fake.joins, 2);
    assert_eq!(fake.follower.stream, RemoteBotStream::Streaming);
    fake.push(&event(5, "partial", json!({ "text": "live again" })));
    assert_eq!(fake.partial(), Some("live again"));
    fake.stop();
    assert_eq!(fake.unsubscribed, ["sub_2"]);
}

/// ts: Try again after the host ended the stream as gone joins a new stream
#[test]
fn try_again_after_the_host_ended_the_stream_as_gone_joins_a_new_stream() {
    let mut fake = Fake::new(vec![Ok(session(json!({})))]).start();
    fake.follower.on_stream(RemoteBotStream::Gone);
    assert!(fake.follower.gone);
    fake.reload();
    assert_eq!(fake.joins, 2, "the ended stream is not counted as joined");
    assert!(!fake.follower.gone);
    fake.push(&event(5, "partial", json!({ "text": "live again" })));
    assert_eq!(fake.partial(), Some("live again"));
}

/// ts: only hosts that serve durable Bot sessions to this Mac get the Bot conversation
#[test]
fn only_hosts_that_serve_durable_bot_sessions_to_this_mac_get_the_bot_conversation() {
    let grants = ["bot:read", "bot:write", "chat:read", "chat:write"];
    assert!(host_shares_bot_sessions(&["bot-durable-session-v1"], &grants));
    assert!(!host_shares_bot_sessions(&[], &grants));
    assert!(!host_shares_bot_sessions(&["bot-durable-session-v1"], &["bot:read", "chat:read"]));
}

/// ts: a host that can't share a Bot's conversation is told the step that would help
#[test]
fn a_host_that_cant_share_a_bots_conversation_is_told_the_step_that_would_help() {
    let repair = ["bot-delete-v1", "bot-durable-session-v1"];
    assert_eq!(remote_bot_session_gap(&repair), RemoteBotSessionGap::Repair);
    assert!(remote_bot_session_gap_description(&repair, "Studio").contains("Pair this device with Studio again"));

    let server = ["bot-delete-v1"];
    assert_eq!(remote_bot_session_gap(&server), RemoteBotSessionGap::EnableDurable);
    let copy = remote_bot_session_gap_description(&server, "nas");
    assert!(copy.contains("aiden bots enable-durable"));
    assert!(copy.contains("on nas"));
    assert!(!copy.contains("Update Aiden"));

    assert_eq!(remote_bot_session_gap(&[]), RemoteBotSessionGap::Update);
    assert_eq!(
        remote_bot_session_gap_description(&[], "Old Mac"),
        "Update Aiden on Old Mac to chat with its Bots here."
    );
}

/// ts: a host's hand-off card, its answer and the person's pause reach this Mac as the shared fixture has them
#[test]
fn a_hosts_hand_off_card_its_answer_and_the_persons_pause_reach_this_mac_as_the_shared_fixture_has_them() {
    let fixture = &contract()["botHandoffs"];
    let sent = &fixture["session"]["handoff"];
    let opened = view(&fixture["session"]);
    let handoff = opened.handoff.as_ref().unwrap();
    assert_eq!(handoff.wait_id, sent["waitId"]);
    assert_eq!(handoff.kind, sent["kind"]);
    assert_eq!(handoff.action, sent["action"]);
    assert_eq!(handoff.why.as_deref(), sent["why"].as_str());
    assert_eq!(handoff.open_url.as_deref(), sent["open"]["url"].as_str());
    assert!(handoff.takes_note, "an answer takes a note unless the host says otherwise");
    assert!(!opened.paused);
    assert!(opened.snapshot.state.is_running());

    let steps = apply_all(&opened, &fixture["events"]);
    let [shown, settled, answered, paused] = steps.as_slice() else { panic!("four frames") };
    assert_eq!(shown.handoff.as_ref().unwrap().wait_id, sent["waitId"]);
    assert!(settled.handoff.is_none(), "a settled card goes away");
    let options = BotTranscriptRowOptions { running: true, level: BotChatActivityLevel::Summary, queued: Vec::new() };
    let rows = bot_transcript_rows(&answered.snapshot.entries, None, &options);
    let mine = "You did this: Enter the 2FA code your bank sent you\n\nThe code was from 9:01.";
    assert!(
        rows.iter().any(|row| matches!(row, BotTranscriptRow::User { text, .. } if text == mine)),
        "the person's answer reads as their own message, with the note"
    );
    assert!(paused.paused);
    assert_eq!(paused.snapshot.state, BotSessionState::Idle, "nothing runs while the Bot is paused");

    // The pause lifts onto the turn it cut short.
    let mut lifted = fixture["events"][3].clone();
    lifted["seq"] = json!(45);
    lifted["payload"] = json!({ "state": "interrupted", "interrupted": true });
    let resumed = apply_remote_bot_session_event(paused, &frame(&lifted)).unwrap();
    assert!(!resumed.paused);
    assert!(resumed.snapshot.state.is_interrupted());

    let reread = view(&fixture["pausedSession"]);
    assert!(reread.paused);
    assert!(reread.handoff.is_none());
}

/// rust-only: the fixture's other hand-offs keep whether they take a note and whose screen they are on
#[test]
fn the_fixtures_other_hand_offs_keep_their_note_and_their_screen() {
    let fixture = &contract()["botHandoffs"];
    let opened = |name: &str| {
        let mut session = fixture["session"].clone();
        session["handoff"] = fixture[name].clone();
        view(&session).handoff.expect("a hand-off")
    };
    let no_note = opened("noNoteHandoff");
    assert!(!no_note.takes_note);
    assert!(!no_note.on_bot_screen());
    let on_mac = opened("onMacHandoff");
    assert!(on_mac.takes_note);
    assert!(on_mac.on_bot_screen());
}

/// ts: a host that does not send this Mac hand-offs shows the Mac-only line, and a pause as unavailable
#[test]
fn a_host_that_does_not_send_this_mac_hand_offs_shows_the_mac_only_line_and_a_pause_as_unavailable() {
    let legacy = &contract()["botHandoffs"]["legacy"];
    let opened = view(&legacy["session"]);
    assert!(opened.handoff.is_none());
    let notices = |view: &RemoteBotSessionView| -> Vec<BotTranscriptEntry> {
        let entries = view.snapshot.entries.iter();
        entries.filter(|entry| entry.id().starts_with("handoff-notice:")).cloned().collect()
    };
    let line = "Scout needs you on your computer: Enter the 2FA code your bank sent you";
    assert!(
        matches!(notices(&opened).as_slice(), [BotTranscriptEntry::Assistant { text, .. }] if text == line),
        "{:?}",
        notices(&opened)
    );
    let steps = apply_all(&opened, &legacy["events"]);
    assert!(notices(&steps[1]).is_empty(), "the line goes once the hand-off settles");
    let last = steps.last().unwrap();
    assert!(!last.paused);
    assert_eq!(last.snapshot.state, BotSessionState::Unavailable);
    assert!(steps.iter().all(|step| step.handoff.is_none()));
    // The frames end where a fresh read of the session stands.
    assert_eq!(last, &view(&legacy["pausedSession"]));
}

/// ts: only a host that granted this Mac bot:handoffs gets hand-off answers and Pause from here
#[test]
fn only_a_host_that_granted_this_mac_bot_handoffs_gets_hand_off_answers_and_pause_from_here() {
    assert!(host_serves_bot_handoffs(&["bot:read", "bot:write", "bot:handoffs"]));
    assert!(!host_serves_bot_handoffs(&["bot:read", "bot:write", "bot:activity"]));
}

/// ts: something newer than this Mac reads makes the follower read the session again
#[test]
fn something_newer_than_this_mac_reads_makes_the_follower_read_the_session_again() {
    let after = session(json!({ "seq": 9, "state": "unavailable" }));
    let mut fake = Fake::new(vec![Ok(session(json!({}))), Ok(after)]).start();
    fake.resync();
    assert_eq!(fake.read_count, 2);
    assert_eq!(fake.view().snapshot.seq, 9);
}

/// ts: a burst of unreadable frames during a read becomes one follow-up read, and its answer is adopted
#[test]
fn a_burst_of_unreadable_frames_during_a_read_becomes_one_follow_up_read_and_its_answer_is_adopted() {
    let mut fake = Fake { hold_reads: true, ..Fake::new(vec![Ok(session(json!({})))]) }.start();
    fake.release_read(&session(json!({})));
    fake.resync();
    assert_eq!(fake.read_count, 2, "the first resync reads");
    for _ in 0..12 {
        fake.resync();
    }
    assert_eq!(fake.read_count, 2, "no overlapping reads while one is out");
    fake.release_read(&session(json!({ "seq": 7 })));
    assert_eq!(fake.view().snapshot.seq, 7, "the answer in hand is shown");
    assert_eq!(fake.read_count, 3, "one more read covers what arrived meanwhile");
    fake.release_read(&session(json!({ "seq": 9 })));
    assert_eq!(fake.view().snapshot.seq, 9);
    assert_eq!(fake.read_count, 3);
}

/// ts: a host's access card reaches this Mac's chat as the card it answers by wait id, and a cleared frame takes it away
#[test]
fn a_hosts_access_card_reaches_this_macs_chat_as_the_card_it_answers_by_wait_id_and_a_cleared_frame_takes_it_away() {
    let card = json!({
        "waitId": "access-55", "target": "folder", "label": "Reports", "place": "~/Reports",
        "why": "Summarize reports.", "choices": ["not_now", "once"],
    });
    let view = view(&session(json!({ "accessRequest": card })));
    let shown = serde_json::to_value(view.snapshot.access_request.as_deref().unwrap()).unwrap();
    assert_eq!(
        shown,
        json!({
            "botId": "bot_1", "waitId": "access-55", "toolCallId": "access-55", "target": "folder", "label": "Reports",
            "place": "~/Reports", "why": "Summarize reports.", "choices": ["not_now", "once"],
        })
    );
    let cleared = event(5, "access_request", json!({ "accessRequest": null }));
    let cleared = apply_remote_bot_session_event(&view, &cleared).unwrap();
    assert_eq!(cleared.snapshot.seq, 5);
    assert!(cleared.snapshot.access_request.is_none());
    assert_eq!(cleared.snapshot.entries, view.snapshot.entries);
}

/// ts: a host's plan reaches this Mac's chat as the plan card, and every change to it is a new revision
#[test]
fn a_hosts_plan_reaches_this_macs_chat_as_the_plan_card_and_every_change_to_it_is_a_new_revision() {
    let plan = contract()["botPlans"]["session"]["plan"].clone();
    let before = view(&session(json!({})));
    assert!(before.snapshot.plan.is_none());
    let after = apply_remote_bot_session_event(&before, &event(5, "plan", json!({ "plan": plan }))).unwrap();
    let shown = after.snapshot.plan.clone().unwrap();
    assert_eq!(shown.plan_id, plan["planId"]);
    assert_eq!(shown.bot_id, "bot_1");
    assert_eq!(shown.status, plan["status"]);
    assert_eq!(serde_json::to_value(&shown.steps).unwrap(), plan["steps"]);
    let items: Vec<Value> = shown.items.iter().map(|(_, item)| serde_json::to_value(item).unwrap()).collect();
    assert_eq!(Value::from(items), plan["items"]);
    let keys: std::collections::HashSet<&String> = shown.items.iter().map(|(id, _)| id).collect();
    assert_eq!(keys.len(), plan["items"].as_array().unwrap().len(), "each item has its own key");
    // Reading the session again (a reload, a reconnect) shows the same card, so
    // it keeps its revision, its key, and with them its busy and error state.
    let revision = |plan: &Value| view(&session(json!({ "seq": 9, "plan": plan }))).snapshot.plan.unwrap().revision;
    assert_eq!(revision(&plan), shown.revision);
    let mut active = plan.clone();
    active["status"] = json!("active");
    let again = apply_remote_bot_session_event(&after, &event(6, "plan", json!({ "plan": active }))).unwrap();
    assert_ne!(again.snapshot.plan.as_ref().unwrap().revision, shown.revision);
    let mut step_done = plan.clone();
    step_done["steps"][0]["status"] = json!("done");
    assert_ne!(revision(&step_done), shown.revision, "a step finishing is a change too");
    let cleared = apply_remote_bot_session_event(&again, &event(7, "plan", json!({ "plan": null }))).unwrap();
    assert!(cleared.snapshot.plan.is_none());
}

/// ts: a host's memory line and routine suggestion become this Mac's own transcript rows
#[test]
fn a_hosts_memory_line_and_routine_suggestion_become_this_macs_own_transcript_rows() {
    let view = view(&session(json!({
        "entries": [
            { "type": "memory_update", "id": "mem-1", "createdAt": "2026-11-24T08:00:00.000Z" },
            {
                "type": "routine_proposal", "id": "rp-1", "proposalId": "4b1f8a52-7f0e-4b8e-9d55-3f2c1a6b7e10",
                "name": "Morning brief", "prompt": "Summarize my day.", "label": "Weekdays at 8:00 AM",
                "status": "accepted", "routineId": "routine-9",
            },
        ],
    })));
    let [memory, routine] = view.snapshot.entries.as_slice() else { panic!("two entries") };
    let BotTranscriptEntry::MemoryUpdate { at, .. } = memory else { panic!("{memory:?}") };
    assert_eq!(*at, Some(1_795_507_200_000));
    let BotTranscriptEntry::RoutineProposal { status, routine_id, proposal, .. } = routine else {
        panic!("{routine:?}")
    };
    assert_eq!(status, "accepted");
    assert_eq!(routine_id.as_deref(), Some("routine-9"));
    assert_eq!(proposal["proposalId"], "4b1f8a52-7f0e-4b8e-9d55-3f2c1a6b7e10");
    assert_eq!(proposal["name"], "Morning brief");
    assert_eq!(proposal["label"], "Weekdays at 8:00 AM");
}

/// ts: Load older places the host's earlier page before what is shown, keeps it across a reconnect, and tells an older host apart
#[test]
fn load_older_places_the_hosts_earlier_page_before_what_is_shown_keeps_it_across_a_reconnect_and_tells_an_older_host_apart()
 {
    let newest = newer(4, vec![message("m5", "Five"), message("m6", "Six")]);
    let page = |entries: Vec<Value>, has_older: bool| {
        Ok(json!({ "botId": "bot_1", "epoch": "e1", "entries": entries, "hasOlder": has_older }))
    };
    let pages = HashMap::from([
        ("m5".to_owned(), page(vec![message("m3", "Three"), message("m4", "Four")], true)),
        ("m3".to_owned(), page(vec![message("m1", "One"), message("m2", "Two")], false)),
    ]);
    let mut fake = Fake::with_older(newest.clone(), move |before, _| Some(pages[before].clone())).start();
    assert_eq!(fake.load_older(), Some(RemoteBotOlderOutcome::Loaded));
    assert_eq!(fake.texts(), ["Three", "Four", "Five", "Six"]);
    assert!(fake.view().has_older);

    // A reconnect's snapshot of the same session keeps what was loaded, read again from the host.
    let seven = vec![message("m5", "Five"), message("m6", "Six"), message("m7", "Seven")];
    fake.snapshot(4, newer(5, seven));
    assert_eq!(fake.texts(), ["Three", "Four", "Five", "Six", "Seven"]);

    fake.load_older();
    assert_eq!(fake.texts(), ["One", "Two", "Three", "Four", "Five", "Six", "Seven"]);
    assert!(!fake.view().has_older);
    let asked: Vec<&str> = fake.asked.iter().map(|(before, _)| before.as_str()).collect();
    assert_eq!(asked, ["m5", "m5", "m3"], "each page ends where the last began");

    // A new epoch is another transcript: the loaded pages go.
    let other = session(json!({ "epoch": "e2", "seq": 0, "hasOlder": true, "entries": [message("n1", "New")] }));
    fake.push(&event_in("e2", 0, "snapshot", json!({ "session": other })));
    assert_eq!(fake.texts(), ["New"]);

    // A host older than revision 67 has no such route; one that moved on is read again.
    let mut answers = VecDeque::from([
        RemoteCallError::new("not_found", "This Aiden Remote endpoint does not exist.").with_status(404),
        RemoteCallError::new("operation_stale", "This Bot's chat changed.").with_status(409),
    ]);
    let mut old = Fake::with_older(newest, move |_, _| Some(Err(answers.pop_front().unwrap()))).start();
    assert_eq!(old.load_older(), Some(RemoteBotOlderOutcome::Unsupported));
    assert_eq!(old.load_older(), Some(RemoteBotOlderOutcome::Loaded));
    assert_eq!(old.read_count, 2, "the session is read again");
}

/// ts: a snapshot that rewrote loaded history replaces it, and a page asked for before the snapshot is never placed
#[test]
fn a_snapshot_that_rewrote_loaded_history_replaces_it_and_a_page_asked_for_before_the_snapshot_is_never_placed() {
    // The host's history: "m4" is a routine's input that a later [SILENT] turn hides.
    let history = host(&["m1", "m2", "m3", "m4", "m5", "m6"]);
    let newest = || messages(["m5", "m6"]);
    let mut loads = 0;
    let pages = history.clone();
    let mut fake = Fake::with_older(newer(4, newest()), move |before, limit| {
        // Holds the second Load older (re-reads always ask for a number of entries).
        loads += usize::from(limit.is_none());
        (limit.is_some() || loads < 2).then(|| page_of(&pages.borrow(), before, limit.unwrap_or(2), ""))
    })
    .start();
    fake.load_older();
    assert_eq!(fake.ids(), ["m3", "m4", "m5", "m6"]);

    // The host hides "m4" and sends a snapshot of the same epoch: it is gone once the loaded part is read again.
    history.borrow_mut().retain(|id| id != "m4");
    fake.snapshot(3, newer(4, newest()));
    assert_eq!(fake.ids(), ["m3", "m5", "m6"], "nothing older than what was shown is added");
    let again = ("m5".to_owned(), Some(2));
    assert_eq!(fake.asked[1], again, "the loaded part is read again, as many entries as were kept");

    // A Load older that is out when another snapshot arrives belongs to the history before it.
    assert_eq!(fake.load_older(), None);
    let request = fake.held_older.take().expect("the page is held");
    let late = page_of(&history.borrow(), "m3", 2, "").unwrap();
    fake.snapshot(5, newer(6, newest()));
    let requests = fake.follower.on_older(request, Ok(entries_page(&late)));
    fake.serve(requests);
    assert_eq!(fake.follower.take_older_outcome(), Some(RemoteBotOlderOutcome::Loaded));
    let shown = fake.ids();
    assert!(!shown.contains(&"m1".to_owned()), "the page asked for before the snapshot was not placed: {shown:?}");
}

/// ts: loaded history longer than one page survives a same-epoch snapshot whole, and a rewrite in its oldest page still shows
#[test]
fn loaded_history_longer_than_one_page_survives_a_same_epoch_snapshot_whole_and_a_rewrite_in_its_oldest_page_still_shows()
 {
    let all: Vec<String> = (0..450).map(|index| format!("h{index}")).collect();
    let history = std::rc::Rc::new(std::cell::RefCell::new(all.clone()));
    let newest = || newer(4, messages(&all[448..]));
    // The answer that fails, counted from here on (0: none).
    let fail_in = std::rc::Rc::new(std::cell::Cell::new(0_usize));
    let (pages, failing) = (history.clone(), fail_in.clone());
    let mut fake = Fake::with_older(newest(), move |before, limit| {
        let left = failing.get();
        failing.set(left.saturating_sub(1));
        if left == 1 {
            return Some(Err(RemoteCallError::new("failed", "Offline.").with_status(503)));
        }
        Some(page_of(&pages.borrow(), before, limit.unwrap_or(150), ""))
    })
    .start();
    fake.load_older();
    fake.load_older();
    let loaded = &all[450 - 302..];
    assert_eq!(fake.ids(), loaded);

    // Nothing changed on the host: every one of the 300 loaded entries stays.
    fake.asked.clear();
    fake.snapshot(4, newest());
    assert_eq!(fake.ids(), loaded);
    assert_eq!(fake.view().older_cursor.as_ref(), Some(&loaded[0]));
    assert!(!fake.asked.is_empty());
    assert!(fake.asked.iter().all(|(_, limit)| limit.is_some_and(|limit| limit <= 200)), "each read is a bounded page");

    // The host hides the oldest loaded entry: it goes, and the rest stays.
    history.borrow_mut().retain(|id| id != &loaded[0]);
    fake.snapshot(4, newest());
    let shown = fake.ids();
    assert!(!shown.contains(&loaded[0]));
    assert_eq!(&shown[shown.len() - 301..], &loaded[1..]);

    // A later page that fails keeps the pages already read, and Load older continues from there.
    fail_in.set(2);
    fake.snapshot(4, newest());
    let kept = fake.ids();
    assert_eq!(kept.len(), 202);
    assert_eq!(kept, &loaded[loaded.len() - 202..]);
    assert!(fake.view().has_older);
    assert_eq!(fake.view().older_cursor.as_ref(), Some(&kept[0]));
}

/// ts: re-reading kept history from a newer host covers the same span, entries this Mac leaves out included, and no further
#[test]
fn re_reading_kept_history_from_a_newer_host_covers_the_same_span_entries_this_mac_leaves_out_included_and_no_further()
{
    // The host, newer than this Mac: two entries of a kind this Mac can't show sit just before "m5".
    let history = host(&["m1", "m2", "m3", "m4", "u1", "u2", "m5", "m6"]);
    let newest = || messages(["m5", "m6"]);
    let mut fake = Fake::paging(newest(), &history, "u").start();
    // Two Load olders: an all-unknown page, then "m3" and "m4".
    fake.load_older();
    assert_eq!(fake.ids(), ["m5", "m6"]);
    fake.load_older();
    assert_eq!(fake.ids(), ["m3", "m4", "m5", "m6"]);

    // Unchanged history: the re-read spans the four host entries loaded, so "m3" and "m4" stay.
    fake.asked.clear();
    fake.snapshot(4, newer(5, newest()));
    let first = ("m5".to_owned(), Some(4));
    assert_eq!(fake.asked, std::slice::from_ref(&first), "one request, for the host entries the loaded pages spanned");
    assert_eq!(fake.ids(), ["m3", "m4", "m5", "m6"]);
    assert_eq!(fake.view().older_cursor.as_deref(), Some("m3"));

    // The host drops "m3", the oldest kept: the re-read is bounded by the span it covered plus a slack,
    // and cut back to "m4", the earliest kept entry the host still has, so "m1" and "m2" are not added.
    history.borrow_mut().retain(|id| id != "m3");
    fake.asked.clear();
    fake.snapshot(6, newer(7, newest()));
    assert_eq!(fake.asked, [first, ("m2".to_owned(), Some(2))]);
    assert_eq!(fake.ids(), ["m4", "m5", "m6"]);
    assert!(fake.view().has_older);
    assert_eq!(fake.view().older_cursor.as_deref(), Some("m4"), "Load older resumes from an entry the host has");
    fake.load_older();
    assert_eq!(fake.ids(), ["m1", "m2", "m4", "m5", "m6"]);
}

/// ts: a same-epoch snapshot that starts inside the loaded history keeps what was shown, and adds nothing older
#[test]
fn a_same_epoch_snapshot_that_starts_inside_the_loaded_history_keeps_what_was_shown_and_adds_nothing_older() {
    // The host, newer than this Mac: "u…" entries are of kinds this Mac can't show.
    let history = host(&["m1", "m2", "m3", "m4", "u1", "u2", "m5", "u3", "m6", "m7"]);
    let mut fake = Fake::paging(messages(["m5", "m6"]), &history, "u").start();
    fake.load_older();
    fake.load_older();
    assert_eq!(fake.ids(), ["m3", "m4", "m5", "m6"]);

    // A new reply: the snapshot now starts at "m6", so "m5" joins the kept part.
    fake.asked.clear();
    fake.snapshot(4, newer(5, messages(["m6", "m7"])));
    assert_eq!(fake.ids(), ["m3", "m4", "m5", "m6", "m7"], "everything shown stays, and m1 and m2 are not added");
    assert_eq!(fake.view().older_cursor.as_deref(), Some("m3"), "Load older resumes where it was");
    assert!(fake.view().has_older);
    let bounded = fake.asked.iter().all(|(_, limit)| limit.unwrap_or(0) <= 200);
    assert!(fake.asked.len() <= 2 && bounded, "{:?}", fake.asked);
    fake.load_older();
    assert_eq!(fake.ids(), ["m1", "m2", "m3", "m4", "m5", "m6", "m7"]);
}

/// ts: a shifted snapshot keeps every kept entry the host still has, however many unshown entries sit between them
#[test]
fn a_shifted_snapshot_keeps_every_kept_entry_the_host_still_has_however_many_unshown_entries_sit_between_them() {
    // The host, newer than this Mac: five "u…" entries this Mac can't show sit between "m3" and "m4",
    // more than the two entries this Mac keeps across the snapshot.
    let history = host(&["m1", "m2", "m3", "u1", "u2", "u3", "u4", "u5", "m4", "m5", "m6", "m7"]);
    let mut fake = Fake::paging(messages(["m3", "m4", "m5"]), &history, "u").start();

    // The snapshot now starts at "m5": "m3" and "m4" are kept, and both are read back.
    fake.snapshot(4, newer(5, messages(["m5", "m6"])));
    assert_eq!(fake.ids(), ["m3", "m4", "m5", "m6"], "nothing shown is lost, and m1 and m2 are not added");
    assert!(fake.view().has_older);
    assert!(fake.asked.iter().all(|(_, limit)| limit.unwrap_or(0) <= 200), "{:?}", fake.asked);

    // The host drops "m3": the re-read stops at "m4", the earliest kept entry it still has.
    history.borrow_mut().retain(|id| id != "m3");
    fake.snapshot(6, newer(7, messages(["m6", "m7"])));
    assert_eq!(fake.ids(), ["m4", "m5", "m6", "m7"]);
    let cursor = fake.view().older_cursor.clone().unwrap();
    assert!(history.borrow().contains(&cursor), "Load older starts from an entry the host has");
    fake.load_older();
    assert_eq!(fake.ids(), ["m2", "m4", "m5", "m6", "m7"], "Load older goes on from an entry the host has");
}

/// The requests that asked about one kept entry.
fn probes(fake: &Fake) -> usize {
    fake.asked.iter().filter(|(before, _)| before.starts_with('k')).count()
}

/// ts: a rewrite that removed every kept entry asks the host about only a few of them
#[test]
fn a_rewrite_that_removed_every_kept_entry_asks_the_host_about_only_a_few_of_them() {
    // The host rewrote its history: none of the kept entries is left.
    let mut left: Vec<String> = (1..=80).map(|index| format!("h{index}")).collect();
    left.extend(["m5", "m6", "m7"].map(str::to_owned));
    let history = std::rc::Rc::new(std::cell::RefCell::new(left));
    let mut shown: Vec<String> = (1..=30).map(|index| format!("k{index}")).collect();
    shown.extend(["m5", "m6"].map(str::to_owned));
    let mut fake = Fake::paging(messages(&shown), &history, "").start();
    fake.snapshot(4, newer(5, messages(["m5", "m6", "m7"])));
    let probes = probes(&fake);
    assert!(probes > 0 && probes <= 8, "{:?}", fake.asked);
    assert!(fake.asked.len() <= probes + 2, "{:?}", fake.asked);
    // Kept entries were left unasked, so the loaded part is dropped and Load older starts again.
    assert_eq!(fake.ids(), ["m5", "m6", "m7"]);
    assert!(fake.view().has_older);
}

/// ts: running out of questions drops the loaded part rather than show a partial re-read as it
#[test]
fn running_out_of_questions_drops_the_loaded_part_rather_than_show_a_partial_re_read_as_it() {
    // The host removed the first ten kept entries; "k11" and "k12" remain, far back behind entries this Mac
    // can't show, and two new entries sit where the bounded re-read reaches.
    let mut left: Vec<String> = vec!["k11".to_owned(), "k12".to_owned()];
    left.extend((1..=60).map(|index| format!("u{index}")));
    left.extend(["o1", "o2", "m5", "m6", "m7"].map(str::to_owned));
    let history = std::rc::Rc::new(std::cell::RefCell::new(left));
    let mut shown: Vec<String> = (1..=12).map(|index| format!("k{index}")).collect();
    shown.extend(["m5", "m6"].map(str::to_owned));
    let mut fake = Fake::paging(messages(&shown), &history, "u").start();
    fake.snapshot(4, newer(5, messages(["m5", "m6", "m7"])));
    assert!(probes(&fake) <= 8, "{:?}", fake.asked);
    assert_eq!(fake.ids(), ["m5", "m6", "m7"], "a partial re-read missing k11 and k12 is not shown as the loaded part");
    assert!(fake.view().has_older);
}

/// ts: a kept entry the host moved further back than the oldest is still read back
#[test]
fn a_kept_entry_the_host_moved_further_back_than_the_oldest_is_still_read_back() {
    // The host moved "m4" before "m3", with an entry this Mac can't show between them.
    let history = host(&["m1", "m4", "u1", "m3", "m5", "m6", "m7"]);
    let mut fake = Fake::paging(messages(["m3", "m4", "m5", "m6"]), &history, "u").start();
    fake.snapshot(4, newer(5, messages(["m5", "m6", "m7"])));
    assert_eq!(fake.asked[0], ("m5".to_owned(), Some(2)), "the first read reaches m3 but not m4");
    assert_eq!(fake.ids(), ["m4", "m3", "m5", "m6", "m7"]);
    assert!(fake.view().has_older);
}

/// ts: a host that reorders kept entries keeps every one the re-read finds, in the host's order
#[test]
fn a_host_that_reorders_kept_entries_keeps_every_one_the_re_read_finds_in_the_hosts_order() {
    let shown = view(&newer(4, messages(["m3", "m4", "m5", "m6"])));
    let fresh = view(&newer(6, messages(["m5", "m6"])));
    let kept = carry_older_remote_bot_entries(Some(&shown), fresh.clone());
    assert_eq!(ids(&kept), ["m3", "m4", "m5", "m6"]);
    // The host now has "m4" before "m3".
    let page = json!({ "botId": "bot_1", "epoch": "e1", "entries": messages(["m1", "m4", "m3"]), "hasOlder": false });
    let pages = [entries_page(&page)];
    let reread = with_reread_older_remote_bot_entries(&kept, 2, fresh.has_older, fresh.older_cursor, Some(&pages));
    assert_eq!(ids(&reread), ["m4", "m3", "m5", "m6"], "m1 is not added and m4 stays");
    assert!(reread.has_older);
    assert_eq!(reread.older_cursor.as_deref(), Some("m4"));
}

/// ts: a page whose entries this Mac can't show still moves Load older past them
#[test]
fn a_page_whose_entries_this_mac_cant_show_still_moves_load_older_past_them() {
    let view = view(&newer(4, vec![message("m5", "Five")]));
    let page = json!({ "botId": "bot_1", "epoch": "e1", "entries": [], "hasOlder": true, "olderCursor": "h3" });
    let skipped = with_older_remote_bot_entries(&view, &entries_page(&page));
    assert_eq!(skipped.older_cursor.as_deref(), Some("h3"), "the next page starts before the entries left out");
    assert!(skipped.has_older);
}

/// ts: auth rejection or retryable stream failure exits loading into failed state, and recovery or reload clears it
/// rust-only: #1160 start() subscribes without double-reading, auth 403 does not mark Bot gone, stream failures surface while empty, and non-snapshot events on empty view trigger a read
#[test]
fn auth_403_preserves_not_gone_and_stream_failure_and_empty_event_recover() {
    // Cold start() issues only Subscribe (no eager Read); a Waiting reply followed by a stream
    // snapshot loads the session with 0 HTTP Read requests (#1160).
    let mut cold = RemoteBotSessionFollower::default();
    let start_reqs = cold.start();
    assert_eq!(
        start_reqs,
        vec![RemoteBotFollowerRequest::Subscribe],
        "start() must not double-fetch with an eager Read"
    );
    let after_wait = cold.on_subscribed(Ok(("sub_cold".to_owned(), RemoteBotStream::Waiting)));
    assert!(after_wait.is_empty(), "Waiting subscribe must wait for stream snapshot instead of issuing Read");
    let after_snap = cold.on_event(&event(1, "snapshot", json!({ "session": session(json!({})) })));
    assert!(after_snap.is_empty(), "stream snapshot populates the view without issuing a Read");
    assert!(cold.view.is_some());

    // 403 with code="authentication_required" sets failed (not gone).
    let auth_err = RemoteCallError::new("authentication_required", "Pair this device again.").with_status(403);
    let mut f = RemoteBotSessionFollower::default();
    assert_eq!(f.start(), vec![RemoteBotFollowerRequest::Subscribe]);
    let reqs = f.on_subscribed(Ok(("sub_auth".to_owned(), RemoteBotStream::Streaming)));
    let read_id = reqs
        .iter()
        .find_map(|r| match r {
            RemoteBotFollowerRequest::Read { request } => Some(*request),
            _ => None,
        })
        .unwrap();
    let _ = f.on_read(read_id, Err(auth_err));
    assert!(!f.gone, "authentication_required 403 must not permanently mark Bot gone");
    assert_eq!(f.failed.as_deref(), Some("Pair this device again."));

    // Initial stream failure via on_subscribed_with_failure surfaces while view is empty,
    // and an earlier on_stream(Streaming) is not clobbered by a late Waiting reply.
    let mut f2 = RemoteBotSessionFollower::default();
    let _ = f2.start();
    f2.on_stream(RemoteBotStream::Streaming);
    let _ = f2.on_subscribed_with_failure(Ok((
        "sub_1".to_owned(),
        RemoteBotStream::Waiting,
        Some("Host offline".to_owned()),
    )));
    assert_eq!(f2.stream, RemoteBotStream::Streaming, "live stream state beats stale subscribe reply");
    assert_eq!(f2.failed.as_deref(), Some("Host offline"));

    // Non-snapshot event arriving while view is still empty triggers a fresh Read once no read is active.
    let mut f3 = RemoteBotSessionFollower::default();
    let _ = f3.start();
    let reqs3 = f3.on_subscribed(Ok(("sub_3".to_owned(), RemoteBotStream::Streaming)));
    let read3 = reqs3
        .iter()
        .find_map(|r| match r {
            RemoteBotFollowerRequest::Read { request } => Some(*request),
            _ => None,
        })
        .unwrap();
    let _ = f3.on_read(read3, Err(RemoteCallError::new("network_error", "offline")));
    let follow = f3.on_event(&event(2, "entry", json!({ "entry": message("m2", "Hi") })));
    assert!(
        follow.iter().any(|r| matches!(r, RemoteBotFollowerRequest::Read { .. })),
        "non-snapshot event on empty view must trigger a fresh Read"
    );
}
