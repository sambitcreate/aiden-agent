use std::sync::Arc;

use super::*;
use crate::app::{App, LaunchEnv};
use aiden_bots::types::BotCreateInput;

#[test]
fn only_a_matching_answer_confirms_a_change() {
    let outcome = |channel: &str, input: &Value, reply: Value| change_outcome(channel, input, &Ok(reply));
    let watch = json!({ "id": "w-1", "mutationId": "m-1" });
    let run = "bots:connectorWatches:runNow";
    assert_eq!(outcome(run, &watch, json!({ "id": "w-1", "revision": "r" })), ChangeOutcome::Confirmed);
    assert_eq!(outcome(run, &watch, json!({ "id": "w-2", "revision": "r" })), ChangeOutcome::Unknown);
    assert_eq!(outcome(run, &watch, json!({ "ok": false, "code": "unavailable" })), ChangeOutcome::Refused);
    assert_eq!(change_outcome(run, &watch, &Err("lost".to_owned())), ChangeOutcome::Unknown);

    let peers = "bots:peers:mutate";
    assert_eq!(outcome(peers, &json!({}), json!({ "ok": false, "code": "unavailable" })), ChangeOutcome::Unknown);
    assert_eq!(outcome(peers, &json!({}), json!({ "ok": false, "code": "conflict" })), ChangeOutcome::Refused);

    let stop = json!({ "mutation": { "action": "stop_and_dismiss", "mutationId": "m-1" } });
    let stopped = |state: &str| json!({ "ok": true, "mutationId": "m-1", "stop": { "state": state } });
    assert_eq!(outcome("bots:openWork:mutate", &stop, stopped("requested")), ChangeOutcome::Unknown);
    assert_eq!(outcome("bots:openWork:mutate", &stop, stopped("stopped")), ChangeOutcome::Confirmed);
    assert_eq!(
        outcome("bots:openWork:mutate", &stop, json!({ "ok": true, "mutationId": "m-1" })),
        ChangeOutcome::Unknown
    );
}

fn test_app() -> (tempfile::TempDir, App) {
    let dir = tempfile::tempdir().expect("tempdir");
    let env = LaunchEnv {
        platform: aiden_core::Platform::MacOs,
        env_snapshot: aiden_core::EnvSnapshot::empty(),
        clock: Arc::new(aiden_core::SystemClock::new()),
        ids: Arc::new(aiden_core::SequentialIds::new(1, 1)),
        child_env: Vec::new(),
        dark: false,
        viewport: (1280.0, 800.0),
        version: "0.5.0-test".to_owned(),
        opener: Arc::new(aiden_core::RecordingOpener::default()),
        redirect: None,
        transcript_image_allow_address: None,
    };
    let paths = crate::launch::test_profile(dir.path());
    crate::launch::bootstrap(&paths).expect("bootstrap");
    let mut app = App::new(paths, env);
    let bot = app
        .services
        .bots
        .runtime
        .bot_store
        .create_with_id("bot-ui-test", &BotCreateInput::new("Planner", "Helps plan meals"))
        .expect("seed bot");
    app.bots_ui.open_bot(Some(&bot), &bot.id);
    app.bots_ui.panel_open = true;
    (dir, app)
}

#[test]
fn learning_panel_reads_real_history_and_undo_and_remove_work() {
    let (_dir, mut app) = test_app();
    let runtime = Arc::clone(&app.services.bots.runtime);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    std::fs::create_dir_all(app.paths.user_data.join("bots").join("bot-ui-test")).expect("bot profile dir");
    runtime
        .memory
        .apply(
            "bot-ui-test",
            aiden_bots::memory::BotMemoryTarget::Memory,
            &[aiden_bots::memory::BotMemoryOperation::Add { content: "Likes green tea.".to_owned() }],
            &Default::default(),
        )
        .expect("memory add");
    let view = runtime.memory.view("bot-ui-test").expect("memory view");
    let entry_id = view.memory.entries[0].id.clone();
    let before = crate::bots::tools::memory_text_from_view(&view);
    let edited = rt
        .block_on(app.services.bots.call(
            "bots:memory:edit",
            json!({
                "botId": "bot-ui-test",
                "edit": { "kind": "replace", "target": "memory", "entryId": entry_id, "text": "Likes oolong tea." }
            }),
        ))
        .expect("memory edit");
    assert_eq!(edited.get("ok").and_then(Value::as_bool), Some(true));

    // A hand edit isn't learning; a tidy is.
    let after = crate::bots::tools::memory_text_from_view(&runtime.memory.view("bot-ui-test").expect("view"));
    runtime
        .services
        .record_learning_change(aiden_bots::learning::BotLearningChangeInput {
            bot_id: "bot-ui-test".to_owned(),
            kind: "memory_tidy".to_owned(),
            summary: "Tidied memory".to_owned(),
            target: aiden_bots::learning::BotLearningTarget::Memory,
            before: Some(before),
            after: Some(after),
            fingerprint_before: None,
        })
        .expect("record tidy");
    let learning =
        rt.block_on(app.services.bots.read_part("bot-ui-test", BotPanelPart::Learning)).expect("learning get");
    assert!(learning.get("changes").and_then(Value::as_array).is_some_and(|changes| !changes.is_empty()));
    let change_id = learning["changes"][0]["id"].as_str().expect("change id").to_owned();
    land(&mut app, BotPanelPart::Learning, Ok(learning));
    assert!(!app.bots_ui.learning_overview.changes.is_empty());
    assert_eq!(app.bots_ui.learning_overview.changes[0].id, change_id);

    let added_lesson = runtime
        .services
        .lessons
        .add(
            "bot-ui-test",
            aiden_bots::lessons::BotLessonAddInput {
                scope: aiden_bots::lessons::BotLessonScope::Bot,
                cue: "Formatting".to_owned(),
                lesson: "Keep answers short.".to_owned(),
                component: "output_format".to_owned(),
                evidence: vec!["run-1".to_owned()],
                verdict: "helped".to_owned(),
                source: "reflection".to_owned(),
                status: aiden_bots::lessons::BotLessonStatus::Active,
                retires: None,
            },
        )
        .expect("add lesson");
    let lesson_id = match added_lesson {
        aiden_bots::lessons::BotLessonAddOutcome::Added { lesson, .. } => lesson.id,
        other => panic!("expected added lesson, got {other:?}"),
    };
    let kept = |learning: &serde_json::Value| {
        learning["lessons"].as_array().is_some_and(|lessons| {
            lessons.iter().any(|lesson| lesson["lesson"].as_str() == Some("Keep answers short."))
        })
    };
    let learning =
        rt.block_on(app.services.bots.read_part("bot-ui-test", BotPanelPart::Learning)).expect("learning with lesson");
    assert!(kept(&learning));
    let removed = rt
        .block_on(
            app.services.bots.call("bots:lessons:remove", json!({ "botId": "bot-ui-test", "lessonId": lesson_id })),
        )
        .expect("lesson remove");
    assert_eq!(removed.get("ok").and_then(Value::as_bool), Some(true));
    let learning =
        rt.block_on(app.services.bots.read_part("bot-ui-test", BotPanelPart::Learning)).expect("learning after lesson");
    assert!(!kept(&learning));
    let undone = rt
        .block_on(
            app.services.bots.call("bots:learning:undo", json!({ "botId": "bot-ui-test", "changeId": change_id })),
        )
        .expect("learning undo");
    assert_eq!(undone.get("ok").and_then(Value::as_bool), Some(true));
    let restored = runtime.memory.view("bot-ui-test").expect("restored memory");
    assert_eq!(restored.memory.entries[0].text, "Likes green tea.");
}

#[test]
fn panel_show_updates_browser_computer_watches_and_handoff_state() {
    let (_dir, mut app) = test_app();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    if app.services.bots.runtime.managed_workspace.resolve("bot-ui-test").is_err() {
        app.services.bots.runtime.managed_workspace.provision("bot-ui-test", None).expect("provision");
    }
    let browser =
        rt.block_on(app.services.bots.read_part("bot-ui-test", BotPanelPart::Browser)).expect("browser workspace");
    let workspace_id = browser["workspaceId"].as_str().expect("workspace id").to_owned();
    assert!(!workspace_id.is_empty());
    land(&mut app, BotPanelPart::Browser, Ok(browser));
    assert_eq!(app.bots_ui.browser_tab.workspace_id, workspace_id);

    let computers = json!({
        "supported": true,
        "status": {
            "setup": { "kind": "ready", "baseVersion": "13", "baseBuild": "20261123-2671", "updateAvailable": false },
            "settings": { "maxRunning": 2, "idleStopMinutes": 10, "defaultComputerMode": "shared" },
            "diskUsedBytes": 0,
            "vms": [],
            "computers": [],
            "requirements": {
                "downloadBytes": 1,
                "baseDiskBytes": 1,
                "setupFreeBytes": 1,
                "memoryPerComputerBytes": 1,
                "baseVersion": "13",
                "maxRunningLimit": 2
            }
        }
    });
    land(&mut app, BotPanelPart::Computer, Ok(computers));
    assert!(app.bots_ui.computer_section.status.is_some());
    assert!(!app.bots_ui.computer_section.status_error);

    let watches = json!({
        "supported": true,
        "templates": [{
            "id": "mail_messages",
            "kind": "email",
            "label": "New emails",
            "available": true
        }],
        "watches": [{
            "id": "w-1",
            "botId": "bot-ui-test",
            "name": "Receipts",
            "prompt": "File receipts",
            "condition": { "kind": "email", "unreadOnly": false },
            "everyMinutes": 30,
            "revision": "r1",
            "templateId": "mail_messages",
            "enabled": true,
            "state": "waiting"
        }]
    });
    land(&mut app, BotPanelPart::Watches, Ok(watches));
    assert!(app.bots_ui.connector_watches.supported);
    assert_eq!(app.bots_ui.connector_watches.templates.len(), 1);
    assert_eq!(app.bots_ui.connector_watches.watches.len(), 1);
    assert_eq!(app.bots_ui.connector_watches.watches[0].name, "Receipts");

    land(&mut app, BotPanelPart::Handoff, Ok(json!({ "waitId": "wait-1", "opened": "browser" })));
    assert!(app.bots_ui.panel_open);
    assert_eq!(app.bots_ui.panel_tab, "browser");
    assert!(!app.bots_ui.chat_pane.handoff_open_in_flight);
}
