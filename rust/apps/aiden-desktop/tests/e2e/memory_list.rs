//! port-of: tests/e2e/memory-list.spec.ts

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::json;

fn open_memory(app: &mut AppHarness) {
    app.click_button("Settings");
    app.click_button("Memory");
}

/// ts: a fact Aiden saves in chat shows in Settings → Memory and can be deleted for good
#[test]
fn a_fact_aiden_saves_in_chat_shows_in_settings_memory_and_can_be_deleted_for_good() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _tx| {
        s.services.settings.set(&json!({ "memoryEnabled": true })).expect("memory setting");
        s.reload_settings();
    });
    app.pump();

    // Read the list once before the fact exists, so the return visit has to read it again.
    open_memory(&mut app);
    app.wait_until("the empty memory list", |a| a.has_text("Aiden hasn't saved anything in this workspace yet."));
    app.click_button("Back to app");
    app.click_button("New Agent");

    let fact = "The release branch in this project is called stable.";
    let prompt = "Memory list test: remember that our release branch is called stable.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "remember_fact".to_owned(),
                arguments: json!({ "fact": fact }).as_object().cloned().expect("object"),
            }],
            final_text: "Saved. I'll remember the release branch is called stable.".to_owned(),
        })
        .expect("scenario");
    app.send(prompt);
    app.wait_until("the memory approval card", |a| a.button("Allow once").is_some());
    app.click_button("Allow once");
    app.wait_until("the saved reply", |a| a.has_text_containing("remember the release branch is called stable."));
    app.wait_until("the tool scenario to finish", |_a| scenario.state().completed);
    assert!(scenario.state().error.is_none());
    let results: Vec<String> = scenario.state().results.iter().map(|(_, value)| aiden_json::to_string(value)).collect();
    assert!(results.iter().any(|result| result.contains("Saved approved fact")), "{results:?}");

    open_memory(&mut app);
    app.wait_until("the saved fact", |a| a.has_text(fact));
    assert!(app.has_text_containing("Saved by Aiden"));

    let delete = format!("Delete memory: {fact}");
    app.click_role("button", &delete);
    app.wait_until("the delete confirmation", |a| a.role("alertdialog", "Delete this memory?").is_some());
    app.click_role("button", "Delete");
    app.wait_until("the empty memory list again", |a| a.has_text("Aiden hasn't saved anything in this workspace yet."));
    assert!(!app.has_text(fact));

    let app = app.relaunch();
    let workspace_ids: Vec<String> = app.state().workspaces.iter().map(|workspace| workspace.id.clone()).collect();
    let mut texts: Vec<String> = Vec::new();
    for workspace_id in &workspace_ids {
        let facts =
            aiden_feature_settings::SettingsHost::memory_facts(app.state(), workspace_id).expect("memory facts");
        texts.extend(facts.into_iter().map(|fact| fact.text));
    }
    assert!(!texts.iter().any(|text| text == fact), "{texts:?}");
}
