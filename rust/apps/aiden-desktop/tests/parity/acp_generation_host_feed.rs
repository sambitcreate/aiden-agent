//! port-of: main/services/acp/generation-host.test.ts
//!
//! The two cases that render the finished timeline through the activity feed
//! (`renderToStaticMarkup(createElement(ActivityFeed, { timeline }))`): here the feed is the real
//! `aiden_feature_transcript::activity_feed` view over its `FeedModel`, mounted headless, so the
//! header's issue count and each row's words are read from what the desktop draws. The rest of
//! the file's cases live in `crates/aiden-acp/tests/parity/generation_host.rs`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_acp::client_files::AcpRootIdentity;
use aiden_acp::generation_host::{
    AcpGenerationHost, AcpGenerationHostOptions, GenerationApprovalPort, GenerationApprovalPrompt,
    GenerationApprovalScope, GenerationTimelinePort, GenerationToolApprovalOutcome, create_acp_generation_host,
};
use aiden_acp::harness::AcpHostPermission;
use aiden_acp::host::{
    AcpActivityTerminalStatus, AcpApprovalKind, AcpApprovalOutcome, AcpApprovalRequest, AcpTurnHost,
};
use aiden_feature_transcript::TranscriptHost;
use aiden_feature_transcript::activity_feed::{self, FeedModel};
use aiden_feature_transcript::fakes::FakeHost;
use aiden_generation_core::timeline::GenerationTimelineProjector;
use aiden_json::{Object as Map, Value, json};
use aiden_protocol::GenerationTimeline;
use aiden_rune_test::Harness;
use aiden_transcript_core::steps::activity_issue_count;
use aiden_transcript_core::work_details::WorkDetailsMode;
use async_trait::async_trait;
use rune::{Cx, El};
use tokio_util::sync::CancellationToken;

struct FixedApprovals(GenerationToolApprovalOutcome);

#[async_trait]
impl GenerationApprovalPort for FixedApprovals {
    async fn request_approval(
        &self,
        _prompt: GenerationApprovalPrompt,
        _cancel: CancellationToken,
    ) -> GenerationToolApprovalOutcome {
        self.0
    }

    fn take_approval_scope(&self, _stream_id: &str, _public_tool_call_id: &str) -> Option<GenerationApprovalScope> {
        None
    }
}

fn setup(
    outcome: GenerationToolApprovalOutcome,
    stopped_by_user: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
) -> (Arc<AcpGenerationHost>, Arc<Mutex<GenerationTimelineProjector>>) {
    let clock = Arc::new(AtomicU64::new(1_000));
    let projector = Arc::new(Mutex::new(GenerationTimelineProjector::new(
        "stream-1",
        Box::new(|_| {}),
        Box::new(move || clock.fetch_add(1, Ordering::SeqCst) as f64),
    )));
    let host = create_acp_generation_host(AcpGenerationHostOptions {
        chat_id: "chat-1".into(),
        stream_id: "stream-1".into(),
        label: "Google Antigravity".into(),
        folder_path: Some("/work/project".into()),
        folder_identity: Some(AcpRootIdentity { path: "/work/project".into(), device: "1".into(), inode: "2".into() }),
        scratch_dir: "/scratch".into(),
        permission: Arc::new(|| AcpHostPermission::Ask),
        timeline: Arc::clone(&projector) as Arc<dyn GenerationTimelinePort>,
        stopped_by_user,
        approvals: Arc::new(FixedApprovals(outcome)),
        questions: None,
        on_file_write: None,
        clock: None,
    });
    (host, projector)
}

fn args(key: &str, value: &str) -> Map {
    let mut map = Map::new();
    map.insert(key, json!(value));
    map
}

/// `[toolName, status, stoppedByUser]` of every tool step.
fn tool_rows(timeline: &Value) -> Vec<(String, String, Option<bool>)> {
    timeline
        .get("steps")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter(|step| step.get("kind").and_then(Value::as_str) == Some("tool"))
        .map(|step| {
            (
                step.get("toolName").and_then(Value::as_str).unwrap_or_default().to_owned(),
                step.get("status").and_then(Value::as_str).unwrap_or_default().to_owned(),
                step.get("stoppedByUser").and_then(Value::as_bool),
            )
        })
        .collect()
}

fn row(tool: &str, status: &str, stopped: Option<bool>) -> (String, String, Option<bool>) {
    (tool.to_owned(), status.to_owned(), stopped)
}

struct Feed {
    host: FakeHost,
    timeline: GenerationTimeline,
}

aiden_feature_transcript::delegate_transcript_host!(Feed, host);

fn view(s: &Feed, _: &mut Cx<Feed>) -> El {
    let model = FeedModel::new(Some(&s.timeline), WorkDetailsMode::Standard, false, None).expect("feed");
    rune::col().w(700.0).child(activity_feed::view::<Feed>("feed", &model, false, &s.host.markdown_theme()))
}

/// `renderToStaticMarkup(createElement(ActivityFeed, { timeline }))`: every label and text the
/// mounted feed draws, in order.
fn markup(timeline: GenerationTimeline) -> String {
    let h = Harness::mount(Feed { host: FakeHost::default(), timeline }, view, (800.0, 1200.0), false);
    h.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .flat_map(|e| [e.label.clone(), e.text.clone()])
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
}

fn request(tool_call_id: &str, kind: AcpApprovalKind, title: &str) -> AcpApprovalRequest {
    AcpApprovalRequest {
        tool_call_id: tool_call_id.into(),
        activity_id: None,
        kind,
        file_change: None,
        title: title.into(),
        paths: Vec::new(),
        warning: None,
        offers_always: false,
    }
}

/// ts: an agent permission cancelled on detach stays an issue after a later Stop
#[test]
fn an_agent_permission_cancelled_on_detach_stays_an_issue_after_a_later_stop() {
    let (host, projector) = setup(GenerationToolApprovalOutcome::Allowed, None);
    host.activity_started("acp:s:1", "edit_file", args("path", "src/app.ts"));
    host.activity_finished("acp:s:1", AcpActivityTerminalStatus::Cancelled, None);
    host.activity_started("acp:s:2", "run_command", args("command", "npm test"));
    host.activity_running("acp:s:2");
    let final_snap = projector.lock().unwrap().finish("cancelled", Some("user_stop"));

    assert_eq!(
        tool_rows(&final_snap),
        vec![row("edit_file", "cancelled", None), row("run_command", "cancelled", Some(true))]
    );
    let typed: GenerationTimeline = aiden_json::from_value(final_snap).expect("typed GenerationTimeline");
    assert_eq!(activity_issue_count(&typed), 1);
    let text = markup(typed);
    assert!(text.lines().any(|line| line == "1 issue"), "{text}");
    assert!(text.contains("Edit file cancelled"), "{text}");
    assert!(text.contains("Run command stopped"), "{text}");
}

/// ts: an agent permission cancelled by Stop reads as stopped, while one cancelled on detach stays an issue
#[tokio::test]
async fn an_agent_permission_cancelled_by_stop_reads_as_stopped_while_one_cancelled_on_detach_stays_an_issue() {
    let stopping = Arc::new(AtomicBool::new(false));
    let stopping_cb = Arc::clone(&stopping);
    let (host, projector) =
        setup(GenerationToolApprovalOutcome::Cancelled, Some(Arc::new(move || stopping_cb.load(Ordering::SeqCst))));
    host.activity_started("acp:s:1", "edit_file", args("path", "src/app.ts"));
    let first = host
        .request_approval(request("acp:s:1", AcpApprovalKind::FileChange, "Edit"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(first, AcpApprovalOutcome::Cancelled);
    host.activity_finished("acp:s:1", AcpActivityTerminalStatus::Cancelled, None);
    host.activity_started("acp:s:2", "run_command", args("command", "npm test"));
    stopping.store(true, Ordering::SeqCst);
    let second = host
        .request_approval(request("acp:s:2", AcpApprovalKind::Command, "npm test"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(second, AcpApprovalOutcome::Cancelled);
    host.activity_finished("acp:s:2", AcpActivityTerminalStatus::Cancelled, None);
    host.activity_started("acp:s:3", "delete_file", args("path", "old.ts"));
    host.activity_finished("acp:s:3", AcpActivityTerminalStatus::Blocked, None);
    let final_snap = projector.lock().unwrap().finish("cancelled", Some("user_stop"));

    assert_eq!(
        tool_rows(&final_snap),
        vec![
            row("edit_file", "cancelled", None),
            row("run_command", "cancelled", Some(true)),
            row("delete_file", "blocked", None),
        ]
    );
    let typed: GenerationTimeline = aiden_json::from_value(final_snap).expect("typed GenerationTimeline");
    let text = markup(typed);
    assert!(text.contains("Edit file cancelled"), "{text}");
    assert!(text.contains("Run command stopped"), "{text}");
}
