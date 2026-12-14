//! port-of: renderer/components/subagent-helper-chat.test.tsx

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use aiden_composer_core::draft_store::merge_staged_composer_text;
use aiden_composer_core::keys::ShortcutTarget;
use aiden_core::Platform;
use aiden_feature_approvals::{ApprovalReply, ApprovalsHost, ApprovalsState, Decision, PendingApproval};
use aiden_feature_subagents::copy::{CopyButtonHost, CopyButtons};
use aiden_feature_subagents::detail::SubagentDetailHost;
use aiden_feature_subagents::helper_chat::{
    HelperChatApprovalProps, HelperChatHandlers, HelperChatUi, HelperSurface, HelperWorktreeDiff,
    SubagentHelperChatHost, SubagentHelperChatProps, expanded_helper_chat_model, keys, subagent_helper_chat,
};
use aiden_feature_subagents::panel::{HelperRefetchLatch, PanelHelperChat};
use aiden_feature_subagents::{SubagentsPanelHost, SubagentsPanelProps, roster_row_key, view as panel_view};
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_protocol::AgentStep;
use aiden_rune_test::Harness;
use aiden_subagents::escalation_v2::SubagentPendingEscalationView;
use aiden_subagents::wire::SubagentRunSnapshot;
use aiden_theme::Scheme;
use aiden_transcript_core::subagent_context_usage::SubagentContextUsageV1;
use aiden_transcript_core::subagent_helper_chat::{
    HelperApprovalDetails, HelperChatApproval, HelperChatEffect, HelperChatOpener, MainChatWaitingKind,
    SubagentHelperChatStore,
};
use aiden_transcript_core::subagent_transcript::{
    MergedSubagentTranscript, SubagentTranscriptChange, SubagentTranscriptEntry, SubagentTranscriptUpdateV1,
    SubagentTranscriptV1,
};
use aiden_transcript_core::subagent_view::{SubagentRunView, snapshot_fields};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::runtime::ElementInfo;
use rune::{Cx, El, Tx, col};
use serde_json::{Value, json};

// ── Fixtures (`helper`, `readStep`, `conversation`, `view`) ──

fn helper(extra: Value) -> SubagentRunSnapshot {
    let mut obj = json!({
        "version": 2, "runId": "run-1", "groupId": "group-1", "generationId": "generation-1",
        "childId": "child-1", "chatId": "chat-1", "workspaceId": "workspace-1", "revision": 1,
        "role": "scout", "label": "Code scout", "taskPreview": "Find the parser", "state": "running",
        "activity": "Reading files", "startedAt": 1_000, "updatedAt": 2_000, "modelId": "test-model",
        "turns": 2, "tools": 1, "tokens": 120, "warnings": [], "depth": 1, "execution": "foreground",
        "context": "fresh", "authorityRevision": 1,
    });
    for (key, value) in extra.as_object().unwrap() {
        if value.is_null() {
            obj.as_object_mut().unwrap().remove(key);
        } else {
            obj[key] = value.clone();
        }
    }
    serde_json::from_value(obj).expect("snapshot")
}

fn read_step(status: &str) -> AgentStep {
    let mut step = json!({
        "id": "step-1", "order": 1, "kind": "tool", "toolCallId": "call-1", "toolName": "read",
        "label": "Read a file", "target": "src/parser.ts", "status": status, "startedAt": 1_100,
        "updatedAt": 1_200,
    });
    if status == "completed" {
        step["finishedAt"] = json!(1_200);
    }
    serde_json::from_value(step).expect("step")
}

fn message(text: &str, steps: Vec<AgentStep>) -> SubagentTranscriptEntry {
    SubagentTranscriptEntry::Message { text: text.to_owned(), steps, started_at: 1_000.0, finished_at: None }
}

fn conversation(revision: u64, messages: Vec<SubagentTranscriptEntry>) -> SubagentTranscriptV1 {
    let mut entries =
        vec![SubagentTranscriptEntry::Task { text: "Find where the parser lives.".to_owned(), previous_run_id: None }];
    entries.extend(messages);
    SubagentTranscriptV1 { version: 1, run_id: "run-1".to_owned(), revision, trimmed: false, entries }
}

fn view(snapshot: SubagentRunSnapshot) -> SubagentRunView {
    let f = snapshot_fields(&snapshot);
    SubagentRunView {
        run_id: f.run_id.to_owned(),
        generation_id: f.generation_id.to_owned(),
        label: f.label.to_owned(),
        role: Some(f.role),
        state: f.state,
        terminal: f.finished_at.is_some(),
        sort_key: format!("{}:{}", f.started_at, f.run_id),
        reference_message_id: None,
        snapshot: Some(snapshot.clone()),
    }
}

fn write_approval_pending() -> PendingApproval {
    let mut pending = PendingApproval::new("approval-1", "subagent", "Allow writes for Code scout");
    pending.details = Some(aiden_json::json!({
        "kind": "subagent-run-grant", "lane": "write", "runId": "run-1", "childLabel": "Code scout",
        "workspaceLabel": "Docs", "worktreeLabel": null, "isManagedWorktree": false,
        "workspaceRevisionPrefix": "0123456789ab", "fullHostAccess": false, "noRollback": false,
    }));
    pending
}

fn run_grant(run_id: &str, approval_id: &str) -> HelperChatApproval {
    HelperChatApproval {
        approval_id: approval_id.to_owned(),
        details: HelperApprovalDetails::RunGrant { run_id: run_id.to_owned(), child_label: run_id.to_owned() },
    }
}

// ── The host ──

#[derive(Clone, Copy, PartialEq, Eq)]
enum Render {
    Chat,
    Panel,
    Expanded,
}

struct Host {
    render: Render,
    run: SubagentRunSnapshot,
    transcript: SubagentTranscriptV1,
    /// `approval`: `(ahead)`; drawn compact in the side panel, as the full card when expanded.
    approval: Option<usize>,
    pending_escalation: Option<SubagentPendingEscalationView>,
    expanded: bool,
    has_active_helpers: bool,
    refresh_error: Option<String>,
    context_usage: Option<SubagentContextUsageV1>,
    handlers: HelperChatHandlers,
    now: i64,
    calls: Vec<String>,
    ui: [HelperChatUi; 2],
    copy: CopyButtons,
    approvals: ApprovalsState,
    sent: Vec<ApprovalReply>,
    store: SubagentHelperChatStore,
    chat_id: String,
    focused: Vec<String>,
    draft: String,
    // Side panel.
    runs: Vec<SubagentRunView>,
    panel_transcript: Option<SubagentTranscriptV1>,
    streaming_here: Option<bool>,
    refresh_failed: bool,
    expanded_run_id: Option<String>,
    asked: RefCell<Vec<String>>,
    latch: HelperRefetchLatch,
    fetched: Vec<(String, String)>,
    tree_expansion: BTreeMap<String, bool>,
    lane_expansion: BTreeMap<String, bool>,
    stop_pending: BTreeSet<String>,
    resuming: BTreeSet<String>,
    stop_errors: BTreeMap<String, String>,
}

impl Host {
    fn new(run: SubagentRunSnapshot, transcript: SubagentTranscriptV1) -> Self {
        Self {
            render: Render::Chat,
            run,
            transcript,
            approval: None,
            pending_escalation: None,
            expanded: false,
            has_active_helpers: false,
            refresh_error: None,
            context_usage: None,
            handlers: HelperChatHandlers::default(),
            now: 4_000,
            calls: Vec::new(),
            ui: Default::default(),
            copy: CopyButtons::new(),
            approvals: ApprovalsState::default(),
            sent: Vec::new(),
            store: SubagentHelperChatStore::default(),
            chat_id: "chat-1".to_owned(),
            focused: Vec::new(),
            draft: String::new(),
            runs: Vec::new(),
            panel_transcript: None,
            streaming_here: None,
            refresh_failed: false,
            expanded_run_id: None,
            asked: RefCell::new(Vec::new()),
            latch: HelperRefetchLatch::default(),
            fetched: Vec::new(),
            tree_expansion: BTreeMap::new(),
            lane_expansion: BTreeMap::new(),
            stop_pending: BTreeSet::new(),
            resuming: BTreeSet::new(),
            stop_errors: BTreeMap::new(),
        }
    }

    fn run_id(run: &SubagentRunSnapshot) -> String {
        snapshot_fields(run).run_id.to_owned()
    }

    /// The store's queued effects, as the desktop applies them.
    fn apply_effects(&mut self, tx: &mut Tx) {
        for effect in self.store.take_effects() {
            match effect {
                HelperChatEffect::FocusNow(key) => tx.focus(key, true),
                HelperChatEffect::FocusMainWaitingNextFrame(kind) | HelperChatEffect::FocusMainWaitingNow(kind) => {
                    self.focused.push(kind.as_str().to_owned());
                }
                HelperChatEffect::StageComposer { text, .. } => {
                    self.draft = merge_staged_composer_text(&self.draft, &text, true);
                }
                HelperChatEffect::FocusExpandOrComposerNextFrame { .. } | HelperChatEffect::Decide { .. } => {}
            }
        }
    }

    /// `ExpandedHelperChatView`'s refetch effect (`[refetch, refetchReason, runId]`).
    fn expanded_effect(&mut self) {
        let views: Vec<SubagentRunView> = vec![view(self.run.clone())];
        let request = expanded_helper_chat_model(self.store.state(), &views)
            .and_then(|m| m.refetch_reason.map(|r| (Self::run_id(&m.run), r)))
            .or_else(|| {
                let state = self.store.state();
                let run_id = state.expanded_run_id.clone()?;
                let merged =
                    aiden_transcript_core::subagent_helper_chat::subagent_helper_chat_transcript(state, &run_id);
                let f = snapshot_fields(&self.run);
                aiden_transcript_core::subagent_helper_chat::subagent_helper_transcript_refetch_reason(
                    f.state,
                    f.revision,
                    &merged,
                    state.live.contains_key(&run_id),
                )
                .map(|r| (run_id, r))
            });
        if let Some(fired) = self.latch.fire(true, request) {
            self.fetched.push(fired);
        }
    }
}

impl CopyButtonHost for Host {
    fn copy_buttons(&self) -> &CopyButtons {
        &self.copy
    }
    fn copy_buttons_mut(&mut self) -> &mut CopyButtons {
        &mut self.copy
    }
    fn copy_now_ms(&self) -> i64 {
        self.now
    }
}

impl SubagentHelperChatHost for Host {
    fn helper_chat_ui(&self, surface: HelperSurface) -> &HelperChatUi {
        &self.ui[usize::from(surface == HelperSurface::Expanded)]
    }
    fn helper_chat_ui_mut(&mut self, surface: HelperSurface) -> &mut HelperChatUi {
        &mut self.ui[usize::from(surface == HelperSurface::Expanded)]
    }
    fn helper_stop(&mut self, run: SubagentRunSnapshot, _tx: &mut Tx) {
        self.calls.push(format!("stop:{}", Self::run_id(&run)));
    }
    fn helper_steer(&mut self, surface: HelperSurface, run: SubagentRunSnapshot, instruction: String, _tx: &mut Tx) {
        let id = Self::run_id(&run);
        self.calls.push(format!("steer:{id}:{instruction}"));
        self.helper_chat_ui_mut(surface).steer_settled(&id, Ok(()));
    }
    fn helper_detach(&mut self, surface: HelperSurface, run: SubagentRunSnapshot, _tx: &mut Tx) {
        let id = Self::run_id(&run);
        self.calls.push(format!("detach:{id}"));
        self.helper_chat_ui_mut(surface).action_settled(&id, Ok(()));
    }
    fn helper_retry(&mut self, surface: HelperSurface, run: SubagentRunSnapshot, _tx: &mut Tx) {
        let id = Self::run_id(&run);
        self.calls.push(format!("retry:{id}"));
        self.helper_chat_ui_mut(surface).action_settled(&id, Ok(()));
    }
    fn helper_discard_worktree(&mut self, surface: HelperSurface, run: SubagentRunSnapshot, _tx: &mut Tx) {
        let id = Self::run_id(&run);
        self.calls.push(format!("discard:{id}"));
        self.helper_chat_ui_mut(surface).action_settled(&id, Ok(()));
    }
    fn helper_read_worktree_diff(&mut self, surface: HelperSurface, run: SubagentRunSnapshot, _tx: &mut Tx) {
        let id = Self::run_id(&run);
        self.calls.push("diff".to_owned());
        let summary = match &run {
            SubagentRunSnapshot::V2(v2) => v2.worktree_summary.clone().unwrap(),
            SubagentRunSnapshot::V1(_) => unreachable!(),
        };
        self.helper_chat_ui_mut(surface).diff_settled(
            &id,
            Ok(HelperWorktreeDiff { summary, diff: "+export const ok = true;\n".to_owned(), truncated: false }),
        );
    }
    fn helper_answer_escalation(
        &mut self,
        surface: HelperSurface,
        escalation: SubagentPendingEscalationView,
        reply: String,
        _tx: &mut Tx,
    ) {
        self.calls.push(format!("answer:{}:{reply}", escalation.escalation_id));
        self.helper_chat_ui_mut(surface).escalation_settled(&escalation.escalation_id, Ok(()));
    }
    fn helper_ask_retry(&mut self, text: &str, tx: &mut Tx) {
        let chat_id = self.chat_id.clone();
        self.store.ask_main_chat_to_retry(&chat_id, text);
        self.apply_effects(tx);
    }
    fn helper_expand(&mut self, run_id: &str, _tx: &mut Tx) {
        self.calls.push(format!("expand:{run_id}"));
    }
    fn helper_back(&mut self, tx: &mut Tx) {
        self.calls.push("back".to_owned());
        self.store.collapse(true);
        self.apply_effects(tx);
    }
    fn helper_close(&mut self, _tx: &mut Tx) {
        self.calls.push("close".to_owned());
    }
    fn helper_return_to_main(&mut self, kind: MainChatWaitingKind, tx: &mut Tx) {
        self.store.return_to_main_waiting(kind);
        self.apply_effects(tx);
    }
    fn helper_focus_main_approval(&mut self, _tx: &mut Tx) {
        self.calls.push("focus-main-approval".to_owned());
    }
    fn helper_retry_refresh(&mut self, run_id: &str, _tx: &mut Tx) {
        self.calls.push(format!("retry-refresh:{run_id}"));
    }
}

impl SubagentsPanelHost for Host {
    fn subagents_select_run(&mut self, _run_id: &str) {}
    fn subagents_back_to_list(&mut self) {}
    fn subagents_tree_expansion(&self) -> &BTreeMap<String, bool> {
        &self.tree_expansion
    }
    fn subagents_set_tree_expansion(&mut self, expansion: BTreeMap<String, bool>) {
        self.tree_expansion = expansion;
    }
    fn subagents_toggle_lane(&mut self, lane_key: &str, expanded: bool) {
        self.lane_expansion.insert(lane_key.to_owned(), !expanded);
    }
}

impl SubagentDetailHost for Host {
    fn subagent_detail_stop(&mut self, run: SubagentRunSnapshot, _tx: &mut Tx) {
        self.calls.push(format!("stop:{}", Self::run_id(&run)));
    }
    fn subagent_detail_retry_refresh(&mut self, run_id: &str, _tx: &mut Tx) {
        self.calls.push(format!("retry-refresh:{run_id}"));
    }
}

impl AppEnv for Host {
    fn now_ms(&self) -> i64 {
        self.now
    }
    fn platform(&self) -> Platform {
        Platform::current()
    }
}
impl AppFeedback for Host {}
impl AppOverlays for Host {}
impl ApprovalsHost for Host {
    fn approvals(&self) -> &ApprovalsState {
        &self.approvals
    }
    fn approvals_mut(&mut self) -> &mut ApprovalsState {
        &mut self.approvals
    }
    fn send_decision(&mut self, reply: &ApprovalReply) {
        self.sent.push(reply.clone());
    }
    fn shortcut_target(&self, _focused: Option<&str>) -> ShortcutTarget {
        ShortcutTarget::default()
    }
    fn message_drafts(&self) -> Vec<String> {
        vec![self.draft.clone()]
    }
}

const OPENER_KEY: &str = "open-code-scout";

fn kit() -> (Pal, Type) {
    (Pal::fallback(Scheme::Light), Type::at(14.0, 13.0))
}

fn chat_props(s: &Host, p: &Pal, t: &Type) -> El {
    let surface = if s.expanded { HelperSurface::Expanded } else { HelperSurface::Panel };
    let approval = s.approval.map(|ahead| HelperChatApprovalProps {
        summary: "Allow writes for Code scout".to_owned(),
        ahead,
        card: s.expanded.then(|| aiden_feature_approvals::view_with(s, p, t)),
    });
    subagent_helper_chat::<Host>(
        s,
        SubagentHelperChatProps {
            surface,
            run: &s.run,
            transcript: &s.transcript,
            presentation: None,
            approval,
            stop_pending: false,
            stop_error: None,
            pending_escalation: s.pending_escalation.as_ref(),
            expanded: s.expanded,
            waiting_on_main: None,
            has_active_helpers: s.has_active_helpers,
            refresh_error: s.refresh_error.as_deref(),
            context_usage: s.context_usage,
            now_ms: s.now,
            reduced_motion: true,
            handlers: s.handlers,
            markdown: None,
            column_max_width: None,
        },
        p,
        t,
    )
}

fn expanded_view(s: &Host, p: &Pal, t: &Type) -> El {
    let views = vec![view(s.run.clone())];
    let opener = Button::<Host>::new(OPENER_KEY, "Open Code scout")
        .variant(Variant::Muted)
        .size(Size::Small)
        .on_press(|h: &mut Host, tx| {
            let run_id = Host::run_id(&h.run);
            h.store.expand(
                &run_id,
                Some(HelperChatOpener { key: OPENER_KEY.to_owned(), expand_run_id: None, connected: true }),
            );
            tx.focus(keys::heading(HelperSurface::Expanded), true);
        })
        .build(p, t);
    let mut root = col().w_full().h_full().child(opener);
    if let Some(model) = expanded_helper_chat_model(s.store.state(), &views) {
        let approval = model.own_approvals.first().map(|_| HelperChatApprovalProps {
            summary: "Allow writes".to_owned(),
            ahead: 0,
            card: None,
        });
        root = root.child(subagent_helper_chat::<Host>(
            s,
            SubagentHelperChatProps {
                surface: HelperSurface::Expanded,
                run: &model.run,
                transcript: &model.transcript,
                presentation: None,
                approval,
                stop_pending: false,
                stop_error: None,
                pending_escalation: None,
                expanded: true,
                waiting_on_main: model.waiting_on_main,
                has_active_helpers: model.has_active_helpers,
                refresh_error: None,
                context_usage: None,
                now_ms: s.now,
                reduced_motion: true,
                handlers: HelperChatHandlers::ALL,
                markdown: None,
                column_max_width: None,
            },
            p,
            t,
        ));
    }
    root
}

fn panel_render(s: &Host, p: &Pal, t: &Type) -> El {
    let transcript_for = |run_id: &str| {
        s.asked.borrow_mut().push(run_id.to_owned());
        MergedSubagentTranscript { transcript: s.panel_transcript.clone(), complete: true }
    };
    let streaming = s.streaming_here.map(|here| move |_: &str| here);
    let streaming_ref: Option<&dyn Fn(&str) -> bool> = streaming.as_ref().map(|f| f as &dyn Fn(&str) -> bool);
    let props = SubagentsPanelProps {
        helper_chat: Some(PanelHelperChat {
            transcript_for: &transcript_for,
            approval_for: None,
            expanded_run_id: s.expanded_run_id.as_deref(),
            streaming_here: streaming_ref,
            has_active_helpers: None,
            pending_escalations: &[],
            handlers: HelperChatHandlers::default(),
        }),
        ..base_props(s)
    };
    panel_view::<Host>(s, props, p, t)
}

fn base_props(s: &Host) -> SubagentsPanelProps<'_> {
    SubagentsPanelProps {
        runs: &s.runs,
        selected_run_id: Some("run-1"),
        compact_detail: false,
        tree_expansion: &s.tree_expansion,
        lane_expansion: &s.lane_expansion,
        stop_pending: &s.stop_pending,
        context_usage: Arc::default(),
        now_ms: 4_000.0,
        reduced_motion: true,
        detail: None,
        can_resume: false,
        resuming_workflow_ids: &s.resuming,
        compact: false,
        selected_run_snapshot: None,
        handoff_snapshots: &[],
        detail_loading: false,
        detail_error: None,
        effect_activity: &[],
        stop_errors: &s.stop_errors,
        can_stop: false,
        can_retry_detail: false,
        transcript_refresh_failed: s.refresh_failed,
        can_retry_transcript: s.refresh_failed,
        markdown: None,
        helper_chat: None,
    }
}

/// The panel's `onTranscriptIncomplete` effect after a render (`[active, runId, reason]`).
fn panel_effect(s: &mut Host) {
    let transcript_for = |_: &str| MergedSubagentTranscript { transcript: s.panel_transcript.clone(), complete: true };
    let streaming = s.streaming_here.map(|here| move |_: &str| here);
    let streaming_ref: Option<&dyn Fn(&str) -> bool> = streaming.as_ref().map(|f| f as &dyn Fn(&str) -> bool);
    let props = SubagentsPanelProps {
        helper_chat: Some(PanelHelperChat {
            transcript_for: &transcript_for,
            approval_for: None,
            expanded_run_id: s.expanded_run_id.as_deref(),
            streaming_here: streaming_ref,
            has_active_helpers: None,
            pending_escalations: &[],
            handlers: HelperChatHandlers::default(),
        }),
        ..base_props(s)
    };
    let request = props.helper_refetch();
    if let Some(fired) = s.latch.fire(true, request) {
        s.fetched.push(fired);
    }
}

fn render(s: &Host, _cx: &mut Cx<Host>) -> El {
    let (p, t) = kit();
    let inner = match s.render {
        Render::Chat => chat_props(s, &p, &t),
        Render::Panel => panel_render(s, &p, &t),
        Render::Expanded => expanded_view(s, &p, &t),
    };
    col().w(560.0).h(900.0).child(inner)
}

fn mount(host: Host) -> Harness<Host> {
    let mut h = Harness::mount(host, render, (600.0, 1000.0), false);
    h.settle();
    h
}

// ── Queries ──

fn inside(all: &[ElementInfo], mut i: usize, key: &str) -> bool {
    loop {
        if all[i].key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))) {
            return true;
        }
        match all[i].parent {
            Some(p) => i = p,
            None => return false,
        }
    }
}

fn exists(h: &Harness<Host>, key: &str) -> bool {
    h.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
}

fn key_starting(h: &Harness<Host>, prefix: &str) -> Option<String> {
    h.elements()
        .iter()
        .filter_map(|e| e.key.clone())
        .find(|k| k.rsplit('/').next().is_some_and(|last| last.starts_with(prefix)))
}

/// `textContent` of the element keyed `key`.
fn text_of(h: &Harness<Host>, key: &str) -> String {
    let all = h.elements();
    let text: String =
        (0..all.len()).filter(|&i| !all[i].inert && inside(&all, i, key)).filter_map(|i| all[i].text.clone()).collect();
    plain(&text)
}

/// Text without the bidi isolates the renderer wraps paths in.
fn plain(text: &str) -> String {
    text.chars().filter(|c| !('\u{2066}'..='\u{2069}').contains(c)).collect()
}

fn button_in(h: &Harness<Host>, key: &str, name: &str) -> Option<String> {
    let all = h.elements();
    (0..all.len())
        .filter(|&i| all[i].role == "button" && !all[i].inert && inside(&all, i, key))
        .find(|&i| all[i].label.as_deref().or(all[i].text.as_deref()) == Some(name))
        .map(|i| all[i].key.clone().unwrap_or_else(|| all[i].path.clone()))
}

fn button(h: &Harness<Host>, name: &str) -> Option<String> {
    h.by_role("button", name).map(|n| n.key().to_owned())
}

fn click_button(h: &mut Harness<Host>, name: &str) {
    let key = button(h, name).unwrap_or_else(|| panic!("no button {name}: {}", h.a11y()));
    assert!(h.click(&key), "clicked {name}");
    h.settle();
}

fn a11y_node(h: &Harness<Host>, key: &str) -> Value {
    fn walk(v: &Value, key: &str) -> Option<Value> {
        if v.get("key").and_then(Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))) {
            return Some(v.clone());
        }
        v.get("children").and_then(Value::as_array).into_iter().flatten().find_map(|c| walk(c, key))
    }
    walk(&h.a11y(), key).unwrap_or_else(|| panic!("no a11y node {key}"))
}

fn states(node: &Value) -> Vec<String> {
    node.get("states")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

fn article(surface: HelperSurface) -> String {
    keys::article(surface)
}

fn panel_article() -> String {
    article(HelperSurface::Panel)
}

// ── Cases ──

/// ts: a running helper shows what it was asked, its steps, a working row, and a Stop that stops it
#[test]
fn a_running_helper_shows_what_it_was_asked_its_steps_a_working_row_and_a_stop_that_stops_it() {
    let mut host =
        Host::new(helper(json!({})), conversation(2, vec![message("Looking around.", vec![read_step("running")])]));
    host.handlers.stop = true;
    let mut h = mount(host);
    assert!(h.by_role("article", "Code scout").is_some());
    let chat = text_of(&h, &panel_article());
    assert!(chat.contains("Scout · Running · "), "{chat}");
    assert!(chat.contains("Find where the parser lives."));
    assert!(chat.contains("Looking around."));
    assert!(chat.contains("Read a file"));
    assert!(!exists(&h, &keys::problem(HelperSurface::Panel)));
    assert!(text_of(&h, &keys::working(HelperSurface::Panel)).contains("Working"));

    // A helper with nothing running under it only stops itself.
    assert!(button(&h, "Stop all Code scout").is_none());
    let stop = button(&h, "Stop Code scout").expect("Stop");
    assert_eq!(text_of(&h, &stop), "Stop");
    assert!(h.click(&stop));
    h.settle();
    assert_eq!(h.state().calls, ["stop:run-1"]);

    // One that started helpers which are still working stops them too, and says so.
    h.update(|s, _| s.has_active_helpers = true);
    h.settle();
    let stop_all = button(&h, "Stop all Code scout").expect("Stop all");
    assert_eq!(text_of(&h, &stop_all), "Stop all");
}

/// ts: in the side panel, a helper's approval is a compact row that points at the main chat's card
#[test]
fn in_the_side_panel_a_helpers_approval_is_a_compact_row_that_points_at_the_main_chats_card() {
    let mut host = Host::new(
        helper(json!({ "activity": "Preparing a workspace update" })),
        conversation(2, vec![message("I'll write the plan.", vec![])]),
    );
    host.approval = Some(0);
    host.handlers.focus_main_approval = true;
    let mut h = mount(host);
    let chat = text_of(&h, &panel_article());
    assert!(chat.contains("Scout · Waiting on you · "), "{chat}");
    // One live card: the main chat's. The side panel offers no second set of buttons.
    assert!(button_in(&h, &panel_article(), "Deny").is_none());
    assert!(button_in(&h, &panel_article(), "Don't allow").is_none());
    let row = keys::approval(HelperSurface::Panel, false);
    assert_eq!(text_of(&h, &row), "Needs your approval in the main chat.Go to approval");
    let go = button_in(&h, &row, "Go to approval").expect("Go to approval");
    assert!(h.click(&go));
    h.settle();
    assert_eq!(h.state().calls, ["focus-main-approval"]);
}

/// ts: a helper's approval queued behind others says how many the main chat shows first, and goes to the main chat
#[test]
fn a_helpers_approval_queued_behind_others_says_how_many_the_main_chat_shows_first_and_goes_to_the_main_chat() {
    let row_text = |ahead: usize| {
        let mut host = Host::new(
            helper(json!({ "activity": "Preparing a workspace update" })),
            conversation(2, vec![message("I'll write the plan.", vec![])]),
        );
        host.approval = Some(ahead);
        host.handlers.focus_main_approval = true;
        mount(host)
    };
    let row = keys::approval(HelperSurface::Panel, false);
    let one = row_text(1);
    assert!(text_of(&one, &row).starts_with("Needs your approval in the main chat, after 1 other request."));
    let mut queued = row_text(3);
    assert!(text_of(&queued, &row).starts_with("Needs your approval in the main chat, after 3 other requests."));
    // The main chat shows someone else's request first, so the button does not promise this one.
    assert!(button_in(&queued, &row, "Go to approval").is_none());
    let go = button_in(&queued, &row, "Go to main chat").expect("Go to main chat");
    assert!(queued.click(&go));
    queued.settle();
    assert_eq!(queued.state().calls, ["focus-main-approval"]);
}

/// ts: a running helper that asks to write says it is waiting on you, and the answer goes back
#[test]
fn a_running_helper_that_asks_to_write_says_it_is_waiting_on_you_and_the_answer_goes_back() {
    let mut host = Host::new(
        helper(json!({ "activity": "Preparing a workspace update" })),
        conversation(2, vec![message("I'll write the plan.", vec![])]),
    );
    host.expanded = true;
    host.handlers.back = true;
    host.approval = Some(0);
    host.approvals.present(write_approval_pending(), 1);
    let mut h = mount(host);
    let expanded = article(HelperSurface::Expanded);
    assert!(text_of(&h, &expanded).contains("Scout · Waiting on you · "));
    let question = keys::approval(HelperSurface::Expanded, true);
    assert!(exists(&h, &question), "the question is shown inside the helper chat");
    assert!(text_of(&h, &question).contains("Allow writes for Code scout"));
    let deny = button_in(&h, &question, "Deny").or_else(|| button_in(&h, &question, "Don't allow")).expect("Deny");
    assert!(h.click(&deny));
    h.settle();
    assert_eq!(h.state().sent.iter().map(|r| r.decision).collect::<Vec<_>>(), [Decision::Deny]);
}

/// ts: a stopped helper explains what happened and offers no Stop
#[test]
fn a_stopped_helper_explains_what_happened_and_offers_no_stop() {
    let mut host = Host::new(
        helper(json!({ "state": "stopped", "activity": null, "finishedAt": 3_000 })),
        conversation(3, vec![message("Looking around.", vec![read_step("completed")])]),
    );
    host.handlers.stop = true;
    host.handlers.ask_retry = true;
    let h = mount(host);
    let problem = keys::problem(HelperSurface::Panel);
    assert_eq!(a11y_node(&h, &problem).get("role").and_then(Value::as_str), Some("note"));
    assert_eq!(
        text_of(&h, &problem).replace("Ask the main chat to retry", ""),
        "You stopped this helper after 1 step. It didn't change any files."
    );
    assert!(button_in(&h, &problem, "Ask the main chat to retry").is_some());
    assert!(text_of(&h, &panel_article()).contains("Scout · Stopped · "));
    assert!(
        !h.elements().iter().any(|e| e.role == "button" && e.label.as_deref().is_some_and(|l| l.starts_with("Stop ")))
    );
    assert!(!exists(&h, &keys::working(HelperSurface::Panel)));
}

/// ts: a helper without a saved conversation falls back to its summary
#[test]
fn a_helper_without_a_saved_conversation_falls_back_to_its_summary() {
    let snapshot = helper(json!({
        "state": "completed", "activity": null, "finishedAt": 3_000,
        "terminalMarkdown": "The parser lives in src/parser.ts.", "projectionNotices": ["task_truncated"],
    }));
    let mut host = Host::new(snapshot.clone(), conversation(1, vec![]));
    host.render = Render::Panel;
    host.runs = vec![view(snapshot)];
    host.panel_transcript = None;
    let mut h = mount(host);
    h.update(|s, _| panel_effect(s));
    assert!(h.state().asked.borrow().iter().any(|id| id == "run-1"));
    assert!(h.state().fetched.is_empty(), "a finished helper's summary is already saved; nothing is read again");
    assert!(h.by_role("article", "Code scout").is_none_or(|n| !n.key().contains("subagent-helper-chat")));
    assert!(h.elements().iter().any(|e| e.text.as_deref() == Some("What it was asked")));
    assert!(
        h.elements()
            .iter()
            .any(|e| e.text.as_deref().is_some_and(|t| plain(t).contains("The parser lives in src/parser.ts.")))
    );
    assert!(!h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("Saved view notice"))));
}

/// ts: Ask the main chat to retry puts the request in the message box once, without sending it
#[test]
fn ask_the_main_chat_to_retry_puts_the_request_in_the_message_box_once_without_sending_it() {
    let mut host = Host::new(
        helper(json!({ "state": "failed", "activity": null, "finishedAt": 3_000, "error": "Disk full" })),
        conversation(3, vec![message("Trying.", vec![read_step("completed")])]),
    );
    host.chat_id = "chat-retry".to_owned();
    host.store.reset(Some("chat-retry"));
    host.store.expand("run-1", None);
    host.handlers.ask_retry = true;
    let mut h = mount(host);
    let problem = keys::problem(HelperSurface::Panel);
    assert_eq!(
        text_of(&h, &problem).replace("Ask the main chat to retry", ""),
        "This helper couldn't finish. Disk full. It didn't change any files."
    );
    let retry = button_in(&h, &problem, "Ask the main chat to retry").expect("retry");
    assert!(h.click(&retry));
    h.settle();
    assert!(h.click(&retry));
    h.settle();
    assert_eq!(
        h.state().draft,
        "Please retry the helper \u{201c}Code scout\u{201d}. It failed after 1 step and didn't change any files.",
        "a second click does not add the request again"
    );
    assert_eq!(h.state().store.expanded_run_id(), None, "the main chat is shown again");
}

/// ts: Technical details open in view with focus, and show what the run used
#[test]
fn technical_details_open_in_view_with_focus_and_show_what_the_run_used() {
    let mut host =
        Host::new(helper(json!({ "context": "fork" })), conversation(2, vec![message("Looking around.", vec![])]));
    host.context_usage = Some(SubagentContextUsageV1 { tokens: 9_000, window: 10_000 });
    let mut h = mount(host);
    let toggle = keys::details_toggle(HelperSurface::Panel);
    assert!(h.by_role("button", "Technical details").is_some());
    assert!(!states(&a11y_node(&h, &toggle)).iter().any(|s| s == "expanded"));
    assert!(h.click(&toggle));
    h.settle();
    assert!(states(&a11y_node(&h, &toggle)).iter().any(|s| s == "expanded"));
    let details = keys::details(HelperSurface::Panel);
    assert!(h.by_role("region", "Technical details").is_some());
    assert!(h.focused().is_some_and(|k| k.ends_with(&details)), "opening the details moves focus to them");
    let text = text_of(&h, &details);
    assert!(text.contains("Started with this chat's context"), "{text}");
    assert!(text.contains("Turns2"), "{text}");
    assert!(text.contains("Tokens120"), "{text}");
    assert!(text.contains("test-model"));
    assert!(text.contains("run-1"));
    assert!(text_of(&h, &keys::context_usage(HelperSurface::Panel)).contains("90%"), "the context reading is listed");
    assert!(button_in(&h, &details, "Copy run ID").is_some());

    assert!(h.click(&toggle));
    h.settle();
    assert!(h.by_role("region", "Technical details").is_none());
}

/// ts: the side panel's chat closes the panel, shows a refresh problem with a retry, and announces nothing itself
#[test]
fn the_side_panels_chat_closes_the_panel_shows_a_refresh_problem_with_a_retry_and_announces_nothing_itself() {
    let mut host = Host::new(helper(json!({})), conversation(2, vec![message("Looking around.", vec![])]));
    host.handlers.close = true;
    host.handlers.back = true;
    host.handlers.retry_refresh = true;
    host.refresh_error = Some("Network down".to_owned());
    let mut h = mount(host);
    assert!(button(&h, "Back to main chat").is_none());
    click_button(&mut h, "Close");
    assert_eq!(h.state().calls, ["close"]);

    let refresh = keys::refresh_error(HelperSurface::Panel);
    assert!(text_of(&h, &refresh).contains("Couldn't load the latest steps"));
    let again = button_in(&h, &refresh, "Try again").expect("Try again");
    assert!(h.click(&again));
    h.settle();
    assert_eq!(h.state().calls, ["close", "retry-refresh:run-1"]);

    // The shared live announcer speaks for helpers; a second region would repeat it.
    h.update(|s, _| {
        s.run = helper(json!({ "state": "completed", "activity": null, "finishedAt": 3_000, "revision": 2 }));
        s.refresh_error = None;
        s.handlers.retry_refresh = false;
    });
    h.settle();
    fn live_texts(v: &Value, out: &mut Vec<String>) {
        if v.get("live").is_some() {
            out.push(v.to_string());
        }
        for c in v.get("children").and_then(Value::as_array).into_iter().flatten() {
            live_texts(c, out);
        }
    }
    let mut spoken = Vec::new();
    live_texts(&h.a11y(), &mut spoken);
    assert!(!spoken.iter().any(|t| t.contains("Code scout") || t.contains("Done")), "{spoken:?}");
}

fn expanded_store() -> SubagentHelperChatStore {
    let mut store = SubagentHelperChatStore::default();
    store.reset(Some("chat-1"));
    store.remember_saved("chat-1", conversation(3, vec![message("First look.", vec![])]));
    store
}

fn expanded_host(store: SubagentHelperChatStore) -> Host {
    let mut host = Host::new(helper(json!({})), conversation(1, vec![]));
    host.render = Render::Expanded;
    host.store = store;
    host
}

fn open_expanded(h: &mut Harness<Host>) {
    assert!(h.click(OPENER_KEY));
    h.settle();
    h.update(|s, _| s.expanded_effect());
    h.settle();
}

/// ts: Expand fills the pane, and Esc or Back returns focus to what opened it
#[test]
fn expand_fills_the_pane_and_esc_or_back_returns_focus_to_what_opened_it() {
    let mut h = mount(expanded_host(expanded_store()));
    h.focus(OPENER_KEY);
    open_expanded(&mut h);
    let heading = keys::heading(HelperSurface::Expanded);
    assert!(h.by_role("heading", "Code scout").is_some());
    assert!(h.focused().is_some_and(|k| k.ends_with(&heading)), "the helper chat takes focus");
    assert!(button(&h, "Expand").is_none());

    h.press("Escape");
    h.settle();
    assert!(h.by_role("article", "Code scout").is_none());
    assert!(h.focused().is_some_and(|k| k.ends_with(OPENER_KEY)));

    open_expanded(&mut h);
    click_button(&mut h, "Back to main chat");
    assert!(h.by_role("article", "Code scout").is_none());
    assert!(h.focused().is_some_and(|k| k.ends_with(OPENER_KEY)));
}

fn live_update(
    base: u64,
    revision: u64,
    entry_count: usize,
    index: usize,
    text: &str,
    started: f64,
) -> SubagentTranscriptUpdateV1 {
    SubagentTranscriptUpdateV1 {
        version: 1,
        run_id: "run-1".to_owned(),
        base_revision: base,
        revision,
        trimmed: false,
        entry_count,
        changes: vec![SubagentTranscriptChange {
            index,
            entry: SubagentTranscriptEntry::Message {
                text: text.to_owned(),
                steps: Vec::new(),
                started_at: started,
                finished_at: None,
            },
        }],
    }
}

fn sync_live(h: &mut Harness<Host>, update: SubagentTranscriptUpdateV1) {
    h.update(|s, _| {
        let mut live = aiden_transcript_core::subagent_transcript::LiveSubagentTranscripts::new();
        live.insert("run-1".to_owned(), update);
        s.store.sync_live("chat-1", Arc::new(live));
        s.expanded_effect();
    });
    h.settle();
}

/// ts: a window that joins late shows the saved conversation plus what streamed since
#[test]
fn a_window_that_joins_late_shows_the_saved_conversation_plus_what_streamed_since() {
    let mut h = mount(expanded_host(expanded_store()));
    open_expanded(&mut h);
    sync_live(&mut h, live_update(3, 4, 3, 2, "Found it in src/parser.ts.", 2_000.0));
    let text = text_of(&h, &article(HelperSurface::Expanded));
    assert!(text.contains("First look."), "{text}");
    assert!(text.contains("Found it in src/parser.ts."), "{text}");
}

/// ts: a gap in the streamed updates makes the expanded chat read the saved copy again
#[test]
fn a_gap_in_the_streamed_updates_makes_the_expanded_chat_read_the_saved_copy_again() {
    let mut h = mount(expanded_host(expanded_store()));
    open_expanded(&mut h);
    // Nothing streams to this window yet, so it reads the saved copy for this run state once.
    assert_eq!(h.state().fetched, [("run-1".to_owned(), "run:running:1".to_owned())]);
    sync_live(&mut h, live_update(5, 6, 4, 3, "Later.", 3_000.0));
    assert_eq!(
        h.state().fetched,
        [("run-1".to_owned(), "run:running:1".to_owned()), ("run-1".to_owned(), "gap:3".to_owned())]
    );
    let text = text_of(&h, &article(HelperSurface::Expanded));
    assert!(text.contains("First look."), "the saved copy stays on screen meanwhile");
}

/// ts: while expanded, an approval that is not this helper's shows a bar that goes to it
#[test]
fn while_expanded_an_approval_that_is_not_this_helpers_shows_a_bar_that_goes_to_it() {
    let mut store = expanded_store();
    store.sync_main_waiting("chat-1", false, true);
    let mut h = mount(expanded_host(store));
    open_expanded(&mut h);
    let bar = keys::main_waiting(HelperSurface::Expanded);

    // This helper's own approvals, however many, are answered inside its chat: no bar.
    h.update(|s, _| {
        s.store.sync_approvals(
            "chat-1",
            Arc::new(vec![run_grant("run-1", "own"), run_grant("run-1", "own-2")]),
            None,
            true,
        )
    });
    h.settle();
    assert!(!exists(&h, &bar));
    assert!(exists(&h, &keys::approval(HelperSurface::Expanded, true)));

    h.update(|s, _| {
        s.store.sync_approvals(
            "chat-1",
            Arc::new(vec![run_grant("run-1", "own"), run_grant("run-other", "main")]),
            None,
            true,
        )
    });
    h.settle();
    assert!(exists(&h, &bar), "an approval that is not this helper's shows the bar");
    assert_eq!(a11y_node(&h, &bar).get("role").and_then(Value::as_str), Some("note"));
    assert!(text_of(&h, &bar).contains("The main chat needs your approval."));
    assert!(exists(&h, &keys::approval(HelperSurface::Expanded, true)), "the helper's own approval still works");

    let go = button_in(&h, &bar, "Go to approval").expect("Go to approval");
    assert!(h.click(&go));
    h.settle();
    assert_eq!(h.state().store.expanded_run_id(), None, "the main chat is shown again");
    assert_eq!(h.state().focused, ["approval"], "focus goes to the approval waiting in the main chat");
}

/// ts: a question waiting in the main chat shows the bar, and Answer question goes to it
#[test]
fn a_question_waiting_in_the_main_chat_shows_the_bar_and_answer_question_goes_to_it() {
    let mut store = expanded_store();
    store.sync_main_waiting("chat-1", true, true);
    let mut h = mount(expanded_host(store));
    open_expanded(&mut h);
    let bar = keys::main_waiting(HelperSurface::Expanded);
    assert!(exists(&h, &bar));
    assert!(text_of(&h, &bar).contains("The main chat has a question for you."));
    let answer = button_in(&h, &bar, "Answer question").expect("Answer question");
    assert!(h.click(&answer));
    h.settle();
    assert_eq!(h.state().store.expanded_run_id(), None);
    assert_eq!(h.state().focused, ["question"]);
}

/// ts: the side panel shows a placeholder for the helper that fills the main chat
#[test]
fn the_side_panel_shows_a_placeholder_for_the_helper_that_fills_the_main_chat() {
    let snapshot = helper(json!({}));
    let mut host = Host::new(snapshot.clone(), conversation(1, vec![]));
    host.render = Render::Panel;
    host.runs = vec![view(snapshot)];
    host.panel_transcript = Some(conversation(2, vec![message("Looking around.", vec![])]));
    host.expanded_run_id = Some("run-1".to_owned());
    let h = mount(host);
    assert!(!exists(&h, &panel_article()), "the chat is shown once, not twice");
    assert!(h.by_role("heading", "Showing in the main chat").is_some());
    let placeholder = key_starting(&h, "subagent-helper-expanded-placeholder").expect("placeholder");
    assert!(text_of(&h, &placeholder).contains("\u{201c}Code scout\u{201d} is open in the main chat."));
    // The expanded chat's own footer is the one way back; the placeholder adds no second one.
    assert!(button(&h, "Back to main chat").is_none());
    assert!(h.state().calls.is_empty());
    // The helper list stays next to it.
    assert!(exists(&h, &roster_row_key("run-1")));
}

/// ts: a running helper opened before anything streamed to this window reads its conversation once
#[test]
fn a_running_helper_opened_before_anything_streamed_to_this_window_reads_its_conversation_once() {
    let snapshot = helper(json!({}));
    let mut host = Host::new(snapshot.clone(), conversation(1, vec![]));
    host.render = Render::Panel;
    host.runs = vec![view(snapshot)];
    let mut h = mount(host);
    h.update(|s, _| panel_effect(s));
    h.update(|s, _| {
        s.runs = vec![view(helper(json!({ "revision": 2, "activity": "Still reading" })))];
        panel_effect(s);
    });
    h.settle();
    assert_eq!(h.state().fetched, [("run-1".to_owned(), "join".to_owned())]);
}

/// ts: a window that does not run the chat reads the saved conversation again as the run moves and when it ends
#[test]
fn a_window_that_does_not_run_the_chat_reads_the_saved_conversation_again_as_the_run_moves_and_when_it_ends() {
    let snapshot = helper(json!({ "revision": 2 }));
    let mut host = Host::new(snapshot.clone(), conversation(1, vec![]));
    host.render = Render::Panel;
    host.runs = vec![view(snapshot)];
    host.panel_transcript = Some(conversation(2, vec![message("Looking around.", vec![])]));
    host.streaming_here = Some(false);
    let mut h = mount(host);
    h.update(|s, _| panel_effect(s));
    h.update(|s, _| {
        s.runs = vec![view(helper(json!({ "revision": 2 })))];
        panel_effect(s);
    });
    assert_eq!(h.state().fetched.len(), 1, "the same run state is read once");
    h.update(|s, _| {
        s.runs = vec![view(helper(json!({ "revision": 3, "activity": "Still reading" })))];
        panel_effect(s);
    });
    assert_eq!(h.state().fetched.len(), 2, "a new revision is read again");
    h.update(|s, _| {
        s.runs =
            vec![view(helper(json!({ "revision": 4, "state": "completed", "activity": null, "finishedAt": 5_000 })))];
        panel_effect(s);
    });
    assert_eq!(h.state().fetched.len(), 3, "the end of the run is read again");
    let reasons: BTreeSet<&String> = h.state().fetched.iter().map(|(_, reason)| reason).collect();
    assert_eq!(reasons.len(), 3);

    // The window that runs the chat gets every update streamed, so it reads nothing.
    let snapshot = helper(json!({ "revision": 3 }));
    let mut host = Host::new(snapshot.clone(), conversation(1, vec![]));
    host.render = Render::Panel;
    host.runs = vec![view(snapshot)];
    host.panel_transcript = Some(conversation(2, vec![message("Looking around.", vec![])]));
    host.streaming_here = Some(true);
    let mut streamed = mount(host);
    streamed.update(|s, _| panel_effect(s));
    assert!(streamed.state().fetched.is_empty());
}

/// ts: when reading a helper's saved conversation fails, the side panel says so and offers Try again
#[test]
fn when_reading_a_helpers_saved_conversation_fails_the_side_panel_says_so_and_offers_try_again() {
    // A window that joined late has nothing to show yet; one that missed updates shows its older copy.
    for transcript in [None, Some(conversation(2, vec![message("Looking around.", vec![])]))] {
        let label = if transcript.is_some() { "older copy" } else { "nothing yet" };
        let snapshot = helper(json!({}));
        let mut host = Host::new(snapshot.clone(), conversation(1, vec![]));
        host.render = Render::Panel;
        host.runs = vec![view(snapshot)];
        host.panel_transcript = transcript;
        host.streaming_here = Some(false);
        host.refresh_failed = true;
        let mut h = mount(host);
        let refresh = key_starting(&h, "subagent-helper-refresh-error")
            .unwrap_or_else(|| panic!("the failed read is shown, not swallowed ({label})"));
        let again = button_in(&h, &refresh, "Try again").expect("Try again");
        assert!(h.click(&again));
        h.settle();
        assert_eq!(h.state().calls, ["retry-refresh:run-1"]);
    }
}

/// ts: Slice A3 live controls: active background Stop, Steer input, foreground Detach, terminal Run again, and confirmed Discard worktree
#[test]
fn slice_a3_live_controls_active_background_stop_steer_input_foreground_detach_terminal_run_again_and_confirmed_discard_worktree()
 {
    // 1. Active foreground run offers Detach to background + compact Steer input + Stop.
    let mut host = Host::new(
        helper(json!({ "execution": "foreground", "state": "running", "depth": 1, "context": "fresh" })),
        conversation(2, vec![message("Working on task.", vec![])]),
    );
    host.handlers = HelperChatHandlers { stop: true, steer: true, detach: true, ..HelperChatHandlers::default() };
    let mut h = mount(host);
    let input = h.by_label("Steer Code scout").map(|n| n.key().to_owned()).expect("steer input");
    h.focus(&input);
    h.type_text("Prioritize auth tests");
    h.settle();
    click_button(&mut h, "Send guidance to Code scout");
    assert_eq!(h.state().calls, ["steer:run-1:Prioritize auth tests"]);
    click_button(&mut h, "Detach Code scout to background");
    assert_eq!(h.state().calls[1..], ["detach:run-1"]);

    // 2. Active background run allows Stop + Steer, and does not show Detach.
    h.update(|s, _| {
        s.run = helper(json!({ "execution": "background", "state": "running", "depth": 1, "context": "fresh" }));
        s.transcript = conversation(2, vec![message("Running in background.", vec![])]);
    });
    h.settle();
    assert!(button(&h, "Detach Code scout to background").is_none());
    click_button(&mut h, "Stop Code scout");
    assert_eq!(h.state().calls[2..], ["stop:run-1"]);

    // 3. Terminal background run with retained dirty worktree offers Run again, View diff, and two-step Discard worktree.
    h.update(|s, _| {
        s.run = helper(json!({
            "execution": "background", "state": "completed", "activity": null, "finishedAt": 3_500, "revision": 3,
            "worktreeSummary": {
                "branch": "aiden/subagent-refactor", "disposition": "retained_dirty", "changedFileCount": 1,
                "aheadCommitCount": 0, "changedFiles": ["src/auth.ts"], "statLine": "1 file changed, 5 insertions(+)",
            },
        }));
        s.transcript = conversation(3, vec![message("Finished refactor.", vec![])]);
        s.handlers = HelperChatHandlers {
            retry: true,
            discard_worktree: true,
            read_worktree_diff: true,
            ..HelperChatHandlers::default()
        };
    });
    h.settle();
    click_button(&mut h, "Run Code scout again");
    assert_eq!(h.state().calls[3..], ["retry:run-1"]);

    click_button(&mut h, "View diff");
    assert_eq!(h.state().calls.iter().filter(|c| *c == "diff").count(), 1);
    assert!(h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("+export const ok = true;"))));

    // Clicking Discard worktree opens confirmation without discarding yet.
    click_button(&mut h, "Discard worktree");
    assert!(!h.state().calls.iter().any(|c| c.starts_with("discard:")));
    click_button(&mut h, "Confirm discard");
    assert!(h.state().calls.iter().any(|c| c == "discard:run-1"));
}

/// ts: Slice A4 inline SubagentEscalationCard renders helper question options & custom reply cleanly separate from approvals
#[test]
fn slice_a4_inline_subagent_escalation_card_renders_helper_question_options_custom_reply_cleanly_separate_from_approvals()
 {
    let pending: SubagentPendingEscalationView = serde_json::from_value(json!({
        "escalationId": "esc-ui-1", "runId": "run-1", "chatId": "chat-1", "workspaceId": "workspace-1",
        "role": "implementer", "label": "Migration helper", "execution": "background", "kind": "interview_request",
        "summary": "Should I target staging or production?",
        "activity": "Waiting: Should I target staging or production?",
        "options": ["Target staging", "Pause for review"], "createdAt": 2_000, "expiresAt": 1_802_000,
    }))
    .expect("escalation");
    let mut host = Host::new(
        helper(json!({ "execution": "background", "state": "needs_attention", "activity": "Waiting for your answer" })),
        conversation(2, vec![message("Checking database targets.", vec![])]),
    );
    host.pending_escalation = Some(pending);
    host.handlers.answer_escalation = true;
    let mut h = mount(host);

    let card = keys::escalation(HelperSurface::Panel);
    assert!(exists(&h, &card), "renders inline escalation card");
    assert!(
        !exists(&h, &keys::approval(HelperSurface::Panel, false))
            && !exists(&h, &keys::approval(HelperSurface::Panel, true)),
        "never mixes with tool approval card"
    );
    assert!(text_of(&h, &card).contains("Should I target staging or production?"));

    // Clicking a quick-choice option pill submits that option directly.
    let option = button_in(&h, &card, "Target staging").expect("option");
    assert!(h.click(&option));
    h.settle();
    assert_eq!(h.state().calls, ["answer:esc-ui-1:Target staging"]);

    // Submitting a custom free-form reply also works.
    let input = h.by_label("Reply to Migration helper").map(|n| n.key().to_owned()).expect("reply input");
    h.focus(&input);
    h.type_text("Run dry-run first");
    h.settle();
    let reply = button_in(&h, &card, "Reply").expect("Reply");
    assert!(h.click(&reply));
    h.settle();
    assert_eq!(h.state().calls, ["answer:esc-ui-1:Target staging", "answer:esc-ui-1:Run dry-run first"]);
}
