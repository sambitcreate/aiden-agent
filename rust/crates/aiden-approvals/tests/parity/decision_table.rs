//! port-of: main/services/approval-gate/decision-table.test.ts
//!
//! The approval decision table's workspace rows: what asks, what runs and
//! what is refused, from the real workspace entry point. Every expected value
//! is the TS suite's literal `EXPECTED.workspace` row. The ACP, Bot, Computer
//! Use access and subagent tables are later milestones (see the shard entry).

use std::collections::BTreeSet;

use aiden_approvals::gate::{GateAccess, Remembered};
use aiden_approvals::rules::WorkspaceApprovalIdentity;
use aiden_approvals::workspace_tool_approval::{
    WorkspaceAllowVia, WorkspaceBlockReason, WorkspaceHook, WorkspaceToolApproval, WorkspaceToolApprovalInput,
    workspace_tool_approval,
};
use aiden_json::{Value, json};

const EXPECTED_WORKSPACE: [(&str, &str); 176] = [
    ("full | run_command", "allow"),
    ("full | edit_file", "allow"),
    ("full | write_file", "allow"),
    ("full | read_file", "allow"),
    ("full | list_files", "allow"),
    ("full | web_search", "allow"),
    ("full | browser_open", "allow"),
    ("full | browser_open local file", "ask:once"),
    ("full | browser_click", "allow"),
    ("full | browser_type", "allow"),
    ("full | device_open", "allow"),
    ("full | device_screenshot", "allow"),
    ("full | device_screenshot saveTo", "allow"),
    ("full | background_job start", "allow"),
    ("full | background_job read", "allow"),
    ("full | share_image", "ask:once"),
    ("full | generate_image", "ask:once"),
    ("full | classify", "ask:once"),
    ("full | schedule create", "ask:once"),
    ("full | schedule list", "allow"),
    ("full | edit_automation", "ask:once"),
    ("full | remember_fact", "memory"),
    ("full | forget_fact", "memory"),
    ("full | workspace_artifact needing review", "ask:once"),
    ("full | workspace_artifact read", "allow"),
    ("full | ask_user_question", "allow"),
    ("full | computer_use", "allow"),
    ("full | form_fill", "ask:once"),
    ("ask | run_command", "ask:scopes"),
    ("ask | edit_file", "ask:scopes"),
    ("ask | write_file", "ask:scopes"),
    ("ask | read_file", "allow"),
    ("ask | list_files", "allow"),
    ("ask | web_search", "allow"),
    ("ask | browser_open", "allow"),
    ("ask | browser_open local file", "ask:once"),
    ("ask | browser_click", "ask:once"),
    ("ask | browser_type", "ask:once"),
    ("ask | device_open", "ask:once"),
    ("ask | device_screenshot", "allow"),
    ("ask | device_screenshot saveTo", "ask:once"),
    ("ask | background_job start", "ask:once"),
    ("ask | background_job read", "allow"),
    ("ask | share_image", "ask:once"),
    ("ask | generate_image", "ask:once"),
    ("ask | classify", "ask:once"),
    ("ask | schedule create", "ask:once"),
    ("ask | schedule list", "allow"),
    ("ask | edit_automation", "ask:once"),
    ("ask | remember_fact", "memory"),
    ("ask | forget_fact", "memory"),
    ("ask | workspace_artifact needing review", "ask:once"),
    ("ask | workspace_artifact read", "allow"),
    ("ask | ask_user_question", "allow"),
    ("ask | computer_use", "allow"),
    ("ask | form_fill", "ask:once"),
    ("read-only | run_command", "allow"),
    ("read-only | edit_file", "allow"),
    ("read-only | write_file", "allow"),
    ("read-only | read_file", "allow"),
    ("read-only | list_files", "allow"),
    ("read-only | web_search", "allow"),
    ("read-only | browser_open", "allow"),
    ("read-only | browser_open local file", "ask:once"),
    ("read-only | browser_click", "allow"),
    ("read-only | browser_type", "allow"),
    ("read-only | device_open", "allow"),
    ("read-only | device_screenshot", "allow"),
    ("read-only | device_screenshot saveTo", "allow"),
    ("read-only | background_job start", "allow"),
    ("read-only | background_job read", "allow"),
    ("read-only | share_image", "ask:once"),
    ("read-only | generate_image", "ask:once"),
    ("read-only | classify", "ask:once"),
    ("read-only | schedule create", "ask:once"),
    ("read-only | schedule list", "allow"),
    ("read-only | edit_automation", "ask:once"),
    ("read-only | remember_fact", "memory"),
    ("read-only | forget_fact", "memory"),
    ("read-only | workspace_artifact needing review", "ask:once"),
    ("read-only | workspace_artifact read", "allow"),
    ("read-only | ask_user_question", "allow"),
    ("read-only | computer_use", "allow"),
    ("read-only | form_fill", "ask:once"),
    ("none | run_command", "allow"),
    ("none | edit_file", "allow"),
    ("none | write_file", "allow"),
    ("none | read_file", "allow"),
    ("none | list_files", "allow"),
    ("none | web_search", "allow"),
    ("none | browser_open", "allow"),
    ("none | browser_open local file", "ask:once"),
    ("none | browser_click", "allow"),
    ("none | browser_type", "allow"),
    ("none | device_open", "allow"),
    ("none | device_screenshot", "allow"),
    ("none | device_screenshot saveTo", "allow"),
    ("none | background_job start", "allow"),
    ("none | background_job read", "allow"),
    ("none | share_image", "ask:once"),
    ("none | generate_image", "ask:once"),
    ("none | classify", "ask:once"),
    ("none | schedule create", "ask:once"),
    ("none | schedule list", "allow"),
    ("none | edit_automation", "ask:once"),
    ("none | remember_fact", "memory"),
    ("none | forget_fact", "memory"),
    ("none | workspace_artifact needing review", "ask:once"),
    ("none | workspace_artifact read", "allow"),
    ("none | ask_user_question", "allow"),
    ("none | computer_use", "allow"),
    ("none | form_fill", "ask:once"),
    ("full | hook block | run_command", "block:hook"),
    ("full | hook block | edit_file", "block:hook"),
    ("full | hook block | read_file", "block:hook"),
    ("full | hook block | share_image", "block:hook"),
    ("full | hook block | schedule create", "block:hook"),
    ("full | hook block | remember_fact", "block:hook"),
    ("full | hook block | computer_use", "block:hook"),
    ("full | hook block | form_fill", "block:hook"),
    ("full | hook ask | run_command", "ask:once"),
    ("full | hook ask | edit_file", "ask:once"),
    ("full | hook ask | read_file", "ask:once"),
    ("full | hook ask | share_image", "ask:once"),
    ("full | hook ask | schedule create", "ask:once"),
    ("full | hook ask | remember_fact", "memory"),
    ("full | hook ask | computer_use", "ask:once"),
    ("full | hook ask | form_fill", "ask:once"),
    ("full | hook allow | run_command", "allow"),
    ("full | hook allow | edit_file", "allow"),
    ("full | hook allow | read_file", "allow"),
    ("full | hook allow | share_image", "ask:once"),
    ("full | hook allow | schedule create", "ask:once"),
    ("full | hook allow | remember_fact", "memory"),
    ("full | hook allow | computer_use", "allow"),
    ("full | hook allow | form_fill", "ask:once"),
    ("ask | hook block | run_command", "block:hook"),
    ("ask | hook block | edit_file", "block:hook"),
    ("ask | hook block | read_file", "block:hook"),
    ("ask | hook block | share_image", "block:hook"),
    ("ask | hook block | schedule create", "block:hook"),
    ("ask | hook block | remember_fact", "block:hook"),
    ("ask | hook block | computer_use", "block:hook"),
    ("ask | hook block | form_fill", "block:hook"),
    ("ask | hook ask | run_command", "ask:once"),
    ("ask | hook ask | edit_file", "ask:once"),
    ("ask | hook ask | read_file", "ask:once"),
    ("ask | hook ask | share_image", "ask:once"),
    ("ask | hook ask | schedule create", "ask:once"),
    ("ask | hook ask | remember_fact", "memory"),
    ("ask | hook ask | computer_use", "ask:once"),
    ("ask | hook ask | form_fill", "ask:once"),
    ("ask | hook allow | run_command", "allow:hook-allow"),
    ("ask | hook allow | edit_file", "allow:hook-allow"),
    ("ask | hook allow | read_file", "allow"),
    ("ask | hook allow | share_image", "ask:once"),
    ("ask | hook allow | schedule create", "ask:once"),
    ("ask | hook allow | remember_fact", "memory"),
    ("ask | hook allow | computer_use", "allow"),
    ("ask | hook allow | form_fill", "ask:once"),
    ("ask | run_command remembered for chat", "allow:remembered"),
    ("ask | run_command remembered always", "allow:remembered"),
    ("ask | edit_file remembered always", "allow:remembered"),
    ("ask | write_file remembered for chat", "allow:remembered"),
    ("ask | browser_click remembered (not rememberable)", "ask:once"),
    ("ask | background_job start remembered (not rememberable)", "ask:once"),
    ("ask | run_command without a workspace", "ask:once"),
    ("ask | run_command with no command", "ask:once"),
    ("ask | edit_file with a parent path", "ask:once"),
    ("ask | Bot-bound run_command remembered", "ask:once"),
    ("ask | Bot-bound run_command", "ask:once"),
    ("full | Bot-bound mutating connection tool", "ask:once"),
    ("ask | Bot-bound mutating connection tool", "ask:once"),
    ("ask | hook ask on remembered run_command", "ask:once"),
    ("ask | hook allow without a rememberable target", "ask:once"),
    ("ask | hook allow on browser_click", "ask:once"),
];

fn expected(key: &str) -> &'static str {
    EXPECTED_WORKSPACE
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| *v)
        .unwrap_or_else(|| panic!("no recorded outcome for workspace: {key}"))
}

thread_local! {
    /// The rows this thread has checked, so the coverage assertion sees what actually ran.
    static CHECKED: std::cell::RefCell<BTreeSet<String>> = const { std::cell::RefCell::new(BTreeSet::new()) };
}

fn check(key: &str, actual: &str) {
    assert_eq!(actual, expected(key), "workspace: {key}");
    CHECKED.with(|checked| checked.borrow_mut().insert(key.to_owned()));
}

fn identity() -> WorkspaceApprovalIdentity {
    WorkspaceApprovalIdentity {
        lexical: "/workspace".into(),
        canonical: "/workspace".into(),
        device: "1".into(),
        inode: "2".into(),
        birthtime: "3".into(),
    }
}

fn workspace_outcome(input: &WorkspaceToolApprovalInput, remembered: Option<Remembered>) -> String {
    let mut with_identity = input.clone();
    if with_identity.workspace_id.is_some() && with_identity.workspace_identity.is_none() {
        with_identity.workspace_identity = Some(identity());
    }
    let mut decided = workspace_tool_approval(&with_identity);
    if decided.reads_remembered.is_some() && remembered.is_some() {
        with_identity.remembered = remembered;
        decided = workspace_tool_approval(&with_identity);
    }
    match decided.decision {
        WorkspaceToolApproval::Allow { via: None } => "allow".to_owned(),
        WorkspaceToolApproval::Allow { via: Some(via) } => format!(
            "allow:{}",
            match via {
                WorkspaceAllowVia::Remembered => "remembered",
                WorkspaceAllowVia::HookAllow => "hook-allow",
                WorkspaceAllowVia::ReviewedException => "reviewed-exception",
            }
        ),
        WorkspaceToolApproval::Block { reason: WorkspaceBlockReason::Hook } => "block:hook".to_owned(),
        WorkspaceToolApproval::Block { reason: WorkspaceBlockReason::Rule } => "block:rule".to_owned(),
        WorkspaceToolApproval::Memory => "memory".to_owned(),
        WorkspaceToolApproval::Ask { rule_target: Some(_), .. } => "ask:scopes".to_owned(),
        WorkspaceToolApproval::Ask { rule_target: None, .. } => "ask:once".to_owned(),
    }
}

struct Call {
    tool: &'static str,
    args: Value,
    browser_file_required: bool,
    artifact_required: bool,
}

fn c(tool: &'static str, args: Value) -> Call {
    Call { tool, args, browser_file_required: false, artifact_required: false }
}

/// One tool call per kind of workspace tool, with the arguments that matter.
fn workspace_calls() -> Vec<(&'static str, Call)> {
    vec![
        ("run_command", c("run_command", json!({"command": "npm test"}))),
        ("edit_file", c("edit_file", json!({"path": "src/a.ts", "oldText": "a", "newText": "b"}))),
        ("write_file", c("write_file", json!({"path": "src/b.ts", "content": "x"}))),
        ("read_file", c("read_file", json!({"path": "src/a.ts"}))),
        ("list_files", c("list_files", json!({"path": "."}))),
        ("web_search", c("web_search", json!({"query": "weather"}))),
        ("browser_open", c("browser_open", json!({"url": "https://example.com"}))),
        (
            "browser_open local file",
            Call { browser_file_required: true, ..c("browser_open", json!({"url": "file:///w/index.html"})) },
        ),
        ("browser_click", c("browser_click", json!({"ref": "e1"}))),
        ("browser_type", c("browser_type", json!({"ref": "e1", "text": "hi"}))),
        ("device_open", c("device_open", json!({"id": "sim"}))),
        ("device_screenshot", c("device_screenshot", json!({}))),
        ("device_screenshot saveTo", c("device_screenshot", json!({"saveTo": "shot.png"}))),
        ("background_job start", c("background_job", json!({"action": "start", "command": "npm run dev"}))),
        ("background_job read", c("background_job", json!({"action": "read", "job_id": "job_1a2b3c4d"}))),
        ("share_image", c("share_image", json!({"path": "a.png"}))),
        ("generate_image", c("generate_image", json!({"prompt": "a cat"}))),
        ("classify", c("classify", json!({"provider": "p"}))),
        ("schedule create", c("schedule_task", json!({"action": "create", "title": "t"}))),
        ("schedule list", c("schedule_task", json!({"action": "list"}))),
        ("edit_automation", c("edit_automation", json!({"id": "a"}))),
        ("remember_fact", c("remember_fact", json!({"text": "likes tea"}))),
        ("forget_fact", c("forget_fact", json!({"id": "f1"}))),
        (
            "workspace_artifact needing review",
            Call { artifact_required: true, ..c("workspace_artifact", json!({"action": "save"})) },
        ),
        ("workspace_artifact read", c("workspace_artifact", json!({"action": "list"}))),
        ("ask_user_question", c("ask_user_question", json!({}))),
        ("computer_use", c("computer_use", json!({"action": "click"}))),
        ("form_fill", c("form_fill", json!({}))),
    ]
}

fn input_of(call: &Call, permission: GateAccess, hook: Option<WorkspaceHook>) -> WorkspaceToolApprovalInput {
    let mut input = WorkspaceToolApprovalInput::new(call.tool, call.args.clone(), permission);
    input.workspace_id = Some("ws-1".to_owned());
    input.hook = hook;
    input.browser_file_required = call.browser_file_required;
    input.artifact_required = call.artifact_required;
    input
}

const PERMISSIONS: [(GateAccess, &str); 4] = [
    (GateAccess::Full, "full"),
    (GateAccess::Ask, "ask"),
    (GateAccess::ReadOnly, "read-only"),
    (GateAccess::None, "none"),
];
const HOOK_CALLS: [&str; 8] = [
    "run_command",
    "edit_file",
    "read_file",
    "share_image",
    "schedule create",
    "remember_fact",
    "computer_use",
    "form_fill",
];
const HOOKS: [(WorkspaceHook, &str); 3] =
    [(WorkspaceHook::Block, "block"), (WorkspaceHook::Ask, "ask"), (WorkspaceHook::Allow, "allow")];

fn remembered_cases() -> Vec<(&'static str, WorkspaceToolApprovalInput, Option<Remembered>)> {
    let ask = |tool: &str, args: Value| {
        let mut input = WorkspaceToolApprovalInput::new(tool, args, GateAccess::Ask);
        input.workspace_id = Some("ws-1".to_owned());
        input
    };
    let with = |mut input: WorkspaceToolApprovalInput, edit: &dyn Fn(&mut WorkspaceToolApprovalInput)| {
        edit(&mut input);
        input
    };
    let always = Some(Remembered::Always);
    vec![
        (
            "ask | run_command remembered for chat",
            ask("run_command", json!({"command": "npm test"})),
            Some(Remembered::Chat),
        ),
        ("ask | run_command remembered always", ask("run_command", json!({"command": "npm test"})), always),
        ("ask | edit_file remembered always", ask("edit_file", json!({"path": "src/a.ts"})), always),
        (
            "ask | write_file remembered for chat",
            ask("write_file", json!({"path": "src/b.ts"})),
            Some(Remembered::Chat),
        ),
        ("ask | browser_click remembered (not rememberable)", ask("browser_click", json!({})), always),
        (
            "ask | background_job start remembered (not rememberable)",
            ask("background_job", json!({"action": "start"})),
            always,
        ),
        (
            "ask | run_command without a workspace",
            with(ask("run_command", json!({"command": "npm test"})), &|i| i.workspace_id = None),
            always,
        ),
        ("ask | run_command with no command", ask("run_command", json!({})), always),
        ("ask | edit_file with a parent path", ask("edit_file", json!({"path": "../x.ts"})), always),
        (
            "ask | Bot-bound run_command remembered",
            with(ask("run_command", json!({"command": "ls"})), &|i| i.bot_bound = true),
            always,
        ),
        (
            "ask | Bot-bound run_command",
            with(ask("run_command", json!({"command": "ls"})), &|i| i.bot_bound = true),
            None,
        ),
        (
            "full | Bot-bound mutating connection tool",
            with(ask("mail__send", json!({})), &|i| {
                i.permission = GateAccess::Full;
                i.bot_bound = true;
                i.bot_mutating = true;
            }),
            None,
        ),
        (
            "ask | Bot-bound mutating connection tool",
            with(ask("mail__send", json!({})), &|i| {
                i.bot_bound = true;
                i.bot_mutating = true;
            }),
            None,
        ),
        (
            "ask | hook ask on remembered run_command",
            with(ask("run_command", json!({"command": "npm test"})), &|i| i.hook = Some(WorkspaceHook::Ask)),
            always,
        ),
        (
            "ask | hook allow without a rememberable target",
            with(ask("run_command", json!({})), &|i| i.hook = Some(WorkspaceHook::Allow)),
            None,
        ),
        (
            "ask | hook allow on browser_click",
            with(ask("browser_click", json!({})), &|i| i.hook = Some(WorkspaceHook::Allow)),
            None,
        ),
    ]
}

fn run_no_hook() {
    for (access, permission) in PERMISSIONS {
        for (name, call) in workspace_calls() {
            check(&format!("{permission} | {name}"), &workspace_outcome(&input_of(&call, access, None), None));
        }
    }
}

fn run_hooks() {
    let calls = workspace_calls();
    for (access, permission) in &PERMISSIONS[..2] {
        for (hook, hook_name) in HOOKS {
            for name in HOOK_CALLS {
                let (_, call) = calls.iter().find(|(n, _)| *n == name).unwrap();
                check(
                    &format!("{permission} | hook {hook_name} | {name}"),
                    &workspace_outcome(&input_of(call, *access, Some(hook)), None),
                );
            }
        }
    }
}

fn run_remembered() {
    for (name, input, remembered) in remembered_cases() {
        check(name, &workspace_outcome(&input, remembered));
    }
}

/// ts: workspace chat, ${permission} access, no hook
#[test]
fn workspace_chat_permission_access_no_hook() {
    run_no_hook();
    // Every recorded row must still be checked: a dropped scenario is a lost oracle row.
    run_hooks();
    run_remembered();
    let recorded: BTreeSet<String> = EXPECTED_WORKSPACE.iter().map(|(k, _)| (*k).to_owned()).collect();
    let checked = CHECKED.with(|checked| checked.borrow().clone());
    let missing: Vec<_> = recorded.difference(&checked).collect();
    assert!(missing.is_empty(), "rows not checked: {missing:?}");
}

/// ts: workspace chat, ${permission} access, hook ${hook}
#[test]
fn workspace_chat_permission_access_hook_hook() {
    run_hooks();
}

/// ts: workspace chat, remembered approvals and their limits
#[test]
fn workspace_chat_remembered_approvals_and_their_limits() {
    run_remembered();
}

const EXPECTED_SUBAGENT: [(&str, &str); 6] = [
    ("full | answer allow", "allow, then allow; cards 0"),
    ("full | answer deny", "allow, then allow; cards 0"),
    ("ask | answer allow", "allow, then allow; cards 1"),
    ("ask | answer deny", "refuse, then refuse; cards 1"),
    ("none | answer allow", "refuse, then refuse; cards 0"),
    ("none | answer deny", "refuse, then refuse; cards 0"),
];

/// ts: subagent implementer run grants
#[test]
fn subagent_implementer_run_grants() {
    use aiden_approvals::subagent_run_grant::{SubagentGrantAuthority, SubagentRunGrantV2};
    use aiden_core::{Clock, SystemClock};

    let expires_at = SystemClock::new().now_ms() + 3_600_000;
    let authority =
        SubagentGrantAuthority::from_json(expires_at, &format!(r#"{{"expiresAt":{expires_at},"runId":"run-1"}}"#));
    let mut checked = BTreeSet::new();
    for (permission, label) in [(GateAccess::Full, "full"), (GateAccess::Ask, "ask"), (GateAccess::None, "none")] {
        for answer in [true, false] {
            let mut cards = 0usize;
            let grant = SubagentRunGrantV2::new(&authority, permission, None);
            let first = grant.ensure_sync(&authority, permission, || {
                cards += 1;
                Ok(answer)
            });
            let second = grant.ensure_sync(&authority, permission, || {
                cards += 1;
                Ok(answer)
            });
            let key = format!("{label} | answer {}", if answer { "allow" } else { "deny" });
            let actual = format!(
                "{}, then {}; cards {cards}",
                if first { "allow" } else { "refuse" },
                if second { "allow" } else { "refuse" },
            );
            let expected = EXPECTED_SUBAGENT
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| *v)
                .unwrap_or_else(|| panic!("no recorded outcome for subagent: {key}"));
            assert_eq!(actual, expected, "subagent: {key}");
            checked.insert(key);
        }
    }
    let recorded: BTreeSet<String> = EXPECTED_SUBAGENT.iter().map(|(k, _)| (*k).to_owned()).collect();
    assert_eq!(checked, recorded, "every subagent decision-table row must run");
}
