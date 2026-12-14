//! port-of: renderer/components/subagent-status-groups.test.tsx

use std::collections::{BTreeMap, BTreeSet};

use aiden_feature_transcript::subagent_status_groups::{
    STATUS_GROUPS_DONE_TOGGLE_KEY, SubagentStatusGroupsHost, SubagentStatusGroupsProps, status_group_run_key,
    status_group_stop_key, view as groups_view,
};
use aiden_markdown::MarkdownTheme;
use aiden_rune_test::Harness;
use aiden_subagents::wire::SubagentRunSnapshot;
use aiden_theme::Scheme;
use aiden_transcript_core::subagent_view::{
    SubagentRunView, SubagentViewState, group_subagent_runs_by_status, snapshot_fields,
};
use rune::{Cx, El, Tx, col};
use serde_json::{Value, json};

fn state_name(state: SubagentViewState) -> &'static str {
    match state {
        SubagentViewState::Queued => "queued",
        SubagentViewState::Starting => "starting",
        SubagentViewState::Running => "running",
        SubagentViewState::NeedsAttention => "needs_attention",
        SubagentViewState::Completed => "completed",
        SubagentViewState::Failed => "failed",
        SubagentViewState::TimedOut => "timed_out",
        SubagentViewState::Interrupted => "interrupted",
        SubagentViewState::Stopped => "stopped",
        SubagentViewState::Unknown | SubagentViewState::Finished => "unknown",
    }
}

fn run_view(run_id: &str, state: SubagentViewState, extra: Value) -> SubagentRunView {
    let terminal = !state.is_active();
    let mut obj = json!({
        "version": 2, "runId": run_id, "groupId": "group-1", "generationId": "generation-1",
        "childId": format!("child-{run_id}"), "chatId": "chat-1", "workspaceId": "workspace-1", "revision": 1,
        "role": "scout", "label": format!("Run {run_id}"), "taskPreview": "Look around", "state": state_name(state),
        "startedAt": 1_000, "updatedAt": 2_000, "modelId": "test-model", "turns": 1, "tools": 1, "tokens": 12_000,
        "warnings": [], "depth": 1, "execution": "foreground", "context": "fresh", "authorityRevision": 1,
    });
    if terminal {
        obj["finishedAt"] = json!(61_000);
    }
    for (k, v) in extra.as_object().unwrap() {
        obj[k] = v.clone();
    }
    let snapshot: SubagentRunSnapshot = serde_json::from_value(obj).expect("snapshot");
    SubagentRunView {
        run_id: run_id.into(),
        generation_id: "generation-1".into(),
        label: snapshot_fields(&snapshot).label.to_owned(),
        role: Some(snapshot_fields(&snapshot).role),
        state,
        terminal,
        sort_key: run_id.into(),
        reference_message_id: None,
        snapshot: Some(snapshot),
    }
}

struct GroupsHost {
    runs: Vec<SubagentRunView>,
    stop_pending: BTreeSet<String>,
    stop_errors: BTreeMap<String, String>,
    now: f64,
    completed_open: bool,
    opened: Vec<String>,
    stopped: Vec<String>,
}

impl SubagentStatusGroupsHost for GroupsHost {
    fn status_groups_completed_open(&self) -> bool {
        self.completed_open
    }
    fn set_status_groups_completed_open(&mut self, open: bool) {
        self.completed_open = open;
    }
    fn status_groups_open(&mut self, run_id: &str, _trigger_key: &str, _tx: &mut Tx) {
        self.opened.push(run_id.to_owned());
    }
    fn status_groups_stop(&mut self, run: SubagentRunSnapshot, _tx: &mut Tx) {
        self.stopped.push(snapshot_fields(&run).run_id.to_owned());
    }
}

fn view(s: &GroupsHost, _cx: &mut Cx<GroupsHost>) -> El {
    let theme = MarkdownTheme::fallback(Scheme::Light);
    let props = SubagentStatusGroupsProps {
        runs: &s.runs,
        stop_pending_run_ids: &s.stop_pending,
        stop_errors: &s.stop_errors,
        now_ms: s.now,
        completed_open: s.status_groups_completed_open(),
    };
    col().w(420.0).child(groups_view::<GroupsHost>(&props, &theme))
}

fn mount(runs: Vec<SubagentRunView>, pending: &[&str], errors: &[(&str, &str)]) -> Harness<GroupsHost> {
    let host = GroupsHost {
        runs,
        stop_pending: pending.iter().map(|s| (*s).to_owned()).collect(),
        stop_errors: errors.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(),
        now: 11_000.0,
        completed_open: false,
        opened: vec![],
        stopped: vec![],
    };
    let mut h = Harness::mount(host, view, (480.0, 900.0), false);
    h.settle();
    h
}

fn index_of(h: &Harness<GroupsHost>, key: &str) -> Option<usize> {
    h.elements().iter().position(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
}

/// Every text drawn inside the element keyed `key` (its `textContent`).
fn text_within(h: &Harness<GroupsHost>, key: &str) -> String {
    let elements = h.elements();
    let Some(root) = index_of(h, key) else { return String::new() };
    let within = |mut i: usize| loop {
        if i == root {
            return true;
        }
        match elements[i].parent {
            Some(p) => i = p,
            None => return false,
        }
    };
    elements
        .iter()
        .enumerate()
        .filter(|(i, e)| e.text.is_some() && within(*i))
        .map(|(_, e)| e.text.clone().unwrap())
        .collect::<Vec<_>>()
        .join(" ")
}

fn a11y_states(h: &Harness<GroupsHost>, key: &str) -> Vec<String> {
    fn walk(v: &Value, key: &str) -> Option<Value> {
        if v.get("key").and_then(Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))) {
            return Some(v.clone());
        }
        v.get("children").and_then(Value::as_array)?.iter().find_map(|c| walk(c, key))
    }
    walk(&h.a11y(), key)
        .and_then(|n| n.get("states").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

fn buttons_named(h: &Harness<GroupsHost>, prefix: &str) -> Vec<String> {
    h.all_by_role("button")
        .into_iter()
        .filter_map(|n| n.name().map(str::to_owned))
        .filter(|n| n.starts_with(prefix))
        .collect()
}

/// ts: groupSubagentRunsByStatus places every state in its group, in display order, omitting empty groups
#[test]
fn group_subagent_runs_by_status_places_every_state_in_its_group_in_display_order_omitting_empty_groups() {
    use SubagentViewState::*;
    let states =
        [Completed, Unknown, Interrupted, NeedsAttention, TimedOut, Running, Stopped, Failed, Starting, Queued];
    let runs: Vec<SubagentRunView> = states.iter().map(|s| run_view(state_name(*s), *s, json!({}))).collect();
    let groups: Vec<(&str, Vec<String>)> = group_subagent_runs_by_status(&runs)
        .into_iter()
        .map(|g| (g.title, g.runs.into_iter().map(|r| r.run_id).collect()))
        .collect();
    let expect = |t: &'static str, ids: &[&str]| (t, ids.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
    assert_eq!(
        groups,
        vec![
            expect("Running", &["running", "starting", "queued"]),
            expect("Waiting on you", &["needs_attention"]),
            expect("Failed", &["timed_out", "failed"]),
            expect("Stopped", &["unknown", "interrupted", "stopped"]),
            expect("Done", &["completed"]),
        ]
    );
    let two = [run_view("a", Failed, json!({})), run_view("b", Completed, json!({}))];
    assert_eq!(group_subagent_runs_by_status(&two).iter().map(|g| g.title).collect::<Vec<_>>(), vec!["Failed", "Done"]);
    assert!(group_subagent_runs_by_status(&[]).is_empty());
}

/// ts: Done starts folded and opens to show its runs
#[test]
fn done_starts_folded_and_opens_to_show_its_runs() {
    use SubagentViewState::*;
    let mut h = mount(
        vec![
            run_view("live", Running, json!({})),
            run_view("c1", Completed, json!({})),
            run_view("c2", Completed, json!({})),
            run_view("c3", Completed, json!({})),
        ],
        &[],
        &[],
    );
    let fold = h.by_key(STATUS_GROUPS_DONE_TOGGLE_KEY).expect("Done disclosure");
    assert!(fold.name().unwrap().starts_with("Done"));
    assert!(!a11y_states(&h, STATUS_GROUPS_DONE_TOGGLE_KEY).contains(&"expanded".to_owned()));
    assert!(text_within(&h, STATUS_GROUPS_DONE_TOGGLE_KEY).contains('3'));
    assert!(h.by_role("group", "Done, 3").is_some());
    assert!(buttons_named(&h, "Run c1").is_empty());

    h.click(STATUS_GROUPS_DONE_TOGGLE_KEY);
    h.settle();

    assert!(a11y_states(&h, STATUS_GROUPS_DONE_TOGGLE_KEY).contains(&"expanded".to_owned()));
    for id in ["c1", "c2", "c3"] {
        assert_eq!(buttons_named(&h, &format!("Run {id}")).len(), 1, "{id}");
    }
}

/// ts: Stop appears only on active runs and stops that run
#[test]
fn stop_appears_only_on_active_runs_and_stops_that_run() {
    use SubagentViewState::*;
    let mut h = mount(
        vec![
            run_view("live", Running, json!({ "activity": "Reading files" })),
            run_view("waiting", NeedsAttention, json!({ "activity": "Waiting for approval" })),
            run_view("broken", Failed, json!({ "error": "Provider returned 429" })),
            run_view("halted", Stopped, json!({})),
        ],
        &[],
        &[],
    );
    assert_eq!(buttons_named(&h, "Stop "), vec!["Stop Run live", "Stop Run waiting"]);
    assert!(h.elements().iter().any(|e| e.text.as_deref() == Some("Provider returned 429")));

    h.click(&status_group_stop_key("live"));
    assert_eq!(h.state().stopped, vec!["live"]);
}

/// ts: a run that is already stopping shows a disabled Stopping… control
#[test]
fn a_run_that_is_already_stopping_shows_a_disabled_stopping_control() {
    let mut h = mount(vec![run_view("live", SubagentViewState::Running, json!({}))], &["live"], &[]);
    let pending = h.by_role("button", "Stopping Run live").expect("Stopping button");
    assert!(a11y_states(&h, &status_group_stop_key("live")).contains(&"disabled".to_owned()));
    assert!(text_within(&h, pending.key()).contains("Stopping…"));
    h.click(&status_group_stop_key("live"));
    assert!(h.state().stopped.is_empty());
}

/// ts: a failed Stop is reported under that run until the next attempt
#[test]
fn a_failed_stop_is_reported_under_that_run_until_the_next_attempt() {
    use SubagentViewState::*;
    let h = mount(
        vec![run_view("live", Running, json!({})), run_view("other", Running, json!({}))],
        &[],
        &[("live", "Couldn't stop this run.")],
    );
    let alerts = h.all_by_role("alert");
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].name(), Some("Couldn't stop this run."));
    // The message sits with the run it belongs to, not the other one.
    let elements = h.elements();
    let alert_index = elements.iter().position(|e| e.role == "alert").unwrap();
    let row_index = index_of(&h, &status_group_run_key("live")).unwrap();
    let row_parent = elements[row_index].parent.and_then(|p| elements[p].parent);
    assert_eq!(elements[alert_index].parent, row_parent, "the alert shares the live run's row wrapper");

    // While a retry is in flight the old failure is no longer shown.
    let h = mount(vec![run_view("live", Running, json!({}))], &["live"], &[("live", "Couldn't stop this run.")]);
    assert!(h.all_by_role("alert").is_empty());
}

/// ts: clicking a row opens that run
#[test]
fn clicking_a_row_opens_that_run() {
    use SubagentViewState::*;
    let mut h = mount(vec![run_view("live", Running, json!({})), run_view("broken", Failed, json!({}))], &[], &[]);
    h.click(&status_group_run_key("broken"));
    assert_eq!(h.state().opened, vec!["broken"]);
}

/// ts: finished runs show their duration
#[test]
fn finished_runs_show_their_duration() {
    let h = mount(vec![run_view("broken", SubagentViewState::Failed, json!({}))], &[], &[]);
    assert!(text_within(&h, &status_group_run_key("broken")).contains("1m 0s"));
}

/// ts: active runs show live elapsed time that ticks each second
#[test]
fn active_runs_show_live_elapsed_time_that_ticks_each_second() {
    let mut h = mount(vec![run_view("live", SubagentViewState::Running, json!({}))], &[], &[]);
    let key = status_group_run_key("live");
    assert!(text_within(&h, &key).contains("10s"));
    h.update(|s, _| s.now += 1_000.0);
    h.settle();
    assert!(text_within(&h, &key).contains("11s"));
}
