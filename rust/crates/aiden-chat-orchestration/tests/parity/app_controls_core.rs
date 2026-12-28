//! port-of: main/services/app-controls-core.test.ts
//!
//! What the system prompt says about the app tools; the tools are tested in `aiden-settings-service`.

use std::collections::HashSet;

use aiden_chat_orchestration::prompt::aiden_app_guidance;

fn guidance(tools: &[&str]) -> String {
    aiden_app_guidance(Some(&tools.iter().map(|tool| (*tool).to_owned()).collect::<HashSet<_>>()))
}

/// ts: app guidance only describes the app tools a chat really has
#[test]
fn app_guidance_only_describes_the_app_tools_a_chat_really_has() {
    let full =
        guidance(&["aiden_help", "aiden_get_state", "aiden_show_controls", "aiden_set_preference", "aiden_open"]);
    assert!(full.contains("only settings you can change are the rows aiden_get_state returns"));
    assert!(full.contains("aiden_open"));
    // main `aiden-app-knowledge.ts`: it changes the full Appearance, and proposes the rest.
    assert!(full.contains("full Appearance colors, fonts, font sizes, contrast, layout, and new-chat model"));
    assert!(full.contains("For MCP servers, custom providers"));
    assert!(!full.contains("You cannot change anything else from chat"));
    // A phone chat has help and panels only.
    let phone = guidance(&["aiden_help", "aiden_show_controls"]);
    for absent in ["aiden_get_state", "aiden_set_preference", "aiden_open"] {
        assert!(!phone.contains(absent), "{absent}");
    }
    assert!(phone.contains("cannot read live values or change settings yourself in this chat; show the controls"));
    // Reading without changing: told to read live values, and only that it cannot change them.
    let read_only = guidance(&["aiden_help", "aiden_get_state"]);
    assert!(read_only.contains("aiden_get_state before stating a value"));
    assert!(read_only.contains("cannot change settings yourself in this chat."));
    assert!(!read_only.contains("cannot read live values"));
}
