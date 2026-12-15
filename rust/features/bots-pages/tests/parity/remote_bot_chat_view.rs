//! port-of: renderer/main/remote-bot-chat-view.test.tsx

use std::rc::Rc;

use aiden_feature_bots_pages::remote_bot_chat_view::{
    RemoteBotChatAction, RemoteBotChatEffect, RemoteBotChatViewState, RemoteBotSeen, remote_bot_chat_view,
    remote_bot_shown_reply_at,
};
use aiden_feature_bots_pages::remote_bot_session::{
    RemoteBotAccessRequest, RemoteBotActivity, RemoteBotApproval, RemoteBotEventKind, RemoteBotHandoff, RemoteBotPlan,
    RemoteBotPlanItem, RemoteBotPlanStep, RemoteBotQueuedMessage, RemoteBotSessionEntriesPage, RemoteBotSessionEntry,
    RemoteBotSessionEvent, RemoteBotSessionWire,
};
use aiden_rune_test::Harness;
use rune::{Cx, El, TextEdit};

use super::{all_text, field, has_role_name, kit, mount_with, set_text, states};

struct RemoteHarness {
    view: RemoteBotChatViewState,
    edit: TextEdit,
    effects: Vec<RemoteBotChatEffect>,
}

impl RemoteHarness {
    fn dispatch(&mut self, action: RemoteBotChatAction) {
        let effects = self.view.dispatch(action, &mut self.edit);
        self.effects.extend(effects);
    }
}

fn view_fn(s: &RemoteHarness, _: &mut Cx<RemoteHarness>) -> El {
    let (p, t, _) = kit();
    remote_bot_chat_view(
        &s.view,
        &s.edit,
        |st: &mut RemoteHarness| &mut st.edit,
        Rc::new(|st: &mut RemoteHarness, action: RemoteBotChatAction| st.dispatch(action)),
        Rc::new(|st: &mut RemoteHarness, text: String| st.view.draft = text),
        &p,
        &t,
    )
}

fn host() -> RemoteBotChatViewState {
    RemoteBotChatViewState {
        host_id: "host_a".to_owned(),
        host_name: "Studio".to_owned(),
        bot_id: "bot_1".to_owned(),
        bot_name: "Planner".to_owned(),
        host_features: vec!["bot-durable-session-v1".to_owned(), "bot-activity-v1".to_owned()],
        host_capabilities: vec![
            "chat:read".to_owned(),
            "chat:write".to_owned(),
            "bot:read".to_owned(),
            "bot:write".to_owned(),
            "bot:activity".to_owned(),
            "approval:respond".to_owned(),
        ],
        stream: "streaming".to_owned(),
        seen_key: "host_a/bot_1".to_owned(),
        ..Default::default()
    }
}

fn msg(id: &str, role: &str, text: &str) -> RemoteBotSessionEntry {
    RemoteBotSessionEntry::Message {
        id: id.to_owned(),
        role: role.to_owned(),
        text: text.to_owned(),
        label: None,
        interrupted: false,
        created_at: None,
    }
}

fn session_wire() -> RemoteBotSessionWire {
    RemoteBotSessionWire {
        bot_id: "bot_1".to_owned(),
        epoch: "e1".to_owned(),
        seq: 3,
        state: "idle".to_owned(),
        entries: vec![msg("m1", "user", "What is on today?"), msg("m2", "assistant", "Two meetings and a dentist.")],
        partial: None,
        has_older: false,
        approval: None,
        handoff: None,
        access_request: None,
        plan: None,
        activity: None,
        queued: Vec::new(),
        question: None,
    }
}

fn mount_wire(mut view: RemoteBotChatViewState, wire: RemoteBotSessionWire) -> Harness<RemoteHarness> {
    view.on_snapshot(wire);
    mount_state(view)
}

fn mount_state(mut view: RemoteBotChatViewState) -> Harness<RemoteHarness> {
    let effects = view.begin();
    let mut st = RemoteHarness { edit: TextEdit::new(view.draft.clone()), view, effects: Vec::new() };
    st.effects = effects;
    let mut h = mount_with(st, view_fn);
    h.settle();
    h
}

fn base_state(wire: RemoteBotSessionWire) -> Harness<RemoteHarness> {
    mount_wire(host(), wire)
}

fn emit(h: &mut Harness<RemoteHarness>, kind: RemoteBotEventKind) {
    h.update(|s, _| {
        let seq = s.view.snapshot().map(|s| s.seq + 1).unwrap_or(1);
        let ev = RemoteBotSessionEvent { bot_id: "bot_1".to_owned(), epoch: "e1".to_owned(), seq, kind };
        let resubscribe = s.view.on_event(&ev);
        assert!(!resubscribe, "no resync expected");
    });
    h.settle();
}

fn mount_cards(mut view: RemoteBotChatViewState, wire: RemoteBotSessionWire) -> Harness<RemoteHarness> {
    view.host_capabilities.extend(["bot:cards".to_owned(), "bot:access-requests".to_owned(), "bot:plans".to_owned()]);
    mount_wire(view, wire)
}

fn handoff_host() -> RemoteBotChatViewState {
    let mut v = host();
    v.host_capabilities.push("bot:handoffs".to_owned());
    v
}

fn bank_handoff() -> RemoteBotHandoff {
    RemoteBotHandoff {
        wait_id: "4f9c2d1e-7a3b-4c5d-9e8f-0a1b2c3d4e5f".to_owned(),
        kind: "action".to_owned(),
        action: "Enter the 2FA code your bank sent you".to_owned(),
        why: Some("The bank asks for a code only you can see.".to_owned()),
        open_url: Some("https://bank.example.com/verify".to_owned()),
        origin: None,
        target: None,
        takes_note: true,
    }
}

fn running_with_handoff(handoff: RemoteBotHandoff) -> RemoteBotSessionWire {
    let mut w = session_wire();
    w.state = "running".to_owned();
    w.handoff = Some(handoff);
    w
}

fn handoff_effects(h: &Harness<RemoteHarness>) -> Vec<(String, String, String, serde_json::Value)> {
    h.state()
        .effects
        .iter()
        .filter_map(|e| match e {
            RemoteBotChatEffect::AnswerHandoff { idempotency_key, resource_id, item_id, body, .. } => {
                Some((idempotency_key.clone(), resource_id.clone(), item_id.clone(), body.clone()))
            }
            _ => None,
        })
        .collect()
}

fn send_effects(h: &Harness<RemoteHarness>) -> Vec<(String, String, serde_json::Value)> {
    h.state()
        .effects
        .iter()
        .filter_map(|e| match e {
            RemoteBotChatEffect::BotSend { idempotency_key, resource_id, body, .. } => {
                Some((idempotency_key.clone(), resource_id.clone(), body.clone()))
            }
            _ => None,
        })
        .collect()
}

fn click_named(h: &mut Harness<RemoteHarness>, name: &str) -> bool {
    let Some(node) = h.by_role("button", name) else { return false };
    h.click_node(&node);
    h.settle();
    true
}

/// ts: a paired Mac's Bot opens its one conversation there and sends to it with a fresh key
#[test]
fn a_paired_macs_bot_opens_its_one_conversation_there_and_sends_to_it_with_a_fresh_key() {
    let mut h = base_state(session_wire());
    assert!(all_text(&h).contains("Two meetings and a dentist."));
    assert!(all_text(&h).contains("on Studio"));
    assert!(h.state().effects.iter().any(
        |e| matches!(e, RemoteBotChatEffect::Subscribe { host_id, bot_id } if host_id == "host_a" && bot_id == "bot_1")
    ));
    set_text(&mut h, "rb-composer", "Move the dentist");
    assert!(click_named(&mut h, "Send message"));
    let sends = send_effects(&h);
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].1, "bot_1");
    assert_eq!(sends[0].2, serde_json::json!({ "text": "Move the dentist" }));
    assert!(sends[0].0.len() >= 16);
    assert!(!h.state().effects.iter().any(|e| matches!(e, RemoteBotChatEffect::ReloadSession { .. })));
}

/// ts: a send whose acknowledgement was lost keeps the draft and retries with the same key
#[test]
fn a_send_whose_acknowledgement_was_lost_keeps_the_draft_and_retries_with_the_same_key() {
    let mut h = base_state(session_wire());
    set_text(&mut h, "rb-composer", "Move the dentist");
    assert!(click_named(&mut h, "Send message"));
    let first = send_effects(&h)[0].clone();
    h.update(|s, _| {
        s.view.on_send_failed(&first.0, Some("outcome_unknown"), "No answer.");
        s.edit = TextEdit::new(s.view.draft.clone());
    });
    h.settle();
    assert_eq!(field(&h, "rb-composer", "value").unwrap_or_default(), "Move the dentist");
    emit(&mut h, RemoteBotEventKind::State("running".to_owned()));
    assert!(click_named(&mut h, "Queue message"));
    let sends = send_effects(&h);
    assert_eq!(sends.len(), 2);
    assert_eq!(sends[0].0, sends[1].0, "the host can tell the retry is the same message");
    assert_eq!(sends[0].2, sends[1].2, "the retry replays the original request");
}

/// ts: Retry on a failed reply from another computer resends the person's words there, not the failed turn's id
#[test]
fn retry_on_a_failed_reply_from_another_computer_resends_the_persons_words_there_not_the_failed_turns_id() {
    let mut w = session_wire();
    w.entries = vec![
        msg("m1", "user", "Move the dentist"),
        RemoteBotSessionEntry::FailedTurn {
            id: "a1:failed".to_owned(),
            retry_text: Some("Move the dentist".to_owned()),
            created_at: None,
        },
    ];
    let mut h = base_state(w);
    assert!(click_named(&mut h, "Retry"));
    let sends = send_effects(&h);
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].2, serde_json::json!({ "text": "Move the dentist" }));
}

/// ts: Aiden Live finds a Bot's transcript as one chat region it may only count, with the composer outside it
#[test]
fn aiden_live_finds_a_bots_transcript_as_one_chat_region_it_may_only_count_with_the_composer_outside_it() {
    let h = base_state(session_wire());
    let region = h.by_role("region", "Chat").expect("chat region");
    let reply = h.by_key("rb-a-m2").expect("assistant reply");
    let composer = h.by_key("rb-composer").expect("composer");
    assert!(reply.info.path.starts_with(&format!("{}/", region.info.path)));
    assert!(all_text(&h).contains("Two meetings and a dentist."));
    assert_eq!(all_text(&h).matches("Two meetings and a dentist.").count(), 1);
    assert!(region.name() == Some("Chat"));
    assert!(!composer.info.path.starts_with(&format!("{}/", region.info.path)), "composer is outside the region");
}

/// ts: live frames from the host stream into the chat, and a deny-only approval answers by wait id from the keyboard
#[test]
fn live_frames_from_the_host_stream_into_the_chat_and_a_deny_only_approval_answers_by_wait_id_from_the_keyboard() {
    let mut h = base_state(session_wire());
    assert!(all_text(&h).contains("Two meetings and a dentist."));
    emit(&mut h, RemoteBotEventKind::State("running".to_owned()));
    emit(&mut h, RemoteBotEventKind::Partial("Looking at your calendar\n\n".to_owned()));
    emit(
        &mut h,
        RemoteBotEventKind::Approval(Some(RemoteBotApproval {
            wait_id: "w1".to_owned(),
            tool_call_id: "t1".to_owned(),
            tool_name: "computer_use".to_owned(),
            summary: "Open Calendar".to_owned(),
            can_allow: false,
        })),
    );
    assert!(all_text(&h).contains("Looking at your calendar"));
    assert!(all_text(&h).contains("Allow it on Studio."));
    assert!(!has_role_name(&h, "button", "Allow once"));
    h.focus("remote-bot-chat-view");
    h.press("Meta+Enter");
    h.settle();
    assert!(
        !h.state().effects.iter().any(|e| matches!(e, RemoteBotChatEffect::RespondApproval { .. })),
        "allow key left alone"
    );
    h.press("Meta+Backspace");
    h.settle();
    let approval = h
        .state()
        .effects
        .iter()
        .find_map(|e| match e {
            RemoteBotChatEffect::RespondApproval { resource_id, body, .. } => Some((resource_id.clone(), body.clone())),
            _ => None,
        })
        .expect("deny sent");
    assert_eq!(approval.0, "w1");
    assert_eq!(approval.1, serde_json::json!({ "decision": "deny" }));
}

const COLOUR_QUESTION_JSON: &str = r#"{"botId":"bot_1","waitId":"5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c","toolCallId":"call_q1","questions":[{"question":"Which colour should the banner use?","header":"Colour","multiSelect":false,"options":[{"label":"Blue","description":"Calm and cool."},{"label":"Red","description":"Loud and warm."}]}]}"#;

/// ts: a question or approval answered here shows again when the host asks it again under the same wait id
#[test]
fn a_question_or_approval_answered_here_shows_again_when_the_host_asks_it_again_under_the_same_wait_id() {
    let mut w = session_wire();
    w.state = "running".to_owned();
    let mut h = base_state(w);
    let question: serde_json::Value = serde_json::from_str(COLOUR_QUESTION_JSON).unwrap();
    emit(&mut h, RemoteBotEventKind::Question(Some(question.clone())));
    assert!(has_role_name(&h, "heading", "Which colour should the banner use?"));
    let blue = h
        .all_by_role("button")
        .into_iter()
        .find(|b| b.name().is_some_and(|n| n.starts_with("Blue")))
        .expect("Blue option");
    h.click_node(&blue);
    h.settle();
    assert!(click_named(&mut h, "Submit"));
    let answered = h
        .state()
        .effects
        .iter()
        .find_map(|e| match e {
            RemoteBotChatEffect::AnswerQuestion { item_id, body, .. } => Some((item_id.clone(), body.clone())),
            _ => None,
        })
        .expect("answer sent");
    assert_eq!(answered.0, "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c");
    assert_eq!(answered.1["promptId"], "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c");
    assert_eq!(answered.1["answers"][0]["answer"], "Blue");
    h.update(|s, _| s.view.on_question_answer("5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c", true, None));
    h.settle();
    assert!(!has_role_name(&h, "heading", "Which colour should the banner use?"));
    emit(&mut h, RemoteBotEventKind::Question(None));
    emit(&mut h, RemoteBotEventKind::Question(Some(question)));
    assert!(has_role_name(&h, "heading", "Which colour should the banner use?"), "asked again can be answered here");
    emit(&mut h, RemoteBotEventKind::Question(None));
    let approval = RemoteBotApproval {
        wait_id: "w1".to_owned(),
        tool_call_id: "t1".to_owned(),
        tool_name: "computer_use".to_owned(),
        summary: "Open Calendar".to_owned(),
        can_allow: false,
    };
    emit(&mut h, RemoteBotEventKind::Approval(Some(approval.clone())));
    assert!(click_named(&mut h, "Deny"));
    assert!(
        h.state()
            .effects
            .iter()
            .any(|e| matches!(e, RemoteBotChatEffect::RespondApproval { resource_id, .. } if resource_id == "w1"))
    );
    h.update(|s, _| s.view.on_approval_answer("w1", "deny", true, None));
    h.settle();
    assert!(!has_role_name(&h, "button", "Deny"));
    emit(&mut h, RemoteBotEventKind::Approval(None));
    emit(&mut h, RemoteBotEventKind::Approval(Some(approval)));
    assert!(has_role_name(&h, "button", "Deny"), "approval asked again can be answered here");
}

/// ts: a host too old to share its Bots' conversation says so instead of opening a split chat
#[test]
fn a_host_too_old_to_share_its_bots_conversation_says_so_instead_of_opening_a_split_chat() {
    let mut view = host();
    view.host_features.clear();
    let h = mount_state(view);
    assert!(all_text(&h).contains("This Bot's chat isn't shared"));
    assert!(all_text(&h).contains("Update Aiden on"));
    assert!(!h.state().effects.iter().any(|e| matches!(e, RemoteBotChatEffect::Subscribe { .. })));
}

/// ts: an aiden serve host without durable Bot sessions points to its switch, not to an update
#[test]
fn an_aiden_serve_host_without_durable_bot_sessions_points_to_its_switch_not_to_an_update() {
    let mut view = host();
    view.host_features = vec!["bot-delete-v1".to_owned()];
    let h = mount_state(view);
    assert!(all_text(&h).contains("This Bot's chat isn't shared"));
    assert!(all_text(&h).contains("aiden bots enable-durable"));
    assert!(!all_text(&h).contains("Update Aiden"));
    assert!(!h.state().effects.iter().any(|e| matches!(e, RemoteBotChatEffect::Subscribe { .. })));
}

/// ts: a hand-off from a Bot on another computer shows its card here, and Done answers it there by wait id
#[test]
fn a_hand_off_from_a_bot_on_another_computer_shows_its_card_here_and_done_answers_it_there_by_wait_id() {
    let handoff = bank_handoff();
    let mut h = mount_wire(handoff_host(), running_with_handoff(handoff.clone()));
    assert!(has_role_name(&h, "group", "Planner needs you"));
    assert!(all_text(&h).contains("Needs you: Enter the 2FA code your bank sent you"));
    assert!(all_text(&h).contains("The bank asks for a code only you can see."));
    let names: Vec<String> = h.all_by_role("button").into_iter().filter_map(|b| b.name().map(str::to_owned)).collect();
    assert!(names.contains(&"Take control at bank.example.com".to_owned()));
    assert!(click_named(&mut h, "Take control at bank.example.com"));
    assert!(
        h.state().effects.iter().any(
            |e| matches!(e, RemoteBotChatEffect::OpenExternal { url } if url == "https://bank.example.com/verify")
        )
    );
    let names: Vec<String> = h.all_by_role("button").into_iter().filter_map(|b| b.name().map(str::to_owned)).collect();
    for expected in ["Open again: Take control at bank.example.com", "Skip", "I’m done"] {
        assert!(names.iter().any(|n| n == expected), "missing {expected} in {names:?}");
    }
    assert!(click_named(&mut h, "I’m done"));
    let answers = handoff_effects(&h);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].1, "bot_1");
    assert_eq!(answers[0].2, handoff.wait_id);
    assert_eq!(answers[0].3, serde_json::json!({ "outcome": "done" }));
    assert!(answers[0].0.len() >= 16);
    h.update(|s, _| s.view.on_handoff_answer(&handoff.wait_id, "done", None, Ok(())));
    h.settle();
    assert!(!has_role_name(&h, "group", "Planner needs you"));
}

/// ts: typing while a hand-off waits answers it as done with a note, and Open opens the page on this Mac
#[test]
fn typing_while_a_hand_off_waits_answers_it_as_done_with_a_note_and_open_opens_the_page_on_this_mac() {
    let handoff = bank_handoff();
    let mut h = mount_wire(handoff_host(), running_with_handoff(handoff.clone()));
    assert!(click_named(&mut h, "Take control at bank.example.com"));
    assert!(
        h.state().effects.iter().any(
            |e| matches!(e, RemoteBotChatEffect::OpenExternal { url } if url == "https://bank.example.com/verify")
        )
    );
    assert!(has_role_name(&h, "textbox", "Add a note and send to mark it done"));
    set_text(&mut h, "rb-composer", "  The code was from 9:01.  ");
    assert!(click_named(&mut h, "Send message"));
    let answers = handoff_effects(&h);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].3, serde_json::json!({ "outcome": "done", "note": "The code was from 9:01." }));
    assert!(
        !h.state().effects.iter().any(|e| matches!(e, RemoteBotChatEffect::BotSend { .. })),
        "nothing sent as a message"
    );
}

/// ts: a card already settled on the other computer goes away quietly
#[test]
fn a_card_already_settled_on_the_other_computer_goes_away_quietly() {
    let handoff = bank_handoff();
    let mut h = mount_wire(handoff_host(), running_with_handoff(handoff.clone()));
    assert!(click_named(&mut h, "Take control at bank.example.com"));
    assert!(click_named(&mut h, "Skip"));
    let answers = handoff_effects(&h);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].3, serde_json::json!({ "outcome": "skipped" }));
    h.update(|s, _| {
        s.view.on_handoff_answer(
            &handoff.wait_id,
            "skipped",
            None,
            Err((Some("handoff_expired".to_owned()), Some("request_failed".to_owned()))),
        )
    });
    h.settle();
    assert!(all_text(&h).contains("That card was already answered or closed."));
    assert!(!has_role_name(&h, "group", "Planner needs you"));
    emit(&mut h, RemoteBotEventKind::Handoff(None));
    emit(&mut h, RemoteBotEventKind::Handoff(Some(handoff)));
    assert!(has_role_name(&h, "group", "Planner needs you"), "asked again can be answered here");
}

/// ts: a lost hand-off answer is resent under its key
#[test]
fn a_lost_hand_off_answer_is_resent_under_its_key() {
    let handoff = bank_handoff();
    let mut h = mount_wire(handoff_host(), running_with_handoff(handoff.clone()));
    assert!(click_named(&mut h, "Take control at bank.example.com"));
    assert!(click_named(&mut h, "I’m done"));
    h.update(|s, _| {
        s.view.on_handoff_answer(&handoff.wait_id, "done", None, Err((None, Some("outcome_unknown".to_owned()))))
    });
    h.settle();
    assert!(has_role_name(&h, "group", "Planner needs you"));
    assert!(click_named(&mut h, "I’m done"));
    let answers = handoff_effects(&h);
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[0].0, answers[1].0, "the retry is the same request to the host");
    h.update(|s, _| s.view.on_handoff_answer(&handoff.wait_id, "done", None, Ok(())));
    h.settle();
    assert!(!has_role_name(&h, "group", "Planner needs you"));
}

/// ts: while the card's answer is on its way, Pause finishing first keeps the card waiting and the composer sends no second answer
#[test]
fn while_the_cards_answer_is_on_its_way_pause_finishing_first_keeps_the_card_waiting_and_the_composer_sends_no_second_answer()
 {
    let handoff = bank_handoff();
    let mut h = mount_wire(handoff_host(), running_with_handoff(handoff.clone()));
    assert!(click_named(&mut h, "Take control at bank.example.com"));
    assert!(click_named(&mut h, "I’m done"));
    assert_eq!(handoff_effects(&h).len(), 1);
    // Pause through the header menu.
    assert!(click_named(&mut h, "More for Planner"));
    let pause = h.by_role("menuitem", "Pause Bot").expect("Pause Bot menu item");
    h.click_node(&pause);
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(e, RemoteBotChatEffect::BotPause { .. })));
    h.update(|s, _| s.view.on_pause_result(true, true, None));
    h.settle();
    assert!(states(&h, "button", "I’m done").iter().any(|s| s == "disabled"), "card still waits for its own answer");
    set_text(&mut h, "rb-composer", "Finished on the website.");
    assert!(click_named(&mut h, "Send message"));
    assert_eq!(handoff_effects(&h).len(), 1, "one card, one answer");
    assert_eq!(field(&h, "rb-composer", "value").unwrap_or_default(), "Finished on the website.");
    h.update(|s, _| s.view.on_handoff_answer(&handoff.wait_id, "done", None, Ok(())));
    h.settle();
    assert_eq!(handoff_effects(&h).len(), 1);
    assert!(!has_role_name(&h, "group", "Planner needs you"));
}

/// ts: a sign-in is finished on the Bot's own Mac: the card offers Finish there, then Skip, never Done
#[test]
fn a_sign_in_is_finished_on_the_bots_own_mac_the_card_offers_finish_there_then_skip_never_done() {
    let handoff = RemoteBotHandoff {
        wait_id: "wait-sign-in".to_owned(),
        kind: "sign_in".to_owned(),
        action: "Sign in to github.com".to_owned(),
        why: None,
        open_url: Some("https://github.com".to_owned()),
        origin: Some("https://github.com".to_owned()),
        target: Some("browser".to_owned()),
        takes_note: true,
    };
    let mut h = mount_wire(handoff_host(), running_with_handoff(handoff.clone()));
    assert!(has_role_name(&h, "group", "Planner needs you"));
    let names: Vec<String> = h.all_by_role("button").into_iter().filter_map(|b| b.name().map(str::to_owned)).collect();
    assert!(names.contains(&"Finish on Studio".to_owned()));
    assert!(!names.contains(&"I’m done".to_owned()));
    assert!(all_text(&h).contains("Finish signing in on Studio, or skip it."));
    assert!(click_named(&mut h, "Finish on Studio"));
    let finish = h
        .state()
        .effects
        .iter()
        .find_map(|e| match e {
            RemoteBotChatEffect::HandoffOpenOnMac { item_id, idempotency_key, .. } => {
                Some((item_id.clone(), idempotency_key.clone()))
            }
            _ => None,
        })
        .expect("finish sent");
    assert_eq!(finish.0, "wait-sign-in");
    assert!(finish.1.len() >= 16);
    let names: Vec<String> = h.all_by_role("button").into_iter().filter_map(|b| b.name().map(str::to_owned)).collect();
    assert!(names.contains(&"Finish on Studio".to_owned()));
    assert!(names.contains(&"Skip".to_owned()));
    assert!(!names.contains(&"I’m done".to_owned()));
    assert_eq!(handoff_effects(&h).len(), 0);
}

/// ts: a password-or-code card from another computer takes no note: no note box, and Done answers it bare
#[test]
fn a_password_or_code_card_from_another_computer_takes_no_note_no_note_box_and_done_answers_it_bare() {
    let mut handoff = bank_handoff();
    handoff.takes_note = false;
    let mut h = mount_wire(handoff_host(), running_with_handoff(handoff.clone()));
    assert!(has_role_name(&h, "group", "Planner needs you"));
    assert!(!has_role_name(&h, "textbox", "Add a note and send to mark it done"));
    assert!(!all_text(&h).contains("reads any note you send"));
    assert!(all_text(&h).contains("This card takes no note, so a password or code never reaches Planner."));
    assert!(click_named(&mut h, "Take control at bank.example.com"));
    assert!(click_named(&mut h, "I’m done"));
    let answers = handoff_effects(&h);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].3, serde_json::json!({ "outcome": "done" }));
    assert!(!h.state().effects.iter().any(|e| matches!(e, RemoteBotChatEffect::BotSend { .. })));
}

/// ts: a paused Bot on another computer says so, blocks the composer, and Resume lifts the pause there
#[test]
fn a_paused_bot_on_another_computer_says_so_blocks_the_composer_and_resume_lifts_the_pause_there() {
    let mut h = mount_wire(handoff_host(), session_wire());
    assert!(click_named(&mut h, "More for Planner"));
    let pause = h.by_role("menuitem", "Pause Bot").expect("Pause Bot");
    h.click_node(&pause);
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(e, RemoteBotChatEffect::BotPause { .. })));
    emit(&mut h, RemoteBotEventKind::State("paused".to_owned()));
    assert!(has_role_name(&h, "group", "Planner is paused."));
    assert!(all_text(&h).contains("Planner is paused."));
    assert!(h.by_key("rb-composer-readiness").is_some());
    assert!(click_named(&mut h, "Resume"));
    let lift = h
        .state()
        .effects
        .iter()
        .find_map(|e| match e {
            RemoteBotChatEffect::BotUnpause { resource_id, idempotency_key, .. } => {
                Some((resource_id.clone(), idempotency_key.clone()))
            }
            _ => None,
        })
        .expect("unpause sent");
    assert_eq!(lift.0, "bot_1");
    assert!(lift.1.len() >= 16);
    emit(&mut h, RemoteBotEventKind::State("interrupted".to_owned()));
    assert!(!has_role_name(&h, "group", "Planner is paused."));
    assert!(has_role_name(&h, "button", "Resume"), "the paused turn offers its own Resume");
}

/// ts: a host that does not serve hand-offs to this Mac offers no Pause here
#[test]
fn a_host_that_does_not_serve_hand_offs_to_this_mac_offers_no_pause_here() {
    let h = base_state(session_wire());
    assert!(!has_role_name(&h, "button", "More for Planner"));
    assert!(!has_role_name(&h, "button", "Pause Bot"));
}

/// ts: without the host's activity frames a busy Bot is not offered Queue, so a queued message never goes missing
#[test]
fn without_the_hosts_activity_frames_a_busy_bot_is_not_offered_queue_so_a_queued_message_never_goes_missing() {
    let mut view = host();
    view.host_capabilities.retain(|c| c != "bot:activity");
    let mut h = mount_wire(view, session_wire());
    emit(&mut h, RemoteBotEventKind::State("running".to_owned()));
    set_text(&mut h, "rb-composer", "and Friday?");
    assert!(!has_role_name(&h, "button", "Queue message"));
    h.focus("rb-composer");
    h.press("Enter");
    h.settle();
    assert!(
        !h.state().effects.iter().any(|e| matches!(e, RemoteBotChatEffect::BotSend { .. })),
        "nothing is sent that this Mac could not show"
    );
}

/// ts: a host that was unpaired while its Bot was open says so, instead of blaming the Bot
#[test]
fn a_host_that_was_unpaired_while_its_bot_was_open_says_so_instead_of_blaming_the_bot() {
    let mut view = host();
    view.host_unpaired = true;
    view.bot_name = "Bot".to_owned();
    let h = mount_state(view);
    assert!(all_text(&h).contains("This device isn't paired anymore"));
    assert!(!all_text(&h).contains("Bot not found"));
}

fn shared_image_wire(size: usize) -> RemoteBotSessionWire {
    let mut w = session_wire();
    w.entries.push(RemoteBotSessionEntry::SharedImage {
        id: "img_1".to_owned(),
        name: "dentist-map.png".to_owned(),
        mime_type: "image/png".to_owned(),
        size,
    });
    w
}

/// ts: an image a Bot on another computer shared draws here once its bytes are read from that computer
#[test]
fn an_image_a_bot_on_another_computer_shared_draws_here_once_its_bytes_are_read_from_that_computer() {
    let mut view = host();
    view.host_capabilities.push("bot:images".to_owned());
    let pixel = vec![0x89u8, b'P', b'N', b'G', 1, 2, 3, 4];
    let size = pixel.len();
    let mut h = mount_wire(view, shared_image_wire(size));
    let requests: Vec<(String, String)> = h
        .state()
        .effects
        .iter()
        .filter_map(|e| match e {
            RemoteBotChatEffect::LoadImage { resource_id, item_id, .. } => Some((resource_id.clone(), item_id.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(requests, vec![("bot_1".to_owned(), "img_1".to_owned())]);
    h.update(|s, _| s.view.on_image_result("img_1", Ok(("image/png".to_owned(), pixel.clone()))));
    h.settle();
    assert!(h.by_role("img", "dentist-map.png").is_some());
    let loaded = h.state().view.images_loaded.get("img_1").unwrap();
    assert!(loaded.starts_with("data:image/png;base64,"));
}

/// ts: a shared image whose bytes cannot be read from the other computer says what it was instead
#[test]
fn a_shared_image_whose_bytes_cannot_be_read_from_the_other_computer_says_what_it_was_instead() {
    let mut view = host();
    view.host_capabilities.push("bot:images".to_owned());
    let size = 8usize;
    let mut h = mount_wire(view, shared_image_wire(size));
    h.update(|s, _| s.view.on_image_result("img_1", Err("This image is no longer in the Bot's chat.".to_owned())));
    h.settle();
    assert!(all_text(&h).contains("I shared an image: dentist-map.png. Open this chat on its computer to see it."));
    assert!(h.by_role("img", "dentist-map.png").is_none(), "no image drawn");
}

fn trip_plan(status: &str) -> RemoteBotPlan {
    RemoteBotPlan {
        plan_id: "plan-1".to_owned(),
        status: status.to_owned(),
        title: "Book the Lisbon trip".to_owned(),
        why: "You asked for flights and a hotel.".to_owned(),
        steps: vec![
            RemoteBotPlanStep { text: "Find flights".to_owned(), status: "pending".to_owned() },
            RemoteBotPlanStep { text: "Hold a hotel".to_owned(), status: "pending".to_owned() },
        ],
        items: vec![RemoteBotPlanItem {
            line: "Gmail · send (up to 3)".to_owned(),
            details: vec!["Send email".to_owned()],
            used: Some(0),
            max: Some(3),
        }],
        expires_at: None,
        from: None,
    }
}

fn docs_access() -> RemoteBotAccessRequest {
    RemoteBotAccessRequest {
        wait_id: "wait-docs".to_owned(),
        target: "folder".to_owned(),
        label: "Documents".to_owned(),
        place: Some("~/Documents".to_owned()),
        why: "To read your passport scan.".to_owned(),
        choices: vec!["once".to_owned(), "always".to_owned(), "not_now".to_owned()],
        approval_count: None,
    }
}

/// ts: a Bot on another computer waiting on a folder and a plan shows both cards here, and each answers there by its own id
#[test]
fn a_bot_on_another_computer_waiting_on_a_folder_and_a_plan_shows_both_cards_here_and_each_answers_there_by_its_own_id()
{
    let mut w = session_wire();
    w.state = "running".to_owned();
    w.access_request = Some(docs_access());
    w.plan = Some(trip_plan("pending"));
    let mut h = mount_cards(host(), w);
    assert!(all_text(&h).contains("1 of 2"));
    assert!(has_role_name(&h, "group", "Planner wants to use Documents"));
    assert!(all_text(&h).contains("Answer the plan under Needs you, then send a message."));
    assert!(click_named(&mut h, "Allow once"));
    let answer = h
        .state()
        .effects
        .iter()
        .find_map(|e| match e {
            RemoteBotChatEffect::AnswerAccess { item_id, body, .. } => Some((item_id.clone(), body.clone())),
            _ => None,
        })
        .expect("access answer sent");
    assert_eq!(answer.0, "wait-docs");
    assert_eq!(answer.1, serde_json::json!({ "choice": "once" }));
    h.update(|s, _| s.view.on_access_answer("wait-docs", true, None, None));
    h.settle();
    assert!(all_text(&h).contains("Approve this plan?"));
    assert!(all_text(&h).contains("Book the Lisbon trip"));
    assert!(click_named(&mut h, "Allow once"));
    let plan_answer = h
        .state()
        .effects
        .iter()
        .find_map(|e| match e {
            RemoteBotChatEffect::RespondPlan { resource_id, item_id, body, .. } => {
                Some((resource_id.clone(), item_id.clone(), body.clone()))
            }
            _ => None,
        })
        .expect("plan answer sent");
    assert_eq!(plan_answer, ("bot_1".to_owned(), "plan-1".to_owned(), serde_json::json!({ "decision": "approve" })));
    h.update(|s, _| s.view.on_plan_answer("plan-1", "approve", Ok("done".to_owned()), None));
    h.settle();
    assert!(!all_text(&h).contains("Approve this plan?"));
    h.update(|s, _| {
        s.view.on_access_event(None);
        s.view.on_plan_event(Some(trip_plan("active")));
    });
    h.settle();
    assert!(click_named(&mut h, "Stop plan"));
    let bodies: Vec<serde_json::Value> = h
        .state()
        .effects
        .iter()
        .filter_map(|e| match e {
            RemoteBotChatEffect::RespondPlan { body, .. } => Some(body.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(bodies, vec![serde_json::json!({ "decision": "approve" }), serde_json::json!({ "decision": "stop" })]);
}

/// ts: a plan already answered on the other computer says so on the card instead of failing quietly
#[test]
fn a_plan_already_answered_on_the_other_computer_says_so_on_the_card_instead_of_failing_quietly() {
    let mut w = session_wire();
    w.plan = Some(trip_plan("pending"));
    let mut h = mount_cards(host(), w);
    assert!(click_named(&mut h, "Allow once"));
    h.update(|s, _| {
        s.view.on_plan_answer(
            "plan-1",
            "approve",
            Err("This plan is no longer waiting.".to_owned()),
            Some("plan_expired"),
        )
    });
    h.settle();
    assert!(all_text(&h).contains("This plan is no longer waiting."));
    assert!(has_role_name(&h, "group", "Book the Lisbon trip") || all_text(&h).contains("Approve this plan?"));
}

/// ts: a routine a Bot on another computer suggested is added there, and a memory line says where to open it
#[test]
fn a_routine_a_bot_on_another_computer_suggested_is_added_there_and_a_memory_line_says_where_to_open_it() {
    let mut w = session_wire();
    w.entries.push(RemoteBotSessionEntry::MemoryUpdate { id: "mem-1".to_owned(), created_at: None });
    w.entries.push(RemoteBotSessionEntry::RoutineProposal {
        id: "rp-entry".to_owned(),
        proposal_id: "4b1f8a52-7f0e-4b8e-9d55-3f2c1a6b7e10".to_owned(),
        name: "Morning brief".to_owned(),
        prompt: "Summarize my day.".to_owned(),
        label: "Weekdays at 8:00 AM".to_owned(),
        status: "pending".to_owned(),
        routine_id: None,
        created_at: None,
    });
    let mut h = mount_cards(host(), w);
    let card = h.by_role("group", "Routine suggestion: Morning brief").expect("routine card");
    assert!(all_text(&h).contains("Weekdays at 8:00 AM"));
    let _ = card;
    assert!(click_named(&mut h, "Add"));
    let answer = h
        .state()
        .effects
        .iter()
        .find_map(|e| match e {
            RemoteBotChatEffect::RespondProposal { item_id, body, .. } => Some((item_id.clone(), body.clone())),
            _ => None,
        })
        .expect("proposal answered");
    assert_eq!(answer.0, "4b1f8a52-7f0e-4b8e-9d55-3f2c1a6b7e10");
    assert_eq!(answer.1, serde_json::json!({ "decision": "accept" }));
    h.update(|s, _| {
        s.view.on_proposal_answer(
            "4b1f8a52-7f0e-4b8e-9d55-3f2c1a6b7e10",
            "accept",
            Some("accepted".to_owned()),
            Some("routine-9".to_owned()),
            None,
        )
    });
    h.settle();
    assert!(all_text(&h).contains("Added Morning brief · Weekdays at 8:00 AM"));
    assert!(all_text(&h).contains("Memory updated"));
}

/// ts: Not now on a routine a Bot on another computer suggested doesn't ask why, since that computer can't record a reason
#[test]
fn not_now_on_a_routine_a_bot_on_another_computer_suggested_doesnt_ask_why_since_that_computer_cant_record_a_reason() {
    let mut w = session_wire();
    w.entries.push(RemoteBotSessionEntry::RoutineProposal {
        id: "rp-entry".to_owned(),
        proposal_id: "4b1f8a52-7f0e-4b8e-9d55-3f2c1a6b7e10".to_owned(),
        name: "Morning brief".to_owned(),
        prompt: "Summarize my day.".to_owned(),
        label: "Weekdays at 8:00 AM".to_owned(),
        status: "pending".to_owned(),
        routine_id: None,
        created_at: None,
    });
    let mut h = mount_cards(host(), w);
    assert!(has_role_name(&h, "group", "Routine suggestion: Morning brief"));
    assert!(click_named(&mut h, "Not now"));
    let bodies: Vec<serde_json::Value> = h
        .state()
        .effects
        .iter()
        .filter_map(|e| match e {
            RemoteBotChatEffect::RespondProposal { body, .. } => Some(body.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(bodies, vec![serde_json::json!({ "decision": "dismiss" })]);
    h.update(|s, _| {
        s.view.on_proposal_answer(
            "4b1f8a52-7f0e-4b8e-9d55-3f2c1a6b7e10",
            "dismiss",
            Some("dismissed".to_owned()),
            None,
            None,
        )
    });
    h.settle();
    assert!(all_text(&h).contains("Not added: Morning brief"));
    assert!(h.all_by_role("button").into_iter().all(|b| !b.name().is_some_and(|n| n.starts_with("Why not"))));
    assert!(!all_text(&h).contains("Noted, thanks"));
}

/// ts: a message sent to a Bot on another computer shows at once, before that computer has it
#[test]
fn a_message_sent_to_a_bot_on_another_computer_shows_at_once_before_that_computer_has_it() {
    let mut h = base_state(session_wire());
    set_text(&mut h, "rb-composer", "Move the dentist to Friday");
    assert!(click_named(&mut h, "Send message"));
    assert_eq!(all_text(&h).matches("Move the dentist to Friday").count(), 1);
    let key = send_effects(&h)[0].0.clone();
    h.update(|s, _| s.view.on_send_ack(&key));
    emit(&mut h, RemoteBotEventKind::Entry(msg("m3", "user", "Move the dentist to Friday")));
    assert_eq!(all_text(&h).matches("Move the dentist to Friday").count(), 1);
    assert!(h.by_key(&format!("rb-pending-send-{key}")).is_none());
}

/// ts: a send the other computer refuses takes its echo away and keeps the draft
#[test]
fn a_send_the_other_computer_refuses_takes_its_echo_away_and_keeps_the_draft() {
    let mut h = base_state(session_wire());
    set_text(&mut h, "rb-composer", "Move the dentist to Friday");
    assert!(click_named(&mut h, "Send message"));
    let key = send_effects(&h)[0].0.clone();
    h.update(|s, _| {
        s.view.on_send_failed(&key, Some("failed"), "Studio is busy.");
        s.edit = TextEdit::new(s.view.draft.clone());
    });
    h.settle();
    assert_eq!(field(&h, "rb-composer", "value").unwrap_or_default(), "Move the dentist to Friday");
    assert!(h.by_key(&format!("rb-pending-send-{key}")).is_none());
    assert!(all_text(&h).contains("Studio is busy."));
}

/// ts: a message waiting for a Bot on another computer can be taken back from here, and an older computer says it can't
#[test]
fn a_message_waiting_for_a_bot_on_another_computer_can_be_taken_back_from_here_and_an_older_computer_says_it_cant() {
    let mut w = session_wire();
    w.state = "running".to_owned();
    w.activity = Some(RemoteBotActivity { phase: "working".to_owned(), started_at: 1, app: None });
    w.queued = vec![RemoteBotQueuedMessage {
        submission_id: "s9".to_owned(),
        mode: "queue".to_owned(),
        text: "and Friday?".to_owned(),
    }];
    let mut h = mount_cards(host(), w);
    assert!(click_named(&mut h, "Remove queued message: and Friday?"));
    let withdraw = h
        .state()
        .effects
        .iter()
        .find_map(|e| match e {
            RemoteBotChatEffect::WithdrawQueued { resource_id, item_id, body, idempotency_key, .. } => {
                Some((resource_id.clone(), item_id.clone(), body.clone(), idempotency_key.clone()))
            }
            _ => None,
        })
        .expect("withdraw sent");
    assert_eq!((withdraw.0.as_str(), withdraw.1.as_str(), withdraw.2), ("bot_1", "s9", serde_json::json!({})));
    assert!(!withdraw.3.is_empty());
    h.update(|s, _| s.view.on_withdraw_result("s9", true, Some("started"), None));
    h.settle();
    assert!(all_text(&h).contains("That message already started, so it stays."));
    // The row stays until the host's projection removes it; an older host answers 404.
    assert!(click_named(&mut h, "Remove queued message: and Friday?"));
    h.update(|s, _| s.view.on_withdraw_result("s9", false, None, Some(404)));
    h.settle();
    assert!(all_text(&h).contains("Update Aiden on Studio to remove a waiting message from here."));
}

/// ts: earlier messages of a Bot on another computer load a page at a time above the chat
#[test]
fn earlier_messages_of_a_bot_on_another_computer_load_a_page_at_a_time_above_the_chat() {
    let mut w = session_wire();
    w.has_older = true;
    let mut h = mount_cards(host(), w);
    assert!(all_text(&h).contains("Two meetings and a dentist."));
    assert!(!all_text(&h).contains("Morning! Coffee first?"));
    assert!(click_named(&mut h, "Load older messages"));
    let effect = h
        .state()
        .effects
        .iter()
        .find_map(|e| match e {
            RemoteBotChatEffect::LoadOlder { before, .. } => Some(before.clone()),
            _ => None,
        })
        .expect("load older asked");
    assert_eq!(effect.as_deref(), Some("m1"), "the page ends where the chat began");
    h.update(|s, _| {
        s.view.on_load_older(Ok(RemoteBotSessionEntriesPage {
            bot_id: "bot_1".to_owned(),
            epoch: "e1".to_owned(),
            entries: vec![msg("m0", "assistant", "Morning! Coffee first?")],
            has_older: false,
            older_cursor: None,
            host_count: Some(1),
        }));
    });
    h.settle();
    assert!(all_text(&h).contains("Morning! Coffee first?"));
    assert!(!has_role_name(&h, "button", "Load older messages"), "nothing older is left");
}

/// ts: a computer too old to page back says where the older messages are
#[test]
fn a_computer_too_old_to_page_back_says_where_the_older_messages_are() {
    let mut w = session_wire();
    w.has_older = true;
    let mut h = mount_cards(host(), w);
    assert!(click_named(&mut h, "Load older messages"));
    h.update(|s, _| s.view.on_load_older(Err((Some(404), Some("not_found".to_owned())))));
    h.settle();
    assert!(all_text(&h).contains("Older messages are on Studio. Update Aiden there to see them here."));
    assert!(!has_role_name(&h, "button", "Load older messages"));
}

/// ts: a paired Mac's Bot's dot clears only once its chat shows the new reply
#[test]
fn a_paired_macs_bots_dot_clears_only_once_its_chat_shows_the_new_reply() {
    let reply_at = 1_795_510_800_000i64; // 2026-11-24T09:00:00.000Z
    let stored = r#"{"version":2,"hostSince":{"host_a":1795507200000},"seenReplyAt":{}}"#;
    for shows in [false, true] {
        let mut seen = RemoteBotSeen::parse(Some(stored));
        let mut entries = vec![
            RemoteBotSessionEntry::Message {
                id: "m1".to_owned(),
                role: "user".to_owned(),
                text: "What is on today?".to_owned(),
                label: None,
                interrupted: false,
                created_at: Some("2026-11-24T07:59:00.000Z".to_owned()),
            },
            RemoteBotSessionEntry::Message {
                id: "m2".to_owned(),
                role: "assistant".to_owned(),
                text: "Two meetings and a dentist.".to_owned(),
                label: None,
                interrupted: false,
                created_at: Some("2026-11-24T08:00:00.000Z".to_owned()),
            },
        ];
        if shows {
            entries.push(RemoteBotSessionEntry::Message {
                id: "m3".to_owned(),
                role: "assistant".to_owned(),
                text: "The dentist moved to Friday.".to_owned(),
                label: None,
                interrupted: false,
                created_at: Some("2026-11-24T09:00:00.000Z".to_owned()),
            });
        }
        let mut w = session_wire();
        w.entries = entries;
        let mut view = host();
        view.seen = seen.clone();
        view.feed_last_reply_at = Some(reply_at);
        let h = mount_wire(view, w);
        assert!(all_text(&h).contains("Two meetings and a dentist."));
        if shows {
            assert!(all_text(&h).contains("The dentist moved to Friday."));
            assert_eq!(h.state().view.shown_reply_at, Some(reply_at));
            assert_eq!(h.state().view.seen.seen_reply_at.get("host_a/bot_1").copied(), Some(reply_at));
            assert!(!h.state().view.seen.unread("host_a", "bot_1", Some(reply_at)));
        } else {
            assert!(h.state().view.shown_reply_at.is_some());
            assert!(
                h.state().view.seen.unread("host_a", "bot_1", Some(reply_at)),
                "an older snapshot leaves the reply unread"
            );
        }
        let encode = h.state().view.seen.serialize();
        seen = RemoteBotSeen::parse(Some(&encode));
        assert_eq!(
            seen.seen_reply_at.get("host_a/bot_1").copied(),
            Some(if shows { reply_at } else { 1_795_507_200_000 })
        );
    }
    let shown = remote_bot_shown_reply_at(&[], Some(reply_at));
    assert_eq!(shown, None);
}
