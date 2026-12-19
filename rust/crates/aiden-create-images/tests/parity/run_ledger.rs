//! port-of: main/services/create-images/run-ledger.test.ts

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::Clock;
use aiden_create_images::run_ledger::{
    AttemptFinish, CreateAttempt, CreateRunInput, ExportRecords as _, ImageRunLedger, ImageRunLedgerCode,
    ImageRunLedgerOptions, LiveNodeIds, RunHistory as _, RunRecord, RunRecords as _,
};
use aiden_create_images::run_types::{
    AttemptCostStatus, AttemptSnapshot, AttemptState, OutputRef, RunScope, RunState, RunSummary,
};
use aiden_create_images::scheduler_core::StepState;
use aiden_create_images::workflow_store::LiveNodes;
use aiden_testkit::TempRoot;
use pretty_assertions::assert_eq;
use rusqlite::Connection;

use crate::support::{TickingClock, file_names, out};

fn file(root: &TempRoot) -> PathBuf {
    root.path().join("runs-v1.sqlite")
}

fn options(root: &TempRoot) -> ImageRunLedgerOptions {
    ImageRunLedgerOptions { clock: TickingClock::starting_at(1_000), ..ImageRunLedgerOptions::new(root.path()) }
}

#[track_caller]
fn open_with(options: &ImageRunLedgerOptions) -> ImageRunLedger {
    let ledger = ImageRunLedger::open(options).unwrap();
    let raw = Connection::open(options.directory.join("runs-v1.sqlite")).unwrap();
    let auto_vacuum: i64 = raw.query_row("PRAGMA auto_vacuum", [], |row| row.get(0)).unwrap();
    assert_eq!(auto_vacuum, 2);
    ledger
}

fn open(root: &TempRoot) -> ImageRunLedger {
    open_with(&options(root))
}

fn local(node_id: &str) -> CreateAttempt {
    CreateAttempt { node_id: node_id.to_owned(), ..CreateAttempt::default() }
}

fn paid(node_id: &str) -> CreateAttempt {
    CreateAttempt {
        provider: Some("openrouter".to_owned()),
        model: Some("google/gemini-3.1-flash-image".to_owned()),
        ..local(node_id)
    }
}

fn run(run_id: &str) -> CreateRunInput {
    CreateRunInput {
        run_id: run_id.to_owned(),
        workflow_id: "wf".to_owned(),
        workflow_revision: 3,
        scope: RunScope::All,
        request_limit: 2,
        attempts: vec![local("p"), paid("g1"), paid("g2")],
    }
}

fn run_in(run_id: &str, workflow_id: &str) -> CreateRunInput {
    CreateRunInput { workflow_id: workflow_id.to_owned(), ..run(run_id) }
}

fn run_of(run_id: &str, attempts: Vec<CreateAttempt>) -> CreateRunInput {
    CreateRunInput { attempts, ..run(run_id) }
}

fn from_node(id: &str) -> RunScope {
    RunScope::FromNode { node_id: id.to_owned() }
}

fn node_only(id: &str) -> RunScope {
    RunScope::NodeOnly { node_id: id.to_owned() }
}

fn made(run_id: &str, node_id: &str, output: &[OutputRef]) -> AttemptFinish {
    AttemptFinish { output: output.to_vec(), ..AttemptFinish::new(run_id, node_id, 0, StepState::Succeeded) }
}

fn failed(run_id: &str, node_id: &str) -> AttemptFinish {
    AttemptFinish {
        error_code: Some("provider-error".to_owned()),
        error_message: Some("No".to_owned()),
        ..AttemptFinish::new(run_id, node_id, 0, StepState::Failed)
    }
}

/// A finished one-node run whose Generate node returned `seed`.
fn finished(ledger: &ImageRunLedger, run_id: &str, node_id: &str, seed: &str) {
    ledger.create_run(&run_of(run_id, vec![paid(node_id)])).unwrap();
    ledger.finish_attempts(&[made(run_id, node_id, &[out(seed)])]).unwrap();
    ledger.finish_run(run_id, RunState::Succeeded, None).unwrap();
}

fn snapshot(ledger: &ImageRunLedger, run_id: &str) -> RunRecord {
    ledger.snapshot(run_id).unwrap().unwrap()
}

fn attempt(ledger: &ImageRunLedger, run_id: &str, node_id: &str) -> AttemptSnapshot {
    snapshot(ledger, run_id).attempts.into_iter().find(|attempt| attempt.node_id == node_id).unwrap()
}

/// Each attempt's node, state and whether it may have been billed.
fn states(record: &RunRecord) -> Vec<(&str, AttemptState, bool)> {
    record.attempts.iter().map(|a| (a.node_id.as_str(), a.state, a.may_have_been_billed)).collect()
}

fn latest(ledger: &ImageRunLedger, workflow_id: &str) -> Vec<(String, Vec<OutputRef>)> {
    ledger.latest_outputs(workflow_id).unwrap().into_iter().collect()
}

/// ts: a run and its attempts round-trip into a snapshot
#[test]
fn a_run_and_its_attempts_round_trip_into_a_snapshot() {
    let root = TempRoot::new();
    let ledger = open(&root);
    ledger.create_run(&CreateRunInput { scope: from_node("g1"), ..run("run-1") }).unwrap();
    let record = snapshot(&ledger, "run-1");
    assert_eq!(
        record.run,
        RunSummary {
            run_id: "run-1".to_owned(),
            workflow_id: "wf".to_owned(),
            workflow_revision: 3,
            scope: from_node("g1"),
            state: RunState::Running,
            request_limit: 2,
            requests_sent: 0,
            created_at: 1_001,
            finished_at: None,
            end_reason: None,
        }
    );
    let queued = AttemptState::Queued;
    assert_eq!(states(&record), [("p", queued, false), ("g1", queued, false), ("g2", queued, false)]);
    assert_eq!(ledger.snapshot("missing").unwrap(), None);
}

/// ts: from-node and node-only scopes round-trip with their node, and a scope the table does not know is refused
#[test]
fn from_node_and_node_only_scopes_round_trip_with_their_node() {
    let root = TempRoot::new();
    let ledger = open(&root);
    ledger.create_run(&CreateRunInput { scope: from_node("g1"), ..run("r-here") }).unwrap();
    ledger.create_run(&CreateRunInput { scope: node_only("g2"), ..run("r-only") }).unwrap();
    assert_eq!(snapshot(&ledger, "r-here").run.scope, from_node("g1"));
    assert_eq!(snapshot(&ledger, "r-only").run.scope, node_only("g2"));
    assert_eq!(snapshot(&ledger, "r-here").attempts.len(), 3);
    // `RunScope` has no other value, so only the table itself can meet one. A node id is passed so
    // that the scope CHECK, not a missing value, is what refuses it.
    let raw = Connection::open(file(&root)).unwrap();
    let insert = "INSERT INTO runs (id, workflow_id, workflow_revision, scope, scope_node_id, state, request_limit, created_at) VALUES (?, 'wf', 1, ?, 'g1', 'running', 1, 1)";
    assert!(raw.execute(insert, ["r-bad", "everything"]).is_err());
    assert_eq!(ledger.snapshot("r-bad").unwrap(), None);
    assert_eq!(raw.execute(insert, ["r-good", "from-node"]), Ok(1), "the same row with a known scope is taken");
}

/// ts: a from-node or node-only scope without a node id is refused
#[test]
fn a_from_node_or_node_only_scope_without_a_node_id_is_refused() {
    let root = TempRoot::new();
    let ledger = open(&root);
    for (run_id, scope) in [("r-empty", from_node("")), ("r-null", node_only(""))] {
        assert!(ledger.create_run(&CreateRunInput { scope, ..run(run_id) }).is_err());
        assert_eq!(ledger.snapshot(run_id).unwrap(), None);
    }
}

/// ts: claims are bounded by the request limit and record submission first
#[test]
fn claims_are_bounded_by_the_request_limit_and_record_submission_first() {
    let root = TempRoot::new();
    let ledger = open(&root);
    ledger.create_run(&run("run-1")).unwrap();
    let claim = |node: &str| ledger.claim_provider_request("run-1", node, 0, None).unwrap();
    assert!(claim("g1"));
    // The limit (2) is not reached, so this claim passes the counter and fails on the attempt, which
    // is already running. The increment must roll back with it.
    assert!(!claim("g1"));
    assert_eq!(snapshot(&ledger, "run-1").run.requests_sent, 1);
    assert!(claim("g2"));
    // The limit is now reached: a third request is refused and its attempt stays queued.
    assert!(!claim("p"));
    assert_eq!(snapshot(&ledger, "run-1").run.requests_sent, 2);
    let seen = |node: &str| {
        let attempt = attempt(&ledger, "run-1", node);
        (attempt.state, attempt.submitted_at.is_some())
    };
    assert_eq!(seen("g1"), (AttemptState::Running, true));
    assert_eq!(seen("g2"), (AttemptState::Running, true));
    assert_eq!(seen("p"), (AttemptState::Queued, false));
}

/// ts: a claim after a cancel request is refused and does not count
#[test]
fn a_claim_after_a_cancel_request_is_refused_and_does_not_count() {
    let root = TempRoot::new();
    let ledger = open(&root);
    ledger.create_run(&run("run-1")).unwrap();
    ledger.request_cancel("run-1").unwrap();
    assert!(!ledger.claim_provider_request("run-1", "g1", 0, None).unwrap());
    assert_eq!(snapshot(&ledger, "run-1").run.requests_sent, 0);
    assert_eq!(attempt(&ledger, "run-1", "g1").state, AttemptState::Queued);
}

/// ts: terminal attempts are never overwritten and cancel requests mark live attempts only
#[test]
fn terminal_attempts_are_never_overwritten_and_cancel_requests_mark_live_attempts_only() {
    let root = TempRoot::new();
    let ledger = open(&root);
    ledger.create_run(&run("run-1")).unwrap();
    assert!(ledger.claim_provider_request("run-1", "g1", 0, None).unwrap());
    let success = AttemptFinish {
        cost_usd: Some(0.039),
        cost_status: Some(AttemptCostStatus::Reported),
        ..made("run-1", "g1", &[out("a")])
    };
    ledger.finish_attempts(&[success]).unwrap();
    ledger.finish_attempts(&[AttemptFinish::new("run-1", "g1", 0, StepState::Cancelled)]).unwrap();
    ledger.request_cancel("run-1").unwrap();
    let done = attempt(&ledger, "run-1", "g1");
    assert_eq!(done.state, AttemptState::Succeeded);
    assert_eq!(done.output, [out("a")]);
    assert_eq!((done.cost_usd, done.cost_status), (Some(0.039), Some(AttemptCostStatus::Reported)));
    assert!(!done.cancel_requested);
    assert!(attempt(&ledger, "run-1", "g2").cancel_requested);
}

/// ts: a restart marks queued and running work interrupted and never revives it
#[test]
fn a_restart_marks_queued_and_running_work_interrupted_and_never_revives_it() {
    let root = TempRoot::new();
    let before = open(&root);
    before.create_run(&run("run-1")).unwrap();
    assert!(before.claim_provider_request("run-1", "g1", 0, None).unwrap());
    before.close(); // the process dies with the request in flight
    assert!(before.snapshot("run-1").unwrap_err().is_closed());

    let after = open(&root);
    assert_eq!(after.interrupt_in_flight().unwrap(), ["run-1"]);
    let record = snapshot(&after, "run-1");
    assert_eq!(record.run.state, RunState::Interrupted);
    assert_eq!(record.run.end_reason.as_deref(), Some("app-restart"));
    let interrupted = AttemptState::Interrupted;
    assert_eq!(states(&record), [("p", interrupted, false), ("g1", interrupted, true), ("g2", interrupted, false)]);
    assert!(!after.claim_provider_request("run-1", "g2", 0, None).unwrap());
    assert_eq!(snapshot(&after, "run-1").run.requests_sent, 1);
    assert!(after.interrupt_in_flight().unwrap().is_empty());
}

/// ts: latest outputs come from each node's newest succeeded attempt across runs
#[test]
fn latest_outputs_come_from_each_node_s_newest_succeeded_attempt_across_runs() {
    let root = TempRoot::new();
    let ledger = open(&root);
    for (run_id, seed) in [("run-1", "a"), ("run-2", "b")] {
        ledger.create_run(&run(run_id)).unwrap();
        ledger.finish_attempts(&[made(run_id, "g1", &[out(seed)]), failed(run_id, "g2")]).unwrap();
        ledger.finish_run(run_id, RunState::Partial, None).unwrap();
    }
    assert_eq!(latest(&ledger, "wf"), [("g1".to_owned(), vec![out("b")])]);
    assert_eq!(latest(&ledger, "other"), []);
    assert_eq!(ledger.latest_run_id("wf").unwrap().as_deref(), Some("run-2"));
    let listed = ledger.list_runs("wf", 1).unwrap();
    assert_eq!(listed.iter().map(|run| run.run_id.as_str()).collect::<Vec<_>>(), ["run-2"]);
}

/// ts: a node named like an Object.prototype member still gets its own latest output and sequence
#[test]
fn a_node_named_like_an_object_prototype_member_still_gets_its_own_latest_output_and_sequence() {
    let root = TempRoot::new();
    let ledger = open(&root);
    let names = ["constructor", "toString", "valueOf", "hasOwnProperty"];
    ledger.create_run(&run_of("run-1", names.map(paid).into())).unwrap();
    let outputs: Vec<_> =
        names.iter().enumerate().map(|(index, name)| made("run-1", name, &[out(&index.to_string())])).collect();
    ledger.finish_attempts(&outputs).unwrap();
    ledger.finish_run("run-1", RunState::Succeeded, None).unwrap();
    let outputs = ledger.latest_outputs("wf").unwrap();
    let sequence = ledger.latest_output_sequence("wf").unwrap();
    assert_eq!((outputs.len(), sequence.len()), (4, 4));
    for (index, name) in names.iter().enumerate() {
        assert_eq!(outputs[*name], [out(&index.to_string())], "{name}");
        assert!(sequence.contains_key(*name), "{name}");
    }
}

/// ts: output sequence orders nodes by their newest output, and image counts de-duplicate shared images
#[test]
fn output_sequence_orders_nodes_by_their_newest_output_and_image_counts_de_duplicate_shared_images() {
    let root = TempRoot::new();
    let ledger = open(&root);
    ledger.create_run(&run("r1")).unwrap();
    ledger.finish_attempts(&[made("r1", "g1", &[out("a"), out("b")]), made("r1", "g2", &[out("a")])]).unwrap();
    ledger.finish_run("r1", RunState::Succeeded, None).unwrap();
    let first = ledger.latest_output_sequence("wf").unwrap();
    assert_eq!(first.keys().collect::<Vec<_>>(), ["g1", "g2"]);
    assert!(first["g2"] > first["g1"], "attempts are inserted in plan order, so a later node has the larger id");

    // A node-only run touches g1 alone: g1 becomes newer than g2, and g2 is untouched.
    ledger.create_run(&CreateRunInput { scope: node_only("g1"), ..run_of("r2", vec![paid("g1")]) }).unwrap();
    ledger.finish_attempts(&[made("r2", "g1", &[out("c")])]).unwrap();
    let second = ledger.latest_output_sequence("wf").unwrap();
    assert!(second["g1"] > second["g2"]);
    assert_eq!(second["g2"], first["g2"]);
    assert!(ledger.latest_output_sequence("other").unwrap().is_empty());

    // A local node's output (no provider) forwards an image some other holder keeps; deleting the
    // workflow's runs does not release it, so it is not counted.
    ledger.create_run(&run_of("r3", vec![local("o1")])).unwrap();
    ledger.finish_attempts(&[made("r3", "o1", &[out("d")])]).unwrap();
    ledger.finish_run("r3", RunState::Succeeded, None).unwrap();

    // Images a, b (shared with g2) and c: three distinct images, however many attempts hold them.
    let counted: Vec<_> = ledger.image_asset_ids().unwrap().into_iter().collect();
    assert_eq!(counted, [("wf".to_owned(), ["a", "b", "c"].map(|seed| seed.repeat(64)).to_vec())]);
    ledger.delete_workflow_runs("wf").unwrap();
    assert!(ledger.image_asset_ids().unwrap().is_empty());
}

/// ts: retention keeps the newest runs plus every run holding a node's latest output
#[test]
fn retention_keeps_the_newest_runs_plus_every_run_holding_a_node_s_latest_output() {
    let root = TempRoot::new();
    let ledger = open(&root);
    // The running run is the oldest, so only its state keeps it: it falls outside the newest two.
    ledger.create_run(&run_in("live", "wf-2")).unwrap();
    ledger.create_run(&run("r1")).unwrap();
    ledger.finish_attempts(&[made("r1", "g1", &[out("a")])]).unwrap();
    ledger.finish_run("r1", RunState::Partial, None).unwrap();
    for run_id in ["r2", "r3", "r4"] {
        ledger.create_run(&run(run_id)).unwrap();
        ledger.finish_attempts(&[failed(run_id, "g1")]).unwrap();
        ledger.finish_run(run_id, RunState::Failed, None).unwrap();
    }
    // Keep 2 newest (r3, r4); r1 holds g1's latest output; the older running run is never pruned.
    assert_eq!(ledger.prune_runs(2).unwrap(), ["r2"]);
    assert_eq!(ledger.snapshot("r2").unwrap(), None);
    for kept in ["r3", "r1", "live"] {
        assert!(ledger.snapshot(kept).unwrap().is_some(), "{kept}");
    }
    assert!(ledger.prune_runs(2).unwrap().is_empty());
}

/// ts: deleting a workflow's runs leaves other workflows untouched
#[test]
fn deleting_a_workflow_s_runs_leaves_other_workflows_untouched() {
    let root = TempRoot::new();
    let ledger = open(&root);
    ledger.create_run(&run_in("a1", "wf-a")).unwrap();
    ledger.create_run(&run_in("b1", "wf-b")).unwrap();
    assert_eq!(ledger.delete_workflow_runs("wf-a").unwrap(), ["a1"]);
    assert_eq!(ledger.snapshot("a1").unwrap(), None);
    assert_eq!(snapshot(&ledger, "b1").attempts.len(), 3);
}

#[track_caller]
fn refusal(options: &ImageRunLedgerOptions) -> Option<ImageRunLedgerCode> {
    match ImageRunLedger::open(options) {
        Err(error) => error.code(),
        Ok(_) => panic!("the ledger opened"),
    }
}

fn execute(file: &Path, sql: &str) {
    Connection::open(file).unwrap().execute_batch(sql).unwrap();
}

#[cfg(unix)]
fn symlinked() -> TempRoot {
    let root = TempRoot::new();
    let target = root.write("elsewhere.sqlite", "");
    std::os::unix::fs::symlink(target, file(&root)).unwrap();
    root
}

/// ts: the ledger refuses a symlinked file, an unversioned database and an unknown schema
#[cfg(unix)]
#[test]
fn the_ledger_refuses_a_symlinked_file_an_unversioned_database_and_an_unknown_schema() {
    assert_eq!(refusal(&options(&symlinked())), Some(ImageRunLedgerCode::Unsafe));

    let unversioned = TempRoot::new();
    execute(&file(&unversioned), "CREATE TABLE something (id INTEGER)");
    assert_eq!(refusal(&options(&unversioned)), Some(ImageRunLedgerCode::Corrupt));

    let future = TempRoot::new();
    open(&future).close();
    execute(&file(&future), "PRAGMA user_version=2");
    assert_eq!(refusal(&options(&future)), Some(ImageRunLedgerCode::Unsupported));
}

/// What `liveNodeIds` answers for `wf`; every other workflow has no nodes.
fn live_nodes(state: &Arc<Mutex<Option<LiveNodes>>>) -> LiveNodeIds {
    let state = Arc::clone(state);
    Arc::new(
        move |workflow| {
            if workflow == "wf" { state.lock().unwrap().clone() } else { Some(LiveNodes::Only(Arc::default())) }
        },
    )
}

fn only(ids: &[&str]) -> Option<LiveNodes> {
    Some(LiveNodes::Only(Arc::new(ids.iter().map(|id| (*id).to_owned()).collect())))
}

/// ts: retention stays bounded when every run uses fresh node ids, keeping latest outputs only for live nodes
#[test]
fn retention_stays_bounded_when_every_run_uses_fresh_node_ids() {
    let root = TempRoot::new();
    let live = Arc::new(Mutex::new(only(&[])));
    let ledger = open_with(&ImageRunLedgerOptions { live_node_ids: Some(live_nodes(&live)), ..options(&root) });
    for index in 0..300 {
        finished(&ledger, &format!("r{index}"), &format!("g-{index}"), &(index % 10).to_string());
    }
    // The document now holds one node from an old run: only that run is kept beyond the newest 100.
    *live.lock().unwrap() = only(&["g-5"]);
    assert_eq!(ledger.prune_runs(100).unwrap().len(), 199);
    assert!(ledger.snapshot("r5").unwrap().is_some(), "the run holding a live node's latest output is kept");
    assert!(ledger.snapshot("r299").unwrap().is_some());
    assert_eq!(ledger.snapshot("r6").unwrap(), None);
    assert_eq!(ledger.list_runs("wf", 500).unwrap().len(), 101);

    // Once the workflow's document is gone, nothing is exempt.
    *live.lock().unwrap() = None;
    assert_eq!(ledger.prune_runs(100).unwrap(), ["r5"]);
}

/// ts: retention keeps every latest output of a workflow whose file is unreadable but kept for repair
#[test]
fn retention_keeps_every_latest_output_of_a_workflow_whose_file_is_unreadable_but_kept_for_repair() {
    let root = TempRoot::new();
    let state = Arc::new(Mutex::new(Some(LiveNodes::All)));
    let ledger = open_with(&ImageRunLedgerOptions { live_node_ids: Some(live_nodes(&state)), ..options(&root) });
    finished(&ledger, "kept", "g1", "a");
    for index in 0..3 {
        let run_id = format!("other{index}");
        let attempts = vec![paid(&format!("n{index}"))];
        ledger.create_run(&CreateRunInput { attempts, ..run_in(&run_id, "other") }).unwrap();
        ledger.finish_run(&run_id, RunState::Succeeded, None).unwrap();
    }
    // The unreadable workflow's last output survives even outside the newest runs.
    assert!(!ledger.prune_runs(1).unwrap().contains(&"kept".to_owned()));
    assert!(ledger.snapshot("kept").unwrap().is_some());
    // Deleted for real, it is pruned like any other.
    *state.lock().unwrap() = None;
    assert_eq!(ledger.prune_runs(1).unwrap(), ["kept"]);
}

struct ScriptedClock {
    times: Vec<i64>,
    call: AtomicUsize,
}

impl Clock for ScriptedClock {
    fn now_ms(&self) -> i64 {
        let call = self.call.fetch_add(1, Ordering::SeqCst);
        self.times[call.min(self.times.len() - 1)]
    }

    fn monotonic(&self) -> Duration {
        Duration::ZERO
    }
}

/// ts: a node's latest output follows insertion order, not a wall clock that steps backwards
#[test]
fn a_node_s_latest_output_follows_insertion_order_not_a_wall_clock_that_steps_backwards() {
    let root = TempRoot::new();
    let clock = ScriptedClock { times: vec![5_000, 6_000, 7_000, 1_000, 1_100], call: AtomicUsize::new(0) };
    let ledger = open_with(&ImageRunLedgerOptions { clock: Arc::new(clock), ..options(&root) });
    finished(&ledger, "early", "g1", "a");
    // The clock jumps back before the second run finishes: it is still the newer output.
    finished(&ledger, "later", "g1", "b");
    assert_eq!(latest(&ledger, "wf"), [("g1".to_owned(), vec![out("b")])]);
    // Retention agrees with the display: the newest output's run is the one kept.
    let root = TempRoot::new();
    let live = Arc::new(Mutex::new(only(&["g1"])));
    let pruning = open_with(&ImageRunLedgerOptions { live_node_ids: Some(live_nodes(&live)), ..options(&root) });
    finished(&pruning, "x1", "g1", "c");
    finished(&pruning, "x2", "g1", "d");
    assert_eq!(pruning.prune_runs(0).unwrap(), ["x1"]);
    assert_eq!(latest(&pruning, "wf"), [("g1".to_owned(), vec![out("d")])]);
}

/// ts: runAssetIds lists every run with the generated assets its holder keeps
#[test]
fn run_asset_ids_lists_every_run_with_the_generated_assets_its_holder_keeps() {
    let root = TempRoot::new();
    let ledger = open(&root);
    ledger.create_run(&run("with-output")).unwrap();
    let outputs = [made("with-output", "g1", &[out("a"), out("b")]), made("with-output", "p", &[out("c")])];
    ledger.finish_attempts(&outputs).unwrap();
    ledger.create_run(&run("empty")).unwrap();
    let listed: Vec<_> = ledger.run_asset_ids().unwrap().into_iter().collect();
    let held = vec![out("a").asset_id, out("b").asset_id];
    assert_eq!(listed, [("empty".to_owned(), vec![]), ("with-output".to_owned(), held)]);
}

fn tables_in(file: &Path) -> Vec<String> {
    let raw = Connection::open(file).unwrap();
    let mut names = raw.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name").unwrap();
    names.query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
}

/// ts: a damaged ledger is moved aside and replaced by an empty one when quarantine is enabled
#[test]
fn a_damaged_ledger_is_moved_aside_and_replaced_by_an_empty_one_when_quarantine_is_enabled() {
    type Step = fn(&Path);
    let cases: [(&str, Step, Step); 3] = [
        (
            "not a database",
            |file| fs::write(file, "x".repeat(4096)).unwrap(),
            |moved| assert_eq!(fs::read_to_string(moved).unwrap(), "x".repeat(4096)),
        ),
        (
            "no schema version",
            |file| execute(file, "CREATE TABLE something (id INTEGER)"),
            |moved| assert_eq!(tables_in(moved), ["something"]),
        ),
        (
            "an unsupported schema",
            |file| execute(file, "CREATE TABLE runs (id TEXT); PRAGMA user_version=9"),
            |moved| assert_eq!(tables_in(moved), ["runs"]),
        ),
    ];
    for (label, damage, verify) in cases {
        let root = TempRoot::new();
        damage(&file(&root));
        let moved = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
        let told = Arc::clone(&moved);
        let ledger = open_with(&ImageRunLedgerOptions {
            quarantine_damaged: Some(Arc::new(move |target, _| told.lock().unwrap().push(target.to_owned()))),
            ..options(&root)
        });
        let moved = moved.lock().unwrap().clone();
        assert_eq!(moved.len(), 1, "{label}");
        let name = moved[0].file_name().unwrap().to_str().unwrap();
        let stamp = name.strip_prefix("runs-v1.sqlite.corrupt-").unwrap();
        assert!(!stamp.is_empty() && stamp.bytes().all(|byte| byte.is_ascii_digit()), "{label}: {name}");
        verify(&moved[0]);
        ledger.create_run(&run("run-1")).unwrap();
        assert_eq!(snapshot(&ledger, "run-1").attempts.len(), 3, "{label}: the fresh ledger works");
        // Without quarantine the same damage is refused, as before.
        let strict = TempRoot::new();
        damage(&file(&strict));
        assert!(ImageRunLedger::open(&options(&strict)).is_err(), "{label}");
    }
}

/// ts: a file-safety refusal is never quarantined
#[cfg(unix)]
#[test]
fn a_file_safety_refusal_is_never_quarantined() {
    let root = symlinked();
    let moved = Arc::new(AtomicUsize::new(0));
    let told = Arc::clone(&moved);
    let quarantining = ImageRunLedgerOptions {
        quarantine_damaged: Some(Arc::new(move |_, _| {
            told.fetch_add(1, Ordering::SeqCst);
        })),
        ..options(&root)
    };
    assert_eq!(refusal(&quarantining), Some(ImageRunLedgerCode::Unsafe));
    assert_eq!(moved.load(Ordering::SeqCst), 0);
    assert!(fs::symlink_metadata(file(&root)).unwrap().is_symlink());
    assert_eq!(file_names(root.path()), ["elsewhere.sqlite", "runs-v1.sqlite"]);
}

/// ts: the prompt a claimed request sends is kept with its attempt and goes away with the run
#[test]
fn the_prompt_a_claimed_request_sends_is_kept_with_its_attempt_and_goes_away_with_the_run() {
    let root = TempRoot::new();
    let ledger = open(&root);
    ledger.create_run(&run("r1")).unwrap();
    assert!(ledger.claim_provider_request("r1", "g1", 0, Some("A red bicycle at dusk")).unwrap());
    ledger.finish_attempts(&[made("r1", "g1", &[out("a")])]).unwrap();
    ledger.finish_run("r1", RunState::Partial, None).unwrap();
    // Only the request that was sent has a prompt; the unsent Generate and the local Prompt node have none.
    let record = snapshot(&ledger, "r1");
    let prompts: Vec<_> = record.attempts.iter().map(|a| (a.node_id.as_str(), a.prompt.as_deref())).collect();
    assert_eq!(prompts, [("p", None), ("g1", Some("A red bicycle at dusk")), ("g2", None)]);
    let generated = ledger.generated_attempts(Some("wf"), 10).unwrap();
    assert_eq!(generated[0].prompt.as_deref(), Some("A red bicycle at dusk"));

    // A newer run replaces g1's latest output, so pruning may drop r1 and its prompt with it.
    ledger.create_run(&run("r2")).unwrap();
    assert!(ledger.claim_provider_request("r2", "g1", 0, Some("A blue bicycle")).unwrap());
    ledger.finish_attempts(&[made("r2", "g1", &[out("b")])]).unwrap();
    ledger.finish_run("r2", RunState::Partial, None).unwrap();
    assert_eq!(ledger.prune_runs(1).unwrap(), ["r1"]);
    let raw = Connection::open(file(&root)).unwrap();
    let mut stored = raw.prepare("SELECT prompt FROM attempts WHERE prompt IS NOT NULL").unwrap();
    let stored: Vec<String> = stored.query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect();
    assert_eq!(stored, ["A blue bicycle"]);
}

/// ts: a ledger written before prompts and exports existed gains both on open and keeps its history
#[test]
fn a_ledger_written_before_prompts_and_exports_existed_gains_both_on_open_and_keeps_its_history() {
    let root = TempRoot::new();
    let first = open(&root);
    first.create_run(&run("old")).unwrap();
    first.finish_attempts(&[made("old", "g1", &[out("a")])]).unwrap();
    first.close();
    // Reproduce the file an earlier build left: no prompt column and no exports table, still user_version 1.
    execute(&file(&root), "ALTER TABLE attempts DROP COLUMN prompt; DROP TABLE exports;");

    let ledger = open(&root);
    assert_eq!(latest(&ledger, "wf"), [("g1".to_owned(), vec![out("a")])]);
    ledger.create_run(&run("new")).unwrap();
    assert!(ledger.claim_provider_request("new", "g1", 0, Some("Fresh prompt")).unwrap());
    assert_eq!(attempt(&ledger, "new", "g1").prompt.as_deref(), Some("Fresh prompt"));
    ledger.record_export(&out("a").asset_id, "/pictures/a.png").unwrap();
    assert_eq!(ledger.export_path(&out("a").asset_id).unwrap().as_deref(), Some("/pictures/a.png"));
    let check = Connection::open(file(&root)).unwrap();
    assert_eq!(check.query_row("PRAGMA user_version", [], |row| row.get(0)), Ok(1_i64));
}

/// ts: generated attempts list Generate outputs newest first, per workflow or across all of them
#[test]
fn generated_attempts_list_generate_outputs_newest_first_per_workflow_or_across_all_of_them() {
    let root = TempRoot::new();
    let ledger = open(&root);
    ledger.create_run(&run_in("a1", "wf-a")).unwrap();
    ledger.create_run(&run_in("b1", "wf-b")).unwrap();
    // b1 finishes first even though a1 started first; the Prompt node's forwarded image never counts.
    ledger.finish_attempts(&[made("b1", "g1", &[out("b")])]).unwrap();
    ledger
        .finish_attempts(&[made("a1", "g1", &[out("a"), out("c")]), failed("a1", "g2"), made("a1", "p", &[out("d")])])
        .unwrap();
    let all = ledger.generated_attempts(None, 10).unwrap();
    let listed: Vec<_> = all.iter().map(|a| (a.run_id.as_str(), a.node_id.as_str(), a.output.len())).collect();
    assert_eq!(listed, [("a1", "g1", 2), ("b1", "g1", 1)]);
    assert!(all[0].finished_at > all[1].finished_at);
    assert_eq!(all[0].provider, "openrouter");
    let runs = |workflow: Option<&str>, limit| {
        ledger.generated_attempts(workflow, limit).unwrap().into_iter().map(|a| a.run_id).collect::<Vec<_>>()
    };
    assert_eq!(runs(Some("wf-b"), 10), ["b1"]);
    assert_eq!(runs(None, 1), ["a1"]);
    let c = out("c").asset_id;
    let found = ledger.generated_asset(&c).unwrap().unwrap();
    assert_eq!((found.attempt.run_id.as_str(), &found.image.asset_id), ("a1", &c));
    // Forwarded by a local node only: not something the ledger generated.
    assert_eq!(ledger.generated_asset(&out("d").asset_id).unwrap(), None);
    // Only a whole asset id matches, never a fragment of one.
    assert_eq!(ledger.generated_asset(&c[..8]).unwrap(), None);
    assert_eq!(ledger.generated_asset("").unwrap(), None);

    // Generated again by a later run: the newest attempt answers, one at a time or in a batch.
    ledger.create_run(&run_in("a2", "wf-a")).unwrap();
    ledger.finish_attempts(&[made("a2", "g1", &[out("c")])]).unwrap();
    assert_eq!(ledger.generated_asset(&c).unwrap().unwrap().attempt.run_id, "a2");
    let b = out("b").asset_id;
    let batch = ledger.generated_assets(&[c.clone(), b.clone(), out("d").asset_id, "f".repeat(64)]).unwrap();
    assert!(batch.iter().all(|(id, found)| *id == found.image.asset_id));
    let runs: HashMap<&str, &str> =
        batch.iter().map(|(id, found)| (id.as_str(), found.attempt.run_id.as_str())).collect();
    assert_eq!(runs, HashMap::from([(b.as_str(), "b1"), (c.as_str(), "a2")]));
    assert!(ledger.generated_assets(&[]).unwrap().is_empty());
}

/// ts: export records round-trip and are forgotten once no remaining run names their image
#[test]
fn export_records_round_trip_and_are_forgotten_once_no_remaining_run_names_their_image() {
    let root = TempRoot::new();
    let ledger = open(&root);
    for (run_id, workflow, seed) in [("r1", "wf-a", "a"), ("r2", "wf-b", "b")] {
        ledger.create_run(&run_in(run_id, workflow)).unwrap();
        ledger.finish_attempts(&[made(run_id, "g1", &[out(seed)])]).unwrap();
        ledger.finish_run(run_id, RunState::Partial, None).unwrap();
    }
    for (seed, path) in [("a", "/p/a.png"), ("b", "/p/b.png"), ("b", "/p/b (1).png")] {
        ledger.record_export(&out(seed).asset_id, path).unwrap();
    }
    let paths: HashSet<_> = ledger.export_paths().unwrap().into_iter().collect();
    let expected = [("a", "/p/a.png"), ("b", "/p/b (1).png")];
    assert_eq!(paths, expected.map(|(seed, path)| (out(seed).asset_id, path.to_owned())).into());
    let recorded = |seed: &str| ledger.export_path(&out(seed).asset_id).unwrap();
    assert_eq!(recorded("c"), None);

    ledger.delete_workflow_runs("wf-a").unwrap();
    assert_eq!(recorded("a"), None);
    assert_eq!(recorded("b").as_deref(), Some("/p/b (1).png"));
}
