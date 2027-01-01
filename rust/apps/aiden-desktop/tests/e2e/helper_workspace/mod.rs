//! rust-only: what a helper's workspace gives and refuses it, through the real `subagent` tool against
//! the loopback fake provider: the code check after its edits, the second model's review, the
//! contract a Retry keeps, the worktree it works in, and the ids its records carry.

mod code_check;
mod rerun;
mod review_spending;
mod safe_ids;
pub(crate) mod second_model;
mod settings;
mod stop_hooks;
mod worktree;

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario, ToolScenarioHandle};
use aiden_json::{Object, Value};
use aiden_subagents::run_store_v2::BackgroundSubagentRunV2;

fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

fn call(name: &str, arguments: Value) -> ScriptedCall {
    ScriptedCall { name: name.to_owned(), arguments: object(arguments) }
}

fn write_file(path: &str, content: &str) -> ScriptedCall {
    call("write_file", aiden_json::json!({ "path": path, "content": content }))
}

fn script(app: &AppHarness, prompt: &str, calls: Vec<ScriptedCall>, final_text: &str) -> ToolScenarioHandle {
    let scenario = ToolScenario { prompt: prompt.to_owned(), calls, final_text: final_text.to_owned() };
    app.provider.enqueue_tool_scenario(scenario).expect("enqueue scenario")
}

fn launch(permission: &str, env: &[(&str, &str)]) -> AppHarness {
    let mut options = Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission(permission);
    for (key, value) in env {
        options = options.with_env(key, value);
    }
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    app
}

fn allow_button(app: &AppHarness) -> Option<&'static str> {
    ["Allow once", "Allow for run"].into_iter().find(|name| app.button(name).is_some())
}

/// Runs one turn whose only tool call is `subagent(arguments)`, allows its cards and returns what the
/// lead was told.
fn lead_turn(app: &mut AppHarness, prompt: &str, arguments: Value) -> String {
    let done = format!("Handled: {prompt}");
    let lead = script(app, prompt, vec![call("subagent", arguments)], &done);
    app.send_with_button(prompt);
    loop {
        app.wait_until("a card or the end of the turn", |a| {
            allow_button(a).is_some() || (lead.state().completed && a.button("Stop generating").is_none())
        });
        let Some(label) = allow_button(app) else { break };
        app.click_button(label);
        app.pump();
    }
    let state = lead.state();
    assert!(state.error.is_none(), "{:?}", state.error);
    state.results.first().map(|(_, content)| aiden_json::to_string(content)).unwrap_or_default()
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt")
}

/// Every background run of the profile.
fn background_runs(app: &AppHarness) -> Vec<BackgroundSubagentRunV2> {
    let store = app.state().services.subagent_tools.run_store_v2.clone().expect("run store");
    runtime().block_on(store.background_list()).expect("background runs")
}

/// The run labelled `label` that is not one of `known`, once it has ended.
fn ended_run(app: &mut AppHarness, label: &str, known: &[String]) -> BackgroundSubagentRunV2 {
    let find = |a: &AppHarness| {
        background_runs(a).into_iter().find(|run| {
            run.snapshot.label == label && run.snapshot.state.is_terminal() && !known.contains(&run.snapshot.run_id)
        })
    };
    app.wait_until("the background helper ends", |a| find(a).is_some());
    find(app).expect("the run")
}
