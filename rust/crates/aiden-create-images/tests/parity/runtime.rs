//! port-of: main/services/create-images/runtime.test.ts

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_create_images::image_port::create_image_generation_port;
use aiden_create_images::ipc_types::{GetRunRequest, PrepareRunRequest, PrepareRunResponse, StartRunError};
use aiden_create_images::run_ledger::{
    AttemptFinish, CreateAttempt, CreateRunInput, ExportRecords as _, ImageRunLedger, ImageRunLedgerOptions,
    RunHistory as _, RunRecords as _,
};
use aiden_create_images::run_types::{AttemptState, ImageMediaType, OutputRef, RunScope, RunState};
use aiden_create_images::runtime::{
    CreateImagesRuntime, CreateImagesRuntimeOptions, CreateImagesServices, OnOpenError,
};
use aiden_create_images::scheduler_core::StepState;
use aiden_create_images::schema::WorkflowDocV1;
use aiden_studio::{StudioAssetHolder, StudioAssetHolderKind, StudioAssetRecord};
use aiden_testkit::TempRoot;
use pretty_assertions::assert_eq;
use tokio_util::sync::CancellationToken;

use crate::support::{
    Assets, FakeImageModels, FakeImageReply, Gate, HookedAssets, HookedFs, OpenRouterHost, TickingClock, Write,
    fake_image_models, fake_replies, file_names, files_under, generate_chains, image_input, run_holder, save_workflow,
    until, workflow_holder,
};

const OWNER: &str = "1:document-a";

/// One userData folder with a real asset store; each session is a runtime over it.
struct Env {
    fake: Arc<FakeImageModels>,
    assets: Assets,
    sessions: Mutex<Vec<CreateImagesRuntime>>,
    root: TempRoot,
}

impl Env {
    fn new(fake: Arc<FakeImageModels>) -> Self {
        let root = TempRoot::new();
        Self { fake, assets: Assets::open(&root.path().join("assets")), sessions: Mutex::default(), root }
    }

    fn folder(&self) -> PathBuf {
        self.root.path().join("create-images")
    }

    fn options(&self) -> CreateImagesRuntimeOptions {
        let (folder, fake) = (self.folder(), Arc::clone(&self.fake));
        CreateImagesRuntimeOptions::new(
            move || folder.clone(),
            Arc::clone(&self.assets.0) as _,
            move || create_image_generation_port(Arc::clone(&fake) as _, Arc::new(OpenRouterHost)),
        )
    }

    fn session_with(&self, options: CreateImagesRuntimeOptions) -> CreateImagesRuntime {
        let runtime = CreateImagesRuntime::new(options);
        self.sessions.lock().unwrap().push(runtime.clone());
        runtime
    }

    async fn open_with(&self, options: CreateImagesRuntimeOptions) -> CreateImagesRuntime {
        let runtime = self.session_with(options);
        assert!(runtime.initialize(true, fail_on_error()).await);
        runtime
    }

    async fn open(&self) -> CreateImagesRuntime {
        self.open_with(self.options()).await
    }

    fn ledger(&self) -> ImageRunLedger {
        ImageRunLedger::open(&ImageRunLedgerOptions::new(self.folder())).unwrap()
    }

    /// Ends every session, as the app's quit does.
    async fn end(self) {
        self.fake.release();
        let sessions = std::mem::take(&mut *self.sessions.lock().unwrap());
        for session in sessions {
            session.shutdown("test-end").await;
        }
    }
}

fn fail_on_error() -> OnOpenError {
    Arc::new(|error| panic!("{error}: {:?}", error.cause))
}

fn ignore_error() -> OnOpenError {
    Arc::new(|_| {})
}

fn services(runtime: &CreateImagesRuntime) -> Arc<CreateImagesServices> {
    runtime.services().unwrap()
}

/// Saves a one-Generate workflow.
fn one_chain(runtime: &CreateImagesRuntime) -> WorkflowDocV1 {
    save_workflow(&services(runtime).workflows, generate_chains(1))
}

async fn consent(runtime: &CreateImagesRuntime, doc: &WorkflowDocV1) -> String {
    let request = PrepareRunRequest { workflow_id: doc.id.clone(), revision: doc.revision, scope: RunScope::All };
    match services(runtime).coordinator.prepare(OWNER, &request).await.unwrap() {
        PrepareRunResponse::Plan(plan) => plan.consent_id,
        PrepareRunResponse::Issues(issues) => panic!("{issues:?}"),
    }
}

async fn start(runtime: &CreateImagesRuntime, doc: &WorkflowDocV1) -> String {
    let consent = consent(runtime, doc).await;
    services(runtime).coordinator.start(OWNER, &consent).await.unwrap().unwrap()
}

fn run_state(runtime: &CreateImagesRuntime, run_id: &str) -> Option<RunState> {
    let query = GetRunRequest::Run { run_id: run_id.to_owned() };
    services(runtime).coordinator.get_run(&query).unwrap().map(|snapshot| snapshot.run.state)
}

/// A finished one-node run that made `image`.
fn record_run(ledger: &ImageRunLedger, run_id: &str, workflow_id: &str, node_id: &str, image: &StudioAssetRecord) {
    let attempt = CreateAttempt {
        node_id: node_id.to_owned(),
        variant: 0,
        provider: Some("openrouter".to_owned()),
        model: Some("m".to_owned()),
    };
    ledger
        .create_run(&CreateRunInput {
            run_id: run_id.to_owned(),
            workflow_id: workflow_id.to_owned(),
            workflow_revision: 1,
            scope: RunScope::All,
            request_limit: 1,
            attempts: vec![attempt],
        })
        .unwrap();
    let output = OutputRef { asset_id: image.asset_id.clone(), width: 8, height: 8, media_type: ImageMediaType::Png };
    let finish = AttemptFinish::new(run_id, node_id, 0, StepState::Succeeded);
    ledger.finish_attempts(&[AttemptFinish { output: vec![output], ..finish }]).unwrap();
    ledger.finish_run(run_id, RunState::Succeeded, None).unwrap();
}

/// ts: a disabled runtime creates no files and exposes no services
#[tokio::test]
async fn a_disabled_runtime_creates_no_files() {
    let env = Env::new(fake_image_models());
    let runtime = env.session_with(env.options());
    assert!(!runtime.initialize(false, fail_on_error()).await);
    assert!(!env.folder().exists());
    assert!(runtime.services().err().unwrap().to_string().contains("Create Images storage is unavailable"));
    assert_eq!(runtime.in_flight_requests(), 0);
    env.end().await;
}

/// ts: a crash mid-request leaves the attempt interrupted and may-be-billed, and nothing is resubmitted
#[tokio::test]
async fn a_crash_mid_request_leaves_the_attempt_interrupted_and_resubmits_nothing() {
    let env =
        Env::new(fake_replies(|_, index| if index == 0 { FakeImageReply::hold() } else { FakeImageReply::images(1) }));
    // Session A starts a paid request, then the process "dies": it is not shut down.
    let session_a = env.open().await;
    let doc = one_chain(&session_a);
    let used = consent(&session_a, &doc).await;
    let run_id = services(&session_a).coordinator.start(OWNER, &used).await.unwrap().unwrap();
    until("the first request", || env.fake.count() == 1).await;

    // Session B opens the same userData, which is the restart boundary.
    let session_b = env.open().await;
    let coordinator = services(&session_b).coordinator.clone();
    let query = GetRunRequest::Workflow { workflow_id: doc.id.clone() };
    let interrupted = coordinator.get_run(&query).unwrap().unwrap();
    assert_eq!(interrupted.run.state, RunState::Interrupted);
    let attempt = interrupted.attempts.iter().find(|attempt| attempt.node_id == "g1").unwrap();
    assert_eq!((attempt.state, attempt.may_have_been_billed), (AttemptState::Interrupted, true));

    // A late result from the dead session cannot revive the run, and nothing is resent.
    env.fake.release();
    services(&session_a).coordinator.when_idle().await;
    assert_eq!(run_state(&session_b, &run_id), Some(RunState::Interrupted));
    assert_eq!(env.fake.count(), 1);
    assert_eq!(coordinator.start(OWNER, &used).await.unwrap(), Err(StartRunError::Expired));

    // Only a fresh consent sends exactly one more request.
    start(&session_b, &doc).await;
    coordinator.when_idle().await;
    assert_eq!(env.fake.count(), 2);
    env.end().await;
}

/// ts: shutdown aborts in-flight requests and records app-quit
#[tokio::test]
async fn shutdown_aborts_in_flight_requests_and_records_app_quit() {
    let env = Env::new(fake_replies(|_, _| FakeImageReply::hold()));
    let runtime = env.open().await;
    let run_id = start(&runtime, &one_chain(&runtime)).await;
    until("the request to be in flight", || runtime.in_flight_requests() == 1).await;
    runtime.shutdown("app-quit").await;
    assert!(runtime.services().is_err());

    let ledger = env.ledger();
    let record = ledger.snapshot(&run_id).unwrap().unwrap();
    assert_eq!((record.run.state, record.run.end_reason.as_deref()), (RunState::Cancelled, Some("app-quit")));
    let attempt = record.attempts.iter().find(|attempt| attempt.node_id == "g1").unwrap();
    assert_eq!((attempt.state, attempt.may_have_been_billed), (AttemptState::Cancelled, true));
    ledger.close();
    env.end().await;
}

/// ts: quit waits for an auto-save still writing, so the file is complete and recorded before storage closes
#[tokio::test]
async fn quit_waits_for_an_auto_save_still_writing() {
    let env = Env::new(fake_image_models());
    // The auto-save's write is held until quit has begun.
    let (gate, ended) = (Gate::default(), CancellationToken::new());
    let held = gate.clone();
    let save_root = env.root.path().join("Pictures");
    let (folder, told) = (save_root.clone(), ended.clone());
    let runtime = env
        .open_with(CreateImagesRuntimeOptions {
            save_root: Some(Arc::new(move || folder.clone())),
            export_fs: Arc::new(HookedFs {
                write: Some(Box::new(move |_| Write::Held(0, held.clone()))),
                ..HookedFs::default()
            }),
            notify: Arc::new(move |snapshot| {
                if snapshot.run.state == RunState::Succeeded {
                    told.cancel();
                }
            }),
            ..env.options()
        })
        .await;
    start(&runtime, &one_chain(&runtime)).await;
    // The image's auto-save starts as soon as it is stored; the run ends while the write is held.
    gate.reached().await;
    ended.cancelled().await;

    let quitting = tokio::spawn(async move { runtime.shutdown("app-quit").await });
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!quitting.is_finished());
    gate.open();
    quitting.await.unwrap();

    let ledger = env.ledger();
    let recorded: Vec<_> = ledger.export_paths().unwrap().into_iter().collect();
    let [(asset_id, file)] = recorded.as_slice() else { panic!("recorded before the ledger closed: {recorded:?}") };
    assert_eq!(fs::read(file).unwrap(), env.assets.0.read(asset_id).unwrap().bytes);
    // Only the finished image is in the folder.
    assert_eq!(files_under(&save_root), [PathBuf::from(file)]);
    ledger.close();
    env.end().await;
}

/// ts: startup prunes runs beyond retention and releases their asset holds
#[tokio::test]
async fn startup_prunes_runs_beyond_retention() {
    let env = Env::new(fake_image_models());
    let (older, newer) = (env.assets.put_png(8, 1), env.assets.put_png(8, 2));
    // Distinct timestamps make r2 unambiguously the newest output for node g.
    let clock = TickingClock::starting_at(1_000);
    let ledger =
        ImageRunLedger::open(&ImageRunLedgerOptions { clock, ..ImageRunLedgerOptions::new(env.folder()) }).unwrap();
    for (run_id, image) in [("r1", &older), ("r2", &newer)] {
        record_run(&ledger, run_id, "wf", "g", image);
        env.assets.0.retain(&run_holder(run_id), std::slice::from_ref(&image.asset_id)).unwrap();
    }
    ledger.close();

    let runtime = env.open_with(CreateImagesRuntimeOptions { retain_runs: 1, ..env.options() }).await;
    assert_eq!(run_state(&runtime, "r1"), None);
    assert_eq!(env.assets.0.holders(&older.asset_id).unwrap(), []);
    assert_eq!(env.assets.0.holders(&newer.asset_id).unwrap(), [run_holder("r2")]);
    env.end().await;
}

/// ts: opening twice sweeps once: work started after the first open is never marked interrupted
#[tokio::test]
async fn opening_twice_sweeps_once() {
    let env = Env::new(fake_replies(|_, _| FakeImageReply::hold()));
    let runtime = env.session_with(env.options());
    let both = tokio::join!(runtime.initialize(true, fail_on_error()), runtime.initialize(true, fail_on_error()));
    assert_eq!(both, (true, true));
    let opened = services(&runtime);
    let run_id = start(&runtime, &one_chain(&runtime)).await;
    until("the request to be sent", || env.fake.count() == 1).await;
    assert!(runtime.initialize(true, fail_on_error()).await);
    assert_eq!(run_state(&runtime, &run_id), Some(RunState::Running));
    assert!(Arc::ptr_eq(&services(&runtime), &opened));
    env.end().await;
}

/// ts: a failed open reports the error and leaves no services
#[tokio::test]
async fn a_failed_open_reports_the_error() {
    let env = Env::new(fake_image_models());
    env.assets.0.close();
    let runtime = env.session_with(env.options());
    let errors = Arc::new(Mutex::new(0));
    let seen = Arc::clone(&errors);
    assert!(!runtime.initialize(true, Arc::new(move |_| *seen.lock().unwrap() += 1)).await);
    assert_eq!(*errors.lock().unwrap(), 1);
    let message = runtime.services().err().unwrap().to_string();
    assert!(
        message.contains("Create Images storage is unavailable") && !message.contains("Restart Aiden"),
        "{message}"
    );
    env.end().await;
}

/// ts: a failed open is retried by a later call once the cause is gone
#[tokio::test]
async fn a_failed_open_is_retried_once_the_cause_is_gone() {
    let env = Env::new(fake_image_models());
    let cooling = |cooldown| CreateImagesRuntimeOptions { retry_cooldown: cooldown, ..env.options() };
    env.assets.0.close();
    let runtime = env.session_with(cooling(Duration::from_secs(60)));
    let errors = Arc::new(Mutex::new(0));
    let seen = Arc::clone(&errors);
    assert!(!runtime.initialize(true, Arc::new(move |_| *seen.lock().unwrap() += 1)).await);
    env.assets.0.initialize().unwrap();
    // Within the cooldown the last failure is repeated without another attempt.
    assert!(runtime.ready().await.err().unwrap().to_string().contains("studio image store isn't open"));
    assert_eq!(*errors.lock().unwrap(), 1);

    let retrying = env.session_with(cooling(Duration::ZERO));
    env.assets.0.close();
    assert!(!retrying.initialize(true, ignore_error()).await);
    env.assets.0.initialize().unwrap();
    let opened = retrying.ready().await.unwrap();
    assert_eq!(opened.workflows.list(), []);
    assert!(Arc::ptr_eq(&services(&retrying), &opened));
    env.end().await;
}

/// ts: a ledger that fails the file-safety checks is refused with an accurate message and never moved
#[cfg(unix)]
#[tokio::test]
async fn an_unsafe_ledger_is_refused_and_never_moved() {
    let env = Env::new(fake_image_models());
    fs::create_dir_all(env.folder()).unwrap();
    let elsewhere = env.root.path().join("elsewhere.sqlite");
    fs::write(&elsewhere, "").unwrap();
    std::os::unix::fs::symlink(&elsewhere, env.folder().join("runs-v1.sqlite")).unwrap();
    let runtime = env.session_with(env.options());
    assert!(!runtime.initialize(true, ignore_error()).await);
    let message = runtime.services().err().unwrap().to_string();
    let expected =
        "run history file (create-images/runs-v1.sqlite) is a link, has extra hard links, or belongs to another user";
    assert!(message.contains(expected), "{message}");
    assert!(!file_names(&env.folder()).iter().any(|name| name.contains("corrupt")));
    env.end().await;
}

/// ts: a corrupt run ledger is quarantined and the workflows still list and open
#[tokio::test]
async fn a_corrupt_ledger_is_quarantined_and_the_workflows_still_open() {
    let env = Env::new(fake_image_models());
    let first = env.open().await;
    let doc = one_chain(&first);
    first.shutdown("test").await;

    let file = env.folder().join("runs-v1.sqlite");
    for suffix in ["-wal", "-shm"] {
        let sidecar = env.folder().join(format!("runs-v1.sqlite{suffix}"));
        if sidecar.exists() {
            fs::remove_file(sidecar).unwrap();
        }
    }
    fs::write(&file, "not a database ".repeat(400)).unwrap();
    let issues = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&issues);
    let report_issue = Arc::new(move |message: &str, _: &str| seen.lock().unwrap().push(message.to_owned()));
    let second = env.open_with(CreateImagesRuntimeOptions { report_issue, ..env.options() }).await;
    let opened = services(&second);
    assert_eq!(opened.workflows.list().iter().map(|entry| &entry.id).collect::<Vec<_>>(), [&doc.id]);
    assert_eq!(opened.workflows.get(&doc.id).unwrap().unwrap().id, doc.id);
    assert_eq!(opened.coordinator.list_runs(&doc.id, 10).unwrap(), []);
    let quarantined: Vec<String> =
        file_names(&env.folder()).into_iter().filter(|name| name.starts_with("runs-v1.sqlite.corrupt-")).collect();
    let [name] = quarantined.as_slice() else { panic!("{quarantined:?}") };
    let stamp = name.strip_prefix("runs-v1.sqlite.corrupt-").unwrap();
    assert!(!stamp.is_empty() && stamp.bytes().all(|byte| byte.is_ascii_digit()), "{name}");
    let moved = env.folder().join(name).display().to_string();
    let told = issues.lock().unwrap().iter().filter(|message| message.contains(&moved)).cloned().collect::<Vec<_>>();
    assert!(matches!(told.as_slice(), [one] if one.contains("run history could not be read and was moved to")));
    env.end().await;
}

/// ts: reopening reconciles image holds with the ledger and the documents, leaving Design holds alone
#[tokio::test]
async fn reopening_reconciles_image_holds_and_leaves_design_holds_alone() {
    let env = Env::new(fake_image_models());
    let [output, input, stray_run, stray_workflow] = [21, 22, 23, 24].map(|seed| env.assets.put_png(8, seed).asset_id);
    let first = env.open().await;
    let doc = save_workflow(&services(&first).workflows, |draft| {
        draft.nodes = vec![image_input("in", &input)];
        draft.edges = Vec::new();
    });
    first.shutdown("test").await;

    let ledger = env.ledger();
    let made = env.assets.0.get(&output).unwrap().unwrap();
    record_run(&ledger, "kept", &doc.id, "g", &made);
    ledger.close();
    // A crash lost the run's hold and the workflow's hold (or the asset index was rebuilt), and left
    // holders for a pruned run and a deleted workflow behind.
    let store = &env.assets.0;
    let design = StudioAssetHolder::new(StudioAssetHolderKind::Design, "project-1");
    store.release_all_for_holder(&workflow_holder(&doc.id)).unwrap();
    store.retain(&run_holder("pruned-run"), std::slice::from_ref(&stray_run)).unwrap();
    store.retain(&workflow_holder("deleted-workflow"), std::slice::from_ref(&stray_workflow)).unwrap();
    store.retain(&design, std::slice::from_ref(&stray_run)).unwrap();

    env.open().await;
    assert_eq!(store.holders(&output).unwrap(), [run_holder("kept")]);
    assert_eq!(store.holders(&input).unwrap(), [workflow_holder(&doc.id)]);
    assert_eq!(store.holders(&stray_run).unwrap(), [design]);
    assert_eq!(store.holders(&stray_workflow).unwrap(), []);
    env.end().await;
}

/// ts: without a holder listing, stray image holders on assets still in use are released
#[tokio::test]
async fn without_a_holder_listing_stray_holders_on_used_assets_are_released() {
    let env = Env::new(fake_image_models());
    let shared = env.assets.put_png(8, 31);
    fs::create_dir_all(env.folder()).unwrap();
    let ledger = env.ledger();
    record_run(&ledger, "kept", "wf", "g", &shared);
    ledger.close();
    env.assets.0.retain(&run_holder("pruned-run"), std::slice::from_ref(&shared.asset_id)).unwrap();

    let assets = HookedAssets { lists_holders: false, ..HookedAssets::new(&env.assets) };
    env.open_with(CreateImagesRuntimeOptions { assets: Arc::new(assets), ..env.options() }).await;
    assert_eq!(env.assets.0.holders(&shared.asset_id).unwrap(), [run_holder("kept")]);
    env.end().await;
}

/// ts: startup retention keeps latest outputs only for nodes the document still has
#[tokio::test]
async fn startup_retention_keeps_latest_outputs_only_for_live_nodes() {
    let env = Env::new(fake_image_models());
    let first = env.open().await;
    let doc = one_chain(&first);
    first.shutdown("test").await;
    let image = env.assets.put_png(8, 41);
    let ledger = env.ledger();
    for (run_id, node_id) in [("live-node", "g1"), ("deleted-node", "g-removed"), ("newest", "g-other")] {
        record_run(&ledger, run_id, &doc.id, node_id, &image);
    }
    ledger.close();

    let runtime = env.open_with(CreateImagesRuntimeOptions { retain_runs: 1, ..env.options() }).await;
    let runs = services(&runtime).coordinator.list_runs(&doc.id, 10).unwrap();
    let mut remaining: Vec<&str> = runs.iter().map(|run| run.run_id.as_str()).collect();
    remaining.sort_unstable();
    assert_eq!(remaining, ["live-node", "newest"]);
    env.end().await;
}

/// ts: workflow store problems reach the issue reporter instead of vanishing
#[tokio::test]
async fn workflow_store_problems_reach_the_issue_reporter() {
    let env = Env::new(fake_image_models());
    // A directory where the index cache belongs: the cache write fails, which is non-fatal.
    fs::create_dir_all(env.folder().join("index.json")).unwrap();
    let issues = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&issues);
    let report_issue = Arc::new(move |message: &str, _: &str| seen.lock().unwrap().push(message.to_owned()));
    env.open_with(CreateImagesRuntimeOptions { report_issue, ..env.options() }).await;
    assert_eq!(*issues.lock().unwrap(), ["Could not write the image workflow index."]);
    env.end().await;
}
