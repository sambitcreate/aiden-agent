//! What a chat's own approval settings let the tools that work this app do, whatever the
//! workspace's older `permission` field still says.

use aiden_desktop::app::App;
use aiden_e2e::AppHarness;
use aiden_json::{Object, Value, json};

use super::{ask, call, launch, session_id, shop, terminal};
use crate::terminal::hosting::shells;

/// Changes the saved record of the workspace called `name`.
pub(super) fn edit_workspace(app: &mut AppHarness, name: &'static str, edit: impl Fn(&mut Object) + Send + 'static) {
    app.with_app(move |s: &mut App| {
        s.services
            .stores
            .local
            .mutate(|config| {
                let list = config
                    .as_object_mut()
                    .and_then(|config| config.get_mut("workspaces"))
                    .and_then(Value::as_array_mut)
                    .expect("workspaces");
                let named = |workspace: &&mut Value| workspace.get("name").and_then(Value::as_str) == Some(name);
                edit(list.iter_mut().find(named).and_then(Value::as_object_mut).expect("the workspace"));
                Ok(())
            })
            .expect("save the workspace");
        s.reload_workspaces();
        s.sync();
    });
    app.pump();
}

/// rust-only: main reads `legacyAccessOf(generationApprovalPolicy(…))` (llm-client.ts), so a
/// workspace set to Ask for approval asks before a chat types in a terminal although its older
/// `permission` is still "full"
#[test]
fn a_workspace_that_asks_has_its_chats_ask_before_they_work_the_app() {
    let _seams = aiden_e2e::hold_process_seams();
    let mut app = launch("full");
    edit_workspace(&mut app, "Website", |workspace| {
        workspace.insert("approvalMode", "ask".into());
    });
    let open = call("terminal_panel", json!({ "action": "open" }));
    let (answers, _) = ask(&mut app, "Terminal: open one.", vec![open]);
    let id = session_id(&answers[0]);
    app.wait_until("a running shell", |a| shells(a).len() == 1);
    let (answers, cards) =
        ask(&mut app, "Terminal: say something.", vec![terminal("send", &id, Some("printf 'agent-%s\\n' here\n"))]);
    assert!(answers[0].contains("\"sent\""), "{answers:?}");
    assert_eq!(cards.len(), 1, "typing is asked about: {cards:?}");
}

/// rust-only: a chat that asks is kept out of a workspace that never does, although that one's older
/// `permission` is still "ask" (main compares the stored field, see `.orch/ELECTRON-DEFECTS.md`)
#[test]
fn a_chat_that_asks_cannot_reach_a_workspace_that_never_does() {
    let mut app = launch("ask");
    edit_workspace(&mut app, "Shop", |workspace| {
        workspace.insert("permission", "ask".into());
    });
    let list = || call("aiden_manage_workspaces", json!({ "action": "list" }));
    let (answers, _) = ask(&mut app, "Workspaces: list them.", vec![list()]);
    assert!(answers[0].contains("Shop") && answers[0].contains("Website"), "{answers:?}");

    edit_workspace(&mut app, "Shop", |workspace| {
        workspace.insert("approvalMode", "never".into());
        workspace.insert("macGrants", json!({ "shell": true, "files": true }));
    });
    let shop = shop(&app);
    let switch = call("aiden_manage_workspaces", json!({ "action": "switch", "workspaceId": shop }));
    let (answers, _) = ask(&mut app, "Workspaces: list and switch.", vec![list(), switch]);
    assert!(!answers[0].contains("Shop") && answers[0].contains("Website"), "{answers:?}");
    assert!(answers[1].contains("has higher permissions than this chat"), "{answers:?}");
}

/// rust-only: main gives every chat its skills (llm-client.ts `getSkillTools`), a workspace without
/// a folder included, and the app's own guide to itself is always one of them
/// (`resources/aiden-app-skill`)
#[test]
fn a_chat_without_a_folder_can_read_the_guide_to_aiden() {
    let mut app = launch("ask");
    app.choose_folderless_workspace("Ideas");
    let (answers, _) =
        ask(&mut app, "Skills: read about yourself.", vec![call("skill", json!({ "name": "aiden-app" }))]);
    assert!(answers[0].contains("aiden_show_controls"), "{answers:?}");
}

/// The names the last chat request for `prompt` offers as skills.
fn listed_skills(app: &AppHarness, prompt: &str) -> Vec<String> {
    let requests = app.provider.requests();
    let bodies = requests.iter().filter(|one| one.body.get("tools").and_then(Value::as_array).is_some());
    let body = bodies.map(|one| aiden_json::to_string(&one.body)).rfind(|body| body.contains(prompt));
    let body = body.expect("the chat's request");
    let skills = ["aiden-app", "aiden-artifacts", "aiden-hooks", "aiden-design"];
    skills.iter().filter(|name| body.contains(&format!("<name>{name}</name>"))).map(|name| (*name).to_owned()).collect()
}

/// `skill-registry-main.ts` `listBuiltin` and `withoutSkills` (llm-client.ts): a chat lists and loads the skills of
/// the tools it has, and no others.
#[test]
fn a_chat_has_the_built_in_skills_of_its_tools() {
    let mut app = launch("ask");
    let load = |name: &str| call("skill", json!({ "name": name }));
    let prompt = "Skills: read the three.";
    let (answers, cards) =
        ask(&mut app, prompt, vec![load("aiden-artifacts"), load("aiden-hooks"), load("aiden-design")]);
    assert_eq!(cards, Vec::<String>::new(), "reading a skill asks nobody");
    assert_eq!(listed_skills(&app, prompt), ["aiden-app", "aiden-artifacts", "aiden-hooks", "aiden-design"]);
    assert!(answers[0].contains("Build and check, in this order:"), "{answers:?}");
    assert!(answers[1].contains("When a hook beats a reminder:"), "{answers:?}");
    assert!(answers[2].contains("Pages are routes:"), "{answers:?}");

    // There is no canvas without a folder, so its skill is neither listed nor loaded.
    app.click_button("New Agent");
    app.choose_folderless_workspace("Ideas");
    let prompt = "Skills: design without a folder.";
    let (answers, _) = ask(&mut app, prompt, vec![load("aiden-design")]);
    assert!(!listed_skills(&app, prompt).contains(&"aiden-design".to_owned()));
    assert!(!answers[0].contains("Pages are routes:"), "{answers:?}");
}

/// `designCanvasSkills({ designMode })`: `AIDEN_DESIGN_MODE=0` takes the design skill away.
#[test]
fn the_design_skill_goes_with_design_mode() {
    let mut app = super::launch_with(super::options("ask").with_env("AIDEN_DESIGN_MODE", "0"));
    ask(&mut app, "Skills: none to read.", Vec::new());
    assert_eq!(listed_skills(&app, "Skills: none to read."), ["aiden-app", "aiden-artifacts", "aiden-hooks"]);
}
