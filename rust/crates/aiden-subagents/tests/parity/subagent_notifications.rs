//! port-of: main/services/subagents/subagent-notifications.test.ts
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_subagents::notifications::{
    SubagentNotificationDependencies, SubagentNotificationPayload, SubagentNotificationService, SubagentOsNotification,
    build_subagent_deep_link_path, build_subagent_notification_payload,
};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshotV2, SubagentRunStateV2,
};

fn background_snapshot() -> SubagentRunSnapshotV2 {
    SubagentRunSnapshotV2 {
        version: 2,
        run_id: "run-bg-1".to_owned(),
        group_id: "group-1".to_owned(),
        generation_id: "gen-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        child_id: "child-1".to_owned(),
        depth: 1,
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        authority_revision: 1,
        role: SubagentRole::Scout,
        label: "Audit auth middleware".to_owned(),
        task_preview: "Check auth middleware".to_owned(),
        state: SubagentRunStateV2::NeedsAttention,
        activity: Some("Waiting for approval".to_owned()),
        revision: 3,
        started_at: 1_000,
        updated_at: 2_000,
        finished_at: None,
        model_id: "model-1".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 1,
        tools: 2,
        tokens: 500,
        milestones: None,
        projection_notices: None,
        latest_text: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        parent_run_id: None,
        retry_of_run_id: None,
        worktree_summary: None,
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        usage: None,
        workflow: None,
        can_resume_workflow: None,
    }
}

/// ts: buildSubagentNotificationPayload emits only sanitized single-line label and fixed state phrase
#[test]
fn build_subagent_notification_payload_emits_only_sanitized_single_line_label_and_fixed_state_phrase() {
    let mut dirty = background_snapshot();
    dirty.state = SubagentRunStateV2::NeedsAttention;
    dirty.label = "Check /Users/alice/secret\nwith sk-1234567890abcdef1234567890abcdef".to_owned();
    dirty.error = Some("Raw secret sk-should-never-appear /private/var/secret".to_owned());
    dirty.terminal_markdown = Some("Sensitive report body".to_owned());

    let needs_attention = build_subagent_notification_payload(&dirty).expect("payload");
    assert_eq!(needs_attention.body, "Needs your input");
    assert!(!needs_attention.title.contains('\n') && !needs_attention.title.contains('\r'));
    assert!(!needs_attention.title.contains("sk-1234567890abcdef1234567890abcdef"));
    assert!(!needs_attention.body.contains("Raw secret"));
    assert!(!needs_attention.body.contains("Sensitive report"));

    let mut failed = background_snapshot();
    failed.state = SubagentRunStateV2::Failed;
    failed.finished_at = Some(3_000);
    assert_eq!(
        build_subagent_notification_payload(&failed),
        Some(SubagentNotificationPayload {
            title: "Audit auth middleware".to_owned(),
            body: "Stopped with an error".to_owned(),
        })
    );

    let mut timed_out = background_snapshot();
    timed_out.state = SubagentRunStateV2::TimedOut;
    timed_out.finished_at = Some(3_000);
    assert_eq!(
        build_subagent_notification_payload(&timed_out),
        Some(SubagentNotificationPayload { title: "Audit auth middleware".to_owned(), body: "Timed out".to_owned() })
    );

    let mut fg = background_snapshot();
    fg.execution = SubagentExecutionModeV2::Foreground;
    assert!(build_subagent_notification_payload(&fg).is_none());

    let mut running = background_snapshot();
    running.state = SubagentRunStateV2::Running;
    assert!(build_subagent_notification_payload(&running).is_none());

    let mut completed = background_snapshot();
    completed.state = SubagentRunStateV2::Completed;
    completed.finished_at = Some(3_000);
    assert!(build_subagent_notification_payload(&completed).is_none());

    let mut stopped = background_snapshot();
    stopped.state = SubagentRunStateV2::Stopped;
    stopped.finished_at = Some(3_000);
    assert!(build_subagent_notification_payload(&stopped).is_none());
}

/// ts: buildSubagentDeepLinkPath validates both chatId and runId strictly
#[test]
fn build_subagent_deep_link_path_validates_both_chat_id_and_run_id_strictly() {
    assert_eq!(
        build_subagent_deep_link_path("chat-1", "run-bg-1").as_deref(),
        Some("/chat/chat-1?subagentRunId=run-bg-1")
    );
    assert!(build_subagent_deep_link_path("../escape", "run-bg-1").is_none());
    assert!(build_subagent_deep_link_path("chat-1", "run/escape").is_none());
    assert!(build_subagent_deep_link_path("", "run-bg-1").is_none());
}

struct FakeNotification {
    payload: SubagentNotificationPayload,
    click_cb: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    shown: Arc<Mutex<Vec<(SubagentNotificationPayload, Arc<FakeNotification>)>>>,
    self_ref: Mutex<Option<Arc<FakeNotification>>>,
}

impl FakeNotification {
    fn trigger_click(&self) {
        if let Some(ref cb) = *self.click_cb.lock().unwrap() {
            cb();
        }
    }
}

impl SubagentOsNotification for FakeNotification {
    fn on_click(&self, handler: Box<dyn Fn() + Send + Sync>) {
        *self.click_cb.lock().unwrap() = Some(handler);
    }
    fn show(&self) -> Result<(), String> {
        let arc = self.self_ref.lock().unwrap().clone().expect("self ref");
        self.shown.lock().unwrap().push((self.payload.clone(), arc));
        Ok(())
    }
}

struct TestNotificationDeps {
    focused: Arc<AtomicBool>,
    existing_chats: Arc<Mutex<HashSet<String>>>,
    shown: Arc<Mutex<Vec<(SubagentNotificationPayload, Arc<FakeNotification>)>>>,
    opened: Arc<Mutex<Vec<String>>>,
}

impl SubagentNotificationDependencies for TestNotificationDeps {
    fn is_supported(&self) -> bool {
        true
    }
    fn is_app_focused(&self) -> bool {
        self.focused.load(Ordering::SeqCst)
    }
    fn chat_exists(&self, chat_id: String) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send>> {
        let exists = self.existing_chats.lock().unwrap().contains(&chat_id);
        Box::pin(async move { Ok(exists) })
    }
    fn create(&self, payload: SubagentNotificationPayload) -> Result<Arc<dyn SubagentOsNotification>, String> {
        let notif = Arc::new(FakeNotification {
            payload,
            click_cb: Mutex::new(None),
            shown: Arc::clone(&self.shown),
            self_ref: Mutex::new(None),
        });
        *notif.self_ref.lock().unwrap() = Some(Arc::clone(&notif));
        Ok(notif)
    }
    fn open_path(&self, path: String) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> {
        let opened = Arc::clone(&self.opened);
        Box::pin(async move {
            opened.lock().unwrap().push(path);
            Ok(())
        })
    }
}

/// ts: createSubagentNotificationService fires only when unfocused, dedupes revisions, and verifies chat existence on click
#[tokio::test]
async fn create_subagent_notification_service_fires_only_when_unfocused_dedupes_revisions_and_verifies_chat_existence_on_click()
 {
    let focused = Arc::new(AtomicBool::new(true));
    let existing_chats = Arc::new(Mutex::new(HashSet::from(["chat-1".to_owned()])));
    let shown = Arc::new(Mutex::new(Vec::new()));
    let opened = Arc::new(Mutex::new(Vec::new()));

    let service = SubagentNotificationService::new(Arc::new(TestNotificationDeps {
        focused: Arc::clone(&focused),
        existing_chats: Arc::clone(&existing_chats),
        shown: Arc::clone(&shown),
        opened: Arc::clone(&opened),
    }));

    assert!(!service.notify(&background_snapshot()));
    assert_eq!(shown.lock().unwrap().len(), 0);

    focused.store(false, Ordering::SeqCst);
    assert!(service.notify(&background_snapshot()));
    assert!(!service.notify(&background_snapshot()));
    assert_eq!(shown.lock().unwrap().len(), 1);
    assert_eq!(shown.lock().unwrap()[0].0.body, "Needs your input");

    shown.lock().unwrap()[0].1.trigger_click();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(*opened.lock().unwrap(), vec!["/chat/chat-1?subagentRunId=run-bg-1".to_owned()]);

    existing_chats.lock().unwrap().clear();
    let mut rev4 = background_snapshot();
    rev4.revision = 4;
    rev4.state = SubagentRunStateV2::Failed;
    rev4.finished_at = Some(4_000);
    assert!(service.notify(&rev4));
    assert_eq!(shown.lock().unwrap().len(), 2);
    shown.lock().unwrap()[1].1.trigger_click();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(*opened.lock().unwrap(), vec!["/chat/chat-1?subagentRunId=run-bg-1".to_owned()]);
}
