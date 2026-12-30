//! rust-only: what a person sends while the files are recorded before a turn
//! (`capturePreTurnCheckpoint`, `main/services/llm-client.ts`). The run shows as running and takes
//! no input yet. main answers a phone `run_not_active` then, which the phone shows as "The run
//! already finished"; here the message waits for the run.
//!
//! Loopback only (`AIDEN_REMOTE_LOOPBACK_ONLY=1`, curl `-k`); never the real Keychain.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use aiden_chat_orchestration::service::{OpenTurnCheckpoint, TurnCheckpoints};
use aiden_chats::TriagePatch;
use aiden_e2e::{AppHarness, pause};
use aiden_json::{Value, json};

use super::local_host_adapter::{create_chat, launch_and_pair, open_chat, phone_turn, post};

/// Records nothing until it is let go.
#[derive(Default)]
struct Held {
    asked: AtomicBool,
    release: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl TurnCheckpoints for Held {
    async fn before_turn(&self, _chat_id: &str, _turn_id: &str) -> Option<Box<dyn OpenTurnCheckpoint>> {
        self.asked.store(true, Ordering::SeqCst);
        self.release.notified().await;
        None
    }
}

/// The next turn's files take until the returned recorder is let go.
fn hold_the_recording(app: &AppHarness) -> Arc<Held> {
    let held = Arc::new(Held::default());
    let service = &app.state().services.background.as_ref().expect("the app started").service;
    drop(service.clone().with_turn_checkpoints(held.clone()));
    held
}

/// The phone starts a turn, which is answered once it is prepared. Returns its stream meanwhile.
fn phone_starts(
    app: &mut AppHarness,
    held: &Held,
    (port, credential, chat_id): (u32, &str, &str),
    key: &str,
    prompt: &str,
) -> (String, JoinHandle<String>) {
    let (credential, chat, key) = (credential.to_owned(), chat_id.to_owned(), key.to_owned());
    let prompt = prompt.to_owned();
    let started = std::thread::spawn(move || phone_turn(port, &credential, &chat, &key, &prompt));
    if !app.try_wait_until(20_000, &|_| held.asked.load(Ordering::SeqCst)) {
        let saved = app
            .state()
            .services
            .chats
            .get(chat_id)
            .ok()
            .flatten()
            .map(|chat| aiden_json::to_string(&Value::Object(chat)));
        let answer = started.is_finished().then(|| started.join());
        panic!("nothing was recorded; the phone got {answer:?}; the chat: {saved:?}");
    }
    let service = &app.state().services.background.as_ref().expect("the app started").service;
    (service.stream_id_for_chat(chat_id).expect("the starting run"), started)
}

/// The phone sends `text` into the run, which answers when it can.
fn phone_sends(
    port: u32,
    credential: &str,
    inputs: &str,
    key: &str,
    mode: &str,
    text: &str,
) -> JoinHandle<(u16, Value)> {
    let (path, credential, key) = (inputs.to_owned(), credential.to_owned(), key.to_owned());
    let body = json!({ "mode": mode, "text": text });
    let sent = std::thread::spawn(move || post(port, &path, &credential, &key, &body));
    // Long enough to reach the app before the next one.
    pause(Duration::from_millis(400));
    sent
}

fn field<'a>(answer: &'a Value, key: &str) -> Option<&'a str> {
    answer.get(key).and_then(Value::as_str)
}

fn is_running(app: &AppHarness, chat_id: &str) -> bool {
    app.state().turns.live.contains_key(chat_id)
}

fn wait_for_the_end(app: &mut AppHarness, chat_id: &str) {
    app.wait_until("the run to settle", |a| {
        !is_running(a, chat_id) && !a.state().services.admission.is_admitted(chat_id)
    });
}

fn asked_the_model(app: &AppHarness, text: &str) -> bool {
    app.provider.requests().iter().any(|request| aiden_json::to_string(&request.body).contains(text))
}

#[test]
fn a_phones_messages_wait_for_a_run_that_is_still_starting() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    let chat_id = create_chat(port, &credential);
    open_chat(&mut app, &chat_id);
    let held = hold_the_recording(&app);
    let prompt = "Write the long report.";
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("enqueue the reply");
    let phone = (port, credential.as_str(), chat_id.as_str());
    let (stream, started) = phone_starts(&mut app, &held, phone, "turn-start-key-held00001", prompt);
    let triage = Arc::clone(&app.state().inbox.triage_store);
    let later = app.state().now() as f64 + 3_600_000.0;
    let snooze = TriagePatch { snooze_until: Some(Some(later)), ..TriagePatch::default() };
    triage.set(&chat_id, &snooze, None).expect("snoozed");

    let inputs = format!("/streams/{stream}/inputs");
    let steer = phone_sends(port, &credential, &inputs, "turn-steer-key-held00001", "steer", "Keep it short.");
    let follow_up = phone_sends(port, &credential, &inputs, "turn-queue-key-held00001", "queue", "Then list files.");
    let again = json!({ "text": "Another one." });
    let (status, _) = post(port, &format!("/chats/{chat_id}/turns"), &credential, "turn-start-key-held00002", &again);
    assert_eq!(status, 409, "the chat has a run");
    assert!(!steer.is_finished() && !follow_up.is_finished(), "the run takes no input yet");

    held.release.notify_one();
    for (sent, queue) in [(steer, "steer"), (follow_up, "follow-up")] {
        app.wait_until("the phone's answer", |_| sent.is_finished());
        let (status, answer) = sent.join().expect("the request ended");
        assert_eq!((status, field(&answer, "status"), field(&answer, "queue")), (200, Some("admitted"), Some(queue)));
    }
    assert_eq!(started.join().expect("the turn is answered"), stream);
    app.wait_until("the snooze to end", |_| {
        triage.get(&chat_id).ok().flatten().is_none_or(|entry| entry.snoozed_until.is_none())
    });
    reply.push("Done.");
    reply.finish(false);
    wait_for_the_end(&mut app, &chat_id);
    for text in ["Keep it short.", "Then list files."] {
        assert!(asked_the_model(&app, text), "{text}");
        assert!(app.has_text_containing(text), "{text}: {}", app.h.tree());
    }
}

/// The phone keeps its draft: nothing the run will not answer is saved.
#[test]
fn a_phones_stop_does_not_wait_for_the_message_before_it() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    let chat_id = create_chat(port, &credential);
    open_chat(&mut app, &chat_id);
    let held = hold_the_recording(&app);
    let phone = (port, credential.as_str(), chat_id.as_str());
    let (stream, _started) = phone_starts(&mut app, &held, phone, "turn-start-key-held00003", "Write the long report.");
    let inputs = format!("/streams/{stream}/inputs");
    let steer = phone_sends(port, &credential, &inputs, "turn-steer-key-held00003", "steer", "Keep it short.");
    let (status, stopped) =
        post(port, &format!("/streams/{stream}/cancel"), &credential, "turn-stop-key-held000003", &json!({}));
    assert!((200..300).contains(&status), "cancel: {status} {stopped:?}");
    app.wait_until("the phone's answer", |_| steer.is_finished());
    let (_, answer) = steer.join().expect("the request ended");
    assert_eq!(field(&answer, "status"), Some("rejected"), "{answer:?}");
    assert_eq!(answer.get("committed").and_then(Value::as_bool), Some(false), "{answer:?}");
    wait_for_the_end(&mut app, &chat_id);
    assert!(!app.has_text_containing("Keep it short."), "{}", app.h.tree());
}

/// The window asks again by itself (`admitRunInputOnceStarted`); a phone that joins in waits.
#[test]
fn guidance_waits_for_a_window_run_that_is_still_starting() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    let accepts = json!({"accepts": ["runs:control", "runs:observe"]});
    let (status, negotiated) = post(port, "/device/capabilities", &credential, "negotiate-key-held001", &accepts);
    assert_eq!(status, 200, "negotiate: {negotiated:?}");
    let held = hold_the_recording(&app);
    let prompt = "Write the long report.";
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("enqueue the reply");
    app.send(prompt);
    app.wait_until("the recording", |_| held.asked.load(Ordering::SeqCst));
    let chat_id = app.state().open_chat_id().expect("the chat is open").to_owned();
    let run_of = |a: &AppHarness| {
        a.state().services.host_runs.list().into_iter().find(|run| run.chat_id == chat_id && !run.state.is_terminal())
    };
    app.wait_until("the run in the host's list", |a| run_of(a).is_some());
    let inputs = format!("/runs/{}/inputs", run_of(&app).expect("its run").run_id);
    let phone = phone_sends(port, &credential, &inputs, "run-steer-key-held00001", "steer", "In English.");

    app.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, "Keep it short.");
    app.click_button("Choose message action");
    app.click_role("menuitemradio", "Steer Add guidance without stopping");
    app.wait_until("the guidance waits", |a| a.state().composer.sending);
    assert!(!app.has_text_containing("Guidance sent") && !phone.is_finished());
    held.release.notify_one();
    app.wait_until("the steer receipt", |a| a.has_text_containing("Guidance sent"));
    app.wait_until("the phone's answer", |_| phone.is_finished());
    let (_, answer) = phone.join().expect("the request ended");
    assert_eq!(field(&answer, "status"), Some("admitted"), "{answer:?}");
    reply.push("Done.");
    reply.finish(false);
    wait_for_the_end(&mut app, &chat_id);
    for text in ["Keep it short.", "In English."] {
        assert!(asked_the_model(&app, text), "{text}");
    }
}
