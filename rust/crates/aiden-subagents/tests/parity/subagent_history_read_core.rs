//! port-of: main/services/subagents/subagent-history-read-core.test.ts
//! Parity tests for `main/services/subagents/subagent-history-read-core.test.ts`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_subagents::control_ipc::RendererDocumentOwner;
use aiden_subagents::history_read::{
    BoxHistoryFut, HistoryChatMessage, HistoryChatMessageSubagents, HistoryChatRecord, SubagentHistoryReadDeps,
    TrackedSubagentRunRef, parse_subagent_history_request_ids, read_subagent_history_detail_for_owner,
    read_subagent_history_for_owner,
};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentEffectActivityV1, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshot,
    SubagentRunSnapshotV1, SubagentRunSnapshotV2, SubagentRunState, SubagentRunStateV2, SubagentTranscriptEntry,
    SubagentTranscriptV1,
};
use base64::Engine;
use tokio::sync::oneshot;

fn encode_base32(value: &str) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut bits: u32 = 0;
    let mut bit_count: u32 = 0;
    let mut encoded = String::new();
    for &byte in value.as_bytes() {
        bits = (bits << 8) | u32::from(byte);
        bit_count += 8;
        while bit_count >= 5 {
            bit_count -= 5;
            encoded.push(ALPHABET[((bits >> bit_count) & 31) as usize] as char);
            bits &= (1 << bit_count) - 1;
        }
    }
    if bit_count > 0 {
        encoded.push(ALPHABET[((bits << (5 - bit_count)) & 31) as usize] as char);
    }
    encoded
}

fn split_encoding(value: &str) -> String {
    value.as_bytes().chunks(4).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join(".")
}

struct FakeOwner {
    destroyed: AtomicBool,
    subscribed: AtomicBool,
    removed: Arc<AtomicBool>,
    listeners: Mutex<Vec<Box<dyn Fn() + Send + Sync>>>,
}

impl FakeOwner {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            destroyed: AtomicBool::new(false),
            subscribed: AtomicBool::new(false),
            removed: Arc::new(AtomicBool::new(false)),
            listeners: Mutex::new(Vec::new()),
        })
    }

    fn invalidate(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
        let list = std::mem::take(&mut *self.listeners.lock().unwrap());
        for f in list {
            f();
        }
    }

    fn is_subscribed(&self) -> bool {
        self.subscribed.load(Ordering::SeqCst)
    }

    fn is_removed(&self) -> bool {
        self.removed.load(Ordering::SeqCst)
    }
}

impl RendererDocumentOwner for FakeOwner {
    fn document_id(&self) -> &str {
        "1:1:document"
    }
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        self.subscribed.store(true, Ordering::SeqCst);
        self.listeners.lock().unwrap().push(listener);
        let removed = Arc::clone(&self.removed);
        Box::new(move || {
            removed.store(true, Ordering::SeqCst);
        })
    }
}

fn sample_snapshot_v1() -> SubagentRunSnapshotV1 {
    SubagentRunSnapshotV1 {
        version: 1,
        run_id: "run-1".to_owned(),
        group_id: "generation-1:group-1".to_owned(),
        generation_id: "generation-1".to_owned(),
        child_id: "child-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        revision: 1,
        role: SubagentRole::Reviewer,
        label: "Review".to_owned(),
        task_preview: "Review the workspace.".to_owned(),
        state: SubagentRunState::Completed,
        started_at: 1,
        updated_at: 2,
        finished_at: Some(2),
        model_id: "test-model".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 1,
        tools: 0,
        tokens: 1,
        activity: None,
        latest_text: None,
        milestones: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        projection_notices: None,
    }
}

fn sample_chat() -> HistoryChatRecord {
    HistoryChatRecord {
        id: "chat-1".to_owned(),
        workspace_id: Some("workspace-1".to_owned()),
        messages: vec![HistoryChatMessage {
            role: "assistant".to_owned(),
            subagents: Some(HistoryChatMessageSubagents {
                generation_id: "generation-1".to_owned(),
                run_ids: vec!["run-1".to_owned()],
            }),
        }],
    }
}

struct TestDeps {
    chat: Option<HistoryChatRecord>,
    echo_requested_chat_id: bool,
    snapshot: Option<SubagentRunSnapshot>,
    effects: Vec<SubagentEffectActivityV1>,
    transcript: Option<SubagentTranscriptV1>,
    tracked: Option<TrackedSubagentRunRef>,
    use_combined: bool,
    snapshot_reads: AtomicUsize,
    effect_reads: AtomicUsize,
    combined_reads: AtomicUsize,
    transcript_reads: AtomicUsize,
    asked_transcript: Mutex<Vec<(String, String)>>,
    chat_gate: Mutex<Option<oneshot::Receiver<()>>>,
    snapshot_gate: Mutex<Option<oneshot::Receiver<()>>>,
    effects_gate: Mutex<Option<oneshot::Receiver<()>>>,
    transcript_gate: Mutex<Option<oneshot::Receiver<()>>>,
    tracked_gate: Mutex<Option<oneshot::Receiver<()>>>,
    combined_gate: Mutex<Option<oneshot::Receiver<()>>>,
}

impl Default for TestDeps {
    fn default() -> Self {
        Self {
            chat: Some(sample_chat()),
            echo_requested_chat_id: false,
            snapshot: Some(SubagentRunSnapshot::V1(Box::new(sample_snapshot_v1()))),
            effects: Vec::new(),
            transcript: None,
            tracked: None,
            use_combined: false,
            snapshot_reads: AtomicUsize::new(0),
            effect_reads: AtomicUsize::new(0),
            combined_reads: AtomicUsize::new(0),
            transcript_reads: AtomicUsize::new(0),
            asked_transcript: Mutex::new(Vec::new()),
            chat_gate: Mutex::new(None),
            snapshot_gate: Mutex::new(None),
            effects_gate: Mutex::new(None),
            transcript_gate: Mutex::new(None),
            tracked_gate: Mutex::new(None),
            combined_gate: Mutex::new(None),
        }
    }
}

impl SubagentHistoryReadDeps for TestDeps {
    fn get_chat<'a>(&'a self, chat_id: &'a str) -> BoxHistoryFut<'a, Option<HistoryChatRecord>> {
        let gate = self.chat_gate.lock().unwrap().take();
        let mut chat = self.chat.clone();
        if self.echo_requested_chat_id
            && let Some(c) = chat.as_mut()
        {
            c.id = chat_id.to_owned();
        }
        Box::pin(async move {
            if let Some(rx) = gate {
                let _ = rx.await;
            }
            Ok(chat)
        })
    }

    fn get_snapshot<'a>(&'a self, _run_id: &'a str) -> BoxHistoryFut<'a, Option<SubagentRunSnapshot>> {
        self.snapshot_reads.fetch_add(1, Ordering::SeqCst);
        let gate = self.snapshot_gate.lock().unwrap().take();
        let snap = self.snapshot.clone();
        Box::pin(async move {
            if let Some(rx) = gate {
                let _ = rx.await;
            }
            Ok(snap)
        })
    }

    fn get_snapshot_with_effects<'a>(
        &'a self,
        run_id: &'a str,
        chat_id: &'a str,
    ) -> Option<BoxHistoryFut<'a, Option<(SubagentRunSnapshot, Vec<SubagentEffectActivityV1>)>>> {
        if !self.use_combined {
            return None;
        }
        assert_eq!(run_id, "run-1");
        assert_eq!(chat_id, "chat-1");
        self.combined_reads.fetch_add(1, Ordering::SeqCst);
        let gate = self.combined_gate.lock().unwrap().take();
        let snap = self.snapshot.clone();
        let eff = self.effects.clone();
        Some(Box::pin(async move {
            if let Some(rx) = gate {
                let _ = rx.await;
            }
            Ok(snap.map(|s| (s, eff)))
        }))
    }

    fn get_effect_activity<'a>(
        &'a self,
        _run_id: &'a str,
        _chat_id: &'a str,
    ) -> BoxHistoryFut<'a, Vec<SubagentEffectActivityV1>> {
        self.effect_reads.fetch_add(1, Ordering::SeqCst);
        let gate = self.effects_gate.lock().unwrap().take();
        let eff = self.effects.clone();
        Box::pin(async move {
            if let Some(rx) = gate {
                let _ = rx.await;
            }
            Ok(eff)
        })
    }

    fn get_transcript<'a>(
        &'a self,
        run_id: &'a str,
        chat_id: &'a str,
    ) -> BoxHistoryFut<'a, Option<SubagentTranscriptV1>> {
        self.transcript_reads.fetch_add(1, Ordering::SeqCst);
        self.asked_transcript.lock().unwrap().push((run_id.to_owned(), chat_id.to_owned()));
        let gate = self.transcript_gate.lock().unwrap().take();
        let tx = self.transcript.clone();
        Box::pin(async move {
            if let Some(rx) = gate {
                let _ = rx.await;
            }
            Ok(tx)
        })
    }

    fn get_tracked_run<'a>(&'a self, _run_id: &'a str) -> BoxHistoryFut<'a, Option<TrackedSubagentRunRef>> {
        let gate = self.tracked_gate.lock().unwrap().take();
        let tr = self.tracked.clone();
        Box::pin(async move {
            if let Some(rx) = gate {
                let _ = rx.await;
            }
            Ok(tr)
        })
    }
}

/// ts: history request IDs reject private encodings before store lookup
#[test]
fn history_request_ids_reject_private_encodings_before_store_lookup() {
    let raw = "sk-proj-abcdefghijklmno";
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw.as_bytes());
    let b32 = encode_base32(raw);
    let nested = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b32.as_bytes());
    let hex_env: String =
        "OPENAI_API_KEY=correct-horse-battery-staple".as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    let unsafe_ids = [
        raw.to_owned(),
        b64.clone(),
        b32,
        nested,
        format!("run-{b64}-suffix"),
        split_encoding(&b64),
        split_encoding(&encode_base32("/Users/alice/private.txt")),
        split_encoding(&hex_env),
    ];
    for id in unsafe_ids {
        let err1 = parse_subagent_history_request_ids(&id, "run-valid").unwrap_err();
        assert!(err1.contains("Invalid subagent history request"), "got: {err1}");
        let err2 = parse_subagent_history_request_ids("chat-valid", &id).unwrap_err();
        assert!(err2.contains("Invalid subagent history request"), "got: {err2}");
    }
    let ok = parse_subagent_history_request_ids(
        "chat-550e8400-e29b-41d4-a716-446655440000",
        "run-550e8400-e29b-41d4-a716-446655440000",
    )
    .unwrap();
    assert_eq!(ok.chat_id, "chat-550e8400-e29b-41d4-a716-446655440000");
    assert_eq!(ok.run_id, "run-550e8400-e29b-41d4-a716-446655440000");
}

/// ts: an in-flight history read cannot cross navigation after the chat read starts
#[tokio::test]
async fn in_flight_history_read_cannot_cross_navigation_after_chat_read_starts() {
    let owner = FakeOwner::new();
    let (tx, rx) = oneshot::channel();
    let deps = Arc::new(TestDeps { chat_gate: Mutex::new(Some(rx)), ..TestDeps::default() });
    let owner_c = Arc::clone(&owner);
    let deps_c = Arc::clone(&deps);
    let reading = tokio::spawn(async move {
        read_subagent_history_for_owner(owner_c.as_ref(), "chat-1", "run-1", deps_c.as_ref()).await
    });
    tokio::task::yield_now().await;
    assert!(owner.is_subscribed());
    owner.invalidate();
    let _ = tx.send(());
    let err = reading.await.unwrap().unwrap_err();
    assert!(err.contains("renderer document is no longer active"));
    assert_eq!(deps.snapshot_reads.load(Ordering::SeqCst), 0);
    assert!(owner.is_removed());
}

/// ts: an in-flight history read cannot return a snapshot after navigation
#[tokio::test]
async fn in_flight_history_read_cannot_return_snapshot_after_navigation() {
    let owner = FakeOwner::new();
    let (tx, rx) = oneshot::channel();
    let deps = Arc::new(TestDeps { snapshot_gate: Mutex::new(Some(rx)), ..TestDeps::default() });
    let owner_c = Arc::clone(&owner);
    let deps_c = Arc::clone(&deps);
    let reading = tokio::spawn(async move {
        read_subagent_history_for_owner(owner_c.as_ref(), "chat-1", "run-1", deps_c.as_ref()).await
    });
    tokio::task::yield_now().await;
    owner.invalidate();
    let _ = tx.send(());
    let err = reading.await.unwrap().unwrap_err();
    assert!(err.contains("renderer document is no longer active"));
    assert!(owner.is_removed());
}

/// ts: history rejects a mismatched chat identity before reading the snapshot store
#[tokio::test]
async fn history_rejects_mismatched_chat_identity_before_reading_snapshot_store() {
    let owner = FakeOwner::new();
    let mut wrong_chat = sample_chat();
    wrong_chat.id = "different-chat-id".to_owned();
    let deps = TestDeps { chat: Some(wrong_chat), ..TestDeps::default() };
    let res = read_subagent_history_for_owner(owner.as_ref(), "chat-1", "run-1", &deps).await.unwrap();
    assert_eq!(res, None);
    assert_eq!(deps.snapshot_reads.load(Ordering::SeqCst), 0);
    assert!(owner.is_removed());
}

/// ts: an active exact owner can read its referenced snapshot
#[tokio::test]
async fn active_exact_owner_can_read_referenced_snapshot() {
    let owner = FakeOwner::new();
    let deps = TestDeps::default();
    let res = read_subagent_history_for_owner(owner.as_ref(), "chat-1", "run-1", &deps).await.unwrap();
    assert_eq!(res, Some(SubagentRunSnapshot::V1(Box::new(sample_snapshot_v1()))));
    assert!(owner.is_removed());
}

/// ts: history detail remains owner-checked across bounded effect projection
#[tokio::test]
async fn history_detail_remains_owner_checked_across_bounded_effect_projection() {
    let owner = FakeOwner::new();
    let deps = TestDeps {
        effects: vec![SubagentEffectActivityV1 {
            version: 1,
            kind: "shell".to_owned(),
            state: "unknown".to_owned(),
            label: "Command outcome unknown. Check the workspace before retrying.".to_owned(),
            updated_at: 3,
        }],
        ..TestDeps::default()
    };
    let result =
        read_subagent_history_detail_for_owner(owner.as_ref(), "chat-1", "run-1", &deps).await.unwrap().unwrap();
    let snap_run_id = match &result.snapshot {
        SubagentRunSnapshot::V1(s) => s.run_id.as_str(),
        SubagentRunSnapshot::V2(s) => s.run_id.as_str(),
    };
    assert_eq!(snap_run_id, "run-1");
    assert_eq!(result.effects[0].state, "unknown");

    let invalidated = FakeOwner::new();
    let (tx, rx) = oneshot::channel();
    let deps2 = Arc::new(TestDeps { effects_gate: Mutex::new(Some(rx)), ..TestDeps::default() });
    let inv_c = Arc::clone(&invalidated);
    let deps2_c = Arc::clone(&deps2);
    let reading = tokio::spawn(async move {
        read_subagent_history_detail_for_owner(inv_c.as_ref(), "chat-1", "run-1", deps2_c.as_ref()).await
    });
    tokio::task::yield_now().await;
    invalidated.invalidate();
    let _ = tx.send(());
    let err = reading.await.unwrap().unwrap_err();
    assert!(err.contains("renderer document is no longer active"));
}

/// ts: an active exact owner retains native V2 context metadata
#[tokio::test]
async fn active_exact_owner_retains_native_v2_context_metadata() {
    let owner = FakeOwner::new();
    let v2 = SubagentRunSnapshotV2 {
        version: 2,
        run_id: "run-1".to_owned(),
        group_id: "generation-1:group-1".to_owned(),
        generation_id: "generation-1".to_owned(),
        child_id: "child-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        revision: 1,
        role: SubagentRole::Reviewer,
        label: "Review".to_owned(),
        task_preview: "Review the workspace.".to_owned(),
        state: SubagentRunStateV2::Completed,
        started_at: 1,
        updated_at: 2,
        finished_at: Some(2),
        model_id: "test-model".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 1,
        tools: 0,
        tokens: 1,
        activity: None,
        latest_text: None,
        milestones: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        projection_notices: None,
        depth: 1,
        parent_run_id: None,
        retry_of_run_id: None,
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fork,
        authority_revision: 1,
        worktree_summary: None,
        usage: None,
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        workflow: None,
        can_resume_workflow: None,
    };
    let deps = TestDeps { snapshot: Some(SubagentRunSnapshot::V2(Box::new(v2.clone()))), ..TestDeps::default() };
    let got = read_subagent_history_for_owner(owner.as_ref(), "chat-1", "run-1", &deps).await.unwrap();
    assert_eq!(got, Some(SubagentRunSnapshot::V2(Box::new(v2))));
    assert!(owner.is_removed());
}

/// ts: history detail adds the saved conversation only for a run proven to belong to the chat
#[tokio::test]
async fn history_detail_adds_saved_conversation_only_for_run_proven_to_belong_to_chat() {
    let saved_tx = SubagentTranscriptV1 {
        version: 1,
        run_id: "run-1".to_owned(),
        revision: 3,
        trimmed: false,
        entries: vec![SubagentTranscriptEntry::Task {
            text: "Review the workspace.".to_owned(),
            previous_run_id: None,
        }],
    };
    let deps = TestDeps { transcript: Some(saved_tx.clone()), ..TestDeps::default() };
    let result = read_subagent_history_detail_for_owner(FakeOwner::new().as_ref(), "chat-1", "run-1", &deps)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.transcript, Some(saved_tx.clone()));
    assert_eq!(*deps.asked_transcript.lock().unwrap(), vec![("run-1".to_owned(), "chat-1".to_owned())]);

    // Refusals: another chat, another workspace, or unreferenced run never look up transcript.
    let mut chat_other = sample_chat();
    chat_other.id = "chat-2".to_owned();
    let mut snap_other_chat = sample_snapshot_v1();
    snap_other_chat.chat_id = "chat-2".to_owned();
    let mut snap_other_ws = sample_snapshot_v1();
    snap_other_ws.workspace_id = "workspace-2".to_owned();
    let mut chat_empty = sample_chat();
    chat_empty.messages = Vec::new();
    let refusal_cases = [
        (chat_other, sample_snapshot_v1()),
        (sample_chat(), snap_other_chat),
        (sample_chat(), snap_other_ws),
        (chat_empty, sample_snapshot_v1()),
    ];
    for (c, s) in refusal_cases {
        let d = TestDeps {
            chat: Some(c),
            snapshot: Some(SubagentRunSnapshot::V1(Box::new(s))),
            transcript: Some(saved_tx.clone()),
            ..TestDeps::default()
        };
        let refused =
            read_subagent_history_detail_for_owner(FakeOwner::new().as_ref(), "chat-1", "run-1", &d).await.unwrap();
        assert_eq!(refused, None);
        assert!(d.asked_transcript.lock().unwrap().is_empty());
    }

    // Mismatched transcript runId is dropped rather than shown.
    let mut wrong_tx = saved_tx.clone();
    wrong_tx.run_id = "run-2".to_owned();
    let deps_wrong = TestDeps { transcript: Some(wrong_tx), ..TestDeps::default() };
    let mismatched = read_subagent_history_detail_for_owner(FakeOwner::new().as_ref(), "chat-1", "run-1", &deps_wrong)
        .await
        .unwrap()
        .unwrap();
    assert!(mismatched.transcript.is_none());

    // A window that closed while the conversation was loading gets nothing.
    let closing = FakeOwner::new();
    let (tx, rx) = oneshot::channel();
    let deps_closing =
        Arc::new(TestDeps { transcript: Some(saved_tx), transcript_gate: Mutex::new(Some(rx)), ..TestDeps::default() });
    let cl_c = Arc::clone(&closing);
    let dc_c = Arc::clone(&deps_closing);
    let reading = tokio::spawn(async move {
        read_subagent_history_detail_for_owner(cl_c.as_ref(), "chat-1", "run-1", dc_c.as_ref()).await
    });
    tokio::task::yield_now().await;
    closing.invalidate();
    let _ = tx.send(());
    let err = reading.await.unwrap().unwrap_err();
    assert!(err.contains("renderer document is no longer active"));
    assert!(closing.is_removed());
}

/// ts: a window that joins mid-turn reads a helper the turn is tracking in the same chat
#[tokio::test]
async fn window_joining_mid_turn_reads_helper_tracked_in_same_chat() {
    let mut running = sample_snapshot_v1();
    running.state = SubagentRunState::Running;
    running.finished_at = None;
    let saved_tx = SubagentTranscriptV1 {
        version: 1,
        run_id: "run-1".to_owned(),
        revision: 2,
        trimmed: false,
        entries: vec![SubagentTranscriptEntry::Task {
            text: "Review the workspace.".to_owned(),
            previous_run_id: None,
        }],
    };
    let mut mid_turn_chat = sample_chat();
    mid_turn_chat.messages = vec![HistoryChatMessage { role: "user".to_owned(), subagents: None }];

    let owner = FakeOwner::new();
    let deps_tracked = TestDeps {
        chat: Some(mid_turn_chat.clone()),
        snapshot: Some(SubagentRunSnapshot::V1(Box::new(running.clone()))),
        transcript: Some(saved_tx.clone()),
        tracked: Some(TrackedSubagentRunRef {
            chat_id: "chat-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            generation_id: "generation-1".to_owned(),
        }),
        ..TestDeps::default()
    };
    let joined = read_subagent_history_detail_for_owner(owner.as_ref(), "chat-1", "run-1", &deps_tracked)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(&joined.snapshot, SubagentRunSnapshot::V1(s) if s.state == SubagentRunState::Running));
    assert_eq!(joined.transcript, Some(saved_tx.clone()));
    assert_eq!(*deps_tracked.asked_transcript.lock().unwrap(), vec![("run-1".to_owned(), "chat-1".to_owned())]);
    assert!(owner.is_removed());

    // Without a tracker the same run is refused, exactly as before late join.
    let deps_untracked = TestDeps {
        chat: Some(mid_turn_chat),
        snapshot: Some(SubagentRunSnapshot::V1(Box::new(running))),
        transcript: Some(saved_tx),
        tracked: None,
        ..TestDeps::default()
    };
    assert_eq!(
        read_subagent_history_detail_for_owner(FakeOwner::new().as_ref(), "chat-1", "run-1", &deps_untracked)
            .await
            .unwrap(),
        None
    );
    assert!(deps_untracked.asked_transcript.lock().unwrap().is_empty());
}

/// ts: late join refuses a run tracked for another chat, workspace or generation, or not tracked at all
#[tokio::test]
async fn late_join_refuses_run_tracked_for_other_chat_workspace_generation_or_untracked() {
    let mut mid_turn_chat = sample_chat();
    mid_turn_chat.messages = Vec::new();
    let tracked = TrackedSubagentRunRef {
        chat_id: "chat-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        generation_id: "generation-1".to_owned(),
    };

    let mut snap_other_chat = sample_snapshot_v1();
    snap_other_chat.chat_id = "chat-2".to_owned();

    let cases: Vec<(&str, Option<TrackedSubagentRunRef>, SubagentRunSnapshotV1, &str)> = vec![
        ("untracked", None, sample_snapshot_v1(), "chat-1"),
        (
            "tracked under another chat",
            Some(TrackedSubagentRunRef { chat_id: "chat-2".to_owned(), ..tracked.clone() }),
            sample_snapshot_v1(),
            "chat-1",
        ),
        ("requested from another chat", Some(tracked.clone()), sample_snapshot_v1(), "chat-2"),
        (
            "tracked in another workspace",
            Some(TrackedSubagentRunRef { workspace_id: "workspace-2".to_owned(), ..tracked.clone() }),
            sample_snapshot_v1(),
            "chat-1",
        ),
        (
            "snapshot from another generation",
            Some(TrackedSubagentRunRef { generation_id: "generation-2".to_owned(), ..tracked.clone() }),
            sample_snapshot_v1(),
            "chat-1",
        ),
        ("snapshot saved under another chat", Some(tracked.clone()), snap_other_chat, "chat-1"),
    ];

    for (name, tr, snap, req_chat) in cases {
        let deps = TestDeps {
            chat: Some(mid_turn_chat.clone()),
            echo_requested_chat_id: true,
            snapshot: Some(SubagentRunSnapshot::V1(Box::new(snap))),
            tracked: tr,
            ..TestDeps::default()
        };
        let refused =
            read_subagent_history_detail_for_owner(FakeOwner::new().as_ref(), req_chat, "run-1", &deps).await.unwrap();
        assert_eq!(refused, None, "{name}");
        assert_eq!(deps.effect_reads.load(Ordering::SeqCst), 0, "{name}");
        assert_eq!(deps.transcript_reads.load(Ordering::SeqCst), 0, "{name}");
    }

    // A window that closes while the tracker answers gets nothing.
    let closing = FakeOwner::new();
    let (tx, rx) = oneshot::channel();
    let deps_closing = Arc::new(TestDeps {
        chat: Some(mid_turn_chat),
        tracked: Some(tracked),
        tracked_gate: Mutex::new(Some(rx)),
        ..TestDeps::default()
    });
    let cl_c = Arc::clone(&closing);
    let dc_c = Arc::clone(&deps_closing);
    let reading = tokio::spawn(async move {
        read_subagent_history_detail_for_owner(cl_c.as_ref(), "chat-1", "run-1", dc_c.as_ref()).await
    });
    tokio::task::yield_now().await;
    closing.invalidate();
    let _ = tx.send(());
    let err = reading.await.unwrap().unwrap_err();
    assert!(err.contains("renderer document is no longer active"));
    assert!(closing.is_removed());
}

/// ts: combined snapshot and effect lookup reads the run store once for persisted and mid-turn detail
#[tokio::test]
async fn combined_snapshot_and_effect_lookup_reads_run_store_once_for_persisted_and_mid_turn_detail() {
    let effect = SubagentEffectActivityV1 {
        version: 1,
        kind: "mcp_mutation".to_owned(),
        state: "unknown".to_owned(),
        label: "Tool outcome unknown. Check the destination before retrying.".to_owned(),
        updated_at: 5,
    };

    let deps = TestDeps { effects: vec![effect.clone()], use_combined: true, ..TestDeps::default() };
    let detail = read_subagent_history_detail_for_owner(FakeOwner::new().as_ref(), "chat-1", "run-1", &deps)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(deps.combined_reads.load(Ordering::SeqCst), 1);
    assert_eq!(deps.snapshot_reads.load(Ordering::SeqCst), 0);
    assert_eq!(deps.effect_reads.load(Ordering::SeqCst), 0);
    assert_eq!(detail.snapshot, SubagentRunSnapshot::V1(Box::new(sample_snapshot_v1())));
    assert_eq!(detail.effects, vec![effect.clone()]);

    // Mid-turn tracked runs also execute a single combined store lookup.
    let mut mid_turn_chat = sample_chat();
    mid_turn_chat.messages = vec![HistoryChatMessage { role: "user".to_owned(), subagents: None }];
    let mut running = sample_snapshot_v1();
    running.state = SubagentRunState::Running;
    running.finished_at = None;
    let deps_mid = TestDeps {
        chat: Some(mid_turn_chat),
        snapshot: Some(SubagentRunSnapshot::V1(Box::new(running))),
        effects: vec![effect.clone()],
        tracked: Some(TrackedSubagentRunRef {
            chat_id: "chat-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            generation_id: "generation-1".to_owned(),
        }),
        use_combined: true,
        ..TestDeps::default()
    };
    let mid_turn = read_subagent_history_detail_for_owner(FakeOwner::new().as_ref(), "chat-1", "run-1", &deps_mid)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(deps_mid.combined_reads.load(Ordering::SeqCst), 1);
    assert_eq!(deps_mid.snapshot_reads.load(Ordering::SeqCst), 0);
    assert_eq!(deps_mid.effect_reads.load(Ordering::SeqCst), 0);
    assert!(matches!(&mid_turn.snapshot, SubagentRunSnapshot::V1(s) if s.state == SubagentRunState::Running));
    assert_eq!(mid_turn.effects, vec![effect.clone()]);

    // Mismatched workspace or chat in combined result fails closed and never exposes effects.
    let mut wrong_ws_snap = sample_snapshot_v1();
    wrong_ws_snap.workspace_id = "workspace-other".to_owned();
    let deps_ws = TestDeps {
        snapshot: Some(SubagentRunSnapshot::V1(Box::new(wrong_ws_snap))),
        effects: vec![effect],
        use_combined: true,
        ..TestDeps::default()
    };
    assert_eq!(
        read_subagent_history_detail_for_owner(FakeOwner::new().as_ref(), "chat-1", "run-1", &deps_ws).await.unwrap(),
        None
    );

    // Navigation during the combined read aborts cleanly.
    let closing = FakeOwner::new();
    let (tx, rx) = oneshot::channel();
    let deps_closing =
        Arc::new(TestDeps { use_combined: true, combined_gate: Mutex::new(Some(rx)), ..TestDeps::default() });
    let cl_c = Arc::clone(&closing);
    let dc_c = Arc::clone(&deps_closing);
    let aborted = tokio::spawn(async move {
        read_subagent_history_detail_for_owner(cl_c.as_ref(), "chat-1", "run-1", dc_c.as_ref()).await
    });
    tokio::task::yield_now().await;
    closing.invalidate();
    let _ = tx.send(());
    let err = aborted.await.unwrap().unwrap_err();
    assert!(err.contains("renderer document is no longer active"));
    assert!(closing.is_removed());
}
