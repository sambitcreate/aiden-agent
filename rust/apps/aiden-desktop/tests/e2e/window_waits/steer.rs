//! Steering a response while the person's own `UserPromptSubmit` hook looks at the text.

use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options};

use super::timed;

const STOP: &str = "Stop generating";

/// A `UserPromptSubmit` hook that notes the text and goes on when `go` exists, or by itself after a
/// while.
fn add_slow_hook(app: &AppHarness, note: &std::path::Path, go: &std::path::Path) {
    let command = format!(
        "cat >> '{}'; n=0; while [ ! -e '{}' ] && [ $n -lt 120 ]; do sleep 0.05; n=$((n+1)); done",
        note.display(),
        go.display()
    );
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    let saved = runtime.block_on(app.state().hooks.save_hook(aiden_hooks::HookProposalInput {
        scope: aiden_hooks::HookScope::Global,
        event: "UserPromptSubmit".to_owned(),
        matcher: None,
        handler: Some(serde_json::json!({ "type": "command", "command": command })),
        name: None,
        existing_id: None,
        delete: false,
        origin: aiden_hooks::HookOrigin::Owner,
    }));
    assert!(saved.is_ok(), "the hook is saved");
}

fn steer(app: &mut AppHarness, text: &str) {
    app.fill(COMPOSER_INPUT_KEY, text);
    app.wait_until("the Steer pill", |a| a.button("Steer response").is_some());
    app.press("Enter");
}

fn in_transcript(app: &AppHarness, text: &str) -> usize {
    app.state().transcript.messages.iter().filter(|message| message.content.contains(text)).count()
}

#[test]
fn the_window_goes_on_while_a_hook_looks_at_guidance() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    crate::chat_message_queue::steer_by_default(&mut app);
    app.provider.hold_completions();
    app.send("A response that takes guidance");
    app.wait_until("the held response", |a| a.button(STOP).is_some());
    let (note, go) = (app.root().join("asked.txt"), app.root().join("go"));
    add_slow_hook(&app, &note, &go);

    let took = timed(&mut app, "steering past a slow hook", |app| {
        steer(app, "Use a shorter answer");
        app.wait_until("the hook to look at it", |_| note.exists());
        app.click_button("Settings");
        app.pump();
    });
    assert!(!app.has_text_containing("Guidance sent"), "the hook has not answered");
    assert!(took < std::time::Duration::from_secs(5), "the window stood still for {took:?}");

    std::fs::write(&go, "").expect("let the hook go on");
    app.wait_until("the guidance in the conversation", |a| {
        a.has_text_containing("Guidance sent") || in_transcript(a, "Use a shorter answer") == 1
    });
    app.provider.release_completions();
    app.wait_until("the guidance on the wire", |a| {
        let sent = a.provider.requests();
        sent.iter().any(|request| aiden_json::to_string(&request.body).contains("Use a shorter answer"))
    });
    let noted = std::fs::read_to_string(&note).expect("what the hook was given");
    assert_eq!(noted.matches("Use a shorter answer").count(), 1, "asked once: {noted}");
}
