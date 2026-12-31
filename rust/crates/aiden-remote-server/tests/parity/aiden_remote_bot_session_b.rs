//! port-of: main/services/aiden-remote-bot-session.test.ts

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_remote_host::error::HostResult;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::{ErrorCode, limits::MAX_SSE_FRAME_BYTES};
use aiden_remote_server::bots::session::{
    AidenRemoteBotSessionOptions, AidenRemoteBotSessionService, AudienceOptions, BotRunStarts, BotSessionError,
    BotSessionState, BotTurnIntent, BotTurnIntents, QuestionsPort, project_bot_session_activity,
    project_bot_session_queued, tail_within_json_bytes,
};
use serde_json::{Value as SjValue, json as sjson};

use crate::aiden_remote_bot_session_support::*;

fn running_on(
    driven: TestConversation,
    fake: &Arc<TestRuntime>,
    patch: impl FnOnce(AidenRemoteBotSessionOptions) -> AidenRemoteBotSessionOptions,
) -> AidenRemoteBotSessionService {
    let runtime = runtime_variant(fake, Some(driven), |_| {});
    let harness = bots_harness(None, true);
    let options = patch(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(empty_presets())
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_projector_idle_ms(60_000)
            .with_turn_intents(BotTurnIntents::new()),
    );
    AidenRemoteBotSessionService::new(options)
}

fn activity_options() -> AudienceOptions {
    AudienceOptions { activity: true, ..AudienceOptions::default() }
}

fn activities_of(frames: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for frame in frames {
        let activity = match frame_type(frame) {
            "activity" => frame.get("payload").and_then(|p| p.get("activity")).cloned(),
            "snapshot" => snapshot_session(frame).get("activity").cloned(),
            _ => None,
        };
        if let Some(activity) = activity {
            out.push(activity);
        }
    }
    out
}

fn phases_of(frames: &[Value]) -> Vec<Option<String>> {
    let mut phases: Vec<Option<String>> = Vec::new();
    for activity in activities_of(frames) {
        let phase =
            if activity.is_null() { None } else { activity.get("phase").and_then(Value::as_str).map(str::to_owned) };
        if phases.last() != Some(&phase) {
            phases.push(phase);
        }
    }
    phases
}

fn last<T: Clone>(items: &[T]) -> Option<T> {
    items.last().cloned()
}

fn cjk_message(label: &str, code_points: usize) -> String {
    let len = label.chars().count();
    format!("{label} {}", "一".repeat(code_points - len - 1))
}

fn waiting_inbox(texts: &[String]) -> HashMap<String, SjValue> {
    let items: Vec<SjValue> = texts
        .iter()
        .enumerate()
        .map(|(index, text)| sjson!({ "id": 30 + index as u64, "mode": "followUp", "content": [{ "type": "text", "text": text }] }))
        .collect();
    docs(&[("pi.inbox", sjson!({ "items": items }))])
}

fn assert_every_frame_fits(blocks: &[String]) {
    assert!(!blocks.is_empty(), "the device was sent frames");
    for block in blocks {
        assert!(block.len() <= MAX_SSE_FRAME_BYTES, "a frame exceeds the transport limit");
        let parsed = aiden_remote_proto::sse::parse_sse_frames(&format!("{block}\n\n")).expect("frame parses");
        assert_eq!(parsed.len(), 1);
    }
}

/// ts: a device without bot:activity gets the state it already has at each activity seq, and no activity keys
#[tokio::test]
async fn a_device_without_botactivity_gets_the_state_it_already_has_at_each_activity_seq_and_no_activity_keys() {
    let driven = TestConversation::from_entries(vec![user(1, "Plan dinners")]);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let service = running_on(driven.clone(), &fake, |options| options);
    let mut activity = open_audience_stream(&service, activity_options(), BOT_ID).await;
    let mut legacy = open_audience_stream(&service, AudienceOptions::default(), BOT_ID).await;
    activity.until(|s| !s.frames.is_empty(), "the activity snapshot").await;
    legacy.until(|s| !s.frames.is_empty(), "the legacy snapshot").await;
    let first = snapshot_session(&activity.frames[0]);
    assert_eq!(first.get("activity").and_then(|a| a.get("phase")).and_then(Value::as_str), Some("preparing"));
    let legacy_first = snapshot_session(&legacy.frames[0]);
    assert_eq!(legacy_first.get("activity"), None);
    assert_eq!(legacy_first.get("queued"), None);

    driven
        .emit_view(
            vec![user(1, "Plan dinners")],
            docs(&[
                ("pi.live", sjson!({ "run": {}, "tools": [{ "callId": "call_1", "name": "web_search", "status": "running" }] })),
                ("pi.inbox", sjson!({ "items": [{ "id": 18, "mode": "followUp", "content": [{ "type": "text", "text": "Also lunches." }] }] })),
            ]),
        )
        .await;
    activity.until(|s| s.frames.len() >= 3, "the searching and queued frames").await;
    legacy.until(|s| s.frames.len() >= 3, "the no-op frames").await;

    assert_eq!(frame_type(&activity.frames[1]), "activity");
    let payload = activity.frames[1].get("payload").and_then(|p| p.get("activity")).unwrap();
    let mut keys: Vec<&str> = payload.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["phase", "startedAt"]);
    assert_eq!(payload.get("phase").and_then(Value::as_str), Some("searching"));
    assert_eq!(frame_type(&activity.frames[2]), "queued");
    for frame in &legacy.frames[1..] {
        assert_eq!(frame_type(frame), "state");
        assert_eq!(frame.get("payload"), Some(&aiden_json::json!({ "state": "running", "interrupted": false })));
    }
    let legacy_seqs: Vec<u64> = legacy.frames.iter().map(frame_seq).collect();
    let activity_seqs: Vec<u64> = activity.frames.iter().map(frame_seq).collect();
    assert_eq!(legacy_seqs, activity_seqs, "every device stays on one seq");
    assert!(gapless(&legacy.frames));
    for raw in &legacy.raw {
        for needle in ["web_search", "searching", "Also lunches", "\"activity\"", "\"queued\""] {
            assert!(!raw.contains(needle), "{needle} leaked into legacy stream");
        }
    }
    let fetched = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert!(fetched.get("activity").is_none() && fetched.get("queued").is_none());
    activity.close().await;
    legacy.close().await;
    service.close().await;
}

/// ts: a phone that reconnects mid-run gets the phase and the waiting messages in its first snapshot
#[tokio::test]
async fn a_phone_that_reconnects_midrun_gets_the_phase_and_the_waiting_messages_in_its_first_snapshot() {
    let driven = TestConversation::from_entries(vec![user(1, "Plan dinners")]);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let service = running_on(driven.clone(), &fake, |options| options);
    let mut first = open_audience_stream(&service, activity_options(), BOT_ID).await;
    first.until(|s| !s.frames.is_empty(), "the first snapshot").await;
    driven
        .emit_view(
            vec![user(1, "Plan dinners")],
            docs(&[
                ("pi.live", sjson!({ "run": { "inputs": [1] }, "tools": [{ "callId": "call_1", "name": "web_search", "status": "running" }] })),
                ("pi.inbox", sjson!({ "items": [{ "id": 18, "mode": "steer", "content": [{ "type": "text", "text": "Keep it vegetarian." }] }] })),
            ]),
        )
        .await;
    first.until(|s| s.frames.iter().any(|f| frame_type(f) == "queued"), "the queued frame").await;
    first.close().await;
    let mut again = open_audience_stream(&service, activity_options(), BOT_ID).await;
    again.until(|s| !s.frames.is_empty(), "the reconnect snapshot").await;
    assert_eq!(frame_type(&again.frames[0]), "snapshot");
    let session = snapshot_session(&again.frames[0]);
    assert_eq!(session.get("activity").and_then(|a| a.get("phase")).and_then(Value::as_str), Some("searching"));
    assert_eq!(
        session.get("queued"),
        Some(&aiden_json::json!([{ "submissionId": "18", "mode": "steer", "text": "Keep it vegetarian." }])),
    );
    again.close().await;
    service.close().await;
}

/// ts: an app step shows the app's name cut to 40 code points; other phases never carry one
#[tokio::test]
async fn an_app_step_shows_the_apps_name_cut_to_40_code_points_other_phases_never_carry_one() {
    let emoji = "😀".repeat(41);
    assert_eq!(
        project_bot_session_activity("app", Some(&emoji), 1_760_450_000_000.7).unwrap(),
        aiden_json::json!({ "phase": "app", "app": "😀".repeat(40), "startedAt": 1_760_450_000_000u64 }),
    );
    assert_eq!(
        project_bot_session_activity("app", Some("Notion"), 5.0).unwrap(),
        aiden_json::json!({ "phase": "app", "app": "Notion", "startedAt": 5 }),
    );
    assert_eq!(
        project_bot_session_activity("app", Some("   "), 5.0).unwrap(),
        aiden_json::json!({ "phase": "app", "startedAt": 5 }),
    );
    assert_eq!(
        project_bot_session_activity("reading", Some("Notion"), 5.0).unwrap(),
        aiden_json::json!({ "phase": "reading", "startedAt": 5 }),
    );
    assert_eq!(
        project_bot_session_activity("thinking", None, -3.0).unwrap(),
        aiden_json::json!({ "phase": "thinking", "startedAt": 0 }),
    );
    let cut = project_bot_session_activity("app", Some(&format!("{}😀😀", "x".repeat(39))), 5.0).unwrap();
    let app = cut.get("app").and_then(Value::as_str).unwrap();
    assert_eq!(app.chars().count(), 40);
    let event = aiden_json::json!({
        "protocolVersion": 1, "botId": BOT_ID, "epoch": "epoch_1", "seq": 1,
        "type": "activity", "payload": { "activity": cut },
    });
    let parsed = aiden_remote_proto::bot::session::parse_bot_session_event(&event).unwrap();
    assert_eq!(parsed.get("payload"), Some(&aiden_json::json!({ "activity": cut })));
}

/// ts: a frame that leaves the phase as it was sends no activity frame
#[tokio::test]
async fn a_frame_that_leaves_the_phase_as_it_was_sends_no_activity_frame() {
    let driven = TestConversation::from_entries(vec![user(1, "Plan dinners")]);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let service = running_on(driven.clone(), &fake, |options| options);
    let mut stream = open_audience_stream(&service, activity_options(), BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the snapshot").await;
    let searching = sjson!({ "run": { "inputs": [1] }, "tools": [{ "callId": "call_1", "name": "web_search", "status": "running" }] });
    driven.emit_view(vec![user(1, "Plan dinners")], docs(&[("pi.live", searching.clone())])).await;
    driven
        .emit_view(
            vec![user(1, "Plan dinners")],
            docs(&[("pi.live", sjson!({ "run": { "inputs": [1] }, "tools": [{ "callId": "call_1", "name": "web_search", "status": "running", "output": "3 results" }] }))]),
        )
        .await;
    driven
        .emit_view(vec![user(1, "Plan dinners"), assistant(2, "Found three.")], docs(&[("pi.live", searching)]))
        .await;
    stream.until(|s| s.frames.iter().any(|f| frame_type(f) == "entry"), "the reply entry").await;
    let types: Vec<&str> = stream.frames[1..].iter().map(frame_type).collect();
    assert_eq!(types, vec!["activity", "entry"]);
    stream.close().await;
    service.close().await;
}

/// ts: a Stop pressed anywhere reads Stopping on phones until the run ends, and a Stop with nothing running changes nothing
#[tokio::test]
async fn a_stop_pressed_anywhere_reads_stopping_on_phones_until_the_run_ends_and_a_stop_with_nothing_running_changes_nothing()
 {
    let driven = TestConversation::from_entries(vec![user(1, "Plan dinners")]);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let intents = BotTurnIntents::new();
    let intents_hook = intents.clone();
    let service = running_on(driven.clone(), &fake, |options| options.with_turn_intents(intents_hook));
    let mut stream = open_audience_stream(&service, activity_options(), BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the snapshot").await;
    driven.emit_view(vec![user(1, "Plan dinners")], docs(&[("pi.live", sjson!({ "run": { "inputs": [1] } }))])).await;
    intents.announce(BOT_ID, BotTurnIntent::Stopping);
    stream.until(|s| last(&phases_of(&s.frames)) == Some(Some("stopping".to_owned())), "Stopping").await;
    intents.announce(BOT_ID, BotTurnIntent::StopCancelled);
    stream.until(|s| last(&phases_of(&s.frames)) == Some(Some("preparing".to_owned())), "back to the work").await;
    intents.announce(BOT_ID, BotTurnIntent::Stopping);
    stream.until(|s| last(&phases_of(&s.frames)) == Some(Some("stopping".to_owned())), "Stopping again").await;

    fake.set_state(BotSessionState::Idle);
    driven.emit_view(vec![user(1, "Plan dinners"), assistant(2, "Here is a start.")], HashMap::new()).await;
    stream.until(|s| last(&phases_of(&s.frames)) == Some(None), "the run to end").await;

    let settled = stream.frames.len();
    let settled_seq = frame_seq(stream.frames.last().unwrap());
    intents.announce(BOT_ID, BotTurnIntent::Stopping);
    // The Stop is read on a task of its own, and before the next run begins.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let fetched = service.session(BOT_ID, activity_options()).await.unwrap();
    assert_eq!(
        fetched.get("seq").and_then(Value::as_f64).map(|n| n as u64),
        Some(settled_seq),
        "nothing was running, so the intent published nothing"
    );
    assert_eq!(fetched.get("activity"), Some(&Value::Null));

    fake.set_state(BotSessionState::Running { submission_id: "sub_2".to_owned() });
    driven
        .emit_view(
            vec![user(1, "Plan dinners"), assistant(2, "Here is a start."), user(3, "And lunches")],
            docs(&[("pi.live", sjson!({ "run": { "inputs": [3] } }))]),
        )
        .await;
    stream.until(|s| last(&phases_of(&s.frames)) != Some(None), "the next run").await;
    assert_eq!(frame_seq(&stream.frames[settled]), settled_seq + 1);
    assert_eq!(phases_of(&stream.frames[settled..]), vec![Some("preparing".to_owned())]);
    assert!(gapless(&stream.frames));
    stream.close().await;
    service.close().await;
}

/// ts: a follow-up that replaces the run while the Bot stays running gets its own start time and drops Stopping
#[tokio::test]
async fn a_followup_that_replaces_the_run_while_the_bot_stays_running_gets_its_own_start_time_and_drops_stopping() {
    let driven = TestConversation::from_entries(vec![user(1, "Plan dinners")]);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let intents = BotTurnIntents::new();
    let intents_hook = intents.clone();
    let clock = Arc::new(Mutex::new(1_000i64));
    let clock_hook = Arc::clone(&clock);
    let service = running_on(driven.clone(), &fake, |options| {
        options.with_turn_intents(intents_hook).with_now(Arc::new(move || *clock_hook.lock().unwrap()))
    });
    let mut stream = open_audience_stream(&service, activity_options(), BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the snapshot").await;
    driven
        .emit_view(
            vec![user(1, "Plan dinners")],
            docs(&[("pi.live", sjson!({ "run": { "inputs": [1] }, "generation": { "message": { "content": [{ "type": "text", "text": "Mon" }] } } }))]),
        )
        .await;
    intents.announce(BOT_ID, BotTurnIntent::Stopping);
    stream.until(|s| last(&phases_of(&s.frames)) == Some(Some("stopping".to_owned())), "Stopping").await;
    *clock.lock().unwrap() = 5_000;
    driven
        .emit_view(
            vec![user(1, "Plan dinners"), assistant(2, "Mon"), user(3, "And lunches")],
            docs(&[("pi.live", sjson!({ "run": { "inputs": [3] } }))]),
        )
        .await;
    stream
        .until(
            |s| {
                last(&activities_of(&s.frames)).and_then(|a| a.get("startedAt").and_then(Value::as_f64))
                    == Some(5_000.0)
            },
            "the follow-up's run",
        )
        .await;
    assert_eq!(
        last(&activities_of(&stream.frames)),
        Some(aiden_json::json!({ "phase": "preparing", "startedAt": 5_000 })),
    );
    assert_eq!(activities_of(&stream.frames)[0].get("startedAt").and_then(Value::as_f64), Some(1_000.0),);
    stream.close().await;
    service.close().await;
}

/// ts: a Resume after a crash mid-reply reads Picking up where it left off on phones until the resumed run moves
#[tokio::test]
async fn a_resume_after_a_crash_midreply_reads_picking_up_where_it_left_off_on_phones_until_the_resumed_run_moves() {
    let stale = sjson!({ "run": { "taskId": 3, "inputs": [1] }, "generation": { "attempt": 1, "message": { "content": [{ "type": "text", "text": "Monday: soup" }] } } });
    let driven = TestConversation::new(vec![user(1, "Plan dinners")], docs(&[("pi.live", stale)]));
    let fake = fake_runtime(BotSessionState::Interrupted { submission_id: "sub_1".to_owned(), blocked: None });
    let intents = BotTurnIntents::new();
    let intents_hook = intents.clone();
    let service = running_on(driven.clone(), &fake, |options| options.with_turn_intents(intents_hook));
    let mut stream = open_audience_stream(&service, activity_options(), BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the snapshot").await;
    let first = snapshot_session(&stream.frames[0]);
    assert_eq!(first.get("activity"), Some(&Value::Null), "a paused Bot is not working");
    assert_eq!(first.get("partial").and_then(Value::as_str), Some("Monday: soup"));

    fake.set_state(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    intents.announce(BOT_ID, BotTurnIntent::Resuming);
    stream
        .until(|s| last(&phases_of(&s.frames)) == Some(Some("resuming".to_owned())), "Picking up where it left off")
        .await;

    driven
        .emit_view(
            vec![user(1, "Plan dinners")],
            docs(&[("pi.live", sjson!({ "run": { "taskId": 4, "inputs": [1] }, "generation": { "attempt": 1 } }))]),
        )
        .await;
    driven
        .emit_view(
            vec![user(1, "Plan dinners")],
            docs(&[("pi.live", sjson!({ "run": { "taskId": 4, "inputs": [1] }, "generation": { "attempt": 1, "message": { "content": [{ "type": "text", "text": "Monday" }] } } }))]),
        )
        .await;
    stream.until(|s| last(&phases_of(&s.frames)) == Some(Some("writing".to_owned())), "the resumed reply").await;
    assert_eq!(phases_of(&stream.frames), vec![None, Some("resuming".to_owned()), Some("writing".to_owned())],);
    stream.close().await;
    service.close().await;
}

/// ts: Steer and Queue reach the runtime as steer and followUp, and only the person's waiting messages are listed
#[tokio::test]
async fn steer_and_queue_reach_the_runtime_as_steer_and_followup_and_only_the_persons_waiting_messages_are_listed() {
    let driven = TestConversation::from_entries(vec![user(1, "Plan dinners")]);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let sends: Arc<Mutex<Vec<SjValue>>> = Arc::new(Mutex::new(Vec::new()));
    let sends_hook = Arc::clone(&sends);
    let runtime = runtime_variant(&fake, Some(driven.clone()), |hooks| {
        let sends = Arc::clone(&sends_hook);
        hooks.send = Some(Arc::new(move |_handle, _bot, input| {
            let sends = Arc::clone(&sends);
            Box::pin(async move {
                let mut row = sjson!({ "text": input.text });
                if let Some(when) = input.when_busy {
                    row["whenBusy"] = sjson!(when);
                }
                sends.lock().unwrap().push(row);
                let len = sends.lock().unwrap().len();
                Ok(aiden_remote_server::bots::session::RuntimeSendResult {
                    submission_id: (17 + len).to_string(),
                    deduped: false,
                })
            })
        }));
        hooks.quiet_inputs = Some(Arc::new(|_handle, _bot, ids| {
            Box::pin(async move {
                Ok(ids
                    .into_iter()
                    .map(|id| {
                        let quiet = id == "20";
                        (id, quiet)
                    })
                    .collect())
            })
        }));
    });
    let harness = bots_harness(None, true);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(empty_presets())
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_turn_intents(BotTurnIntents::new()),
    );
    let mut stream = open_audience_stream(&service, activity_options(), BOT_ID).await;
    service
        .send(
            DEVICE_ID,
            BOT_ID,
            "send-request-steer-0001",
            &aiden_json::json!({ "text": "Keep it vegetarian.", "whenBusy": "steer" }),
            AudienceOptions::default(),
        )
        .await
        .unwrap();
    service
        .send(
            DEVICE_ID,
            BOT_ID,
            "send-request-queue-0001",
            &aiden_json::json!({ "text": "Also a shopping list.", "whenBusy": "queue" }),
            AudienceOptions::default(),
        )
        .await
        .unwrap();
    service
        .send(DEVICE_ID, BOT_ID, "send-request-plain-0001", &body("Thanks!"), AudienceOptions::default())
        .await
        .unwrap();
    assert_eq!(
        *sends.lock().unwrap(),
        vec![
            sjson!({ "text": "Keep it vegetarian.", "whenBusy": "steer" }),
            sjson!({ "text": "Also a shopping list.", "whenBusy": "followUp" }),
            sjson!({ "text": "Thanks!" }),
        ],
    );
    stream.until(|s| !s.frames.is_empty(), "the snapshot").await;
    driven
        .emit_view(
            vec![user(1, "Plan dinners")],
            docs(&[
                ("pi.live", sjson!({ "run": { "inputs": [1] } })),
                ("pi.inbox", sjson!({ "items": [
                    { "id": 18, "mode": "steer", "content": [{ "type": "text", "text": "Keep it vegetarian." }] },
                    { "id": 19, "mode": "write", "entry": { "kind": "aiden.notice", "data": { "notice": "routine" } } },
                    { "id": 20, "mode": "followUp", "content": [{ "type": "text", "text": "Weekly reset: plan the week." }] },
                    { "id": 21, "mode": "followUp", "content": [{ "type": "text", "text": "Also a shopping list." }] },
                    { "id": 22, "mode": "followUp", "content": [{ "type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png" }] },
                ] })),
            ]),
        )
        .await;
    stream.until(|s| s.frames.iter().any(|f| frame_type(f) == "queued"), "the queued frame").await;
    let expected = aiden_json::json!([
        { "submissionId": "18", "mode": "steer", "text": "Keep it vegetarian." },
        { "submissionId": "21", "mode": "queue", "text": "Also a shopping list." },
    ]);
    let queued_frame = stream.frames.iter().find(|f| frame_type(f) == "queued").unwrap();
    assert_eq!(queued_frame.get("payload").and_then(|p| p.get("queued")), Some(&expected));
    assert_eq!(service.session(BOT_ID, activity_options()).await.unwrap().get("queued"), Some(&expected));
    assert!(!stream.raw.iter().any(|d| d.contains("Weekly reset")));
    stream.close().await;
    service.close().await;
}

/// ts: twenty maximum-length CJK queued messages keep every frame and snapshot inside the transport's frame limit
#[tokio::test]
async fn twenty_maximumlength_cjk_queued_messages_keep_every_frame_and_snapshot_inside_the_transports_frame_limit() {
    let driven = TestConversation::from_entries(vec![user(1, "Plan dinners")]);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let service = running_on(driven.clone(), &fake, |options| options);
    let mut stream = open_audience_stream(&service, activity_options(), BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the first snapshot").await;
    let texts: Vec<String> = (0..20).map(|index| cjk_message(&format!("m{index}"), 32_000)).collect();
    driven.emit_view(vec![user(1, "Plan dinners")], waiting_inbox(&texts)).await;
    stream.until(|s| s.frames.iter().any(|f| frame_type(f) == "queued"), "the queued frame").await;
    assert_every_frame_fits(&stream.blocks);
    let session = service.session(BOT_ID, activity_options()).await.unwrap();
    assert!(aiden_json::to_string(&session).len() <= MAX_SSE_FRAME_BYTES, "the snapshot fits");
    let queued_frames: Vec<&Value> = stream.frames.iter().filter(|f| frame_type(f) == "queued").collect();
    let shown = queued_frames.last().unwrap().get("payload").and_then(|p| p.get("queued")).unwrap().as_array().unwrap();
    assert!(!shown.is_empty() && shown.len() < 20, "some of the twenty fit, and the rest are left out");
    assert_eq!(session.get("queued"), Some(&Value::Array(shown.clone())));
    stream.close().await;
    service.close().await;
}

/// ts: the queued frame keeps the oldest messages that fit, in the order sent, and each kept text is whole
#[tokio::test]
async fn the_queued_frame_keeps_the_oldest_messages_that_fit_in_the_order_sent_and_each_kept_text_is_whole() {
    let driven = TestConversation::from_entries(vec![user(1, "Plan dinners")]);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let service = running_on(driven.clone(), &fake, |options| options);
    let mut stream = open_audience_stream(&service, activity_options(), BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the first snapshot").await;
    let mut texts: Vec<String> = (0..19).map(|index| cjk_message(&format!("m{index}"), 32_000)).collect();
    texts.push("Last, a short one.".to_owned());
    driven.emit_view(vec![user(1, "Plan dinners")], waiting_inbox(&texts)).await;
    stream.until(|s| s.frames.iter().any(|f| frame_type(f) == "queued"), "the queued frame").await;
    let queued_frames: Vec<&Value> = stream.frames.iter().filter(|f| frame_type(f) == "queued").collect();
    let queued =
        queued_frames.last().unwrap().get("payload").and_then(|p| p.get("queued")).unwrap().as_array().unwrap();
    assert!(!queued.is_empty() && queued.len() < texts.len());
    let sent_ids: Vec<String> = (0..texts.len()).map(|index| (30 + index).to_string()).collect();
    let ids: Vec<String> =
        queued.iter().filter_map(|item| item.get("submissionId").and_then(Value::as_str).map(str::to_owned)).collect();
    let shown_texts: Vec<String> =
        queued.iter().filter_map(|item| item.get("text").and_then(Value::as_str).map(str::to_owned)).collect();
    assert_eq!(ids, sent_ids[..queued.len()]);
    assert_eq!(shown_texts, texts[..queued.len()]);
    stream.close().await;
    service.close().await;
}

/// ts: a transcript near its own budget with a long partial and a full queue still fits the frame limit, and the transcript gives way
#[tokio::test]
async fn a_transcript_near_its_own_budget_with_a_long_partial_and_a_full_queue_still_fits_the_frame_limit_and_the_transcript_gives_way()
 {
    let driven = TestConversation::from_entries(vec![user(1, "Plan dinners")]);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let service = running_on(driven.clone(), &fake, |options| options);
    let mut stream = open_audience_stream(&service, activity_options(), BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the first snapshot").await;
    let transcript = vec![
        user(1, "Plan dinners"),
        assistant(2, &cjk_message("a", 64_000)),
        assistant(3, &cjk_message("b", 64_000)),
        assistant(4, &cjk_message("c", 64_000)),
        assistant(5, &cjk_message("d", 64_000)),
    ];
    let texts: Vec<String> = (0..20).map(|index| cjk_message(&format!("m{index}"), 32_000)).collect();
    let mut view_docs = waiting_inbox(&texts);
    view_docs.insert(
        "pi.live".to_owned(),
        sjson!({ "generation": { "message": { "content": [{ "type": "text", "text": cjk_message("p", 32_000) }] } } }),
    );
    driven.emit_view(transcript, view_docs).await;
    stream.until(|s| s.frames.iter().any(|f| frame_type(f) == "queued"), "the queued frame").await;
    assert_every_frame_fits(&stream.blocks);
    let session = service.session(BOT_ID, activity_options()).await.unwrap();
    assert!(aiden_json::to_string(&session).len() <= MAX_SSE_FRAME_BYTES, "the snapshot fits");
    assert!(session.get("partial").and_then(Value::as_str).is_some());
    assert!(session.get("queued").and_then(Value::as_array).is_some_and(|q| !q.is_empty()));
    assert_eq!(session.get("hasOlder"), Some(&Value::from(true)), "the transcript gave way");
    let entries = session.get("entries").and_then(Value::as_array).unwrap();
    assert_eq!(entries.last().and_then(|e| e.get("id")).and_then(Value::as_str), Some("entry_5"));
    stream.close().await;
    service.close().await;
}

/// ts: the parts that ship whole at the protocol maxima take well under half the frame limit
#[tokio::test]
async fn the_parts_that_ship_whole_at_the_protocol_maxima_take_well_under_half_the_frame_limit() {
    let escaped = "\u{0001}";
    let questions: Vec<SjValue> = (0..4)
        .map(|q| {
            sjson!({
                "question": format!("{q} {}", escaped.repeat(998)),
                "header": format!("h{q}{}", escaped.repeat(14)),
                "multiSelect": false,
                "options": (0..5).map(|o| sjson!({
                    "label": format!("o{o} {}", escaped.repeat(57)),
                    "description": format!("d{o} {}", escaped.repeat(1997)),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let question = aiden_remote_proto::bot::session::parse_bot_question(&aiden_json::json!({
        "waitId": WAIT_ID, "toolCallId": escaped.repeat(128), "questions": aj(&SjValue::Array(questions)),
    }))
    .unwrap();
    let approval = aiden_remote_proto::bot::session::parse_bot_approval(&aiden_json::json!({
        "waitId": WAIT_ID,
        "toolCallId": escaped.repeat(128),
        "toolName": escaped.repeat(120),
        "summary": escaped.repeat(2000),
        "canAllow": true,
    }))
    .unwrap();
    let bytes = aiden_json::to_string(&aiden_json::json!({ "question": question, "approval": approval })).len();
    assert!(bytes < MAX_SSE_FRAME_BYTES / 2, "the question and approval take {bytes} bytes");
}

/// ts: a partial over its share is cut from the front on a code-point boundary, keeping the newest words
#[tokio::test]
async fn a_partial_over_its_share_is_cut_from_the_front_on_a_codepoint_boundary_keeping_the_newest_words() {
    let escaped = "\u{0001}";
    let text = format!("head{}一一一一一😀", escaped.repeat(10));
    let tail = tail_within_json_bytes(&text, 25);
    assert_eq!(tail, format!("{escaped}一一一一一😀"));
    let content_bytes = |value: &str| aiden_json::to_string(&Value::from(value)).len() - 2;
    assert!(content_bytes(&tail) <= 25);
    assert!(content_bytes(&format!("{escaped}{tail}")) > 25);
    assert_eq!(tail_within_json_bytes("short", 100), "short");
    assert_eq!(tail_within_json_bytes("a😀", 3), "");
}

/// ts: the probe at the protocol maxima keeps every frame and the snapshot inside the frame limit
#[tokio::test]
async fn the_probe_at_the_protocol_maxima_keeps_every_frame_and_the_snapshot_inside_the_frame_limit() {
    let escaped = "\u{0001}";
    let escaped_message = |label: &str, code_points: usize| -> String {
        let len = label.chars().count();
        format!("{label} {}", escaped.repeat(code_points - len - 1))
    };
    let questions_json: SjValue = (0..4)
        .map(|q| {
            sjson!({
                "question": format!("{q} {}", escaped.repeat(998)),
                "header": format!("h{q}{}", escaped.repeat(14)),
                "multiSelect": false,
                "options": (0..5).map(|o| sjson!({
                    "label": format!("o{o} {}", escaped.repeat(57)),
                    "description": format!("d{o} {}", escaped.repeat(1997)),
                })).collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>()
        .into();
    let driven = TestConversation::from_entries(vec![user(1, "Plan dinners")]);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let questions = real_questions();
    let questions_hook = questions.clone();
    let service = running_on(driven.clone(), &fake, |options| {
        options.with_questions(Arc::new(questions_hook)).with_notify_bots_changed(Arc::new(|_| {}))
    });
    let mut stream = open_audience_stream(&service, activity_options(), BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the first snapshot").await;
    let texts: Vec<String> = (0..3).map(|index| escaped_message(&format!("m{index}"), 14_000)).collect();
    let mut view_docs = waiting_inbox(&texts);
    view_docs.insert(
        "pi.live".to_owned(),
        sjson!({ "generation": { "message": { "content": [{ "type": "text", "text": escaped.repeat(100_000) }] } } }),
    );
    driven.emit_view(vec![user(1, "Plan dinners"), assistant(2, &escaped.repeat(100_000))], view_docs).await;
    let signal = aiden_bot_runtime::error::BotSignal::new();
    let _asked = ask_question_future(&questions, WAIT_ID, questions_json.clone(), Some(signal.clone()));
    let kinds = ["entry", "partial", "question", "queued"];
    stream
        .until(
            |s| kinds.iter().all(|kind| s.frames.iter().any(|f| frame_type(f) == *kind)),
            "the entry, partial, question and queued frames",
        )
        .await;
    assert_every_frame_fits(&stream.blocks);
    let session = service.session(BOT_ID, activity_options()).await.unwrap();
    assert!(aiden_json::to_string(&session).len() < MAX_SSE_FRAME_BYTES);
    assert_eq!(aiden_remote_proto::bot::session::parse_bot_session(&session).unwrap(), session);
    let expected_question = aiden_remote_proto::bot::session::parse_bot_question(&aiden_json::json!({
        "waitId": WAIT_ID, "toolCallId": "call_1", "questions": aj(&questions_json),
    }))
    .unwrap();
    assert_eq!(session.get("question"), Some(&expected_question), "the question ships whole");
    assert_eq!(session.get("partial").and_then(Value::as_str), Some(escaped.repeat(100_000).as_str()));
    assert_eq!(
        session.get("queued"),
        Some(&aiden_json::json!([{ "submissionId": "30", "mode": "queue", "text": escaped_message("m0", 14_000) }])),
    );
    assert_eq!(session.get("entries"), Some(&aiden_json::json!([])));
    assert_eq!(session.get("hasOlder"), Some(&Value::from(true)));
    signal.abort("done");
    stream.close().await;
    service.close().await;
}

/// ts: a waiting input that can't be classified stays off phones and is retried, not asked again on every frame
#[tokio::test]
async fn a_waiting_input_that_cant_be_classified_stays_off_phones_and_is_retried_not_asked_again_on_every_frame() {
    let driven = TestConversation::from_entries(vec![user(1, "Plan dinners")]);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let asked: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let asked_hook = Arc::clone(&asked);
    let failing = Arc::new(AtomicBool::new(true));
    let failing_hook = Arc::clone(&failing);
    let runtime = runtime_variant(&fake, Some(driven.clone()), |hooks| {
        hooks.quiet_inputs = Some(Arc::new(move |_handle, _bot, ids| {
            let asked = Arc::clone(&asked_hook);
            let failing = Arc::clone(&failing_hook);
            Box::pin(async move {
                asked.lock().unwrap().push(ids.clone());
                if failing.load(Ordering::SeqCst) {
                    return Err(BotSessionError::with_message("", "The session could not be inspected."));
                }
                Ok(ids
                    .into_iter()
                    .map(|id| {
                        let quiet = id == "20";
                        (id, quiet)
                    })
                    .collect())
            })
        }));
    });
    let harness = bots_harness(None, true);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(empty_presets())
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_turn_intents(BotTurnIntents::new())
            .with_classify_retry_ms(300),
    );
    let mut stream = open_audience_stream(&service, activity_options(), BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the snapshot").await;
    let view_docs = docs(&[
        ("pi.live", sjson!({ "run": { "inputs": [1] } })),
        (
            "pi.inbox",
            sjson!({ "items": [
            { "id": 20, "mode": "followUp", "content": [{ "type": "text", "text": "Weekly reset: plan the week." }] },
            { "id": 21, "mode": "followUp", "content": [{ "type": "text", "text": "Also a shopping list." }] },
        ] }),
        ),
    ]);
    driven.emit_view(vec![user(1, "Plan dinners")], view_docs.clone()).await;
    driven.emit_view(vec![user(1, "Plan dinners")], view_docs).await;
    let session = service.session(BOT_ID, activity_options()).await.unwrap();
    assert_eq!(session.get("queued"), Some(&aiden_json::json!([])));
    assert_eq!(asked.lock().unwrap().len(), 1, "a failing classification is throttled, not retried on every frame");
    failing.store(false, Ordering::SeqCst);
    stream.until(|s| s.frames.iter().any(|f| frame_type(f) == "queued"), "the retried classification").await;
    let queued: Vec<Value> = stream
        .frames
        .iter()
        .filter(|f| frame_type(f) == "queued")
        .map(|f| f.get("payload").and_then(|p| p.get("queued")).cloned().unwrap_or(Value::Null))
        .collect();
    assert_eq!(
        queued,
        vec![aiden_json::json!([{ "submissionId": "21", "mode": "queue", "text": "Also a shopping list." }])],
    );
    assert_eq!(asked.lock().unwrap().len(), 2);
    assert!(!stream.raw.iter().any(|d| d.contains("Weekly reset")));
    stream.close().await;
    service.close().await;
}

/// ts: the classification pause runs on the host's clock: once it has passed, the next frame asks again
#[tokio::test]
async fn the_classification_pause_runs_on_the_hosts_clock_once_it_has_passed_the_next_frame_asks_again() {
    let driven = TestConversation::from_entries(vec![user(1, "Plan dinners")]);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let asked: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let asked_hook = Arc::clone(&asked);
    let failing = Arc::new(AtomicBool::new(true));
    let failing_hook = Arc::clone(&failing);
    let clock = Arc::new(Mutex::new(1_000i64));
    let clock_hook = Arc::clone(&clock);
    let runtime = runtime_variant(&fake, Some(driven.clone()), |hooks| {
        hooks.quiet_inputs = Some(Arc::new(move |_handle, _bot, ids| {
            let asked = Arc::clone(&asked_hook);
            let failing = Arc::clone(&failing_hook);
            Box::pin(async move {
                asked.lock().unwrap().push(ids.clone());
                if failing.load(Ordering::SeqCst) {
                    return Err(BotSessionError::with_message("", "The session could not be inspected."));
                }
                Ok(ids.into_iter().map(|id| (id, false)).collect())
            })
        }));
    });
    let harness = bots_harness(None, true);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(empty_presets())
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_turn_intents(BotTurnIntents::new())
            .with_now(Arc::new(move || *clock_hook.lock().unwrap()))
            .with_classify_retry_ms(60_000),
    );
    service.session(BOT_ID, activity_options()).await.unwrap();
    let view_docs = docs(&[
        ("pi.live", sjson!({ "run": { "inputs": [1] } })),
        (
            "pi.inbox",
            sjson!({ "items": [{ "id": 21, "mode": "followUp", "content": [{ "type": "text", "text": "Also a shopping list." }] }] }),
        ),
    ]);
    driven.emit_view(vec![user(1, "Plan dinners")], view_docs.clone()).await;
    driven.emit_view(vec![user(1, "Plan dinners")], view_docs.clone()).await;
    assert_eq!(asked.lock().unwrap().len(), 1, "within the pause");
    failing.store(false, Ordering::SeqCst);
    *clock.lock().unwrap() += 60_000;
    driven.emit_view(vec![user(1, "Plan dinners")], view_docs).await;
    assert_eq!(asked.lock().unwrap().len(), 2, "the pause is over on the host's clock");
    let session = service.session(BOT_ID, activity_options()).await.unwrap();
    assert_eq!(
        session.get("queued"),
        Some(&aiden_json::json!([{ "submissionId": "21", "mode": "queue", "text": "Also a shopping list." }])),
    );
    service.close().await;
}

/// ts: a host without bot-activity-v1 refuses whenBusy instead of guessing
#[tokio::test]
async fn a_host_without_botactivityv1_refuses_whenbusy_instead_of_guessing() {
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let service = session_service(fake.clone());
    assert!(!service.supports_activity());
    expect_error(
        service
            .send(
                DEVICE_ID,
                BOT_ID,
                "send-request-steer-0002",
                &aiden_json::json!({ "text": "Hi", "whenBusy": "steer" }),
                AudienceOptions::default(),
            )
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(None, false);
    let ungated = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime)).with_turn_intents(BotTurnIntents::new()),
    );
    assert!(!ungated.supports_activity());
    expect_error(
        ungated
            .send(
                DEVICE_ID,
                BOT_ID,
                "send-request-queue-0002",
                &aiden_json::json!({ "text": "Hi", "whenBusy": "queue" }),
                AudienceOptions::default(),
            )
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    service.close().await;
    ungated.close().await;
}

fn state_and_entries(session: &Value) -> (String, usize) {
    let state = session.get("state").and_then(Value::as_str).unwrap_or_default().to_owned();
    (state, session.get("entries").and_then(Value::as_array).map_or(0, Vec::len))
}

/// rust-only: a turn that ended before its last frame is here still reads as running, so no phone shows a
/// Bot that is done without its answer. In main the frame and the state change in the same tick
/// (aiden-remote-bot-session.ts:2130-2137).
#[tokio::test]
async fn a_turn_whose_last_entries_are_on_their_way_still_reads_as_running() {
    let driven = TestConversation::from_entries(vec![user(1, "Plan dinners")]);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let service = running_on(driven.clone(), &fake, |options| options);
    let _ = service.session(BOT_ID, activity_options()).await.unwrap();

    fake.set_state(BotSessionState::Idle);
    driven.emit_view(vec![user(1, "Plan dinners")], docs(&[("pi.live", sjson!({ "run": { "inputs": [1] } }))])).await;
    driven.go_on();
    let session = service.session(BOT_ID, activity_options()).await.unwrap();
    assert_eq!(state_and_entries(&session), ("running".to_owned(), 1), "{session:?}");

    driven.emit_view(vec![user(1, "Plan dinners"), assistant(2, "Here is a start.")], HashMap::new()).await;
    let session = service.session(BOT_ID, activity_options()).await.unwrap();
    assert_eq!(state_and_entries(&session), ("idle".to_owned(), 2), "{session:?}");
    service.close().await;
}

/// rust-only: a phone that asks while the newest frame is on its way gets that frame
#[tokio::test]
async fn a_phones_reading_waits_for_the_newest_frame() {
    let driven = TestConversation::from_entries(vec![user(1, "Plan dinners")]);
    let fake = fake_runtime(BotSessionState::Idle);
    let service = running_on(driven.clone(), &fake, |options| options);
    let _ = service.session(BOT_ID, activity_options()).await.unwrap();

    driven.go_on();
    let late = async {
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        driven.emit_view(vec![user(1, "Plan dinners"), assistant(2, "Here is a start.")], HashMap::new()).await;
    };
    let (session, ()) = tokio::join!(service.session(BOT_ID, activity_options()), late);
    let session = session.unwrap();
    assert_eq!(state_and_entries(&session), ("idle".to_owned(), 2), "{session:?}");
    service.close().await;
}
