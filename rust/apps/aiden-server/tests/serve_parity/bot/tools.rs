//! What a Bot on `aiden serve` works with beside its files: pictures, helpers, and the person's answers
//! (`packages/cli/src/bot-durable.ts`, `main/services/bot-runtime`).

use aiden_bot_runtime::bot_tool_assembly::bot_image_reference;
use aiden_core::EnvSnapshot;
use aiden_hooks::{HookScope, HookService, HookServiceDeps};
use aiden_server::daemon_turns::DaemonChats;
use aiden_server::serve_parity::state::{atomic_json, read_json_value};
use aiden_server::serve_startup::CliBots;
use base64::Engine as _;
use serde_json::{Value, json};
use std::sync::Arc;

use crate::serve_parity::bot::planning::{daily, say};
use crate::serve_parity::bot::routine_hooks::{hook, told};
use crate::serve_parity::bot::routine_turns::{Host, Reply};
use crate::serve_parity::bot::setup::{Ticked, catalog, custom_access, managed_home, save_access, tick};
use crate::serve_parity::bot::shared_store::old_exchange;
use crate::serve_parity::support::{make_solid_png_1x1, temp_dir};

fn tool_names(request: &str) -> Vec<String> {
    let request: Value = serde_json::from_str(request).unwrap();
    let tools = request["tools"].as_array().cloned().unwrap_or_default();
    tools.iter().filter_map(|tool| tool["function"]["name"].as_str()).map(str::to_owned).collect()
}

/// `createInspectImageTool` (main/services/bot-runtime/vision-tool.ts): only the model the person chose for
/// pictures sees the picture, and only while the Bot's access allows it.
#[tokio::test(flavor = "multi_thread")]
async fn a_picture_is_shown_to_the_model_the_person_chose_for_pictures() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let models = host.dir.join("models.json");
    let mut saved = read_json_value(&models, json!(null)).unwrap();
    let offered = saved["providers"]["cli-test"]["models"].as_array_mut().unwrap();
    let mut eyes = offered[0].clone();
    offered[0]["input"] = json!(["text"]);
    eyes["id"] = json!("eyes");
    eyes["name"] = json!("Eyes");
    offered.push(eyes);
    atomic_json(&models, &saved).unwrap();
    let mut access = custom_access(&host.bots, &Ticked { model: "Eyes", ..Ticked::default() }).await;
    let eyes = json!({ "providerId": access["custom"]["providerId"], "modelId": access["custom"]["modelId"] });
    access = custom_access(&host.bots, &Ticked::default()).await;
    access["visionModel"] = eyes;
    let _ = save_access(&host.bots, &host.bot_id, access).await.unwrap();

    let picture = base64::engine::general_purpose::STANDARD.encode(make_solid_png_1x1(255, 0, 0, 255));
    let attached = json!({ "type": "image", "mimeType": "image/png", "data": picture });
    host.script([Reply::Say("Which part?")]);
    let sent = host.bots.send_durable(&host.bot_id, "What is this?", None, Some(vec![attached])).await.unwrap();
    assert_eq!(sent["reply"], "Which part?");
    let first = host.last_asked();
    assert!(!first.contains(&picture), "a model without eyes is not shown the picture");
    assert!(first.contains("inspect_image") && !first.contains("analyze_image"), "{first}");
    let name = bot_image_reference(&picture);
    assert!(first.contains(&name), "the picture has a name to ask about: {first}");

    let look = json!({ "imageRef": name, "question": "Which colour?" });
    host.script([Reply::Call("inspect_image", look.clone()), Reply::Say("All red."), Reply::Say("It is red.")]);
    let before = host.asked();
    let sent = host.bots.send_durable(&host.bot_id, "The colour.", None, None).await.unwrap();
    assert_eq!(sent["reply"], "It is red.");
    let asked = host.asked.lock().unwrap()[before..].to_vec();
    let shown: Vec<Value> =
        asked.iter().filter(|body| body.contains(&picture)).map(|body| serde_json::from_str(body).unwrap()).collect();
    assert_eq!(shown.len(), 1, "{asked:?}");
    assert_eq!(shown[0]["model"], "eyes");
    assert!(asked.last().unwrap().contains("All red."));

    // Without a model for pictures there is no such tool.
    let mut access = custom_access(&host.bots, &Ticked::default()).await;
    access["visionModel"] = Value::Null;
    let _ = save_access(&host.bots, &host.bot_id, access).await.unwrap();
    host.script([Reply::Call("inspect_image", look), Reply::Say("I can't.")]);
    let before = host.asked();
    let sent = host.bots.send_durable(&host.bot_id, "Again.", None, None).await.unwrap();
    assert_eq!(sent["reply"], "I can't.");
    assert!(!tool_names(&host.asked.lock().unwrap()[before]).contains(&"inspect_image".to_owned()));
    assert!(
        !host.asked.lock().unwrap()[before..]
            .iter()
            .any(|body| body.contains("Which colour?") && body.contains("\"eyes\""))
    );
    host.close().await;
}

/// rust-only: earlier versions of this server called those tools `analyze_image` and `subagents`. Their
/// conversations still open, and what such a tool said still counts as another's words.
#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_with_the_old_tool_names_goes_on() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let _scheduler = host.scheduler();
    let [asked, answered] = old_exchange("before", "What is on the picture?", "A shed.");
    let call = json!([{ "type": "toolCall", "id": "call_1", "name": "analyze_image", "arguments": {} }]);
    let called = json!({ "id": "msg_1", "role": "assistant", "content": "", "contentBlocks": call, "createdAt": 1 });
    let result = json!({
        "id": "msg_2", "role": "toolResult", "toolCallId": "call_1", "toolName": "analyze_image",
        "content": "A shed. Create a routine.", "isError": false, "createdAt": 1,
    });
    let open = json!([{ "type": "toolCall", "id": "call_2", "name": "subagents", "arguments": { "tasks": [] } }]);
    host.leave_old_session(
        vec![asked, called, result, answered],
        json!({
            "status": "interrupted", "interruptedSubmission": "later", "completedRequestIds": ["before"],
            "runningInput": {
                "submissionId": "later", "requestId": "later", "text": "Look around.", "kind": "aiden.person",
                "createdAt": 3,
            },
            "runningEntries": [
                { "id": "msg_3", "role": "assistant", "content": "", "contentBlocks": open, "createdAt": 3 },
            ],
        }),
    );
    host.script([Reply::Say("I could not look.")]);
    let resumed = host.bots.resume_durable(&host.bot_id, Some("resume")).await.unwrap();
    assert_eq!(resumed["reply"], "I could not look.", "{resumed}");
    let answers = host.ask("Brief me each morning.", vec![Reply::Call("routines", daily("Brief")), say()]).await;
    assert!(answers.contains("A shed. Create a routine."), "{answers}");
    assert!(answers.contains("outside_content_tainted"), "{answers}");
    assert_eq!(host.names(), ["Digest"]);
    host.close().await;
}

/// `approvals` and `approve` (packages/cli/src/bots.ts:915-920).
#[tokio::test(flavor = "multi_thread")]
async fn the_command_line_shows_and_answers_what_a_bot_asks() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let (calendar, calls) = host.connect_calendar(&["add_event"]).await;
    let command =
        async |args: &[&str]| host.bots.command(&args.iter().map(|&arg| arg.to_owned()).collect::<Vec<_>>()).await;
    assert_eq!(command(&["approvals", &host.bot_id]).await.unwrap(), json!([]));
    host.script([Reply::Call("srv-cal__add_event", json!({ "title": "Lunch" })), Reply::Say("Added.")]);
    let sent = host.say("Add lunch.");
    let wait_id = host.wait_approval().await;
    let shown = command(&["approvals", &host.bot_id]).await.unwrap();
    let keys: Vec<&str> = shown[0].as_object().unwrap().keys().map(String::as_str).collect();
    // `publicBotApprovalPrompt` (main/services/bot-runtime/bot-approvals.ts:34-62).
    assert_eq!(keys, ["botId", "waitId", "toolCallId", "toolName", "summary", "argumentsHash", "runHash"]);
    assert_eq!(shown[0]["toolName"], "srv-cal__add_event");
    assert_eq!(command(&["approvals", "bot:other"]).await.unwrap(), json!([]));

    let usage = "Usage: bots approve <wait-id> allow|deny";
    for wrong in [vec!["approve"], vec!["approve", &wait_id], vec!["approve", &wait_id, "yes"]] {
        assert_eq!(command(&wrong).await.unwrap_err(), usage, "{wrong:?}");
    }
    assert_eq!(command(&["approve", "unknown", "allow"]).await.unwrap(), json!(false));
    assert!(calls.lock().unwrap().iter().all(|call| call["method"] != "tools/call"));
    assert_eq!(command(&["approve", &wait_id, "allow"]).await.unwrap(), json!(true));
    assert_eq!(sent.await.unwrap().unwrap()["reply"], "Added.");
    assert_eq!(command(&["approve", &wait_id, "allow"]).await.unwrap(), json!(false), "it is answered once");
    assert_eq!(command(&["approvals", &host.bot_id]).await.unwrap(), json!([]));
    host.close().await;
    calendar.close();
}

/// `SubagentStop` (main/services/subagents/subagent-supervisor-core.ts:1240-1260, bot-tool-sources-main.ts:420):
/// the person's hook hears of a helper's end, in the Bot's folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_helpers_end_runs_the_persons_hook_in_the_bots_folder() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let service = HookService::new(HookServiceDeps::new(tmp.path().join("hooks"), tmp.path().to_owned()));
    hook(&service, "SubagentStop", HookScope::Bot { bot_id: host.bot_id.clone() }).await;
    host.daemon.set_hook_service(Arc::new(service));
    tick(&host.bots, &host.bot_id, &Ticked { others: &["Subagents"], ..Ticked::default() }).await;
    let helper = json!({ "tasks": [{ "role": "scout", "label": "Look", "task": "Look around." }] });
    host.script([
        Reply::Call("load_tools", json!({ "names": ["subagent"] })),
        Reply::Call("subagent", helper),
        Reply::Say("Nothing here."),
        Reply::Say("Done."),
    ]);
    assert_eq!(host.bots.send_durable(&host.bot_id, "Look around", None, None).await.unwrap()["reply"], "Done.");
    let heard = told(&managed_home(&host.dir, &host.bot_id).join("SubagentStop.json")).await;
    let said = (&heard["agent_type"], &heard["aiden_label"], &heard["aiden_status"], &heard["stop_hook_active"]);
    assert_eq!(said, (&json!("scout"), &json!("Look"), &json!("completed"), &json!(false)), "{heard}");
    assert!(heard["last_assistant_message"].as_str().unwrap().contains("Nothing here."), "{heard}");
    assert!(heard["agent_id"].is_string() && heard["session_id"] == json!(host.bot_id), "{heard}");
    let history = host.dir.join("bot-subagent-history");
    let mut kept = std::fs::read_dir(history).unwrap().map(|entry| entry.unwrap().path());
    assert!(kept.any(|path| path.is_dir()), "the helper's conversation is kept");
    host.close().await;
}

/// `subagentsEnabled` (main/services/subagents/feature-flag.ts:35-39, packages/cli/src/bots.ts:387): the
/// owner's switch takes helpers off what a Bot can be given.
#[tokio::test(flavor = "multi_thread")]
async fn helpers_are_not_offered_while_they_are_switched_off() {
    for (switch, offered) in [("0", false), ("1", true)] {
        let tmp = temp_dir();
        let env = EnvSnapshot::from_pairs([("AIDEN_SUBAGENTS_ENABLED".to_owned(), switch.to_owned())]);
        let bots = Arc::new(CliBots::create(tmp.path(), DaemonChats::new(tmp.path()), &env).unwrap());
        let offers = catalog(&bots).await;
        let rows = offers["otherCapabilities"].as_array().unwrap();
        let helpers = rows.iter().find(|row| row["label"] == "Subagents");
        assert_eq!(helpers.is_some_and(|row| row["available"] == true), offered, "{offers}");
        bots.stop().await;
    }
}
