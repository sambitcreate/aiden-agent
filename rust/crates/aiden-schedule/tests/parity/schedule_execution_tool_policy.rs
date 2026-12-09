//! port-of: main/services/schedule-execution-tool-policy.test.ts
//!
//! Covers all 11 test cases of `main/services/schedule-execution-tool-policy.test.ts`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_schedule::execution_policy::{
    APPROVAL_TOOL_NAMES, AnalyticsEvent, ExecutionAppendedMessage, ExecutionChatRecord, GenerationFinish,
    GenerationOptions, GenerationParams, SCHEDULE_TOOL_NAME, ScheduleExecution, ScheduleExecutionPorts,
};
use aiden_schedule::types::{ScheduledRunResult, ScheduledTask, ScheduledTaskMode, ScheduledTaskPermission};
use async_trait::async_trait;

const FINGERPRINT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn sample_task() -> ScheduledTask {
    ScheduledTask {
        id: "task-1".into(),
        name: "Morning brief".into(),
        enabled: true,
        mode: ScheduledTaskMode::Llm,
        cron: "0 9 * * *".into(),
        timezone: "UTC".into(),
        permission: ScheduledTaskPermission::ReadOnly,
        notify: false,
        prompt: Some("Summarize my inbox.".into()),
        provider_id: Some("provider-1".into()),
        model: Some("model-1".into()),
        created_at: 1,
        updated_at: 1,
        ..ScheduledTask::default()
    }
}

type DuringRunHook = Box<dyn Fn(&mut ExecutionChatRecord) + Send + Sync>;

struct MockPorts {
    web_search: Mutex<Result<bool, String>>,
    availability_reads: AtomicUsize,
    finish: Mutex<GenerationFinish>,
    chats: Mutex<HashMap<String, ExecutionChatRecord>>,
    started: Mutex<Vec<(GenerationParams, GenerationOptions)>>,
    appended: Mutex<Vec<ExecutionAppendedMessage>>,
    analytics: Mutex<Vec<AnalyticsEvent>>,
    during_run: Option<DuringRunHook>,
}

impl MockPorts {
    fn new(web_search: Result<bool, String>, finish: GenerationFinish) -> Self {
        Self {
            web_search: Mutex::new(web_search),
            availability_reads: AtomicUsize::new(0),
            finish: Mutex::new(finish),
            chats: Mutex::new(HashMap::new()),
            started: Mutex::new(Vec::new()),
            appended: Mutex::new(Vec::new()),
            analytics: Mutex::new(Vec::new()),
            during_run: None,
        }
    }
}

#[async_trait]
impl ScheduleExecutionPorts for MockPorts {
    async fn web_search_ready(&self) -> Result<bool, String> {
        self.availability_reads.fetch_add(1, Ordering::SeqCst);
        self.web_search.lock().unwrap().clone()
    }
    async fn get_chat(&self, chat_id: &str) -> Option<ExecutionChatRecord> {
        self.chats.lock().unwrap().get(chat_id).cloned()
    }
    async fn ensure_own_chat(&self, _task: &ScheduledTask) -> Result<String, String> {
        Ok("chat-1".into())
    }
    async fn append_message(&self, msg: ExecutionAppendedMessage) -> Result<(), String> {
        let mut chats = self.chats.lock().unwrap();
        if let Some(chat) = chats.get_mut(&msg.chat_id) {
            if let Some(p) = &msg.meta.provider_id {
                chat.provider_id = Some(p.clone());
            }
            if let Some(m) = &msg.meta.model {
                chat.model = Some(m.clone());
            }
        }
        drop(chats);
        self.appended.lock().unwrap().push(msg);
        Ok(())
    }
    async fn start_generation(
        &self,
        params: GenerationParams,
        options: GenerationOptions,
    ) -> Result<GenerationFinish, String> {
        let chat_id = params.chat_id.clone();
        self.started.lock().unwrap().push((params, options));
        if let (Some(cid), Some(hook)) = (chat_id, &self.during_run)
            && let Some(chat) = self.chats.lock().unwrap().get_mut(&cid)
        {
            hook(chat);
        }
        Ok(self.finish.lock().unwrap().clone())
    }
    fn emit_analytics(&self, event: AnalyticsEvent) {
        self.analytics.lock().unwrap().push(event);
    }
}

fn done_ok() -> GenerationFinish {
    GenerationFinish::Done { content: "Done.".into(), cancelled_by_user_stop: false }
}

/// ts: a scheduled run never re-offers scheduling, Computer Use or subagents
#[tokio::test]
async fn scheduled_run_never_reoffers_scheduling_computer_use_or_subagents() {
    let ports = Arc::new(MockPorts::new(Ok(false), done_ok()));
    let exec = ScheduleExecution::new(ports.clone());
    let mut t = sample_task();
    t.permission = ScheduledTaskPermission::Full;
    t.mcp_server_ids = Some(vec![]);
    let run = exec.run(&t).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Success);
    let (_, opts) = &ports.started.lock().unwrap()[0];
    assert!(opts.exclude_tool_names.contains(SCHEDULE_TOOL_NAME));
    assert!(opts.exclude_tool_names.contains("web_search"));
    assert!(!opts.allow_computer_use);
    assert!(!opts.allow_subagents);
    assert!(!opts.allow_mcp_tools);
    assert_eq!(ports.availability_reads.load(Ordering::SeqCst), 0);
}

/// ts: a read-only scheduled run withholds every approval-gated tool
#[tokio::test]
async fn read_only_scheduled_run_withholds_every_approval_gated_tool() {
    let ports = Arc::new(MockPorts::new(Ok(false), done_ok()));
    let exec = ScheduleExecution::new(ports.clone());
    let mut t = sample_task();
    t.permission = ScheduledTaskPermission::ReadOnly;
    t.mcp_server_ids = Some(vec!["server-a".into()]);
    exec.run(&t).await.unwrap();
    let (_, opts) = &ports.started.lock().unwrap()[0];
    for name in APPROVAL_TOOL_NAMES {
        assert!(opts.exclude_tool_names.contains(*name), "{name}");
    }
    assert!(!opts.allow_mcp_tools);
}

/// ts: a scheduled run reaches exactly its approved MCP servers
#[tokio::test]
async fn scheduled_run_reaches_exactly_its_approved_mcp_servers() {
    let ports = Arc::new(MockPorts::new(Ok(false), done_ok()));
    let exec = ScheduleExecution::new(ports.clone());
    let mut t = sample_task();
    t.permission = ScheduledTaskPermission::Full;
    t.mcp_server_ids = Some(vec!["server-a".into()]);
    exec.run(&t).await.unwrap();
    let (_, opts) = &ports.started.lock().unwrap()[0];
    assert!(opts.allow_mcp_tools);
    assert_eq!(opts.mcp_server_ids, vec!["server-a".to_string()]);
    for name in APPROVAL_TOOL_NAMES {
        assert!(!opts.exclude_tool_names.contains(*name), "{name}");
    }
}

/// ts: a granted web search is offered only while the service is ready
#[tokio::test]
async fn granted_web_search_is_offered_only_while_service_is_ready() {
    let ready_ports = Arc::new(MockPorts::new(Ok(true), done_ok()));
    let exec = ScheduleExecution::new(ready_ports.clone());
    let mut t = sample_task();
    t.web_search_enabled = true;
    exec.run(&t).await.unwrap();
    assert!(!ready_ports.started.lock().unwrap()[0].1.exclude_tool_names.contains("web_search"));

    let fail_ports = Arc::new(MockPorts::new(Err("settings unreadable".into()), done_ok()));
    let exec2 = ScheduleExecution::new(fail_ports.clone());
    exec2.run(&t).await.unwrap();
    assert!(fail_ports.started.lock().unwrap()[0].1.exclude_tool_names.contains("web_search"));
}

/// ts: an unattended Assistant run carries its approved provider fingerprint into generation
#[tokio::test]
async fn unattended_assistant_run_carries_provider_fingerprint() {
    let ports = Arc::new(MockPorts::new(Ok(false), done_ok()));
    let exec = ScheduleExecution::new(ports.clone());
    let mut t = sample_task();
    t.execution_profile = Some("assistant".into());
    t.permission = ScheduledTaskPermission::ReadOnly;
    t.mcp_server_ids = Some(vec![]);
    t.provider_fingerprint = Some(FINGERPRINT.into());
    exec.run(&t).await.unwrap();
    let (params, opts) = &ports.started.lock().unwrap()[0];
    assert_eq!(params.mode.as_deref(), Some("assistant-unattended"));
    assert_eq!(opts.provider_fingerprint.as_deref(), Some(FINGERPRINT));
}

/// ts: a run stopped by a permission counts as failed
#[tokio::test]
async fn run_stopped_by_permission_counts_as_failed() {
    let ports = Arc::new(MockPorts::new(
        Ok(false),
        GenerationFinish::Error { message: "Blocked: this tool is read-only.".into() },
    ));
    let exec = ScheduleExecution::new(ports.clone());
    let run = exec.run(&sample_task()).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Blocked);
    let results: Vec<Option<String>> = ports
        .analytics
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.event == "scheduled_task_ran")
        .map(|e| e.result.clone())
        .collect();
    assert_eq!(results, vec![Some("failed".to_string())]);
}

/// ts: a scheduled run the person stops with the chat's Stop button is recorded as stopped, not as a failure
#[tokio::test]
async fn run_stopped_by_user_stop_is_recorded_as_stopped_not_failure() {
    let ports = Arc::new(MockPorts::new(
        Ok(false),
        GenerationFinish::Done { content: "Half an answ".into(), cancelled_by_user_stop: true },
    ));
    let exec = ScheduleExecution::new(ports.clone());
    let mut t = sample_task();
    t.permission = ScheduledTaskPermission::Full;
    t.mcp_server_ids = Some(vec![]);
    let run = exec.run(&t).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Blocked);
    assert_eq!(run.cancelled, Some(true));
    assert_eq!(run.output, "Half an answ");
    assert!(ports.analytics.lock().unwrap().iter().all(|e| e.event != "scheduled_task_ran"));

    let ports2 = Arc::new(MockPorts::new(Ok(false), done_ok()));
    let exec2 = ScheduleExecution::new(ports2);
    let done = exec2.run(&t).await.unwrap();
    assert_eq!(done.result, ScheduledRunResult::Success);
    assert_eq!(done.cancelled, None);
}

/// ts: a scheduled run counts its one generated message as coming from the schedule
#[tokio::test]
async fn scheduled_run_counts_generated_message_as_schedule_origin() {
    let ports = Arc::new(MockPorts::new(Ok(false), done_ok()));
    let exec = ScheduleExecution::new(ports.clone());
    let mut t = sample_task();
    t.permission = ScheduledTaskPermission::Full;
    t.mcp_server_ids = Some(vec![]);
    exec.run(&t).await.unwrap();
    let origins: Vec<Option<String>> = ports
        .analytics
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.event == "chat_message_sent")
        .map(|e| e.origin.clone())
        .collect();
    assert_eq!(origins, vec![Some("schedule".to_string())]);
}

/// ts: a task made in a chat runs there under the task's own policy, its prompt saved as a notice
#[tokio::test]
async fn task_made_in_chat_runs_under_own_policy_with_prompt_saved_as_notice() {
    let ports = Arc::new(MockPorts::new(Ok(false), done_ok()));
    ports.chats.lock().unwrap().insert(
        "chat-origin".into(),
        ExecutionChatRecord {
            id: "chat-origin".into(),
            workspace_id: Some("workspace-1".into()),
            provider_id: None,
            model: None,
        },
    );
    let exec = ScheduleExecution::new(ports.clone());
    let mut t = sample_task();
    t.permission = ScheduledTaskPermission::ReadOnly;
    t.mcp_server_ids = Some(vec![]);
    t.workspace_id = Some("workspace-1".into());
    t.origin_chat_id = Some("chat-origin".into());
    exec.run(&t).await.unwrap();
    let (params, opts) = &ports.started.lock().unwrap()[0];
    assert_eq!(params.chat_id.as_deref(), Some("chat-origin"));
    for name in APPROVAL_TOOL_NAMES {
        assert!(opts.exclude_tool_names.contains(*name));
    }
    assert!(!opts.allow_mcp_tools);
    assert!(opts.exclude_tool_names.contains(SCHEDULE_TOOL_NAME));
    let appended = ports.appended.lock().unwrap();
    let prompt = appended.iter().find(|m| m.role == "user").unwrap();
    assert_eq!(prompt.chat_id, "chat-origin");
    assert_eq!(prompt.notice.as_ref().map(|n| n.source.as_str()), Some("schedule"));
    assert!(prompt.content.contains("Summarize my inbox."));
}

/// ts: a task run in its chat saves its prompt and answer there, and the stored chat keeps the person's model
#[tokio::test]
async fn task_run_in_chat_saves_prompt_and_answer_and_chat_keeps_persons_model() {
    let ports = Arc::new(MockPorts::new(Ok(false), done_ok()));
    ports.chats.lock().unwrap().insert(
        "chosen".into(),
        ExecutionChatRecord {
            id: "chosen".into(),
            workspace_id: Some("workspace-1".into()),
            provider_id: Some("chat-provider".into()),
            model: Some("chat-model".into()),
        },
    );
    ports.chats.lock().unwrap().insert(
        "unset".into(),
        ExecutionChatRecord {
            id: "unset".into(),
            workspace_id: Some("workspace-1".into()),
            provider_id: None,
            model: None,
        },
    );
    let exec = ScheduleExecution::new(ports.clone());
    for cid in ["chosen", "unset"] {
        let mut t = sample_task();
        t.id = format!("task-{cid}");
        t.workspace_id = Some("workspace-1".into());
        t.origin_chat_id = Some(cid.into());
        exec.run(&t).await.unwrap();
    }
    let chats = ports.chats.lock().unwrap();
    let chosen = chats.get("chosen").unwrap();
    assert_eq!(chosen.provider_id.as_deref(), Some("chat-provider"));
    assert_eq!(chosen.model.as_deref(), Some("chat-model"));
    let unset = chats.get("unset").unwrap();
    assert_eq!(unset.provider_id, None);
    assert_eq!(unset.model, None);
    let appended = ports.appended.lock().unwrap();
    let assistant = appended.iter().find(|m| m.chat_id == "chosen" && m.role == "assistant").unwrap();
    assert_eq!(assistant.content, "Done.");
    assert_eq!(assistant.model.as_deref(), Some("model-1"));
}

/// ts: a task answering in a chat with another model leaves the chat on its own model
#[tokio::test]
async fn task_answering_in_chat_with_another_model_leaves_chat_model_and_mid_run_pick_wins() {
    let mut mock = MockPorts::new(Ok(false), done_ok());
    mock.during_run = Some(Box::new(|chat| {
        chat.provider_id = Some("picked-provider".into());
        chat.model = Some("picked-model".into());
    }));
    let ports = Arc::new(mock);
    ports.chats.lock().unwrap().insert(
        "chat-picked".into(),
        ExecutionChatRecord {
            id: "chat-picked".into(),
            workspace_id: Some("workspace-1".into()),
            provider_id: Some("chat-provider".into()),
            model: Some("chat-model".into()),
        },
    );
    let exec = ScheduleExecution::new(ports.clone());
    let mut t = sample_task();
    t.workspace_id = Some("workspace-1".into());
    t.origin_chat_id = Some("chat-picked".into());
    exec.run(&t).await.unwrap();
    let (_, opts) = &ports.started.lock().unwrap()[0];
    assert!(opts.keep_chat_model);
    let chats = ports.chats.lock().unwrap();
    let picked = chats.get("chat-picked").unwrap();
    assert_eq!(picked.provider_id.as_deref(), Some("picked-provider"));
    assert_eq!(picked.model.as_deref(), Some("picked-model"));
}
