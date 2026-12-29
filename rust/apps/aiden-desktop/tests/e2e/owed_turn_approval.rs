//! Rust-only e2e (no TS spec): an owed turn's approval card (`chat-owed-turn-prompts.ts`) answered
//! through the host-authority path (`llmClient.decideOwedTurnApproval` behind
//! `remote:respondApprovalFromHost`), from the desktop's card, and denied when nobody answers it
//! within its lifetime.
//!
//! An owed turn (`startOwedTurn`: saved input a settled run never read) has no window or device of
//! its own. Only its cards may be answered this way, with TS's checks: same chat, still inside
//! the card's lifetime. A window's own run is answered only by that window.

use std::process::Command;

use aiden_chat_orchestration::owed_turns::{OwedTurnContext, OwedTurnHost, OwedTurnPlan};
use aiden_chat_orchestration::{OwedChatInput, owed_turn_approvals::OWED_TURN_PROMPT_LIFETIME_MS};
use aiden_chats::AppendMeta;
use aiden_desktop::turns::DesktopOwedTurnHost;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ScriptedCall, ToolScenario};
use aiden_feature_settings::remote_access::{RemoteBeginPairingResult, RemotePairingTransport};
use aiden_json::{Object, Value, json};
use aiden_remote_proto::dto::ApprovalDecision;

const API: &str = "/api/aiden/v1";
const PROMPT: &str = "Clean up the build folder";
const FINAL: &str = "Cleaned the build folder.";

fn launched_asking() -> AppHarness {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Aiden E2E workspace")
            .with_workspace_permission("ask")
            .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();
    app
}

/// A `run_command` the Ask workspace parks on an approval.
fn command_scenario(prompt: &str, final_text: &str) -> ToolScenario {
    let mut arguments = Object::new();
    arguments.insert("command", Value::from("sleep 0.2"));
    arguments.insert("description", Value::from("Clean the build folder"));
    ToolScenario {
        prompt: prompt.to_owned(),
        calls: vec![ScriptedCall { name: "run_command".to_owned(), arguments }],
        final_text: final_text.to_owned(),
    }
}

/// One loopback HTTPS request to the desktop Remote API.
fn loopback_request(url: &str, method: &str, headers: &[(String, String)], body: Option<&str>) -> (u16, String) {
    let mut command = Command::new("curl");
    command.args(["-s", "-k", "--max-time", "30", "-X", method, "-w", "\n%{http_code}"]);
    for (name, value) in headers {
        command.arg("-H").arg(format!("{name}: {value}"));
    }
    if let Some(body) = body {
        command.args(["--data-binary", body]);
    }
    command.arg(url);
    let output = command.output().expect("curl runs");
    assert!(output.status.success(), "curl {method} {url} failed: {}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let (body, status) = text.rsplit_once('\n').expect("curl writes the status last");
    (status.trim().parse().expect("numeric status"), body.to_owned())
}

/// Pair a loopback phone against the running desktop Remote Access server.
fn pair_loopback_phone(app: &mut AppHarness) -> (u32, String) {
    let mut port = 0u32;
    let mut secret = String::new();
    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        let enabled = state.services.remote.set_enabled(runtime, true).expect("Remote Access enables");
        port = enabled.status.lan_port;
        let pairing =
            state.services.remote.begin_pairing(runtime, RemotePairingTransport::Lan).expect("a pairing window opens");
        let RemoteBeginPairingResult::Bootstrap(bootstrap) = pairing else {
            panic!("a loopback host always builds a bootstrap");
        };
        let payload = aiden_json::parse(&bootstrap.qr_payload).expect("the QR payload is JSON");
        secret = payload
            .get("bootstrap")
            .and_then(|b| b.get("secret"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
    });
    let mut exchange = Object::new();
    exchange.insert("secret", secret.as_str().into());
    exchange.insert("deviceName", "Test phone".into());
    exchange.insert("deviceType", "iphone".into());
    exchange.insert("clientVersion", "1.0".into());
    let (status, paired) = loopback_request(
        &format!("https://127.0.0.1:{port}{API}/pairing/exchange"),
        "POST",
        &[("content-type".to_owned(), "application/json".to_owned())],
        Some(&aiden_json::to_string(&Value::Object(exchange))),
    );
    let paired: Value = aiden_json::parse(paired.trim()).expect("pairing exchange JSON");
    assert_eq!(status, 200, "pairing exchange: {paired:?}");
    let credential = paired.get("credential").and_then(Value::as_str).expect("pairing credential").to_owned();
    (port, credential)
}

/// The card's approval id, from the host run registry the chat's run published it to.
fn waiting_approval(app: &mut AppHarness, chat_id: &str) -> String {
    let pending = |a: &AppHarness| {
        a.state()
            .services
            .host_runs
            .list()
            .into_iter()
            .find(|run| run.chat_id == chat_id && !run.pending_approval_ids.is_empty())
            .and_then(|run| run.pending_approval_ids.first().cloned())
    };
    app.wait_until("the run waits on its approval", |a| pending(a).is_some());
    pending(app).expect("a pending approval")
}

/// Saves `prompt` in the settled chat as input no run read, and starts the owed turn for it through the
/// desktop's real `OwedTurnHost`.
pub(crate) fn start_owed_turn(app: &AppHarness, chat_id: &str, prompt: &str) {
    let input = json!({ "id": "owed-input-1", "role": "user", "content": prompt, "createdAt": 2.0 });
    start_owed_turn_for(app, chat_id, &input);
}

/// The same for a message that is more than its text, or not a chat's first owed one.
pub(crate) fn start_owed_turn_for(app: &AppHarness, chat_id: &str, message: &Value) {
    let message_id = message.get("id").and_then(Value::as_str).expect("the input's id");
    app.state()
        .services
        .chats
        .append_message(chat_id, message, AppendMeta::default())
        .expect("the owed input is saved");
    let (provider_id, model) = {
        let selection = &app.state().providers.selection;
        (selection.provider_id.clone(), selection.model.clone())
    };
    let workspace_id = app
        .state()
        .services
        .chats
        .get_meta(chat_id)
        .ok()
        .flatten()
        .and_then(|meta| meta.get("workspaceId").and_then(Value::as_str).map(str::to_owned));
    let host = DesktopOwedTurnHost {
        ui: app.state().services.ui.clone(),
        deleting_chats: app.state().services.deleting_chats.clone(),
    };
    host.start(OwedTurnPlan {
        chat_id: chat_id.to_owned(),
        settled_stream_id: "settled-run".to_owned(),
        context: OwedTurnContext { workspace_id, provider_id, model, ..OwedTurnContext::default() },
        inputs: vec![OwedChatInput { message_id: message_id.to_owned(), hook_context: None }],
        stop_origin: None,
    })
    .expect("the owed turn starts");
}

/// A settled chat, then an owed turn for `PROMPT` saved after it (run-input admission saved the
/// input; the run ended without reading it), started through the desktop's real
/// `OwedTurnHost`. Returns the chat id and the owed card's approval id.
fn owed_turn_card(app: &mut AppHarness) -> (String, String) {
    app.send("Get ready");
    app.wait_until("the first reply", |a| a.has_text(E2E_ASSISTANT_RESPONSE));
    let chat_id = app.state().open_chat_id().map(str::to_owned).expect("the chat");
    app.wait_until("the first run settles", |a| !a.state().turns.live.contains_key(&chat_id));
    start_owed_turn(app, &chat_id, PROMPT);
    let approval_id = waiting_approval(app, &chat_id);
    (chat_id, approval_id)
}

/// The tool results the scenario's run received.
fn tool_results(run: &aiden_fake_provider::ToolScenarioHandle) -> String {
    run.state().results.iter().map(|(_, content)| aiden_json::to_string(content)).collect::<Vec<_>>().join("\n")
}

fn chat_texts(app: &AppHarness, chat_id: &str) -> Vec<String> {
    app.state()
        .services
        .chats
        .get(chat_id)
        .expect("the chat store reads")
        .and_then(|chat| chat.get("messages").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|message| message.get("content").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

#[test]
fn an_owed_turns_approval_is_answered_through_the_host_authority_path() {
    let mut app = launched_asking();
    let (port, credential) = pair_loopback_phone(&mut app);
    let run = app.provider.enqueue_tool_scenario(command_scenario(PROMPT, FINAL)).expect("scenario");
    let (chat_id, approval_id) = owed_turn_card(&mut app);

    // A paired phone sees the chat waiting on an approval (the owed turn has no stream of its own).
    let (status, chats) = loopback_request(
        &format!("https://127.0.0.1:{port}{API}/chat-summaries"),
        "GET",
        &[
            ("authorization".to_owned(), format!("Bearer {credential}")),
            ("aiden-protocol-version".to_owned(), "1".to_owned()),
        ],
        None,
    );
    assert_eq!(status, 200, "{chats}");
    let listed: Value = aiden_json::parse(chats.trim()).expect("chat summaries JSON");
    let row = listed
        .get("summaries")
        .and_then(Value::as_array)
        .and_then(|chats| chats.iter().find(|row| row.get("id").and_then(Value::as_str) == Some(chat_id.as_str())))
        .expect("the chat is listed for the phone");
    assert_eq!(row.get("rowState").and_then(Value::as_str), Some("needs_approval"), "{row:?}");

    // The answer must name the card's own chat.
    assert!(
        !app.state().services.remote.respond_approval_from_host(
            "another-chat",
            &approval_id,
            ApprovalDecision::Allow,
            None
        ),
        "a card is answered only in its own chat"
    );
    // The host-authority answer settles it once, and the run finishes.
    assert!(
        app.state().services.remote.respond_approval_from_host(&chat_id, &approval_id, ApprovalDecision::Allow, None),
        "the owed turn's card is answered away from a window"
    );
    assert!(
        !app.state().services.remote.respond_approval_from_host(&chat_id, &approval_id, ApprovalDecision::Allow, None),
        "the second answer finds no live card"
    );
    app.wait_until("the run continues after the answer", |_| run.state().completed);
    assert!(run.state().error.is_none(), "{:?}", run.state().error);
    assert!(!tool_results(&run).contains("denied"), "{}", tool_results(&run));
    app.wait_until("the reply lands", |a| chat_texts(a, &chat_id).iter().any(|text| text == FINAL));
}

#[test]
fn a_windows_own_run_is_never_answered_through_the_owed_turn_path() {
    // `decideOwedTurnApproval` only knows owed turns' cards: the card of a run the window started
    // is the window's to answer.
    let mut app = launched_asking();
    let run = app.provider.enqueue_tool_scenario(command_scenario(PROMPT, FINAL)).expect("scenario");
    app.send(PROMPT);
    app.wait_until("the approval card", |a| a.button("Allow once").is_some());
    let chat_id = app.state().open_chat_id().map(str::to_owned).expect("the running chat");
    let approval_id = waiting_approval(&mut app, &chat_id);
    assert!(
        !app.state().services.remote.respond_approval_from_host(&chat_id, &approval_id, ApprovalDecision::Allow, None),
        "a window's own run refuses a host-authority answer"
    );
    assert!(
        !app.state().services.remote.respond_approval_from_host(&chat_id, &approval_id, ApprovalDecision::Deny, None),
        "Deny too"
    );
    assert!(app.button("Allow once").is_some(), "the window's card still waits");
    assert!(!run.state().completed);
    app.click_button("Allow once");
    app.wait_until("the window's answer continues the run", |_| run.state().completed);
    assert!(!tool_results(&run).contains("denied"), "{}", tool_results(&run));
}

#[test]
fn an_owed_turns_approval_is_answered_from_the_desktops_card() {
    let mut app = launched_asking();
    let run = app.provider.enqueue_tool_scenario(command_scenario(PROMPT, FINAL)).expect("scenario");
    let (chat_id, _approval_id) = owed_turn_card(&mut app);
    app.wait_until("the owed turn's card", |a| a.button("Allow once").is_some());
    app.click_button("Allow once");
    app.wait_until("the run continues after the desktop's answer", |_| run.state().completed);
    assert!(run.state().error.is_none(), "{:?}", run.state().error);
    assert!(!tool_results(&run).contains("denied"), "{}", tool_results(&run));
    app.wait_until("the reply lands", |a| chat_texts(a, &chat_id).iter().any(|text| text == FINAL));
}

#[test]
fn an_owed_turns_card_nobody_answers_is_denied_when_its_lifetime_ends() {
    // `owedTurnPrompts` arms `expireApproval` (`approvals.decideAsHost(id, false)`) for the card's
    // lifetime, so the run goes on instead of waiting for a window that never started it.
    let mut app = launched_asking();
    let run = app.provider.enqueue_tool_scenario(command_scenario(PROMPT, FINAL)).expect("scenario");
    let (chat_id, approval_id) = owed_turn_card(&mut app);

    app.advance_clock(OWED_TURN_PROMPT_LIFETIME_MS as u64 - 1_000);
    assert!(!run.state().completed, "the card still waits inside its lifetime");
    assert!(app.state().services.host_runs.pending_prompt(&approval_id).is_some());

    app.advance_clock(1_000);
    app.wait_until("the expired card is denied and the run goes on", |_| run.state().completed);
    assert!(tool_results(&run).contains("denied"), "{}", tool_results(&run));
    assert!(
        !app.state().services.remote.respond_approval_from_host(&chat_id, &approval_id, ApprovalDecision::Allow, None),
        "an expired card cannot be answered"
    );
    app.wait_until("the card leaves the chat", |a| a.button("Allow once").is_none());
}
