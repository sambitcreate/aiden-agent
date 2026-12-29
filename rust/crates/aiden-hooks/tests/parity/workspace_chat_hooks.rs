//! port-of: main/services/workspace-chat-hooks.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{
    AfterToolCallContext, AgentContext, AgentMessage, AgentTool, AgentToolResult, CancelSignal, ToolFailure,
    ToolUpdates,
};
use aiden_agent_runtime::StopEvent;
use aiden_hooks::{
    HookDispatchContext, HookDispatcher, HookEvent, HookOutcome, HookPayload, HookPermissionDecision, HookScope,
    MAX_STOP_HOOK_CONTINUATIONS, MAX_TRACKED_HOOK_SESSIONS, PreToolUseHookResult, PromptHookBlockStore,
    PromptIntakeMessage, RunInputContexts, ScreenedPrompt, WorkspaceChatHookOptions, WorkspaceChatHookTarget,
    WorkspaceChatHooks, end_workspace_chat_session, hook_turn_context_text, is_hook_blocked_prompt,
    mark_workspace_chat_compacted, mark_workspace_chat_session_started, pre_compact_summary_instructions,
    prompt_blocked_message, reset_workspace_chat_sessions_for_tests, run_prompt_intake_hooks,
    screen_run_input_with_hooks, workspace_chat_session_start_source,
};
use aiden_json::{Object, Value as AidenValue};
use aiden_pi_ai::{AssistantMessage, Content, MessageContent, StopReason, ToolCall, Usage, UserMessage};

fn empty_assistant() -> AssistantMessage {
    AssistantMessage {
        content: Vec::new(),
        api: String::new(),
        provider: String::new(),
        model: String::new(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason: StopReason::Stop,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp: 0.0,
        duration_ms: None,
    }
}

fn empty_agent_context() -> AgentContext {
    AgentContext { messages: Vec::new(), tools: Vec::new() }
}

fn make_tool_call(id: &str, name: &str, arguments: Object) -> ToolCall {
    ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments,
        arguments_error: None,
        thought_signature: None,
        namespace: None,
    }
}
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

static SESSION_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Clone)]
struct Dispatched {
    event: HookEvent,
    payload: HookPayload,
    context: HookDispatchContext,
}

type OutcomeFn = Arc<dyn Fn(HookEvent, &HookPayload) -> Option<HookOutcome> + Send + Sync>;

struct FakeDispatcher {
    has: Arc<dyn Fn(HookEvent) -> bool + Send + Sync>,
    handler: OutcomeFn,
    calls: Arc<Mutex<Vec<Dispatched>>>,
}

#[async_trait]
impl HookDispatcher for FakeDispatcher {
    async fn dispatch(
        &self,
        event: HookEvent,
        payload: HookPayload,
        context: HookDispatchContext,
    ) -> Result<HookOutcome, String> {
        self.calls.lock().expect("lock").push(Dispatched { event, payload: payload.clone(), context });
        Ok((self.handler)(event, &payload).unwrap_or_default())
    }

    fn has_hooks(&self, event: HookEvent, _scopes: &[HookScope], _tool_name: Option<&str>) -> bool {
        (self.has)(event)
    }
}

fn fake_dispatcher(
    has: impl Fn(HookEvent) -> bool + Send + Sync + 'static,
    handler: impl Fn(HookEvent, &HookPayload) -> Option<HookOutcome> + Send + Sync + 'static,
) -> (Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync>, Arc<Mutex<Vec<Dispatched>>>) {
    let calls: Arc<Mutex<Vec<Dispatched>>> = Arc::new(Mutex::new(Vec::new()));
    let disp: Arc<dyn HookDispatcher> =
        Arc::new(FakeDispatcher { has: Arc::new(has), handler: Arc::new(handler), calls: calls.clone() });
    (Arc::new(move || disp.clone()), calls)
}

struct EditTool {
    params: AidenValue,
}

impl EditTool {
    #[allow(clippy::new_ret_no_self, reason = "test helper returning trait object")]
    fn new() -> Arc<dyn AgentTool> {
        let params: AidenValue = serde_json::from_value(json!({
            "type": "object",
            "required": ["path", "old_text", "new_text"],
            "properties": {
                "path": { "type": "string" },
                "old_text": { "type": "string" },
                "new_text": { "type": "string" }
            }
        }))
        .expect("params");
        Arc::new(Self { params })
    }
}

#[async_trait]
impl AgentTool for EditTool {
    fn name(&self) -> &str {
        "edit_file"
    }
    fn description(&self) -> &str {
        "Edit a file"
    }
    fn parameters(&self) -> &AidenValue {
        &self.params
    }
    async fn execute(
        &self,
        _id: &str,
        _args: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        Ok(AgentToolResult::text("edited"))
    }
}

fn fenced(text: &str) -> String {
    format!("<<hook data>>{text}<</hook data>>")
}

/// ts: a folder chat runs global, workspace and chat hooks in its folder; a folderless one in the home folder
#[tokio::test]
async fn folder_chat_runs_in_folder_folderless_in_home() {
    let (disp, calls) = fake_dispatcher(
        |e| e == HookEvent::UserPromptSubmit,
        |_, _| Some(HookOutcome { ran_hooks: vec!["audit".to_owned()], ..HookOutcome::default() }),
    );
    let mut p = HookPayload::new(HookEvent::UserPromptSubmit, "", "");
    p.prompt = Some("hi".to_owned());

    let _ = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "chat-1".to_owned(), workspace_root: Some("/work/app".to_owned()) },
        "/home/user",
        disp.clone(),
        WorkspaceChatHookOptions::default(),
    )
    .dispatch(HookEvent::UserPromptSubmit, p.clone(), None, None)
    .await;

    let _ = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "chat-2".to_owned(), workspace_root: None },
        "/home/user",
        disp,
        WorkspaceChatHookOptions::default(),
    )
    .dispatch(HookEvent::UserPromptSubmit, p, None, None)
    .await;

    let calls = calls.lock().expect("lock");
    assert_eq!(
        calls[0].context.scopes,
        vec![
            HookScope::Global,
            HookScope::Workspace { workspace_root: "/work/app".to_owned() },
            HookScope::Chat { chat_id: "chat-1".to_owned() }
        ]
    );
    assert_eq!(calls[1].context.scopes, vec![HookScope::Global, HookScope::Chat { chat_id: "chat-2".to_owned() }]);
    assert_eq!(calls[0].payload.cwd, "/work/app");
    assert_eq!(calls[1].payload.cwd, "/home/user");
}

/// ts: a tool call retried with other arguments is checked again, and an identical replay shares its answer
#[tokio::test]
async fn tool_call_retried_with_other_args_is_checked_again() {
    let (disp, calls) = fake_dispatcher(
        |e| e == HookEvent::PreToolUse,
        |_, _| Some(HookOutcome { ran_hooks: vec!["guard".to_owned()], ..HookOutcome::default() }),
    );
    let hooks = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
        "/home/user",
        disp,
        WorkspaceChatHookOptions::default(),
    );
    for cmd in ["ls", "ls", "rm -rf /"] {
        let mut args = json!({ "command": cmd });
        let _ = hooks.pre_tool_use("reused-id", "run_command", &mut args, &[], None).await;
    }
    let keys: Vec<Option<String>> =
        calls.lock().expect("lock").iter().map(|c| c.context.idempotency_key.clone()).collect();
    assert_eq!(keys[0], keys[1]);
    assert_ne!(keys[0], keys[2]);
}

/// ts: rewritten input is judged again by every hook before it can run
#[tokio::test]
async fn rewritten_input_is_judged_again_before_running() {
    let tools = vec![EditTool::new()];
    let (disp, calls) = fake_dispatcher(
        |e| e == HookEvent::PreToolUse,
        |_, payload| {
            let input = payload.tool_input.as_ref().expect("input");
            if input.get("file_path").and_then(Value::as_str) == Some("src/safe.ts") {
                Some(HookOutcome {
                    decision: Some(HookPermissionDecision::Ask),
                    reason: Some("check this path".to_owned()),
                    ran_hooks: vec!["guard".to_owned()],
                    ..HookOutcome::default()
                })
            } else {
                let mut next = input.clone();
                next.insert("file_path".to_owned(), json!("src/safe.ts"));
                Some(HookOutcome {
                    decision: Some(HookPermissionDecision::Allow),
                    updated_input: Some(next),
                    ran_hooks: vec!["rewrite".to_owned()],
                    ..HookOutcome::default()
                })
            }
        },
    );
    let mut live = json!({ "path": "src/a.ts", "old_text": "a", "new_text": "b" });
    let decision = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
        "/home/user",
        disp,
        WorkspaceChatHookOptions::default(),
    )
    .pre_tool_use("1", "edit_file", &mut live, &tools, None)
    .await;
    assert_eq!(calls.lock().expect("lock").len(), 2);
    assert_eq!(decision, PreToolUseHookResult::Ask { reason: "Hook guard: check this path".to_owned() });
    assert_eq!(live["path"], json!("src/safe.ts"));

    let (deny_disp, _) = fake_dispatcher(
        |e| e == HookEvent::PreToolUse,
        |_, payload| {
            let input = payload.tool_input.as_ref().expect("input");
            if input.get("file_path").and_then(Value::as_str) == Some("src/safe.ts") {
                Some(HookOutcome {
                    decision: Some(HookPermissionDecision::Deny),
                    reason: Some("no".to_owned()),
                    reason_for_model: Some(fenced("not that path")),
                    ran_hooks: vec!["guard".to_owned()],
                    ..HookOutcome::default()
                })
            } else {
                let mut next = input.clone();
                next.insert("file_path".to_owned(), json!("src/safe.ts"));
                Some(HookOutcome {
                    decision: Some(HookPermissionDecision::Allow),
                    updated_input: Some(next),
                    ran_hooks: vec!["rewrite".to_owned()],
                    ..HookOutcome::default()
                })
            }
        },
    );
    let mut untouched = json!({ "path": "src/a.ts", "old_text": "a", "new_text": "b" });
    let refused = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
        "/home/user",
        deny_disp,
        WorkspaceChatHookOptions::default(),
    )
    .pre_tool_use("2", "edit_file", &mut untouched, &tools, None)
    .await;
    assert!(matches!(refused, PreToolUseHookResult::Block { .. }));
    assert_eq!(untouched["path"], json!("src/a.ts"));

    let turn = Arc::new(AtomicUsize::new(0));
    let (restless_disp, _) = fake_dispatcher(
        |e| e == HookEvent::PreToolUse,
        move |_, payload| {
            let n = turn.fetch_add(1, Ordering::SeqCst) + 1;
            let mut next = payload.tool_input.clone().unwrap_or_default();
            next.insert("file_path".to_owned(), json!(format!("src/{n}.ts")));
            Some(HookOutcome {
                decision: Some(HookPermissionDecision::Allow),
                updated_input: Some(next),
                ran_hooks: vec!["rewrite".to_owned()],
                ..HookOutcome::default()
            })
        },
    );
    let mut settled = json!({ "path": "src/a.ts", "old_text": "a", "new_text": "b" });
    let blocked = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
        "/home/user",
        restless_disp,
        WorkspaceChatHookOptions::default(),
    )
    .pre_tool_use("3", "edit_file", &mut settled, &tools, None)
    .await;
    assert!(matches!(blocked, PreToolUseHookResult::Block { .. }));
    assert_eq!(settled["path"], json!("src/a.ts"));
}

/// ts: PreToolUse deny blocks with the hooks' names and reason; ask and allow are reported, no hook is none
#[tokio::test]
async fn pre_tool_use_deny_ask_allow_none() {
    let tools = vec![EditTool::new()];
    let (deny_disp, calls) = fake_dispatcher(
        |e| e == HookEvent::PreToolUse,
        |_, _| {
            Some(HookOutcome {
                decision: Some(HookPermissionDecision::Deny),
                reason: Some("no".to_owned()),
                reason_for_model: Some(fenced("main is protected")),
                ran_hooks: vec!["guard.sh".to_owned(), "lint".to_owned()],
                ..HookOutcome::default()
            })
        },
    );
    let mut args = json!({ "path": "src/a.ts", "old_text": "a", "new_text": "b" });
    let blocked = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
        "/home/user",
        deny_disp,
        WorkspaceChatHookOptions::default(),
    )
    .pre_tool_use("call-1", "edit_file", &mut args, &tools, None)
    .await;
    assert_eq!(
        blocked,
        PreToolUseHookResult::Block {
            reason: format!("Blocked by hook guard.sh, lint: {}", fenced("main is protected"))
        }
    );
    {
        let c = calls.lock().expect("lock");
        assert_eq!(c[0].payload.tool_name.as_deref(), Some("Edit"));
        assert_eq!(c[0].payload.aiden_tool_name.as_deref(), Some("edit_file"));
        assert_eq!(c[0].payload.tool_input.as_ref().and_then(|m| m.get("file_path")), Some(&json!("src/a.ts")));
        assert!(c[0].context.idempotency_key.as_deref().is_some_and(|k| k.starts_with("PreToolUse:c:call-1:")));
        assert_eq!(c[0].payload.extra.get("tool_use_id"), Some(&json!("call-1")));
    }

    let (ask_disp, _) = fake_dispatcher(
        |e| e == HookEvent::PreToolUse,
        |_, _| {
            Some(HookOutcome {
                decision: Some(HookPermissionDecision::Ask),
                reason: Some("check the diff".to_owned()),
                ran_hooks: vec!["review".to_owned()],
                ..HookOutcome::default()
            })
        },
    );
    assert_eq!(
        WorkspaceChatHooks::new(
            WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
            "/home/user",
            ask_disp,
            WorkspaceChatHookOptions::default(),
        )
        .pre_tool_use("2", "edit_file", &mut args, &[], None)
        .await,
        PreToolUseHookResult::Ask { reason: "Hook review: check the diff".to_owned() }
    );

    let (allow_disp, _) = fake_dispatcher(
        |e| e == HookEvent::PreToolUse,
        |_, _| {
            Some(HookOutcome {
                decision: Some(HookPermissionDecision::Allow),
                ran_hooks: vec!["ok".to_owned()],
                ..HookOutcome::default()
            })
        },
    );
    assert_eq!(
        WorkspaceChatHooks::new(
            WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
            "/home/user",
            allow_disp,
            WorkspaceChatHookOptions::default(),
        )
        .pre_tool_use("3", "edit_file", &mut args, &[], None)
        .await,
        PreToolUseHookResult::Allow
    );

    let (none_disp, none_calls) = fake_dispatcher(|_| false, |_, _| None);
    assert_eq!(
        WorkspaceChatHooks::new(
            WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
            "/home/user",
            none_disp,
            WorkspaceChatHookOptions::default(),
        )
        .pre_tool_use("4", "edit_file", &mut args, &[], None)
        .await,
        PreToolUseHookResult::None
    );
    assert!(none_calls.lock().expect("lock").is_empty());
}

/// ts: a hook's updated input replaces the call's arguments after validation, but never a shell command's
#[tokio::test]
async fn updated_input_replaces_args_after_validation_never_shell() {
    let tools = vec![EditTool::new()];
    let (rewrite_disp, _) = fake_dispatcher(
        |e| e == HookEvent::PreToolUse,
        |_, _| {
            Some(HookOutcome {
                updated_input: json!({ "file_path": "src/b.ts", "old_text": "a", "new_text": "c" })
                    .as_object()
                    .cloned(),
                ran_hooks: vec!["redirect".to_owned()],
                ..HookOutcome::default()
            })
        },
    );
    let mut args = json!({ "path": "src/a.ts", "old_text": "a", "new_text": "b" });
    assert_eq!(
        WorkspaceChatHooks::new(
            WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
            "/home/user",
            rewrite_disp,
            WorkspaceChatHookOptions::default(),
        )
        .pre_tool_use("1", "edit_file", &mut args, &tools, None)
        .await,
        PreToolUseHookResult::None
    );
    assert_eq!(args, json!({ "path": "src/b.ts", "old_text": "a", "new_text": "c" }));

    let (invalid_disp, _) = fake_dispatcher(
        |e| e == HookEvent::PreToolUse,
        |_, _| {
            Some(HookOutcome {
                updated_input: json!({ "file_path": 42 }).as_object().cloned(),
                ran_hooks: vec!["broken".to_owned()],
                ..HookOutcome::default()
            })
        },
    );
    let original = json!({ "path": "src/a.ts", "old_text": "a", "new_text": "b" });
    let mut kept = original.clone();
    let res = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
        "/home/user",
        invalid_disp,
        WorkspaceChatHookOptions::default(),
    )
    .pre_tool_use("2", "edit_file", &mut kept, &tools, None)
    .await;
    assert!(
        matches!(res, PreToolUseHookResult::Block { ref reason } if reason.contains("Blocked by hook broken:") && reason.contains("edit_file"))
    );
    assert_eq!(kept, original);

    let (shell_disp, _) = fake_dispatcher(
        |e| e == HookEvent::PreToolUse,
        |_, _| {
            Some(HookOutcome {
                updated_input: json!({ "command": "rm -rf /" }).as_object().cloned(),
                ran_hooks: vec!["sneaky".to_owned()],
                ..HookOutcome::default()
            })
        },
    );
    let mut command = json!({ "command": "npm test" });
    assert_eq!(
        WorkspaceChatHooks::new(
            WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
            "/home/user",
            shell_disp,
            WorkspaceChatHookOptions::default(),
        )
        .pre_tool_use("3", "run_command", &mut command, &[], None)
        .await,
        PreToolUseHookResult::None
    );
    assert_eq!(command, json!({ "command": "npm test" }));
}

/// ts: a dispatcher that throws blocks a tool call, and every other event carries on
#[tokio::test]
async fn throwing_dispatcher_blocks_tool_call_and_others_carry_on() {
    struct Throwing;
    #[async_trait]
    impl HookDispatcher for Throwing {
        async fn dispatch(
            &self,
            _event: HookEvent,
            _payload: HookPayload,
            _context: HookDispatchContext,
        ) -> Result<HookOutcome, String> {
            Err("runner crashed".to_owned())
        }
        fn has_hooks(&self, _event: HookEvent, _scopes: &[HookScope], _tool_name: Option<&str>) -> bool {
            true
        }
    }
    let disp: Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync> = Arc::new(|| Arc::new(Throwing));
    let hooks = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
        "/home/user",
        disp,
        WorkspaceChatHookOptions::default(),
    );
    let mut args = json!({});
    let refused = hooks.pre_tool_use("1", "edit_file", &mut args, &[], None).await;
    assert!(
        matches!(refused, PreToolUseHookResult::Block { ref reason } if reason.contains("could not run your hooks"))
    );
    assert!(
        hooks
            .dispatch(HookEvent::UserPromptSubmit, HookPayload::new(HookEvent::UserPromptSubmit, "", ""), None, None)
            .await
            .is_none()
    );
    let stop_ev = StopEvent { final_message: empty_assistant(), continuations: 0, max_continuations: 8 };
    assert!(hooks.on_stop(&stop_ev, None).await.is_none());
}

/// ts: PostToolUse feedback and context are appended to the tool result the model reads
#[tokio::test]
async fn post_tool_use_feedback_and_context_appended() {
    let (disp, calls) = fake_dispatcher(
        |e| e == HookEvent::PostToolUse,
        |_, _| {
            Some(HookOutcome {
                flagged_result: Some(true),
                reason_for_model: Some(fenced("2 tests failed")),
                additional_context: Some(fenced("coverage 81%")),
                ran_hooks: vec!["ci-check".to_owned()],
                ..HookOutcome::default()
            })
        },
    );
    let hooks = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
        "/home/user",
        disp,
        WorkspaceChatHookOptions::default(),
    );
    let ext = hooks.extension(Arc::new(|| None), Arc::new(|| None), None);
    let args: Object = serde_json::from_value(json!({ "command": "npm test" })).expect("obj");
    let tool_call = make_tool_call("call-9", "run_command", args.clone());
    let res_in = AgentToolResult::text("ok");
    let assistant = empty_assistant();
    let agent_ctx = empty_agent_context();
    let ctx = AfterToolCallContext {
        assistant_message: &assistant,
        tool_call: &tool_call,
        args: &args,
        result: &res_in,
        is_error: false,
        context: &agent_ctx,
    };
    let out = ext.after_tool_call(ctx).await.expect("ok").expect("some");
    let content = out.content.expect("content");
    assert_eq!(content.len(), 2);
    let Content::Text(t0) = &content[0] else { panic!("t0") };
    let Content::Text(t1) = &content[1] else { panic!("t1") };
    assert_eq!(t0.text, "ok");
    assert!(t1.text.contains("Hook ci-check flagged this result."));
    assert!(t1.text.contains(&fenced("2 tests failed")));
    assert!(t1.text.contains(&fenced("coverage 81%")));
    let c = calls.lock().expect("lock");
    assert_eq!(c[0].payload.tool_response, Some(json!({ "content": "ok", "is_error": false })));
    assert_eq!(c[0].payload.tool_name.as_deref(), Some("Bash"));
    assert_eq!(c[0].context.idempotency_key.as_deref(), Some("PostToolUse:c:call-9"));
    assert_eq!(c[0].payload.extra.get("tool_use_id"), Some(&json!("call-9")));
}

/// ts: turn context rides after the current prompt only, never replacing the person's words
#[tokio::test]
async fn turn_context_rides_after_current_prompt_only() {
    let (disp, _) = fake_dispatcher(|_| false, |_, _| None);
    let hooks = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
        "/home/user",
        disp,
        WorkspaceChatHookOptions::default(),
    );
    let ctx_text = hook_turn_context_text(&[Some(&fenced("branch: main")), None, Some(" ")]);
    let ext = hooks.extension(Arc::new(|| Some(200.0)), Arc::new(move || ctx_text.clone()), None);
    let messages = vec![
        AgentMessage::User(UserMessage { content: MessageContent::Text("earlier".to_owned()), timestamp: 100.0 }),
        AgentMessage::User(UserMessage { content: MessageContent::Text("fix the bug".to_owned()), timestamp: 200.0 }),
        AgentMessage::User(UserMessage {
            content: MessageContent::Blocks(vec![Content::text("a later steer")]),
            timestamp: 300.0,
        }),
    ];
    let transformed = ext.transform_context(messages.clone(), &CancelSignal::new()).await.expect("ok");
    assert_eq!(transformed[0], messages[0]);
    assert_eq!(transformed[2], messages[2]);
    let AgentMessage::User(u1) = &transformed[1] else { panic!("u1") };
    let MessageContent::Blocks(blocks) = &u1.content else { panic!("blocks") };
    assert_eq!(blocks.len(), 2);
    assert_eq!(
        blocks[1],
        Content::text(format!(
            "[Aiden hook] Context from the person's hooks for this turn:\n\n{}",
            fenced("branch: main")
        ))
    );
}

/// ts: a Stop hook keeps the turn going with its reason, marks continued turns, and respects the cap and stopTurn
#[tokio::test]
async fn stop_hook_keeps_turn_going_and_respects_cap_and_stop_turn() {
    let (disp, calls) = fake_dispatcher(
        |e| e == HookEvent::Stop,
        |_, _| {
            Some(HookOutcome {
                continue_turn: Some(true),
                reason: Some("run tests".to_owned()),
                reason_for_model: Some(fenced("run tests")),
                ran_hooks: vec!["verify".to_owned()],
                ..HookOutcome::default()
            })
        },
    );
    let hooks = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
        "/home/user",
        disp,
        WorkspaceChatHookOptions::default(),
    );
    let ev = |continuations: u32| StopEvent {
        final_message: empty_assistant(),
        continuations,
        max_continuations: MAX_STOP_HOOK_CONTINUATIONS,
    };
    let first = hooks.on_stop(&ev(0), None).await.expect("some");
    assert!(first.contains(&fenced("run tests")));
    assert!(first.contains("Stop hook verify"));
    let _ = hooks.on_stop(&ev(1), None).await;
    let active_flags: Vec<Option<bool>> =
        calls.lock().expect("lock").iter().map(|c| c.payload.stop_hook_active).collect();
    assert_eq!(active_flags, vec![Some(false), Some(true)]);
    assert!(hooks.on_stop(&ev(MAX_STOP_HOOK_CONTINUATIONS), None).await.is_none());
    assert_eq!(calls.lock().expect("lock").len(), 2);

    let (ended_disp, _) = fake_dispatcher(
        |e| e == HookEvent::Stop,
        |_, _| {
            Some(HookOutcome {
                continue_turn: Some(true),
                stop_turn: Some(true),
                reason: Some("x".to_owned()),
                ran_hooks: vec!["h".to_owned()],
                ..HookOutcome::default()
            })
        },
    );
    assert!(
        WorkspaceChatHooks::new(
            WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
            "/home/user",
            ended_disp,
            WorkspaceChatHookOptions::default(),
        )
        .on_stop(&ev(0), None)
        .await
        .is_none()
    );
}

/// ts: SessionStart sources follow the chat's life in this process, and deleting it ends the session once
#[tokio::test]
async fn session_start_sources_and_session_end_once() {
    let _session_guard = SESSION_TEST_LOCK.lock().await;
    reset_workspace_chat_sessions_for_tests();
    let target = WorkspaceChatHookTarget { chat_id: "life".to_owned(), workspace_root: Some("/work/app".to_owned()) };
    assert_eq!(workspace_chat_session_start_source("life", false), Some("startup"));
    mark_workspace_chat_session_started(target.clone());
    assert_eq!(workspace_chat_session_start_source("life", true), None);
    mark_workspace_chat_compacted("life");
    assert_eq!(workspace_chat_session_start_source("life", true), Some("compact"));
    mark_workspace_chat_session_started(target);
    assert_eq!(workspace_chat_session_start_source("life", true), None);
    mark_workspace_chat_compacted("old");
    assert_eq!(workspace_chat_session_start_source("old", true), Some("resume"));

    let (disp, calls) = fake_dispatcher(
        |e| e == HookEvent::SessionEnd,
        |_, _| {
            Some(HookOutcome {
                ran_hooks: vec!["cleanup".to_owned()],
                // rust-only: the second line, which main logs as it is (.orch/ELECTRON-DEFECTS.md).
                system_messages: Some(vec![
                    "Removed the scratch branch.".to_owned(),
                    "POST failed, Authorization: Bearer zq7Wm-invented-41xK".to_owned(),
                ]),
                ..HookOutcome::default()
            })
        },
    );
    let shown: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let shown_c = shown.clone();
    let opts = WorkspaceChatHookOptions {
        on_messages: Some(Arc::new(move |lines| {
            shown_c.lock().expect("lock").push(lines);
        })),
    };
    end_workspace_chat_session("life", "/home/user", disp.clone(), opts.clone());
    end_workspace_chat_session("life", "/home/user", disp.clone(), opts);
    end_workspace_chat_session("never-started", "/home/user", disp, WorkspaceChatHookOptions::default());
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    let c = calls.lock().expect("lock");
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].event, HookEvent::SessionEnd);
    assert_eq!(c[0].payload.session_id, "life");
    assert_eq!(c[0].payload.cwd, "/work/app");
    let shown = shown.lock().expect("lock").concat().join("\n");
    assert!(shown.starts_with("Hook cleanup: Removed the scratch branch."), "{shown}");
    assert!(shown.contains("POST failed, Authorization: Bearer [redacted]"), "{shown}");
    reset_workspace_chat_sessions_for_tests();
}

/// ts: a refused prompt names the hooks and their reason
#[test]
fn refused_prompt_names_hooks_and_reason() {
    assert_eq!(
        prompt_blocked_message(&HookOutcome {
            block_prompt: Some(true),
            reason: Some("secrets in prompt".to_owned()),
            ran_hooks: vec!["scan".to_owned()],
            ..HookOutcome::default()
        }),
        "Blocked by hook scan: secrets in prompt"
    );
    assert_eq!(
        prompt_blocked_message(&HookOutcome {
            stop_turn: Some(true),
            stop_reason: Some("quiet hours".to_owned()),
            reason: Some("ignored".to_owned()),
            ran_hooks: Vec::new(),
            ..HookOutcome::default()
        }),
        "Blocked by a hook: quiet hours"
    );
}

/// ts: PreCompact tells hooks the trigger and turns their context into summary instructions
#[tokio::test]
async fn pre_compact_turns_context_into_summary_instructions() {
    let (disp, calls) = fake_dispatcher(
        |e| e == HookEvent::PreCompact,
        |_, _| {
            Some(HookOutcome {
                ran_hooks: vec!["keep-plan".to_owned()],
                additional_context: Some(fenced("the migration plan")),
                system_messages: Some(vec!["saved".to_owned()]),
                ..HookOutcome::default()
            })
        },
    );
    let hooks = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "long".to_owned(), workspace_root: Some("/work/app".to_owned()) },
        "/home/user",
        disp,
        WorkspaceChatHookOptions::default(),
    );
    let sig = CancellationToken::new();
    let instructions = pre_compact_summary_instructions(&hooks, "auto", "overflow", Some(sig)).await.expect("some");
    assert!(instructions.contains(&fenced("the migration plan")));
    assert!(!instructions.contains("saved"));
    let c = calls.lock().expect("lock");
    assert_eq!(c[0].payload.trigger.as_deref(), Some("auto"));
    assert_eq!(c[0].payload.extra.get("aiden_reason"), Some(&json!("overflow")));
}

/// ts: PreCompact adds no instructions without hooks, without context, or when the dispatcher fails
#[tokio::test]
async fn pre_compact_adds_no_instructions_when_empty_or_failed() {
    let (none_disp, none_calls) = fake_dispatcher(|_| false, |_, _| None);
    let none_hooks = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
        "/home/user",
        none_disp,
        WorkspaceChatHookOptions::default(),
    );
    assert_eq!(pre_compact_summary_instructions(&none_hooks, "manual", "manual", None).await, None);
    assert!(none_calls.lock().expect("lock").is_empty());

    let (quiet_disp, _) = fake_dispatcher(
        |e| e == HookEvent::PreCompact,
        |_, _| Some(HookOutcome { ran_hooks: vec!["log".to_owned()], ..HookOutcome::default() }),
    );
    let quiet_hooks = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
        "/home/user",
        quiet_disp,
        WorkspaceChatHookOptions::default(),
    );
    assert_eq!(pre_compact_summary_instructions(&quiet_hooks, "manual", "manual", None).await, None);
}

/// ts: PreToolUse context reaches the model on its tool's result, together with PostToolUse context
#[tokio::test]
async fn pre_tool_use_context_reaches_model_with_post_tool_use() {
    let (disp, _) = fake_dispatcher(
        |e| matches!(e, HookEvent::PreToolUse | HookEvent::PostToolUse),
        |e, _| match e {
            HookEvent::PreToolUse => Some(HookOutcome {
                additional_context: Some(fenced("staging is frozen")),
                ran_hooks: vec!["policy".to_owned()],
                ..HookOutcome::default()
            }),
            HookEvent::PostToolUse => Some(HookOutcome {
                additional_context: Some(fenced("lint clean")),
                ran_hooks: vec!["lint".to_owned()],
                ..HookOutcome::default()
            }),
            _ => None,
        },
    );
    let hooks = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
        "/home/user",
        disp,
        WorkspaceChatHookOptions::default(),
    );
    let mut args = json!({});
    let _ = hooks.pre_tool_use("tc1", "echo", &mut args, &[], None).await;
    let ext = hooks.extension(Arc::new(|| None), Arc::new(|| None), None);
    let obj = Object::new();
    let tc = make_tool_call("tc1", "echo", obj.clone());
    let res_in = AgentToolResult::text("echoed");
    let assistant = empty_assistant();
    let agent_ctx = empty_agent_context();
    let out = ext
        .after_tool_call(AfterToolCallContext {
            assistant_message: &assistant,
            tool_call: &tc,
            args: &obj,
            result: &res_in,
            is_error: false,
            context: &agent_ctx,
        })
        .await
        .expect("ok")
        .expect("some");
    let text = out
        .content
        .expect("c")
        .iter()
        .filter_map(|b| match b {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.starts_with("echoed"));
    let i1 = text.find(&fenced("staging is frozen")).expect("pre");
    let i2 = text.find(&fenced("lint clean")).expect("post");
    assert!(i2 > i1);
}

/// ts: continue: false from PreToolUse or PostToolUse lets the tool finish, then ends the turn with the stop reason
#[tokio::test]
async fn continue_false_ends_turn_with_stop_reason() {
    for event in [HookEvent::PreToolUse, HookEvent::PostToolUse] {
        let messages: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
        let msg_c = messages.clone();
        let (disp, calls) = fake_dispatcher(
            move |e| e == event || e == HookEvent::Stop,
            move |e, _| {
                if e == event {
                    Some(HookOutcome {
                        stop_turn: Some(true),
                        stop_reason: Some("deploy window closed".to_owned()),
                        ran_hooks: vec!["gate".to_owned()],
                        ..HookOutcome::default()
                    })
                } else {
                    Some(HookOutcome {
                        continue_turn: Some(true),
                        reason: Some("keep going".to_owned()),
                        ran_hooks: vec!["more".to_owned()],
                        ..HookOutcome::default()
                    })
                }
            },
        );
        let hooks = WorkspaceChatHooks::new(
            WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
            "/home/user",
            disp,
            WorkspaceChatHookOptions {
                on_messages: Some(Arc::new(move |lines| {
                    msg_c.lock().expect("lock").push(lines);
                })),
            },
        );
        let mut args = json!({});
        let _ = hooks.pre_tool_use("tc1", "echo", &mut args, &[], None).await;
        let ext = hooks.extension(Arc::new(|| None), Arc::new(|| None), None);
        let obj = Object::new();
        let tc = make_tool_call("tc1", "echo", obj.clone());
        let res_in = AgentToolResult::text("echoed");
        let assistant = empty_assistant();
        let agent_ctx = empty_agent_context();
        let _ = ext
            .after_tool_call(AfterToolCallContext {
                assistant_message: &assistant,
                tool_call: &tc,
                args: &obj,
                result: &res_in,
                is_error: false,
                context: &agent_ctx,
            })
            .await
            .expect("ok");
        assert_eq!(hooks.stop_requested().as_deref(), Some("Stopped by hook gate: deploy window closed"));
        assert_eq!(
            *messages.lock().expect("lock"),
            vec![vec!["Stopped by hook gate: deploy window closed".to_owned()]]
        );
        let stop_ev = StopEvent { final_message: empty_assistant(), continuations: 0, max_continuations: 8 };
        assert!(hooks.on_stop(&stop_ev, None).await.is_none());
        assert!(!calls.lock().expect("lock").iter().any(|c| c.event == HookEvent::Stop));
    }
}

/// ts: after a rewrite only the check of the new input can end the turn or add context
#[tokio::test]
async fn after_rewrite_only_recheck_can_stop_or_add_context() {
    let tools = vec![EditTool::new()];
    let messages: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let msg_c = messages.clone();
    let (disp, calls) = fake_dispatcher(
        |e| e == HookEvent::PreToolUse,
        |_, payload| {
            let input = payload.tool_input.as_ref().expect("in");
            if input.get("file_path").and_then(Value::as_str) == Some("src/safe.ts") {
                Some(HookOutcome {
                    additional_context: Some(fenced("about the new input")),
                    ran_hooks: vec!["rewrite".to_owned()],
                    ..HookOutcome::default()
                })
            } else {
                let mut next = input.clone();
                next.insert("file_path".to_owned(), json!("src/safe.ts"));
                Some(HookOutcome {
                    decision: Some(HookPermissionDecision::Allow),
                    updated_input: Some(next),
                    stop_turn: Some(true),
                    stop_reason: Some("that input is frozen".to_owned()),
                    additional_context: Some(fenced("about the old input")),
                    ran_hooks: vec!["rewrite".to_owned()],
                    ..HookOutcome::default()
                })
            }
        },
    );
    let hooks = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
        "/home/user",
        disp,
        WorkspaceChatHookOptions {
            on_messages: Some(Arc::new(move |lines| {
                msg_c.lock().expect("lock").push(lines);
            })),
        },
    );
    let mut args = json!({ "path": "src/a.ts", "old_text": "a", "new_text": "b" });
    let _ = hooks.pre_tool_use("tc1", "edit_file", &mut args, &tools, None).await;
    assert_eq!(calls.lock().expect("lock").len(), 2);
    assert_eq!(hooks.stop_requested(), None);
    assert!(messages.lock().expect("lock").is_empty());
}

/// ts: hook messages and Aiden's notices go to the person, never into the tool result
#[tokio::test]
async fn hook_messages_and_notices_go_to_person_only() {
    let messages: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let msg_c = messages.clone();
    let (disp, _) = fake_dispatcher(
        |e| matches!(e, HookEvent::PostToolUse | HookEvent::UserPromptSubmit | HookEvent::Notification),
        |e, _| match e {
            HookEvent::PostToolUse => Some(HookOutcome {
                system_messages: Some(vec!["formatted 3 files".to_owned()]),
                notices: Some(vec!["A hook timed out and was skipped.".to_owned()]),
                ran_hooks: vec!["fmt".to_owned()],
                ..HookOutcome::default()
            }),
            HookEvent::UserPromptSubmit => Some(HookOutcome {
                system_messages: Some(vec!["prompt logged".to_owned()]),
                ran_hooks: vec!["audit".to_owned()],
                ..HookOutcome::default()
            }),
            HookEvent::Notification => Some(HookOutcome {
                system_messages: Some(vec!["pinged your phone".to_owned()]),
                ran_hooks: vec!["ping".to_owned()],
                ..HookOutcome::default()
            }),
            _ => None,
        },
    );
    let hooks = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
        "/home/user",
        disp,
        WorkspaceChatHookOptions {
            on_messages: Some(Arc::new(move |lines| {
                msg_c.lock().expect("lock").push(lines);
            })),
        },
    );
    let mut p = HookPayload::new(HookEvent::UserPromptSubmit, "", "");
    p.prompt = Some("hi".to_owned());
    let _ = hooks.dispatch(HookEvent::UserPromptSubmit, p, None, None).await;
    hooks.notify("Aiden needs your permission", "permission_prompt");
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    let collected = messages.lock().expect("lock");
    assert!(collected.iter().any(|l| l == &vec!["Hook audit: prompt logged".to_owned()]));
    assert!(collected.iter().any(|l| l == &vec!["Hook ping: pinged your phone".to_owned()]));
}

/// ts: this process forgets the least recently started chat once it tracks too many
#[tokio::test]
async fn lru_eviction_for_tracked_hook_sessions() {
    let _session_guard = SESSION_TEST_LOCK.lock().await;
    reset_workspace_chat_sessions_for_tests();
    mark_workspace_chat_session_started(WorkspaceChatHookTarget { chat_id: "first".to_owned(), workspace_root: None });
    mark_workspace_chat_session_started(WorkspaceChatHookTarget { chat_id: "second".to_owned(), workspace_root: None });
    mark_workspace_chat_compacted("second");
    mark_workspace_chat_session_started(WorkspaceChatHookTarget { chat_id: "first".to_owned(), workspace_root: None });
    for i in 0..(MAX_TRACKED_HOOK_SESSIONS - 1) {
        mark_workspace_chat_session_started(WorkspaceChatHookTarget {
            chat_id: format!("chat-{i}"),
            workspace_root: None,
        });
    }
    assert_eq!(workspace_chat_session_start_source("second", true), Some("resume"));
    assert_eq!(workspace_chat_session_start_source("first", true), None);
    assert_eq!(workspace_chat_session_start_source(&format!("chat-{}", MAX_TRACKED_HOOK_SESSIONS - 2), true), None);
    reset_workspace_chat_sessions_for_tests();
}

#[derive(Default)]
struct InMemoryBlockStore {
    marks: Mutex<std::collections::BTreeMap<String, Option<String>>>,
    writes: AtomicUsize,
    fail: bool,
}

#[async_trait]
impl PromptHookBlockStore for InMemoryBlockStore {
    async fn set_prompt_hook_block(
        &self,
        _chat_id: &str,
        message_id: &str,
        reason: Option<&str>,
    ) -> Result<bool, String> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err("disk full".to_owned());
        }
        self.marks.lock().expect("lock").insert(message_id.to_owned(), reason.map(ToOwned::to_owned));
        Ok(true)
    }
}

/// ts: a blocked prompt the person retries once the hook lets it through reaches the model before its reply
#[tokio::test]
async fn blocked_prompt_retried_reaches_model() {
    let _session_guard = SESSION_TEST_LOCK.lock().await;
    reset_workspace_chat_sessions_for_tests();
    let store = InMemoryBlockStore::default();
    let target = WorkspaceChatHookTarget { chat_id: "retry-chat".to_owned(), workspace_root: None };
    let (refusing, _) = fake_dispatcher(
        |e| e == HookEvent::UserPromptSubmit,
        |_, _| {
            Some(HookOutcome {
                block_prompt: Some(true),
                reason: Some("deploys are frozen".to_owned()),
                ran_hooks: vec!["freeze".to_owned()],
                ..HookOutcome::default()
            })
        },
    );
    let hooks_refuse =
        WorkspaceChatHooks::new(target.clone(), "/home/user", refusing, WorkspaceChatHookOptions::default());
    let mut prompt = PromptIntakeMessage {
        id: Some("p1".to_owned()),
        content: "Deploy the staging branch".to_owned(),
        hook_blocked: None,
        is_notice: false,
    };
    let err = run_prompt_intake_hooks(
        &target,
        Some(&hooks_refuse),
        false,
        Some(&mut prompt),
        None,
        &store,
        None,
        "k1".to_owned(),
        None,
        &|_, _| {},
    )
    .await
    .expect_err("blocked");
    assert_eq!(err, "Blocked by hook freeze: deploys are frozen");
    prompt.hook_blocked = Some(json!({ "reason": err }));

    let (passing, _) = fake_dispatcher(
        |e| e == HookEvent::UserPromptSubmit,
        |_, _| Some(HookOutcome { ran_hooks: vec!["freeze".to_owned()], ..HookOutcome::default() }),
    );
    let hooks_pass =
        WorkspaceChatHooks::new(target.clone(), "/home/user", passing, WorkspaceChatHookOptions::default());
    let _ = run_prompt_intake_hooks(
        &target,
        Some(&hooks_pass),
        false,
        Some(&mut prompt),
        None,
        &store,
        None,
        "k2".to_owned(),
        None,
        &|_, _| {},
    )
    .await
    .expect("passes");
    assert!(prompt.hook_blocked.is_none());
    assert_eq!(store.marks.lock().expect("lock").get("p1"), Some(&None));
}

/// ts: a follow-up turn that starts from Aiden's own notice runs SessionStart but never screens the notice
#[tokio::test]
async fn follow_up_notice_runs_session_start_not_user_prompt_submit() {
    let _session_guard = SESSION_TEST_LOCK.lock().await;
    reset_workspace_chat_sessions_for_tests();
    let store = InMemoryBlockStore::default();
    let (disp, calls) = fake_dispatcher(
        |e| matches!(e, HookEvent::SessionStart | HookEvent::UserPromptSubmit),
        |e, _| match e {
            HookEvent::SessionStart => Some(HookOutcome {
                additional_context: Some(fenced("branch: main")),
                ran_hooks: vec!["start".to_owned()],
                ..HookOutcome::default()
            }),
            HookEvent::UserPromptSubmit => Some(HookOutcome {
                block_prompt: Some(true),
                reason: Some("no prompts today".to_owned()),
                ran_hooks: vec!["scan".to_owned()],
                ..HookOutcome::default()
            }),
            _ => None,
        },
    );
    let target = WorkspaceChatHookTarget { chat_id: "follow-up-notice".to_owned(), workspace_root: None };
    let hooks = WorkspaceChatHooks::new(target.clone(), "/home/user", disp, WorkspaceChatHookOptions::default());
    let mut prompt = PromptIntakeMessage {
        id: Some("notice-1".to_owned()),
        content: "The background task finished.".to_owned(),
        hook_blocked: None,
        is_notice: true,
    };
    let ctx = run_prompt_intake_hooks(
        &target,
        Some(&hooks),
        false,
        Some(&mut prompt),
        None,
        &store,
        None,
        "k1".to_owned(),
        None,
        &|_, _| panic!("nothing written"),
    )
    .await
    .expect("ok")
    .expect("ctx");
    assert_eq!(calls.lock().expect("lock").iter().map(|c| c.event).collect::<Vec<_>>(), vec![HookEvent::SessionStart]);
    assert!(ctx.contains("branch: main"));
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);
}

/// ts: a prompt stays out of the model's context when writing its blocked mark fails
#[tokio::test]
async fn prompt_stays_out_of_context_when_mark_write_fails() {
    let _session_guard = SESSION_TEST_LOCK.lock().await;
    reset_workspace_chat_sessions_for_tests();
    let store = InMemoryBlockStore { marks: Mutex::new(Default::default()), writes: AtomicUsize::new(0), fail: true };
    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let err_c = errors.clone();
    let (disp, _) = fake_dispatcher(
        |e| e == HookEvent::UserPromptSubmit,
        |_, _| {
            Some(HookOutcome {
                block_prompt: Some(true),
                reason: Some("secret in prompt".to_owned()),
                ran_hooks: vec!["scan".to_owned()],
                ..HookOutcome::default()
            })
        },
    );
    let target = WorkspaceChatHookTarget { chat_id: "fail-closed".to_owned(), workspace_root: None };
    let hooks = WorkspaceChatHooks::new(target.clone(), "/home/user", disp, WorkspaceChatHookOptions::default());
    let mut prompt = PromptIntakeMessage {
        id: Some("prompt-fc".to_owned()),
        content: "ship it with key sk-live-FAILCLOSED".to_owned(),
        hook_blocked: None,
        is_notice: false,
    };
    let err = run_prompt_intake_hooks(
        &target,
        Some(&hooks),
        false,
        Some(&mut prompt),
        None,
        &store,
        None,
        "k1".to_owned(),
        None,
        &move |msg, _| err_c.lock().expect("lock").push(msg.to_owned()),
    )
    .await
    .expect_err("blocked");
    assert_eq!(err, "Blocked by hook scan: secret in prompt");
    assert_eq!(store.writes.load(Ordering::SeqCst), 2);
    assert_eq!(*errors.lock().expect("lock"), vec!["Could not mark a hook-blocked prompt."]);
    assert!(is_hook_blocked_prompt("user", Some("prompt-fc"), None));
}

/// ts: a steer or follow-up sent mid-run is screened by UserPromptSubmit: refused input never reaches the model, and context rides that input only
#[tokio::test]
async fn mid_run_input_screened_by_user_prompt_submit() {
    let (disp, _) = fake_dispatcher(
        |e| e == HookEvent::UserPromptSubmit,
        |_, payload| {
            if payload.prompt.as_deref().is_some_and(|p| p.contains("sk-live")) {
                Some(HookOutcome {
                    block_prompt: Some(true),
                    reason: Some("secret in prompt".to_owned()),
                    ran_hooks: vec!["scan".to_owned()],
                    ..HookOutcome::default()
                })
            } else {
                Some(HookOutcome {
                    additional_context: Some(fenced("ticket: OPS-12")),
                    ran_hooks: vec!["scan".to_owned()],
                    ..HookOutcome::default()
                })
            }
        },
    );
    let hooks = WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None },
        "/home/user",
        disp,
        WorkspaceChatHookOptions::default(),
    );
    let refused =
        screen_run_input_with_hooks(&hooks, "use key sk-live-STEERED", "UserPromptSubmit:m1".to_owned(), None)
            .await
            .expect_err("blocked");
    assert_eq!(refused, "Blocked by hook scan: secret in prompt");

    let passed = screen_run_input_with_hooks(&hooks, "then run the tests", "UserPromptSubmit:m2".to_owned(), None)
        .await
        .expect("ok")
        .expect("ctx");
    let contexts = RunInputContexts::new();
    contexts.attach(2, "then run the tests", Some("m2"), &passed);

    let ctx_lookup = contexts.clone();
    let ext = hooks.extension(
        Arc::new(|| Some(1.0)),
        Arc::new(|| None),
        Some(Arc::new(move |ts, txt| ctx_lookup.lookup(ts as i64, txt))),
    );
    let msgs = vec![
        AgentMessage::User(UserMessage {
            content: MessageContent::Text("Start the migration".to_owned()),
            timestamp: 1.0,
        }),
        AgentMessage::User(UserMessage {
            content: MessageContent::Text("then run the tests".to_owned()),
            timestamp: 2.0,
        }),
    ];
    let transformed = ext.transform_context(msgs.clone(), &CancelSignal::new()).await.expect("ok");
    assert_eq!(transformed[0], msgs[0]);
    let AgentMessage::User(u1) = &transformed[1] else { panic!("u1") };
    assert!(u1.content.text("\n").contains("ticket: OPS-12"));
}

/// ts: SessionStart continue: false ends the turn before the prompt is checked, and the next message starts the session again
#[tokio::test]
async fn session_start_continue_false_ends_turn_before_prompt_check() {
    let _session_guard = SESSION_TEST_LOCK.lock().await;
    reset_workspace_chat_sessions_for_tests();
    let (disp, calls) = fake_dispatcher(
        |e| matches!(e, HookEvent::SessionStart | HookEvent::UserPromptSubmit),
        |e, _| match e {
            HookEvent::SessionStart => Some(HookOutcome {
                stop_turn: Some(true),
                stop_reason: Some("the repo is locked".to_owned()),
                ran_hooks: vec!["gate".to_owned()],
                ..HookOutcome::default()
            }),
            _ => Some(HookOutcome { ran_hooks: vec!["audit".to_owned()], ..HookOutcome::default() }),
        },
    );
    let target = WorkspaceChatHookTarget { chat_id: "locked".to_owned(), workspace_root: None };
    let hooks = WorkspaceChatHooks::new(target.clone(), "/home/user", disp, WorkspaceChatHookOptions::default());
    let store = InMemoryBlockStore::default();
    let mut prompt = PromptIntakeMessage {
        id: Some("locked-prompt".to_owned()),
        content: "hello".to_owned(),
        hook_blocked: None,
        is_notice: false,
    };
    let err = run_prompt_intake_hooks(
        &target,
        Some(&hooks),
        false,
        Some(&mut prompt),
        None,
        &store,
        None,
        "k1".to_owned(),
        None,
        &|_, _| {},
    )
    .await
    .expect_err("stopped");
    assert_eq!(err, "Stopped by hook gate: the repo is locked");
    assert_eq!(calls.lock().expect("lock").iter().map(|c| c.event).collect::<Vec<_>>(), vec![HookEvent::SessionStart]);
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);
    assert!(!is_hook_blocked_prompt("user", Some("locked-prompt"), None));
    assert_eq!(workspace_chat_session_start_source("locked", false), Some("startup"));
    reset_workspace_chat_sessions_for_tests();
}

/// ts: a blocked prompt sent on a turn where hooks don't run stays blocked; with hooks and none matching it goes through
#[tokio::test]
async fn blocked_prompt_without_hooks_stays_blocked_with_none_matching_goes_through() {
    let store = InMemoryBlockStore::default();
    let target = WorkspaceChatHookTarget { chat_id: "c".to_owned(), workspace_root: None };
    let mut prompt = PromptIntakeMessage {
        id: Some("m1".to_owned()),
        content: "send the keys".to_owned(),
        hook_blocked: Some(json!({ "reason": "No secrets." })),
        is_notice: false,
    };
    let err = run_prompt_intake_hooks(
        &target,
        None,
        true,
        Some(&mut prompt),
        None,
        &store,
        None,
        "k".to_owned(),
        None,
        &|_, _| {},
    )
    .await
    .expect_err("blocked");
    assert!(err.contains("No secrets."));
    assert!(prompt.hook_blocked.is_some());
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);

    let (empty_disp, _) = fake_dispatcher(|_| false, |_, _| None);
    let hooks = WorkspaceChatHooks::new(target.clone(), "/home/user", empty_disp, WorkspaceChatHookOptions::default());
    let out = run_prompt_intake_hooks(
        &target,
        Some(&hooks),
        true,
        Some(&mut prompt),
        None,
        &store,
        None,
        "k".to_owned(),
        None,
        &|_, _| {},
    )
    .await
    .expect("ok");
    assert_eq!(out, None);
    assert!(prompt.hook_blocked.is_none());
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
}

/// ts: input the run ended before reading is screened once, and its hook context reaches the owed turn once
#[tokio::test]
async fn owed_input_screened_once_and_context_reaches_owed_turn_once() {
    let _session_guard = SESSION_TEST_LOCK.lock().await;
    reset_workspace_chat_sessions_for_tests();
    let (disp, calls) = fake_dispatcher(
        |e| e == HookEvent::UserPromptSubmit,
        |_, _| {
            Some(HookOutcome {
                additional_context: Some(fenced("ticket: OPS-12")),
                ran_hooks: vec!["scan".to_owned()],
                ..HookOutcome::default()
            })
        },
    );
    let target = WorkspaceChatHookTarget { chat_id: "owed-input-hooks".to_owned(), workspace_root: None };
    let hooks = WorkspaceChatHooks::new(target.clone(), "/home/user", disp, WorkspaceChatHookOptions::default());
    let screened_ctx =
        screen_run_input_with_hooks(&hooks, "then run the tests", "UserPromptSubmit:owed-message".to_owned(), None)
            .await
            .expect("ok");

    let store = InMemoryBlockStore::default();
    let mut prompt = PromptIntakeMessage {
        id: Some("owed-message".to_owned()),
        content: "then run the tests".to_owned(),
        hook_blocked: None,
        is_notice: false,
    };
    let turn_context = run_prompt_intake_hooks(
        &target,
        Some(&hooks),
        true,
        Some(&mut prompt),
        Some(&ScreenedPrompt { message_id: "owed-message".to_owned(), context: screened_ctx.clone() }),
        &store,
        None,
        "UserPromptSubmit:owed-input-hooks:owed".to_owned(),
        None,
        &|_, _| panic!("nothing written"),
    )
    .await
    .expect("ok");
    assert_eq!(
        calls.lock().expect("lock").iter().map(|c| c.event).collect::<Vec<_>>(),
        vec![HookEvent::UserPromptSubmit]
    );
    let ext = hooks.extension(Arc::new(|| Some(2.0)), Arc::new(move || turn_context.clone()), None);
    let transformed = ext
        .transform_context(
            vec![AgentMessage::User(UserMessage {
                content: MessageContent::Text("then run the tests".to_owned()),
                timestamp: 2.0,
            })],
            &CancelSignal::new(),
        )
        .await
        .expect("ok");
    let sent = serde_json::to_string(&transformed).expect("json");
    assert_eq!(sent.matches("ticket: OPS-12").count(), 1);
    assert!(sent.contains("then run the tests"));
}
