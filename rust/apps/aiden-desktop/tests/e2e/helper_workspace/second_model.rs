//! The second model that reviews a helper's result (llm-client `createWatchdogControllerForRun`,
//! `subagent-watchdog-runner.ts`): the model picked in Settings, one short request without tools, and
//! its verdict binds the gate.

use aiden_chat_orchestration::notice_delivery::AgentNoticePost;
use aiden_e2e::{AppHarness, Options};
use aiden_json::Value;
use aiden_shared::follow_through::{AgentNoticeSource, AgentNoticeTone, agent_notice};
use aiden_subagents::wire::{SubagentAcceptanceStatus, SubagentWatchdogStatus};

use super::{call, ended_run, lead_turn, script, write_file};

const REVIEW: &str = "Review trigger: boundary";
const BLOCKER: &str = r#"{"severity":"blocker","scopeDrift":false,"findings":[{"title":"Off by one","detail":"The loop skips the last row."}],"guidance":"Include the last row."}"#;

fn launch() -> AppHarness {
    let mut app = AppHarness::launch(Options {
        catalog: Some(vec![aiden_fake_provider::E2E_MODEL_ID.to_owned(), "aiden-e2e-second".to_owned()]),
        ..Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("full")
    });
    app.finish_lm_studio_onboarding();
    app.provider.answer_tool_free_completions(REVIEW, BLOCKER, None).expect("the verdict");
    app
}

/// A writer that is told `task`, and the arguments that start it.
fn writer(app: &AppHarness, task: &str) -> Value {
    let calls = vec![write_file("rows.txt", "one\ntwo\n")];
    script(app, task, calls, "Wrote it.\nACCEPTANCE: passed");
    aiden_json::json!({
        "tasks": [{
            "role": "implementer", "label": "Write rows", "task": task,
            "acceptance": { "mode": "checked", "reviewRequired": false }
        }]
    })
}

/// The review requests the provider got.
fn reviews(app: &AppHarness) -> Vec<Value> {
    let requests = app.provider.requests().into_iter().map(|request| request.body);
    requests.filter(|body| aiden_json::to_string(body).contains(REVIEW)).collect()
}

/// Saves the review as Settings → Subagents does, with the model picked there.
fn turn_on(app: &mut AppHarness, model: Option<&str>) {
    let provider = app.state().providers.list.iter().find(|p| p.models.iter().any(|m| m == "aiden-e2e-second"));
    let picked = model.map(|model| format!("{}/{model}", provider.expect("LM Studio").id));
    let mut choice = aiden_json::Object::new();
    choice.insert("enabled", Value::Bool(true));
    if let Some(picked) = picked {
        choice.insert("model", Value::from(picked));
    }
    app.with_app(|app| {
        aiden_feature_settings::SettingsHost::set_subagent_watchdog(app, Some(Value::Object(choice))).expect("saved");
    });
}

/// It is off unless it is turned on, and then the picked model's blocker turns the work down.
#[test]
fn the_model_picked_in_settings_reviews_the_work_and_its_blocker_rejects_it() {
    let mut app = launch();
    let arguments = writer(&app, "E2E writer nobody reviews");
    let told = lead_turn(&mut app, "Second model: nobody reviews this.", arguments);
    assert!(!told.contains("rejected"), "{told}");
    assert_eq!(reviews(&app), Vec::<Value>::new());

    turn_on(&mut app, Some("aiden-e2e-second"));
    let arguments = writer(&app, "E2E writer the picked model reviews");
    let told = lead_turn(&mut app, "Second model: a second model reviews this.", arguments);
    assert!(told.contains("Off by one") && told.contains("rejected"), "{told}");

    let sent = reviews(&app);
    let [review] = &sent[..] else { panic!("one review: {sent:?}") };
    assert_eq!(review.get("model").and_then(Value::as_str), Some("aiden-e2e-second"));
    assert!(review.get("tools").is_none(), "{review:?}");
    let limit = review.get("max_completion_tokens").or_else(|| review.get("max_tokens")).and_then(Value::as_f64);
    assert_eq!(limit, Some(600.0), "WATCHDOG_MAX_TOKENS: {review:?}");
    assert!(aiden_json::to_string(review).contains("rows.txt"), "it is told what changed: {review:?}");

    // `recordUsage`: the review is in Usage under helpers.
    let usage = std::fs::read(app.paths().user_data.join("usage.json")).expect("usage.json");
    let usage = aiden_limits::usage_store::normalize_usage_database(aiden_json::parse_bytes(&usage).ok().as_ref());
    let bucket = usage.buckets.iter().find(|b| b.source == "subagent" && b.model_id == "aiden-e2e-second");
    assert_eq!(bucket.map(|b| b.completed_requests), Some(1.0), "{usage:?}");
}

/// With no model picked the helper's own model reviews it, for a background helper too.
#[test]
fn a_background_helper_is_reviewed_by_its_own_model_when_none_is_picked() {
    let mut app = launch();
    turn_on(&mut app, None);
    let mut arguments = writer(&app, "E2E background writer on its own model");
    arguments.as_object_mut().expect("the arguments").insert("execution", Value::from("background"));
    let provider = app.state().providers.list.iter().find(|p| p.models.iter().any(|m| m == "aiden-e2e-second"));
    let model = format!("{}/aiden-e2e-second", provider.expect("LM Studio").id);
    let task = arguments.as_object_mut().and_then(|a| a.get_mut("tasks")).and_then(Value::as_array_mut);
    let task = task.and_then(|tasks| tasks.first_mut()).and_then(Value::as_object_mut);
    task.expect("the task").insert("model", Value::from(model));
    lead_turn(&mut app, "Second model: a background writer on its own model.", arguments);
    let run = ended_run(&mut app, "Write rows", &[]);
    assert_eq!(run.snapshot.acceptance_status, Some(SubagentAcceptanceStatus::Rejected), "{:?}", run.snapshot);
    assert_eq!(run.snapshot.watchdog_status, Some(SubagentWatchdogStatus::Blocked));
    assert_eq!(run.snapshot.model_id, "aiden-e2e-second", "it runs on the model its task names");
    let sent = reviews(&app);
    assert_eq!(sent.first().and_then(|b| b.get("model")).and_then(Value::as_str), Some("aiden-e2e-second"));
}

/// `subagentWatchdogEligible`: a turn nobody attends has no review.
#[test]
fn a_turn_nobody_attends_is_not_reviewed() {
    let mut app = launch();
    turn_on(&mut app, None);
    app.send("Second model: watch the deploy");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    let chat = app.state().open_chat_id().expect("the chat").to_owned();
    let arguments = writer(&app, "E2E writer of a turn nobody attends");
    let lead = script(&app, "SECOND_MODEL_WOKEN", vec![call("subagent", arguments)], "Woken done.");
    let notice = agent_notice(AgentNoticeSource::CheckBack, AgentNoticeTone::Info, "Checking back", "Deploy", false);
    let post = AgentNoticePost {
        chat_id: chat.clone(),
        notice: notice.expect("a notice").to_value(),
        text: "[Aiden follow-up: check-back]\n\nSECOND_MODEL_WOKEN the deploy finished.".to_owned(),
        wake: true,
    };
    let (reply, _started) = tokio::sync::oneshot::channel();
    app.h.update(move |s, _| {
        aiden_desktop::notice_delivery::apply(
            s,
            aiden_desktop::notice_delivery::NoticeOp::StartTurn(chat, Some(post), reply),
        );
    });
    app.wait_until("the woken turn ends", |a| a.has_text_containing("Woken done."));
    assert!(lead.state().error.is_none(), "{:?}", lead.state().error);
    assert!(app.workspace_dir().join("rows.txt").exists(), "the helper worked: {:?}", lead.state().results);
    assert_eq!(reviews(&app), Vec::<Value>::new());
}
