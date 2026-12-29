//! Rust-only: a phone uses a chat whose provider the desktop can't send to.

use aiden_e2e::{AppHarness, Options};
use aiden_json::json;

use crate::remote_restart_and_media::{pair, text};

const WHY: &str = "Mistral doesn't work in this version of Aiden yet. Choose another provider.";

#[test]
fn a_phone_is_told_that_the_provider_of_its_chat_does_not_work_here() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let options = Options::default()
        .with_workspace("Aiden E2E workspace")
        .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1")
        .with_env("MISTRAL_API_KEY", "ordinary-mistral-credential");
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    let phone = pair(&mut app, "iphone", true);
    let chat_id = phone.create_chat("unsupported-chat-0001");
    // As Electron, which talks to Mistral, saved it.
    app.state().set_open_chat_model(&chat_id, "mistral", "mistral-medium-latest", None).expect("the chat's model");
    let asked = app.provider.requests().len();
    let (status, refused) =
        phone.post(&format!("/chats/{chat_id}/turns"), "unsupported-turn-0001", &json!({ "text": "Hello" }));
    assert_eq!(status, 400, "{refused:?}");
    assert!(aiden_json::to_string(&refused).contains(WHY), "{refused:?}");
    assert_eq!(app.provider.requests().len(), asked);

    // The same for a task that the phone saves.
    let task = json!({
        "name": "Morning summary", "schedule": "0 8 * * *", "timezone": "UTC", "mode": "llm",
        "permission": "read-only", "confirmedForeground": true,
        "prompt": "Summarize the day.", "providerId": "mistral", "modelId": "mistral-medium-latest",
    });
    let (status, refused) = phone.post("/scheduled-tasks", "unsupported-task-0001", &task);
    assert_ne!(status, 201, "{refused:?}");
    assert!(aiden_json::to_string(&refused).contains(WHY), "{refused:?}");
    assert_ne!(text(&refused, "name"), "Morning summary");
}
