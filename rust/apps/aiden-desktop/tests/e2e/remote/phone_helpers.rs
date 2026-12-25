//! rust-only: what a paired phone may still do after the desktop was quit and opened again, and what
//! a phone never gets (`stopForChat` and `executeForChat` of `subagent-control-main.ts`, which find
//! a run in the saved ones; `POST /device/capabilities` of `aiden-remote-router.ts`).
//!
//! Loopback only; never the real Keychain.

use aiden_e2e::{AppHarness, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value, json};

use crate::remote_restart_and_media::{Phone, launch_and_pair, serving_again, text};

const TASK: &str = "E2E phone helper: count the open tickets";

fn roster(phone: &Phone, chat_id: &str) -> Vec<Value> {
    phone.listed(&format!("/chats/{chat_id}/agents"), "agents")
}

fn state_of(phone: &Phone, chat_id: &str, state: &str) -> Option<String> {
    let agents = roster(phone, chat_id);
    agents.iter().find(|agent| text(agent, "state") == state).map(|agent| text(agent, "agentId").to_owned())
}

/// A helper that finished before the desktop was quit is still listed on the phone, and its Stop and
/// Retry go on working. The new try can be stopped too.
#[test]
fn a_phone_stops_and_retries_the_helpers_of_an_earlier_launch() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, mut phone) = launch_and_pair();
    let accepts = json!({ "accepts": ["agents:background-v1", "agents:control-v1"] });
    let (status, granted) = phone.post("/device/capabilities", "helpers-key-000000001", &accepts);
    assert_eq!(status, 200, "{granted:?}");
    let say = |app: &AppHarness, prompt: &str, calls: Vec<ScriptedCall>, reply: &str| {
        let scenario = ToolScenario { prompt: prompt.to_owned(), calls, final_text: reply.to_owned() };
        app.provider.enqueue_tool_scenario(scenario).expect("enqueue a reply")
    };
    let arguments = json!({
        "execution": "background", "tasks": [{ "role": "scout", "label": "Count tickets", "task": TASK }],
    });
    say(&app, TASK, Vec::new(), "There are three.");
    say(
        &app,
        "Start a scout that counts tickets.",
        vec![ScriptedCall {
            name: "subagent".to_owned(),
            arguments: arguments.as_object().expect("an object").clone(),
        }],
        "It is under way.",
    );
    app.send_with_button("Start a scout that counts tickets.");
    let chat_id = app.state().open_chat_id().expect("an open chat").to_owned();
    app.wait_until("the helper finished", |_| state_of(&phone, &chat_id, "completed").is_some());
    app.wait_until("the chat is still", |app| app.state().turns.live.is_empty());

    let mut app = app.relaunch();
    serving_again(&mut app, &mut phone);
    app.wait_until("the helper on the phone", |_| state_of(&phone, &chat_id, "completed").is_some());
    let finished = state_of(&phone, &chat_id, "completed").expect("the helper");
    let nothing = Value::Object(Object::new());
    let control = |agent: &str, action: &str, key: &str| {
        phone.post(&format!("/chats/{chat_id}/agents/{agent}/{action}"), key, &nothing)
    };
    let (status, stopped) = control(&finished, "interrupt", "helpers-key-000000002");
    assert_eq!(status, 200, "nothing is left to stop, which is no error: {stopped:?}");
    assert!(state_of(&phone, &chat_id, "completed").is_some(), "it stays finished");

    let endless = app.provider.enqueue_streamed_reply(TASK).expect("a held reply");
    let (status, retried) = control(&finished, "retry", "helpers-key-000000003");
    assert_eq!(status, 200, "{retried:?}");
    app.wait_until("the new try runs", |_| state_of(&phone, &chat_id, "running").is_some());
    let again = state_of(&phone, &chat_id, "running").expect("the new try");
    let (status, stopped) = control(&again, "interrupt", "helpers-key-000000004");
    assert_eq!(status, 200, "{stopped:?}");
    app.wait_until("the new try stopped", |_| state_of(&phone, &chat_id, "running").is_none());
    endless.finish(false);
}

/// A phone takes only grants that are open to asking. What pairing decides stays as the person
/// paired it, and a removed phone gets nothing back.
#[test]
fn a_phone_never_widens_what_it_was_paired_for() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, mut phone) = launch_and_pair();
    let phone_of = phone.device_id.clone();
    let grants = |phone: &Phone| {
        let (status, server) = phone.get("/server");
        assert_eq!(status, 200, "{server:?}");
        server.get("capabilities").cloned().expect("the phone's grants")
    };
    let before = grants(&phone);
    let ask = |phone: &Phone, wanted: &[&str], key: &str| {
        phone.post("/device/capabilities", key, &json!({ "accepts": wanted })).0
    };
    for (wanted, key) in [
        (vec!["workspace:manage"], "widen-key-0000000001"),
        (vec!["chat:jobs", "bots:write"], "widen-key-0000000002"),
        (vec!["made:up"], "widen-key-0000000003"),
    ] {
        assert_eq!(ask(&phone, &wanted, key), 400, "{wanted:?}");
    }
    assert_eq!(grants(&phone), before, "a refused request grants none of it");

    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        state.services.remote.revoke_device(runtime, &phone_of).expect("the phone is removed");
    });
    assert_eq!(ask(&phone, &["chat:jobs"], "widen-key-0000000004"), 401);
    let mut app = app.relaunch();
    serving_again(&mut app, &mut phone);
    assert_eq!(ask(&phone, &["chat:jobs"], "widen-key-0000000005"), 401, "nor after a restart");
}
