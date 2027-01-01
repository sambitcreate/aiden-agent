//! rust-only: controls of a paired Bot's chat that `main` takes from parts both chats share.

use super::*;

/// rust-only (`remote-bot-chat-view.tsx:1060` mounts the shared `Composer`, whose microphone it keeps):
/// the microphone listens and stops, and the words join what the message box holds
#[test]
fn the_microphone_dictates_into_the_message_box_of_a_paired_bot() {
    let mut h = mount(host(), &session(json!({ "state": "idle" })));
    set_text(&mut h, "rb-composer", "Buy oats");
    click_named(&mut h, "Start voice input");
    click_named(&mut h, "Stop voice input");
    let asked = picked(&h, |effect| match effect {
        RemoteBotChatEffect::VoiceInput { host_id, bot_id, listening } => {
            Some((host_id.clone(), bot_id.clone(), *listening))
        }
        _ => None,
    });
    let to = |listening| ("host_a".to_owned(), "bot_1".to_owned(), listening);
    assert_eq!(asked, [to(true), to(false)]);
    assert!(states(&h, "button", "Transcribing voice…").iter().any(|state| state == "disabled"));
    answer(&mut h, |view| {
        view.on_voice_transcript(" and milk ");
        Vec::new()
    });
    assert_eq!(h.state().view.draft, "Buy oats and milk");
    assert!(has_role_name(&h, "button", "Start voice input"));
}

/// rust-only (`renderer/components/bots/plan-card.tsx`, shared by both chats): a plan opens what it covers in full
#[test]
fn a_paired_bots_plan_opens_and_closes_its_details() {
    let mut h = mount(cards_host(), &session(json!({ "state": "running", "plan": trip_plan("pending") })));
    assert!(!all_text(&h).contains("Send email"));
    click_named(&mut h, "Show details");
    assert!(all_text(&h).contains("Send email"));
    click_named(&mut h, "Hide details");
    assert!(!all_text(&h).contains("Send email"));
}

/// rust-only (`commit` and `onCancel` in renderer/components/ask-user-question-composer.tsx): Skip
/// goes on without an answer, and the card's close button answers nothing at all
#[test]
fn skip_goes_on_without_an_answer_and_close_ends_the_whole_questionnaire() {
    let mut question = colour_question();
    let days = json!({ "question": "Which days?", "header": "Days", "multiSelect": false,
        "options": [{ "label": "Mon", "description": "" }, { "label": "Tue", "description": "" }] });
    question["questions"].as_array_mut().unwrap().push(days);
    for (last, body) in [
        ("Skip", json!({ "version": 1, "promptId": QUESTION_WAIT, "cancelled": false, "answers": [] })),
        ("Close questionnaire", json!({ "version": 1, "promptId": QUESTION_WAIT, "cancelled": true, "answers": [] })),
    ] {
        let mut h = mount(host(), &session(json!({ "state": "running" })));
        emit(&mut h, "question", json!({ "question": question }));
        click_named(&mut h, "Skip");
        assert!(has_role_name(&h, "heading", "Which days?"));
        assert!(question_answers(&h).is_empty(), "the second question is still open");
        click_named(&mut h, last);
        assert_eq!(question_answers(&h), [(QUESTION_WAIT.to_owned(), body)]);
    }
}

/// rust-only (`remote-bot-chat-view.tsx` swaps both in one commit): the saved reply takes the place of
/// the streamed one at once, never one fading out under the other
#[test]
fn the_saved_reply_of_a_paired_bot_takes_the_place_of_the_streamed_one_at_once() {
    let mut h = mount(host(), &session(json!({ "state": "running" })));
    emit(&mut h, "partial", json!({ "text": "Eggs and milk." }));
    h.settle();
    let seq = h.state().view.snapshot().expect("open").seq;
    h.update(|s, _| {
        let entry = json!({ "entry": {
            "type": "message", "id": "m-9", "role": "assistant", "text": "Eggs and milk.",
            "createdAt": "2026-12-17T01:09:00.000Z"
        } });
        let frames = [("entry", entry), ("partial", json!({ "text": "" }))];
        for (at, (kind, payload)) in frames.into_iter().enumerate() {
            let frame = json!({
                "protocolVersion": 1, "botId": "bot_1", "epoch": "e1", "seq": seq + 1 + at as u64, "type": kind,
                "payload": payload,
            });
            s.view.on_event(&RemoteBotSessionEvent::from_wire(&frame).expect("a readable frame"));
        }
    });
    let shown = h.elements();
    let replies: Vec<_> = shown.iter().filter(|e| e.text.as_deref() == Some("Eggs and milk.")).collect();
    assert_eq!(replies.iter().map(|e| (e.exiting, e.opacity)).collect::<Vec<_>>(), [(false, 1.0)]);
}
