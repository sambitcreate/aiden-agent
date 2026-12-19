//! port-of: packages/cli/tests/extensions.test.mjs

use std::path::Path;

use aiden_json::{Value, json};
use aiden_server::daemon_turns::{
    AidenCliSettings, AidenExtensionShape, AppControlPolicy, BridgeTool, InlineExtensionApi,
    aiden_extension_to_inline_factory, memory_enabled_for, read_aiden_settings, workspace_scope_id,
    write_aiden_settings,
};

use super::support::is_safe_id;

/// ts: bridge registers tools and chains system prompts onto before_agent_start
#[test]
fn bridge_registers_tools_and_chains_system_prompts_onto_before_agent_start() {
    let inline = aiden_extension_to_inline_factory(
        "aiden-demo",
        AidenExtensionShape {
            id: "aiden.demo".to_owned(),
            system_prompt: Some("Use the demo tool politely.".to_owned()),
            tools: vec![BridgeTool { name: "demo_tool".to_owned(), description: "Demo".to_owned() }],
        },
    );
    let mut fake_pi = InlineExtensionApi::default();
    (inline.factory)(&mut fake_pi);
    assert_eq!(fake_pi.registered_tools, vec!["demo_tool"]);
    let result = fake_pi.run_before_agent_start("BASE");
    assert_eq!(result.system_prompt, "BASE\n\nUse the demo tool politely.");
}

/// ts: aiden.json settings reject wrong-typed values (desktop normalization parity)
#[test]
fn aiden_json_settings_reject_wrong_typed_values() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("aiden.json"), aiden_json::to_string(&json!({ "memoryEnabled": "false" }))).unwrap();
    assert_eq!(read_aiden_settings(dir.path()).unwrap().memory_enabled, None);

    std::fs::write(dir.path().join("aiden.json"), aiden_json::to_string(&json!({ "appControlPolicy": "always" })))
        .unwrap();
    assert_eq!(read_aiden_settings(dir.path()).unwrap().app_control_policy, Some(AppControlPolicy::Disabled));
}

/// ts: memory scope id matches the desktop SAFE_ID charset and is stable per folder
#[test]
fn memory_scope_id_matches_desktop_safe_id_charset_and_is_stable_per_folder() {
    let a = workspace_scope_id(Path::new("/tmp/some workspace"));
    let b = workspace_scope_id(Path::new("/tmp/some workspace"));
    let c = workspace_scope_id(Path::new("/tmp/other"));
    assert_eq!(a, b);
    assert_ne!(a, c);
    assert!(is_safe_id(&a), "scope id outside SAFE_ID charset: {a}");

    let dir = tempfile::tempdir().unwrap();
    assert!(memory_enabled_for(dir.path(), None).unwrap());
    std::fs::write(dir.path().join("aiden.json"), aiden_json::to_string(&json!({ "memoryEnabled": false }))).unwrap();
    assert!(!memory_enabled_for(dir.path(), None).unwrap());
}

/// ts: aiden.json settings preserve other features and reject corrupt authority state
#[test]
fn aiden_json_settings_preserve_other_features_and_reject_corrupt_authority_state() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(read_aiden_settings(dir.path()).unwrap().memory_enabled, None);

    write_aiden_settings(
        dir.path(),
        &AidenCliSettings { memory_enabled: Some(false), skills_enabled: Some(true), app_control_policy: None },
    )
    .unwrap();
    let read = read_aiden_settings(dir.path()).unwrap();
    assert_eq!(read.memory_enabled, Some(false));
    assert_eq!(read.skills_enabled, Some(true));

    std::fs::write(
        dir.path().join("aiden.json"),
        aiden_json::to_string(&json!({ "scheduledTasksEnabled": false, "memoryEnabled": true })),
    )
    .unwrap();
    write_aiden_settings(
        dir.path(),
        &AidenCliSettings { memory_enabled: Some(false), skills_enabled: None, app_control_policy: None },
    )
    .unwrap();
    let raw: Value = aiden_json::parse(&std::fs::read_to_string(dir.path().join("aiden.json")).unwrap()).unwrap();
    assert_eq!(raw.get("scheduledTasksEnabled").and_then(Value::as_bool), Some(false));

    std::fs::write(dir.path().join("aiden.json"), "{not json").unwrap();
    assert!(read_aiden_settings(dir.path()).is_err());
}
