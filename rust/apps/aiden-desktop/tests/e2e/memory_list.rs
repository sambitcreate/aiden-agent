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

/// How many facts of the workspace the app shows, and whether `text` is one of them.
fn shown(app: &AppHarness, workspace_id: &str, text: &str) -> (usize, bool) {
    let facts = aiden_feature_settings::SettingsHost::memory_facts(app.state(), workspace_id).expect("memory facts");
    (facts.len(), facts.iter().any(|fact| fact.text == text))
}

/// A memory Electron 0.75 filled takes one more fact from a chat, and a chat can still recall the
/// one that made room for it.
#[test]
fn a_full_memory_saves_a_new_fact_and_recalls_the_one_it_archived() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Full memory"));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        s.services.settings.set(&json!({ "memoryEnabled": true })).expect("memory setting");
    });
    let workspace = app.state().workspaces.iter().find(|w| w.name == "Full memory").cloned().expect("workspace");
    let folder = workspace.folder_path.clone().expect("folder");
    let scope = aiden_memory::shared_workspace_scope_id(std::path::Path::new(&folder));
    let mut app = app.relaunch_with(|profile| {
        let memory = profile.paths.config_dir.join("memory");
        std::fs::create_dir_all(&memory).expect("the memory folder");
        let mut db =
            rusqlite::Connection::open(memory.join(aiden_memory::MEMORY_DATABASE_FILENAME)).expect("open the memory");
        db.execute_batch(include_str!("../../../../crates/aiden-memory/tests/electron-memory-schema.sql"))
            .expect("Electron's schema");
        let tx = db.transaction().expect("a transaction");
        for index in 1..=aiden_memory::MAX_SCOPE_FACTS as i64 {
            tx.execute(
                "INSERT INTO memory_facts (id, scope_kind, scope_id, normalized_text, provenance_kind, source_chat_id,
                   source_message_id, created_at, updated_at, confidence, review_state, state, always_on)
                 VALUES (?1, 'workspace', ?2, ?3, 'chat_message', 'electron', ?1, ?4, ?4, 1, 'approved', 'active', 0)",
                rusqlite::params![format!("fact-{index}"), scope, format!("Codename number{index} is taken."), index],
            )
            .expect("a fact");
        }
        tx.commit().expect("commit");
    });
    let (fact, oldest) = ("The release branch is called stable.", "Codename number1 is taken.");
    assert_eq!(shown(&app, &workspace.id, oldest), (2_000, true));

    let ask = |app: &mut AppHarness, prompt: &str, tool: &str, arguments: aiden_json::Value| {
        let scenario = app
            .provider
            .enqueue_tool_scenario(ToolScenario {
                prompt: prompt.to_owned(),
                calls: vec![ScriptedCall {
                    name: tool.to_owned(),
                    arguments: arguments.as_object().cloned().expect("object"),
                }],
                final_text: format!("{tool} is done."),
            })
            .expect("scenario");
        app.send(prompt);
        if tool == "remember_fact" {
            app.wait_until("the memory approval card", |a| a.button("Allow once").is_some());
            app.click_button("Allow once");
        }
        app.wait_until("the reply", |a| a.has_text_containing(&format!("{tool} is done.")));
        assert!(scenario.state().error.is_none());
        aiden_json::to_string(&scenario.state().results[0].1)
    };
    let saved = ask(&mut app, "Remember the release branch.", "remember_fact", json!({ "fact": fact }));
    assert!(saved.contains("Saved approved fact"), "{saved}");
    assert_eq!(shown(&app, &workspace.id, fact), (2_000, true));
    assert_eq!(shown(&app, &workspace.id, oldest), (2_000, false));

    let recalled = ask(&mut app, "Who has number1?", "recall_memory", json!({ "query": "number1" }));
    assert!(recalled.contains(oldest), "{recalled}");
    assert_eq!(shown(&app, &workspace.id, oldest), (2_000, true));
}
