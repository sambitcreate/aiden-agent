//! Rust-only: a random UUID reads as hidden text about once in 450 (its bytes decode to a path or a
//! key by chance), and every record of a helper under such an id is refused. The ids of chats, turns
//! and workspaces are drawn again until they are safe (`newChatUuid`,
//! renderer/shared/chat-identity.ts:18).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_core::IdSource;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::json;
use aiden_subagents::safe_text::is_safe_subagent_identifier;

use crate::helper_permissions::workflow_stages::run_stage;
use crate::helper_permissions::{Mode, call, launch_with, scenario};

/// Five ids that read as hidden text for each safe one.
#[derive(Default)]
struct MostlyUnsafe(AtomicU64);

impl IdSource for MostlyUnsafe {
    fn uuid(&self) -> String {
        let n = self.0.fetch_add(1, Ordering::SeqCst);
        let head = if n % 6 == 5 { "00000000-0000-4000" } else { "c5d02fbc-9895-4b00" };
        format!("{head}-8411-{n:012x}")
    }
}

#[test]
fn a_background_helper_runs_and_reports_whatever_ids_the_computer_draws() {
    assert!(!is_safe_subagent_identifier(&MostlyUnsafe::default().uuid()));
    let options = Options { ids: Some(|| Arc::new(MostlyUnsafe::default())), ..Options::default() };
    let mut app = AppHarness::launch(options.with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let prompt = "Safe id test: ask one scout.";
    let task = json!({ "role": "scout", "label": "Check the notes", "task": "Safe id child task" });
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: json!({ "execution": "background", "tasks": [task] }).as_object().unwrap().clone(),
            }],
            final_text: "The scout works in the background.".to_owned(),
        })
        .expect("enqueue scenario");
    app.send(prompt);
    app.wait_for_reply("The scout works in the background.");
    app.wait_until("the helper completes", |a| {
        a.state().open_chat_subagent_views().iter().any(|view| view.label == "Check the notes" && view.terminal)
    });
    let chat_id = app.state().open_chat_id().expect("open chat").to_owned();
    assert!(is_safe_subagent_identifier(&chat_id), "{chat_id}");
    assert!(!app.has_text_containing("Invalid private background lifecycle record."));
}

/// A stage of a workflow is refused before it begins when its run has such an id: its person sees no
/// card, and its work is not done. Main draws these ids again too (`allocateSafePrefixedId`,
/// subagent-supervisor-core.ts:1262).
#[test]
fn a_workflow_stage_asks_and_works_whatever_ids_the_computer_draws() {
    for kind in ["wf", "group", "tree", "run", "child"] {
        assert!(!is_safe_subagent_identifier(&format!("{kind}-{}", MostlyUnsafe::default().uuid())), "{kind}");
    }
    let options = Options { ids: Some(|| Arc::new(MostlyUnsafe::default())), ..Options::default() };
    let mut app = launch_with(Mode::Ask, options);
    let task = "Safe id stage task";
    let command = json!({ "command": "echo done > stage-ran.txt" });
    scenario(&app, task, vec![call("run_command", command)], "The stage is done.");
    let cards = run_stage(
        &mut app,
        json!({ "key": "run", "role": "implementer", "label": "Run it", "task": task, "acceptance": "none" }),
        json!({ "workspaceRead": true, "workspaceWrite": true, "shell": true }),
    );
    assert_eq!(cards.len(), 1, "the stage asks once: {cards:?}");
    assert!(app.workspace_dir().join("stage-ran.txt").exists(), "and then works: {cards:?}");
}

/// rust-only: a turn after a relaunch was refused ("Pi runtime operation identity was reused.") when the counted
/// ids of these tests started again at an id the profile already held
#[test]
fn an_app_opened_again_makes_new_ids() {
    let app = AppHarness::launch(Options::default());
    let ids = |app: &AppHarness| (0..500).map(|_| app.state().env.ids.uuid()).collect::<Vec<_>>();
    let first = ids(&app);
    let app = app.relaunch();
    let second = ids(&app);
    let app = app.relaunch_after_crash(|_| {});
    let third = ids(&app);
    assert!(second.iter().all(|id| !first.contains(id)));
    assert!(third.iter().all(|id| !first.contains(id) && !second.contains(id)));
}
