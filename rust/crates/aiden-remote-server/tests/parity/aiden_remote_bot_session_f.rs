//! port-of: main/services/aiden-remote-bot-session.test.ts

use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_handoffs::{BotHandoffRequest, BotHandoffs, create_bot_handoffs};
use aiden_bot_runtime::contracts::{
    BotHandoffAnswer, BotHandoffKind, BotHandoffOutcome, BotHandoffRule, BotHandoffSource, BotHandoffTarget,
    HandoffOpenUrl,
};
use aiden_bot_runtime::error::BotError;
use aiden_json::Value;
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::bots::session::{
    AidenRemoteBotSessionOptions, AidenRemoteBotSessionService, AudienceOptions, BotSessionState,
};
use serde_json::{Value as SjValue, json as sjson};

use crate::aiden_remote_bot_session_support::*;

pub(crate) struct HandoffKit {
    pub(crate) handoffs: BotHandoffs,
    pub(crate) service: AidenRemoteBotSessionService,
    opened: Arc<Mutex<Vec<(String, String)>>>,
}

pub(crate) struct PromptOverrides {
    wait_id: Option<String>,
    kind: Option<BotHandoffKind>,
    action: Option<String>,
    why: Option<Option<String>>,
    open: Option<Option<String>>,
    origin: Option<Option<String>>,
    target: Option<Option<BotHandoffTarget>>,
    source: Option<BotHandoffSource>,
    rule: Option<Option<BotHandoffRule>>,
}
impl Default for PromptOverrides {
    fn default() -> Self {
        Self {
            wait_id: None,
            kind: None,
            action: None,
            why: None,
            open: None,
            origin: None,
            target: None,
            source: None,
            rule: None,
        }
    }
}

fn handoff_request(
    overrides: PromptOverrides,
    signal: Option<aiden_bot_runtime::error::BotSignal>,
) -> BotHandoffRequest {
    BotHandoffRequest {
        bot_id: BOT_ID.to_owned(),
        wait_id: overrides.wait_id.unwrap_or_else(|| HANDOFF_WAIT_ID.to_owned()),
        tool_call_id: "call_fixture_36".to_owned(),
        kind: overrides.kind.unwrap_or(BotHandoffKind::Action),
        action: overrides.action.unwrap_or_else(|| "Enter the 2FA code your bank sent you".to_owned()),
        why: overrides.why.unwrap_or_else(|| Some("The bank asks for a code only you can see.".to_owned())),
        open: overrides
            .open
            .unwrap_or_else(|| Some("https://bank.example.com/verify".to_owned()))
            .map(|url| HandoffOpenUrl { url }),
        origin: overrides.origin.unwrap_or(None),
        target: overrides.target.unwrap_or(None),
        source: overrides.source.unwrap_or(BotHandoffSource::Tool),
        rule: overrides.rule.unwrap_or(None),
        browser_target: None,
        signal,
    }
}

pub(crate) fn spawn_handoff(
    handoffs: &BotHandoffs,
    overrides: PromptOverrides,
    signal: Option<aiden_bot_runtime::error::BotSignal>,
) -> tokio::task::JoinHandle<Result<BotHandoffAnswer, BotError>> {
    let future = handoffs.request(handoff_request(overrides, signal));
    tokio::spawn(async move { future.await })
}

fn prompt(
    overrides: PromptOverrides,
    signal: Option<aiden_bot_runtime::error::BotSignal>,
) -> aiden_bot_runtime::contracts::BotPendingHandoff {
    handoff_request(overrides, signal).prompt()
}

pub(crate) fn handoff_kit(
    fake: &Arc<TestRuntime>,
    conversation: Option<TestConversation>,
    wired: bool,
    opened: &'static str,
) -> HandoffKit {
    let handoffs = create_bot_handoffs();
    let opened_log = Arc::new(Mutex::new(Vec::new()));
    let runtime = runtime_variant(fake, conversation, |_| {});
    let harness = bots_harness(Some("Scout"), false);
    let mut options = AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
        .with_notify_bots_changed(Arc::new(|_| {}))
        .with_projector_idle_ms(60_000);
    if wired {
        let log = Arc::clone(&opened_log);
        options = options.with_handoffs(
            handoffs_port(&handoffs),
            Arc::new(move |bot_id, wait_id| {
                log.lock().unwrap().push((bot_id, wait_id));
                Box::pin(async move { Ok(opened.to_owned()) })
            }),
        );
    }
    HandoffKit { handoffs, service: AidenRemoteBotSessionService::new(options), opened: opened_log }
}

fn holder() -> AudienceOptions {
    AudienceOptions { handoffs: true, ..AudienceOptions::default() }
}

async fn wait_pending(handoffs: &BotHandoffs, what: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if !handoffs.pending(None).is_empty() {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "Timed out waiting for {what}");
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
}

fn scout_conversation() -> TestConversation {
    let at = |text: &str| -> u64 { aiden_remote_proto::time::parse_rfc3339(text, "timestamp").unwrap() as u64 };
    TestConversation::from_entries(vec![
        sjson!({
            "id": 40, "kind": "pi.user",
            "model": [{ "role": "user", "content": [{ "type": "text", "text": "Pay the electricity bill." }], "timestamp": at("2026-10-20T09:00:00.000Z") }],
        }),
        sjson!({
            "id": 41, "kind": "pi.assistant",
            "model": [{ "role": "assistant", "content": [{ "type": "text", "text": "I've filled in the payment form." }], "stopReason": "stop", "timestamp": at("2026-10-20T09:00:30.000Z") }],
        }),
    ])
}

fn handoff_result(id: u64, details: SjValue, tool_call_id: &str) -> SjValue {
    let timestamp = aiden_remote_proto::time::parse_rfc3339("2026-10-20T09:02:00.000Z", "timestamp").unwrap() as u64;
    let tool_name =
        if details.get("kind").and_then(SjValue::as_str) == Some("sign_in") { "sign_in" } else { "hand_off" };
    sjson!({
        "id": id, "kind": "pi.tool-result",
        "model": [{
            "role": "toolResult", "toolCallId": tool_call_id, "toolName": tool_name, "isError": false,
            "content": [{ "type": "text", "text": "The person answered the card." }],
            "details": details, "timestamp": timestamp,
        }],
    })
}

fn strip_cursor(mut value: SjValue) -> SjValue {
    if let Some(obj) = value.as_object_mut() {
        obj.remove("botId");
        obj.remove("epoch");
        obj.remove("seq");
    }
    value
}

/// ts: a waiting hand-off reads as the shared fixture shows it, to holders and to every other device
#[tokio::test]
async fn a_waiting_handoff_reads_as_the_shared_fixture_shows_it_to_holders_and_to_every_other_device() {
    let fixture = contract_fixture();
    let fixture = &fixture["botHandoffs"];
    let driven = scout_conversation();
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let kit = handoff_kit(&fake, Some(driven), true, "focused");
    let initial = kit.service.session(BOT_ID, holder()).await.unwrap();
    assert_eq!(initial.get("handoff"), Some(&Value::Null), "a holder always gets the key");
    let _asked = spawn_handoff(&kit.handoffs, PromptOverrides::default(), None);
    wait_pending(&kit.handoffs, "handoff pending").await;
    let holder_session = kit.service.session(BOT_ID, holder()).await.unwrap();
    assert_eq!(strip_cursor(sj(&holder_session)), strip_cursor(fixture["session"].clone()));
    let legacy = kit.service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert_eq!(strip_cursor(sj(&legacy)), strip_cursor(fixture["legacy"]["session"].clone()));
    assert!(legacy.get("handoff").is_none());
    let cards_only = kit
        .service
        .session(BOT_ID, AudienceOptions { cards: true, activity: true, ..AudienceOptions::default() })
        .await
        .unwrap();
    assert!(cards_only.get("handoff").is_none());
    let entries = cards_only.get("entries").and_then(Value::as_array).unwrap();
    assert_eq!(
        entries.last().and_then(|e| e.get("id")).and_then(Value::as_str),
        Some(format!("handoff-notice:{HANDOFF_WAIT_ID}").as_str())
    );
    kit.service.close().await;
}

/// ts: only a device that also asked for hand-off notes is told a password card takes no note; a rev-37 holder gets the card it can decode
#[tokio::test]
async fn only_a_device_that_also_asked_for_handoff_notes_is_told_a_password_card_takes_no_note_and_a_rev37_holder_gets_the_card_it_can_decode()
 {
    let fixture = contract_fixture();
    let fixture = &fixture["botHandoffs"];
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let kit = handoff_kit(&fake, None, true, "focused");
    let notes_options = AudienceOptions { handoffs: true, handoff_notes: true, ..AudienceOptions::default() };
    let mut holder_stream = open_audience_stream(&kit.service, holder(), BOT_ID).await;
    let mut notes_stream = open_audience_stream(&kit.service, notes_options, BOT_ID).await;
    holder_stream.until(|s| !s.frames.is_empty(), "the holder snapshot").await;
    notes_stream.until(|s| !s.frames.is_empty(), "the notes snapshot").await;
    let no_note = &fixture["noNoteHandoff"];
    let wait_id = no_note["waitId"].as_str().unwrap().to_owned();
    let no_note_id = wait_id.clone();
    let _asked = spawn_handoff(
        &kit.handoffs,
        PromptOverrides {
            wait_id: Some(wait_id),
            action: Some(no_note["action"].as_str().unwrap().to_owned()),
            why: Some(None),
            open: Some(None),
            source: Some(BotHandoffSource::Rule),
            rule: Some(Some(BotHandoffRule {
                id: "locked.credentials".to_owned(),
                label: "Enter passwords or codes".to_owned(),
            })),
            ..PromptOverrides::default()
        },
        None,
    );
    // The fixture's own no-note wait id and rule id.
    wait_pending(&kit.handoffs, "the password card").await;
    assert_eq!(kit.handoffs.pending(None)[0].wait_id, no_note_id);
    let mut rev37 = fixture["noNoteHandoff"].clone();
    rev37.as_object_mut().unwrap().remove("takesNote");
    let shown_notes = kit.service.session(BOT_ID, notes_options).await.unwrap();
    assert_eq!(sj(shown_notes.get("handoff").unwrap()), fixture["noNoteHandoff"]);
    let shown_holder = kit.service.session(BOT_ID, holder()).await.unwrap();
    assert_eq!(sj(shown_holder.get("handoff").unwrap()), rev37);
    assert!(
        kit.service
            .session(BOT_ID, AudienceOptions { handoff_notes: true, ..AudienceOptions::default() })
            .await
            .unwrap()
            .get("handoff")
            .is_none()
    );
    let card_of = |frames: &[Value]| {
        frames
            .iter()
            .find(|f| frame_type(f) == "handoff")
            .and_then(|f| f.get("payload"))
            .and_then(|p| p.get("handoff"))
            .cloned()
    };
    holder_stream.until(|s| card_of(&s.frames).is_some(), "the holder's hand-off frame").await;
    notes_stream.until(|s| card_of(&s.frames).is_some(), "the notes hand-off frame").await;
    assert_eq!(sj(&card_of(&notes_stream.frames).unwrap()), fixture["noNoteHandoff"]);
    assert_eq!(sj(&card_of(&holder_stream.frames).unwrap()), rev37);
    holder_stream.close().await;
    notes_stream.close().await;
    kit.service.close().await;
}

/// ts: only a device that asked for on-Mac steps is told one is on the Bot's own screen; others get the card without its page
#[tokio::test]
async fn only_a_device_that_asked_for_onmac_steps_is_told_one_is_on_the_bots_own_screen_others_get_the_card_without_its_page()
 {
    let fixture = contract_fixture();
    let fixture = &fixture["botHandoffs"];
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let kit = handoff_kit(&fake, None, true, "focused");
    let on_mac_options = AudienceOptions { handoffs: true, handoff_on_mac: true, ..AudienceOptions::default() };
    let mut holder_stream = open_audience_stream(&kit.service, holder(), BOT_ID).await;
    let mut on_mac_stream = open_audience_stream(&kit.service, on_mac_options, BOT_ID).await;
    holder_stream.until(|s| !s.frames.is_empty(), "the holder snapshot").await;
    on_mac_stream.until(|s| !s.frames.is_empty(), "the on-Mac snapshot").await;
    let _asked = spawn_handoff(
        &kit.handoffs,
        PromptOverrides {
            wait_id: Some(fixture["onMacHandoff"]["waitId"].as_str().unwrap().to_owned()),
            action: Some(fixture["onMacHandoff"]["action"].as_str().unwrap().to_owned()),
            why: Some(Some(fixture["onMacHandoff"]["why"].as_str().unwrap().to_owned())),
            open: Some(Some("https://shop.example.com/checkout".to_owned())),
            target: Some(Some(BotHandoffTarget::Browser)),
            ..PromptOverrides::default()
        },
        None,
    );
    wait_pending(&kit.handoffs, "the on-Mac card").await;
    let mut rev40 = fixture["onMacHandoff"].clone();
    rev40.as_object_mut().unwrap().remove("onMac");
    assert_eq!(
        sj(kit.service.session(BOT_ID, on_mac_options).await.unwrap().get("handoff").unwrap()),
        fixture["onMacHandoff"]
    );
    assert_eq!(sj(kit.service.session(BOT_ID, holder()).await.unwrap().get("handoff").unwrap()), rev40);
    assert!(
        kit.service
            .session(BOT_ID, AudienceOptions { handoff_on_mac: true, ..AudienceOptions::default() })
            .await
            .unwrap()
            .get("handoff")
            .is_none()
    );
    let card_of = |frames: &[Value]| {
        frames
            .iter()
            .find(|f| frame_type(f) == "handoff")
            .and_then(|f| f.get("payload"))
            .and_then(|p| p.get("handoff"))
            .cloned()
    };
    holder_stream.until(|s| card_of(&s.frames).is_some(), "the holder's hand-off frame").await;
    on_mac_stream.until(|s| card_of(&s.frames).is_some(), "the on-Mac hand-off frame").await;
    assert_eq!(sj(&card_of(&on_mac_stream.frames).unwrap()), fixture["onMacHandoff"]);
    assert_eq!(sj(&card_of(&holder_stream.frames).unwrap()), rev40);
    holder_stream.close().await;
    on_mac_stream.close().await;
    kit.service.close().await;
}

fn fixture_frames(frames: &[Value]) -> Vec<SjValue> {
    frames
        .iter()
        .map(|frame| {
            let ty = frame_type(frame);
            let payload = frame.get("payload").cloned().unwrap_or(Value::Null);
            if ty == "snapshot" {
                let session = payload.get("session").cloned().unwrap_or(Value::Null);
                sjson!({ "type": "snapshot", "payload": { "session": strip_cursor(sj(&session)) } })
            } else {
                sjson!({ "type": ty, "payload": sj(&payload) })
            }
        })
        .collect()
}

fn fixture_events(events: &SjValue) -> Vec<SjValue> {
    events
        .as_array()
        .unwrap()
        .iter()
        .map(|event| {
            let ty = event["type"].as_str().unwrap();
            let payload = event["payload"].clone();
            if ty == "snapshot" {
                sjson!({ "type": "snapshot", "payload": { "session": strip_cursor(payload["session"].clone()) } })
            } else {
                sjson!({ "type": ty, "payload": payload })
            }
        })
        .collect()
}

/// ts: a hand-off, its answer and a pause reach holders and other devices frame for frame as the fixture shows, at the same seqs
#[tokio::test]
async fn a_handoff_its_answer_and_a_pause_reach_holders_and_other_devices_frame_for_frame_as_the_fixture_shows_at_the_same_seqs()
 {
    let fixture = contract_fixture();
    let fixture = &fixture["botHandoffs"];
    let driven = scout_conversation();
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let kit = handoff_kit(&fake, Some(driven.clone()), true, "focused");
    let mut holder_stream = open_audience_stream(&kit.service, holder(), BOT_ID).await;
    let mut legacy_stream = open_audience_stream(&kit.service, AudienceOptions::default(), BOT_ID).await;
    holder_stream.until(|s| !s.frames.is_empty(), "the holder snapshot").await;
    legacy_stream.until(|s| !s.frames.is_empty(), "the legacy snapshot").await;
    let asked = spawn_handoff(&kit.handoffs, PromptOverrides::default(), None);
    wait_pending(&kit.handoffs, "the handoff").await;
    holder_stream.until(|s| s.frames.len() >= 2, "the hand-off frame").await;
    let receipt = kit
        .service
        .answer_handoff(
            DEVICE_ID,
            BOT_ID,
            HANDOFF_WAIT_ID,
            "handoff-request-0001",
            &aj(&fixture["answer"]["request"]),
            holder(),
        )
        .await
        .unwrap();
    assert_eq!(sj(&receipt), fixture["answer"]["response"]);
    let answer = asked.await.unwrap().unwrap();
    assert_eq!(answer.outcome, BotHandoffOutcome::Done);
    assert_eq!(answer.note.as_deref(), fixture["answer"]["request"]["note"].as_str());
    holder_stream.until(|s| s.frames.len() >= 3, "the settled frame").await;

    let mut entries = scout_conversation_entries();
    entries.push(handoff_result(
        42,
        sjson!({ "kind": "action", "outcome": "done", "action": "Enter the 2FA code your bank sent you", "note": "The code was from 9:01.", "toolCallId": "call_fixture_36" }),
        "call_fixture_36",
    ));
    driven.emit(entries).await;
    holder_stream.until(|s| s.frames.len() >= 4, "the answer entry").await;
    assert_eq!(
        kit.service.pause(DEVICE_ID, BOT_ID, "pause-request-000001", &aiden_json::json!({}), holder()).await.unwrap(),
        aj(&fixture["pause"]["response"]),
    );
    assert_eq!(*fake.calls.pause.lock().unwrap(), vec!["phone"], "a phone's pause is recorded as the phone's");
    holder_stream.until(|s| s.frames.len() >= 5, "the paused state").await;
    legacy_stream.until(|s| s.frames.len() >= 5, "the legacy view of the pause").await;
    assert_eq!(fixture_frames(&holder_stream.frames[1..]), fixture_events(&fixture["events"]));
    assert_eq!(fixture_frames(&legacy_stream.frames[1..]), fixture_events(&fixture["legacy"]["events"]));
    for stream in [&holder_stream, &legacy_stream] {
        assert!(gapless(&stream.frames));
    }
    let holder_seqs: Vec<u64> = holder_stream.frames.iter().map(frame_seq).collect();
    let legacy_seqs: Vec<u64> = legacy_stream.frames.iter().map(frame_seq).collect();
    assert_eq!(legacy_seqs, holder_seqs);
    for line in &legacy_stream.raw {
        assert!(!line.contains("\"handoff\"") && !line.contains("\"paused\""), "{line}");
    }
    assert_eq!(
        strip_cursor(sj(&kit.service.session(BOT_ID, holder()).await.unwrap())),
        strip_cursor(fixture["pausedSession"].clone()),
    );
    assert_eq!(
        strip_cursor(sj(&kit.service.session(BOT_ID, AudienceOptions::default()).await.unwrap())),
        strip_cursor(fixture["legacy"]["pausedSession"].clone()),
    );
    let error = expect_error(
        kit.service.send(DEVICE_ID, BOT_ID, "send-request-paused-01", &body("Are you there?"), holder()).await,
        ErrorCode::BotPaused,
        409,
    );
    assert_eq!(error.as_service_error().message, fixture["pausedError"]["error"]["message"].as_str().unwrap());
    let legacy_error = expect_error(
        kit.service
            .send(DEVICE_ID, BOT_ID, "send-request-paused-01", &body("Are you there?"), AudienceOptions::default())
            .await,
        ErrorCode::OperationStale,
        409,
    );
    assert_eq!(
        legacy_error.as_service_error().message,
        fixture["legacy"]["pausedError"]["error"]["message"].as_str().unwrap()
    );
    assert_eq!(
        kit.service.unpause(DEVICE_ID, BOT_ID, "unpause-request-0001", holder()).await.unwrap(),
        aj(&fixture["unpause"]["response"]),
    );
    let sent =
        kit.service.send(DEVICE_ID, BOT_ID, "send-request-paused-01", &body("Are you there?"), holder()).await.unwrap();
    assert_eq!(sent.get("state").and_then(Value::as_str), Some("idle"));
    assert_eq!(sent.get("interrupted"), Some(&Value::from(false)));
    holder_stream.close().await;
    legacy_stream.close().await;
    kit.service.close().await;
}

fn scout_conversation_entries() -> Vec<SjValue> {
    let at = |text: &str| -> u64 { aiden_remote_proto::time::parse_rfc3339(text, "timestamp").unwrap() as u64 };
    vec![
        sjson!({
            "id": 40, "kind": "pi.user",
            "model": [{ "role": "user", "content": [{ "type": "text", "text": "Pay the electricity bill." }], "timestamp": at("2026-10-20T09:00:00.000Z") }],
        }),
        sjson!({
            "id": 41, "kind": "pi.assistant",
            "model": [{ "role": "assistant", "content": [{ "type": "text", "text": "I've filled in the payment form." }], "stopReason": "stop", "timestamp": at("2026-10-20T09:00:30.000Z") }],
        }),
    ]
}

/// ts: a hand-off answer is idempotent per request UUID, and a card that stopped waiting is handoff_expired
#[tokio::test]
async fn a_handoff_answer_is_idempotent_per_request_uuid_and_a_card_that_stopped_waiting_is_handoff_expired() {
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let kit = handoff_kit(&fake, None, true, "focused");
    let asked = spawn_handoff(&kit.handoffs, PromptOverrides::default(), None);
    wait_pending(&kit.handoffs, "the handoff").await;
    let phone = kit
        .service
        .answer_handoff(
            DEVICE_ID,
            BOT_ID,
            HANDOFF_WAIT_ID,
            "handoff-request-0002",
            &aiden_json::json!({ "outcome": "skipped" }),
            holder(),
        )
        .await;
    assert_eq!(phone.unwrap(), aiden_json::json!({ "waitId": HANDOFF_WAIT_ID }));
    let tablet = kit
        .service
        .answer_handoff(
            "device_2",
            BOT_ID,
            HANDOFF_WAIT_ID,
            "handoff-request-0003",
            &aiden_json::json!({ "outcome": "done" }),
            holder(),
        )
        .await;
    expect_error(tablet, ErrorCode::HandoffExpired, 409);
    assert_eq!(asked.await.unwrap().unwrap().outcome, BotHandoffOutcome::Skipped);
    assert_eq!(
        kit.service
            .answer_handoff(
                DEVICE_ID,
                BOT_ID,
                HANDOFF_WAIT_ID,
                "handoff-request-0002",
                &aiden_json::json!({ "outcome": "skipped" }),
                holder()
            )
            .await
            .unwrap(),
        aiden_json::json!({ "waitId": HANDOFF_WAIT_ID }),
        "a retry with the same request UUID replays the receipt",
    );
    assert!(
        kit.service
            .answer_handoff(
                DEVICE_ID,
                BOT_ID,
                HANDOFF_WAIT_ID,
                "handoff-request-0002",
                &aiden_json::json!({ "outcome": "done" }),
                holder()
            )
            .await
            .is_err(),
        "the same request UUID with another answer is not a replay",
    );
    let signal = aiden_bot_runtime::error::BotSignal::new();
    let withdrawn = spawn_handoff(&kit.handoffs, PromptOverrides::default(), Some(signal.clone()));
    signal.abort("Stop");
    let _ = withdrawn.await;
    for _ in 0..2 {
        expect_error(
            kit.service
                .answer_handoff(
                    DEVICE_ID,
                    BOT_ID,
                    HANDOFF_WAIT_ID,
                    "handoff-request-0004",
                    &aiden_json::json!({ "outcome": "done" }),
                    holder(),
                )
                .await,
            ErrorCode::HandoffExpired,
            409,
        );
    }
    assert!(kit.handoffs.pending(None).is_empty());
    kit.service.close().await;
}

/// ts: an answer the card does not accept is invalid and the card keeps waiting; a phone may only skip a sign-in
#[tokio::test]
async fn an_answer_the_card_does_not_accept_is_invalid_and_the_card_keeps_waiting_a_phone_may_only_skip_a_signin() {
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let kit = handoff_kit(&fake, None, true, "focused");
    let _asked = spawn_handoff(&kit.handoffs, PromptOverrides::default(), None);
    wait_pending(&kit.handoffs, "the handoff").await;
    for (key, body) in [
        ("handoff-request-0005", aiden_json::json!({ "outcome": "later" })),
        ("handoff-request-0006", aiden_json::json!({ "outcome": "done", "note": "   " })),
        ("handoff-request-0007", aiden_json::json!({ "outcome": "done", "note": "x".repeat(4_001) })),
        ("handoff-request-0008", aiden_json::json!({ "outcome": "done", "waitId": HANDOFF_WAIT_ID })),
    ] {
        expect_error(
            kit.service.answer_handoff(DEVICE_ID, BOT_ID, HANDOFF_WAIT_ID, key, &body, holder()).await,
            ErrorCode::InvalidRequest,
            400,
        );
    }
    expect_error(
        kit.service
            .answer_handoff(
                DEVICE_ID,
                BOT_ID,
                "wait id",
                "handoff-request-0009",
                &aiden_json::json!({ "outcome": "done" }),
                holder(),
            )
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    expect_error(
        kit.service
            .answer_handoff(
                DEVICE_ID,
                "bot_missing",
                HANDOFF_WAIT_ID,
                "handoff-request-0010",
                &aiden_json::json!({ "outcome": "done" }),
                holder(),
            )
            .await,
        ErrorCode::NotFound,
        404,
    );
    let waiting = kit.service.session(BOT_ID, holder()).await.unwrap();
    assert_eq!(waiting.get("handoff").and_then(|h| h.get("waitId")).and_then(Value::as_str), Some(HANDOFF_WAIT_ID));

    let sign_in = spawn_handoff(
        &kit.handoffs,
        PromptOverrides {
            kind: Some(BotHandoffKind::SignIn),
            action: Some("Sign in to bank.example.com".to_owned()),
            why: Some(None),
            open: Some(Some("https://bank.example.com".to_owned())),
            origin: Some(Some("https://bank.example.com".to_owned())),
            target: Some(Some(BotHandoffTarget::Browser)),
            ..PromptOverrides::default()
        },
        None,
    );
    for _ in 0..2 {
        let error = expect_error(
            kit.service
                .answer_handoff(
                    DEVICE_ID,
                    BOT_ID,
                    HANDOFF_WAIT_ID,
                    "handoff-request-0011",
                    &aiden_json::json!({ "outcome": "done" }),
                    holder(),
                )
                .await,
            ErrorCode::InvalidRequest,
            400,
        );
        assert!(
            error.as_service_error().message.contains("signing in on your computer"),
            "{}",
            error.as_service_error().message
        );
    }
    assert_eq!(kit.handoffs.pending(Some(BOT_ID)).len(), 1, "the sign-in still waits");
    kit.service
        .answer_handoff(
            DEVICE_ID,
            BOT_ID,
            HANDOFF_WAIT_ID,
            "handoff-request-0012",
            &aiden_json::json!({ "outcome": "skipped", "note": "Not today." }),
            holder(),
        )
        .await
        .unwrap();
    let answer = sign_in.await.unwrap().unwrap();
    assert_eq!(answer.outcome, BotHandoffOutcome::Skipped);
    assert_eq!(answer.note.as_deref(), Some("Not today."));
    kit.service.close().await;
}

/// ts: Open on Mac brings the waiting card forward once per request UUID and says when nothing could open
#[tokio::test]
async fn open_on_mac_brings_the_waiting_card_forward_once_per_request_uuid_and_says_when_nothing_could_open() {
    let fixture = contract_fixture();
    let fixture = &fixture["botHandoffs"];
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let kit = handoff_kit(&fake, None, true, "focused");
    let asked = spawn_handoff(&kit.handoffs, PromptOverrides::default(), None);
    wait_pending(&kit.handoffs, "the handoff").await;
    let receipt = kit
        .service
        .open_handoff_on_mac(
            DEVICE_ID,
            BOT_ID,
            HANDOFF_WAIT_ID,
            "open-request-000001",
            &aj(&fixture["openOnMac"]["request"]),
        )
        .await
        .unwrap();
    assert_eq!(sj(&receipt), fixture["openOnMac"]["response"]);
    assert_eq!(
        kit.service
            .open_handoff_on_mac(DEVICE_ID, BOT_ID, HANDOFF_WAIT_ID, "open-request-000001", &aiden_json::json!({}))
            .await
            .unwrap(),
        receipt,
        "a retry replays without opening it again",
    );
    assert_eq!(*kit.opened.lock().unwrap(), vec![(BOT_ID.to_owned(), HANDOFF_WAIT_ID.to_owned())]);
    let waiting = kit.service.session(BOT_ID, holder()).await.unwrap();
    assert_eq!(waiting.get("handoff").and_then(|h| h.get("waitId")).and_then(Value::as_str), Some(HANDOFF_WAIT_ID));
    expect_error(
        kit.service
            .open_handoff_on_mac(
                DEVICE_ID,
                BOT_ID,
                HANDOFF_WAIT_ID,
                "open-request-000002",
                &aiden_json::json!({ "focus": true }),
            )
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    kit.service
        .answer_handoff(
            DEVICE_ID,
            BOT_ID,
            HANDOFF_WAIT_ID,
            "handoff-request-0013",
            &aiden_json::json!({ "outcome": "done" }),
            holder(),
        )
        .await
        .unwrap();
    let _ = asked.await;
    for _ in 0..2 {
        expect_error(
            kit.service
                .open_handoff_on_mac(DEVICE_ID, BOT_ID, HANDOFF_WAIT_ID, "open-request-000003", &aiden_json::json!({}))
                .await,
            ErrorCode::HandoffExpired,
            409,
        );
    }
    kit.service.close().await;

    let nothing = handoff_kit(&fake, None, true, "none");
    let _asked = spawn_handoff(&nothing.handoffs, PromptOverrides::default(), None);
    wait_pending(&nothing.handoffs, "the handoff").await;
    let receipt = nothing
        .service
        .open_handoff_on_mac(DEVICE_ID, BOT_ID, HANDOFF_WAIT_ID, "open-request-000004", &aiden_json::json!({}))
        .await
        .unwrap();
    assert_eq!(sj(&receipt), sjson!({ "waitId": HANDOFF_WAIT_ID, "opened": false }));
    nothing.service.close().await;
}

/// ts: a host without the hand-off bridge has no hand-off or pause routes and sends every device the revision-35 view
#[tokio::test]
async fn a_host_without_the_handoff_bridge_has_no_handoff_or_pause_routes_and_sends_every_device_the_revision35_view() {
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let kit = handoff_kit(&fake, None, false, "focused");
    assert!(!kit.service.supports_handoffs());
    let _asked = spawn_handoff(&kit.handoffs, PromptOverrides::default(), None);
    wait_pending(&kit.handoffs, "the handoff").await;
    assert!(kit.service.session(BOT_ID, holder()).await.unwrap().get("handoff").is_none());
    expect_error(
        kit.service
            .answer_handoff(
                DEVICE_ID,
                BOT_ID,
                HANDOFF_WAIT_ID,
                "handoff-request-0014",
                &aiden_json::json!({ "outcome": "done" }),
                holder(),
            )
            .await,
        ErrorCode::NotFound,
        404,
    );
    expect_error(
        kit.service
            .open_handoff_on_mac(DEVICE_ID, BOT_ID, HANDOFF_WAIT_ID, "open-request-000005", &aiden_json::json!({}))
            .await,
        ErrorCode::NotFound,
        404,
    );
    expect_error(
        kit.service.pause(DEVICE_ID, BOT_ID, "pause-request-000002", &aiden_json::json!({}), holder()).await,
        ErrorCode::NotFound,
        404,
    );
    expect_error(
        kit.service.unpause(DEVICE_ID, BOT_ID, "unpause-request-0002", holder()).await,
        ErrorCode::NotFound,
        404,
    );
    assert!(fake.calls.pause.lock().unwrap().is_empty());
    fake.set_state(BotSessionState::Paused { since: 1, by: "mac".to_owned(), interrupted: None });
    let session = kit.service.session(BOT_ID, holder()).await.unwrap();
    assert_eq!(session.get("state").and_then(Value::as_str), Some("unavailable"));
    expect_error(
        kit.service.send(DEVICE_ID, BOT_ID, "send-request-paused-02", &body("Hi"), holder()).await,
        ErrorCode::OperationStale,
        409,
    );
    kit.service.close().await;
}
