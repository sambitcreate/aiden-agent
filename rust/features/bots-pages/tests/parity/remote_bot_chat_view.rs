//! port-of: renderer/main/remote-bot-chat-view.test.tsx

use std::collections::HashSet;
use std::rc::Rc;

use aiden_feature_bots_pages::chat_pane::{BotChatPaneEdits, BotPaneText};
use aiden_feature_bots_pages::remote_bot_chat_view::{
    RemoteBotAttachment, RemoteBotChatAction, RemoteBotChatEffect, RemoteBotChatViewState, RemoteBotSeen,
    remote_bot_chat_view, remote_bot_shown_reply_at,
};
use aiden_feature_bots_pages::remote_bot_session::{
    RemoteBotSessionEntriesPage, RemoteBotSessionEvent, RemoteBotSessionWire,
};
use aiden_feature_bots_pages::remote_bot_session_follower::{RemoteBotStream, RemoteCallError};
use aiden_rune_test::Harness;
use rune::{Cx, El, TextEdit};
use serde_json::{Value, json};

use super::{all_text, field, has_role_name, kit, mount_with, set_text, states, subtree_text};

type Effects = Vec<RemoteBotChatEffect>;

struct RemoteHarness {
    view: RemoteBotChatViewState,
    edits: BotChatPaneEdits,
    effects: Effects,
}

impl RemoteHarness {
    fn take(&mut self, effects: Effects) {
        self.effects.extend(effects);
        self.view.sync_edits(&mut self.edits);
    }
}

fn view_fn(s: &RemoteHarness, _: &mut Cx<RemoteHarness>) -> El {
    let (p, t, _) = kit();
    remote_bot_chat_view(
        &s.view,
        &s.edits,
        |st: &mut RemoteHarness| &mut st.edits,
        Rc::new(|st: &mut RemoteHarness, action: RemoteBotChatAction| {
            let effects = st.view.dispatch(action, &mut st.edits);
            st.effects.extend(effects);
        }),
        Rc::new(|st: &mut RemoteHarness, text: BotPaneText| st.view.on_text(text)),
        &p,
        &t,
    )
}

fn owned(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn host() -> RemoteBotChatViewState {
    let mut view = RemoteBotChatViewState::new("host_a", "Studio", "bot_1", "Planner");
    view.host_features = owned(&["bot-durable-session-v1", "bot-activity-v1"]);
    view.host_capabilities =
        owned(&["chat:read", "chat:write", "bot:read", "bot:write", "bot:activity", "approval:respond"]);
    view
}

fn host_serving(features: &[&str]) -> RemoteBotChatViewState {
    let mut view = host();
    view.host_features = owned(features);
    view
}

fn host_with(capabilities: &[&str]) -> RemoteBotChatViewState {
    let mut view = host();
    view.host_capabilities.extend(owned(capabilities));
    view
}

fn cards_host() -> RemoteBotChatViewState {
    host_with(&["bot:cards", "bot:access-requests", "bot:plans"])
}

fn handoff_host() -> RemoteBotChatViewState {
    host_with(&["bot:handoffs"])
}

fn message(id: &str, role: &str, text: &str) -> Value {
    json!({ "type": "message", "id": id, "role": role, "text": text })
}

fn session(change: Value) -> Value {
    let mut base = json!({
        "botId": "bot_1", "epoch": "e1", "seq": 3, "state": "idle", "interrupted": false, "hasOlder": false,
        "question": null, "approval": null,
        "entries": [
            message("m1", "user", "What is on today?"),
            message("m2", "assistant", "Two meetings and a dentist."),
        ],
    });
    let Value::Object(change) = change else { panic!("a change is an object") };
    base.as_object_mut().unwrap().extend(change);
    base
}

fn with_entry(entry: Value) -> Value {
    let mut session = session(json!({}));
    session["entries"].as_array_mut().unwrap().push(entry);
    session
}

fn wire(session: &Value) -> RemoteBotSessionWire {
    RemoteBotSessionWire::from_wire(session).expect("a readable session")
}

/// Opens the chat; nothing has answered yet.
fn open(mut view: RemoteBotChatViewState) -> Harness<RemoteHarness> {
    let effects = view.begin();
    let mut h = mount_with(RemoteHarness { view, edits: BotChatPaneEdits::default(), effects }, view_fn);
    h.settle();
    h
}

/// Opens the chat on a host that joins the stream and answers the first read with `session`.
fn mount(view: RemoteBotChatViewState, session: &Value) -> Harness<RemoteHarness> {
    let mut h = open(view);
    answer(&mut h, |view| view.on_subscribed(Ok(("sub_1".to_owned(), RemoteBotStream::Streaming))));
    let request = last_read(&h);
    answer(&mut h, |view| view.on_read(request, Ok(wire(session))));
    h
}

/// Applies one answer from the host.
fn answer(h: &mut Harness<RemoteHarness>, answer: impl FnOnce(&mut RemoteBotChatViewState) -> Effects) {
    h.update(|s, _| {
        let effects = answer(&mut s.view);
        s.take(effects);
    });
    h.settle();
}

fn reads(h: &Harness<RemoteHarness>) -> Vec<u64> {
    picked(h, |effect| match effect {
        RemoteBotChatEffect::ReadSession { request, .. } => Some(*request),
        _ => None,
    })
}

fn last_read(h: &Harness<RemoteHarness>) -> u64 {
    *reads(h).last().expect("the session was read")
}

fn picked<T>(h: &Harness<RemoteHarness>, pick: impl Fn(&RemoteBotChatEffect) -> Option<T>) -> Vec<T> {
    h.state().effects.iter().filter_map(pick).collect()
}

/// The stream's next frame.
fn emit(h: &mut Harness<RemoteHarness>, kind: &str, payload: Value) {
    let seq = h.state().view.snapshot().map_or(1, |snapshot| snapshot.seq + 1);
    let frame = json!({
        "protocolVersion": 1, "botId": "bot_1", "epoch": "e1", "seq": seq, "type": kind, "payload": payload,
    });
    let event = RemoteBotSessionEvent::from_wire(&frame).expect("a readable frame");
    let before = reads(h).len();
    answer(h, |view| view.on_event(&event));
    assert_eq!(reads(h).len(), before, "no frame was missed");
}

fn failed(message: &str) -> RemoteCallError {
    RemoteCallError::new("failed", message)
}

fn lost() -> RemoteCallError {
    RemoteCallError::new("outcome_unknown", "No answer.")
}

const BANK_WAIT: &str = "4f9c2d1e-7a3b-4c5d-9e8f-0a1b2c3d4e5f";
const TAKE: &str = "Take control at bank.example.com";

fn bank_handoff() -> Value {
    json!({
        "waitId": BANK_WAIT, "kind": "action", "action": "Enter the 2FA code your bank sent you",
        "why": "The bank asks for a code only you can see.", "open": { "url": "https://bank.example.com/verify" },
    })
}

fn running_with_handoff(handoff: &Value) -> Value {
    session(json!({ "state": "running", "handoff": handoff }))
}

/// `(key, resource, item, body)` of each hand-off answer.
fn handoff_answers(h: &Harness<RemoteHarness>) -> Vec<(String, String, String, Value)> {
    picked(h, |effect| match effect {
        RemoteBotChatEffect::AnswerHandoff { idempotency_key, resource_id, item_id, body, .. } => {
            Some((idempotency_key.clone(), resource_id.clone(), item_id.clone(), body.clone()))
        }
        _ => None,
    })
}

/// `(key, resource, body)` of each message sent.
fn sends(h: &Harness<RemoteHarness>) -> Vec<(String, String, Value)> {
    picked(h, |effect| match effect {
        RemoteBotChatEffect::BotSend { idempotency_key, resource_id, body, .. } => {
            Some((idempotency_key.clone(), resource_id.clone(), body.clone()))
        }
        _ => None,
    })
}

fn click_named(h: &mut Harness<RemoteHarness>, name: &str) {
    let names = super::role_names(h, "button");
    let node = h.by_role("button", name).unwrap_or_else(|| panic!("no button {name:?} among {names:?}"));
    h.click_node(&node);
    h.settle();
}

fn click_item(h: &mut Harness<RemoteHarness>, name: &str) {
    let node = h.by_role("menuitem", name).unwrap_or_else(|| panic!("no menu item {name:?}"));
    h.click_node(&node);
    h.settle();
}

fn card_buttons(h: &Harness<RemoteHarness>, card: &str) -> Vec<String> {
    let path = h.by_key(card).unwrap_or_else(|| panic!("no {card}")).info.path;
    let inside = |node: &aiden_rune_test::Node| node.info.path.starts_with(&format!("{path}/"));
    h.all_by_role("button").into_iter().filter(inside).filter_map(|b| b.name().map(str::to_owned)).collect()
}

fn composer_text(h: &Harness<RemoteHarness>) -> String {
    field(h, "rb-composer", "value").unwrap_or_default()
}

/// ts: a paired Mac's Bot opens its one conversation there and sends to it with a fresh key
#[test]
fn a_paired_macs_bot_opens_its_one_conversation_there_and_sends_to_it_with_a_fresh_key() {
    let mut h = mount(host(), &session(json!({})));
    assert!(all_text(&h).contains("Two meetings and a dentist."));
    assert!(all_text(&h).contains("on Studio"));
    let subscribed = RemoteBotChatEffect::Subscribe { host_id: "host_a".to_owned(), bot_id: "bot_1".to_owned() };
    assert_eq!(h.state().effects.iter().filter(|effect| **effect == subscribed).count(), 1);
    set_text(&mut h, "rb-composer", "Move the dentist");
    click_named(&mut h, "Send message");
    let sent = sends(&h);
    let [(key, resource, body)] = sent.as_slice() else { panic!("one send: {sent:?}") };
    assert_eq!(resource, "bot_1");
    assert_eq!(body, &json!({ "text": "Move the dentist" }));
    assert!(key.len() >= 16);
    assert_eq!(reads(&h).len(), 1, "a live stream needs no second read");
}

/// rust-only: no two sends, in this chat or after it is opened again, share a key
#[test]
fn every_send_has_its_own_key_even_after_the_chat_is_opened_again() {
    let mut keys = HashSet::new();
    for _ in 0..2 {
        let mut h = mount(host(), &session(json!({})));
        for text in ["One", "One"] {
            set_text(&mut h, "rb-composer", text);
            click_named(&mut h, "Send message");
            let key = sends(&h).last().unwrap().0.clone();
            answer(&mut h, |view| view.on_send_result(&key, Ok(())));
            assert!(keys.insert(key), "the host would take the second message for the first");
        }
    }
}

/// ts: a send whose acknowledgement was lost keeps the draft and retries with the same key
#[test]
fn a_send_whose_acknowledgement_was_lost_keeps_the_draft_and_retries_with_the_same_key() {
    let mut h = mount(host(), &session(json!({})));
    set_text(&mut h, "rb-composer", "Move the dentist");
    click_named(&mut h, "Send message");
    let key = sends(&h)[0].0.clone();
    answer(&mut h, |view| view.on_send_result(&key, Err(lost())));
    assert_eq!(composer_text(&h), "Move the dentist");
    emit(&mut h, "state", json!({ "state": "running", "interrupted": false }));
    click_named(&mut h, "Queue message");
    let sent = sends(&h);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].0, sent[1].0, "the host can tell the retry is the same message");
    assert_eq!(sent[0].2, sent[1].2, "the retry replays the original request");
}

/// ts: Retry on a failed reply from another computer resends the person's words there, not the failed turn's id
#[test]
fn retry_on_a_failed_reply_from_another_computer_resends_the_persons_words_there_not_the_failed_turns_id() {
    let failed_turn = json!({ "type": "failed_turn", "id": "a1:failed", "retryText": "Move the dentist" });
    let entries = json!([message("m1", "user", "Move the dentist"), failed_turn]);
    let mut h = mount(host(), &session(json!({ "entries": entries })));
    click_named(&mut h, "Retry");
    let sent = sends(&h);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].2, json!({ "text": "Move the dentist" }));
}

/// ts: Aiden Live finds a Bot's transcript as one chat region it may only count, with the composer outside it
#[test]
fn aiden_live_finds_a_bots_transcript_as_one_chat_region_it_may_only_count_with_the_composer_outside_it() {
    let h = mount(host(), &session(json!({})));
    let regions: Vec<_> = h.all_by_role("region").into_iter().filter(|node| node.name() == Some("Chat")).collect();
    let [region] = regions.as_slice() else { panic!("one chat region") };
    let inside = |key: &str| {
        let node = h.by_key(key).unwrap_or_else(|| panic!("no {key}"));
        node.info.path.starts_with(&format!("{}/", region.info.path))
    };
    assert!(inside("rb-a-m2"), "the Bot's words are inside the region");
    assert!(!inside("rb-composer"), "the composer is not");
}

/// ts: live frames from the host stream into the chat, and a deny-only approval answers by wait id from the keyboard
#[test]
fn live_frames_from_the_host_stream_into_the_chat_and_a_deny_only_approval_answers_by_wait_id_from_the_keyboard() {
    let mut h = mount(host(), &session(json!({})));
    emit(&mut h, "state", json!({ "state": "running", "interrupted": false }));
    emit(&mut h, "partial", json!({ "text": "Looking at your calendar\n\n" }));
    emit(&mut h, "approval", json!({ "approval": calendar_approval(false) }));
    assert!(all_text(&h).contains("Looking at your calendar"));
    assert!(all_text(&h).contains("Allow it on Studio."));
    assert!(!has_role_name(&h, "button", "Allow once"));
    h.focus("remote-bot-chat-view");
    h.press("Meta+Enter");
    h.settle();
    assert_eq!(approval_answers(&h), [], "the allow key is left alone");
    h.press("Meta+Backspace");
    h.settle();
    assert_eq!(approval_answers(&h), [("w1".to_owned(), json!({ "decision": "deny" }))]);
}

fn calendar_approval(can_allow: bool) -> Value {
    json!({
        "waitId": "w1", "toolCallId": "t1", "toolName": "computer_use", "summary": "Open Calendar",
        "canAllow": can_allow,
    })
}

fn approval_answers(h: &Harness<RemoteHarness>) -> Vec<(String, Value)> {
    picked(h, |effect| match effect {
        RemoteBotChatEffect::RespondApproval { resource_id, body, .. } => Some((resource_id.clone(), body.clone())),
        _ => None,
    })
}

/// rust-only: words in the message box keep ⌘↩ and ⌘⌫, so neither answers the approval by surprise
#[test]
fn a_draft_in_the_message_box_keeps_the_approval_keys() {
    let waiting = session(json!({ "state": "running", "approval": calendar_approval(true) }));
    let mut h = mount(host(), &waiting);
    set_text(&mut h, "rb-composer", "and tomorrow?");
    h.focus("rb-composer");
    h.press("Meta+Backspace");
    h.press("Meta+Enter");
    h.settle();
    assert_eq!(approval_answers(&h), []);
}

/// rust-only: an approval leaves the moment it is answered, and a refused answer brings it back with the host's words
#[test]
fn an_answered_approval_leaves_at_once_and_a_refused_answer_brings_it_back() {
    let waiting = session(json!({ "state": "running", "approval": calendar_approval(true) }));
    let mut h = mount(host(), &waiting);
    click_named(&mut h, "Allow once");
    assert_eq!(approval_answers(&h), [("w1".to_owned(), json!({ "decision": "allow" }))]);
    assert!(h.by_key("rb-approval-card").is_none());
    assert!(all_text(&h).contains("Allowed once"));
    answer(&mut h, |view| view.on_approval_answer("w1", Err(failed("Studio is busy."))));
    assert!(h.by_key("rb-approval-card").is_some());
    assert!(all_text(&h).contains("Studio is busy."));
    assert!(!all_text(&h).contains("Allowed once"));
}

const QUESTION_WAIT: &str = "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c";
const COLOUR: &str = "Which colour should the banner use?";

fn colour_question() -> Value {
    json!({
        "waitId": QUESTION_WAIT, "toolCallId": "call_q1",
        "questions": [{
            "question": COLOUR, "header": "Colour", "multiSelect": false,
            "options": [
                { "label": "Blue", "description": "Calm and cool." },
                { "label": "Red", "description": "Loud and warm." },
            ],
        }],
    })
}

fn choose(h: &mut Harness<RemoteHarness>, label: &str) {
    let options = h.all_by_role("button");
    let node = options.into_iter().find(|node| node.name().is_some_and(|name| name.starts_with(label)));
    h.click_node(&node.unwrap_or_else(|| panic!("no option {label}")));
    h.settle();
}

fn question_answers(h: &Harness<RemoteHarness>) -> Vec<(String, Value)> {
    picked(h, |effect| match effect {
        RemoteBotChatEffect::AnswerQuestion { item_id, body, .. } => Some((item_id.clone(), body.clone())),
        _ => None,
    })
}

/// ts: a question or approval answered here shows again when the host asks it again under the same wait id
#[test]
fn a_question_or_approval_answered_here_shows_again_when_the_host_asks_it_again_under_the_same_wait_id() {
    let mut h = mount(host(), &session(json!({ "state": "running" })));
    let asked = |h: &Harness<RemoteHarness>| has_role_name(h, "heading", COLOUR);
    emit(&mut h, "question", json!({ "question": colour_question() }));
    assert!(asked(&h));
    choose(&mut h, "Blue");
    click_named(&mut h, "Submit");
    let body = json!({
        "version": 1, "promptId": QUESTION_WAIT, "cancelled": false,
        "answers": [{ "questionIndex": 0, "kind": "option", "answer": "Blue" }],
    });
    assert_eq!(question_answers(&h), [(QUESTION_WAIT.to_owned(), body)]);
    answer(&mut h, |view| view.on_question_answer(QUESTION_WAIT, Ok(())));
    assert!(!asked(&h));
    // A Resume asks the same question again, under the same wait id.
    emit(&mut h, "question", json!({ "question": null }));
    emit(&mut h, "question", json!({ "question": colour_question() }));
    assert!(asked(&h), "the question asked again can be answered here");

    emit(&mut h, "question", json!({ "question": null }));
    emit(&mut h, "approval", json!({ "approval": calendar_approval(false) }));
    click_named(&mut h, "Deny");
    assert_eq!(approval_answers(&h).len(), 1);
    answer(&mut h, |view| view.on_approval_answer("w1", Ok(())));
    assert!(!has_role_name(&h, "button", "Deny"));
    emit(&mut h, "approval", json!({ "approval": null }));
    emit(&mut h, "approval", json!({ "approval": calendar_approval(false) }));
    assert!(has_role_name(&h, "button", "Deny"), "the approval asked again can be answered here");
}

/// rust-only: several questions are asked one at a time, and the answers go together in the contract's shapes
#[test]
fn several_questions_are_answered_one_at_a_time_and_sent_together() {
    let mut question = colour_question();
    let option = |label: &str| json!({ "label": label, "description": "" });
    question["questions"].as_array_mut().unwrap().extend([
        json!({ "question": "Which days?", "header": "Days", "multiSelect": true, "options": [option("Mon"), option("Tue"), option("Wed")] }),
        json!({ "question": "What should it say?", "header": "Words", "multiSelect": false, "options": [option("Hello"), option("Bye")] }),
    ]);
    let mut h = mount(host(), &session(json!({ "state": "running" })));
    set_text(&mut h, "rb-composer", "a message of its own");
    emit(&mut h, "question", json!({ "question": question }));
    choose(&mut h, "Red");
    click_named(&mut h, "Next");
    assert!(has_role_name(&h, "heading", "Which days?"));
    choose(&mut h, "Wed");
    choose(&mut h, "Mon");
    click_named(&mut h, "Next");
    h.click("rb-question-custom-toggle");
    h.settle();
    set_text(&mut h, "rb-question-custom", "Never mind");
    choose(&mut h, "Hello");
    assert!(h.by_key("rb-question-custom").is_none(), "picking an answer drops the one being typed");
    h.click("rb-question-custom-toggle");
    h.settle();
    set_text(&mut h, "rb-question-custom", "  Back soon  ");
    click_named(&mut h, "Submit");
    let sent = question_answers(&h);
    assert_eq!(sent.len(), 1, "one response for the whole prompt");
    assert_eq!(
        sent[0].1["answers"],
        json!([
            { "questionIndex": 0, "kind": "option", "answer": "Red" },
            { "questionIndex": 1, "kind": "multi", "selected": ["Mon", "Wed"] },
            { "questionIndex": 2, "kind": "custom", "answer": "Back soon" },
        ])
    );
    assert_eq!(h.state().view.draft, "a message of its own", "an answer is not the message draft");
}

/// ts: a host too old to share its Bots' conversation says so instead of opening a split chat
#[test]
fn a_host_too_old_to_share_its_bots_conversation_says_so_instead_of_opening_a_split_chat() {
    let h = open(host_serving(&[]));
    assert!(all_text(&h).contains("This Bot's chat isn't shared"));
    assert!(all_text(&h).contains("Update Aiden on"));
    assert_eq!(h.state().effects, []);
}

/// ts: an aiden serve host without durable Bot sessions points to its switch, not to an update
#[test]
fn an_aiden_serve_host_without_durable_bot_sessions_points_to_its_switch_not_to_an_update() {
    let h = open(host_serving(&["bot-delete-v1"]));
    assert!(all_text(&h).contains("This Bot's chat isn't shared"));
    assert!(all_text(&h).contains("aiden bots enable-durable"));
    assert!(!all_text(&h).contains("Update Aiden"));
    assert_eq!(h.state().effects, []);
}

/// rust-only: "All Bots" leaves for the list, and a Bot the host no longer has says it is not there
#[test]
fn a_bot_that_is_gone_says_so_and_all_bots_opens_the_list() {
    let mut h = open(host());
    answer(&mut h, |view| view.on_subscribed(Ok(("sub_1".to_owned(), RemoteBotStream::Streaming))));
    let request = last_read(&h);
    answer(&mut h, |view| view.on_read(request, Err(failed("Not found.").with_status(404))));
    assert!(all_text(&h).contains("Bot not found"));
    click_named(&mut h, "All Bots");
    assert_eq!(h.state().effects.last(), Some(&RemoteBotChatEffect::OpenBotList));
}

/// rust-only: a chat that did not open says why, and Try again reads it once more
#[test]
fn a_chat_that_did_not_open_says_why_and_try_again_reads_it_again() {
    let mut h = open(host());
    answer(&mut h, |view| view.on_subscribed(Ok(("sub_1".to_owned(), RemoteBotStream::Streaming))));
    let request = last_read(&h);
    answer(&mut h, |view| view.on_read(request, Err(failed("Studio isn't reachable."))));
    assert!(all_text(&h).contains("Studio isn't reachable."));
    click_named(&mut h, "Try again");
    let request = last_read(&h);
    answer(&mut h, |view| view.on_read(request, Ok(wire(&session(json!({}))))));
    assert!(all_text(&h).contains("Two meetings and a dentist."));
}

/// ts: a hand-off from a Bot on another computer shows its card here, and Done answers it there by wait id
#[test]
fn a_hand_off_from_a_bot_on_another_computer_shows_its_card_here_and_done_answers_it_there_by_wait_id() {
    let mut h = mount(handoff_host(), &running_with_handoff(&bank_handoff()));
    assert!(has_role_name(&h, "group", "Planner needs you"));
    assert!(all_text(&h).contains("Needs you: Enter the 2FA code your bank sent you"));
    assert_eq!(card_buttons(&h, "rb-handoff-card"), [TAKE]);
    click_named(&mut h, TAKE);
    let again = "Open again: Take control at bank.example.com";
    assert_eq!(card_buttons(&h, "rb-handoff-card"), [again, "Skip", "I’m done"]);
    click_named(&mut h, "I’m done");
    let answers = handoff_answers(&h);
    let [(key, resource, item, body)] = answers.as_slice() else { panic!("one answer: {answers:?}") };
    assert_eq!((resource.as_str(), item.as_str()), ("bot_1", BANK_WAIT));
    assert_eq!(body, &json!({ "outcome": "done" }));
    assert!(key.len() >= 16);
    answer(&mut h, |view| view.on_handoff_answer(BANK_WAIT, Ok(())));
    assert!(!has_role_name(&h, "group", "Planner needs you"));
}

/// ts: typing while a hand-off waits answers it as done with a note, and Open opens the page on this Mac
#[test]
fn typing_while_a_hand_off_waits_answers_it_as_done_with_a_note_and_open_opens_the_page_on_this_mac() {
    let mut h = mount(handoff_host(), &running_with_handoff(&bank_handoff()));
    click_named(&mut h, TAKE);
    let opened = RemoteBotChatEffect::OpenExternal { url: "https://bank.example.com/verify".to_owned() };
    assert_eq!(h.state().effects.last(), Some(&opened));
    assert!(has_role_name(&h, "textbox", "Add a note and send to mark it done"));
    set_text(&mut h, "rb-composer", "  The code was from 9:01.  ");
    click_named(&mut h, "Send message");
    let answers = handoff_answers(&h);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].3, json!({ "outcome": "done", "note": "The code was from 9:01." }));
    assert_eq!(sends(&h), [], "the words answered the card, not the Bot's chat");
    answer(&mut h, |view| view.on_handoff_answer(BANK_WAIT, Ok(())));
    assert_eq!(composer_text(&h), "", "the words that answered the card are spent");
}

/// ts: a card already settled on the other computer goes away quietly
#[test]
fn a_card_already_settled_on_the_other_computer_goes_away_quietly() {
    let mut h = mount(handoff_host(), &running_with_handoff(&bank_handoff()));
    click_named(&mut h, TAKE);
    click_named(&mut h, "Skip");
    let answers = handoff_answers(&h);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].3, json!({ "outcome": "skipped" }));
    let expired = RemoteCallError::new("http_error", "Closed.").with_status(409).with_remote_code("handoff_expired");
    answer(&mut h, |view| view.on_handoff_answer(BANK_WAIT, Err(expired)));
    assert!(all_text(&h).contains("That card was already answered or closed."));
    assert!(!has_role_name(&h, "group", "Planner needs you"));
    // A Resume asks the same step again, under the same wait id.
    emit(&mut h, "handoff", json!({ "handoff": null }));
    emit(&mut h, "handoff", json!({ "handoff": bank_handoff() }));
    assert!(has_role_name(&h, "group", "Planner needs you"), "the card asked again can be answered here");
}

/// ts: a lost hand-off answer is resent under its key
#[test]
fn a_lost_hand_off_answer_is_resent_under_its_key() {
    let mut h = mount(handoff_host(), &running_with_handoff(&bank_handoff()));
    click_named(&mut h, TAKE);
    click_named(&mut h, "I’m done");
    answer(&mut h, |view| view.on_handoff_answer(BANK_WAIT, Err(lost())));
    assert!(has_role_name(&h, "group", "Planner needs you"));
    click_named(&mut h, "I’m done");
    let answers = handoff_answers(&h);
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[0].0, answers[1].0, "the retry is the same request to the host");
    answer(&mut h, |view| view.on_handoff_answer(BANK_WAIT, Ok(())));
    assert!(!has_role_name(&h, "group", "Planner needs you"));
}

/// ts: while the card's answer is on its way, Pause finishing first keeps the card waiting and the composer sends no second answer
#[test]
fn while_the_cards_answer_is_on_its_way_pause_finishing_first_keeps_the_card_waiting_and_the_composer_sends_no_second_answer()
 {
    let mut h = mount(handoff_host(), &running_with_handoff(&bank_handoff()));
    click_named(&mut h, TAKE);
    click_named(&mut h, "I’m done");
    assert_eq!(handoff_answers(&h).len(), 1);
    click_named(&mut h, "More for Planner");
    click_item(&mut h, "Pause Bot");
    assert!(matches!(h.state().effects.last(), Some(RemoteBotChatEffect::BotPause { .. })));
    answer(&mut h, |view| view.on_pause_result(true, Ok(())));
    assert!(states(&h, "button", "I’m done").iter().any(|s| s == "disabled"), "the card waits for its own answer");
    set_text(&mut h, "rb-composer", "Finished on the website.");
    click_named(&mut h, "Send message");
    assert_eq!(handoff_answers(&h).len(), 1, "one card, one answer");
    assert_eq!(composer_text(&h), "Finished on the website.", "the note stays in the composer");
    answer(&mut h, |view| view.on_handoff_answer(BANK_WAIT, Ok(())));
    assert_eq!(handoff_answers(&h).len(), 1);
    assert!(!has_role_name(&h, "group", "Planner needs you"));
    assert_eq!(composer_text(&h), "Finished on the website.", "words typed since are not the answer's");
}

/// ts: a sign-in is finished on the Bot's own Mac: the card offers Finish there, then Skip, never Done
#[test]
fn a_sign_in_is_finished_on_the_bots_own_mac_the_card_offers_finish_there_then_skip_never_done() {
    let sign_in = json!({
        "waitId": "wait-sign-in", "kind": "sign_in", "action": "Sign in to github.com",
        "open": { "url": "https://github.com" },
    });
    let mut h = mount(handoff_host(), &running_with_handoff(&sign_in));
    assert!(has_role_name(&h, "group", "Planner needs you"));
    assert_eq!(card_buttons(&h, "rb-handoff-card"), ["Finish on Studio"]);
    assert!(subtree_text(&h, "rb-composer-readiness").contains("Finish signing in on Studio, or skip it."));
    click_named(&mut h, "Finish on Studio");
    let Some(RemoteBotChatEffect::HandoffOpenOnMac { item_id, idempotency_key, .. }) = h.state().effects.last() else {
        panic!("the host was asked to open it")
    };
    assert_eq!(item_id, "wait-sign-in");
    assert!(idempotency_key.len() >= 16);
    assert_eq!(card_buttons(&h, "rb-handoff-card"), ["Finish on Studio", "Skip"]);
    assert_eq!(handoff_answers(&h), []);
}

/// rust-only: a step on the Bot's own screen is finished there too, and can be marked done here
#[test]
fn a_step_on_the_bots_own_screen_is_finished_on_its_mac() {
    let mut handoff = bank_handoff();
    handoff["onMac"] = json!(true);
    let mut h = mount(handoff_host(), &running_with_handoff(&handoff));
    assert_eq!(card_buttons(&h, "rb-handoff-card"), ["Finish on Studio"]);
    assert!(all_text(&h).contains("This step is on Planner’s own screen on Studio."));
    click_named(&mut h, "Finish on Studio");
    answer(&mut h, |view| view.on_handoff_open(BANK_WAIT, Ok(true)));
    assert!(all_text(&h).contains("Finish this step on Studio."));
    assert_eq!(card_buttons(&h, "rb-handoff-card"), ["Finish on Studio", "Skip", "I’m done"]);
}

/// ts: a password-or-code card from another computer takes no note: no note box, and Done answers it bare
#[test]
fn a_password_or_code_card_from_another_computer_takes_no_note_no_note_box_and_done_answers_it_bare() {
    let mut handoff = bank_handoff();
    handoff["takesNote"] = json!(false);
    let mut h = mount(handoff_host(), &running_with_handoff(&handoff));
    assert!(has_role_name(&h, "group", "Planner needs you"));
    assert!(!has_role_name(&h, "textbox", "Add a note and send to mark it done"));
    assert!(!all_text(&h).contains("Planner reads any note you send"));
    assert!(subtree_text(&h, "rb-composer-readiness").contains(
        "Enter it yourself, then choose I’m done above. This card takes no note, so a password or code never reaches Planner."
    ));
    click_named(&mut h, TAKE);
    click_named(&mut h, "I’m done");
    let answers = handoff_answers(&h);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].3, json!({ "outcome": "done" }));
    assert_eq!(sends(&h), []);
}

/// ts: a paused Bot on another computer says so, blocks the composer, and Resume lifts the pause there
#[test]
fn a_paused_bot_on_another_computer_says_so_blocks_the_composer_and_resume_lifts_the_pause_there() {
    let mut h = mount(handoff_host(), &session(json!({})));
    click_named(&mut h, "More for Planner");
    click_item(&mut h, "Pause Bot");
    assert!(matches!(h.state().effects.last(), Some(RemoteBotChatEffect::BotPause { .. })));
    answer(&mut h, |view| view.on_pause_result(true, Ok(())));
    emit(&mut h, "state", json!({ "state": "paused", "interrupted": false }));
    assert!(has_role_name(&h, "group", "Planner is paused."));
    assert!(
        subtree_text(&h, "rb-composer-readiness").contains("Planner is paused."),
        "the composer says why it can't send"
    );
    click_named(&mut h, "Resume");
    let Some(RemoteBotChatEffect::BotUnpause { resource_id, idempotency_key, .. }) = h.state().effects.last() else {
        panic!("the pause is lifted there")
    };
    assert_eq!(resource_id, "bot_1");
    assert!(idempotency_key.len() >= 16);
    answer(&mut h, |view| view.on_pause_result(false, Ok(())));
    // The pause lifts onto the turn it cut short.
    emit(&mut h, "state", json!({ "state": "interrupted", "interrupted": true }));
    assert!(!has_role_name(&h, "group", "Planner is paused."));
    click_named(&mut h, "Resume");
    assert!(
        matches!(h.state().effects.last(), Some(RemoteBotChatEffect::BotResume { .. })),
        "the turn the pause cut short offers its own Resume"
    );
}

/// rust-only: Dismiss of an interrupted turn dismisses it, and a Bot whose access changed offers its settings instead
#[test]
fn an_interrupted_turn_is_dismissed_or_sends_the_person_to_its_access() {
    let interrupted = session(json!({ "state": "interrupted", "interrupted": true }));
    let mut h = mount(host(), &interrupted);
    click_named(&mut h, "Dismiss");
    assert!(matches!(h.state().effects.last(), Some(RemoteBotChatEffect::BotDismiss { .. })));
    assert!(states(&h, "button", "Resume").iter().any(|s| s == "disabled"), "one answer at a time");

    let blocked = session(json!({ "state": "interrupted", "interrupted": true, "blocked": "access_changed" }));
    let mut h = mount(host(), &blocked);
    assert!(!has_role_name(&h, "button", "Resume"));
    click_named(&mut h, "Open Settings");
    assert!(all_text(&h).contains("Review Planner's access on Studio."));
}

/// ts: a host that does not serve hand-offs to this Mac offers no Pause here
#[test]
fn a_host_that_does_not_serve_hand_offs_to_this_mac_offers_no_pause_here() {
    let h = mount(host(), &session(json!({})));
    assert!(!has_role_name(&h, "button", "More for Planner"));
}

/// ts: without the host's activity frames a busy Bot is not offered Queue, so a queued message never goes missing
#[test]
fn without_the_hosts_activity_frames_a_busy_bot_is_not_offered_queue_so_a_queued_message_never_goes_missing() {
    let mut view = host();
    view.host_capabilities.retain(|capability| capability != "bot:activity");
    let mut h = mount(view, &session(json!({})));
    emit(&mut h, "state", json!({ "state": "running", "interrupted": false }));
    set_text(&mut h, "rb-composer", "and Friday?");
    assert!(!has_role_name(&h, "button", "Queue message"));
    h.focus("rb-composer");
    h.press("Enter");
    h.settle();
    assert_eq!(sends(&h), [], "nothing is sent that this Mac could not show");
}

fn stops(h: &Harness<RemoteHarness>) -> usize {
    picked(h, |effect| matches!(effect, RemoteBotChatEffect::BotStop { .. }).then_some(())).len()
}

/// rust-only (`escapeStopsGeneration` at renderer/components/composer.tsx:3420): Escape ends the
/// reply from an empty box only, and not while a card waits for its answer.
#[test]
fn escape_in_an_empty_box_stops_a_paired_bots_reply() {
    let running = session(json!({ "state": "running" }));
    let mut h = mount(host(), &running);
    set_text(&mut h, "rb-composer", "and Friday?");
    h.focus("rb-composer");
    h.press("Escape");
    h.settle();
    assert_eq!(stops(&h), 0, "a box with words in it keeps the reply going");
    set_text(&mut h, "rb-composer", "");
    h.focus("rb-composer");
    h.press("Escape");
    h.settle();
    assert_eq!(stops(&h), 1);

    let mut h = mount(host(), &session(json!({})));
    h.focus("rb-composer");
    h.press("Escape");
    h.settle();
    assert_eq!(stops(&h), 0, "nothing runs");

    let mut h = mount(handoff_host(), &running_with_handoff(&bank_handoff()));
    h.focus("rb-composer");
    h.press("Escape");
    h.settle();
    assert_eq!(stops(&h), 0, "the card waits for its answer");
}

/// rust-only: a Bot its host cannot run takes no message, and says why
#[test]
fn a_bot_its_host_cannot_run_takes_no_message() {
    let unavailable = session(json!({ "state": "unavailable" }));
    let mut h = mount(host(), &unavailable);
    assert!(subtree_text(&h, "rb-composer-readiness").contains("Planner can’t take messages on Studio right now."));
    answer(&mut h, |view| {
        view.on_text(BotPaneText::Composer("hello".to_owned()));
        view.handle_action(RemoteBotChatAction::Send)
    });
    assert_eq!(sends(&h), []);
    assert_eq!(composer_text(&h), "hello");
}

/// ts: a host that was unpaired while its Bot was open says so, instead of blaming the Bot
#[test]
fn a_host_that_was_unpaired_while_its_bot_was_open_says_so_instead_of_blaming_the_bot() {
    let mut h = mount(host(), &session(json!({})));
    answer(&mut h, |view| {
        view.host_unpaired = true;
        view.on_stream(RemoteBotStream::Gone)
    });
    assert!(all_text(&h).contains("This device isn't paired anymore"));
    assert!(!all_text(&h).contains("Bot not found"));
}

const PIXEL: [u8; 8] = [0x89, b'P', b'N', b'G', 1, 2, 3, 4];

fn shared_image(id: &str) -> Value {
    json!({ "type": "shared_image", "id": id, "name": "dentist-map.png", "mimeType": "image/png", "size": PIXEL.len() })
}

/// `(resource, item)` of each image read.
fn image_reads(h: &Harness<RemoteHarness>) -> Vec<(String, String)> {
    picked(h, |effect| match effect {
        RemoteBotChatEffect::LoadImage { resource_id, item_id, .. } => Some((resource_id.clone(), item_id.clone())),
        _ => None,
    })
}

/// ts: an image a Bot on another computer shared draws here once its bytes are read from that computer
#[test]
fn an_image_a_bot_on_another_computer_shared_draws_here_once_its_bytes_are_read_from_that_computer() {
    let mut h = mount(host_with(&["bot:images"]), &with_entry(shared_image("img_1")));
    assert_eq!(image_reads(&h), [("bot_1".to_owned(), "img_1".to_owned())]);
    answer(&mut h, |view| view.on_image_result("img_1", Ok(("image/png".to_owned(), PIXEL.to_vec()))));
    assert!(h.by_role("img", "dentist-map.png").is_some());
    assert_eq!(h.state().view.images_loaded["img_1"], "data:image/png;base64,iVBORwECAwQ=");
}

/// ts: a shared image whose bytes cannot be read from the other computer says what it was instead
#[test]
fn a_shared_image_whose_bytes_cannot_be_read_from_the_other_computer_says_what_it_was_instead() {
    let mut h = mount(host_with(&["bot:images"]), &with_entry(shared_image("img_1")));
    let gone = RemoteCallError::new("not_found", "This image is no longer in the Bot's chat.").with_status(404);
    answer(&mut h, |view| view.on_image_result("img_1", Err(gone)));
    assert!(all_text(&h).contains("I shared an image: dentist-map.png. Open this chat on its computer to see it."));
    assert!(h.by_role("img", "dentist-map.png").is_none(), "no image drawn");
}

/// rust-only: an image that arrives while the chat is open is read too, an unreachable host is asked again, and bytes that are not the listed image are not drawn
#[test]
fn an_image_shared_while_the_chat_is_open_is_read_and_its_bytes_are_checked() {
    let mut h = mount(host_with(&["bot:images"]), &session(json!({})));
    emit(&mut h, "entry", json!({ "entry": shared_image("img_2") }));
    assert_eq!(image_reads(&h).len(), 1);
    answer(&mut h, |view| view.on_image_result("img_2", Err(failed("Studio isn't reachable."))));
    assert_eq!(image_reads(&h).len(), 2, "a host that could not be reached is asked again");
    answer(&mut h, |view| view.on_image_result("img_2", Ok(("image/png".to_owned(), vec![1, 2]))));
    assert!(h.by_role("img", "dentist-map.png").is_none());
    assert!(all_text(&h).contains("I shared an image: dentist-map.png."));
    assert_eq!(image_reads(&h).len(), 2);
}

fn trip_plan(status: &str) -> Value {
    json!({
        "planId": "plan-1", "status": status, "title": "Book the Lisbon trip",
        "why": "You asked for flights and a hotel.",
        "steps": [{ "text": "Find flights", "status": "pending" }, { "text": "Hold a hotel", "status": "pending" }],
        "items": [{ "line": "Gmail · send (up to 3)", "details": ["Send email"], "used": 0, "max": 3 }],
    })
}

fn docs_access() -> Value {
    json!({
        "waitId": "wait-docs", "target": "folder", "label": "Documents", "place": "~/Documents",
        "why": "To read your passport scan.", "choices": ["once", "always", "not_now"],
    })
}

/// `(resource, item, body)` of each plan answer.
fn plan_answers(h: &Harness<RemoteHarness>) -> Vec<(String, String, Value)> {
    picked(h, |effect| match effect {
        RemoteBotChatEffect::RespondPlan { resource_id, item_id, body, .. } => {
            Some((resource_id.clone(), item_id.clone(), body.clone()))
        }
        _ => None,
    })
}

fn access_answers(h: &Harness<RemoteHarness>) -> Vec<(String, Value)> {
    picked(h, |effect| match effect {
        RemoteBotChatEffect::AnswerAccess { item_id, body, .. } => Some((item_id.clone(), body.clone())),
        _ => None,
    })
}

/// ts: a Bot on another computer waiting on a folder and a plan shows both cards here, and each answers there by its own id
#[test]
fn a_bot_on_another_computer_waiting_on_a_folder_and_a_plan_shows_both_cards_here_and_each_answers_there_by_its_own_id()
{
    let waiting = session(json!({ "state": "running", "accessRequest": docs_access(), "plan": trip_plan("pending") }));
    let mut h = mount(cards_host(), &waiting);
    // Two things wait, one card at a time; the composer can't skip past the plan.
    assert!(all_text(&h).contains("1 of 2"));
    assert!(all_text(&h).contains("Answer the plan under Needs you, then send a message."));
    click_named(&mut h, "Allow once");
    assert_eq!(access_answers(&h), [("wait-docs".to_owned(), json!({ "choice": "once" }))]);
    answer(&mut h, |view| view.on_access_answer("wait-docs", Ok(())));
    // Answered: the plan is what's left.
    assert!(all_text(&h).contains("Approve this plan?"));
    assert!(all_text(&h).contains("Book the Lisbon trip"));
    click_named(&mut h, "Allow once");
    let approved = ("bot_1".to_owned(), "plan-1".to_owned(), json!({ "decision": "approve" }));
    assert_eq!(plan_answers(&h), [approved]);
    answer(&mut h, |view| view.on_plan_answer("plan-1", "approve", Ok(())));
    assert!(!all_text(&h).contains("Approve this plan?"));
    // The host's next frame carries the approved plan: its checklist shows in the chat, with Stop.
    emit(&mut h, "access_request", json!({ "accessRequest": null }));
    emit(&mut h, "plan", json!({ "plan": trip_plan("active") }));
    click_named(&mut h, "Stop plan");
    let bodies: Vec<Value> = plan_answers(&h).into_iter().map(|(_, _, body)| body).collect();
    assert_eq!(bodies, [json!({ "decision": "approve" }), json!({ "decision": "stop" })]);
}

/// rust-only: an approved plan the host sends before its answer's reply still shows
#[test]
fn an_approved_plan_that_arrives_before_the_answers_reply_still_shows() {
    let mut h = mount(cards_host(), &session(json!({ "state": "running", "plan": trip_plan("pending") })));
    click_named(&mut h, "Allow once");
    emit(&mut h, "plan", json!({ "plan": trip_plan("active") }));
    answer(&mut h, |view| view.on_plan_answer("plan-1", "approve", Ok(())));
    assert!(has_role_name(&h, "button", "Stop plan"));
}

/// rust-only: a folder can be allowed for good from the card's menu
#[test]
fn a_folder_can_be_allowed_for_good() {
    let waiting = session(json!({ "state": "running", "accessRequest": docs_access() }));
    let mut h = mount(cards_host(), &waiting);
    click_named(&mut h, "More ways to allow");
    click_item(&mut h, "Always for this folder");
    assert_eq!(access_answers(&h), [("wait-docs".to_owned(), json!({ "choice": "always" }))]);
}

/// ts: a plan already answered on the other computer says so on the card instead of failing quietly
#[test]
fn a_plan_already_answered_on_the_other_computer_says_so_on_the_card_instead_of_failing_quietly() {
    let mut h = mount(cards_host(), &session(json!({ "plan": trip_plan("pending") })));
    click_named(&mut h, "Allow once");
    let expired = RemoteCallError::new("http_error", "This plan is no longer waiting.")
        .with_status(409)
        .with_remote_code("plan_expired");
    answer(&mut h, |view| view.on_plan_answer("plan-1", "approve", Err(expired)));
    assert!(subtree_text(&h, "rb-plan-card").contains("This plan is no longer waiting."));
}

const PROPOSAL: &str = "4b1f8a52-7f0e-4b8e-9d55-3f2c1a6b7e10";

fn morning_brief() -> Value {
    json!({
        "type": "routine_proposal", "id": "rp-entry", "proposalId": PROPOSAL, "name": "Morning brief",
        "prompt": "Summarize my day.", "label": "Weekdays at 8:00 AM", "status": "pending",
    })
}

fn proposal_answers(h: &Harness<RemoteHarness>) -> Vec<(String, Value)> {
    picked(h, |effect| match effect {
        RemoteBotChatEffect::RespondProposal { item_id, body, .. } => Some((item_id.clone(), body.clone())),
        _ => None,
    })
}

/// ts: a routine a Bot on another computer suggested is added there, and a memory line says where to open it
#[test]
fn a_routine_a_bot_on_another_computer_suggested_is_added_there_and_a_memory_line_says_where_to_open_it() {
    let mut session = with_entry(json!({ "type": "memory_update", "id": "mem-1" }));
    session["entries"].as_array_mut().unwrap().push(morning_brief());
    let mut h = mount(cards_host(), &session);
    assert!(has_role_name(&h, "group", "Routine suggestion: Morning brief"));
    assert!(all_text(&h).contains("Weekdays at 8:00 AM"));
    click_named(&mut h, "Add");
    assert_eq!(proposal_answers(&h), [(PROPOSAL.to_owned(), json!({ "decision": "accept" }))]);
    let added = Ok(("accepted".to_owned(), Some("routine-9".to_owned())));
    answer(&mut h, |view| view.on_proposal_answer(PROPOSAL, added));
    assert!(all_text(&h).contains("Added Morning brief · Weekdays at 8:00 AM"));
    click_named(&mut h, "Memory updated. Open Memory");
    assert!(all_text(&h).contains("Open Planner’s memory on Studio."));
}

/// ts: Not now on a routine a Bot on another computer suggested doesn't ask why, since that computer can't record a reason
#[test]
fn not_now_on_a_routine_a_bot_on_another_computer_suggested_doesnt_ask_why_since_that_computer_cant_record_a_reason() {
    let mut h = mount(cards_host(), &with_entry(morning_brief()));
    click_named(&mut h, "Not now");
    assert_eq!(proposal_answers(&h), [(PROPOSAL.to_owned(), json!({ "decision": "dismiss" }))]);
    answer(&mut h, |view| view.on_proposal_answer(PROPOSAL, Ok(("dismissed".to_owned(), None))));
    assert!(all_text(&h).contains("Not added: Morning brief"));
    assert!(super::role_names(&h, "button").iter().all(|name| !name.starts_with("Why not")));
    assert!(!all_text(&h).contains("Noted, thanks"));
}

/// ts: a message sent to a Bot on another computer shows at once, before that computer has it
#[test]
fn a_message_sent_to_a_bot_on_another_computer_shows_at_once_before_that_computer_has_it() {
    let mut h = mount(host(), &session(json!({})));
    let shown = |h: &Harness<RemoteHarness>| all_text(h).matches("Move the dentist to Friday").count();
    set_text(&mut h, "rb-composer", "Move the dentist to Friday");
    click_named(&mut h, "Send message");
    assert_eq!(shown(&h), 1);
    let key = sends(&h)[0].0.clone();
    answer(&mut h, |view| view.on_send_result(&key, Ok(())));
    assert_eq!(shown(&h), 1, "an accepted send stays until its entry shows");
    emit(&mut h, "entry", json!({ "entry": message("m3", "user", "Move the dentist to Friday") }));
    assert_eq!(shown(&h), 1);
    assert!(h.by_key(&format!("rb-pending-send-{key}")).is_none());
}

/// ts: a send the other computer refuses takes its echo away and keeps the draft
#[test]
fn a_send_the_other_computer_refuses_takes_its_echo_away_and_keeps_the_draft() {
    let mut h = mount(host(), &session(json!({})));
    set_text(&mut h, "rb-composer", "Move the dentist to Friday");
    click_named(&mut h, "Send message");
    let key = sends(&h)[0].0.clone();
    answer(&mut h, |view| view.on_send_result(&key, Err(failed("Studio is busy."))));
    assert_eq!(composer_text(&h), "Move the dentist to Friday");
    assert!(h.by_key(&format!("rb-pending-send-{key}")).is_none());
    assert!(all_text(&h).contains("Studio is busy."));
}

/// rust-only: photos go up one at a time before the message, and a refused message gives words and photos back
#[test]
fn photos_go_up_before_the_message_and_come_back_if_it_is_refused() {
    let mut view = host();
    view.host_features.push("bot-attachments-v1".to_owned());
    let mut h = mount(view, &session(json!({})));
    let photo = |name: &str| RemoteBotAttachment {
        name: name.to_owned(),
        mime_type: "image/png".to_owned(),
        kind: "image".to_owned(),
        data: "iVBORw==".to_owned(),
    };
    h.update(|s, _| s.view.attachments = vec![photo("a.png"), photo("b.png")]);
    h.settle();
    set_text(&mut h, "rb-composer", "Which one?");
    click_named(&mut h, "Send message");
    for (name, id) in [("a.png", "att-1"), ("b.png", "att-2")] {
        assert_eq!(sends(&h), [], "the message waits for its photos");
        let Some(RemoteBotChatEffect::UploadAttachment { send_key, body, .. }) = h.state().effects.last().cloned()
        else {
            panic!("{name} goes up")
        };
        assert_eq!(body, json!({ "name": name, "mimeType": "image/png", "kind": "image", "data": "iVBORw==" }));
        answer(&mut h, |view| view.on_photo_uploaded(&send_key, Ok(Some(id.to_owned()))));
    }
    let sent = sends(&h);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].2, json!({ "text": "Which one?", "attachmentIds": ["att-1", "att-2"] }));
    assert!(h.state().view.attachments.is_empty());
    answer(&mut h, |view| view.on_send_result(&sent[0].0, Err(lost())));
    assert_eq!(composer_text(&h), "Which one?");
    assert_eq!(h.state().view.attachments, [photo("a.png"), photo("b.png")]);
    click_named(&mut h, "Send message");
    assert_eq!(sends(&h)[1], sent[0], "the same message replays whole, its photos not sent twice");
}

/// rust-only: a host too old for photos is told apart, and nothing is sent without them
#[test]
fn a_photo_for_a_host_too_old_for_photos_stays_in_the_composer() {
    let mut h = mount(host(), &session(json!({})));
    let photo = RemoteBotAttachment {
        name: "a.png".to_owned(),
        mime_type: "image/png".to_owned(),
        kind: "image".to_owned(),
        data: "iVBORw==".to_owned(),
    };
    h.update(|s, _| s.view.attachments = vec![photo]);
    h.settle();
    click_named(&mut h, "Send message");
    assert_eq!(sends(&h), []);
    assert_eq!(h.state().view.attachments.len(), 1);
    assert!(all_text(&h).contains("Update Aiden on Studio to send photos to Planner."));
}

/// ts: a message waiting for a Bot on another computer can be taken back from here, and an older computer says it can't
#[test]
fn a_message_waiting_for_a_bot_on_another_computer_can_be_taken_back_from_here_and_an_older_computer_says_it_cant() {
    let waiting = session(json!({
        "state": "running", "activity": { "phase": "working", "startedAt": 1 },
        "queued": [{ "submissionId": "s9", "mode": "queue", "text": "and Friday?" }],
    }));
    let mut h = mount(cards_host(), &waiting);
    let remove = "Remove queued message: and Friday?";
    click_named(&mut h, remove);
    let Some(RemoteBotChatEffect::WithdrawQueued { resource_id, item_id, body, idempotency_key, .. }) =
        h.state().effects.last()
    else {
        panic!("the host is asked to take it back")
    };
    assert_eq!((resource_id.as_str(), item_id.as_str(), body), ("bot_1", "s9", &json!({})));
    assert!(!idempotency_key.is_empty());
    answer(&mut h, |view| view.on_withdraw_result("s9", Ok("started".to_owned())));
    assert!(all_text(&h).contains("That message already started, so it stays."));
    // The row stays until the host's projection removes it; an older host answers 404.
    click_named(&mut h, remove);
    answer(&mut h, |view| view.on_withdraw_result("s9", Err(failed("No such route.").with_status(404))));
    assert!(all_text(&h).contains("Update Aiden on Studio to remove a waiting message from here."));
}

/// The last page asked for: its request and where it ends.
fn asked_page(h: &Harness<RemoteHarness>) -> (u64, String) {
    let pages = picked(h, |effect| match effect {
        RemoteBotChatEffect::LoadOlder { request, before, .. } => Some((*request, before.clone())),
        _ => None,
    });
    pages.last().expect("a page was asked for").clone()
}

/// ts: earlier messages of a Bot on another computer load a page at a time above the chat
#[test]
fn earlier_messages_of_a_bot_on_another_computer_load_a_page_at_a_time_above_the_chat() {
    let mut h = mount(cards_host(), &session(json!({ "hasOlder": true })));
    assert!(!all_text(&h).contains("Morning! Coffee first?"));
    click_named(&mut h, "Load older messages");
    let (request, before) = asked_page(&h);
    assert_eq!(before, "m1", "the page ends where the chat began");
    let page = json!({
        "botId": "bot_1", "epoch": "e1", "hasOlder": false,
        "entries": [message("m0", "assistant", "Morning! Coffee first?")],
    });
    answer(&mut h, |view| view.on_older(request, Ok(RemoteBotSessionEntriesPage::from_wire(&page).unwrap())));
    let text = all_text(&h);
    let place = |words: &str| text.find(words).unwrap_or_else(|| panic!("no {words:?}"));
    assert!(place("Morning! Coffee first?") < place("What is on today?"));
    assert!(!has_role_name(&h, "button", "Load older messages"), "nothing older is left");
}

/// ts: a computer too old to page back says where the older messages are
#[test]
fn a_computer_too_old_to_page_back_says_where_the_older_messages_are() {
    let mut h = mount(cards_host(), &session(json!({ "hasOlder": true })));
    click_named(&mut h, "Load older messages");
    let (request, _) = asked_page(&h);
    answer(&mut h, |view| view.on_older(request, Err(failed("No such route.").with_status(404))));
    assert!(all_text(&h).contains("Older messages are on Studio. Update Aiden there to see them here."));
    assert!(!has_role_name(&h, "button", "Load older messages"));
}

/// ts: a paired Mac's Bot's dot clears only once its chat shows the new reply
#[test]
fn a_paired_macs_bots_dot_clears_only_once_its_chat_shows_the_new_reply() {
    let reply_at = 1_795_510_800_000_i64; // 2026-11-24T09:00:00.000Z
    let shown_before = 1_795_507_200_000_i64; // 2026-11-24T08:00:00.000Z
    let stored = r#"{"version":2,"hostSince":{"host_a":1795507200000},"seenReplyAt":{}}"#;
    let at = |id: &str, role: &str, text: &str, time: &str| {
        let mut entry = message(id, role, text);
        entry["createdAt"] = json!(format!("2026-11-24T{time}:00.000Z"));
        entry
    };
    for shows in [false, true] {
        let mut entries = vec![
            at("m1", "user", "What is on today?", "07:59"),
            at("m2", "assistant", "Two meetings and a dentist.", "08:00"),
        ];
        if shows {
            entries.push(at("m3", "assistant", "The dentist moved to Friday.", "09:00"));
        }
        let mut view = host();
        view.seen = RemoteBotSeen::parse(Some(stored));
        view.feed_last_reply_at = Some(reply_at);
        let h = mount(view, &session(json!({ "entries": entries })));
        let expected = if shows { reply_at } else { shown_before };
        // What the host stores, and what the list then reads.
        let marked = picked(&h, |effect| match effect {
            RemoteBotChatEffect::MarkSeen { key, reply_at } => Some((key.clone(), *reply_at)),
            _ => None,
        });
        assert_eq!(marked, [("host_a/bot_1".to_owned(), expected)]);
        let seen = RemoteBotSeen::parse(Some(&h.state().view.seen.serialize()));
        assert_eq!(seen.unread("host_a", "bot_1", Some(reply_at)), !shows);
    }
    assert_eq!(remote_bot_shown_reply_at(&[], Some(reply_at)), None);
}

/// rust-only: a reply that arrives while the chat is open is seen too
#[test]
fn a_reply_that_arrives_while_the_chat_is_open_is_seen() {
    let reply_at = 1_795_510_800_000_i64;
    let mut h = mount(host(), &session(json!({})));
    let mut entry = message("m3", "assistant", "The dentist moved to Friday.");
    entry["createdAt"] = json!("2026-11-24T09:00:00.000Z");
    emit(&mut h, "entry", json!({ "entry": entry }));
    let marked = RemoteBotChatEffect::MarkSeen { key: "host_a/bot_1".to_owned(), reply_at };
    assert_eq!(h.state().effects.last(), Some(&marked));
}

/// rust-only: the status line names the app in use, and says the Bot is still going after two minutes
#[test]
fn the_status_line_names_the_app_and_says_the_bot_is_still_going() {
    let working = session(json!({
        "state": "running", "activity": { "phase": "app", "startedAt": 1_000, "app": "Gmail" },
    }));
    let mut h = mount(host(), &working);
    assert!(has_role_name(&h, "group", "Using Gmail"));
    assert!(!all_text(&h).contains("Still going."));
    h.update(|s, _| s.view.tick(1_000 + 120_000));
    h.settle();
    assert!(all_text(&h).contains("Still going. I'll message you when it's done."));
    let mut edits = BotChatPaneEdits { composer: TextEdit::new("stale"), ..BotChatPaneEdits::default() };
    h.state().view.sync_edits(&mut edits);
    assert_eq!(edits.composer.text, "", "the fields hold what the chat holds");
}

/// rust-only: paired Bot chat supports find bar, attach control, photo-capability notice,
/// tool-activity setting, and header avatar + Markdown rendering hooks.
#[test]
fn paired_bot_chat_supports_find_bar_attach_photo_notice_tool_activity_and_render_hooks() {
    use aiden_feature_bots_pages::remote_bot_chat_view::{RemoteBotChatViewHooks, remote_bot_chat_view_with_hooks};
    use rune::{el, text};

    fn view_fn_hooks(s: &RemoteHarness, _: &mut Cx<RemoteHarness>) -> El {
        let (p, t, _) = kit();
        let hooks = RemoteBotChatViewHooks {
            render_avatar: Some(Rc::new(|_| el().key("custom-avatar").child(text("AVATAR-SLOT")))),
            render_markdown: Some(Rc::new(|key, body, _, _| {
                el().key(format!("custom-md-{key}")).child(text(format!("MD:{body}")))
            })),
        };
        remote_bot_chat_view_with_hooks(
            &s.view,
            &s.edits,
            |st: &mut RemoteHarness| &mut st.edits,
            &hooks,
            Rc::new(|st: &mut RemoteHarness, action: RemoteBotChatAction| {
                let effects = st.view.dispatch(action, &mut st.edits);
                st.effects.extend(effects);
            }),
            Rc::new(|st: &mut RemoteHarness, text: BotPaneText| st.view.on_text(text)),
            &p,
            &t,
        )
    }

    let entries = json!([
        message("m1", "user", "Check the dentist schedule"),
        message("m2", "assistant", "**Dentist** is at 3pm. Also dentist follow-up."),
    ]);

    let mut view = host();
    view.bot_name = "Chief".to_owned();
    view.show_tool_activity_setting = Some(false);
    view.host_features.push("bot-attachments-v1".to_owned());
    let effects = view.begin();
    let mut h = mount_with(RemoteHarness { view, edits: BotChatPaneEdits::default(), effects }, view_fn_hooks);
    h.settle();
    answer(&mut h, |view| view.on_subscribed(Ok(("sub_1".to_owned(), RemoteBotStream::Streaming))));
    let req = last_read(&h);
    let running = session(json!({
        "state": "running",
        "activity": { "phase": "app", "startedAt": 1_000, "app": "Calendar" },
        "entries": entries,
    }));
    answer(&mut h, |view| view.on_read(req, Ok(wire(&running))));

    // Inject a completed tool step into the mapped snapshot entries to verify `activity_level()`
    // hides recap rows when `show_tool_activity_setting = Some(false)` and shows them when `true`,
    // while status line wording stays `Follows` ("Using Calendar") independently of the toggle.
    h.update(|s, _| {
        if let Some(view) = s.view.follower.view.as_mut() {
            view.snapshot.entries.insert(
                1,
                aiden_feature_bots_pages::turns::BotTranscriptEntry::Assistant {
                    id: "step-call".to_owned(),
                    text: String::new(),
                    tool_calls: vec![aiden_feature_bots_pages::activity_steps::BotTranscriptToolCall {
                        id: "tc-1".to_owned(),
                        name: "calendar_list_events".to_owned(),
                        kind: aiden_feature_bots_pages::activity_steps::BotToolPhase::App,
                        label: "Checked Calendar".to_owned(),
                        detail: None,
                        app: Some("Calendar".to_owned()),
                    }],
                    stop_reason: Some("toolUse".to_owned()),
                    at: Some(1_000),
                },
            );
            view.snapshot.entries.insert(
                2,
                aiden_feature_bots_pages::turns::BotTranscriptEntry::ToolResult {
                    id: "step-res".to_owned(),
                    tool_call_id: "tc-1".to_owned(),
                    tool_name: "calendar_list_events".to_owned(),
                    is_error: false,
                    status: aiden_feature_bots_pages::activity_steps::BotToolResultStatus::Ok,
                    at: Some(1_200),
                },
            );
        }
    });
    h.settle();

    assert!(h.by_key("custom-avatar").is_some(), "header avatar hook mounts in rb-header-avatar");
    assert!(all_text(&h).contains("MD:**Dentist** is at 3pm."), "assistant message uses Markdown hook");
    assert!(h.by_key("rb-tool-activity").is_none(), "no invented rb-tool-activity element");
    assert!(h.by_key("rb-recap-m1:recap").is_none(), "recap row hidden when show_tool_activity_setting is false");
    assert!(
        has_role_name(&h, "group", "Using Calendar"),
        "status line wording defaults to Follows independently of showToolActivity: {}",
        all_text(&h)
    );

    // Enabling show_tool_activity_setting shows recap rows while keeping status line wording.
    h.update(|s, _| s.view.show_tool_activity_setting = Some(true));
    h.settle();
    assert!(h.by_key("rb-recap-m1:recap").is_some(), "recap row shown when setting is true");
    assert!(has_role_name(&h, "group", "Using Calendar"), "detailed mode keeps Using Calendar in status line");

    // Find bar opens on ⌘F, focuses input, counts every occurrence across rows ("1 of 3"),
    // steps via Enter/Shift+Enter/⌘G/⇧⌘G, refreshes on streaming updates, and Esc restores focus.
    h.focus("remote-bot-chat-view");
    h.press("Meta+f");
    h.settle();
    assert!(h.by_key("rb-find-bar").is_some(), "find bar opens on Meta+f");
    assert_eq!(h.focused().as_deref(), Some("rb-find-input"), "opening find focuses search input");
    set_text(&mut h, "rb-find-input", "dentist");
    assert!(all_text(&h).contains("1 of 3"), "counts all 3 occurrences across 2 rows: {}", all_text(&h));
    h.press("Enter");
    h.settle();
    assert!(all_text(&h).contains("2 of 3"), "Enter advances to second occurrence");
    h.press("Meta+g");
    h.settle();
    assert!(all_text(&h).contains("3 of 3"), "Meta+g advances to third occurrence");
    h.press("Shift+Enter");
    h.settle();
    assert!(all_text(&h).contains("2 of 3"), "Shift+Enter steps back");
    h.press("Shift+Meta+g");
    h.settle();
    assert!(all_text(&h).contains("1 of 3"), "Shift+Meta+g steps back");

    // Streaming a new partial containing another match updates the live Find count.
    emit(&mut h, "partial", json!({ "text": "Reminder: dentist office closes at 5pm." }));
    assert!(all_text(&h).contains("1 of 4"), "streaming update refreshes match count: {}", all_text(&h));

    // Escape closes Find and returns focus to the prior element.
    h.press("Escape");
    h.settle();
    assert!(h.by_key("rb-find-bar").is_none(), "Escape closes find bar");
    assert_eq!(h.focused().as_deref(), Some("remote-bot-chat-view"), "Escape restores focus");

    // Attach button emits PickAttachments, staged photo renders a removable chip.
    click_named(&mut h, "Attach files");
    assert!(
        h.state()
            .effects
            .iter()
            .any(|fx| matches!(fx, RemoteBotChatEffect::PickAttachments { host_id, bot_id } if host_id == "host_a" && bot_id == "bot_1")),
        "Attach button requests file picker"
    );
    h.update(|s, _| {
        s.view.add_attachments(vec![RemoteBotAttachment {
            name: "receipt.png".to_owned(),
            mime_type: "image/png".to_owned(),
            kind: "image".to_owned(),
            data: "AAAA".to_owned(),
        }]);
    });
    h.settle();
    assert!(all_text(&h).contains("receipt.png"), "staged photo chip rendered");
    click_named(&mut h, "Remove receipt.png");
    assert!(!all_text(&h).contains("receipt.png"), "staged photo removed");

    // Staging enforces the 10-photo protocol limit and 16 MiB inline-byte cap before uploading.
    h.update(|s, _| {
        let eleven: Vec<RemoteBotAttachment> = (0..11)
            .map(|i| RemoteBotAttachment {
                name: format!("pic-{i}.png"),
                mime_type: "image/png".to_owned(),
                kind: "image".to_owned(),
                data: "AAAA".to_owned(),
            })
            .collect();
        s.view.add_attachments(eleven);
    });
    h.settle();
    assert_eq!(h.state().view.attachments.len(), 10, "11th photo refused at staging");
    assert!(all_text(&h).contains("up to 10 photos"), "10-photo limit toast shown: {}", all_text(&h));
    h.update(|s, _| {
        s.view.attachments.clear();
        s.view.toasts.clear();
        s.view.add_attachments(vec![RemoteBotAttachment {
            name: "huge.txt".to_owned(),
            mime_type: "text/plain".to_owned(),
            kind: "text".to_owned(),
            data: "x".repeat(16 * 1024 * 1024 + 1),
        }]);
    });
    h.settle();
    assert!(h.state().view.attachments.is_empty(), "oversized file refused at staging");
    assert!(all_text(&h).contains("16 MB"), "16 MiB limit toast shown: {}", all_text(&h));

    // Cumulative 16 MiB budget across all staged attachments: two 9 MiB text files refuse the 2nd.
    h.update(|s, _| {
        s.view.attachments.clear();
        s.view.toasts.clear();
        let nine_mib = "a".repeat(9 * 1024 * 1024);
        s.view.add_attachments(vec![
            RemoteBotAttachment {
                name: "part1.txt".to_owned(),
                mime_type: "text/plain".to_owned(),
                kind: "text".to_owned(),
                data: nine_mib.clone(),
            },
            RemoteBotAttachment {
                name: "part2.txt".to_owned(),
                mime_type: "text/plain".to_owned(),
                kind: "text".to_owned(),
                data: nine_mib,
            },
        ]);
    });
    h.settle();
    assert_eq!(h.state().view.attachments.len(), 1, "second 9 MiB text file refused by cumulative 16 MiB cap");
    assert_eq!(h.state().view.attachments[0].name, "part1.txt");
    assert!(all_text(&h).contains("16 MB"), "cumulative 16 MiB toast shown: {}", all_text(&h));

    // Cumulative 16 MiB budget across staged photos: three 8 MiB photos accept 2 (16 MiB) and refuse the 3rd.
    h.update(|s, _| {
        s.view.attachments.clear();
        s.view.toasts.clear();
        // 8 MiB decoded == (8 * 1024 * 1024 / 3) * 4 base64 chars (~11,184,812 chars, padded to 4-byte boundary).
        let eight_mib_b64 = "A".repeat(((8 * 1024 * 1024) / 3) * 4);
        s.view.add_attachments(
            (0..3)
                .map(|i| RemoteBotAttachment {
                    name: format!("big-{i}.png"),
                    mime_type: "image/png".to_owned(),
                    kind: "image".to_owned(),
                    data: eight_mib_b64.clone(),
                })
                .collect(),
        );
    });
    h.settle();
    assert_eq!(h.state().view.attachments.len(), 2, "third 8 MiB photo refused by cumulative 16 MiB cap");
    assert!(all_text(&h).contains("16 MB"), "cumulative photo 16 MiB toast shown: {}", all_text(&h));

    // `send_draft` also enforces the cumulative 16 MiB budget if staged attachments exceed it.
    let effects_before = h.state().effects.len();
    h.update(|s, _| {
        s.view.attachments.clear();
        s.view.toasts.clear();
        let nine_mib = "b".repeat(9 * 1024 * 1024);
        s.view.attachments.push(RemoteBotAttachment {
            name: "s1.txt".to_owned(),
            mime_type: "text/plain".to_owned(),
            kind: "text".to_owned(),
            data: nine_mib.clone(),
        });
        s.view.attachments.push(RemoteBotAttachment {
            name: "s2.txt".to_owned(),
            mime_type: "text/plain".to_owned(),
            kind: "text".to_owned(),
            data: nine_mib,
        });
        let fx = s.view.dispatch(RemoteBotChatAction::Send, &mut s.edits);
        s.effects.extend(fx);
    });
    h.settle();
    assert_eq!(h.state().effects.len(), effects_before, "oversized aggregate send emits no upload/send effect");
    assert!(all_text(&h).contains("16 MB"), "send_draft enforces cumulative 16 MiB cap: {}", all_text(&h));
    h.update(|s, _| s.view.attachments.clear());

    // Older host without `bot-attachments-v1` shows NO unconditional notice, and emits the exact
    // Update Aiden toast only when the person tries to attach/send a photo.
    h.update(|s, _| {
        s.view.toasts.clear();
        s.view.host_features.retain(|f| f != "bot-attachments-v1");
    });
    h.settle();
    assert!(h.by_key("rb-photos-notice").is_none(), "no unconditional photo notice on idle composer");
    assert!(
        !all_text(&h).contains("Update Aiden on Studio to send photos to Chief."),
        "no photo warning before user tries to attach a photo"
    );
    h.update(|s, _| {
        s.view.add_attachments(vec![RemoteBotAttachment {
            name: "photo.png".to_owned(),
            mime_type: "image/png".to_owned(),
            kind: "image".to_owned(),
            data: "AAAA".to_owned(),
        }]);
    });
    h.settle();
    assert!(
        all_text(&h).contains("Update Aiden on Studio to send photos to Chief."),
        "action-triggered photo notice shown: {}",
        all_text(&h)
    );
}
