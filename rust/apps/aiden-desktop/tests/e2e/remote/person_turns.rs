//! rust-only (`cancel`, `personWroteTurn` and `onPersonWrote`, `main/services/llm-client.ts`): what
//! a person does from a paired phone means the same for a chat's started chats and its snooze as
//! when they do it in the window.
//!
//! Loopback only (`AIDEN_REMOTE_LOOPBACK_ONLY=1`, curl `-k`); never the real Keychain.

use aiden_chats::TriagePatch;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_fake_provider::StreamedReplyController;
use aiden_json::{Value, json};
use aiden_transcript_core::activity::ToolActivityState;

use super::local_host_adapter::{create_chat, launch_and_pair, open_chat, phone_turn, post};
use crate::owed_turn_approval::start_owed_turn_for;

fn lead_calls(app: &AppHarness, prompt: &str, call: &Value, reply: &str) {
    calls_tool(app, prompt, "child_chats", call, reply);
}

fn calls_tool(app: &AppHarness, prompt: &str, tool: &str, call: &Value, reply: &str) {
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: tool.to_owned(),
                arguments: call.as_object().expect("an object").clone(),
            }],
            final_text: reply.to_owned(),
        })
        .expect("enqueue the lead");
}

/// The open chat starts one chat for `task`. Returns the lead's id and the started chat's.
fn start_a_chat(app: &mut AppHarness, task: &str) -> (String, String) {
    let prompt = "Split the release check.";
    let start = json!({ "action": "start", "chats": [{ "title": "Run tests", "task": task }] });
    lead_calls(app, prompt, &start, "Started the chat.");
    app.send(prompt);
    app.wait_until("the lead's reply", |a| a.has_text_containing("Started the chat."));
    let started = |a: &AppHarness| {
        a.state().sidebar.chats.iter().find(|chat| chat.started_by_chat.is_some()).map(|chat| chat.id.clone())
    };
    app.wait_until("the started chat", |a| started(a).is_some());
    let lead = app.state().open_chat_id().expect("the lead is open").to_owned();
    (lead, started(app).expect("the started chat"))
}

fn is_running(app: &AppHarness, chat_id: &str) -> bool {
    app.state().turns.live.contains_key(chat_id)
}

fn wait_for_the_end(app: &mut AppHarness, chat_id: &str) {
    app.wait_until("the run to settle", |a| {
        !is_running(a, chat_id) && !a.state().services.admission.is_admitted(chat_id)
    });
}

/// The open chat starts a background helper, which works until the returned reply is finished.
fn start_a_helper(app: &mut AppHarness, label: &str) -> StreamedReplyController {
    let task = format!("Helper task: {label}");
    let helper = app.provider.enqueue_streamed_reply(&task).expect("enqueue the helper");
    let prompt = format!("Have someone do this: {label}");
    let reply = format!("Someone is on it: {label}.");
    let call = json!({ "tasks": [{ "role": "scout", "label": label, "task": task }] });
    calls_tool(app, &prompt, "subagent", &call, &reply);
    app.send(&prompt);
    app.wait_until("the reply with the helper", |a| a.has_text_containing(&reply));
    let chat_id = app.state().open_chat_id().expect("the chat is open").to_owned();
    wait_for_the_end(app, &chat_id);
    helper
}

/// Whether the news of this helper started a turn. Helpers that end together share one notice, so
/// it comes ten seconds after the end.
fn helper_wakes_the_chat(app: &mut AppHarness, helper: &StreamedReplyController, label: &str) -> bool {
    helper.push("It is done.");
    helper.finish(false);
    let notice = format!("\u{201C}{label}\u{201D} finished");
    let arrived = app.try_wait_until(30_000, &|a| a.has_text_containing(&notice));
    assert!(arrived, "no news of {label}: {}", app.h.tree());
    let news = format!("Helper \u{201C}{label}\u{201D} (runId");
    app.try_wait_until(1_000, &|a| {
        a.provider.requests().iter().any(|request| aiden_json::to_string(&request.body).contains(&news))
    })
}

/// After the phone's Stop the chat stays still: a helper that ends is noted there and starts no
/// turn, until the person writes again.
#[test]
fn a_phones_stop_keeps_the_chats_helpers_from_waking_it() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    let first = start_a_helper(&mut app, "Audit the logs");
    let chat_id = app.state().open_chat_id().expect("the chat is open").to_owned();
    let question = "How far is it?";
    let _answer = app.provider.enqueue_streamed_reply(question).expect("enqueue the phone's turn");
    let stream = phone_turn(port, &credential, &chat_id, "turn-start-key-quiet0001", question);
    app.wait_until("the phone's run", |a| is_running(a, &chat_id));
    let (status, stopped) =
        post(port, &format!("/streams/{stream}/cancel"), &credential, "turn-stop-key-quiet000001", &json!({}));
    assert!((200..300).contains(&status), "cancel: {status} {stopped:?}");
    wait_for_the_end(&mut app, &chat_id);
    assert!(!helper_wakes_the_chat(&mut app, &first, "Audit the logs"), "a stopped chat stays still");

    let second = start_a_helper(&mut app, "Check the links");
    assert!(helper_wakes_the_chat(&mut app, &second, "Check the links"), "the person wrote again");
}

/// The phone's Stop ends the chats the lead started. A message the lead sent one of them does not
/// make that chat the person's.
#[test]
fn a_phones_stop_ends_the_chats_the_lead_started() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    let task = "Started from the lead: run the tests.";
    let _held = app.provider.enqueue_streamed_reply(task).expect("enqueue the started chat");
    let (lead, started) = start_a_chat(&mut app, task);
    app.wait_until("the started chat's run", |a| is_running(a, &started));
    wait_for_the_end(&mut app, &lead);
    let prompt = "Tell it to skip the slow tests.";
    let send = json!({ "action": "send", "chat_id": started.as_str(), "text": "Skip the slow ones.", "mode": "queue" });
    lead_calls(&app, prompt, &send, "Told it.");
    app.send(prompt);
    app.wait_until("the lead's message went out", |a| a.has_text_containing("Told it."));
    wait_for_the_end(&mut app, &lead);

    let question = "How far is it?";
    let _answer = app.provider.enqueue_streamed_reply(question).expect("enqueue the phone's turn");
    let stream = phone_turn(port, &credential, &lead, "turn-start-key-lead00001", question);
    app.wait_until("the phone's run", |a| is_running(a, &lead));
    assert!(is_running(&app, &started));
    let (status, stopped) =
        post(port, &format!("/streams/{stream}/cancel"), &credential, "turn-stop-key-lead000001", &json!({}));
    assert!((200..300).contains(&status), "cancel: {status} {stopped:?}");
    wait_for_the_end(&mut app, &lead);
    wait_for_the_end(&mut app, &started);
}

/// A chat the person wrote in from the phone is theirs: the lead may send it nothing more, and a
/// Stop in the lead leaves it alone.
#[test]
fn a_started_chat_the_phone_wrote_in_is_the_persons() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    let task = "Started from the lead: write the notes.";
    let first = app.provider.enqueue_streamed_reply(task).expect("enqueue the started chat");
    let (lead, started) = start_a_chat(&mut app, task);
    first.push("The notes are written.");
    first.finish(false);
    wait_for_the_end(&mut app, &started);
    wait_for_the_end(&mut app, &lead);

    app.advance_clock(1_000);
    let mine = "Now translate them for me.";
    let translation = app.provider.enqueue_streamed_reply(mine).expect("enqueue the phone's turn");
    phone_turn(port, &credential, &started, "turn-start-key-mine00001", mine);
    app.wait_until("the phone's run", |a| is_running(a, &started));

    open_chat(&mut app, &lead);
    let more = "Tell it to add a summary.";
    let send = json!({ "action": "send", "chat_id": started.as_str(), "text": "Add a summary." });
    lead_calls(&app, more, &send, "It is yours now.");
    app.send(more);
    app.wait_until("the lead's answer", |a| a.has_text_containing("It is yours now."));
    wait_for_the_end(&mut app, &lead);
    let refusal = "The person has written in \u{201C}Run tests\u{201D} since your last message";
    let told = app.provider.requests().iter().any(|request| aiden_json::to_string(&request.body).contains(refusal));
    assert!(told, "the lead's message is refused");

    let long = "Think about the next release.";
    let _thought = app.provider.enqueue_streamed_reply(long).expect("enqueue the lead");
    app.send(long);
    app.wait_until("the lead's run", |a| is_running(a, &lead));
    app.h.update(|s, _| s.stop());
    wait_for_the_end(&mut app, &lead);
    assert!(!app.try_wait_until(1_000, &|a| !is_running(a, &started)), "the lead's Stop ended the person's own turn");
    translation.push("Here they are.");
    translation.finish(false);
    wait_for_the_end(&mut app, &started);
}

/// A message the phone sends in a started chat's running reply makes that chat the person's: a Stop
/// in the lead leaves it alone.
#[test]
fn a_started_chat_the_phone_steered_is_the_persons() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    let accepts = json!({"accepts": ["runs:control", "runs:observe"]});
    let (status, negotiated) = post(port, "/device/capabilities", &credential, "negotiate-key-steer001", &accepts);
    assert_eq!(status, 200, "negotiate: {negotiated:?}");
    let task = "Started from the lead: check the links.";
    let held = app.provider.enqueue_streamed_reply(task).expect("enqueue the started chat");
    let (lead, started) = start_a_chat(&mut app, task);
    held.push("The first links");
    app.wait_until("the started chat's reply", |a| {
        a.state().turns.live.get(&started).is_some_and(|live| live.text.contains("The first links"))
    });
    wait_for_the_end(&mut app, &lead);

    let took_over = |a: &AppHarness| a.state().services.child_chats.links.get(&started).expect("a link").took_over_at;
    assert_eq!(took_over(&app), None);
    let runs = app.state().services.host_runs.list();
    let run = runs.iter().find(|run| run.chat_id == started && !run.state.is_terminal()).expect("its run");
    let input = json!({ "mode": "steer", "text": "Skip the archive." });
    let (status, accepted) =
        post(port, &format!("/runs/{}/inputs", run.run_id), &credential, "run-steer-key-started001", &input);
    assert_eq!(accepted.get("status").and_then(Value::as_str), Some("admitted"), "steer: {status} {accepted:?}");
    app.wait_until("the chat to be the person's", |a| took_over(a).is_some());

    let long = "Think about the next release.";
    let _thought = app.provider.enqueue_streamed_reply(long).expect("enqueue the lead");
    app.send(long);
    app.wait_until("the lead's run", |a| is_running(a, &lead));
    app.h.update(|s, _| s.stop());
    wait_for_the_end(&mut app, &lead);
    assert!(!app.try_wait_until(1_000, &|a| !is_running(a, &started)), "the lead's Stop ended the person's own chat");
    held.push("The links work.");
    held.finish(false);
    wait_for_the_end(&mut app, &started);
}

/// `screenedPromptAnswersPerson`: the turn a started chat's run owed it makes the chat the person's
/// when they wrote what was not read, and leaves it the lead's when that was a helper's news.
#[test]
fn a_started_chats_owed_turn_is_the_persons_only_for_their_own_message() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let task = "Started from the lead: sort the photos.";
    let first = app.provider.enqueue_streamed_reply(task).expect("enqueue the started chat");
    let (_lead, started) = start_a_chat(&mut app, task);
    first.push("They are sorted.");
    first.finish(false);
    wait_for_the_end(&mut app, &started);

    let took_over = |a: &AppHarness| a.state().services.child_chats.links.get(&started).expect("a link").took_over_at;
    assert_eq!(took_over(&app), None);
    let news = json!({
        "version": 1, "source": "subagent", "tone": "success",
        "title": "Background helper finished", "summary": "The scans are sorted.",
    });
    for (id, text, notice) in
        [("owed-news", "The scans are sorted.", Some(news)), ("owed-mine", "Now the videos.", None)]
    {
        let mut input = json!({ "id": id, "role": "user", "content": text, "createdAt": 2.0 });
        let is_mine = notice.is_none();
        if let (Some(notice), Some(input)) = (notice, input.as_object_mut()) {
            input.insert("notice", notice);
        }
        let reply = app.provider.enqueue_streamed_reply(text).expect("enqueue the owed turn");
        start_owed_turn_for(&app, &started, &input);
        reply.push("Read it.");
        app.wait_until("the owed turn", |a| {
            a.state().turns.live.get(&started).is_some_and(|live| live.text.contains("Read it."))
        });
        reply.finish(false);
        wait_for_the_end(&mut app, &started);
        assert_eq!(took_over(&app).is_some(), is_mine, "{id}");
    }
}

/// `addEventListener("abort", finish)` in the bridge's `wait`: a Stop ends a reply that waits for a
/// background helper at once, and the helper goes on.
#[test]
fn a_stop_ends_a_reply_that_waits_for_a_helper() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    let _helper = start_a_helper(&mut app, "Audit the logs");
    let chat_id = app.state().open_chat_id().expect("the chat is open").to_owned();
    let run_id = app.state().open_chat_subagent_views()[0].run_id.clone();
    let prompt = "Wait for it.";
    let wait = json!({ "action": "wait", "runId": run_id.as_str() });
    calls_tool(&app, prompt, "subagent", &wait, "It never came to this.");
    let stream = phone_turn(port, &credential, &chat_id, "turn-start-key-wait00001", prompt);
    let waiting = |a: &AppHarness| {
        let tool = a.state().turns.live.get(&chat_id).and_then(|live| live.tool_activity.as_ref());
        tool.is_some_and(|tool| tool.tool_name == "subagent" && tool.state == ToolActivityState::Running)
    };
    app.wait_until("the reply to wait", waiting);
    assert!(!app.try_wait_until(500, &|a| !waiting(a)), "the helper is still at work");

    let (status, stopped) =
        post(port, &format!("/streams/{stream}/cancel"), &credential, "turn-stop-key-wait000001", &json!({}));
    assert!((200..300).contains(&status), "cancel: {status} {stopped:?}");
    // The wait itself would last 30 seconds. The harness counts frames, which take longer than the
    // five milliseconds it reckons for each, so the limit stays far below that.
    assert!(app.try_wait_until(2_000, &|a| !is_running(a, &chat_id)), "the Stop ends the wait");
    let helper = app.state().open_chat_subagent_views().into_iter().find(|view| view.run_id == run_id);
    assert!(helper.expect("the helper").state.is_active(), "the helper goes on");
}

/// `observePendingUserGuidance(() => hasPendingUserSteer())` and the workflow supervisor's
/// `pendingUserGuidance`: what the phone writes while its reply is still asking for helpers is read
/// before any of them starts.
#[test]
fn a_steer_from_the_phone_comes_before_the_helpers_its_reply_asked_for() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    let helpers = json!({ "tasks": [{ "role": "scout", "label": "Audit", "task": "Never started: tasks" }] });
    let stage = json!({ "key": "audit", "role": "scout", "label": "Audit", "task": "Never started: pipeline" });
    let lanes = json!([{ "laneId": "one", "label": "One", "stages": [stage] }]);
    let pipeline = json!({ "action": "run_pipeline", "pipeline": { "label": "Audit", "lanes": lanes } });
    for (name, arguments, told) in [
        ("tasks", helpers, "Stopped because the user sent new guidance."),
        ("pipeline", pipeline, "Pipeline launch deferred because user guidance is pending."),
    ] {
        let chat_id = create_chat(port, &credential);
        let prompt = format!("Have the logs audited: {name}.");
        // The first step loads the tool, the next one calls it.
        let call = |id: &str, function: Value| json!({ "tool_calls": [{ "index": 0, "id": id, "type": "function", "function": function }] });
        let loading = app.provider.enqueue_streamed_reply(&prompt).expect("enqueue the first step");
        loading.push_delta(call("load", json!({ "name": "load_tools", "arguments": "{\"names\":[\"subagent\"]}" })));
        loading.finish(true);
        let reply = app.provider.enqueue_streamed_reply(&format!("logs audited: {name}")).expect("enqueue the call");
        let stream = phone_turn(port, &credential, &chat_id, &format!("turn-start-key-early-{name}"), &prompt);
        reply.push("They can do it.");
        reply.push_delta(call("call-1", json!({ "name": "subagent", "arguments": "" })));
        app.wait_until("the reply to ask for helpers", |a| {
            a.state().turns.live.get(&chat_id).is_some_and(|live| live.text.contains("They can do it."))
        });

        let steer = format!("Not the logs: {name}.");
        let answer = app.provider.enqueue_streamed_reply(&steer).expect("enqueue the answer");
        answer.push("Then I leave them.");
        answer.finish(false);
        let input = json!({ "mode": "steer", "text": steer.as_str() });
        let key = format!("turn-steer-key-early-{name}");
        let (status, accepted) = post(port, &format!("/streams/{stream}/inputs"), &credential, &key, &input);
        assert!((200..300).contains(&status), "steer: {status} {accepted:?}");
        reply.push_delta(json!({
            "tool_calls": [{ "index": 0, "function": { "arguments": aiden_json::to_string(&arguments) } }]
        }));
        reply.finish(true);
        wait_for_the_end(&mut app, &chat_id);

        let sent: Vec<String> =
            app.provider.requests().iter().map(|request| aiden_json::to_string(&request.body)).collect();
        let task = format!("Never started: {name}");
        let of_a_helper = sent.iter().find(|body| body.contains(&task) && !body.contains(&prompt));
        assert_eq!(of_a_helper, None, "{name}: a helper started");
        assert!(sent.iter().any(|body| body.contains(&steer) && body.contains(told)), "{name}: {sent:?}");
    }
}

/// A message in a running reply is the person writing, from the phone too: it ends a snooze.
#[test]
fn a_steer_from_the_phone_ends_the_chats_snooze() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    let chat_id = create_chat(port, &credential);
    let prompt = "Write the long report.";
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("enqueue the reply");
    let stream = phone_turn(port, &credential, &chat_id, "turn-start-key-snooze001", prompt);
    app.wait_until("the phone's run", |a| is_running(a, &chat_id));
    let triage = std::sync::Arc::clone(&app.state().inbox.triage_store);
    let later = app.state().now() as f64 + 3_600_000.0;
    let snooze = TriagePatch { snooze_until: Some(Some(later)), ..TriagePatch::default() };
    triage.set(&chat_id, &snooze, None).expect("snoozed");

    let input = json!({ "mode": "steer", "text": "Keep it short." });
    let (status, accepted) =
        post(port, &format!("/streams/{stream}/inputs"), &credential, "turn-steer-key-snooze001", &input);
    assert_eq!((status, accepted.get("status").and_then(Value::as_str)), (200, Some("admitted")), "{accepted:?}");
    app.wait_until("the snooze to end", |_| {
        triage.get(&chat_id).ok().flatten().is_none_or(|entry| entry.snoozed_until.is_none())
    });
    reply.push("Done.");
    reply.finish(false);
    wait_for_the_end(&mut app, &chat_id);
}

/// `localRenderer: false`: a phone's turn has no canvas tools, so it is not told how to use them.
/// The window's turns in the same chat are.
#[test]
fn a_phones_turn_in_a_design_chat_is_not_told_about_the_canvas() {
    const SECTION: &str = "## Design mode is on";
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    app.send("Design the landing page");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().expect("the chat is open").to_owned();
    wait_for_the_end(&mut app, &chat_id);
    crate::design_app_server::helpers::slash(&mut app, "/design");
    app.wait_until("design mode", |a| a.state().services.design.is_chat_design_mode_on(&chat_id));
    let told = |app: &AppHarness, prompt: &str| {
        let requests = app.provider.requests();
        let mut bodies = requests.iter().map(|request| aiden_json::to_string(&request.body));
        bodies.find(|body| body.contains(prompt)).expect("the turn's request").contains(SECTION)
    };

    let at_the_desk = "Make the headline bigger.";
    app.send(at_the_desk);
    app.wait_until("the reply", |a| {
        a.provider.requests().iter().any(|r| aiden_json::to_string(&r.body).contains(at_the_desk))
    });
    wait_for_the_end(&mut app, &chat_id);
    assert!(told(&app, at_the_desk));

    let on_the_phone = "And the button?";
    let reply = app.provider.enqueue_streamed_reply(on_the_phone).expect("enqueue the phone's turn");
    phone_turn(port, &credential, &chat_id, "turn-start-key-design001", on_the_phone);
    app.wait_until("the phone's run", |a| is_running(a, &chat_id));
    reply.push("Done.");
    reply.finish(false);
    wait_for_the_end(&mut app, &chat_id);
    assert!(!told(&app, on_the_phone));
}
