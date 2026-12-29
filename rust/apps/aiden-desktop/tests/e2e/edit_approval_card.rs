//! rust-only: the approval card shows what a call will really do. Main's card shows nothing for a
//! list of edits (tool-approval-preview.ts:112-120) and drops a hook's reason once it has a preview.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Value, json};

/// A chat in a workspace that asks before changes.
fn asking() -> AppHarness {
    let options = Options::default().with_workspace("Approval workspace").with_workspace_permission("ask");
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        // Onboarding gave this workspace its own mode; it follows the Ask mode below again.
        let own = aiden_feature_composer::ComposerApprovalsPatch { approval_mode: Some(None), permission: None };
        aiden_feature_composer::ComposerHost::change_workspace_approvals(s, own).expect("no mode of its own");
        s.services.settings.set(&json!({ "approvalMode": "ask" })).expect("Ask mode saved");
    });
    app.pump();
    app
}

/// Sends a message the model answers with one call, and waits for its card.
fn ask(app: &mut AppHarness, prompt: &str, name: &str, arguments: Value, final_text: &str) {
    let arguments = arguments.as_object().expect("arguments").clone();
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: name.to_owned(), arguments }],
            final_text: final_text.to_owned(),
        })
        .expect("enqueue the scenario");
    app.send(prompt);
    app.wait_until("the approval card", |a| a.button("Allow once").is_some());
}

/// The card's change, one string per line: its own words, or `Removed: ` and `Added: ` with the text.
fn change_lines(app: &AppHarness) -> Vec<String> {
    let all = app.h.elements();
    let lines = all.iter().filter(|e| e.path.rsplit('/').next().is_some_and(|key| key.contains("approval-line-")));
    lines
        .map(|line| {
            let prefix = format!("{}/", line.path);
            let within = all.iter().filter(|e| e.path == line.path || e.path.starts_with(&prefix));
            within.filter_map(|e| e.text.clone()).collect::<String>()
        })
        .collect()
}

#[test]
fn the_card_shows_both_edits_of_a_list_before_the_file_changes() {
    let mut app = asking();
    let file = app.workspace_dir().join("settings.toml");
    let before = "port = 3000\n\nname = \"old\"\nkeep = true\n";
    std::fs::write(&file, before).expect("write the file");
    let first = json!({"old_string": "port = 3000", "new_string": "port = 4000"});
    let second = json!({"old_string": "name = \"old\"\nkeep = true", "new_string": "name = \"new\"\nkeep = true"});
    let edits = json!([first, second]);
    // The model may send the list as JSON text, or under pi's names.
    let as_text = Value::from(aiden_json::to_string(&edits).as_str());
    let renamed = json!([
        {"oldText": "port = 3000", "newText": "port = 4000"},
        {"oldText": "name = \"old\"", "newText": "name = \"new\""},
    ]);
    for (index, edits) in [edits, as_text, renamed].into_iter().enumerate() {
        let (prompt, reply) = (format!("Change the settings, take {index}."), format!("Handled take {index}."));
        ask(&mut app, &prompt, "edit_file", json!({"path": "settings.toml", "edits": edits}), &reply);
        assert!(app.has_text_containing("settings.toml · 2 added, 2 removed"));
        let lines = change_lines(&app);
        let changes: Vec<&str> = lines.iter().map(String::as_str).filter(|line| !line.contains("keep")).collect();
        assert_eq!(
            changes,
            [
                "Edit 1 of 2",
                "Removed: - port = 3000",
                "Added: + port = 4000",
                "Edit 2 of 2",
                "Removed: - name = \"old\"",
                "Added: + name = \"new\"",
            ]
        );
        assert_eq!(std::fs::read_to_string(&file).expect("read"), before, "nothing changes before the answer");
        app.click_button(if index == 0 { "Deny" } else { "Allow once" });
        app.wait_for_reply(&reply);
        let after = std::fs::read_to_string(&file).expect("read");
        if index == 0 {
            assert_eq!(after, before);
        } else {
            assert_eq!(after, "port = 4000\n\nname = \"new\"\nkeep = true\n");
            std::fs::write(&file, before).expect("put the file back");
        }
    }
}

#[test]
fn a_hook_s_reason_stays_on_a_card_that_shows_the_command() {
    let mut app = asking();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    let answer = r#"echo '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"ask","permissionDecisionReason":"This folder is shared."}}'"#;
    let saved = rt.block_on(app.state().hooks.save_hook(aiden_hooks::HookProposalInput {
        scope: aiden_hooks::HookScope::Global,
        event: "PreToolUse".to_owned(),
        matcher: Some("Bash".to_owned()),
        handler: Some(serde_json::json!({ "type": "command", "command": answer })),
        name: Some("Shared folder".to_owned()),
        existing_id: None,
        delete: false,
        origin: aiden_hooks::HookOrigin::Owner,
    }));
    assert!(matches!(saved, aiden_hooks::HookResult::Ok(_)), "the owner's hook saves");
    let command = json!({"command": "touch made", "description": "Makes a file"});
    ask(&mut app, "Make the file.", "run_command", command, "Left it.");
    assert!(app.has_text_containing("touch made"));
    assert!(app.has_text_containing("This folder is shared."));
    app.click_button("Deny");
    app.wait_for_reply("Left it.");
    assert!(!app.workspace_dir().join("made").exists());
}
