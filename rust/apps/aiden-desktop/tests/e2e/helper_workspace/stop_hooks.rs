//! rust-only: the person's `SubagentStop` hooks and the helpers of an ordinary chat.

use aiden_hooks::{HookOrigin, HookProposalInput, HookScope};

use super::{launch, lead_turn, runtime};

/// llm-client.ts:3280-3315: the chats whose own turns run hooks tell them about their helpers.
#[test]
fn a_subagent_stop_hook_hears_about_a_chats_helper() {
    let mut app = launch("full", &[]);
    let heard = app.state().paths.user_data.join("heard.json");
    let command = format!("cat > '{0}.tmp' && mv '{0}.tmp' '{0}'", heard.display());
    let saved = runtime().block_on(app.state().hooks.save_hook(HookProposalInput {
        scope: HookScope::Global,
        event: "SubagentStop".to_owned(),
        matcher: None,
        handler: Some(serde_json::json!({ "type": "command", "command": command })),
        name: None,
        existing_id: None,
        delete: false,
        origin: HookOrigin::Owner,
    }));
    assert!(saved.is_ok_and(|hook| hook.is_some()), "the owner's hook saves");

    let task = aiden_json::json!({ "role": "scout", "label": "Look", "task": "Look around." });
    let told = lead_turn(
        &mut app,
        "Send a helper.",
        aiden_json::json!({ "execution": "foreground", "context": "fresh", "tasks": [task] }),
    );
    app.wait_until("the hook ran", |_| heard.exists());
    let heard: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&heard).expect("what the hook was told")).expect("json");
    assert_eq!(
        (&heard["hook_event_name"], &heard["agent_type"], &heard["aiden_label"], &heard["aiden_status"]),
        (&"SubagentStop".into(), &"scout".into(), &"Look".into(), &"completed".into()),
        "{heard}"
    );
    let summary = heard["last_assistant_message"].as_str().expect("a summary");
    assert!(!summary.is_empty() && told.contains(summary), "{summary}: {told}");
}
