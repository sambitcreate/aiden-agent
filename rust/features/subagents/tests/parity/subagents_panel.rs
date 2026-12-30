//! port-of: renderer/components/subagents-panel.test.tsx

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use aiden_feature_subagents::copy::{CopyButtonHost, CopyButtons};
use aiden_feature_subagents::detail::{
    SUBAGENT_DETAIL_HEADING_KEY, SubagentDetailHost, SubagentDetailProps, SubagentDetailScroll,
    SubagentRefreshErrorKind, subagent_detail, subagent_detail_jump_latest_key,
};
use aiden_feature_subagents::panel::SUBAGENT_EMPTY_HEADING_KEY;
use aiden_feature_subagents::{SubagentsPanelHost, SubagentsPanelProps, roster_row_key, view as panel_view};
use aiden_rune_test::Harness;
use aiden_subagents::wire::SubagentRunSnapshot;
use aiden_theme::Scheme;
use aiden_transcript_core::subagent_context_usage::{
    SubagentContextUsageByRunId, SubagentContextUsageV1, active_subagent_context_usage, subagent_context_usage_labels,
};
use aiden_transcript_core::subagent_tree::build_subagent_tree;
use aiden_transcript_core::subagent_view::{
    SubagentRunView, SubagentViewState, snapshot_fields, subagent_milestone_label,
};
use aiden_transcript_core::subagent_view_state::{
    SubagentSnapshotArg, SubagentSnapshotOwner, merge_subagent_snapshots,
};
use aiden_ui::{Pal, Type};
use rune::{Cx, El, col, el};
use serde_json::{Value, json};

/// `run(runId, extra)`: a version 1 snapshot.
fn run(run_id: &str, extra: Value) -> Value {
    let mut obj = json!({
        "version": 1, "runId": run_id, "groupId": "group-1", "generationId": "generation-1",
        "childId": format!("child-{run_id}"), "chatId": "chat-1", "workspaceId": "workspace-1", "revision": 1,
        "role": "scout", "label": "Code scout", "taskPreview": "Review the renderer integration",
        "state": "running", "activity": "Reading component boundaries", "startedAt": 1_000, "updatedAt": 2_000,
        "modelId": "test-model", "turns": 2, "tools": 3, "tokens": 120, "warnings": [],
    });
    merge(&mut obj, extra);
    obj
}

/// `v2Run(extra)`.
fn v2_run(extra: Value) -> Value {
    let mut obj = run("v2-run", json!({}));
    merge(
        &mut obj,
        json!({ "version": 2, "depth": 1, "execution": "foreground", "context": "fresh", "authorityRevision": 3 }),
    );
    merge(&mut obj, extra);
    obj
}

fn merge(obj: &mut Value, extra: Value) {
    for (key, value) in extra.as_object().unwrap() {
        if value.is_null() {
            obj.as_object_mut().unwrap().remove(key);
        } else {
            obj[key] = value.clone();
        }
    }
}

fn state_of(name: &str) -> SubagentViewState {
    match name {
        "queued" => SubagentViewState::Queued,
        "starting" => SubagentViewState::Starting,
        "running" => SubagentViewState::Running,
        "needs_attention" => SubagentViewState::NeedsAttention,
        "completed" => SubagentViewState::Completed,
        "failed" => SubagentViewState::Failed,
        "timed_out" => SubagentViewState::TimedOut,
        "interrupted" => SubagentViewState::Interrupted,
        "stopped" => SubagentViewState::Stopped,
        _ => SubagentViewState::Unknown,
    }
}

/// `view(snapshot)`.
fn view(snapshot: Value) -> SubagentRunView {
    let state = state_of(snapshot["state"].as_str().unwrap());
    let terminal = snapshot.get("finishedAt").is_some();
    let sort_key = format!("{}:{}", snapshot["startedAt"], snapshot["runId"].as_str().unwrap());
    let snapshot: SubagentRunSnapshot = serde_json::from_value(snapshot).expect("snapshot");
    let fields = snapshot_fields(&snapshot);
    SubagentRunView {
        run_id: fields.run_id.to_owned(),
        generation_id: fields.generation_id.to_owned(),
        label: fields.label.to_owned(),
        role: Some(fields.role),
        state,
        terminal,
        sort_key,
        reference_message_id: None,
        snapshot: Some(snapshot),
    }
}

struct Panel {
    runs: Vec<SubagentRunView>,
    selected: Option<String>,
    compact: bool,
    tree_expansion: BTreeMap<String, bool>,
    lane_expansion: BTreeMap<String, bool>,
    stop_pending: BTreeSet<String>,
    selections: Vec<String>,
    /// `onResumeWorkflow` is passed.
    can_resume: bool,
    resuming: BTreeSet<String>,
    resumed: Vec<String>,
    context_usage: SubagentContextUsageByRunId,
    /// `compact` (narrow layout).
    narrow: bool,
    selected_run_snapshot: Option<SubagentRunSnapshot>,
    handoffs: Vec<aiden_transcript_core::subagent_view_state::ValidatedSubagentSnapshot>,
    detail_loading: bool,
    detail_error: Option<String>,
    stop_errors: BTreeMap<String, String>,
    /// `onStopRun` is passed.
    can_stop: bool,
    can_retry_detail: bool,
    now_ms: f64,
    stops: Vec<String>,
    copy: CopyButtons,
    helper_ui: [aiden_feature_subagents::helper_chat::HelperChatUi; 2],
    /// The mounted container's width (`style="width: …px"`).
    width: f32,
    focus_surface: Option<SubagentPanelFocusSurface>,
    scroll: SubagentDetailScroll,
    /// Mounts a focusable control beside the panel (`mounted.outside`).
    outside: bool,
}

impl SubagentsPanelHost for Panel {
    fn subagents_focus_surface(&self) -> Option<SubagentPanelFocusSurface> {
        self.focus_surface
    }
    fn subagents_set_focus_surface(&mut self, surface: Option<SubagentPanelFocusSurface>) {
        self.focus_surface = surface;
    }
    fn subagents_select_run(&mut self, run_id: &str) {
        self.selected = Some(run_id.to_owned());
        self.compact = true;
        self.selections.push(run_id.to_owned());
    }
    fn subagents_back_to_list(&mut self) {
        self.compact = false;
    }
    fn subagents_tree_expansion(&self) -> &BTreeMap<String, bool> {
        &self.tree_expansion
    }
    fn subagents_set_tree_expansion(&mut self, expansion: BTreeMap<String, bool>) {
        self.tree_expansion = expansion;
    }
    fn subagents_toggle_lane(&mut self, lane_key: &str, expanded: bool) {
        self.lane_expansion.insert(lane_key.to_owned(), !expanded);
    }
    fn subagents_resume_workflow(&mut self, workflow_id: &str) {
        self.resumed.push(workflow_id.to_owned());
        self.resuming.insert(workflow_id.to_owned());
    }
}

impl CopyButtonHost for Panel {
    fn copy_buttons(&self) -> &CopyButtons {
        &self.copy
    }
    fn copy_buttons_mut(&mut self) -> &mut CopyButtons {
        &mut self.copy
    }
    #[allow(clippy::cast_possible_truncation)]
    fn copy_now_ms(&self) -> i64 {
        self.now_ms as i64
    }
}

impl aiden_feature_subagents::helper_chat::SubagentHelperChatHost for Panel {
    fn helper_chat_ui(
        &self,
        surface: aiden_feature_subagents::helper_chat::HelperSurface,
    ) -> &aiden_feature_subagents::helper_chat::HelperChatUi {
        &self.helper_ui[usize::from(surface == aiden_feature_subagents::helper_chat::HelperSurface::Expanded)]
    }
    fn helper_chat_ui_mut(
        &mut self,
        surface: aiden_feature_subagents::helper_chat::HelperSurface,
    ) -> &mut aiden_feature_subagents::helper_chat::HelperChatUi {
        &mut self.helper_ui[usize::from(surface == aiden_feature_subagents::helper_chat::HelperSurface::Expanded)]
    }
}

impl SubagentDetailHost for Panel {
    fn subagent_detail_stop(&mut self, run: SubagentRunSnapshot, _tx: &mut rune::Tx) {
        self.stops.push(snapshot_fields(&run).run_id.to_owned());
    }
    fn subagent_detail_scroll(&self) -> Option<&SubagentDetailScroll> {
        Some(&self.scroll)
    }
    fn subagent_detail_scroll_mut(&mut self) -> Option<&mut SubagentDetailScroll> {
        Some(&mut self.scroll)
    }
}

fn render(s: &Panel, _cx: &mut Cx<Panel>) -> El {
    let (p, t) = (Pal::fallback(Scheme::Light), Type::at(14.0, 13.0));
    let props = SubagentsPanelProps {
        runs: &s.runs,
        selected_run_id: s.selected.as_deref(),
        compact_detail: s.compact,
        tree_expansion: &s.tree_expansion,
        lane_expansion: &s.lane_expansion,
        stop_pending: &s.stop_pending,
        context_usage: Arc::clone(&s.context_usage),
        now_ms: s.now_ms,
        reduced_motion: true,
        detail: None,
        can_resume: s.can_resume,
        resuming_workflow_ids: &s.resuming,
        compact: s.narrow,
        selected_run_snapshot: s.selected_run_snapshot.as_ref(),
        handoff_snapshots: &s.handoffs,
        detail_loading: s.detail_loading,
        detail_error: s.detail_error.as_deref(),
        effect_activity: &[],
        stop_errors: &s.stop_errors,
        can_stop: s.can_stop,
        can_retry_detail: s.can_retry_detail,
        transcript_refresh_failed: false,
        can_retry_transcript: false,
        markdown: None,
        helper_chat: None,
    };
    let panel = col().w(s.width).h(900.0).child(panel_view::<Panel>(s, props, &p, &t));
    if !s.outside {
        return panel;
    }
    col().child(panel).child(el().key(OUTSIDE_KEY).role("button").label("Outside").focusable(true).size(40.0, 20.0))
}

/// `mounted.outside`: a control outside Subagents.
const OUTSIDE_KEY: &str = "outside-subagents";

fn panel_host(runs: Vec<SubagentRunView>, selected: &str) -> Panel {
    Panel {
        runs,
        selected: Some(selected.to_owned()),
        compact: false,
        tree_expansion: BTreeMap::new(),
        lane_expansion: BTreeMap::new(),
        stop_pending: BTreeSet::new(),
        selections: Vec::new(),
        can_resume: false,
        resuming: BTreeSet::new(),
        resumed: Vec::new(),
        context_usage: Arc::default(),
        narrow: false,
        selected_run_snapshot: None,
        handoffs: Vec::new(),
        detail_loading: false,
        detail_error: None,
        stop_errors: BTreeMap::new(),
        can_stop: false,
        can_retry_detail: false,
        now_ms: 2_000.0,
        stops: Vec::new(),
        copy: CopyButtons::new(),
        helper_ui: Default::default(),
        width: 420.0,
        focus_surface: None,
        scroll: SubagentDetailScroll::default(),
        outside: false,
    }
}

fn mount_panel(host: Panel) -> Harness<Panel> {
    let mut h = Harness::mount(host, render, (480.0, 900.0), false);
    h.settle();
    h
}

fn mount(runs: Vec<SubagentRunView>, selected: &str) -> Harness<Panel> {
    mount_with(runs, selected, false)
}

fn mount_with(runs: Vec<SubagentRunView>, selected: &str, can_resume: bool) -> Harness<Panel> {
    mount_host(runs, selected, can_resume, Arc::default())
}

fn mount_host(
    runs: Vec<SubagentRunView>,
    selected: &str,
    can_resume: bool,
    context_usage: SubagentContextUsageByRunId,
) -> Harness<Panel> {
    let mut host = panel_host(runs, selected);
    host.can_resume = can_resume;
    host.context_usage = context_usage;
    mount_panel(host)
}

/// Every accessibility node, depth first.
fn nodes(h: &Harness<Panel>) -> Vec<Value> {
    fn walk(v: &Value, out: &mut Vec<Value>) {
        out.push(v.clone());
        for child in v.get("children").and_then(Value::as_array).into_iter().flatten() {
            walk(child, out);
        }
    }
    let mut out = Vec::new();
    walk(&h.a11y(), &mut out);
    out
}

fn node_by_key(h: &Harness<Panel>, key: &str) -> Value {
    nodes(h)
        .into_iter()
        .find(|n| n.get("key").and_then(Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
        .unwrap_or_else(|| panic!("no node keyed {key}: {}", h.a11y()))
}

fn states(node: &Value) -> Vec<String> {
    node.get("states")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

fn named(h: &Harness<Panel>, role: &str) -> Vec<String> {
    nodes(h)
        .into_iter()
        .filter(|n| n.get("role").and_then(Value::as_str) == Some(role))
        .filter_map(|n| n.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

fn has_text(h: &Harness<Panel>, needle: &str) -> bool {
    h.elements().iter().any(|e| e.text.as_deref() == Some(needle))
}

/// ts: the roster separates active and terminal runs without color-only status
#[test]
fn the_roster_separates_active_and_terminal_runs_without_color_only_status() {
    let active = view(run("active", json!({})));
    let done = view(run(
        "done",
        json!({ "label": "Final reviewer", "role": "reviewer", "state": "completed", "finishedAt": 3_000 }),
    ));
    let groups = build_subagent_tree(&[done.clone(), active.clone()]);
    let ids = |nodes: &[aiden_transcript_core::subagent_tree::SubagentTreeNode]| -> Vec<String> {
        nodes.iter().map(|n| n.run.run_id.clone()).collect()
    };
    assert_eq!((ids(&groups.active), ids(&groups.done)), (vec!["active".to_owned()], vec!["done".to_owned()]));

    let h = mount(vec![done, active], "active");
    assert!(has_text(&h, "Active · 1"));
    assert!(has_text(&h, "Done · 1"));
    let items = named(&h, "tree-item");
    assert!(items.iter().any(|n| n == "Code scout, scout, Running"), "{items:?}");
    assert!(items.iter().any(|n| n == "Final reviewer, reviewer, Done"), "{items:?}");
    let all_states: Vec<Vec<String>> =
        nodes(&h).iter().filter(|n| n.get("role").and_then(Value::as_str) == Some("tree-item")).map(states).collect();
    assert_eq!(all_states.iter().filter(|s| s.iter().any(|s| s == "selected")).count(), 1);
    assert_eq!(all_states.iter().filter(|s| s.iter().any(|s| s == "unselected")).count(), 1);

    // `role="tree"`, `role="treeitem"`, `aria-level`, `aria-posinset`, `aria-setsize`, and focus
    // moves inside the tree (the Rust tree is a focus group; its rows take the arrow keys).
    assert_eq!(named(&h, "tree"), ["Subagent run hierarchy"]);
    for key in ["active", "done"] {
        let row = node_by_key(&h, &roster_row_key(key));
        assert_eq!(row.get("role").and_then(Value::as_str), Some("tree-item"));
        assert_eq!(row.get("level").and_then(Value::as_u64), Some(1));
        assert_eq!(row.get("position").and_then(Value::as_u64), Some(1));
        assert_eq!(row.get("setSize").and_then(Value::as_u64), Some(1));
    }
}

/// ts: the roster renders strict V2 nesting as an expanded semantic tree with roving focus
#[test]
fn the_roster_renders_strict_v2_nesting_as_an_expanded_semantic_tree_with_roving_focus() {
    let parent = v2_run(json!({
        "runId": "parent", "childId": "child-parent", "label": "Parent planner", "role": "planner",
        "state": "completed", "finishedAt": 3_000,
    }));
    let child = v2_run(json!({
        "runId": "nested", "childId": "child-nested", "groupId": "parent:nested-1", "label": "Nested scout",
        "parentRunId": "parent", "depth": 2, "state": "running", "activity": "Inspecting nested evidence",
        "finishedAt": null,
    }));
    let h = mount(vec![view(parent), view(child)], "nested");
    assert_eq!(named(&h, "tree"), ["Subagent run hierarchy"]);
    let parent_row = node_by_key(&h, &roster_row_key("parent"));
    let nested_row = node_by_key(&h, &roster_row_key("nested"));
    assert_eq!(parent_row.get("level").and_then(Value::as_u64), Some(1));
    assert_eq!(nested_row.get("level").and_then(Value::as_u64), Some(2));
    assert!(states(&parent_row).iter().any(|s| s == "expanded"), "{parent_row}");
    assert!(named(&h, "group").iter().any(|n| n == "Children of Parent planner"));
    assert!(
        parent_row
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|n| n.starts_with("Parent planner, planner, Done, 1 active descendant")),
        "{parent_row}"
    );
    assert!(has_text(&h, "1 active · Done"));
    // Roving focus: the selected row is the tree's one tab stop.
    assert!(states(&nested_row).iter().any(|s| s == "selected"), "{nested_row}");
    assert!(states(&parent_row).iter().any(|s| s == "unselected"), "{parent_row}");
}

/// ts: SubagentRoster renders explicit Resume button when canResumeWorkflow is true and SubagentDetail labels stage_reused milestone (Slice D3)
#[test]
fn the_roster_renders_an_explicit_resume_button_and_the_detail_labels_a_reused_stage() {
    let resumable_stage = v2_run(json!({
        "runId": "wf-res-1", "role": "implementer", "label": "Build API", "state": "interrupted",
        "finishedAt": 2_500, "milestones": ["stage_reused"], "canResumeWorkflow": true,
        "workflow": {
            "workflowId": "wf-resume-ui-1", "workflowLabel": "Nightly Pipeline", "laneId": "lane-api",
            "laneLabel": "API Lane", "laneIndex": 0, "stageKey": "build", "stageIndex": 0, "stageCount": 2,
            "laneStatus": "completed", "isolation": "lane-worktree",
        },
    }));
    let owner = SubagentSnapshotOwner { chat_id: "chat-1".to_owned(), workspace_id: Some("workspace-1".to_owned()) };
    let merged = merge_subagent_snapshots([], [SubagentSnapshotArg::Raw(&resumable_stage)], &owner);
    assert_eq!(merged.len(), 1);
    let runs: Vec<SubagentRunView> =
        merged.iter().map(|s| view(serde_json::to_value(&**s).expect("snapshot json"))).collect();

    // `data-subagent-resume-workflow="wf-resume-ui-1"` and `>Resume<`.
    let mut h = mount_with(runs.clone(), "wf-res-1", true);
    let resume = node_by_key(&h, "subagent-resume-workflow-wf-resume-ui-1");
    assert_eq!(resume.get("name").and_then(Value::as_str), Some("Resume workflow Nightly Pipeline"));
    assert!(has_text(&h, "Resume"));
    // The control resumes that workflow and reads "Resuming…" while it is in flight.
    assert!(h.click("subagent-resume-workflow-wf-resume-ui-1"));
    h.settle();
    assert_eq!(h.state().resumed, ["wf-resume-ui-1"]);
    assert!(has_text(&h, "Resuming…"));
    // Without `onResumeWorkflow` there is no Resume control.
    let h = mount_with(runs, "wf-res-1", false);
    assert!(!has_text(&h, "Resume"));

    // `<SubagentDetail run={merged[0]} />` lists the run's milestones in plain words.
    let SubagentRunSnapshot::V2(v2) = &*merged[0] else { panic!("a version 2 snapshot") };
    let labels: Vec<&str> = v2.milestones.iter().flatten().map(|kind| subagent_milestone_label(*kind, false)).collect();
    assert_eq!(labels, ["Reused verified stage"]);
}

/// ts: live context readings show only on active roster rows and the running detail
#[test]
fn live_context_readings_show_only_on_active_roster_rows_and_the_running_detail() {
    let active = view(run("active", json!({})));
    let hot = view(run("hot", json!({ "label": "Deep scout" })));
    let done = view(run("done", json!({ "label": "Final reviewer", "state": "completed", "finishedAt": 3_000 })));
    let reading = |tokens| SubagentContextUsageV1 { tokens, window: 200_000 };
    let readings: SubagentContextUsageByRunId = Arc::new(
        [("active", reading(84_000)), ("hot", reading(170_000)), ("done", reading(190_000))]
            .into_iter()
            .map(|(id, usage)| (id.to_owned(), usage))
            .collect(),
    );
    let shown = active_subagent_context_usage(
        &[(active.run_id.as_str(), active.state), (hot.run_id.as_str(), hot.state), (done.run_id.as_str(), done.state)],
        &readings,
    );

    let h = mount_host(vec![active, hot, done], "active", false, Arc::new(shown.clone()));
    let items = named(&h, "tree-item");
    assert!(
        items.iter().any(|n| n == "Code scout, scout, Running, context 42 percent, 84K of 200K tokens"),
        "{items:?}"
    );
    let description = |key: &str| node_by_key(&h, key).get("description").and_then(Value::as_str).map(str::to_owned);
    assert_eq!(
        description("subagent-context-usage-active").as_deref(),
        Some("Context window: 84K / 200K tokens (42%)")
    );
    assert_eq!(description("subagent-context-usage-hot").as_deref(), Some("Context window: 170K / 200K tokens (85%)"));
    assert!(items.iter().any(|n| n == "Final reviewer, scout, Done"), "{items:?}");
    assert!(!h.a11y().to_string().contains("subagent-context-usage-done"));
    assert!(!h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("95%"))));

    // `<SubagentDetail contextUsage={shown.get(active.runId)} />` (the host-drawn detail) shows
    // "Context window: 84K / 200K tokens (42%)"; a run without a reading shows none.
    let labels = subagent_context_usage_labels(shown["active"]);
    assert_eq!(
        format!("Context window: {} ({})", labels.amount, labels.percent),
        "Context window: 84K / 200K tokens (42%)"
    );
    assert!(!shown.contains_key("done"));
}

fn stage(
    run_id: &str,
    role: &str,
    label: &str,
    state: &str,
    finished_at: u64,
    milestones: Value,
    workflow: Value,
) -> Value {
    v2_run(json!({
        "runId": run_id, "role": role, "label": label, "state": state, "finishedAt": finished_at,
        "updatedAt": finished_at, "milestones": milestones, "workflow": workflow,
    }))
}

/// The visible text drawn inside the element keyed `key`.
fn text_within(h: &Harness<Panel>, key: &str) -> String {
    let Some(node) = h.by_key(key) else { return String::new() };
    let [nx, ny, nw, nh] = node.info.rect;
    h.elements()
        .into_iter()
        .filter(|e| {
            let [x, y, w, hh] = e.rect;
            !e.inert && x >= nx - 0.5 && y >= ny - 0.5 && x + w <= nx + nw + 0.5 && y + hh <= ny + nh + 0.5
        })
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join(" ")
}

/// ts: SubagentRoster and SubagentDetail render Slice D1 WorkflowNode -> LaneNode -> StageNode hierarchy with semantic pills, steppers, and workflow milestones
#[test]
fn the_roster_renders_the_workflow_lane_stage_hierarchy_with_pills_steppers_and_milestones() {
    let lane_api = |stage_key: &str, stage_index: u32, lane_status: &str, extra: Value| {
        let mut wf = json!({
            "workflowId": "wf-e2e-1", "workflowLabel": "Release Pipeline", "laneId": "lane-api", "laneLabel": "API Lane",
            "laneIndex": 0, "stageKey": stage_key, "stageIndex": stage_index, "stageCount": 2, "laneStatus": lane_status,
            "isolation": "lane-worktree",
        });
        merge(&mut wf, extra);
        wf
    };
    let lane_ui = |stage_key: &str, stage_index: u32| {
        json!({
            "workflowId": "wf-e2e-1", "workflowLabel": "Release Pipeline", "laneId": "lane-ui", "laneLabel": "UI Lane",
            "laneIndex": 1, "stageKey": stage_key, "stageIndex": stage_index, "stageCount": 2, "laneStatus": "completed",
        })
    };
    let mut blocked_review = stage(
        "wf-run-1",
        "reviewer",
        "Review API",
        "completed",
        2_500,
        json!(["workflow_started", "reading", "lane_blocked"]),
        lane_api("review", 0, "blocked", json!({ "blockedByStageKey": "review" })),
    );
    merge(&mut blocked_review, json!({ "activity": "Blocked on verdict" }));
    let mut skipped_fix = stage(
        "wf-run-2",
        "implementer",
        "Fix API",
        "stopped",
        2_501,
        json!(["stage_skipped"]),
        lane_api(
            "fix",
            1,
            "skipped",
            json!({
                "blockedByStageKey": "review", "skipReason": "Skipped because stage review blocked the lane.",
            }),
        ),
    );
    merge(&mut skipped_fix, json!({ "activity": "Skipped: blocked by review" }));
    let mut completed_ui_scout = stage(
        "wf-run-3",
        "scout",
        "Audit UI",
        "completed",
        2_600,
        json!(["workflow_started", "stage_completed"]),
        lane_ui("scout", 0),
    );
    merge(&mut completed_ui_scout, json!({ "activity": "Done" }));
    let mut completed_ui_plan =
        stage("wf-run-4", "planner", "Plan UI", "completed", 2_800, json!(["stage_completed"]), lane_ui("plan", 1));
    merge(&mut completed_ui_plan, json!({ "activity": "Done" }));

    let owner = SubagentSnapshotOwner { chat_id: "chat-1".to_owned(), workspace_id: Some("workspace-1".to_owned()) };
    let raw = [&blocked_review, &skipped_fix, &completed_ui_scout, &completed_ui_plan];
    let merged = merge_subagent_snapshots([], raw.map(SubagentSnapshotArg::Raw), &owner);
    assert_eq!(merged.len(), 4);
    let views: Vec<SubagentRunView> =
        merged.iter().map(|s| view(serde_json::to_value(&**s).expect("snapshot json"))).collect();
    let h = mount(views, "wf-run-1");

    // `data-subagent-workflow="wf-e2e-1"`, `Release Pipeline`.
    assert_eq!(
        node_by_key(&h, "subagent-workflow-wf-e2e-1").get("name").and_then(Value::as_str),
        Some("Pipeline Release Pipeline")
    );
    assert!(has_text(&h, "Release Pipeline · 2 lanes"));
    // The blocked API lane: stepper 1/2, Blocked pill; its skipped fix stage shows (blocked lanes open).
    assert!(h.by_key("subagent-workflow-lane-lane-api").is_some());
    assert!(h.by_key("subagent-workflow-stepper-lane-api-1/2").is_some());
    assert_eq!(text_within(&h, "subagent-workflow-pill-lane-api"), "Blocked");
    assert!(text_within(&h, "subagent-workflow-stage-fix").contains("Skipped"));
    // The completed UI lane: stepper 2/2, Done pill.
    assert!(h.by_key("subagent-workflow-lane-lane-ui").is_some());
    assert!(h.by_key("subagent-workflow-stepper-lane-ui-2/2").is_some());
    assert_eq!(text_within(&h, "subagent-workflow-pill-lane-ui"), "Done");

    // `SubagentDetail` (not yet a Rust component) names the run's workflow milestones in words.
    let SubagentRunSnapshot::V2(v2) = &*merged[0] else { panic!("a version 2 snapshot") };
    assert_eq!(v2.run_id, "wf-run-1");
    let labels: Vec<&str> = v2.milestones.iter().flatten().map(|kind| subagent_milestone_label(*kind, false)).collect();
    assert!(labels.contains(&"Started workflow lane"));
    assert!(labels.contains(&"Blocked lane"));
}

// ── SubagentDetail rendered alone (`renderToStaticMarkup(<SubagentDetail … />)`) ──

struct DetailCase {
    run: SubagentRunSnapshot,
    effects: Vec<aiden_subagents::wire::SubagentEffectActivityV1>,
    can_stop: bool,
    stop_pending: bool,
    stop_error: Option<String>,
    presentation: Option<aiden_transcript_core::subagent_view_state::SubagentRunPresentation>,
    refreshing: bool,
    refresh_error: Option<String>,
    can_retry_refresh: bool,
    now_ms: i64,
    copy: CopyButtons,
    stops: Vec<String>,
}

impl CopyButtonHost for DetailCase {
    fn copy_buttons(&self) -> &CopyButtons {
        &self.copy
    }
    fn copy_buttons_mut(&mut self) -> &mut CopyButtons {
        &mut self.copy
    }
    fn copy_now_ms(&self) -> i64 {
        self.now_ms
    }
}

impl SubagentDetailHost for DetailCase {
    fn subagent_detail_stop(&mut self, run: SubagentRunSnapshot, _tx: &mut rune::Tx) {
        self.stops.push(snapshot_fields(&run).run_id.to_owned());
    }
}

fn detail_case(run: Value) -> DetailCase {
    DetailCase {
        run: serde_json::from_value(run).expect("snapshot"),
        effects: Vec::new(),
        can_stop: false,
        stop_pending: false,
        stop_error: None,
        presentation: None,
        refreshing: false,
        refresh_error: None,
        can_retry_refresh: false,
        now_ms: 4_000,
        copy: CopyButtons::new(),
        stops: Vec::new(),
    }
}

fn render_detail(s: &DetailCase, _cx: &mut Cx<DetailCase>) -> El {
    let (p, t) = (Pal::fallback(Scheme::Light), Type::at(14.0, 13.0));
    let theme = aiden_markdown::MarkdownTheme::fallback(Scheme::Light);
    let props = SubagentDetailProps {
        run: &s.run,
        effect_activity: &s.effects,
        can_stop: s.can_stop,
        stop_pending: s.stop_pending,
        stop_error: s.stop_error.as_deref(),
        presentation: s.presentation.as_ref(),
        refreshing: s.refreshing,
        refresh_error: s.refresh_error.as_deref(),
        refresh_error_kind: SubagentRefreshErrorKind::Detail,
        can_retry_refresh: s.can_retry_refresh,
        now_ms: s.now_ms,
        context_usage: None,
        markdown: &theme,
    };
    col().w(560.0).h(1400.0).child(subagent_detail::<DetailCase>(s, &props, &p, &t))
}

fn mount_detail(case: DetailCase) -> Harness<DetailCase> {
    let mut h = Harness::mount(case, render_detail, (600.0, 1400.0), false);
    h.settle();
    h
}

/// The detail's text in reading order: every drawn text run, joined.
fn detail_texts<S>(h: &Harness<S>) -> Vec<String> {
    h.elements().into_iter().filter_map(|e| e.text).collect()
}

fn detail_has<S>(h: &Harness<S>, needle: &str) -> bool {
    detail_texts(h).iter().any(|t| t.contains(needle))
}

fn all_nodes<S>(h: &Harness<S>) -> Vec<Value> {
    fn walk(v: &Value, out: &mut Vec<Value>) {
        out.push(v.clone());
        for child in v.get("children").and_then(Value::as_array).into_iter().flatten() {
            walk(child, out);
        }
    }
    let mut out = Vec::new();
    walk(&h.a11y(), &mut out);
    out
}

fn button_names<S>(h: &Harness<S>) -> Vec<String> {
    all_nodes(h)
        .into_iter()
        .filter(|n| n.get("role").and_then(Value::as_str) == Some("button"))
        .filter_map(|n| n.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

fn has_key<S>(h: &Harness<S>, key: &str) -> bool {
    all_nodes(h)
        .iter()
        .any(|n| n.get("key").and_then(Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
}

fn count_text<S>(h: &Harness<S>, needle: &str) -> usize {
    detail_texts(h).iter().filter(|t| t.contains(needle)).count()
}

/// ts: V2 detail gates controls on production callbacks
#[test]
fn v2_detail_gates_controls_on_production_callbacks() {
    let fresh = v2_run(json!({}));
    let unavailable = mount_detail(detail_case(fresh.clone()));
    assert!(!has_key(&unavailable, "subagent-controls-v2-run"));

    let mut stoppable_case = detail_case(fresh);
    stoppable_case.can_stop = true;
    let stoppable = mount_detail(stoppable_case);
    assert!(has_key(&stoppable, "subagent-controls-v2-run"));
    assert!(button_names(&stoppable).iter().any(|n| n == "Stop subtree Code scout"));
    assert!(!button_names(&stoppable).iter().any(|n| n == "Retry Code scout"));

    let forked = v2_run(json!({
        "state": "completed", "context": "fork", "activity": null, "finishedAt": 2_000, "terminalMarkdown": "Done.",
    }));
    let retryable = mount_detail(detail_case(forked));
    assert!(!button_names(&retryable).iter().any(|n| n == "Retry Code scout"));

    let mut legacy_case = detail_case(run("legacy", json!({})));
    legacy_case.can_stop = true;
    let legacy = mount_detail(legacy_case);
    assert!(!has_key(&legacy, "subagent-controls-legacy"));
}

/// ts: detail renders bounded effect kind, state, and explicit unknown guidance
#[test]
fn detail_renders_bounded_effect_kind_state_and_explicit_unknown_guidance() {
    let mut case = detail_case(v2_run(json!({})));
    case.effects = vec![aiden_subagents::wire::SubagentEffectActivityV1 {
        version: 1,
        kind: "mcp_mutation".to_owned(),
        state: "unknown".to_owned(),
        label: "Remote change outcome unknown. Check the remote system before retrying.".to_owned(),
        updated_at: 2_100,
    }];
    let h = mount_detail(case);
    assert!(detail_has(&h, "External effects"));
    // `data-subagent-effect-kind="mcp_mutation"` / `data-subagent-effect-state="unknown"`: the
    // remote-change wording is the kind, the state is spelled out.
    assert!(detail_has(&h, "Remote change · State: unknown"));
    assert!(detail_has(&h, "Check the remote system before retrying"));
    assert!(detail_has(&h, "State: unknown"));
    for hidden in ["terminalDigest", "authorityDigest", "argumentDigest"] {
        assert!(!detail_has(&h, hidden));
    }
}

/// ts: fallback shows the saved task and result with copy controls and no saved-view notice
#[test]
fn fallback_shows_the_saved_task_and_result_with_copy_controls_and_no_saved_view_notice() {
    let projected = v2_run(json!({
        "taskPreview": "Inspect encoded-looking text ... [task preview truncated]",
        "state": "completed", "activity": null, "finishedAt": 3_000,
        "terminalMarkdown": "Result with [REDACTED ENCODED TEXT]\n\n… [report truncated]",
        "projectionNotices": ["task_truncated", "report_truncated", "display_filtered"],
    }));
    let h = mount_detail(detail_case(projected));
    assert!(detail_texts(&h).iter().any(|t| t == "What it was asked"));
    assert!(detail_has(&h, "Inspect encoded-looking text"));
    let buttons = button_names(&h);
    assert!(buttons.iter().any(|n| n == "Copy what Code scout was asked"), "{buttons:?}");
    assert!(buttons.iter().any(|n| n == "Copy result from Code scout"), "{buttons:?}");
    assert!(!detail_has(&h, "Saved view notice"));
    assert!(!detail_has(&h, "privacy marker"));
}

/// ts: fallback names the role in words, leaves out raw counts, and words the report step by state
#[test]
fn fallback_names_the_role_in_words_leaves_out_raw_counts_and_words_the_report_step_by_state() {
    let writing = v2_run(json!({ "milestones": ["reading", "composing"], "activity": "Writing a bounded report" }));
    let h = mount_detail(detail_case(writing));
    assert!(detail_texts(&h).iter().any(|t| t.starts_with("Scout · Running · ")), "{:?}", detail_texts(&h));
    assert!(!detail_texts(&h).iter().any(|t| t.contains("scout ·")));
    for raw in ["tool use", "turns", "120 tokens"] {
        assert!(!detail_has(&h, raw), "{raw}");
    }
    let steps: Vec<String> =
        detail_texts(&h).into_iter().filter(|t| t.ends_with("a file") || t.contains("report")).collect();
    assert!(steps.iter().any(|t| t == "Read a file") && steps.iter().any(|t| t == "Writing its report"), "{steps:?}");
    assert!(!detail_has(&h, "Wrote its report"));

    let done = mount_detail(detail_case(v2_run(json!({
        "milestones": ["reading", "composing"], "state": "completed", "activity": null, "finishedAt": 3_000,
        "terminalMarkdown": "Report.",
    }))));
    assert!(detail_texts(&done).iter().any(|t| t == "Read a file"));
    assert!(detail_texts(&done).iter().any(|t| t == "Wrote its report"));
    assert!(!detail_has(&done, "Writing its report"));

    // With no steps saved there is no empty "What it did" heading left behind.
    let bare = mount_detail(detail_case(v2_run(json!({ "milestones": [] }))));
    assert!(!detail_texts(&bare).iter().any(|t| t == "What it did"));
}

/// ts: detail renders and copies one terminal result when live and terminal text coexist
#[test]
fn detail_renders_and_copies_one_terminal_result_when_live_and_terminal_text_coexist() {
    let h = mount_detail(detail_case(v2_run(json!({
        "state": "completed", "activity": null, "finishedAt": 3_000,
        "latestText": "Older live summary that must not render",
        "terminalMarkdown": "Authoritative **terminal** report",
    }))));
    assert_eq!(detail_texts(&h).iter().filter(|t| *t == "Result").count(), 1);
    assert_eq!(button_names(&h).iter().filter(|n| *n == "Copy result from Code scout").count(), 1);
    assert!(detail_has(&h, "Authoritative"));
    // `<strong>terminal</strong>`: the Markdown result renders the emphasis, not the asterisks.
    assert!(detail_has(&h, "terminal"));
    assert!(!detail_has(&h, "**terminal**"));
    assert!(!detail_has(&h, "Older live summary"));
}

/// ts: presentation-only saving and stale states stay visible without rewriting protocol state
#[test]
fn presentation_only_saving_and_stale_states_stay_visible_without_rewriting_protocol_state() {
    use aiden_transcript_core::subagent_view_state::{SubagentRunPresentation, SubagentRunPresentationState as S};
    let active = view(run("active", json!({ "updatedAt": 1_000 })));
    let done = view(run(
        "done",
        json!({ "state": "completed", "activity": null, "finishedAt": 2_000, "terminalMarkdown": "Done." }),
    ));
    // The roster reads the derived presentation: a run quiet past the stale limit reads stale,
    // a terminal handoff not yet saved reads Saving.
    let mut host = panel_host(vec![active.clone(), done.clone()], "active");
    // Past the stale limit for the quiet run, still inside the save window for the handoff.
    host.now_ms = 121_500.0;
    host.handoffs = merge_subagent_snapshots(
        std::iter::empty(),
        [SubagentSnapshotArg::Unchecked(done.snapshot.as_ref().unwrap())],
        &SubagentSnapshotOwner { chat_id: "chat-1".into(), workspace_id: Some("workspace-1".into()) },
    );
    let h = mount_panel(host);
    let items = named(&h, "tree-item");
    assert!(items.iter().any(|n| n.contains("Still running; last update")), "{items:?}");
    assert!(items.iter().any(|n| n.contains("Saving subagent result")), "{items:?}");
    assert_eq!(active.state, SubagentViewState::Running);
    assert_eq!(done.state, SubagentViewState::Completed);

    let mut stale = detail_case(serde_json::to_value(active.snapshot.as_ref().unwrap()).unwrap());
    stale.presentation =
        Some(SubagentRunPresentation { state: S::StaleActive, label: "Still running; last update 45s ago".into() });
    let stale = mount_detail(stale);
    assert!(has_key(&stale, "subagent-presentation-active"));
    assert!(detail_has(&stale, "No recent update"));

    let done_json = serde_json::to_value(done.snapshot.as_ref().unwrap()).unwrap();
    let mut saving = detail_case(done_json.clone());
    saving.presentation = Some(SubagentRunPresentation {
        state: S::Saving,
        label: "Saving subagent result · child outcome: Done".into(),
    });
    let saving = mount_detail(saving);
    assert!(has_key(&saving, "subagent-presentation-done"));
    assert!(detail_has(&saving, "Recording subagent outcome"));
    assert!(detail_has(&saving, "Done. Aiden is waiting for this outcome"));

    let mut delayed = detail_case(done_json);
    delayed.presentation =
        Some(SubagentRunPresentation { state: S::SaveDelayed, label: "Save delayed · child outcome: Done".into() });
    let delayed = mount_detail(delayed);
    assert!(detail_has(&delayed, "Outcome not yet saved"));
    assert!(detail_has(&delayed, "Done. This outcome has not appeared"));
}

/// ts: a stuck helper offers Stop inside its No recent update notice, once
#[test]
fn a_stuck_helper_offers_stop_inside_its_no_recent_update_notice_once() {
    use aiden_transcript_core::subagent_view_state::{SubagentRunPresentation, SubagentRunPresentationState as S};
    let stuck = v2_run(json!({ "runId": "stuck", "label": "Slow scout", "updatedAt": 1_000 }));
    let mut case = detail_case(stuck.clone());
    case.can_stop = true;
    case.presentation =
        Some(SubagentRunPresentation { state: S::StaleActive, label: "Still running; last update 45s ago".into() });
    let h = mount_detail(case);
    assert_eq!(button_names(&h).iter().filter(|n| *n == "Stop subtree Slow scout").count(), 1);
    // The Stop sits inside the notice, after its title and before What it was asked.
    let notice = node_in(&h, "subagent-presentation-stuck");
    assert!(subtree_names(&notice).iter().any(|n| n == "Stop subtree Slow scout"));
    let order = detail_texts(&h);
    let notice_at = order.iter().position(|t| t == "No recent update").unwrap();
    let task_at = order.iter().position(|t| t == "What it was asked").unwrap();
    assert!(notice_at < task_at);

    let mut fresh = detail_case(stuck);
    fresh.can_stop = true;
    fresh.presentation = Some(SubagentRunPresentation { state: S::Active, label: "Working".into() });
    let fresh = mount_detail(fresh);
    assert_eq!(button_names(&fresh).iter().filter(|n| *n == "Stop subtree Slow scout").count(), 1);
    assert!(!detail_has(&fresh, "No recent update"));
}

fn node_in<S>(h: &Harness<S>, key: &str) -> Value {
    all_nodes(h)
        .into_iter()
        .find(|n| n.get("key").and_then(Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
        .unwrap_or_else(|| panic!("no node keyed {key}"))
}

fn subtree_names(node: &Value) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(v: &Value, out: &mut Vec<String>) {
        if let Some(name) = v.get("name").and_then(Value::as_str) {
            out.push(name.to_owned());
        }
        for child in v.get("children").and_then(Value::as_array).into_iter().flatten() {
            walk(child, out);
        }
    }
    walk(node, &mut out);
    out
}

/// ts: a stopped helper without a report shows its warning once, with no Result or Latest activity
#[test]
fn a_stopped_helper_without_a_report_shows_its_warning_once_with_no_result_or_latest_activity() {
    // `SubagentEventProjector.finish(… status: "timed_out", summary: "", warning)`.
    let snapshot = run(
        "stopped",
        json!({
            "groupId": "generation-1:group-1", "childId": "child-stopped", "label": "Bot scout",
            "taskPreview": "Survey the repository.", "state": "timed_out", "activity": null,
            "startedAt": 1_000, "updatedAt": 2_000, "finishedAt": 2_000,
            "warnings": ["Stopped at the 60-minute limit for Bot replies."],
        }),
    );
    let h = mount_detail(detail_case(snapshot.clone()));
    assert_eq!(count_text(&h, "Stopped at the 60-minute limit for Bot replies."), 1);
    assert!(!detail_texts(&h).iter().any(|t| t == "Result"));
    assert!(!detail_texts(&h).iter().any(|t| t == "Latest activity"));

    let mut partial = snapshot;
    partial["terminalMarkdown"] = json!("Surveyed the first two packages.");
    let partial = mount_detail(detail_case(partial));
    assert!(detail_texts(&partial).iter().any(|t| t == "Result"));
    assert!(detail_has(&partial, "Surveyed the first two packages."));
    assert!(!detail_texts(&partial).iter().any(|t| t == "Latest activity"));
}

/// ts: terminal-only handoff presentation ages from saving to delayed on the panel clock
#[test]
fn terminal_only_handoff_presentation_ages_from_saving_to_delayed_on_the_panel_clock() {
    let snapshot = v2_run(json!({
        "state": "failed", "activity": null, "updatedAt": 10_000, "finishedAt": 10_000,
        "terminalMarkdown": "Failed report",
    }));
    let owner = SubagentSnapshotOwner { chat_id: "chat-1".into(), workspace_id: Some("workspace-1".into()) };
    let handoffs = merge_subagent_snapshots(std::iter::empty(), [SubagentSnapshotArg::Raw(&snapshot)], &owner);
    let mount_at = |now: f64| {
        let mut host = panel_host(vec![view(snapshot.clone())], "v2-run");
        host.handoffs = handoffs.clone();
        host.now_ms = now;
        mount_panel(host)
    };
    let saving = mount_at(20_000.0);
    assert!(detail_has(&saving, "Saving subagent result · child outcome: Failed"));
    assert!(has_key(&saving, "subagent-presentation-v2-run"));
    assert!(detail_has(&saving, "Recording subagent outcome"));

    let delayed = mount_at(140_000.0);
    assert!(detail_has(&delayed, "Save delayed · child outcome: Failed"));
    assert!(detail_has(&delayed, "Outcome not yet saved"));
}

/// ts: loaded detail shows refresh progress and preserves last activity after failure
#[test]
fn loaded_detail_shows_refresh_progress_and_preserves_last_activity_after_failure() {
    let snapshot = v2_run(json!({
        "state": "completed", "activity": null, "finishedAt": 3_000, "terminalMarkdown": "Last available report",
    }));
    let mut refreshing = detail_case(snapshot.clone());
    refreshing.refreshing = true;
    refreshing.refresh_error = Some("stale failure".into());
    let refreshing = mount_detail(refreshing);
    assert!(has_key(&refreshing, "subagent-detail-refreshing-v2-run"));
    assert!(detail_has(&refreshing, "Refreshing saved activity…"));
    assert!(detail_has(&refreshing, "Last available report"));
    assert!(!detail_has(&refreshing, "Showing the last available activity"));

    let mut failed = detail_case(snapshot);
    failed.refresh_error = Some("transport failed".into());
    failed.can_retry_refresh = true;
    let failed = mount_detail(failed);
    assert!(has_key(&failed, "subagent-detail-refresh-error-v2-run"));
    assert!(detail_has(&failed, "Showing the last available activity"));
    assert!(button_names(&failed).iter().any(|n| n == "Retry refresh"));
    assert!(detail_has(&failed, "Last available report"));
    assert!(!detail_has(&failed, "transport failed"));
}

/// ts: saved refresh presentation is suppressed for a reference-less live run
#[test]
fn saved_refresh_presentation_is_suppressed_for_a_reference_less_live_run() {
    let snapshot = v2_run(json!({
        "state": "running", "finishedAt": null, "terminalMarkdown": null,
        "latestText": "Live activity remains visible",
    }));
    let live_view = view(snapshot);
    let mut live = panel_host(vec![live_view.clone()], "v2-run");
    live.detail_loading = true;
    live.detail_error = Some("history unavailable".into());
    let live = mount_panel(live);
    assert!(detail_has(&live, "Live activity remains visible"));
    assert!(!has_key(&live, "subagent-detail-refresh-error-v2-run"));
    assert!(!has_key(&live, "subagent-detail-refreshing-v2-run"));
    assert!(!detail_has(&live, "Refreshing saved activity"));
    assert!(!detail_has(&live, "Showing the last available activity"));

    let mut saved_view = live_view;
    saved_view.reference_message_id = Some("message-1".into());
    let mut saved = panel_host(vec![saved_view], "v2-run");
    saved.detail_loading = true;
    let saved = mount_panel(saved);
    assert!(has_key(&saved, "subagent-detail-refreshing-v2-run"));
}

/// ts: owner-provided stop pending survives detail selection and remount
#[test]
fn owner_provided_stop_pending_survives_detail_selection_and_remount() {
    let stopping = v2_run(json!({ "runId": "stopping", "childId": "child-stopping", "label": "Stopping scout" }));
    let sibling = v2_run(json!({ "runId": "sibling", "childId": "child-sibling", "label": "Sibling scout" }));
    let render_at = |selected: &str, narrow: bool, can_stop: bool| {
        let mut host = panel_host(vec![view(stopping.clone()), view(sibling.clone())], selected);
        host.stop_pending.insert("stopping".into());
        host.can_stop = can_stop;
        host.narrow = narrow;
        mount_panel(host)
    };
    let first = render_at("stopping", false, true);
    assert!(detail_has(&first, "Stopping…"));
    let stop = node_in(&first, "subagent-detail-stop-stopping");
    assert_eq!(stop.get("name").and_then(Value::as_str), Some("Stopping Stopping scout"));
    assert!(states(&stop).iter().any(|s| s == "disabled"), "{stop}");
    let sibling_h = render_at("sibling", false, true);
    assert!(button_names(&sibling_h).iter().any(|n| n == "Stop subtree Sibling scout"));
    assert!(!button_names(&sibling_h).iter().any(|n| n == "Stopping Sibling scout"));
    let remounted = render_at("stopping", false, true);
    assert!(detail_has(&remounted, "Stopping…"));
    assert!(states(&node_in(&remounted, "subagent-detail-stop-stopping")).iter().any(|s| s == "disabled"));

    // Compact roster: the row reads Stopping….
    let compact = render_at("stopping", true, false);
    assert!(named(&compact, "tree-item").iter().any(|n| n.contains("Stopping scout, scout, Stopping…")));
    assert!(detail_has(&compact, "Stopping…"));
}

/// ts: owner-provided Stop failures survive selection and detail remount
#[test]
fn owner_provided_stop_failures_survive_selection_and_detail_remount() {
    let failed = v2_run(json!({ "runId": "failed-stop", "childId": "child-failed", "label": "Code scout" }));
    let sibling = v2_run(json!({ "runId": "sibling", "childId": "child-sibling", "label": "Sibling scout" }));
    let render_at = |selected: &str| {
        let mut host = panel_host(vec![view(failed.clone()), view(sibling.clone())], selected);
        host.stop_errors.insert("failed-stop".into(), "Stop service unavailable.".into());
        host.can_stop = true;
        mount_panel(host)
    };
    let first = render_at("failed-stop");
    assert!(detail_has(&first, "Stop service unavailable."));
    // `role="note"`, never an alert.
    let error = node_in(&first, "subagent-control-error-failed-stop");
    assert_eq!(error.get("role").and_then(Value::as_str), Some("note"));
    assert!(!detail_has(&render_at("sibling"), "Stop service unavailable."));
    assert!(has_key(&render_at("failed-stop"), "subagent-control-error-failed-stop"));
}

/// ts: depth-2 stop is node-only while depth-1 stop is explicitly cascading
#[test]
fn depth_2_stop_is_node_only_while_depth_1_stop_is_explicitly_cascading() {
    let nested = v2_run(json!({ "runId": "nested", "childId": "child-nested", "parentRunId": "parent", "depth": 2 }));
    let mut root = detail_case(v2_run(json!({})));
    root.can_stop = true;
    let mut nested_case = detail_case(nested);
    nested_case.can_stop = true;
    let (root, nested) = (mount_detail(root), mount_detail(nested_case));
    assert!(button_names(&root).iter().any(|n| n == "Stop subtree Code scout"));
    assert!(button_names(&nested).iter().any(|n| n == "Stop subagent Code scout"));
    assert!(!button_names(&root).iter().chain(button_names(&nested).iter()).any(|n| n == "Retry Code scout"));
}

// ── `subagent-panel-state.ts` ──

use aiden_feature_subagents::panel_state::{
    SubagentDetailAnnouncementState, SubagentDetailGrowthAction, SubagentDetailPresentation,
    SubagentLiveAnnouncementCoordinator, SubagentPanelBreakpointFocusTarget, SubagentPanelFocusSurface,
    SubagentPanelSelectionState, should_restore_subagent_detail_focus, subagent_detail_announcement,
    subagent_detail_focus_frame, subagent_detail_growth_action, subagent_detail_is_away_from_latest,
    subagent_detail_pending_loading, subagent_detail_presentation, subagent_detail_restore_run_id,
    subagent_live_summary, subagent_panel_breakpoint_focus_target, subagent_panel_owner_key,
    subagent_panel_selection_state, subagent_snapshot_live_summary, subagent_snapshot_live_summary_is_terminal,
};
use aiden_transcript_core::subagent_view::{subagent_overview_summary, subagent_run_progress_label};
use std::cell::RefCell;
use std::rc::Rc;

fn snap(value: Value) -> SubagentRunSnapshot {
    serde_json::from_value(value).expect("snapshot")
}

/// ts: saved detail revisits stay loading until a request succeeds or fails
#[test]
fn saved_detail_revisits_stay_loading_until_a_request_succeeds_or_fails() {
    assert!(subagent_detail_pending_loading(true, false, true, None));
    assert!(!subagent_detail_pending_loading(true, false, false, None));
    assert!(!subagent_detail_pending_loading(true, false, true, Some("unavailable")));
    assert!(!subagent_detail_pending_loading(true, true, false, None));
    assert!(!subagent_detail_pending_loading(false, false, false, None));

    let mut archived = view(run("saved", json!({ "state": "completed", "finishedAt": 3_000 })));
    archived.snapshot = None;
    assert_eq!(
        subagent_panel_selection_state(std::slice::from_ref(&archived), None, true, false, None),
        SubagentPanelSelectionState { run_id: Some("saved".into()), loading: true }
    );
    assert_eq!(
        subagent_panel_selection_state(std::slice::from_ref(&archived), Some("saved"), true, false, None),
        SubagentPanelSelectionState { run_id: Some("saved".into()), loading: false }
    );
    assert_eq!(
        subagent_panel_selection_state(std::slice::from_ref(&archived), None, true, false, Some("unavailable")),
        SubagentPanelSelectionState { run_id: Some("saved".into()), loading: false }
    );
}

/// ts: detail focus follows async replacement only while the detail region owns it
#[test]
fn detail_focus_follows_async_replacement_only_while_the_detail_region_owns_it() {
    let archived = view(run("saved", json!({ "state": "completed", "finishedAt": 3_000 })));
    let frame = |has: bool, loading: bool, version: u64| {
        subagent_detail_focus_frame(&archived.run_id, &archived.generation_id, has, loading, version)
    };
    let initial_loading = frame(false, true, 1);
    let initial_failure = frame(false, false, 1);
    let retry_loading = frame(false, true, 2);
    let retry_failure = frame(false, false, 2);
    let second_retry_loading = frame(false, true, 3);
    let delayed_success = frame(true, false, 3);
    assert!(
        should_restore_subagent_detail_focus(true, Some(&initial_loading), Some(&initial_failure)),
        "a failed initial load replaces the focused pending detail"
    );
    assert!(
        should_restore_subagent_detail_focus(true, Some(&initial_failure), Some(&retry_loading)),
        "Retry removes its focused button when loading begins"
    );
    assert!(
        should_restore_subagent_detail_focus(true, Some(&retry_loading), Some(&retry_failure)),
        "a failed Retry keeps focus in the replacement detail"
    );
    assert!(
        should_restore_subagent_detail_focus(true, Some(&second_retry_loading), Some(&delayed_success)),
        "a delayed success moves focus into the loaded replacement"
    );
    assert!(
        !should_restore_subagent_detail_focus(false, Some(&retry_loading), Some(&delayed_success)),
        "roster focus in wide mode must not be stolen"
    );
    assert!(
        !should_restore_subagent_detail_focus(true, Some(&delayed_success), Some(&delayed_success)),
        "live updates do not repeatedly refocus an unchanged loaded presentation"
    );
    assert!(!should_restore_subagent_detail_focus(true, None, Some(&initial_loading)));
}

/// ts: saved detail announcements cover loading, success, failure, and Retry without live duplication
#[test]
fn saved_detail_announcements_cover_loading_success_failure_and_retry_without_live_duplication() {
    use SubagentDetailPresentation as P;
    let loading = SubagentDetailAnnouncementState {
        owner_key: subagent_panel_owner_key(Some("chat-1"), Some("workspace-1")),
        run_id: "saved".into(),
        label: "Saved review".into(),
        saved: true,
        presentation: P::Loading,
        activity: None,
        status_label: None,
    };
    let loaded = SubagentDetailAnnouncementState {
        presentation: P::Loaded,
        activity: Some("Reading a workspace file".into()),
        ..loading.clone()
    };
    let unavailable = SubagentDetailAnnouncementState { presentation: P::Unavailable, ..loading.clone() };
    let say = |a: Option<&SubagentDetailAnnouncementState>, b: &SubagentDetailAnnouncementState| {
        subagent_detail_announcement(a, Some(b))
    };
    assert_eq!(say(None, &loading).as_deref(), Some("Loading saved activity for Saved review."));
    assert_eq!(
        say(Some(&loading), &loaded).as_deref(),
        Some("Saved activity loaded for Saved review. Reading a workspace file.")
    );
    assert_eq!(
        say(Some(&loading), &unavailable).as_deref(),
        Some("Could not load saved activity for Saved review. Retry is available.")
    );
    assert_eq!(say(Some(&unavailable), &loading).as_deref(), Some("Retrying saved activity for Saved review."));
    let refreshing = SubagentDetailAnnouncementState { presentation: P::Refreshing, ..loaded.clone() };
    let refresh_failed = SubagentDetailAnnouncementState { presentation: P::RefreshFailed, ..loaded.clone() };
    assert_eq!(say(Some(&loaded), &refreshing).as_deref(), Some("Refreshing saved activity for Saved review."));
    let failed_text =
        "Could not refresh saved activity for Saved review. Showing the last available activity. Retry is available.";
    assert_eq!(say(Some(&refreshing), &refresh_failed).as_deref(), Some(failed_text));
    assert_eq!(say(None, &refresh_failed).as_deref(), Some(failed_text));
    assert_eq!(say(Some(&refresh_failed), &refresh_failed), None);
    assert_eq!(say(Some(&refresh_failed), &refreshing).as_deref(), Some("Retrying saved activity for Saved review."));
    assert_eq!(
        say(Some(&refreshing), &loaded).as_deref(),
        Some("Saved activity refreshed for Saved review. Reading a workspace file.")
    );
    let stopping = SubagentDetailAnnouncementState { saved: false, presentation: P::Stopping, ..loaded.clone() };
    let stop_failed = SubagentDetailAnnouncementState { presentation: P::StopFailed, ..stopping.clone() };
    assert_eq!(say(Some(&loaded), &stopping).as_deref(), Some("Stopping Saved review."));
    assert_eq!(say(Some(&stopping), &stopping), None);
    assert_eq!(
        say(Some(&stopping), &stop_failed).as_deref(),
        Some("Could not stop Saved review. Try again if the run is still available.")
    );
    let saving = SubagentDetailAnnouncementState {
        saved: false,
        presentation: P::Saving,
        status_label: Some("Saving subagent result · child outcome: Failed".into()),
        ..loaded.clone()
    };
    let delayed = SubagentDetailAnnouncementState {
        presentation: P::SaveDelayed,
        status_label: Some("Save delayed · child outcome: Failed".into()),
        ..saving.clone()
    };
    assert_eq!(
        say(Some(&loaded), &saving).as_deref(),
        Some("Saved review: Saving subagent result · child outcome: Failed.")
    );
    assert_eq!(say(Some(&saving), &saving), None);
    assert_eq!(say(Some(&saving), &delayed).as_deref(), Some("Saved review: Save delayed · child outcome: Failed."));
    assert_eq!(say(Some(&delayed), &delayed), None);
    assert_eq!(
        say(
            Some(&loaded),
            &SubagentDetailAnnouncementState { activity: Some("Writing a bounded report".into()), ..loaded.clone() }
        ),
        None,
        "live activity is owned by the provider-level batched announcer"
    );
    assert_eq!(
        say(
            Some(&SubagentDetailAnnouncementState { saved: false, ..loaded.clone() }),
            &SubagentDetailAnnouncementState { saved: true, ..loaded.clone() }
        ),
        None,
        "an already-loaded live detail becoming saved is a silent ownership handoff, not a retry"
    );
    assert_eq!(
        say(
            Some(&loading),
            &SubagentDetailAnnouncementState {
                owner_key: subagent_panel_owner_key(Some("chat-2"), Some("workspace-1")),
                ..loaded.clone()
            }
        ),
        None,
        "an owner change must not announce the previous chat's transition"
    );
}

/// ts: a promoted selected detail remains loaded during persistence handoff
#[test]
fn a_promoted_selected_detail_remains_loaded_during_persistence_handoff() {
    let terminal = run(
        "saved",
        json!({
            "label": "Saved reviewer", "role": "reviewer", "revision": 7, "state": "completed",
            "activity": "Writing a bounded report", "finishedAt": 3_000, "updatedAt": 3_000,
        }),
    );
    let mut promoted = view(terminal);
    promoted.reference_message_id = Some("message-1".into());
    assert_eq!(
        subagent_detail_presentation(promoted.run_id == "saved", promoted.snapshot.is_some(), false),
        Some(SubagentDetailPresentation::Loaded)
    );
}

/// ts: activity labels and the single live summary announce meaningful progress
#[test]
fn activity_labels_and_the_single_live_summary_announce_meaningful_progress() {
    let reading = view(run("reading", json!({ "activity": "Reading a workspace file" })));
    let queued = view(run(
        "queued",
        json!({ "label": "Queued review", "state": "queued", "activity": "Waiting for an execution slot" }),
    ));
    let activity =
        |v: &SubagentRunView| v.snapshot.as_ref().and_then(|s| snapshot_fields(s).activity.map(str::to_owned));
    assert_eq!(
        subagent_run_progress_label(SubagentViewState::Running, activity(&reading).as_deref()),
        "Reading a workspace file"
    );
    assert_eq!(subagent_run_progress_label(SubagentViewState::Queued, activity(&queued).as_deref()), "Queued");
    let expected = "2 active subagents: 1 running, 1 queued; 0 done. Latest active update: Queued review, Queued.";
    assert_eq!(subagent_live_summary(&[reading.clone(), queued.clone()]), expected);
    let (rs, qs) = (reading.snapshot.clone().unwrap(), queued.snapshot.clone().unwrap());
    assert_eq!(subagent_snapshot_live_summary(&[rs.clone(), qs.clone()]), expected);
    assert_eq!(
        subagent_snapshot_live_summary(&[qs.clone(), rs.clone()]),
        subagent_snapshot_live_summary(&[rs.clone(), qs.clone()])
    );
    let a = snap(run("same-label-a", json!({ "label": "Same label", "activity": "Reading a workspace file" })));
    let b = snap(run("same-label-b", json!({ "label": "Same label", "activity": "Searching workspace text" })));
    assert_eq!(
        subagent_snapshot_live_summary(&[a.clone(), b.clone()]),
        subagent_snapshot_live_summary(&[b.clone(), a.clone()])
    );
    assert!(
        subagent_snapshot_live_summary(&[a, b])
            .ends_with("Latest active update: Same label, Searching workspace text.")
    );
    let composed = snap(run("unicode-a", json!({ "label": "é", "activity": "Reading a workspace file" })));
    let decomposed = snap(run("unicode-b", json!({ "label": "e\u{301}", "activity": "Searching workspace text" })));
    assert_eq!(
        subagent_snapshot_live_summary(&[composed.clone(), decomposed.clone()]),
        subagent_snapshot_live_summary(&[decomposed, composed])
    );
    assert!(!subagent_snapshot_live_summary_is_terminal(&[rs, qs]));
    assert!(subagent_snapshot_live_summary_is_terminal(&[snap(run(
        "done",
        json!({ "state": "completed", "finishedAt": 3_000 })
    ))]));
}

/// ts: overview and terminal summaries preserve attention and exact outcomes
#[test]
fn overview_and_terminal_summaries_preserve_attention_and_exact_outcomes() {
    let completed =
        run("completed", json!({ "label": "Private successful task", "state": "completed", "finishedAt": 3_000 }));
    let failed = run(
        "failed",
        json!({ "label": "Private failed task", "state": "failed", "error": "This error must not reach the live region.", "finishedAt": 3_000 }),
    );
    let timed_out = run("timed-out", json!({ "state": "timed_out", "finishedAt": 3_000 }));
    let interrupted = run("interrupted", json!({ "state": "interrupted", "finishedAt": 3_000 }));
    let stopped = v2_run(json!({ "runId": "stopped", "state": "stopped", "finishedAt": 3_000 }));
    let unknown = v2_run(json!({ "runId": "unknown", "state": "unknown", "finishedAt": 3_000 }));
    let one = |v: &Value| subagent_snapshot_live_summary(&[snap(v.clone())]);
    assert_eq!(one(&completed), "0 active subagents; 1 done.");
    assert_eq!(one(&failed), "0 active subagents; 1 failed.");
    assert_eq!(one(&timed_out), "0 active subagents; 1 failed.");
    assert_eq!(one(&interrupted), "0 active subagents; 1 stopped.");
    assert_eq!(one(&stopped), "0 active subagents; 1 stopped.");
    assert_eq!(one(&unknown), "0 active subagents; 1 stopped.");
    let all: Vec<SubagentRunSnapshot> = [&completed, &failed, &timed_out, &interrupted, &stopped, &unknown]
        .iter()
        .map(|v| snap((*v).clone()))
        .collect();
    let mixed = subagent_snapshot_live_summary(&all);
    assert_eq!(mixed, "0 active subagents; 2 failed; 3 stopped; 1 done.");
    assert_eq!(subagent_live_summary(&[view(failed.clone())]), "0 active subagents; 1 failed.");
    let needs_attention = view(v2_run(json!({
        "runId": "attention", "state": "needs_attention", "activity": "Approval required", "finishedAt": null,
    })));
    let overview = subagent_overview_summary(&[needs_attention, view(failed.clone()), view(completed.clone())]);
    assert_eq!(
        (overview.primary.as_str(), overview.secondary.as_str(), overview.aria_label.as_str()),
        ("1 waiting on you", "1 failed · 1 done", "1 waiting on you, 1 failed, 1 done")
    );
    let older_active = snap(run("older-active", json!({ "updatedAt": 2_000, "activity": "Reading a workspace file" })));
    let newer_failure =
        snap(run("newer-failure", json!({ "state": "failed", "updatedAt": 4_000, "finishedAt": 4_000 })));
    assert!(
        subagent_snapshot_live_summary(&[older_active, newer_failure])
            .ends_with("Latest active update: Code scout, Reading a workspace file.")
    );
    assert!(subagent_snapshot_live_summary_is_terminal(&all));
    // Only a helper that completed counts as done; failures and stops never do.
    let not_done = subagent_snapshot_live_summary(&all[1..]);
    assert!(!not_done.split(|c: char| !c.is_alphanumeric()).any(|w| w == "done"), "{not_done}");
    for leaked in ["Private", "error", "Users"] {
        assert!(!mixed.contains(leaked));
    }
}

/// The coordinator over a manual timer table (`tasks`), as the TS cases drive it.
struct Timers {
    tasks: Rc<RefCell<Vec<u64>>>,
    published: Rc<RefCell<Vec<String>>>,
    coordinator: SubagentLiveAnnouncementCoordinator,
}

fn timers() -> Timers {
    let tasks: Rc<RefCell<Vec<u64>>> = Rc::default();
    let published: Rc<RefCell<Vec<String>>> = Rc::default();
    let next = Rc::new(RefCell::new(0u64));
    let (sched, canc, publ) = (Rc::clone(&tasks), Rc::clone(&tasks), Rc::clone(&published));
    let coordinator = SubagentLiveAnnouncementCoordinator::new(
        move |announcement| publ.borrow_mut().push(announcement),
        move |_delay| {
            *next.borrow_mut() += 1;
            let id = *next.borrow();
            sched.borrow_mut().push(id);
            id
        },
        move |timer| canc.borrow_mut().retain(|id| *id != timer),
    );
    Timers { tasks, published, coordinator }
}

impl Timers {
    /// `runNext()`: the first queued callback runs.
    fn run_next(&mut self) {
        let id = self.tasks.borrow().first().copied().expect("expected a queued shared announcement");
        self.tasks.borrow_mut().retain(|t| *t != id);
        self.coordinator.fire();
    }
    fn published(&self) -> Vec<String> {
        self.published.borrow().clone()
    }
}

/// ts: terminal activity flushes when the same owner clears before the live debounce
#[test]
fn terminal_activity_flushes_when_the_same_owner_clears_before_the_live_debounce() {
    let mut t = timers();
    let terminal_summary = "0 active subagents; 1 done.";
    t.coordinator.update("chat-1", terminal_summary, true);
    assert!(t.published().is_empty());
    assert_eq!(t.tasks.borrow().len(), 1);
    t.coordinator.update("chat-1", "", false);
    assert_eq!(t.published(), [terminal_summary]);
    assert_eq!(t.tasks.borrow().len(), 0, "the canceled timer must not announce the terminal sentence twice");
    t.coordinator.dispose();
}

/// ts: owner changes suppress pending terminal activity and debounce only the new owner
#[test]
fn owner_changes_suppress_pending_terminal_activity_and_debounce_only_the_new_owner() {
    let mut t = timers();
    let stale_terminal = "0 active subagents; 1 done.";
    let new_owner = "1 active subagent; 0 done. New scout: Working.";
    t.coordinator.update("chat-1", stale_terminal, true);
    t.coordinator.update("chat-2", new_owner, false);
    assert_eq!(t.published(), [""], "owner change clears the previous owner's live region");
    assert_eq!(t.tasks.borrow().len(), 1, "only the new owner's debounce remains");
    t.run_next();
    assert_eq!(t.published(), ["", new_owner]);
    assert!(!t.published().join(" ").contains("1 done"));
    t.coordinator.dispose();
}

/// ts: an A terminal snapshot cannot be reassigned or announced after navigating to empty B
#[test]
fn an_a_terminal_snapshot_cannot_be_reassigned_or_announced_after_navigating_to_empty_b() {
    let mut t = timers();
    let terminal_a = run(
        "done-a",
        json!({ "chatId": "chat-a", "workspaceId": "workspace-1", "state": "completed", "finishedAt": 3_000 }),
    );
    t.coordinator.update(
        &subagent_panel_owner_key(Some("chat-a"), Some("workspace-1")),
        &subagent_snapshot_live_summary(&[snap(terminal_a.clone())]),
        true,
    );
    let b = merge_subagent_snapshots(
        std::iter::empty(),
        [SubagentSnapshotArg::Raw(&terminal_a)],
        &SubagentSnapshotOwner { chat_id: "chat-b".into(), workspace_id: Some("workspace-1".into()) },
    );
    assert!(b.is_empty(), "the provider ingestion boundary must reject A's snapshot");
    let b_snaps: Vec<SubagentRunSnapshot> = b.iter().map(|s| s.snapshot().clone()).collect();
    t.coordinator.update(
        &subagent_panel_owner_key(Some("chat-b"), Some("workspace-1")),
        &if b_snaps.is_empty() { String::new() } else { subagent_snapshot_live_summary(&b_snaps) },
        subagent_snapshot_live_summary_is_terminal(&b_snaps),
    );
    assert_eq!(t.published(), [""], "navigation clears the region without announcing A as B");
    assert_eq!(t.tasks.borrow().len(), 0);
    assert!(!t.published().join(" ").contains("1 done"));
    t.coordinator.dispose();
}

/// ts: saved-detail lifecycle shares the coordinator without being overwritten by live activity
#[test]
fn saved_detail_lifecycle_shares_the_coordinator_without_being_overwritten_by_live_activity() {
    let mut t = timers();
    let owner = subagent_panel_owner_key(Some("chat-1"), Some("workspace-1"));
    t.coordinator.update(&owner, "1 active subagent; 0 done. Scout: Reading.", false);
    t.coordinator.announce_detail(&owner, "Loading saved activity for Saved review.");
    t.coordinator.update(&owner, "1 active subagent; 0 done. Scout: Writing.", false);
    assert_eq!(t.tasks.borrow().len(), 1, "detail and live activity use one serialized debounce");
    t.run_next();
    assert_eq!(t.published(), ["Loading saved activity for Saved review."]);
    assert_eq!(t.tasks.borrow().len(), 1, "the latest live summary remains queued after the detail message");
    t.run_next();
    assert_eq!(
        t.published(),
        ["Loading saved activity for Saved review.", "1 active subagent; 0 done. Scout: Writing."]
    );
    t.coordinator.announce_detail(&owner, "Retrying saved activity for Saved review.");
    t.coordinator.update(&subagent_panel_owner_key(Some("chat-2"), Some("workspace-1")), "", false);
    assert_eq!(t.tasks.borrow().len(), 0, "an owner change discards the old detail lifecycle message");
    assert_eq!(t.published().last().map(String::as_str), Some(""));
    t.coordinator.dispose();
}

/// ts: detail growth follows untouched live updates and preserves user navigation
#[test]
fn detail_growth_follows_untouched_live_updates_and_preserves_user_navigation() {
    let previous = Some(("run-1", 1));
    assert_eq!(subagent_detail_growth_action(previous, ("run-1", 2), false), SubagentDetailGrowthAction::Follow);
    assert_eq!(subagent_detail_growth_action(previous, ("run-1", 2), true), SubagentDetailGrowthAction::Measure);
    assert_eq!(subagent_detail_growth_action(previous, ("run-2", 1), false), SubagentDetailGrowthAction::Reset);
    assert!(subagent_detail_is_away_from_latest(1_000.0, 400.0, 200.0));
    assert!(!subagent_detail_is_away_from_latest(1_000.0, 400.0, 560.0));
}

/// ts: compact Back restores the externally selected roster row
#[test]
fn compact_back_restores_the_externally_selected_roster_row() {
    let first = view(run("first", json!({ "label": "First scout" })));
    let selected = view(run("selected", json!({ "label": "Selected scout" })));
    assert_eq!(subagent_detail_restore_run_id(Some(&selected)).as_deref(), Some("selected"));
    let mut host = panel_host(vec![first, selected], "selected");
    host.narrow = true;
    host.compact = true;
    let mut h = mount_panel(host);
    assert!(button_names(&h).iter().any(|n| n == "Back to subagents"));
    assert!(h.click("subagent-back-to-list"));
    h.settle();
    assert_eq!(
        h.focused().as_deref().map(|k| k.ends_with(&roster_row_key("selected"))),
        Some(true),
        "{:?}",
        h.focused()
    );
    assert!(!h.state().compact);
}

/// ts: breakpoint changes restore detail and Back focus to deterministic semantic targets
#[test]
fn breakpoint_changes_restore_detail_and_back_focus_to_deterministic_semantic_targets() {
    use SubagentPanelBreakpointFocusTarget as T;
    use SubagentPanelFocusSurface as F;
    assert_eq!(subagent_panel_breakpoint_focus_target(false, true, Some(F::Detail)), Some(T::Detail));
    assert_eq!(subagent_panel_breakpoint_focus_target(true, false, Some(F::Detail)), Some(T::Detail));
    assert_eq!(subagent_panel_breakpoint_focus_target(true, false, Some(F::Back)), Some(T::Roster));
    assert_eq!(subagent_panel_breakpoint_focus_target(false, true, Some(F::Roster)), Some(T::Roster));
    assert_eq!(subagent_panel_breakpoint_focus_target(false, false, Some(F::Detail)), None);
    assert_eq!(subagent_panel_breakpoint_focus_target(false, true, None), None);
}

/// ts: chat and workspace jointly own compact navigation state
#[test]
fn chat_and_workspace_jointly_own_compact_navigation_state() {
    let key = |c: &str, w: &str| subagent_panel_owner_key(Some(c), Some(w));
    assert_eq!(key("chat-1", "workspace-1"), key("chat-1", "workspace-1"));
    assert_ne!(key("chat-1", "workspace-1"), key("chat-2", "workspace-1"));
    assert_ne!(key("chat-1", "workspace-1"), key("chat-1", "workspace-2"));
}

// ── `<CopyButton>` ──

use aiden_feature_subagents::copy::{CopyStatus, copy_button};

const COPY_KEY: &str = "copy-result";

struct CopyCase {
    text: String,
    mounted: bool,
    copy: CopyButtons,
    now_ms: i64,
}

impl CopyButtonHost for CopyCase {
    fn copy_buttons(&self) -> &CopyButtons {
        &self.copy
    }
    fn copy_buttons_mut(&mut self) -> &mut CopyButtons {
        &mut self.copy
    }
    fn copy_now_ms(&self) -> i64 {
        self.now_ms
    }
}

fn render_copy(s: &CopyCase, _cx: &mut Cx<CopyCase>) -> El {
    let p = Pal::fallback(Scheme::Light);
    let body = col().key("copy-root").w(300.0).h(80.0);
    if s.mounted { body.child(copy_button(s, COPY_KEY, &s.text, "Copy result", &p)) } else { body }
}

fn mount_copy(text: &str) -> (Harness<CopyCase>, rune::clipboard::MemoryClipboard) {
    let case = CopyCase { text: text.to_owned(), mounted: true, copy: CopyButtons::new(), now_ms: 10_000 };
    let mut h = Harness::mount(case, render_copy, (300.0, 80.0), false);
    let board = rune::clipboard::memory();
    h.rt.use_clipboard(&board);
    h.settle();
    (h, board)
}

/// `data-copy-status`, `aria-label`, `title` (the hover tooltip), and the sr-only announcement.
fn copy_facts(h: &mut Harness<CopyCase>) -> (CopyStatus, String, String, String) {
    let status = {
        let s = h.state();
        s.copy.status(COPY_KEY, &s.text, s.now_ms)
    };
    let name = h.by_key(COPY_KEY).and_then(|n| n.name().map(str::to_owned)).unwrap_or_default();
    // A press hides the tooltip until the pointer leaves, as a browser's `title` does.
    h.hover("copy-root");
    h.settle();
    assert!(h.hover(COPY_KEY), "copy button is hoverable");
    h.advance(1_500.0);
    h.settle();
    let title = h.rt.help_tooltip().map(|(text, _)| text.to_owned()).unwrap_or_default();
    let announcement = all_nodes(h)
        .into_iter()
        .find(|n| n["role"].as_str() == Some("status"))
        .and_then(|n| n["name"].as_str().map(str::to_owned))
        .unwrap_or_default();
    (status, name, title, announcement)
}

/// ts: CopyButton writes exact Markdown, encoded-looking, Unicode, and newline payloads
#[test]
fn copy_button_writes_exact_markdown_encoded_looking_unicode_and_newline_payloads() {
    let payloads = [
        "**Markdown** result",
        "encoded-looking: SGVsbG8gd29ybGQ= and 0xdeadbeef01234567",
        "combining: e\u{301}",
        "first line\nsecond line",
    ];
    let mut writes = Vec::new();
    for payload in payloads {
        let (mut h, board) = mount_copy(payload);
        assert!(h.click(COPY_KEY));
        h.settle();
        writes.push(board.text().map(|t| t.to_string()).unwrap_or_default());
        let (status, name, title, announcement) = copy_facts(&mut h);
        assert_eq!(status.as_str(), "copied");
        assert_eq!(name, "Copy result");
        assert_eq!(title, "Copied");
        assert_eq!(announcement, "Copied to clipboard.");
    }
    assert_eq!(writes, payloads);
}

/// ts: CopyButton exposes a polite failure state without claiming success
#[test]
fn copy_button_exposes_a_polite_failure_state_without_claiming_success() {
    let (mut h, board) = mount_copy("Result");
    board.fail_writes(Some("Clipboard unavailable"));
    assert!(h.click(COPY_KEY));
    h.settle();
    let (status, name, title, announcement) = copy_facts(&mut h);
    assert_eq!(status.as_str(), "error");
    assert_eq!(name, "Copy result");
    assert_ne!(name, "Copied");
    assert_eq!(title, "Copy failed — try again");
    assert_eq!(announcement, "Copy failed. Try again.");
    let polite = all_nodes(&h).into_iter().find(|n| n["name"].as_str() == Some("Copy failed. Try again."));
    assert_eq!(polite.and_then(|n| n["role"].as_str().map(str::to_owned)).as_deref(), Some("status"));
}

/// ts: CopyButton ignores stale out-of-order clipboard completions
#[test]
fn copy_button_ignores_stale_out_of_order_clipboard_completions() {
    // Rune's memory clipboard settles synchronously, so the two pending writes are the two
    // `begin` versions the button's press takes, completed in reverse order.
    let (mut h, _board) = mount_copy("first");
    let (mut first, mut second) = (0, 0);
    h.update(|s, _| {
        first = s.copy.begin(COPY_KEY, "first");
        second = s.copy.begin(COPY_KEY, "first");
    });
    h.update(|s, _| assert!(s.copy.complete(COPY_KEY, second, true, s.now_ms)));
    h.settle();
    let (status, name, title, _) = copy_facts(&mut h);
    assert_eq!((status.as_str(), title.as_str(), name.as_str()), ("copied", "Copied", "Copy result"));
    h.update(|s, _| assert!(!s.copy.complete(COPY_KEY, first, false, s.now_ms), "a stale completion is ignored"));
    h.settle();
    let (status, _, title, announcement) = copy_facts(&mut h);
    assert_eq!((status.as_str(), title.as_str()), ("copied", "Copied"));
    assert_eq!(announcement, "Copied to clipboard.");
}

/// ts: CopyButton ignores a pending result after text changes or unmount
#[test]
fn copy_button_ignores_a_pending_result_after_text_changes_or_unmount() {
    let (mut h, _board) = mount_copy("old");
    let mut old = 0;
    h.update(|s, _| old = s.copy.begin(COPY_KEY, "old"));
    h.update(|s, _| s.text = "new".to_owned());
    h.update(|s, _| {
        s.copy.complete(COPY_KEY, old, true, s.now_ms);
    });
    h.settle();
    let (status, name, title, announcement) = copy_facts(&mut h);
    assert_eq!(status.as_str(), "idle");
    assert_eq!(title, "Copy result");
    assert_eq!(name, "Copy result");
    assert_eq!(announcement, "");

    let mut newer = 0;
    h.update(|s, _| newer = s.copy.begin(COPY_KEY, "new"));
    h.update(|s, _| {
        s.mounted = false;
        s.copy.forget(COPY_KEY);
    });
    h.settle();
    h.update(|s, _| assert!(!s.copy.complete(COPY_KEY, newer, true, s.now_ms), "unmounted completion is ignored"));
    h.update(|s, _| s.mounted = true);
    h.settle();
    assert_eq!(copy_facts(&mut h).0.as_str(), "idle");
}

/// ts: CopyButton does not invalidate a completion from an interrupted speculative render
#[test]
fn copy_button_does_not_invalidate_a_completion_from_an_interrupted_speculative_render() {
    // Rune has no speculative renders: a view that reads other text and is then replaced by
    // the stable one never touches the button's pending version.
    let (mut h, _board) = mount_copy("stable");
    let mut version = 0;
    h.update(|s, _| version = s.copy.begin(COPY_KEY, "stable"));
    h.update(|s, _| s.text = "speculative".to_owned());
    h.settle();
    h.update(|s, _| s.text = "stable".to_owned());
    h.settle();
    h.update(|s, _| assert!(s.copy.complete(COPY_KEY, version, true, s.now_ms)));
    h.settle();
    let (status, _, title, _) = copy_facts(&mut h);
    assert_eq!((status.as_str(), title.as_str()), ("copied", "Copied"));
}

/// The panel's props for `s` without a mounted view (the detail announcement effect's inputs).
fn props_of(s: &Panel) -> SubagentsPanelProps<'_> {
    SubagentsPanelProps {
        runs: &s.runs,
        selected_run_id: s.selected.as_deref(),
        compact_detail: s.compact,
        tree_expansion: &s.tree_expansion,
        lane_expansion: &s.lane_expansion,
        stop_pending: &s.stop_pending,
        context_usage: Arc::clone(&s.context_usage),
        now_ms: s.now_ms,
        reduced_motion: true,
        detail: None,
        can_resume: s.can_resume,
        resuming_workflow_ids: &s.resuming,
        compact: s.narrow,
        selected_run_snapshot: s.selected_run_snapshot.as_ref(),
        handoff_snapshots: &s.handoffs,
        detail_loading: s.detail_loading,
        detail_error: s.detail_error.as_deref(),
        effect_activity: &[],
        stop_errors: &s.stop_errors,
        can_stop: s.can_stop,
        can_retry_detail: s.can_retry_detail,
        transcript_refresh_failed: false,
        can_retry_transcript: false,
        markdown: None,
        helper_chat: None,
    }
}

/// ts: an inactive detail does not consume a saved refresh failure announcement
#[test]
fn an_inactive_detail_does_not_consume_a_saved_refresh_failure_announcement() {
    use aiden_feature_subagents::announcer::SubagentLiveAnnouncer;
    use aiden_feature_subagents::panel_state::subagent_panel_owner_key;

    let snapshot = v2_run(json!({
        "runId": "saved-inactive", "childId": "child-saved-inactive", "state": "completed",
        "finishedAt": 4_000, "terminalMarkdown": "Last saved result",
    }));
    let mut saved = view(snapshot.clone());
    saved.reference_message_id = Some("message-saved-inactive".to_owned());
    let mut host = panel_host(vec![saved], "saved-inactive");
    host.selected_run_snapshot = Some(serde_json::from_value(snapshot).expect("snapshot"));
    let owner = subagent_panel_owner_key(Some("chat-inactive"), Some("workspace-1"));
    let mut announcer = SubagentLiveAnnouncer::new();
    let mut now = 0.0;
    // One render of `<SubagentsPanel active detailLoading detailError>` and its effects, then
    // `setTimeout(10)`.
    let mut render = |host: &mut Panel, active: bool, loading: bool, error: Option<&str>| {
        host.detail_loading = loading;
        host.detail_error = error.map(str::to_owned);
        let state = props_of(host).detail_announcement_state(&owner);
        announcer.frame(now, &owner, &[], Some((active, state)));
        now += 200.0;
        announcer.frame(now, &owner, &[], None);
        announcer.announcement()
    };

    render(&mut host, true, false, None);
    render(&mut host, false, true, None);
    assert_eq!(render(&mut host, false, false, Some("history unavailable")), "");
    assert_eq!(
        render(&mut host, true, false, Some("history unavailable")),
        "Could not refresh saved activity for Code scout. Showing the last available activity. Retry is available."
    );
}

// ── SubagentChips (the transcript's chips, mounted under the real transcript view) ──

type ChipHarness = Harness<aiden_feature_transcript::fakes::FakeHost>;

fn chips_view(
    s: &aiden_feature_transcript::fakes::FakeHost,
    cx: &mut Cx<aiden_feature_transcript::fakes::FakeHost>,
) -> El {
    aiden_feature_transcript::view(s, cx)
}

fn mount_transcript(host: aiden_feature_transcript::fakes::FakeHost) -> ChipHarness {
    let mut host = host;
    aiden_feature_transcript::sync(&mut host);
    let mut h = Harness::mount(host, chips_view, (900.0, 3000.0), false);
    h.update(|_, _| {});
    h
}

/// `<SubagentChips runs={…}>`: live snapshots before a message reference exists.
fn mount_chips(runs: Vec<Value>) -> ChipHarness {
    let mut host = aiden_feature_transcript::fakes::FakeHost::new("chat-1", Vec::new());
    host.reduced = true;
    host.now = 2_500.0;
    host.snapshot.subagents_enabled = true;
    host.snapshot.live_subagents = runs.into_iter().map(|run| serde_json::from_value(run).expect("snapshot")).collect();
    mount_transcript(host)
}

/// Whether element `i` lies inside the element keyed `key` (or is it).
fn inside_key(all: &[rune::runtime::ElementInfo], mut i: usize, key: &str) -> bool {
    loop {
        if all[i].key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))) {
            return true;
        }
        match all[i].parent {
            Some(parent) => i = parent,
            None => return false,
        }
    }
}

/// The live (not inert, not exiting) elements inside `key`.
fn within<S>(h: &Harness<S>, key: &str) -> Vec<rune::runtime::ElementInfo> {
    let all = h.elements();
    (0..all.len())
        .filter(|&i| !all[i].inert && !all[i].exiting && inside_key(&all, i, key))
        .map(|i| all[i].clone())
        .collect()
}

/// The chip buttons (`data-subagent-chip-run-id`), in order: (key, accessible name).
fn chip_buttons(h: &ChipHarness) -> Vec<(String, String)> {
    h.elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && e.role == "button")
        .filter_map(|e| {
            let key = e.key.clone()?;
            let tail = key.rsplit('/').next().unwrap_or(&key).to_owned();
            tail.starts_with("subagent-chip:").then(|| (tail, e.label.clone().unwrap_or_default()))
        })
        .collect()
}

fn chip_texts(h: &ChipHarness, run_id: &str) -> Vec<String> {
    within(h, &aiden_feature_transcript::subagent_chips::subagent_chip_key(run_id))
        .into_iter()
        .filter_map(|e| e.text)
        .collect()
}

fn chip_mark(h: &ChipHarness, run_id: &str) -> Option<String> {
    within(h, &aiden_feature_transcript::subagent_chips::subagent_chip_key(run_id)).into_iter().find_map(|e| {
        let key = e.key?;
        let tail = key.rsplit('/').next().unwrap_or(&key).to_owned();
        tail.starts_with("aiden-mark-").then_some(tail)
    })
}

/// `reference(runIds)` with its embedded terminal items.
fn saved_message_reference(items: Value) -> Value {
    let list = items.as_array().expect("items");
    let run_ids: Vec<Value> = list.iter().map(|item| item["runId"].clone()).collect();
    let count = |state: &str| list.iter().filter(|item| item["state"] == state).count();
    json!({
        "version": 1, "generationId": "generation-1", "runIds": run_ids, "items": items,
        "total": list.len(), "completed": count("completed"), "failed": count("failed"),
        "timedOut": 0, "interrupted": 0,
    })
}

fn assistant_with_subagents(reference: Value) -> Value {
    json!({ "id": "assistant-1", "role": "assistant", "content": "Done.", "createdAt": 2, "subagents": reference })
}

fn open_group(h: &mut ChipHarness) {
    let toggle = h
        .elements()
        .into_iter()
        .find(|e| {
            !e.inert
                && e.role == "button"
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.rsplit('/').next().unwrap_or(k).starts_with("subagent-group-toggle:"))
        })
        .and_then(|e| e.key)
        .expect("group toggle");
    if chip_buttons(h).is_empty() {
        h.click(&toggle);
    }
}

/// ts: subagent chips are accessible buttons with live or frozen activity marks
#[test]
fn subagent_chips_are_accessible_buttons_with_live_or_frozen_activity_marks() {
    let h = mount_chips(vec![
        run("active", json!({ "label": "Active scout" })),
        run(
            "done",
            json!({ "label": "Finished reviewer", "role": "reviewer", "state": "completed", "finishedAt": 3_000 }),
        ),
    ]);
    let chips = chip_buttons(&h);
    assert_eq!(chips.len(), 2, "{chips:?}");
    assert!(chips.contains(&(
        "subagent-chip:active".to_owned(),
        "Open Active scout. Status: Reading component boundaries.".to_owned()
    )));
    assert!(chips.contains(&("subagent-chip:done".to_owned(), "Open Finished reviewer. Status: Done.".to_owned())));
    assert!(chip_texts(&h, "active").contains(&"Reading component boundaries".to_owned()));
    assert!(chip_texts(&h, "done").contains(&"Done".to_owned()));
    // Each chip carries an Aiden activity mark: the running scout's reads, the finished
    // reviewer's is its still pose (motion is covered by the marks case below).
    assert_eq!(chip_mark(&h, "active").as_deref(), Some("aiden-mark-scan-grid"));
    assert!(chip_mark(&h, "done").is_some());
    // No live region rides on the chips; the single announcer owns live speech.
    let all = h.elements();
    assert!(all.iter().all(|e| e.role != "status"), "chips add no status region");
    let text: Vec<String> = all.iter().filter_map(|e| e.text.clone()).collect();
    assert!(!text.iter().any(|t| t.contains("1 active subagent; 1 done.")), "{text:?}");
}

/// ts: archived chips use embedded terminal metadata without loading snapshots
#[test]
fn archived_chips_use_embedded_terminal_metadata_without_loading_snapshots() {
    let reference = saved_message_reference(json!([
        { "runId": "saved", "label": "Saved reviewer", "role": "reviewer", "state": "failed" },
    ]));
    let mut host = aiden_feature_transcript::fakes::FakeHost::new(
        "chat-1",
        aiden_feature_transcript::fakes::FakeHost::messages(json!([assistant_with_subagents(reference)])),
    );
    host.reduced = true;
    host.snapshot.subagents_enabled = true;
    let mut h = mount_transcript(host);
    open_group(&mut h);
    assert_eq!(
        chip_buttons(&h),
        vec![("subagent-chip:saved".to_owned(), "Open Saved reviewer. Status: Failed.".to_owned())]
    );
    let texts = chip_texts(&h, "saved");
    assert!(texts.contains(&"Saved reviewer".to_owned()), "{texts:?}");
    assert!(texts.contains(&"Failed".to_owned()), "{texts:?}");
    assert!(chip_mark(&h, "saved").is_some());
    // The chip came from the reference alone: nothing asked for the run's saved snapshot.
    assert!(h.state().snapshot.live_subagents.is_empty());
    assert!(h.state().opened_subagents.is_empty());
}

/// ts: streaming chips render ordered live snapshots before a message reference exists
#[test]
fn streaming_chips_render_ordered_live_snapshots_before_a_message_reference_exists() {
    let h = mount_chips(vec![
        run("first", json!({ "label": "First scout" })),
        run("second", json!({ "label": "Second scout", "startedAt": 1_500 })),
    ]);
    assert!(h.by_role("group", "2 scouts").is_some(), "the live batch is one labelled group");
    let names: Vec<String> = chip_buttons(&h).into_iter().map(|(_, name)| name).collect();
    let first = names.iter().position(|n| n.starts_with("Open First scout")).expect("first chip");
    let second = names.iter().position(|n| n.starts_with("Open Second scout")).expect("second chip");
    assert!(first < second, "{names:?}");

    let empty = mount_chips(Vec::new());
    assert!(chip_buttons(&empty).is_empty());
    assert!(
        empty.elements().iter().all(|e| e.role != "group" || e.label.as_deref().is_none_or(|l| !l.ends_with("scouts")))
    );
}

fn asking_and_generic() -> (Value, Value, &'static str) {
    let question = "Should I delete the generated fixtures in tests/tmp?";
    let asking = v2_run(json!({
        "runId": "asking", "childId": "child-asking", "label": "Fixture cleaner",
        "state": "needs_attention", "activity": question,
    }));
    let generic = v2_run(json!({
        "runId": "generic", "childId": "child-generic", "label": "Silent scout",
        "state": "needs_attention", "activity": "Needs attention.",
    }));
    (asking, generic, question)
}

/// ts: a waiting child shows its pending question in chips, roster, detail, and live summary
#[test]
fn a_waiting_child_shows_its_pending_question_in_chips_roster_detail_and_live_summary() {
    let (asking, generic, question) = asking_and_generic();

    let chips = mount_chips(vec![asking.clone(), generic.clone()]);
    let names: Vec<String> = chip_buttons(&chips).into_iter().map(|(_, name)| name).collect();
    assert!(names.contains(&format!("Open Fixture cleaner. Status: Waiting on you: {question}.")), "{names:?}");
    assert!(names.contains(&"Open Silent scout. Status: Waiting on you.".to_owned()), "{names:?}");
    assert!(chip_texts(&chips, "asking").contains(&format!("Waiting on you: {question}")));
    assert!(!chip_texts(&chips, "generic").iter().any(|t| t == "Needs attention."));

    let roster = mount(vec![view(asking.clone()), view(generic.clone())], "asking");
    let rows = named(&roster, "tree-item");
    assert!(rows.contains(&format!("Fixture cleaner, scout, Waiting on you: {question}")), "{rows:?}");
    assert!(rows.contains(&"Silent scout, scout, Waiting on you".to_owned()), "{rows:?}");
    let asking_row: Vec<String> =
        within(&roster, &roster_row_key("asking")).into_iter().filter_map(|e| e.text).collect();
    assert_eq!(asking_row.iter().filter(|t| t.as_str() == question).count(), 1, "{asking_row:?}");
    let generic_row: Vec<String> =
        within(&roster, &roster_row_key("generic")).into_iter().filter_map(|e| e.text).collect();
    assert!(generic_row.contains(&"Review the renderer integration".to_owned()), "{generic_row:?}");
    assert!(!roster.elements().iter().any(|e| e.text.as_deref() == Some(question) && e.inert));

    let detail = mount_detail(detail_case(asking.clone()));
    assert!(detail_has(&detail, "Waiting on"));
    assert!(detail_has(&detail, question));
    let generic_detail = mount_detail(detail_case(generic.clone()));
    assert!(detail_has(&generic_detail, "Latest activity"));

    let mut latest = asking;
    latest["updatedAt"] = json!(9_000);
    let runs: Vec<SubagentRunSnapshot> =
        [latest, generic].into_iter().map(|r| serde_json::from_value(r).expect("snapshot")).collect();
    assert_eq!(
        aiden_feature_subagents::panel_state::subagent_snapshot_live_summary(&runs),
        format!(
            "2 active subagents: 2 waiting on you; 0 done. Latest active update: Fixture cleaner, Waiting on you: {question}."
        )
    );
}

/// ts: chips, roster, and detail show each child's recorded model and effort only when known
#[test]
fn chips_roster_and_detail_show_each_childs_recorded_model_and_effort_only_when_known() {
    let chosen = v2_run(json!({
        "runId": "chosen", "childId": "child-chosen", "label": "Cheap scout", "providerId": "anthropic",
        "modelId": "claude-haiku", "thinkingLevel": "xhigh", "modelSelection": "requested",
    }));
    let inherited = v2_run(json!({
        "runId": "inherited", "childId": "child-inherited", "label": "Parent-model scout", "providerId": "openai",
        "modelId": "gpt-main", "thinkingLevel": "high", "modelSelection": "inherited",
    }));
    let legacy = v2_run(
        json!({ "runId": "legacy", "childId": "child-legacy", "label": "Older scout", "modelId": "legacy-model" }),
    );

    let chips = mount_chips(vec![chosen.clone(), inherited.clone(), legacy.clone()]);
    let names: Vec<String> = chip_buttons(&chips).into_iter().map(|(_, name)| name).collect();
    assert!(
        names.contains(
            &"Open Cheap scout. Status: Reading component boundaries. Model Claude Haiku · Extra high.".to_owned()
        ),
        "{names:?}"
    );
    assert!(
        names.contains(
            &"Open Parent-model scout. Status: Reading component boundaries. Model GPT Main · High.".to_owned()
        ),
        "{names:?}"
    );
    assert!(names.contains(&"Open Older scout. Status: Reading component boundaries.".to_owned()), "{names:?}");

    let roster = mount(vec![view(chosen.clone()), view(inherited), view(legacy.clone())], "chosen");
    let rows = named(&roster, "tree-item");
    assert!(
        rows.contains(&"Cheap scout, scout, Running, Model anthropic/claude-haiku, effort extra high".to_owned()),
        "{rows:?}"
    );
    assert!(rows.contains(&"Older scout, scout, Running".to_owned()), "{rows:?}");
    // Inherited and legacy rows keep their compact layout; only a child-specific choice adds a line.
    let model_lines: Vec<(String, String)> = roster
        .elements()
        .into_iter()
        .filter_map(|e| {
            let key = e.key?;
            let tail = key.rsplit('/').next().unwrap_or(&key).to_owned();
            tail.starts_with("subagent-model-").then(|| (tail, e.text.unwrap_or_default()))
        })
        .collect();
    assert_eq!(
        model_lines,
        vec![("subagent-model-chosen".to_owned(), "anthropic/claude-haiku · Extra high".to_owned())]
    );

    // The detail names the model as people see it, with effort only when it is on.
    let chosen_detail = mount_detail(detail_case(chosen));
    assert!(detail_has(&chosen_detail, "Claude Haiku · Extra high"));
    for absent in ["anthropic/claude-haiku", "Chosen by the agent", "Model:"] {
        assert!(!detail_has(&chosen_detail, absent), "{absent}");
    }
    let legacy_detail = mount_detail(detail_case(legacy));
    assert!(detail_has(&legacy_detail, "Legacy Model"));
    assert!(!detail_has(&legacy_detail, "Effort") && !detail_has(&legacy_detail, "· Off"));
}

// ── Subagent approval cards (the approvals feature's card, as the chat pane mounts it) ──

fn approval_card(
    details: aiden_json::Value,
    tool_name: &str,
    scopes: Vec<aiden_shared::tool_approval_scope::ToolApprovalScope>,
    can_allow: bool,
) -> Harness<aiden_feature_approvals::fake::FakeApprovalsHost> {
    let mut pending = aiden_feature_approvals::PendingApproval::new("approval-1", tool_name, "summary");
    pending.details = Some(details);
    pending.scopes = scopes;
    pending.can_allow = can_allow;
    let mut state = aiden_feature_approvals::ApprovalsState::default();
    state.present(pending, 1);
    let mut h = Harness::mount(
        aiden_feature_approvals::fake::FakeApprovalsHost::new(state),
        aiden_feature_approvals::fake::view,
        (560.0, 900.0),
        false,
    );
    h.settle();
    h
}

fn card_text<S>(h: &Harness<S>) -> String {
    within(h, aiden_feature_approvals::CARD_KEY).into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join("\n")
}

fn card_buttons<S>(h: &Harness<S>) -> Vec<String> {
    within(h, aiden_feature_approvals::CARD_KEY)
        .into_iter()
        .filter(|e| e.role == "button")
        .filter_map(|e| e.label.or(e.text))
        .collect()
}

fn el_has_key<S>(h: &Harness<S>, key: &str) -> bool {
    h.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
}

fn has_label<S>(h: &Harness<S>, label: &str) -> bool {
    h.elements().iter().any(|e| !e.inert && e.label.as_deref() == Some(label))
}

fn workspace_write_details() -> aiden_json::Value {
    aiden_json::json!({
        "kind": "subagent-workspace-write", "operation": "edit", "childLabel": "Correct parser",
        "path": "renderer/shared/assistant.ts", "workspaceLabel": "Aiden", "worktreeLabel": "feature/approval-ui",
        "isManagedWorktree": true, "preDigestPrefix": "0123456789ab", "postDigestPrefix": "abcdef012345",
        "beforeBytes": 1_024, "afterBytes": 2_048, "diffPreview": "- old parser\n+ strict parser",
        "diffTruncated": true, "commandWillRun": false, "refuseIfChanged": true,
    })
}

fn with_extra(mut details: aiden_json::Value) -> aiden_json::Value {
    details.as_object_mut().expect("object").insert("extra", aiden_json::json!(true));
    details
}

/// ts: workspace-write approvals render exact bounded safety facts and stay wired to deny-first controls
#[test]
fn workspace_write_approvals_render_exact_bounded_safety_facts_and_stay_wired_to_deny_first_controls() {
    let mut card = approval_card(workspace_write_details(), "edit_file", Vec::new(), true);
    assert!(el_has_key(&card, "subagent-write-approval"));
    let text = card_text(&card);
    for fact in [
        "Edit file",
        "renderer/shared/assistant.ts",
        "Aiden",
        "feature/approval-ui",
        "0123456789ab · 1.0 KB",
        "abcdef012345 · 2.0 KB",
        "Change preview · truncated",
        "- old parser\n+ strict parser",
        "No command will run.",
        "refuse this change if the workspace or file has drifted",
        "Correct parser wants to ",
    ] {
        assert!(text.contains(fact), "missing {fact:?} in {text}");
    }
    assert_eq!(card_buttons(&card), ["Deny", "Allow once"], "Deny remains the first approval action");

    // `decidingApprovalRef`: once one decision is on its way, a second press sends nothing.
    card.click("approval-deny");
    card.click("approval-allow");
    assert_eq!(card.state().sent.len(), 1, "{:?}", card.state().sent);

    let malformed = approval_card(with_extra(workspace_write_details()), "edit_file", Vec::new(), true);
    let text = card_text(&malformed);
    assert!(text.contains("Invalid privileged approval blocked"), "{text}");
    assert!(!el_has_key(&malformed, "subagent-write-approval"));
    assert_eq!(card_buttons(&malformed), ["Deny"]);
    let label = malformed.by_key(aiden_feature_approvals::CARD_KEY).and_then(|n| n.name().map(str::to_owned));
    let described = all_nodes(&malformed)
        .into_iter()
        .filter_map(|n| n.get("description").and_then(Value::as_str).map(str::to_owned))
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        described.contains("Aiden cannot safely authorize this action from this view")
            || text.contains("Aiden cannot safely authorize this action from this view"),
        "{label:?} {described}"
    );
    assert_eq!(card_buttons(&approval_card(workspace_write_details(), "edit_file", Vec::new(), false)), ["Deny"]);
}

fn mutation_details(prior_unknown: bool, classification: &str) -> aiden_json::Value {
    aiden_json::json!({
        "kind": "subagent-mcp-mutation", "childLabel": "Publisher", "serverId": "docs", "toolName": "publish",
        "connectionDigestPrefix": "aaaaaaaaaaaa", "schemaDigestPrefix": "bbbbbbbbbbbb",
        "profileDigestPrefix": "cccccccccccc", "argumentDigestPrefix": "dddddddddddd",
        "classification": classification,
        "destructive": if prior_unknown { "unknown" } else { "destructive" },
        "idempotency": "not_declared",
        "openWorld": if prior_unknown { "unknown" } else { "open" },
        "taskSupport": if prior_unknown { "optional" } else { "forbidden" },
        "timeoutMs": 30_000, "canonicalArguments": "{\"title\":\"Launch\"}",
        "priorUnknownEffect": prior_unknown, "automaticRetry": false, "rollbackAvailable": false,
    })
}

/// ts: mutation approvals expose fixed risk copy, prior-unknown semantics, and deny-first controls
#[test]
fn mutation_approvals_expose_fixed_risk_copy_prior_unknown_semantics_and_deny_first_controls() {
    use aiden_shared::tool_approval_scope::ToolApprovalScope;
    let details = mutation_details(true, "unproven_mutating");
    let card =
        approval_card(details.clone(), "publish", vec![ToolApprovalScope::Chat, ToolApprovalScope::Always], true);
    assert!(el_has_key(&card, "subagent-mcp-mutation-approval"));
    assert!(has_label(&card, "Complete canonical MCP mutation arguments"));
    let text = card_text(&card);
    for fact in [
        "Mutation cannot be ruled out",
        "configured server controls the effect",
        "Data outside Aiden may change",
        "Rollback is unavailable",
        "outcome unknown",
        "Automatic retry is disabled",
        "prior call to this target has an unknown outcome",
        "Publisher wants to call docs:publish",
    ] {
        assert!(text.contains(fact), "missing {fact:?} in {text}");
    }
    assert_eq!(
        aiden_feature_approvals::subagent::inspect_subagent_approval(Some(&details)).allow_label(),
        Some("Allow once after unknown outcome")
    );
    assert_eq!(
        card_buttons(&card),
        ["Deny", "Allow once after unknown outcome"],
        "Deny remains first, and an external mutation is never remembered"
    );

    let malformed = approval_card(with_extra(details), "publish", Vec::new(), true);
    assert!(card_text(&malformed).contains("Invalid privileged approval blocked"));
    assert_eq!(card_buttons(&malformed), ["Deny"]);
}

/// ts: mounted mutation approval exposes VoiceOver relationships and starts focus on Deny
#[test]
fn mounted_mutation_approval_exposes_voiceover_relationships_and_starts_focus_on_deny() {
    let mut card = approval_card(mutation_details(false, "declared_mutating"), "publish", Vec::new(), true);
    // The card is one region named for the request and described by its summary.
    let region = node_by_key_in(&card, aiden_feature_approvals::CARD_KEY);
    assert_eq!(region.get("role").and_then(Value::as_str), Some("region"));
    assert!(region.get("name").and_then(Value::as_str).is_some_and(|n| !n.is_empty()), "{region}");
    assert!(region.get("description").and_then(Value::as_str).is_some_and(|d| !d.is_empty()), "{region}");
    assert!(has_label(&card, "Complete canonical MCP mutation arguments"));
    let buttons = card_buttons(&card);
    assert_eq!(buttons.first().map(String::as_str), Some("Deny"));
    // Arrival focuses the card; the first control focus reaches is Deny.
    card.focus(aiden_feature_approvals::CARD_KEY);
    card.press("Tab");
    assert!(card.focused().is_some_and(|k| k.ends_with("approval-deny")), "{:?}", card.focused());
}

fn node_by_key_in<S>(h: &Harness<S>, key: &str) -> Value {
    all_nodes(h)
        .into_iter()
        .find(|n| n.get("key").and_then(Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
        .unwrap_or_else(|| panic!("no node keyed {key}"))
}

// ── SubagentMark ──

struct MarkCase {
    role: aiden_subagents::wire::SubagentRole,
    state: aiden_transcript_core::subagent_view::SubagentViewState,
    activity: &'static str,
    size: f32,
    seconds: f64,
}

fn render_mark(s: &MarkCase, _cx: &mut Cx<MarkCase>) -> El {
    let theme = aiden_markdown::MarkdownTheme::fallback(Scheme::Light);
    col().child(aiden_feature_transcript::subagent_chips::subagent_mark(
        Some(s.role),
        s.state,
        Some(s.activity),
        s.size,
        &theme,
        s.seconds,
    ))
}

/// The mark's key and its shapes' rects at `seconds`.
fn mark_pose(case: MarkCase) -> (String, [f32; 4], Vec<[f32; 4]>) {
    let h = Harness::mount(case, render_mark, (200.0, 200.0), false);
    let all = h.elements();
    let root = all
        .iter()
        .position(|e| e.key.as_deref().is_some_and(|k| k.rsplit('/').next().unwrap_or(k).starts_with("aiden-mark-")))
        .expect("mark");
    let key = all[root].key.clone().unwrap();
    let shapes = all.iter().filter(|e| e.parent == Some(root)).map(|e| e.rect).collect();
    (key.rsplit('/').next().unwrap_or(&key).to_owned(), all[root].rect, shapes)
}

/// ts: subagents reuse Aiden's activity marks and freeze terminal motion
#[test]
fn subagents_reuse_aidens_activity_marks_and_freeze_terminal_motion() {
    use aiden_subagents::wire::SubagentRole::{Planner, Reviewer, Scout};
    use aiden_transcript_core::activity::ActivityMark;
    use aiden_transcript_core::subagent_view::subagent_activity_mark as mark;
    let st = state_of;
    assert_eq!(mark(st("queued"), Some(Reviewer), None), ActivityMark::Bounce);
    assert_eq!(mark(st("needs_attention"), Some(Scout), Some("Which file?")), ActivityMark::Glance);
    assert_eq!(mark(st("running"), Some(Reviewer), Some("Searching workspace text")), ActivityMark::ScanGrid);
    assert_eq!(mark(st("running"), Some(Scout), Some("Reviewing workspace context")), ActivityMark::TriStep);
    assert_eq!(mark(st("running"), Some(Scout), Some("Writing a bounded report")), ActivityMark::Compose);
    assert_eq!(mark(st("running"), Some(Planner), None), ActivityMark::TriStep);
    assert_eq!(mark(st("running"), Some(Reviewer), None), ActivityMark::QuadShuffle);

    let live = |seconds| MarkCase {
        role: Planner,
        state: st("running"),
        activity: "Reading a workspace file",
        size: 64.0,
        seconds,
    };
    let (key, rect, early) = mark_pose(live(0.0));
    let (_, _, later) = mark_pose(live(0.37));
    assert_eq!(key, "aiden-mark-scan-grid");
    assert_eq!((rect[2], rect[3]), (64.0, 64.0));
    assert_ne!(early, later, "a running subagent's mark moves");

    let terminal = |seconds| MarkCase {
        role: Reviewer,
        state: st("completed"),
        activity: "Writing a bounded report",
        size: 20.0,
        seconds,
    };
    let (key, rect, early) = mark_pose(terminal(0.0));
    let (_, _, later) = mark_pose(terminal(0.37));
    assert_eq!(key, "aiden-mark-compose");
    assert_eq!((rect[2], rect[3]), (20.0, 20.0));
    assert_eq!(early, later, "a finished subagent's mark holds still");
}

// ── Mounted SubagentsPanel contracts ──

fn focused_is(h: &Harness<Panel>, key: &str) -> bool {
    h.focused().is_some_and(|k| k == key || k.ends_with(&format!("/{key}")))
}

fn tree_snapshots(revision: u32) -> Vec<SubagentRunView> {
    let parent = v2_run(json!({
        "runId": "mounted-parent", "childId": "child-mounted-parent", "label": "Mounted parent",
        "state": "completed", "finishedAt": 3_000, "revision": revision,
    }));
    let child = v2_run(json!({
        "runId": "mounted-child", "childId": "child-mounted-child", "groupId": "mounted-parent:nested-1",
        "label": "Mounted child", "parentRunId": "mounted-parent", "depth": 2, "state": "running",
        "revision": revision,
    }));
    vec![view(parent), view(child)]
}

/// ts: mounted narrow tree keeps the selected semantic treeitem focused across live revisions
#[test]
fn mounted_narrow_tree_keeps_the_selected_semantic_treeitem_focused_across_live_revisions() {
    let mut host = panel_host(tree_snapshots(1), "mounted-child");
    host.narrow = true;
    host.width = 356.0;
    let mut h = mount_panel(host);
    assert!(h.by_role("tree", "Subagent run hierarchy").is_some());
    let items: Vec<Value> =
        nodes(&h).into_iter().filter(|n| n.get("role").and_then(Value::as_str) == Some("tree-item")).collect();
    assert_eq!(items.len(), 2);
    let levels: Vec<u64> = items.iter().filter_map(|n| n.get("level").and_then(Value::as_u64)).collect();
    assert_eq!(levels, [1, 2]);
    assert!(states(&node_by_key(&h, &roster_row_key("mounted-child"))).iter().any(|s| s == "selected"));

    h.focus(&roster_row_key("mounted-child"));
    h.update(|s, _| s.runs = tree_snapshots(2));
    h.settle();
    assert!(
        focused_is(&h, &roster_row_key("mounted-child")),
        "a live revision preserves the selected treeitem node and focus: {:?}",
        h.focused()
    );
}

/// ts: live-to-persisted chip focus waits by run ID and never overrides moved focus
#[test]
fn live_to_persisted_chip_focus_waits_by_run_id_and_never_overrides_moved_focus() {
    let chip = aiden_feature_transcript::subagent_chips::subagent_chip_key("run-1");
    let live = || vec![run("run-1", json!({ "label": "Run 1", "state": "completed", "finishedAt": 3_000 }))];
    let persisted = || {
        aiden_feature_transcript::fakes::FakeHost::messages(json!([assistant_with_subagents(saved_message_reference(
            json!([{ "runId": "run-1", "label": "Run 1", "role": "scout", "state": "completed" }])
        ))]))
    };
    let swap = |h: &mut ChipHarness| {
        h.update(|s, _| {
            s.snapshot.live_subagents.clear();
            s.snapshot.messages = persisted();
            aiden_feature_transcript::sync(s);
        });
        h.settle();
    };
    let focused_chip = |h: &ChipHarness| h.focused().is_some_and(|k| k == chip || k.ends_with(&format!("/{chip}")));

    let mut h = mount_chips(live());
    h.focus(&chip);
    assert!(focused_chip(&h));
    swap(&mut h);
    // The persisted group renders the same run: its chip (or the group that holds it) keeps focus.
    let focused = h.focused().unwrap_or_default();
    assert!(
        focused_chip(&h) || focused.rsplit('/').next().unwrap_or(&focused).starts_with("subagent-group-toggle:"),
        "focus follows run-1 into the persisted message: {focused}"
    );

    // Focus the user moved elsewhere is never taken back.
    let mut moved = mount_chips(live());
    moved.focus(&chip);
    let toggle = moved
        .elements()
        .into_iter()
        .find(|e| {
            e.key.as_deref().is_some_and(|k| k.rsplit('/').next().unwrap_or(k).starts_with("subagent-group-toggle:"))
        })
        .and_then(|e| e.key)
        .expect("group toggle");
    moved.focus(&toggle);
    swap(&mut moved);
    assert!(!focused_chip(&moved), "{:?}", moved.focused());
}

/// ts: mounted SubagentsPanel preserves narrow content and controls across exact width contracts
#[test]
fn mounted_subagents_panel_preserves_narrow_content_and_controls_across_exact_width_contracts() {
    let long_label = format!("Long Unicode reviewer 😀 {}", "界".repeat(96));
    let long_model = format!("provider/model-{}", "m".repeat(180));
    let long_task = format!("Inspect {} and preserve Unicode 🧭", "task_segment_".repeat(90));
    let long_result = format!("Result {} завершено", "result_segment_".repeat(100));
    let parent = v2_run(json!({
        "runId": "narrow-parent", "childId": "child-narrow-parent", "label": format!("Parent {long_label}"),
        "modelId": long_model, "taskPreview": long_task, "state": "running",
    }));
    let child = v2_run(json!({
        "runId": "narrow-child", "childId": "child-narrow-child", "parentRunId": "narrow-parent", "depth": 2,
        "label": long_label, "modelId": long_model, "taskPreview": long_task, "state": "completed",
        "activity": null, "finishedAt": 4_000, "updatedAt": 4_000, "terminalMarkdown": long_result,
    }));
    let mut child_view = view(child);
    child_view.reference_message_id = Some("message-narrow-child".to_owned());
    let pending = SubagentRunView {
        run_id: "narrow-pending".to_owned(),
        generation_id: "generation-1".to_owned(),
        label: format!("Pending {long_label}"),
        role: Some(aiden_subagents::wire::SubagentRole::Reviewer),
        state: state_of("completed"),
        terminal: true,
        sort_key: "9999:narrow-pending".to_owned(),
        reference_message_id: Some("message-narrow-pending".to_owned()),
        snapshot: None,
    };
    let runs = vec![view(parent), child_view, pending];

    for width in [276.0_f32, 356.0, 456.0, 520.0, 620.0] {
        let compact = width < 620.0;
        let mut host = panel_host(runs.clone(), "narrow-child");
        host.width = width;
        host.narrow = compact;
        host.can_stop = true;
        host.can_retry_detail = true;
        // The mounted container is exactly `width` wide (the view's root fills the window).
        let mut h = Harness::mount(host, render, (width, 900.0), false);
        h.settle();
        let fits = |h: &Harness<Panel>, key: &str| {
            let rect = h
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
                .unwrap_or_else(|| panic!("{width}px: no {key}"))
                .rect;
            assert!(rect[0] >= -0.5 && rect[0] + rect[2] <= width + 0.5, "{width}px: {key} overflows at {rect:?}");
        };

        // The roster keeps its semantic tree, and its rows stay inside the panel.
        let items: Vec<Value> =
            nodes(&h).into_iter().filter(|n| n.get("role").and_then(Value::as_str) == Some("tree-item")).collect();
        assert_eq!(items.len(), 3, "{width}px keeps the semantic tree intact");
        let selected: Vec<&Value> = items.iter().filter(|n| states(n).iter().any(|s| s == "selected")).collect();
        assert_eq!(selected.len(), 1);
        assert!(
            selected[0]
                .get("key")
                .and_then(Value::as_str)
                .is_some_and(|k| k.ends_with(&roster_row_key("narrow-child")))
        );
        assert!(selected[0].get("name").and_then(Value::as_str).is_some_and(|n| n.contains("Long Unicode reviewer")));
        for id in ["narrow-parent", "narrow-child", "narrow-pending"] {
            fits(&h, &roster_row_key(id));
        }
        h.focus(&roster_row_key("narrow-child"));
        assert!(focused_is(&h, &roster_row_key("narrow-child")));

        // A refresh request (`detailRequestVersion`) opens the detail; it fails.
        h.update(|s, _| {
            s.compact = compact;
            s.detail_error = Some("persisted refresh failed".to_owned());
        });
        h.settle();
        let heading = node_by_key(&h, SUBAGENT_DETAIL_HEADING_KEY);
        assert!(
            heading.get("name").and_then(Value::as_str).is_some_and(|n| n.contains("Long Unicode reviewer")),
            "{heading}"
        );
        fits(&h, SUBAGENT_DETAIL_HEADING_KEY);
        fits(&h, "subagent-detail-region");
        fits(&h, "subagent-detail-model-narrow-child");
        let texts = detail_texts(&h);
        assert!(texts.iter().any(|t| t == &long_task), "{width}px retains the whole task");
        assert!(
            texts.iter().any(|t| t.contains("result_segment_") && t.contains("завершено")),
            "{width}px retains the long result"
        );
        let buttons = button_names(&h);
        assert!(buttons.iter().any(|b| b == "Retry refresh"), "{width}px retains refresh retry: {buttons:?}");
        assert!(buttons.iter().any(|b| b.starts_with("Copy what ")), "{buttons:?}");
        assert!(buttons.iter().any(|b| b.starts_with("Copy result from")), "{buttons:?}");
        assert_eq!(buttons.iter().any(|b| b == "Back to subagents"), compact, "{width}px Back: {buttons:?}");

        h.update(|s, _| {
            s.selected = Some("narrow-parent".to_owned());
            s.detail_error = None;
        });
        h.settle();
        assert!(
            button_names(&h).iter().any(|b| b.starts_with("Stop subtree")),
            "{width}px retains the labeled Stop action"
        );

        h.update(|s, _| {
            s.selected = Some("narrow-pending".to_owned());
            s.detail_loading = true;
        });
        h.settle();
        assert!(has_text(&h, "Loading subagent activity…"), "{width}px retains pending detail copy");
        h.update(|s, _| {
            s.detail_loading = false;
            s.detail_error = Some("missing persisted detail".to_owned());
        });
        h.settle();
        assert!(
            h.by_key("subagent-detail-unavailable-narrow-pending").is_some(),
            "{width}px retains the unavailable callout"
        );
        assert!(
            button_names(&h).iter().any(|b| b.starts_with("Retry loading details for")),
            "{width}px retains labeled retry"
        );
    }
}

fn ab_runs(ids: &[&str]) -> Vec<SubagentRunView> {
    ids.iter()
        .map(|id| view(v2_run(json!({ "runId": id, "childId": format!("child-{id}"), "label": format!("Run {id}") }))))
        .collect()
}

/// ts: mounted compact selection repair restores Back and breakpoint focus to the surviving row
#[test]
fn mounted_compact_selection_repair_restores_back_and_breakpoint_focus_to_the_surviving_row() {
    let compact_detail = |runs: &[&str]| {
        let mut host = panel_host(ab_runs(runs), "A");
        host.narrow = true;
        host.compact = true;
        host.width = 356.0;
        host.outside = true;
        mount_panel(host)
    };
    let rerender = |h: &mut Harness<Panel>, runs: &[&str], narrow: bool, compact: bool| {
        let runs = ab_runs(runs);
        h.update(move |s, _| {
            s.runs = runs;
            s.narrow = narrow;
            s.compact = compact;
        });
        h.settle();
    };

    let mut h = compact_detail(&["A", "B"]);
    h.focus(SUBAGENT_DETAIL_HEADING_KEY);
    rerender(&mut h, &["B"], true, true);
    assert!(
        !focused_is(&h, &roster_row_key("B")),
        "repairing selection alone does not move focus into the hidden roster"
    );
    rerender(&mut h, &["B"], true, false);
    assert!(focused_is(&h, &roster_row_key("B")), "Back focuses the repaired surviving row: {:?}", h.focused());

    let mut h = compact_detail(&["A", "B"]);
    h.focus("subagent-back-to-list");
    rerender(&mut h, &["B"], false, true);
    assert!(
        focused_is(&h, &roster_row_key("B")),
        "a compact-to-wide breakpoint restores the repaired roster row: {:?}",
        h.focused()
    );

    let mut h = compact_detail(&["A", "B"]);
    h.focus(OUTSIDE_KEY);
    rerender(&mut h, &["B"], true, true);
    assert!(focused_is(&h, OUTSIDE_KEY), "selection repair never steals focus from outside Subagents");
}

struct AnnouncerCase {
    announcer: aiden_feature_subagents::announcer::SubagentLiveAnnouncer,
    /// `data-surface-mode="tools-floating"`, with the panel covered (inert and hidden).
    floating: bool,
}

fn render_announcer(s: &AnnouncerCase, _cx: &mut Cx<AnnouncerCase>) -> El {
    let mut panel = col().key("tools-surface").w(320.0).h(200.0).child(rune::text("Subagents"));
    if s.floating {
        panel = panel.inert().a11y_hidden();
    }
    col().child(panel).child(aiden_feature_subagents::announcer::view(&s.announcer))
}

/// ts: mounted live announcer stays singular and active in floating and pinned surfaces
#[test]
fn mounted_live_announcer_stays_singular_and_active_in_floating_and_pinned_surfaces() {
    use aiden_feature_subagents::announcer::{SUBAGENT_LIVE_ANNOUNCER_KEY, SubagentLiveAnnouncer};
    use aiden_feature_subagents::panel_state::subagent_panel_owner_key;

    let terminal = v2_run(
        json!({ "runId": "done", "childId": "child-done", "state": "completed", "activity": "Review complete", "finishedAt": 3_000 }),
    );
    let snapshot: SubagentRunSnapshot = serde_json::from_value(terminal.clone()).expect("snapshot");
    let owner = subagent_panel_owner_key(Some("chat-1"), Some("workspace-1"));
    let mut saved = view(terminal);
    saved.reference_message_id = Some("message-done".to_owned());
    // A saved run whose detail is read on selection: nothing of it is loaded yet.
    saved.snapshot = None;
    let mut panel = panel_host(vec![saved], "done");

    let mut h = Harness::mount(
        AnnouncerCase { announcer: SubagentLiveAnnouncer::new(), floating: true },
        render_announcer,
        (400.0, 300.0),
        false,
    );
    let mut now = 0.0;
    // One frame of the composed app, then the debounce.
    let mut frame = |h: &mut Harness<AnnouncerCase>, floating: bool, detail: Option<(bool, Option<_>)>| {
        let runs = [snapshot.clone()];
        h.update(|s, _| {
            s.floating = floating;
            s.announcer.frame(now, &owner, &runs, detail);
            s.announcer.frame(now + 2_000.0, &owner, &runs, None);
        });
        now += 2_000.0;
        h.settle();
    };
    let regions = |h: &Harness<AnnouncerCase>| -> Vec<rune::runtime::ElementInfo> {
        h.elements()
            .into_iter()
            .filter(|e| {
                e.key.as_deref().is_some_and(|k| {
                    k == SUBAGENT_LIVE_ANNOUNCER_KEY || k.ends_with(&format!("/{SUBAGENT_LIVE_ANNOUNCER_KEY}"))
                })
            })
            .collect()
    };
    let spoken = |h: &Harness<AnnouncerCase>| -> Option<String> {
        all_nodes(h)
            .into_iter()
            .find(|n| n.get("key").and_then(Value::as_str).is_some_and(|k| k.ends_with(SUBAGENT_LIVE_ANNOUNCER_KEY)))
            .and_then(|n| n.get("name").and_then(Value::as_str).map(str::to_owned))
    };

    frame(&mut h, true, None);
    let first = regions(&h);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].role, "status");
    assert!(!first[0].inert, "the region is outside the covered panel");
    assert!(spoken(&h).is_some_and(|m| m.contains("0 active subagents; 1 done.")), "{:?}", spoken(&h));

    // The saved detail's lifecycle speaks through the same region while the panel is covered.
    panel.detail_loading = true;
    let loading = props_of(&panel).detail_announcement_state(&owner);
    frame(&mut h, true, Some((true, loading)));
    assert_eq!(spoken(&h).as_deref(), Some("Loading saved activity for Code scout."));

    panel.detail_loading = false;
    panel.selected_run_snapshot = Some(snapshot.clone());
    let loaded = props_of(&panel).detail_announcement_state(&owner);
    frame(&mut h, false, Some((true, loaded)));
    let after = regions(&h);
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].path, first[0].path, "panel changes preserve the live node");
    assert!(spoken(&h).is_some_and(|m| m.starts_with("Saved activity loaded for Code scout.")), "{:?}", spoken(&h));
}

/// ts: mounted owner replacement recovers focused detail without stealing outside focus
#[test]
fn mounted_owner_replacement_recovers_focused_detail_without_stealing_outside_focus() {
    let owner = |h: &mut Harness<Panel>, ids: &[&str], narrow: bool| {
        let runs = ab_runs(ids);
        let selected = ids.first().map(|id| (*id).to_owned());
        h.update(move |s, _| {
            s.runs = runs;
            s.selected = selected;
            s.narrow = narrow;
            s.compact = false;
        });
        h.settle();
    };
    let mut host = panel_host(ab_runs(&["wide-a"]), "wide-a");
    host.outside = true;
    let mut h = mount_panel(host);
    h.focus(SUBAGENT_DETAIL_HEADING_KEY);

    owner(&mut h, &[], false);
    assert!(focused_is(&h, SUBAGENT_EMPTY_HEADING_KEY), "an empty next owner receives focus: {:?}", h.focused());
    assert_eq!(text_of_key(&h, SUBAGENT_EMPTY_HEADING_KEY), "No subagents yet");

    owner(&mut h, &["wide-c"], false);
    assert!(
        focused_is(&h, SUBAGENT_DETAIL_HEADING_KEY),
        "wide replacement keeps the semantic detail destination: {:?}",
        h.focused()
    );

    h.focus(OUTSIDE_KEY);
    owner(&mut h, &[], false);
    assert!(focused_is(&h, OUTSIDE_KEY), "owner replacement must not steal focus that was outside Subagents");

    h.focus(SUBAGENT_EMPTY_HEADING_KEY);
    owner(&mut h, &["compact-e"], true);
    assert!(
        focused_is(&h, &roster_row_key("compact-e")),
        "compact replacement restores to the selected roster row: {:?}",
        h.focused()
    );
    // React's "fallback" owner mounts nothing focusable; this panel always repairs its selection
    // to a mounted row or heading, so that destination cannot arise.
}

fn text_of_key(h: &Harness<Panel>, key: &str) -> String {
    let all = h.elements();
    (0..all.len())
        .filter(|&i| inside_key(&all, i, key))
        .filter_map(|i| all[i].text.clone())
        .collect::<Vec<_>>()
        .join("")
}

struct ScrollCase {
    detail: DetailCase,
    scroll: SubagentDetailScroll,
}

impl CopyButtonHost for ScrollCase {
    fn copy_buttons(&self) -> &CopyButtons {
        &self.detail.copy
    }
    fn copy_buttons_mut(&mut self) -> &mut CopyButtons {
        &mut self.detail.copy
    }
    fn copy_now_ms(&self) -> i64 {
        self.detail.now_ms
    }
}

impl SubagentDetailHost for ScrollCase {
    fn subagent_detail_stop(&mut self, _run: SubagentRunSnapshot, _tx: &mut rune::Tx) {}
    fn subagent_detail_scroll(&self) -> Option<&SubagentDetailScroll> {
        Some(&self.scroll)
    }
    fn subagent_detail_scroll_mut(&mut self) -> Option<&mut SubagentDetailScroll> {
        Some(&mut self.scroll)
    }
}

fn render_scroll_case(s: &ScrollCase, _cx: &mut Cx<ScrollCase>) -> El {
    let (p, t) = (Pal::fallback(Scheme::Light), Type::at(14.0, 13.0));
    let theme = aiden_markdown::MarkdownTheme::fallback(Scheme::Light);
    let d = &s.detail;
    let props = SubagentDetailProps {
        run: &d.run,
        effect_activity: &d.effects,
        can_stop: false,
        stop_pending: false,
        stop_error: None,
        presentation: None,
        refreshing: false,
        refresh_error: None,
        refresh_error_kind: SubagentRefreshErrorKind::Detail,
        can_retry_refresh: false,
        now_ms: d.now_ms,
        context_usage: None,
        markdown: &theme,
    };
    col().w(480.0).h(320.0).child(subagent_detail::<ScrollCase>(s, &props, &p, &t))
}

/// ts: detail and panel preserve bounded rendering and navigation contracts
#[test]
fn detail_and_panel_preserve_bounded_rendering_and_navigation_contracts() {
    // The detail: a focusable heading, Copy result, and "Jump to latest" only after the reader
    // moves away from the latest activity.
    let long = (1..=60).map(|i| format!("Line {i} of the report.")).collect::<Vec<_>>().join("\n\n");
    let run = v2_run(
        json!({ "runId": "long", "childId": "child-long", "state": "completed", "finishedAt": 4_000, "terminalMarkdown": long }),
    );
    let mut h = Harness::mount(
        ScrollCase { detail: detail_case(run), scroll: SubagentDetailScroll::default() },
        render_scroll_case,
        (480.0, 320.0),
        false,
    );
    h.settle();
    let jump = subagent_detail_jump_latest_key("long");
    assert!(has_key(&h, SUBAGENT_DETAIL_HEADING_KEY));
    assert!(button_names(&h).iter().any(|b| b == "Copy result from Code scout"));
    assert!(h.by_key(&jump).is_none(), "a detail that just opened offers no jump");
    let region = "subagent-scroll-region-long";
    for _ in 0..40 {
        assert!(h.wheel(region, -400.0));
    }
    h.settle();
    assert!(h.by_key(&jump).is_none(), "at the latest activity there is nothing to jump to");
    assert!(h.wheel(region, 600.0));
    h.settle();
    assert!(h.by_key(&jump).is_some(), "scrolled up from the latest activity, Jump to latest shows");
    assert!(h.click(&jump));
    h.settle();
    assert!(h.by_key(&jump).is_none(), "jumping returns to the latest activity");

    // The panel: no live region of its own (the announcer owns speech), and the compact detail
    // leads back to the roster.
    let mut host = panel_host(ab_runs(&["A", "B"]), "A");
    host.narrow = true;
    host.compact = true;
    let mut panel = mount_panel(host);
    // (Each Copy button keeps its own polite confirmation, as React's CopyButton does.)
    let regions: Vec<String> = panel
        .elements()
        .into_iter()
        .filter(|e| e.role == "status" && !e.key.as_deref().is_some_and(|k| k.ends_with("-announcement")))
        .filter_map(|e| e.key)
        .collect();
    assert!(regions.is_empty(), "the panel holds no live region: {regions:?}");
    assert!(has_key(&panel, SUBAGENT_DETAIL_HEADING_KEY));
    assert!(panel.click("subagent-back-to-list"));
    panel.settle();
    assert!(!panel.state().compact);
    assert!(focused_is(&panel, &roster_row_key("A")), "{:?}", panel.focused());
}

/// ts: an inherited model names what it was inherited from: the main chat at the top, the starting helper below
#[test]
fn an_inherited_model_names_what_it_was_inherited_from_the_main_chat_at_the_top_the_starting_helper_below() {
    use aiden_transcript_core::subagent_view::subagent_model_display;
    let selection = |extra: Value| {
        let snapshot: SubagentRunSnapshot = serde_json::from_value(extra).expect("snapshot");
        subagent_model_display(&snapshot).selection
    };
    let inherited = json!({ "modelId": "m", "modelSelection": "inherited" });
    let mut depth1 = v2_run(inherited.clone());
    depth1["depth"] = json!(1);
    assert_eq!(selection(depth1), Some("Same as main chat"));
    // A run without a depth (version 1) sits at the top.
    let mut top = run("v1", inherited.clone());
    top["modelSelection"] = json!("inherited");
    assert_eq!(selection(top), Some("Same as main chat"));
    let mut nested = v2_run(inherited);
    nested["depth"] = json!(2);
    nested["parentRunId"] = json!("parent");
    let nested = selection(nested).expect("nested selection");
    assert_ne!(nested, "Same as main chat");
    assert!(!nested.contains("parent"));
    let requested = v2_run(json!({ "modelId": "m", "modelSelection": "requested" }));
    assert_eq!(selection(requested), Some("Chosen by the agent"));
}

/// A long task is cut before the status and the status before the row's edge; the status has its
/// state's colour, and a finished run says what it used (`RosterNode`, subagent-roster.tsx:145-216).
#[test]
fn a_long_task_ends_before_the_status_which_ends_in_the_row() {
    let long = "Review the renderer integration, then compare every caller with the new behaviour. ".repeat(3);
    let long = long[..240].trim_end();
    let usage = json!({ "inputTokens": 18_000, "outputTokens": 2_400, "cacheReadTokens": 42_000,
        "cacheWriteTokens": 0, "turns": 2 });
    let ended = |id: &str, state: &str| {
        view(v2_run(json!({
            "runId": id, "childId": format!("child-{id}"), "label": long[..60], "taskPreview": long,
            "state": state, "finishedAt": 2_000, "usage": usage,
        })))
    };
    let active = view(v2_run(json!({ "runId": "active", "childId": "child-active", "taskPreview": long })));
    let mut h = mount_panel(panel_host(vec![active, ended("failed", "failed"), ended("late", "timed_out")], "active"));
    h.settle();
    let span = |h: &Harness<Panel>, key: String| {
        let rect = h.by_key(&key).unwrap_or_else(|| panic!("{key}")).info.rect;
        (rect[0], rect[0] + rect[2])
    };
    for (id, words) in [("active", "Running"), ("failed", "Failed"), ("late", "Failed")] {
        let state = h.by_key(&format!("subagent-state-{id}")).expect("the status");
        assert_eq!(state.info.text.as_deref(), Some(words));
        let (task, state) = (span(&h, format!("subagent-task-{id}")), span(&h, format!("subagent-state-{id}")));
        let row = span(&h, roster_row_key(id));
        assert!(task.1 - task.0 > 100.0 && task.1 <= state.0, "{id}: {task:?} runs into {state:?}");
        assert!(state.1 <= row.1, "{id}: {state:?} leaves {row:?}");
    }
    // Words wider than their line are cut with "…"; the rows hold no line that runs on.
    for part in h.elements().iter().filter(|e| e.path.contains("subagent-roster-row-") && e.text.is_some()) {
        let fits = part.text_size.is_none_or(|[wide, _]| wide <= part.rect[2] + 0.5);
        assert!(part.truncate || fits, "{:?} {:?} of {:?}", part.path, part.text_size, part.rect);
    }
    let pal = Pal::fallback(Scheme::Light);
    for (id, ink) in [("active", pal.text3), ("failed", pal.support[0].fill), ("late", pal.support[2].fill)] {
        let state = h.by_key(&format!("subagent-state-{id}")).expect("the status");
        assert_eq!(state.info.text_color, Some(ink), "{id}");
    }
    let line = h.by_key("subagent-usage-failed").and_then(|node| node.info.text.clone());
    assert_eq!(line.as_deref(), Some("62k tokens · 70% cached"));
    assert!(h.by_key("subagent-usage-active").is_none(), "a run without numbers shows none");
}
