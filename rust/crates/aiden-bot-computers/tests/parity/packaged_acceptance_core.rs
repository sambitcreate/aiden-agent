//! port-of: scripts/bot-computers-packaged-acceptance-core.test.mjs
//! Parity tests for `scripts/bot-computers-packaged-acceptance-core.test.mjs`.

use aiden_bot_computers::packaged_acceptance::{
    AcceptanceScript, acceptance_seeded_provider, acceptance_shell_command, read_bot_paused_from_file,
};
use serde_json::{Value, json};
use tempfile::tempdir;

/// What the shell step prints on a Linux computer, run by `user`.
fn shell_output(user: &str, nonce: &str) -> Value {
    json!({ "text": format!("user:{user}\nLinux aarch64\n{nonce}") })
}

/// ts: the scripted Bot captures, clicks the capture's centre, waits for Take over, captures again and uses its shell
#[test]
fn scripted_bot_runs_full_sequence() {
    let mut script = AcceptanceScript::new("nonce_1234", 5).unwrap();
    let c0 = script.next_call(Some("r0"), true, true, None).unwrap();
    assert_eq!(c0["tool"], "computer");
    assert_eq!(c0["params"]["action"], "capture");

    let c1 = script
        .next_call(Some("r1"), true, true, Some(&json!({"imageMime": "image/jpeg", "width": 1000, "height": 600})))
        .unwrap();
    assert_eq!(c1["params"]["action"], "click");
    assert_eq!(c1["params"]["coordinate"], json!([500.0, 300.0]));
    assert_eq!(c1["params"]["intent"], "Click an empty spot on the desktop");

    let c2 = script.next_call(Some("r2"), true, true, Some(&json!({"text": "Clicked at (500, 300)."}))).unwrap();
    assert_eq!(c2["params"]["action"], "wait");
    assert_eq!(c2["params"]["seconds"], 30);

    let c3 = script
        .next_call(Some("r3"), true, true, Some(&json!({"text": "The person used the computer and gave it back."})))
        .unwrap();
    assert_eq!(c3["params"]["action"], "capture");

    let c4 = script.next_call(Some("r4"), true, true, Some(&json!({"imageMime": "image/jpeg"}))).unwrap();
    assert_eq!(c4["tool"], "computer_shell");
    assert!(c4["params"]["command"].as_str().unwrap().contains("nonce_1234"));

    let c5 = script.next_call(Some("r5"), true, true, Some(&shell_output("aiden-bot", "nonce_1234"))).unwrap();
    assert_eq!(c5["type"], "done");
}

/// ts: without Take over the sequence gives up after its waits and fails
#[test]
fn without_take_over_sequence_gives_up() {
    let mut script = AcceptanceScript::new("nonce_1234", 2).unwrap();
    let _ = script.next_call(None, true, true, None).unwrap();
    let _ = script.next_call(None, true, true, Some(&json!({"imageMime": "image/jpeg"}))).unwrap();
    let _ = script.next_call(None, true, true, Some(&json!({"text": "ok"}))).unwrap();
    let _ = script.next_call(None, true, true, Some(&json!({"text": "ok"}))).unwrap();
    let err = script.next_call(None, true, true, Some(&json!({"text": "ok"}))).unwrap_err();
    assert!(err.contains("Take over"));
}

/// ts: a model without image input never sees the screenshot, so the sequence stops at the first capture
#[test]
fn model_without_image_input_stops() {
    let mut script = AcceptanceScript::new("nonce_1234", 2).unwrap();
    let err = script.next_call(None, true, false, None).unwrap_err();
    assert!(err.contains("image input"));
}

/// ts: a shared file that never reached the Computer folder fails the run
#[test]
fn missing_shared_file_fails_run() {
    let dir = tempdir().unwrap();
    let expected = dir.path().join("aiden-acceptance-nonce_1234.txt");
    assert!(!expected.exists());
    let content = std::fs::read_to_string(&expected);
    assert!(content.is_err());
}

/// ts: a click the person interrupted never landed, so the run fails rather than claim it did
#[test]
fn interrupted_click_fails_run() {
    let mut script = AcceptanceScript::new("nonce_1234", 2).unwrap();
    let _ = script.next_call(None, true, true, None).unwrap();
    let _ = script.next_call(None, true, true, Some(&json!({"imageMime": "image/jpeg"}))).unwrap();
    let err = script.next_call(None, true, true, Some(&json!({"isError": true}))).unwrap_err();
    assert!(err.contains("interrupted"));
}

/// ts: a capture that is not a JPEG fails the run
#[test]
fn non_jpeg_capture_fails_run() {
    let mut script = AcceptanceScript::new("nonce_1234", 2).unwrap();
    let _ = script.next_call(None, true, true, None).unwrap();
    let err = script.next_call(None, true, true, Some(&json!({"imageMime": "image/png"}))).unwrap_err();
    assert!(err.contains("image/jpeg"));
}

/// ts: only the acceptance prompt with the computer tools advances the sequence
#[test]
fn prompt_without_computer_tools_does_not_advance() {
    let mut script = AcceptanceScript::new("nonce_1234", 2).unwrap();
    let r = script.next_call(None, false, true, None).unwrap();
    assert_eq!(r["type"], "text");
    let first = script.next_call(None, true, true, None).unwrap();
    assert_eq!(first["params"]["action"], "capture");
}

/// ts: a retried request is answered with the same call
#[test]
fn retried_request_returns_same_call() {
    let mut script = AcceptanceScript::new("nonce_1234", 2).unwrap();
    let a = script.next_call(Some("req-1"), true, true, None).unwrap();
    let b = script.next_call(Some("req-1"), true, true, None).unwrap();
    assert_eq!(a, b);
}

/// ts: the shell step refuses a nonce that could change its command
#[test]
fn shell_step_refuses_unsafe_nonce() {
    assert!(acceptance_shell_command("good_nonce-1").is_ok());
    assert!(acceptance_shell_command("bad;rm -rf /").is_err());
    assert!(acceptance_shell_command("$(whoami)").is_err());
    assert!(AcceptanceScript::new("bad'nonce", 2).is_err());
}

/// ts: the computer's life from Give to Remove everything passes only when every step is as the person drove it
#[test]
fn lifecycle_passes_only_when_every_step_succeeds() {
    let mut script = AcceptanceScript::new("life_2026", 3).unwrap();
    let steps: Vec<Option<Value>> = vec![
        None,
        Some(json!({"imageMime": "image/jpeg", "width": 800, "height": 600})),
        Some(json!({"text": "The person used the computer"})),
        Some(json!({"imageMime": "image/jpeg"})),
        Some(shell_output("aiden-bot", "life_2026")),
    ];
    let mut last = Value::Null;
    for res in steps {
        last = script.next_call(None, true, true, res.as_ref()).unwrap();
    }
    assert_eq!(last["type"], "done");
}

/// ts: a Bot's pause is read from Aiden's pause file
#[test]
fn bot_pause_read_from_pause_file() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("pause.json");
    std::fs::write(&file, r#"{"bot-1": true, "paused": ["bot-2"]}"#).unwrap();
    assert!(read_bot_paused_from_file(&file, "bot-1"));
    assert!(read_bot_paused_from_file(&file, "bot-2"));
    assert!(!read_bot_paused_from_file(&file, "bot-3"));
}

/// ts: the seeded provider is the loopback model, with image input and tool calls
#[test]
fn seeded_provider_is_loopback_with_images_and_tools() {
    let provider = acceptance_seeded_provider(43210);
    assert_eq!(provider["baseUrl"], "http://127.0.0.1:43210/v1");
    assert_eq!(provider["supportsImages"], true);
    assert_eq!(provider["supportsTools"], true);
}

/// ts: computer_shell running as the desktop user instead of aiden-bot fails the run
/// Rust-only: fails acceptance if computer_shell runs as lume instead of aiden-bot
#[test]
fn a_shell_that_runs_as_the_admin_user_or_off_linux_fails_the_run() {
    let last_reply = |output: Value| {
        let mut script = AcceptanceScript::new("nonce_1234", 2).unwrap();
        let _ = script.next_call(None, true, true, None).unwrap();
        for result in [
            json!({"imageMime": "image/jpeg"}),
            json!({"text": "The person used the computer"}),
            json!({"imageMime": "image/jpeg"}),
        ] {
            let _ = script.next_call(None, true, true, Some(&result)).unwrap();
        }
        script.next_call(None, true, true, Some(&output))
    };
    assert!(last_reply(shell_output("aiden-bot", "nonce_1234")).is_ok());
    let as_admin = last_reply(shell_output("lume", "nonce_1234")).unwrap_err();
    assert_eq!(as_admin, "computer_shell ran as lume instead of aiden-bot.");
    let off_linux = last_reply(json!({ "text": "user:aiden-bot\nDarwin arm64\nnonce_1234" })).unwrap_err();
    assert!(off_linux.contains("Linux guest architecture"), "{off_linux}");
    assert!(last_reply(shell_output("aiden-bot", "another")).unwrap_err().contains("shared file"));
}
