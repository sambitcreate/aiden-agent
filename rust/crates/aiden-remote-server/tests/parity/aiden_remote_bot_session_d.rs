//! port-of: main/services/aiden-remote-bot-session.test.ts

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_remote_host::error::HostResult;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::bots::session::{
    AidenRemoteBotSessionOptions, AidenRemoteBotSessionService, AudienceOptions, BotSessionState, LessonRespond,
    PresetCreateOutcome, PresetData, PresetsPort, SettingsChangeRespond, SettingsChangesPort, SkillProposalRespond,
    SuggestionsPort, UndoLearningRespond,
};
use serde_json::json as sjson;

use base64::Engine as _;

use crate::aiden_remote_bot_session_support::*;

fn driven_service(conversation: TestConversation, fake: &Arc<TestRuntime>) -> AidenRemoteBotSessionService {
    let runtime = runtime_variant(fake, Some(conversation), |_| {});
    let harness = bots_harness(None, false);
    AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(empty_presets())
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_projector_idle_ms(60_000),
    )
}

/// ts: a device pages back from the oldest entry it holds to the start of the chat, in order and without repeats
#[tokio::test]
async fn a_device_pages_back_from_the_oldest_entry_it_holds_to_the_start_of_the_chat_in_order_and_without_repeats() {
    let history: Vec<serde_json::Value> =
        (0..260).map(|index| user(index + 1, &format!("Message {}", index + 1))).collect();
    let driven = TestConversation::from_entries(history.clone());
    let fake = fake_runtime(BotSessionState::Idle);
    let service = driven_service(driven, &fake);
    let session = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert_eq!(session.get("hasOlder").and_then(Value::as_bool), Some(true));
    let initial_entries = session.get("entries").and_then(Value::as_array).unwrap();
    let mut texts: Vec<String> =
        initial_entries.iter().filter_map(|e| e.get("text").and_then(Value::as_str).map(str::to_owned)).collect();
    let mut before = initial_entries[0].get("id").and_then(Value::as_str).unwrap().to_owned();
    let mut has_older = true;
    let mut pages = 0;
    while has_older {
        let page = service.older_entries(BOT_ID, &before, Some(25), AudienceOptions::default()).await.unwrap();
        assert_eq!(page.get("epoch"), session.get("epoch"), "a page names the session it belongs to");
        let entries = page.get("entries").and_then(Value::as_array).unwrap();
        assert!(!entries.is_empty() && entries.len() <= 25);
        let mut next =
            entries.iter().filter_map(|e| e.get("text").and_then(Value::as_str).map(str::to_owned)).collect::<Vec<_>>();
        next.extend(texts);
        texts = next;
        before = entries[0].get("id").and_then(Value::as_str).unwrap().to_owned();
        has_older = page.get("hasOlder").and_then(Value::as_bool).unwrap();
        pages += 1;
    }
    assert!(pages >= 3);
    let expected: Vec<String> = (1..=260).map(|i| format!("Message {i}")).collect();
    assert_eq!(texts, expected);
    expect_error(
        service.older_entries(BOT_ID, "entry_this_device_never_saw", None, AudienceOptions::default()).await,
        ErrorCode::OperationStale,
        409,
    );
    expect_error(
        service.older_entries(BOT_ID, &before, Some(0), AudienceOptions::default()).await,
        ErrorCode::InvalidRequest,
        400,
    );
    service.close().await;
}

struct FakeSettings {
    answers: Arc<Mutex<Vec<Vec<String>>>>,
}
impl SettingsChangesPort for FakeSettings {
    fn respond(
        &self,
        bot_id: String,
        change_id: String,
        decision: String,
    ) -> BoxFut<'static, HostResult<SettingsChangeRespond>> {
        self.answers.lock().unwrap().push(vec!["settings".into(), bot_id, change_id, decision.clone()]);
        Box::pin(async move {
            Ok(if decision == "undo" {
                SettingsChangeRespond::Refused { message: "This setting changed since. Undo it in Settings.".into() }
            } else {
                SettingsChangeRespond::Ok { status: "applied".into(), message: None }
            })
        })
    }
}

struct FakeSuggestions {
    answers: Arc<Mutex<Vec<Vec<String>>>>,
}
impl SuggestionsPort for FakeSuggestions {
    fn respond_skill(
        &self,
        bot_id: String,
        proposal_id: String,
        decision: String,
    ) -> BoxFut<'static, HostResult<SkillProposalRespond>> {
        self.answers.lock().unwrap().push(vec!["skill".into(), bot_id, proposal_id, decision.clone()]);
        Box::pin(async move {
            Ok(SkillProposalRespond::Ok(if decision == "add" { "added".into() } else { "dismissed".into() }))
        })
    }
    fn respond_lesson(
        &self,
        _bot_id: String,
        lesson_id: String,
        _decision: String,
    ) -> BoxFut<'static, HostResult<LessonRespond>> {
        Box::pin(async move {
            Ok(if lesson_id == "lesson_answered" {
                LessonRespond::Code("answered".into())
            } else {
                LessonRespond::Code("not_found".into())
            })
        })
    }
    fn remove_lesson(&self, bot_id: String, lesson_id: String) -> BoxFut<'static, HostResult<bool>> {
        self.answers.lock().unwrap().push(vec!["remove".into(), bot_id, lesson_id.clone()]);
        Box::pin(async move { Ok(lesson_id == "lesson_61") })
    }
    fn undo_learning(&self, _bot_id: String, change_id: String) -> BoxFut<'static, HostResult<UndoLearningRespond>> {
        Box::pin(async move {
            Ok(if change_id == "learning_gone" {
                UndoLearningRespond::Code("not_found".into())
            } else {
                UndoLearningRespond::Code("conflict".into())
            })
        })
    }
}

/// ts: revision 61: settings changes and suggestions reach only devices that opted in, and answers go through the Bot's services
#[tokio::test]
async fn revision_61_settings_changes_and_suggestions_reach_only_devices_that_opted_in_and_answers_go_through_the_bots_services()
 {
    let driven = TestConversation::from_entries(vec![
        user(1, "Rename yourself Planner."),
        sjson!({ "id": 2, "kind": "aiden.bot-settings-change", "data": { "changeId": "change_61", "mode": "held", "fields": ["name"], "lines": ["Name: Chief → Planner"] } }),
        sjson!({ "id": 3, "kind": "aiden.lesson-learned", "data": { "lessonId": "lesson_61", "lesson": "Prices in euros." } }),
        sjson!({ "id": 4, "kind": "aiden.skill-proposal", "data": { "proposalId": "skill_short", "name": "Invoices", "description": "Read invoices", "origin": "bot", "preview": "# Invoices\nRead the total first.", "update": false } }),
        sjson!({ "id": 5, "kind": "aiden.skill-proposal", "data": { "proposalId": "skill_long", "name": "Reports", "description": "Write reports", "origin": "bot", "preview": format!("# Reports\n{}", "Use plain words. ".repeat(4_000)), "update": false } }),
    ]);
    let fake = fake_runtime(BotSessionState::Idle);
    let answers: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let runtime = runtime_variant(&fake, Some(driven), |_| {});
    let harness = bots_harness(None, false);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(empty_presets())
            .with_settings_changes(Arc::new(FakeSettings { answers: Arc::clone(&answers) }))
            .with_suggestions(Arc::new(FakeSuggestions { answers: Arc::clone(&answers) }))
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_projector_idle_ms(60_000),
    );
    let types_of = |session: Value| -> Vec<String> {
        session
            .get("entries")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .filter_map(|e| e.get("type").and_then(Value::as_str).map(str::to_owned))
            .collect()
    };
    assert_eq!(types_of(service.session(BOT_ID, AudienceOptions::default()).await.unwrap()), vec!["message"]);
    assert_eq!(
        types_of(
            service
                .session(BOT_ID, AudienceOptions { settings_changes: true, ..AudienceOptions::default() })
                .await
                .unwrap()
        ),
        vec!["message", "settings_change"],
    );
    assert_eq!(
        types_of(
            service.session(BOT_ID, AudienceOptions { suggestions: true, ..AudienceOptions::default() }).await.unwrap()
        ),
        vec!["message", "lesson", "skill_proposal", "skill_proposal"],
    );
    let session = service
        .session(BOT_ID, AudienceOptions { settings_changes: true, suggestions: true, ..AudienceOptions::default() })
        .await
        .unwrap();
    assert_eq!(aiden_remote_proto::bot::session::parse_bot_session(&session).unwrap(), session);
    let skills: Vec<Value> = session
        .get("entries")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter(|e| e.get("type").and_then(Value::as_str) == Some("skill_proposal"))
        .cloned()
        .collect();
    let truncated: Vec<bool> =
        skills.iter().map(|e| e.get("previewTruncated").and_then(Value::as_bool) == Some(true)).collect();
    assert_eq!(truncated, vec![false, true], "a preview cut to fit says so");

    assert_eq!(
        service
            .respond_settings_change(BOT_ID, "change_61", &aiden_json::json!({ "decision": "apply" }))
            .await
            .unwrap(),
        aiden_json::json!({ "changeId": "change_61", "status": "applied" }),
    );
    expect_error(
        service.respond_settings_change(BOT_ID, "change_61", &aiden_json::json!({ "decision": "undo" })).await,
        ErrorCode::RevisionConflict,
        409,
    );
    expect_error(
        service.respond_settings_change(BOT_ID, "change_61", &aiden_json::json!({ "decision": "edit" })).await,
        ErrorCode::InvalidRequest,
        400,
    );
    expect_error(
        service.respond_lesson(BOT_ID, "lesson_bogus", &aiden_json::json!({ "decision": "keep" })).await,
        ErrorCode::NotFound,
        404,
    );
    expect_error(
        service.respond_lesson(BOT_ID, "lesson_answered", &aiden_json::json!({ "decision": "keep" })).await,
        ErrorCode::NotFound,
        404,
    );
    expect_error(
        service.undo_learning(BOT_ID, "learning_61", &aiden_json::json!({})).await,
        ErrorCode::RevisionConflict,
        409,
    );
    expect_error(
        service.undo_learning(BOT_ID, "learning_gone", &aiden_json::json!({})).await,
        ErrorCode::NotFound,
        404,
    );
    expect_error(
        service.remove_lesson(BOT_ID, "lesson_61", &aiden_json::json!({ "extra": true })).await,
        ErrorCode::InvalidRequest,
        400,
    );
    expect_error(service.remove_lesson(BOT_ID, "lesson_bogus", &aiden_json::json!({})).await, ErrorCode::NotFound, 404);
    assert_eq!(
        service.remove_lesson(BOT_ID, "lesson_61", &aiden_json::json!({})).await.unwrap(),
        aiden_json::json!({ "lessonId": "lesson_61", "status": "retired" }),
    );
    expect_error(
        service.respond_skill_proposal(BOT_ID, "skill_long", &aiden_json::json!({ "decision": "add" })).await,
        ErrorCode::RevisionConflict,
        409,
    );
    expect_error(
        service.respond_skill_proposal(BOT_ID, "skill_unseen", &aiden_json::json!({ "decision": "add" })).await,
        ErrorCode::NotFound,
        404,
    );
    assert_eq!(
        service
            .respond_skill_proposal(BOT_ID, "skill_long", &aiden_json::json!({ "decision": "dismiss" }))
            .await
            .unwrap(),
        aiden_json::json!({ "proposalId": "skill_long", "status": "dismissed" }),
    );
    assert_eq!(
        service.respond_skill_proposal(BOT_ID, "skill_short", &aiden_json::json!({ "decision": "add" })).await.unwrap(),
        aiden_json::json!({ "proposalId": "skill_short", "status": "added" }),
    );
    assert_eq!(
        *answers.lock().unwrap(),
        vec![
            vec!["settings", BOT_ID, "change_61", "apply"],
            vec!["settings", BOT_ID, "change_61", "undo"],
            vec!["remove", BOT_ID, "lesson_bogus"],
            vec!["remove", BOT_ID, "lesson_61"],
            vec!["skill", BOT_ID, "skill_long", "dismiss"],
            vec!["skill", BOT_ID, "skill_short", "add"],
        ],
        "a refused Add never reaches the Bot's skill service",
    );
    service.close().await;
}

struct FakePresets {
    presets: Vec<PresetData>,
    created: Arc<Mutex<Vec<(String, String, Option<u64>)>>>,
    existing: HashMap<String, String>,
    stale_version: u64,
}
impl PresetsPort for FakePresets {
    fn list(&self) -> Vec<PresetData> {
        self.presets.clone()
    }
    fn create(
        &self,
        preset_id: String,
        audience_id: String,
        version: Option<u64>,
    ) -> BoxFut<'static, HostResult<PresetCreateOutcome>> {
        self.created.lock().unwrap().push((preset_id.clone(), audience_id, version));
        let stale = version.is_some_and(|v| v != self.stale_version);
        Box::pin(async move {
            if stale {
                return Err(service_error(
                    ErrorCode::RevisionConflict,
                    aiden_bot_runtime::bot_starter::BOT_TEMPLATE_STALE_MESSAGE,
                    409,
                ));
            }
            Ok(PresetCreateOutcome { bot_id: BOT_ID.to_owned(), created: false })
        })
    }
    fn preset_bots(&self) -> Option<BoxFut<'static, HostResult<HashMap<String, String>>>> {
        let existing = self.existing.clone();
        Some(Box::pin(async move { Ok(existing) }))
    }
}

/// ts: revision 61 templates: holders see versions and Open, and a stale version is refused
#[tokio::test]
async fn revision_61_templates_holders_see_versions_and_open_and_a_stale_version_is_refused() {
    let preset = preset_list().into_iter().next().expect("preset");
    let created = Arc::new(Mutex::new(Vec::new()));
    let presets = Arc::new(FakePresets {
        stale_version: preset.version,
        presets: vec![preset.clone()],
        created: Arc::clone(&created),
        existing: HashMap::from([(preset.id.clone(), BOT_ID.to_owned())]),
    });
    let fake = fake_runtime(BotSessionState::Idle);
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(None, false);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(presets)
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_projector_idle_ms(60_000),
    );
    assert!(service.supports_templates());
    let listed = service.templates().await.unwrap();
    let row = listed
        .get("presets")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .find(|r| r.get("id").and_then(Value::as_str) == Some(preset.id.as_str()))
        .unwrap();
    assert_eq!(row.get("version").and_then(Value::as_f64), Some(preset.version as f64));
    assert_eq!(
        row.get("existingBotId").and_then(Value::as_str),
        Some(BOT_ID),
        "a template that already made a Bot offers Open"
    );
    assert_eq!(row.get("instructions").and_then(Value::as_str), Some(preset.instructions.as_str()));
    let stale = service
        .create_from_preset(
            DEVICE_ID,
            "template-key-0000000061a",
            &aiden_json::json!({ "presetId": preset.id, "version": preset.version + 1 }),
            true,
        )
        .await;
    let error = expect_error(stale, ErrorCode::RevisionConflict, 409);
    assert_eq!(error.as_service_error().message, aiden_bot_runtime::bot_starter::BOT_TEMPLATE_STALE_MESSAGE);
    expect_error(
        service
            .create_from_preset(
                DEVICE_ID,
                "template-key-0000000061b",
                &aiden_json::json!({ "presetId": preset.id, "version": preset.version }),
                false,
            )
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    let opened = service
        .create_from_preset(
            DEVICE_ID,
            "template-key-0000000061c",
            &aiden_json::json!({ "presetId": preset.id, "version": preset.version }),
            true,
        )
        .await
        .unwrap();
    assert_eq!(opened.get("created"), Some(&Value::from(false)));
    let versions: Vec<Option<u64>> = created.lock().unwrap().iter().map(|(_, _, v)| *v).collect();
    assert_eq!(versions, vec![Some(preset.version + 1), Some(preset.version)]);
    service.close().await;
}

fn connect_card_service_plain(
    driven: TestConversation,
    connected: Arc<Mutex<std::collections::HashSet<String>>>,
) -> AidenRemoteBotSessionService {
    let fake = fake_runtime(BotSessionState::Idle);
    let runtime = runtime_variant(&fake, Some(driven), |_| {});
    let harness = bots_harness(None, false);
    AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(empty_presets())
            .with_connect_card_status(Arc::new(move |_bot, plugin, _reason, current| {
                let connected = Arc::clone(&connected);
                Box::pin(async move {
                    Ok(if connected.lock().unwrap().contains(&plugin) { "connected".to_owned() } else { current })
                })
            })),
    )
}

/// ts: a refused phone key retries only after the host folder display becomes representable
#[tokio::test]
async fn a_refused_phone_key_retries_only_after_the_host_folder_display_becomes_representable() {
    use aiden_bots::plans::model::{
        BotPlanItem, BotPlanItemView, BotPlanStatus, BotPlanStepStatus, BotPlanStepView, BotPlanView, PlanFileAccess,
        bot_plan_item_view,
    };
    use aiden_remote_server::bots::session::{PlansPort, Subscription};
    let view = Arc::new(Mutex::new(BotPlanView {
        plan_id: "folder-plan".to_owned(),
        bot_id: BOT_ID.to_owned(),
        status: BotPlanStatus::Pending,
        title: "Read".to_owned(),
        why: "Review".to_owned(),
        steps: vec![BotPlanStepView { text: "Open".to_owned(), status: BotPlanStepStatus::Pending }],
        items: vec![bot_plan_item_view(
            &BotPlanItem::Files {
                id: "i1".to_owned(),
                path: format!("/Volumes/{}Family Photos", "parent/".repeat(140)),
                access: PlanFileAccess::Write,
                grant: true,
            },
            0,
        )],
        expires_at: None,
        revision: 1,
        from: None,
    }));
    let responses = Arc::new(Mutex::new(0usize));
    struct Plans {
        view: Arc<Mutex<BotPlanView>>,
        responses: Arc<Mutex<usize>>,
    }
    impl PlansPort for Plans {
        fn current(
            &self,
            _bot_id: String,
            plan_id: Option<String>,
        ) -> BoxFut<'static, HostResult<Option<BotPlanView>>> {
            let view = self.view.lock().unwrap().clone();
            Box::pin(async move {
                Ok(if plan_id.is_none() || plan_id.as_deref() == Some(view.plan_id.as_str()) {
                    Some(view)
                } else {
                    None
                })
            })
        }
        fn respond(&self, _bot_id: String, _plan_id: String, _decision: String) -> BoxFut<'static, HostResult<String>> {
            *self.responses.lock().unwrap() += 1;
            let view = Arc::clone(&self.view);
            Box::pin(async move {
                view.lock().unwrap().status = BotPlanStatus::Active;
                Ok("done".to_owned())
            })
        }
        fn on_change(&self, _listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription {
            Subscription::new(|| {})
        }
    }
    let fake = fake_runtime(BotSessionState::Idle);
    let harness = bots_harness(None, false);
    let runtime = runtime_variant(&fake, None, |_| {});
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_plans(Arc::new(Plans { view: Arc::clone(&view), responses: Arc::clone(&responses) })),
    );
    let approve_body = aiden_json::json!({ "decision": "approve" });
    expect_error(
        service.respond_plan(DEVICE_ID, BOT_ID, "folder-plan", "display-retry-key-001", &approve_body).await,
        ErrorCode::PlanExpired,
        409,
    );
    expect_error(
        service.respond_plan(DEVICE_ID, BOT_ID, "folder-plan", "display-retry-key-001", &approve_body).await,
        ErrorCode::PlanExpired,
        409,
    );
    assert_eq!(*responses.lock().unwrap(), 0);
    assert_eq!(view.lock().unwrap().status, BotPlanStatus::Pending);
    view.lock().unwrap().items = vec![bot_plan_item_view(
        &BotPlanItem::Files {
            id: "i1".to_owned(),
            path: "/Volumes/Family Photos".to_owned(),
            access: PlanFileAccess::Write,
            grant: true,
        },
        0,
    )];
    assert_eq!(
        service.respond_plan(DEVICE_ID, BOT_ID, "folder-plan", "display-retry-key-001", &approve_body).await.unwrap(),
        aiden_json::json!({ "planId": "folder-plan", "status": "active" })
    );
    assert_eq!(*responses.lock().unwrap(), 1);
    service.respond_plan(DEVICE_ID, BOT_ID, "folder-plan", "display-retry-key-001", &approve_body).await.unwrap();
    assert_eq!(*responses.lock().unwrap(), 1);
    let _ = BotPlanItemView {
        id: String::new(),
        line: String::new(),
        details: Vec::new(),
        used: None,
        max: None,
        file_scope: None,
    };
    service.close().await;
}

/// ts: streaming 100 pi.live frames with unchanged entries skips transcript re-projection and caches sharedImage lookups until reset
#[tokio::test]
async fn streaming_100_pilive_frames_with_unchanged_entries_skips_transcript_reprojection_and_caches_sharedimage_lookups_until_reset()
 {
    let history = vec![
        user(1, "Show the chart"),
        shared_image_entry(2, "chart.png", PNG_BASE64, "image/png"),
        assistant(3, "Halfway through"),
        notice(4, sjson!({ "notice": "interrupted", "requestId": "req-interrupted" })),
        user(5, "Keep going"),
    ];
    let driven = TestConversation::from_entries(history.clone());
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_live".to_owned() });
    let service = driven_service(driven.clone(), &fake);
    let mut stream = open_audience_stream(
        &service,
        AudienceOptions { activity: true, images: true, ..AudienceOptions::default() },
        BOT_ID,
    )
    .await;
    stream.until(|s| !s.frames.is_empty(), "the initial snapshot").await;
    let initial_entries = snapshot_session(&stream.frames[0]).get("entries").and_then(Value::as_array).unwrap().clone();
    let interrupted =
        initial_entries.iter().find(|e| e.get("id").and_then(Value::as_str) == Some("entry_3")).expect("entry_3");
    assert_eq!(interrupted.get("interrupted"), Some(&Value::from(true)));

    let first_image = service.shared_image(BOT_ID, "entry_2").await.unwrap();
    let png_bytes = base64::engine::general_purpose::STANDARD.decode(PNG_BASE64).unwrap();
    assert_eq!(first_image.bytes, png_bytes);

    for index in 1..=100 {
        driven
            .emit_view(
                history.clone(),
                docs(&[(
                    "pi.live",
                    sjson!({ "run": { "taskId": 1, "inputs": [5] }, "generation": { "attempt": 1, "message": { "content": [{ "type": "text", "text": format!("Token {index}") }] } } }),
                )]),
            )
            .await;
    }
    stream
        .until(
            |s| {
                s.frames.iter().any(|f| {
                    frame_type(f) == "partial"
                        && f.get("payload").and_then(|p| p.get("text")).and_then(Value::as_str) == Some("Token 100")
                })
            },
            "the 100th partial frame",
        )
        .await;
    let second_image = service.shared_image(BOT_ID, "entry_2").await.unwrap();
    let third_image = service.shared_image(BOT_ID, "entry_2").await.unwrap();
    assert_eq!(second_image.bytes, first_image.bytes);
    assert_eq!(third_image.bytes, first_image.bytes);
    let seqs: Vec<u64> = stream.frames.iter().map(frame_seq).collect();
    assert!(seqs.iter().enumerate().all(|(i, seq)| *seq == seqs[0] + i as u64));

    fake.set_state(BotSessionState::Idle);
    let after_reset = vec![sjson!({ "id": 10, "kind": "pi.reset", "head": 11 }), user(11, "Fresh turn")];
    driven.emit_view(after_reset, HashMap::new()).await;
    stream
        .until(|s| s.frames.iter().filter(|f| frame_type(f) == "snapshot").count() >= 2, "the post-reset snapshot")
        .await;
    let latest = stream.frames.iter().rev().find(|f| frame_type(f) == "snapshot").unwrap();
    let texts: Vec<String> = snapshot_session(latest)
        .get("entries")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|e| e.get("text").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(texts, vec!["Fresh turn"]);
    expect_error(service.shared_image(BOT_ID, "entry_2").await.map(|_| Value::Null), ErrorCode::NotFound, 404);
    stream.close().await;
    service.close().await;
}

/// ts: refreshConnectCards invalidates cached projections after pi.live streaming and broadcasts a snapshot when card status changes
#[tokio::test]
async fn refreshconnectcards_invalidates_cached_projections_after_pilive_streaming_and_broadcasts_a_snapshot_when_card_status_changes()
 {
    let history = vec![user(1, "Connect Gmail"), connect_card(2, "gmail", "pending"), user(3, "Wait for setup")];
    let driven = TestConversation::from_entries(history.clone());
    let connected = Arc::new(Mutex::new(std::collections::HashSet::new()));
    let service = connect_card_service_plain(driven.clone(), Arc::clone(&connected));
    let mut stream = open_stream(&service, BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the initial snapshot").await;
    driven.emit_partial(history.clone(), Some("Checking…")).await;
    stream.until(|s| s.frames.iter().any(|f| frame_type(f) == "partial"), "streamed partial").await;

    connected.lock().unwrap().insert("gmail".to_owned());
    service.refresh_connect_cards().await;
    stream
        .until(
            |s| {
                s.frames.iter().filter(|f| frame_type(f) == "snapshot").count() >= 2
                    && s.frames.iter().any(|frame| {
                        frame_type(frame) == "snapshot"
                            && snapshot_session(frame).get("entries").and_then(Value::as_array).is_some_and(|entries| {
                                entries.iter().any(|e| {
                                    e.get("type").and_then(Value::as_str) == Some("connect_card")
                                        && e.get("status").and_then(Value::as_str) == Some("connected")
                                })
                            })
                    })
            },
            "the connected card snapshot",
        )
        .await;

    connected.lock().unwrap().remove("gmail");
    driven.emit_partial(history, Some("Checking again…")).await;
    stream
        .until(
            |s| {
                s.frames.iter().any(|frame| {
                    frame_type(frame) == "entry"
                        && frame
                            .get("payload")
                            .and_then(|p| p.get("entry"))
                            .and_then(|e| e.get("type"))
                            .and_then(Value::as_str)
                            == Some("connect_card")
                        && frame
                            .get("payload")
                            .and_then(|p| p.get("entry"))
                            .and_then(|e| e.get("status"))
                            .and_then(Value::as_str)
                            == Some("pending")
                }) && s.frames.iter().any(|frame| {
                    frame_type(frame) == "partial"
                        && frame.get("payload").and_then(|p| p.get("text")).and_then(Value::as_str)
                            == Some("Checking again…")
                })
            },
            "the reverted pending card update",
        )
        .await;
    let seqs: Vec<u64> = stream.frames.iter().map(frame_seq).collect();
    assert!(seqs.iter().enumerate().all(|(i, seq)| *seq == seqs[0] + i as u64));
    stream.close().await;
    service.close().await;
}
