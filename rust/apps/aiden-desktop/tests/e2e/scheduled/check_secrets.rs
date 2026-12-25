//! rust-only: what a routine's failing check script prints is stored without the credentials in it.

use aiden_e2e::{AppHarness, Options, ToolScenario};
use aiden_json::json;

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

/// Files under `dir` that hold `needle`.
fn files_with(dir: &std::path::Path, needle: &str, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files_with(&path, needle, found);
        } else if std::fs::read(&path).is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(needle)) {
            found.push(path.display().to_string());
        }
    }
}

/// A check script that fails and prints an invented key.
#[test]
fn a_failing_check_script_keeps_its_key_out_of_the_profile() {
    const KEY: &str = "zq7Wm-invented-41xK";
    let mut app = launched();
    let scripts = app.workspace_dir().join(".aiden").join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    let script = scripts.join("check-fails.sh");
    let line = format!("+ curl -H 'Authorization: Bearer {KEY}' https://api.example.test");
    std::fs::write(&script, format!("#!/bin/sh\necho \"{line}\" >&2\nexit 1\n")).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let arguments = json!({
        "action": "create", "name": "Key watch", "prompt": "Tell me what the check saw.", "permission": "full", "post_in_chat": true,
        "trigger": { "kind": "watch", "source": { "type": "script", "script": "check-fails.sh" }, "everyMinutes": 5 }
    });
    let call = aiden_e2e::ScriptedCall {
        name: "schedule_task".to_owned(),
        arguments: arguments.as_object().cloned().expect("an object"),
    };
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Watch it for me.".to_owned(),
            calls: vec![call],
            final_text: "Watching.".to_owned(),
        })
        .expect("script the turn");
    app.send("Watch it for me.");
    app.wait_until("the watch's card", |a| a.button("Deny").is_some());
    app.click_button("Allow once");
    app.wait_for_reply("Watching.");
    let data = app.paths().user_data.clone();
    for _ in 0..5 {
        let seen = data.clone();
        app.try_wait_until(2_000, &move |_| {
            let mut paused = Vec::new();
            files_with(&seen, "Paused after 3 failed checks", &mut paused);
            !paused.is_empty()
        });
        app.clock.advance(6 * 60_000);
    }
    let mut paused = Vec::new();
    files_with(&data, "failed checks", &mut paused);
    let mut found = Vec::new();
    files_with(&data, KEY, &mut found);
    assert!(found.is_empty(), "the key is in {found:#?}; paused text in {paused:#?}");
}
