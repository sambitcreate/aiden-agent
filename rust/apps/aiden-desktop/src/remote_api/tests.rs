use super::*;
use crate::app::App;
use crate::launch::{bootstrap, launch_env, test_profile};
use aiden_chats::NewChat;
use aiden_core::{EnvSnapshot, Platform};
use aiden_json::json;

#[test]
fn remote_chat_context_pressure_applies_configured_compaction_reserve() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = test_profile(dir.path());
    std::fs::create_dir_all(paths.user_data.join("chats")).expect("chats dir");
    bootstrap(&paths).expect("bootstrap profile");
    let env = launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
    let app = App::new(paths, env);

    let mut model_metadata = std::collections::BTreeMap::new();
    model_metadata.insert(
        "test-model".to_owned(),
        aiden_provider_prefs::types::ProviderModelMetadata {
            source: "lmstudio".to_owned(),
            context_length: Some(32_768.0),
            ..aiden_provider_prefs::types::ProviderModelMetadata::default()
        },
    );
    app.services.providers.set(vec![aiden_provider_prefs::types::Provider {
        id: "lm-studio".to_owned(),
        kind: "openai".to_owned(),
        label: "LM Studio".to_owned(),
        base_url: "http://127.0.0.1:1234/v1".to_owned(),
        models: vec!["test-model".to_owned()],
        model_metadata: Some(model_metadata),
        deployment: Some("local".to_owned()),
        ..aiden_provider_prefs::types::Provider::default()
    }]);
    let created = app
        .services
        .chats
        .create(NewChat {
            provider_id: Some("lm-studio".to_owned()),
            model: Some("test-model".to_owned()),
            ..NewChat::default()
        })
        .expect("create chat");
    let chat_id = created.get("id").and_then(Value::as_str).expect("chat id").to_owned();

    let default_prefs = crate::turns::context_lifecycle::turn_compaction_preferences(&app.services.stores);
    let before = chat_context_pressure(
        &app.services.chats,
        &app.services.sessions,
        &app.services.providers,
        &default_prefs,
        &chat_id,
        None,
        1_000,
    )
    .expect("default remote pressure");

    let budget = json!({ "reserveTokens": 12_000, "keepRecentTokens": 1_000 });
    app.services
        .config
        .set_settings(&json!({ "compactionModelOverrides": { "lm-studio/test-model": budget } }))
        .expect("save override");
    let updated_prefs = crate::turns::context_lifecycle::turn_compaction_preferences(&app.services.stores);
    let after = chat_context_pressure(
        &app.services.chats,
        &app.services.sessions,
        &app.services.providers,
        &updated_prefs,
        &chat_id,
        None,
        1_000,
    )
    .expect("overridden remote pressure");

    let field = |obj: &aiden_json::Object, key: &str| obj.get(key).and_then(Value::as_f64).expect(key);
    assert!(
        field(&after, "reservedTokens") > field(&before, "reservedTokens"),
        "{:?} -> {:?}",
        before.get("reservedTokens"),
        after.get("reservedTokens")
    );
    assert!(field(&after, "inputBudgetTokens") < field(&before, "inputBudgetTokens"));
}

#[test]
fn owed_turn_approval_refusal_never_falls_through_to_window_run_approval_and_pending_fallbacks_work() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = test_profile(dir.path());
    std::fs::create_dir_all(paths.user_data.join("chats")).expect("chats dir");
    bootstrap(&paths).expect("bootstrap profile");
    let clock = Arc::new(aiden_core::FakeClock::new(10_000));
    let mut env = launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
    env.clock = clock.clone();
    let mut app = App::new(paths, env);
    app.start(Arc::new(|| {}));
    let remote_rt = app.services.remote.runtime_for_test().expect("attached remote runtime");

    // Register an owed run on chat-1 with an owner-only tool (`classify`) approval card.
    app.services.owed_runs.insert("owed-run-1");
    app.services.host_runs.begin("owed-run-1", "chat-1", aiden_chat_orchestration::host_runs::HostRunOrigin::Headless);
    app.services.host_runs.publish(
        "owed-run-1",
        "chat:approval",
        &json!({
            "approvalId": "apr-classify",
            "toolName": "classify",
            "toolCallId": "tc-1",
            "summary": "Classify message",
            "scopes": ["once", "chat"]
        }),
    );

    // `pending_approval_for_chat` falls back to the owed card: can_allow = false, scopes = None.
    let card = remote_rt.pending_approval_for_chat("chat-1").expect("owed pending approval");
    assert_eq!(card.approval_id, "apr-classify");
    assert!(!card.can_allow, "classify cannot be allowed away from owning window");
    assert_eq!(card.scopes, None, "owner-only tool offers no scopes away from owner");
    assert!(remote_rt.pending_approval_for_chat("chat-other").is_none());

    // `approve_window_run_as_host` MUST refuse owed-turn approvals (no bypass!).
    assert!(remote_rt.is_owed_turn_approval("apr-classify"));
    assert!(!remote_rt.approve_window_run_as_host("chat-1", "apr-classify", ApprovalDecision::Allow, None));
    assert!(!remote_rt.respond_approval_from_host("chat-1", "apr-classify", ApprovalDecision::Allow, None));
    assert!(!remote_rt.respond_approval_from_host("chat-other", "apr-classify", ApprovalDecision::Deny, None));

    // Register an allowable tool (`run_command`) owed approval card to verify scope stripping (`once` dropped).
    app.services.host_runs.publish(
        "owed-run-1",
        "chat:approval",
        &json!({
            "approvalId": "apr-cmd",
            "toolName": "run_command",
            "toolCallId": "tc-2",
            "summary": "Run tests",
            "scopes": ["once", "chat", "always"]
        }),
    );
    app.services.host_runs.resolve_attention("apr-classify", None);
    let cmd_card = remote_rt.pending_approval_for_chat("chat-1").expect("allowable owed card");
    assert_eq!(cmd_card.approval_id, "apr-cmd");
    assert!(cmd_card.can_allow);
    assert_eq!(cmd_card.scopes, Some(vec![ApprovalScope::Chat, ApprovalScope::Always]));

    // Register an owed-turn question and verify `pending_question_for_chat` + chat scoping.
    app.services.host_runs.publish(
        "owed-run-1",
        "chat:questionnaire",
        &json!({
            "promptId": "q-owed-1",
            "toolCallId": "tc-q1",
            "questions": [{
                "header": "Target",
                "question": "Which target?",
                "multiSelect": false,
                "options": [
                    { "label": "Staging", "description": "Deploy to staging environment" },
                    { "label": "Production", "description": "Deploy to production environment" }
                ]
            }]
        }),
    );
    let q = remote_rt.pending_question_for_chat("chat-1").expect("owed pending question");
    assert_eq!(q.prompt_id, "q-owed-1");
    assert!(remote_rt.pending_question_for_chat("chat-other").is_none());
    assert!(remote_rt.is_owed_turn_question("q-owed-1"));
    assert!(!remote_rt.respond_question_from_host("chat-other", "q-owed-1", &json!({ "answers": [] })));

    // After the 5-minute owed-turn lifetime passes, both cards expire and are refused.
    clock.advance(5 * 60 * 1_000);
    assert!(remote_rt.pending_approval_for_chat("chat-1").is_none());
    assert!(remote_rt.pending_question_for_chat("chat-1").is_none());
    assert!(!remote_rt.respond_approval_from_host("chat-1", "apr-cmd", ApprovalDecision::Allow, None));
    assert!(!remote_rt.approve_window_run_as_host("chat-1", "apr-cmd", ApprovalDecision::Allow, None));
    assert!(!remote_rt.respond_question_from_host("chat-1", "q-owed-1", &json!({ "answers": [] })));
}
