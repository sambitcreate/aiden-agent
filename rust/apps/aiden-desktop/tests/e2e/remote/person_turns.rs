//! rust-only (`cancel`, `personWroteTurn` and `onPersonWrote`, `main/services/llm-client.ts`): what
//! a person does from a paired phone means the same for a chat's started chats and its snooze as
//! when they do it in the window.
//!
//! Loopback only (`AIDEN_REMOTE_LOOPBACK_ONLY=1`, curl `-k`); never the real Keychain.

use aiden_chats::TriagePatch;
use aiden_e2e::{AppHarness, ScriptedCall, ToolScenario};
use aiden_fake_provider::StreamedReplyController;
use aiden_json::{Value, json};

use super::local_host_adapter::{create_chat, launch_and_pair, open_chat, phone_turn, post};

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
    assert!((200..300).contains(&status), "steer: {status} {accepted:?}");
    app.wait_until("the snooze to end", |_| {
        triage.get(&chat_id).ok().flatten().is_none_or(|entry| entry.snoozed_until.is_none())
    });
    reply.push("Done.");
    reply.finish(false);
    wait_for_the_end(&mut app, &chat_id);
}
