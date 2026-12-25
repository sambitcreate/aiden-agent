//! What a turn left behind, opened from its card (`renderer/components/outcome-shelf.tsx`).

use aiden_desktop::environment_ui::EnvironmentTab;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_settings::SettingsHost;
use aiden_json::json;

use super::{diff_text, git, listed_files};

const PROMPT: &str = "Write the release notes and keep a page for them.";
const REPLY: &str = "Both are there.";

fn call(name: &str, arguments: &aiden_json::Value) -> ScriptedCall {
    ScriptedCall { name: name.to_owned(), arguments: arguments.as_object().cloned().expect("an object") }
}

/// In Cards view a reply's file and page open from the strip under it: the file in Review, on
/// that reply's changes only, and the page in Artifacts.
#[test]
fn a_cards_outcomes_open_review_and_artifacts() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Project").with_workspace_permission("full"));
    git(app.workspace_dir(), &["init", "-q", "-b", "main"]);
    std::fs::write(app.workspace_dir().join("other.txt"), "mine\n").expect("a change of the person's own");
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        let mut config = s.appearance.clone();
        config.chat_view_style = aiden_theme::ChatViewStyle::Cards;
        s.save_appearance(&config).expect("Cards view");
    });
    let page = json!({ "operation": "create", "title": "Release page", "markup": "<Text>Ready.</Text>" });
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: PROMPT.to_owned(),
            calls: vec![
                call("write_file", &json!({ "path": "docs/notes.md", "content": "Release notes\n" })),
                call("workspace_artifact", &page),
            ],
            final_text: REPLY.to_owned(),
        })
        .expect("a scripted turn");
    app.send(PROMPT);
    app.wait_for_reply(REPLY);
    assert_eq!(scenario.state().error, None);
    app.wait_until("the turn to end", |a| !a.state().composer_snap.is_generating);

    app.click_button("notes.md");
    app.wait_until("the reply's change in Review", |a| a.has_text("From this reply (1)"));
    assert_eq!(listed_files(&app), ["docs/notes.md"]);
    app.wait_until("its diff", |a| diff_text(a).contains("+Release notes"));

    let pill = app
        .h
        .all_by_role("button")
        .into_iter()
        .find(|node| node.info.path.contains("outcome-artifact-"))
        .expect("the page's pill");
    app.h.click_node(&pill);
    app.wait_until("Artifacts", |a| {
        a.state().environment_ui.active_tab == EnvironmentTab::Artifacts && a.role("tabpanel", "Artifacts").is_some()
    });
}
