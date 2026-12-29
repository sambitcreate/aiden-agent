//! Rust-only: the background halves of `subagent-custom-agents.test.ts` #158-2, #158-3 and
//! #159-3 as full launches through the app: the parent
//! turn calls `subagent` against the loopback fake provider, the desktop background host launches
//! the approved project agent through the real Pi runtime path (its child asks the same fake
//! provider), and the durable V2 run store holds what the launch granted. The unit-level halves
//! (the supervisor's foreground ceiling, the foreground persistence, the missing-digest refusal and
//! the single live-workspace read) stay in
//! `crates/aiden-subagent-tools/tests/parity/subagent_custom_agents_runtime.rs`.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};
use aiden_subagents::run_store_v2::BackgroundSubagentRunV2;

fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

/// TS `validAgentMd({ name, baseRole, extraFrontmatter, body })`.
pub(crate) fn agent_md(name: &str, base_role: &str, extra_frontmatter: &str, body: &str) -> String {
    format!(
        "---\nname: {name}\ndescription: Audits authentication and trust boundaries.\nbaseRole: {base_role}\n{extra_frontmatter}---\n\n{body}\n"
    )
}

/// Writes `.aiden/agents/<file>` in the workspace and approves its exact digest, as the Settings
/// Agents page does (`service.approve({ source: "project", ... })`).
pub(crate) fn write_and_approve_agent(app: &AppHarness, file: &str, contents: &str) {
    use aiden_subagents::agent_discovery::{
        DiscoverWorkspace, SubagentAgentsService, approve_custom_subagent_on_disk, discover_subagent_agents,
    };
    use aiden_subagents::agent_trust_store::CustomAgentSource;
    let workspace_dir = app.workspace_dir().to_path_buf();
    let profile = app.paths().user_data.clone();
    let home = app.paths().home.clone();
    let path = workspace_dir.join(".aiden").join("agents").join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, contents).unwrap();
    let (p, h) = (profile.clone(), home.clone());
    let service = SubagentAgentsService::new(move || p.clone(), move || h.clone());
    service.load();
    let inventory = discover_subagent_agents(
        &home,
        &[DiscoverWorkspace { workspace_id: None, workspace_name: None, workspace_root: workspace_dir.clone() }],
        &service.trust_store,
    );
    let entry = inventory.project.iter().find(|e| e.relative_path.ends_with(file)).cloned().expect("agent listed");
    let digest = entry.definition.as_ref().expect("valid definition").digest.clone();
    approve_custom_subagent_on_disk(
        CustomAgentSource::Project,
        &home,
        Some(&workspace_dir),
        &entry.relative_path,
        &digest,
        &service.trust_store,
    )
    .expect("approve");
}

/// The tool names of the first model request whose conversation carries `marker`.
fn offered_tools(app: &AppHarness, marker: &str) -> Option<Vec<String>> {
    app.provider.requests().into_iter().find_map(|request| {
        let body = request.body.as_object()?;
        let messages = body.get("messages")?.as_array()?;
        let user_text = messages
            .iter()
            .filter(|m| m.as_object().and_then(|o| o.get("role")).and_then(Value::as_str) == Some("user"))
            .map(aiden_json::to_string)
            .collect::<String>();
        if !user_text.contains(marker) {
            return None;
        }
        let tools = body.get("tools").and_then(Value::as_array).cloned().unwrap_or_default();
        Some(
            tools
                .iter()
                .filter_map(|tool| {
                    let function = tool.as_object()?.get("function")?.as_object()?;
                    function.get("name")?.as_str().map(str::to_owned)
                })
                .collect(),
        )
    })
}

/// The durable background run labelled `label`, once it is terminal.
fn settled_run(app: &AppHarness, rt: &tokio::runtime::Runtime, label: &str) -> Option<BackgroundSubagentRunV2> {
    let store = app.state().services.subagent_tools.run_store_v2.clone()?;
    rt.block_on(store.background_list())
        .ok()?
        .into_iter()
        .find(|r| r.snapshot.label == label && r.snapshot.state.is_terminal())
}

/// Launches `task` with `agent` in the background from a parent turn, lets its child answer, and
/// returns the settled durable run with the tools the child model was offered.
fn launch_background_agent(
    app: &mut AppHarness,
    rt: &tokio::runtime::Runtime,
    prompt: &str,
    task: Value,
    label: &str,
    marker: &str,
) -> (BackgroundSubagentRunV2, Vec<String>) {
    let child = app.provider.enqueue_streamed_reply(marker).expect("enqueue child");
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({ "execution": "background", "tasks": [task] })),
            }],
            final_text: format!("Launched {label}."),
        })
        .expect("enqueue scenario");
    app.send_with_button(prompt);
    if !app.try_wait_until(20_000, &|a| offered_tools(a, marker).is_some()) {
        let results = scenario.state().results;
        panic!("child model request never sent; parent tool results: {results:?}");
    }
    let tools = offered_tools(app, marker).expect("child request");
    // Background writers default to `checked` acceptance (TS `resolveSubagentAcceptancePolicy`).
    child.push("Done.\nACCEPTANCE: passed");
    child.finish(false);
    app.wait_until("background run settles", |a| settled_run(a, rt, label).is_some());
    assert!(scenario.state().error.is_none(), "{:?}", scenario.state().error);
    (settled_run(app, rt, label).expect("settled"), tools)
}

/// Runs one parent turn whose only tool call is `subagent(arguments)` and returns the tool
/// result text.
fn manage(app: &mut AppHarness, prompt: &str, arguments: Value) -> String {
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: "subagent".to_owned(), arguments: object(arguments) }],
            final_text: format!("Handled: {prompt}"),
        })
        .expect("enqueue scenario");
    app.send_with_button(prompt);
    app.wait_until("management turn settles", |_| scenario.state().completed);
    let state = scenario.state();
    assert!(state.error.is_none(), "{:?}", state.error);
    state.results.first().map(|(_, content)| aiden_json::to_string(content)).unwrap_or_default()
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt")
}

/// #158-2 (background half): a task asking for 40 turns from an agent whose definition caps
/// `maxTurns: 24` launches with a 24-turn authority.
#[test]
fn background_custom_agent_launch_caps_task_max_turns_at_the_definition_ceiling_158_2() {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"));
    app.finish_lm_studio_onboarding();
    write_and_approve_agent(
        &app,
        "capped-24.md",
        &agent_md(
            "capped-24",
            "reviewer",
            "maxTurns: 24\n",
            "Focus strictly on authorization checks, input validation, and TOCTOU races.",
        ),
    );
    let rt = runtime();
    let marker = "E2E capped-24 background child";
    let (run, _) = launch_background_agent(
        &mut app,
        &rt,
        "Custom agent ceiling: ask capped-24 to inspect the code.",
        aiden_json::json!({ "role": "reviewer", "label": "Check", "task": marker, "maxTurns": 40, "agent": "capped-24" }),
        "Check",
        marker,
    );
    assert_eq!(run.manifest.authority.budgets.max_turns, 24, "{:?}", run.manifest.authority.budgets);
    assert_eq!(run.manifest.custom_agent_name.as_deref(), Some("capped-24"));
}

/// #158-3 (background half): with child shell turned off, an implementer custom agent still
/// launches with workspace writes and simply no shell (its child is never offered `run_command`).
#[test]
fn background_implementer_custom_agent_degrades_gracefully_without_shell_158_3() {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Aiden E2E workspace")
            .with_workspace_permission("full")
            .with_env("AIDEN_SUBAGENT_CHILD_SHELL_ENABLED", "0"),
    );
    app.finish_lm_studio_onboarding();
    write_and_approve_agent(
        &app,
        "clean-editor.md",
        &agent_md(
            "clean-editor",
            "implementer",
            "",
            "Focus strictly on authorization checks, input validation, and TOCTOU races.",
        ),
    );
    let rt = runtime();
    let marker = "E2E clean-editor background child";
    let (run, tools) = launch_background_agent(
        &mut app,
        &rt,
        "Custom agent without shell: ask clean-editor to update the README.",
        aiden_json::json!({ "role": "implementer", "label": "Edit code", "task": marker, "agent": "clean-editor" }),
        "Edit code",
        marker,
    );
    let capabilities = &run.manifest.authority.capabilities;
    assert!(capabilities.workspace_write, "{capabilities:?}");
    assert!(!capabilities.shell, "{capabilities:?}");
    assert!(tools.iter().any(|t| t == "write_file"), "write tools offered: {tools:?}");
    assert!(!tools.iter().any(|t| t == "run_command"), "no shell tool: {tools:?}");
    // (The run then settles through the background writer's independent reviewer, whose verdict
    // this case does not script; TS #158-3 asserts the granted capabilities only.)
}

/// #159-3 (background half): a settled custom-agent run retries against the approved definition;
/// once the agent file changes on disk (even re-approved under a new digest), retry and resume of
/// the old run both fail closed.
#[test]
fn background_custom_agent_retry_and_resume_fail_closed_after_the_definition_changes_on_disk_159_3() {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"));
    app.finish_lm_studio_onboarding();
    write_and_approve_agent(&app, "auditor.md", &agent_md("auditor", "reviewer", "", "Audit the auth routes."));
    let rt = runtime();
    let marker = "E2E auditor background child";
    let (prior, _) = launch_background_agent(
        &mut app,
        &rt,
        "Custom agent retry: ask the auditor to audit auth.",
        aiden_json::json!({ "role": "reviewer", "label": "Audit auth", "task": marker, "agent": "auditor" }),
        "Audit auth",
        marker,
    );
    let run_id = prior.snapshot.run_id.clone();
    assert_eq!(prior.manifest.custom_agent_name.as_deref(), Some("auditor"));
    assert!(prior.manifest.custom_agent_digest.is_some());

    // The unchanged, approved definition: retry relaunches the run (its child gets the fake
    // provider's default reply).
    let retried = manage(
        &mut app,
        "Custom agent retry: retry the audit.",
        aiden_json::json!({ "action": "retry", "runId": run_id }),
    );
    assert!(retried.contains("Retried helper"), "{retried}");

    // The file changes on disk and its new digest is approved: the OLD run stays pinned to the
    // digest it launched with.
    write_and_approve_agent(&app, "auditor.md", &agent_md("auditor", "reviewer", "", "Updated body v2."));
    let retry_error = manage(
        &mut app,
        "Custom agent retry: retry the audit after the edit.",
        aiden_json::json!({ "action": "retry", "runId": run_id }),
    );
    assert!(retry_error.to_lowercase().contains("changed on disk"), "{retry_error}");
    let resume_error = manage(
        &mut app,
        "Custom agent retry: resume the audit after the edit.",
        aiden_json::json!({ "action": "resume", "runId": run_id, "instruction": "continue" }),
    );
    assert!(resume_error.to_lowercase().contains("changed on disk"), "{resume_error}");
}
