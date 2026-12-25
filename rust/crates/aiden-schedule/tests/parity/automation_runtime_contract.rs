//! port-of: main/services/assistant/automation-runtime-contract.test.ts
//!
//! The scheduled-run half: what a task's run may be offered. The folder tools themselves are covered
//! in `aiden-tools`, the approval text in `aiden-approvals`, `chat:start` in
//! `aiden-chat-orchestration`, and an ordinary chat's declarations in the desktop e2e suite.

use std::cell::Cell;

use aiden_schedule::execution_policy::{ScheduledGenerationToolPolicy, scheduled_generation_tool_policy};
use aiden_schedule::types::{ScheduledMcpServerBinding, ScheduledTask, ScheduledTaskMode, ScheduledTaskPermission};
use aiden_schedule::{ProviderBindingInput, assert_scheduled_generation_provider, scheduled_provider_fingerprint};

/// The exact folder-scoped allowlist an approved project automation may use.
const PROJECT_AUTOMATION_TOOLS: [&str; 7] =
    ["edit_file", "glob", "grep", "list_dir", "read_file", "run_command", "write_file"];

/// What an ordinary workspace turn declares besides its folder's coding tools.
const AMBIENT_TOOLS: [&str; 20] = [
    "advisor",
    "ask_user_question",
    "background_job",
    "browser",
    "check_back",
    "child_chats",
    "computer_use",
    "form_fill",
    "list_mcp_servers",
    "list_projects",
    "propose_goal",
    "read_tool_output",
    "recall_memory",
    "remember",
    "schedule_task",
    "skill",
    "subagent",
    "todo",
    "web_fetch",
    "web_search",
];

fn task() -> ScheduledTask {
    ScheduledTask {
        id: "task-1".into(),
        name: "Nightly check".into(),
        mode: ScheduledTaskMode::Llm,
        cron: "0 9 * * *".into(),
        timezone: "UTC".into(),
        prompt: Some("Check the project.".into()),
        permission: ScheduledTaskPermission::Full,
        ..ScheduledTask::default()
    }
}

fn assistant() -> ScheduledTask {
    ScheduledTask { execution_profile: Some("assistant".into()), ..task() }
}

fn project_automation() -> ScheduledTask {
    ScheduledTask { workspace_id: Some("workspace-1".into()), ..assistant() }
}

fn policy(task: &ScheduledTask) -> ScheduledGenerationToolPolicy {
    scheduled_generation_tool_policy(task, || Ok(true))
}

/// The tools of a turn with `declared` that the run keeps, sorted.
fn offered<'a>(policy: &ScheduledGenerationToolPolicy, declared: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut names: Vec<&str> = declared.into_iter().filter(|name| policy.offers_tool(name)).collect();
    names.sort_unstable();
    names
}

fn workspace_turn() -> impl Iterator<Item = &'static str> {
    AMBIENT_TOOLS.into_iter().chain(PROJECT_AUTOMATION_TOOLS)
}

/// ts: a project automation is offered exactly the folder-scoped coding tools
#[test]
fn a_project_automation_is_offered_exactly_the_folder_scoped_coding_tools() {
    let policy = policy(&project_automation());
    assert_eq!(policy.mode, Some("assistant-automation"));
    assert_eq!(offered(&policy, workspace_turn()), PROJECT_AUTOMATION_TOOLS);
}

/// ts: a project automation without an accessible folder is offered no tools
#[test]
fn a_project_automation_without_an_accessible_folder_is_offered_no_tools() {
    // With no folder, or No Access, a turn declares no coding tool: what is left is all ambient.
    assert_eq!(offered(&policy(&project_automation()), AMBIENT_TOOLS), Vec::<&str>::new());
}

/// ts: a project automation rejects any MCP connector scope
#[test]
fn a_project_automation_rejects_any_mcp_connector_scope() {
    let approved = policy(&project_automation());
    assert_eq!(approved.assert_scopes(), Ok(()));
    for scoped in [
        ScheduledGenerationToolPolicy { allow_mcp_tools: true, ..approved.clone() },
        ScheduledGenerationToolPolicy { mcp_server_ids: Some(vec!["gmail".into()]), ..approved.clone() },
        policy(&ScheduledTask { mcp_server_ids: Some(vec!["gmail".into()]), ..project_automation() }),
    ] {
        let error = scoped.assert_scopes().unwrap_err();
        assert!(error.contains("cannot use MCP connectors"), "{error}");
    }
}

/// ts: a read-only scheduled project automation is left with only non-mutating tools
#[test]
fn a_read_only_scheduled_project_automation_is_left_with_only_non_mutating_tools() {
    let policy = policy(&ScheduledTask {
        permission: ScheduledTaskPermission::ReadOnly,
        mcp_server_ids: Some(Vec::new()),
        ..project_automation()
    });
    assert_eq!(policy.assert_scopes(), Ok(()));
    assert_eq!(offered(&policy, workspace_turn()), ["glob", "grep", "list_dir", "read_file"]);
}

/// ts: scheduled runs never re-offer scheduling and fail closed on web search
#[test]
fn scheduled_runs_never_re_offer_scheduling_and_fail_closed_on_web_search() {
    let granted = ScheduledTask { web_search_enabled: true, mcp_server_ids: Some(Vec::new()), ..task() };
    let ready = scheduled_generation_tool_policy(&granted, || Ok(true));
    assert!(!ready.offers_tool("schedule_task"));
    assert!(ready.offers_tool("web_search"));

    let not_ready = scheduled_generation_tool_policy(&granted, || Ok(false));
    assert!(!not_ready.offers_tool("web_search"));
    let failing = scheduled_generation_tool_policy(&granted, || Err("settings unreadable".into()));
    assert!(!failing.offers_tool("web_search"));

    let reads = Cell::new(0);
    for denied in [
        ScheduledTask { web_search_enabled: false, ..task() },
        // Assistant-approved automations never carry a web search grant.
        ScheduledTask { web_search_enabled: true, mcp_server_ids: Some(Vec::new()), ..assistant() },
    ] {
        let policy = scheduled_generation_tool_policy(&denied, || {
            reads.set(reads.get() + 1);
            Ok(true)
        });
        assert!(!policy.offers_tool("web_search"));
        assert!(!policy.offers_tool("schedule_task"));
    }
    assert_eq!(reads.get(), 0);
}

/// ts: scheduled MCP scope is exactly the approved servers and requires Full permission
#[test]
fn scheduled_mcp_scope_is_exactly_the_approved_servers_and_requires_full_permission() {
    let bindings = vec![ScheduledMcpServerBinding { id: "gmail".into(), fingerprint: "b".repeat(64) }];
    let fingerprint = "a".repeat(64);
    let approved = policy(&ScheduledTask {
        mcp_server_ids: Some(vec!["gmail".into()]),
        mcp_server_bindings: Some(bindings.clone()),
        provider_fingerprint: Some(fingerprint.clone()),
        ..assistant()
    });
    assert!(approved.allow_mcp_tools);
    assert_eq!(approved.mcp_server_ids, Some(vec!["gmail".to_owned()]));
    assert_eq!(approved.mcp_server_bindings, Some(bindings));
    assert_eq!(approved.provider_fingerprint, Some(fingerprint));

    let read_only = policy(&ScheduledTask {
        permission: ScheduledTaskPermission::ReadOnly,
        mcp_server_ids: Some(vec!["gmail".into()]),
        ..task()
    });
    assert!(!read_only.allow_mcp_tools);

    // An Assistant automation with no approved server reaches none, even at Full.
    let none = policy(&assistant());
    assert!(!none.allow_mcp_tools);
    assert_eq!(none.mcp_server_ids, Some(Vec::new()));

    // Only ordinary Full tasks from before per-task server lists keep the all-servers scope.
    let legacy = policy(&task());
    assert!(legacy.allow_mcp_tools);
    assert_eq!(legacy.mcp_server_ids, None);
}

/// ts: the scheduled generation surface disables Computer Use and subagents and carries the approval
#[test]
fn the_scheduled_generation_surface_disables_computer_use_and_subagents_and_carries_the_approval() {
    let fingerprint = "a".repeat(64);
    let approved = ScheduledTask {
        mcp_server_ids: Some(vec!["gmail".into()]),
        provider_fingerprint: Some(fingerprint.clone()),
        ..assistant()
    };
    for task in [approved.clone(), task()] {
        let policy = policy(&task);
        for withheld in ["computer_use", "form_fill", "subagent", "schedule_task"] {
            assert!(!policy.offers_tool(withheld), "{withheld}");
        }
    }
    let carried = policy(&approved);
    assert!(carried.allow_mcp_tools);
    assert_eq!(carried.mcp_server_ids, Some(vec!["gmail".to_owned()]));
    assert_eq!(carried.provider_fingerprint, Some(fingerprint));
}

/// ts: unattended Assistant generations run only on the approved provider connection
#[test]
fn unattended_assistant_generations_run_only_on_the_approved_provider_connection() {
    let provider = ProviderBindingInput {
        id: "custom:provider",
        kind: "openai",
        label: "Local",
        base_url: "http://127.0.0.1:1234/v1",
        needs_key: false,
        deployment: Some("local"),
        is_builtin: false,
    };
    let approved = scheduled_provider_fingerprint(&provider);
    let replaced = ProviderBindingInput { base_url: "https://hosted.example/v1", ..provider.clone() };
    for mode in ["assistant-automation", "assistant-unattended"] {
        assert_eq!(assert_scheduled_generation_provider(Some(mode), &provider, Some(&approved)), Ok(()));
        for (provider, expected) in [(&replaced, Some(approved.as_str())), (&provider, None)] {
            let error = assert_scheduled_generation_provider(Some(mode), provider, expected).unwrap_err();
            assert!(error.contains("approved provider connection changed"), "{error}");
        }
    }
    // Attended and ordinary chats are not bound to an approval fingerprint.
    for mode in [Some("assistant"), None] {
        assert_eq!(assert_scheduled_generation_provider(mode, &replaced, None), Ok(()));
    }
}

/// ts: Assistant reaches connector tools only for an explicit, exact MCP grant
#[test]
fn assistant_reaches_connector_tools_only_for_an_explicit_exact_mcp_grant() {
    // A global unattended run: no scheduling and no built-in tool, only the approved server.
    let granted = policy(&ScheduledTask { mcp_server_ids: Some(vec!["gmail".into()]), ..assistant() });
    assert_eq!(granted.mode, Some("assistant-unattended"));
    assert_eq!(granted.assert_scopes(), Ok(()));
    assert_eq!(offered(&granted, workspace_turn()), Vec::<&str>::new());
    assert!(granted.allow_mcp_tools);
    assert_eq!(granted.mcp_server_ids, Some(vec!["gmail".to_owned()]));

    let ungranted = policy(&assistant());
    assert_eq!(offered(&ungranted, workspace_turn()), Vec::<&str>::new());
    assert!(!ungranted.allow_mcp_tools);
}

/// rust-only (`declaresAppTools` and the `usageSource === "chat"` gates in `llm-client.ts`): no
/// scheduled run operates Aiden, its git or its pull requests, nor gets the tools of an ordinary
/// chat. A read-only task would otherwise get the changes its workspace allows a chat.
#[test]
fn no_scheduled_run_is_offered_the_tools_that_operate_aiden_or_belong_to_a_chat() {
    let read_only = ScheduledTask {
        permission: ScheduledTaskPermission::ReadOnly,
        workspace_id: Some("workspace-1".into()),
        mcp_server_ids: Some(Vec::new()),
        ..task()
    };
    for task in [read_only, task(), project_automation(), assistant()] {
        let policy = policy(&task);
        for withheld in [
            "aiden_git",
            "pull_request",
            "aiden_help",
            "aiden_get_state",
            "aiden_show_controls",
            "aiden_open",
            "aiden_set_preference",
            "aiden_manage_mcp",
            "aiden_manage_providers",
            "aiden_manage_chats",
            "aiden_manage_workspaces",
            "aiden_bots",
            "aiden_propose_skill",
            "aiden_propose_automation",
            "aiden_system_proposals",
            "aiden_usage",
            "aiden_window",
            "aiden_voice",
            "terminal_panel",
            "create_images_studio",
            "background_job",
            "follow_pull_request",
            "check_back",
            "child_chats",
            "propose_goal",
            "web_fetch",
            "workspace_artifact",
        ] {
            assert!(!policy.offers_tool(withheld), "{withheld}: {:?}", task.permission);
        }
    }
}
