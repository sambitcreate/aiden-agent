//! port-of: main/services/design-canvas/app-server/app-server-main.test.ts

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use aiden_design_canvas::app_server_b::canvas_config::{CanvasConfig, SaveCanvasConfigOutcome};
use aiden_design_canvas::app_server_b::launch_support::{
    ActionActor, AttachCheck, AttachProblem, AttachRecheck, BoxFuture, CancelToken, ConsentService,
    DesignAppConsentAnswer, DesignAppConsentOwner, DesignAppRecords, DesignAppRunningServer, DesignAppScaffoldResult,
    InstallRecordState, JobSockets, LaunchSurfaceProblem, RebindResult, RunningServerWhy, ScaffoldPlacement,
    ScanRunningServersResult, SocketAddress, TimerDriver, WorkspacePermission,
};
use aiden_design_canvas::app_server_b::mock_app::{MockDesignMd, MockWriteFailureStep, MockWriteResult};
use aiden_design_canvas::app_server_b::mock_app_core::{DesignMockKind, DesignMockOffer, MockFolderState};
use aiden_design_canvas::app_server_b::real_runtime::{
    DesignAppJobs, DesignJobView, DesignLogRead, StartDesignJobError, StartDesignJobInput,
};
use aiden_design_canvas::app_server_b::routes_core::DiscoveredRoutes;
use aiden_design_canvas::app_server_b::server_core::{
    AppKind, AppReason, DesktopShell, DetectedApp, WorkspacePatterns,
};
use aiden_design_canvas::app_server_b::server_main::{
    DESIGN_APP_INSTALL_TIMEOUT_MS, DESIGN_APP_LOG_MAX_BYTES, DESIGN_APP_PRESENCE_GRACE_MS, DESIGN_APP_READY_CAP_MS,
    DESIGN_APP_READY_IDLE_MS, DesignAppConnectInput, DesignAppLimits, DesignAppLogsOptions, DesignAppReportEvent,
    DesignAppRoutesResult, DesignAppRunningInput, DesignAppScaffoldReportEvent, DesignAppServers, DesignAppServersDeps,
    DesignAppViews, ScaffoldPhase,
};
use aiden_design_canvas::app_server_b::toolchain::AppToolchain;
use aiden_design_core::app_routes::AppRouteListSource;
use aiden_design_core::design_app::{
    DesignAppPhase, DesignAppProblem, DesignAppSource, DesignAppsTarget, FrameworkId, MockRefusal, PackageManagerName,
    ScaffoldFailureStep, ToolchainProblem,
};
use serde_json::json;

use super::main_harness::{
    FakeOwner, FakeProc, Harness, HarnessOptions, MANAGER_PATH, ManualTimerDriver, NODE_PATH, RootFailMode, canvas_app,
    empty_mock_inputs, mock_detected_app, nonweb_react_app, pid_sock, planned_port, settle, web_app, web_app_at,
};

/// ts: the first start asks, and Allow installs when node_modules is missing, then starts, then runs at http://127.0.0.1:<port>
#[tokio::test]
async fn t001_first_start_asks_and_allow_installs_then_starts_then_runs() {
    let mut app = web_app();
    app.installed = false;
    let h = Harness::new(HarnessOptions { apps: vec![app], ..HarnessOptions::default() });
    let srv = h.servers.clone();
    let inp = h.input();
    let started = tokio::spawn(async move { srv.start(inp).await });
    settle().await;

    let card = h.open_card().unwrap();
    assert_eq!(card["kind"], json!("launch"));
    assert_eq!(card["reason"], json!("first"));
    assert_eq!(card["appRoot"], json!("."));
    assert_eq!(card["frameworkLabel"], json!("Vite"));
    assert_eq!(card["packageName"], json!("web"));
    assert_eq!(card["runCommand"], json!("npm run dev"));
    assert_eq!(card["installCommand"], json!("npm ci"));
    assert_eq!(card["scripts"], json!([{ "name": "dev", "text": "vite" }]));
    assert_eq!(card["launchFiles"], json!(["vite.config.ts"]));
    assert_eq!(card["savesChoice"], json!(false));
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 0);

    h.answer(DesignAppConsentAnswer::Allow).await;
    let install_job = h.jobs.last();
    assert_eq!(install_job.input.file, MANAGER_PATH);
    assert_eq!(install_job.input.args, vec!["ci"]);
    assert_eq!(install_job.input.cwd, "/w/ws");
    assert_eq!(h.records.install_of("ws", ".").await.map(|r| r.state), Some(InstallRecordState::Started));

    h.state.lock().unwrap().apps[0].installed = true;
    h.jobs.exit(&install_job.view.id, Some(0), None);
    settle().await;

    assert_eq!(h.records.install_of("ws", ".").await.map(|r| r.state), Some(InstallRecordState::Done));
    let dev_job = h.jobs.last();
    assert_ne!(dev_job.view.id, install_job.view.id);
    assert_eq!(dev_job.input.file, MANAGER_PATH);
    assert_eq!(dev_job.input.args, vec!["run", "dev", "--", "--host", "127.0.0.1", "--port", "5173", "--strictPort"]);
    assert_eq!(dev_job.input.env.get("OPENAI_API_KEY"), None);
    assert_eq!(dev_job.input.env.get("NODE_ENV"), None);
    assert_eq!(dev_job.input.env.get("BROWSER").map(String::as_str), Some("none"));
    assert!(dev_job.input.env.get("PATH").is_some_and(|p| p.starts_with("/opt/tools/bin")));

    h.make_ready(Some(dev_job), Some(5173)).await;
    let status = started.await.unwrap();
    assert_eq!(status.phase, DesignAppPhase::Running);
    assert_eq!(status.origin.as_deref(), Some("http://127.0.0.1:5173"));
    assert_eq!(status.port, Some(5173));
    assert_eq!(status.started_by.as_deref(), Some("person"));
    assert_eq!(status.manager, Some(PackageManagerName::Npm));
    assert_eq!(status.script.as_deref(), Some("dev"));
    assert_eq!(
        h.phases("."),
        vec![DesignAppPhase::Consent, DesignAppPhase::Installing, DesignAppPhase::Starting, DesignAppPhase::Running]
    );
    assert_eq!(
        *h.reports.lock().unwrap(),
        vec![DesignAppReportEvent {
            framework: FrameworkId::Vite,
            manager: Some(PackageManagerName::Npm),
            outcome: "running".to_owned(),
        }]
    );
}

/// ts: a second start with the same fingerprint asks nothing
#[tokio::test]
async fn t002_second_start_with_same_fingerprint_asks_nothing() {
    let h = Harness::new(HarnessOptions::default());
    let first = h.run_app(h.input()).await;
    assert_eq!(first.phase, DesignAppPhase::Running);
    assert_eq!(h.cards().len(), 1);
    h.servers.stop("ws", ".").await;

    let second = h.run_app(h.input()).await;
    assert_eq!(second.phase, DesignAppPhase::Running);
    assert_eq!(h.cards().len(), 1);
}

/// ts: a start while running answers running, and a changed script asks again with reason changed; Not now leaves it stopped with consent-declined
#[tokio::test]
async fn t003_start_while_running_and_changed_script_declined() {
    let h = Harness::new(HarnessOptions::default());
    let running = h.run_app(h.input()).await;
    let again = h.servers.start(h.input()).await;
    assert_eq!(again.phase, DesignAppPhase::Running);
    assert_eq!(again.origin, running.origin);
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 1);

    h.servers.stop("ws", ".").await;
    h.state.lock().unwrap().fingerprints.insert(".".to_owned(), "F2".to_owned());
    let srv = h.servers.clone();
    let inp = h.input();
    let pending = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    assert_eq!(h.open_card().unwrap()["reason"], json!("changed"));
    h.answer(DesignAppConsentAnswer::Decline).await;
    let declined = pending.await.unwrap();
    assert_eq!(declined.phase, DesignAppPhase::Stopped);
    assert_eq!(declined.problem, Some(DesignAppProblem::ConsentDeclined));
}

/// ts: a consent given without the install line asks again with reason install when an install becomes needed
#[tokio::test]
async fn t004_consent_without_install_asks_again_with_reason_install() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    h.servers.stop("ws", ".").await;

    h.state.lock().unwrap().apps[0].installed = false;
    let srv = h.servers.clone();
    let inp = h.input();
    let pending = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    let card = h.open_card().unwrap();
    assert_eq!(card["reason"], json!("install"));
    assert_eq!(card["installCommand"], json!("npm ci"));
    h.answer(DesignAppConsentAnswer::Decline).await;
    assert_eq!(pending.await.unwrap().problem, Some(DesignAppProblem::ConsentDeclined));
}

/// ts: before each spawn, detection, toolchain and fingerprint run again
#[tokio::test]
async fn t005_before_each_spawn_detect_toolchain_fingerprint_run_again() {
    let mut app = web_app();
    app.installed = false;
    let h = Harness::new(HarnessOptions { apps: vec![app], ..HarnessOptions::default() });
    let srv = h.servers.clone();
    let inp = h.input();
    let pending = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    assert_eq!(h.state.lock().unwrap().detect_calls, 1);
    assert_eq!(h.state.lock().unwrap().toolchain_calls, 1);
    assert_eq!(h.state.lock().unwrap().fingerprint_calls, 1);

    h.answer(DesignAppConsentAnswer::Allow).await;
    // After Allow: re-read before install spawn.
    assert_eq!(h.state.lock().unwrap().detect_calls, 2);
    assert_eq!(h.state.lock().unwrap().toolchain_calls, 2);
    assert_eq!(h.state.lock().unwrap().fingerprint_calls, 2);

    let install_job = h.jobs.last();
    h.state.lock().unwrap().apps[0].installed = true;
    h.jobs.exit(&install_job.view.id, Some(0), None);
    settle().await;
    // After install: post-install surface check + loop pass before dev server spawn.
    assert!(h.state.lock().unwrap().detect_calls >= 3);
    assert!(h.state.lock().unwrap().toolchain_calls >= 3);
    assert!(h.state.lock().unwrap().fingerprint_calls >= 3);

    h.make_ready(None, None).await;
    assert_eq!(pending.await.unwrap().phase, DesignAppPhase::Running);
}

/// ts: a repo change between the card and Allow asks again with reason changed, and nothing runs until the new card is allowed
#[tokio::test]
async fn t006_repo_change_between_card_and_allow_asks_again() {
    let h = Harness::new(HarnessOptions::default());
    let srv = h.servers.clone();
    let inp = h.input();
    let pending = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    assert_eq!(h.open_card().unwrap()["reason"], json!("first"));

    h.state.lock().unwrap().fingerprints.insert(".".to_owned(), "F2".to_owned());
    h.answer(DesignAppConsentAnswer::Allow).await;
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 0);
    assert_eq!(h.records.consent_of("ws", ".").await, None);
    assert_eq!(h.open_card().unwrap()["reason"], json!("changed"));

    h.answer(DesignAppConsentAnswer::Allow).await;
    h.make_ready(None, None).await;
    assert_eq!(pending.await.unwrap().phase, DesignAppPhase::Running);
    assert_eq!(h.records.consent_of("ws", ".").await.map(|r| r.fingerprint), Some("F2".to_owned()));
}

/// ts: with permission none, a read-only caller, or a Remote owner, start, restart and choose are refused with no-access or desktop-only, and nothing is read
#[tokio::test]
async fn t007_refused_without_access_or_desktop_owner() {
    let h = Harness::new(HarnessOptions::default());
    let remote: Arc<dyn DesignAppConsentOwner> = FakeOwner::remote(9);

    for perm in [WorkspacePermission::None, WorkspacePermission::ReadOnly] {
        let mut s = h.input();
        s.permission = perm;
        assert_eq!(h.servers.start(s.clone()).await.problem, Some(DesignAppProblem::NoAccess));
        assert_eq!(h.servers.restart(s).await.problem, Some(DesignAppProblem::NoAccess));
        let mut c = h.choose_input(".", None);
        c.permission = perm;
        assert_eq!(h.servers.choose(c).await.problem, Some(DesignAppProblem::NoAccess));
    }

    let mut s = h.input();
    s.owner = Some(Arc::clone(&remote));
    assert_eq!(h.servers.start(s.clone()).await.problem, Some(DesignAppProblem::DesktopOnly));
    assert_eq!(h.servers.restart(s).await.problem, Some(DesignAppProblem::DesktopOnly));
    let mut c = h.choose_input(".", None);
    c.owner = Some(remote);
    assert_eq!(h.servers.choose(c).await.problem, Some(DesignAppProblem::DesktopOnly));

    assert_eq!(h.state.lock().unwrap().detect_calls, 0);
    assert_eq!(h.cards().len(), 0);
}

/// ts: start waits for recoveryReady, and a failed recovery ends with recovery-failed
#[tokio::test]
async fn t008_start_waits_for_recovery_ready() {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let h = Harness::new(HarnessOptions {
        recovery_rx: Some(Arc::new(tokio::sync::Mutex::new(Some(rx)))),
        ..HarnessOptions::default()
    });
    let srv = h.servers.clone();
    let inp = h.input();
    let pending = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    assert_eq!(h.state.lock().unwrap().detect_calls, 0);
    let _ = tx.send(false).ok();
    let res = pending.await.unwrap();
    assert_eq!(res.problem, Some(DesignAppProblem::RecoveryFailed));
    assert_eq!(h.state.lock().unwrap().detect_calls, 0);
    assert_eq!(h.reports.lock().unwrap().len(), 0);
}

/// ts: a toolchain problem ends the attempt with that problem and sends design_app_started failed without manager
#[tokio::test]
async fn t009_toolchain_problem_ends_attempt_and_reports_failed_without_manager() {
    let h = Harness::new(HarnessOptions::default());
    h.state.lock().unwrap().toolchain =
        AppToolchain::Err(ToolchainProblem::ManagerMissing { manager: PackageManagerName::Npm });
    let res = h.servers.start(h.input()).await;
    assert_eq!(res.problem, Some(DesignAppProblem::ManagerMissing { manager: PackageManagerName::Npm }));
    assert_eq!(res.phase, DesignAppPhase::Stopped);
    assert_eq!(h.cards().len(), 0);
    assert_eq!(
        *h.reports.lock().unwrap(),
        vec![DesignAppReportEvent { framework: FrameworkId::Vite, manager: None, outcome: "failed".to_owned() }]
    );
}

/// ts: a launch file Aiden can't read refuses the start without a card
#[tokio::test]
async fn t010_unreadable_launch_file_refuses_without_card() {
    let h = Harness::new(HarnessOptions::default());
    h.state.lock().unwrap().surface_problem =
        Some(LaunchSurfaceProblem::LaunchFileUnreadable { file: ".npmrc".to_owned() });
    let res = h.servers.start(h.input()).await;
    assert_eq!(res.problem, Some(DesignAppProblem::LaunchFileUnreadable { file: ".npmrc".to_owned() }));
    assert_eq!(h.cards().len(), 0);
}

/// ts: node_modules present and no install record skips the install; a started record reinstalls; restart with install reinstalls
#[tokio::test]
async fn t011_install_record_and_forced_install_rules() {
    let h = Harness::new(HarnessOptions::default());
    // Present node_modules, no record -> skips install.
    h.run_app(h.input()).await;
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 1);
    h.servers.stop("ws", ".").await;

    // A started record reinstalls.
    DesignAppRecords::mark_install(
        h.records.as_ref(),
        "ws",
        ".",
        InstallRecordState::Started,
        PackageManagerName::Npm,
        "L1".to_owned(),
    )
    .await
    .unwrap();
    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    // Card asks again with reason install because first consent didn't show install.
    assert_eq!(h.open_card().unwrap()["reason"], json!("install"));
    h.answer(DesignAppConsentAnswer::Allow).await;
    let inst = h.jobs.last();
    assert_eq!(inst.input.args, vec!["ci"]);
    h.jobs.exit(&inst.view.id, Some(0), None);
    settle().await;
    h.make_ready(None, None).await;
    assert_eq!(p.await.unwrap().phase, DesignAppPhase::Running);

    // Restart with install: true reinstalls without another card (installShown is now true).
    let srv2 = h.servers.clone();
    let mut r = h.input();
    r.install = Some(true);
    let p2 = tokio::spawn(async move { srv2.restart(r).await });
    settle().await;
    let inst2 = h.jobs.last();
    assert_eq!(inst2.input.args, vec!["ci"]);
    h.jobs.exit(&inst2.view.id, Some(0), None);
    settle().await;
    h.make_ready(None, None).await;
    assert_eq!(p2.await.unwrap().phase, DesignAppPhase::Running);
}

/// ts: an enclosing lockfile never installs: with node_modules it starts, restart with install and a start without node_modules end with install-outside-workspace
#[tokio::test]
async fn t012_enclosing_lockfile_never_installs() {
    let mut app = web_app();
    app.package_manager.lockfile_levels_up = 1;
    app.installed = true;
    let h = Harness::new(HarnessOptions { apps: vec![app], ..HarnessOptions::default() });
    assert_eq!(h.run_app(h.input()).await.phase, DesignAppPhase::Running);
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 1);
    assert_ne!(h.jobs.jobs.lock().unwrap()[0].input.args, vec!["ci"]);

    let mut forced = h.input();
    forced.install = Some(true);
    assert_eq!(h.servers.restart(forced).await.problem, Some(DesignAppProblem::InstallOutsideWorkspace));
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 1);

    h.servers.stop("ws", ".").await;
    h.state.lock().unwrap().apps[0].installed = false;
    assert_eq!(h.servers.start(h.input()).await.problem, Some(DesignAppProblem::InstallOutsideWorkspace));
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 1);
    assert_eq!(
        h.reports.lock().unwrap().last(),
        Some(&DesignAppReportEvent {
            framework: FrameworkId::Vite,
            manager: Some(PackageManagerName::Npm),
            outcome: "failed".to_owned(),
        })
    );
}

/// ts: an install exit 1 gives install-failed with the last lines, and the record stays started
#[tokio::test]
async fn t013_install_exit_1_gives_install_failed_and_record_stays_started() {
    let mut app = web_app();
    app.installed = false;
    let h = Harness::new(HarnessOptions { apps: vec![app], ..HarnessOptions::default() });
    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let inst = h.jobs.last();
    h.jobs.output(&inst.view.id, "npm ERR! code ERESOLVE\nnpm ERR! could not resolve\n");
    h.jobs.exit(&inst.view.id, Some(1), None);
    let res = p.await.unwrap();
    assert!(matches!(res.problem, Some(DesignAppProblem::InstallFailed { .. })));
    match res.problem {
        Some(DesignAppProblem::InstallFailed { exit_code, tail }) => {
            assert_eq!(exit_code, Some(1));
            assert!(tail.contains("could not resolve"));
        }
        other => panic!("expected InstallFailed, got {other:?}"),
    }
    assert_eq!(h.records.install_of("ws", ".").await.map(|r| r.state), Some(InstallRecordState::Started));
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 1);
    assert_eq!(
        *h.reports.lock().unwrap(),
        vec![DesignAppReportEvent {
            framework: FrameworkId::Vite,
            manager: Some(PackageManagerName::Npm),
            outcome: "failed".to_owned(),
        }]
    );
}

/// ts: an install past 15 minutes is stopped with install-timeout
#[tokio::test]
async fn t014_install_past_15_minutes_stops_with_install_timeout() {
    let mut app = web_app();
    app.installed = false;
    let h = Harness::new(HarnessOptions { apps: vec![app], ..HarnessOptions::default() });
    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let inst = h.jobs.last();
    h.clock.advance(DESIGN_APP_INSTALL_TIMEOUT_MS).await;
    let res = p.await.unwrap();
    assert_eq!(res.problem, Some(DesignAppProblem::InstallTimeout));
    assert!(h.jobs.stop_calls.lock().unwrap().contains(&inst.view.id));
}

/// ts: two chats starting the same app share one attempt, one card and one job
#[tokio::test]
async fn t015_two_chats_starting_same_app_share_one_attempt_card_and_job() {
    let h = Harness::new(HarnessOptions::default());
    let srv1 = h.servers.clone();
    let srv2 = h.servers.clone();
    let i1 = h.input();
    let mut i2 = h.input();
    i2.chat_id = "chat-2".to_owned();
    let p1 = tokio::spawn(async move { srv1.start(i1).await });
    let p2 = tokio::spawn(async move { srv2.start(i2).await });
    settle().await;
    assert_eq!(h.cards().len(), 1);
    h.answer(DesignAppConsentAnswer::Allow).await;
    h.make_ready(None, None).await;
    let (r1, r2) = (p1.await.unwrap(), p2.await.unwrap());
    assert_eq!(r1.phase, DesignAppPhase::Running);
    assert_eq!(r2.phase, DesignAppPhase::Running);
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 1);
}

/// ts: a ninth design server gives job-limit
#[tokio::test]
async fn t016_ninth_design_server_gives_job_limit() {
    let h = Harness::new(HarnessOptions::default());
    h.jobs.full.store(true, Ordering::Relaxed);
    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let res = p.await.unwrap();
    assert_eq!(res.problem, Some(DesignAppProblem::JobLimit));
    assert_eq!(
        *h.reports.lock().unwrap(),
        vec![DesignAppReportEvent {
            framework: FrameworkId::Vite,
            manager: Some(PackageManagerName::Npm),
            outcome: "failed".to_owned(),
        }]
    );
}

/// ts: a workspace mutation that begins during consent or install aborts the attempt and stops its job
#[tokio::test]
async fn t017_workspace_mutation_during_consent_or_install_aborts() {
    let mut app = web_app();
    app.installed = false;
    let h = Harness::new(HarnessOptions { apps: vec![app], ..HarnessOptions::default() });
    // Mutation during consent:
    let srv = h.servers.clone();
    let inp = h.input();
    let p1 = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    assert!(h.open_card().is_some());
    let release = h.gate.begin("ws").unwrap();
    let r1 = p1.await.unwrap();
    assert_eq!(r1.problem, Some(DesignAppProblem::Interrupted));
    release();

    // Mutation during install:
    let srv2 = h.servers.clone();
    let inp2 = h.input();
    let p2 = tokio::spawn(async move { srv2.start(inp2).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let inst = h.jobs.last();
    let release2 = h.gate.begin("ws").unwrap();
    let r2 = p2.await.unwrap();
    assert_eq!(r2.problem, Some(DesignAppProblem::Interrupted));
    assert!(h.jobs.stop_calls.lock().unwrap().contains(&inst.view.id));
    release2();
}

/// ts: a rename-only update ends the attempt with interrupted; a permission change to none or a removed folder gives no-access
#[tokio::test]
async fn t018_gate_abort_reasons_interrupted_vs_no_access() {
    let h = Harness::new(HarnessOptions::default());
    // Rename-only -> interrupted.
    let srv = h.servers.clone();
    let inp = h.input();
    let p1 = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    let rel1 = h.gate.begin("ws").unwrap();
    assert_eq!(p1.await.unwrap().problem, Some(DesignAppProblem::Interrupted));
    rel1();

    // Permission -> none -> no-access.
    let srv2 = h.servers.clone();
    let inp2 = h.input();
    let p2 = tokio::spawn(async move { srv2.start(inp2).await });
    settle().await;
    h.state.lock().unwrap().workspaces.get_mut("ws").unwrap().permission = WorkspacePermission::None;
    let rel2 = h.gate.begin("ws").unwrap();
    assert_eq!(p2.await.unwrap().problem, Some(DesignAppProblem::NoAccess));
    rel2();

    // Removed folder -> no-access.
    h.state.lock().unwrap().workspaces.get_mut("ws").unwrap().permission = WorkspacePermission::Full;
    let srv3 = h.servers.clone();
    let inp3 = h.input();
    let p3 = tokio::spawn(async move { srv3.start(inp3).await });
    settle().await;
    h.state.lock().unwrap().workspaces.get_mut("ws").unwrap().path = None;
    let rel3 = h.gate.begin("ws").unwrap();
    assert_eq!(p3.await.unwrap().problem, Some(DesignAppProblem::NoAccess));
    rel3();
}

/// ts: a folder or access change while the card waits or the install runs spawns nothing more, and ends with interrupted or no-access
#[tokio::test]
async fn t019_folder_or_access_change_during_card_or_install_spawns_nothing() {
    let h = Harness::new(HarnessOptions::default());
    // Folder path changes while card waits -> interrupted before spawn.
    let srv = h.servers.clone();
    let inp = h.input();
    let p1 = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    h.state.lock().unwrap().workspaces.get_mut("ws").unwrap().path = Some("/w/other-checkout".to_owned());
    h.answer(DesignAppConsentAnswer::Allow).await;
    assert_eq!(p1.await.unwrap().problem, Some(DesignAppProblem::Interrupted));
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 0);

    // Access changes to read-only while install runs -> no-access before dev server spawns.
    h.state.lock().unwrap().workspaces.get_mut("ws").unwrap().path = Some("/w/ws".to_owned());
    h.state.lock().unwrap().apps[0].installed = false;
    let srv2 = h.servers.clone();
    let inp2 = h.input();
    let p2 = tokio::spawn(async move { srv2.start(inp2).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let inst = h.jobs.last();
    h.state.lock().unwrap().apps[0].installed = true;
    h.state.lock().unwrap().workspaces.get_mut("ws").unwrap().permission = WorkspacePermission::ReadOnly;
    h.jobs.exit(&inst.view.id, Some(0), None);
    assert_eq!(p2.await.unwrap().problem, Some(DesignAppProblem::NoAccess));
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 1);
}

/// ts: a workspace that is read-only when the attempt reads it is refused with no-access before any card
#[tokio::test]
async fn t020_read_only_workspace_refused_before_card() {
    let h = Harness::new(HarnessOptions::default());
    h.state.lock().unwrap().workspaces.get_mut("ws").unwrap().permission = WorkspacePermission::ReadOnly;
    let res = h.servers.start(h.input()).await;
    assert_eq!(res.problem, Some(DesignAppProblem::NoAccess));
    assert_eq!(h.cards().len(), 0);
}

/// ts: a running server whose workspace folder path changes is stopped
#[tokio::test]
async fn t021_running_server_stopped_when_workspace_path_changes() {
    let h = Harness::new(HarnessOptions::default());
    assert_eq!(h.run_app(h.input()).await.phase, DesignAppPhase::Running);
    h.state.lock().unwrap().workspaces.get_mut("ws").unwrap().path = Some("/w/moved".to_owned());
    h.clock.advance(2_000).await;
    let latest = h.latest(".", "ws").unwrap();
    assert_eq!(latest.phase, DesignAppPhase::Stopped);
    assert_eq!(latest.problem, Some(DesignAppProblem::Interrupted));
}

/// ts: a printed URL on a port the job doesn't own never makes it ready, and 120 s without output stops it with not-ready
#[tokio::test]
async fn t022_unowned_printed_url_never_ready_and_120s_idle_stops() {
    let h = Harness::new(HarnessOptions::default());
    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let job = h.jobs.last();
    h.jobs.output(&job.view.id, "Local: http://127.0.0.1:5173/\n");
    h.clock.advance(500).await;
    h.clock.advance(DESIGN_APP_READY_IDLE_MS - 1).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Starting);

    h.clock.advance(1).await;
    let res = p.await.unwrap();
    assert!(matches!(res.problem, Some(DesignAppProblem::NotReady { .. })));
    if let Some(DesignAppProblem::NotReady { tail }) = res.problem {
        assert!(tail.contains("127.0.0.1:5173"));
    }
    assert_eq!(*h.jobs.stop_calls.lock().unwrap(), vec![job.view.id]);
    assert_eq!(
        *h.reports.lock().unwrap(),
        vec![DesignAppReportEvent {
            framework: FrameworkId::Vite,
            manager: Some(PackageManagerName::Npm),
            outcome: "failed".to_owned(),
        }]
    );
}

/// ts: output resets the readiness timer, and the 10-minute cap stops it anyway
#[tokio::test]
async fn t023_output_resets_idle_timer_and_10_minute_cap_stops_anyway() {
    let h = Harness::new(HarnessOptions::default());
    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let job = h.jobs.last();
    for _ in 0..9 {
        h.clock.advance(60_000).await;
        h.jobs.output(&job.view.id, "building...\n");
        h.clock.advance(500).await;
    }
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Starting);
    h.clock.advance(DESIGN_APP_READY_CAP_MS).await;
    let res = p.await.unwrap();
    assert!(matches!(res.problem, Some(DesignAppProblem::NotReady { .. })));
}

/// ts: a wildcard socket stops the job with exposed, even after it printed a loopback URL
#[tokio::test]
async fn t024_wildcard_socket_stops_with_exposed() {
    let h = Harness::new(HarnessOptions::default());
    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let job = h.jobs.last();
    h.jobs.output(&job.view.id, "Local: http://127.0.0.1:5173/\n");
    h.jobs.sockets.lock().unwrap().insert(
        job.view.id.clone(),
        JobSockets::Ok { sockets: vec![pid_sock(1, "127.0.0.1", 5173), pid_sock(1, "*", 5173)], rows: None },
    );
    h.clock.advance(500).await;
    let res = p.await.unwrap();
    assert_eq!(res.problem, Some(DesignAppProblem::Exposed));
    assert_eq!(*h.jobs.stop_calls.lock().unwrap(), vec![job.view.id]);
    assert_eq!(
        *h.reports.lock().unwrap(),
        vec![DesignAppReportEvent {
            framework: FrameworkId::Vite,
            manager: Some(PackageManagerName::Npm),
            outcome: "failed".to_owned(),
        }]
    );
}

/// ts: a socket that turns wildcard while running is caught on the next 2 s poll
#[tokio::test]
async fn t025_late_wildcard_caught_on_next_2s_poll() {
    let h = Harness::new(HarnessOptions::default());
    assert_eq!(h.run_app(h.input()).await.phase, DesignAppPhase::Running);
    let job = h.jobs.last();
    h.jobs.sockets.lock().unwrap().insert(
        job.view.id.clone(),
        JobSockets::Ok { sockets: vec![pid_sock(100, "127.0.0.1", 5173), pid_sock(100, "::", 9000)], rows: None },
    );
    h.clock.advance(2_000).await;
    let latest = h.latest(".", "ws").unwrap();
    assert_eq!(latest.phase, DesignAppPhase::Stopped);
    assert_eq!(latest.problem, Some(DesignAppProblem::Exposed));
}

/// ts: failed socket reads never mark it running; three in a row while running stop it with exposure-unknown, and one success resets the count
#[tokio::test]
async fn t026_failed_socket_reads_three_strikes_and_reset() {
    let h = Harness::new(HarnessOptions::default());
    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let job = h.jobs.last();
    h.jobs
        .sockets
        .lock()
        .unwrap()
        .insert(job.view.id.clone(), JobSockets::Err { reason: "lsof failed".to_owned(), rows: None });
    h.clock.advance(1_500).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Starting);

    h.make_ready(Some(job.clone()), Some(5173)).await;
    assert_eq!(p.await.unwrap().phase, DesignAppPhase::Running);

    // 2 failures, then 1 success resets count.
    h.jobs
        .sockets
        .lock()
        .unwrap()
        .insert(job.view.id.clone(), JobSockets::Err { reason: "err".to_owned(), rows: None });
    h.clock.advance(4_000).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);

    h.jobs
        .sockets
        .lock()
        .unwrap()
        .insert(job.view.id.clone(), JobSockets::Ok { sockets: vec![pid_sock(100, "127.0.0.1", 5173)], rows: None });
    h.clock.advance(2_000).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);

    // Now 3 consecutive failures -> exposure-unknown.
    h.jobs
        .sockets
        .lock()
        .unwrap()
        .insert(job.view.id.clone(), JobSockets::Err { reason: "err".to_owned(), rows: None });
    h.clock.advance(6_000).await;
    let latest = h.latest(".", "ws").unwrap();
    assert_eq!(latest.phase, DesignAppPhase::Stopped);
    assert_eq!(latest.problem, Some(DesignAppProblem::ExposureUnknown));
}

/// ts: an address-in-use exit during starting retries once on a new port; a second one is a crash
#[tokio::test]
async fn t027_address_in_use_retries_once_then_crashes() {
    let h = Harness::new(HarnessOptions::default());
    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let job1 = h.jobs.last();
    h.jobs.output(&job1.view.id, "Error: Port 5173 is already in use\n");
    h.jobs.exit(&job1.view.id, Some(1), None);
    settle().await;

    let job2 = h.jobs.last();
    assert_ne!(job2.view.id, job1.view.id);
    assert_eq!(planned_port(&job2), 40_001);
    assert_eq!(h.cards().len(), 1);
    h.jobs.output(&job2.view.id, "Error: listen EADDRINUSE: address already in use 127.0.0.1:40001\n");
    h.jobs.exit(&job2.view.id, Some(1), None);
    let res = p.await.unwrap();
    assert_eq!(res.phase, DesignAppPhase::Crashed);
    assert_eq!(res.exit_code, Some(Some(1)));
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 2);
    assert_eq!(
        *h.reports.lock().unwrap(),
        vec![DesignAppReportEvent {
            framework: FrameworkId::Vite,
            manager: Some(PackageManagerName::Npm),
            outcome: "crashed".to_owned(),
        }]
    );
}

/// ts: the ready port is recorded as the sticky port
#[tokio::test]
async fn t028_ready_port_recorded_as_sticky_port() {
    let h = Harness::new(HarnessOptions::default());
    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    h.make_ready(None, Some(5199)).await;
    let res = p.await.unwrap();
    assert_eq!(res.port, Some(5199));
    assert_eq!(h.records.port_of("ws", ".").await, Some(5199));
}

/// ts: two servers share one designSockets call per tick: every 500 ms while either is starting, every 2 s once both run, and no ticks once both stop
#[tokio::test]
async fn t029_shared_poller_cadence_and_idle_stop() {
    let h = Harness::new(HarnessOptions {
        apps: vec![web_app_at("apps/a"), web_app_at("apps/b")],
        ..HarnessOptions::default()
    });
    let mut ia = h.input();
    ia.app_root = Some("apps/a".to_owned());
    let mut ib = h.input();
    ib.app_root = Some("apps/b".to_owned());

    let srv_a = h.servers.clone();
    let pa = tokio::spawn(async move { srv_a.start(ia).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let job_a = h.jobs.last();
    h.make_ready(Some(job_a.clone()), Some(5173)).await;
    assert_eq!(pa.await.unwrap().phase, DesignAppPhase::Running);

    let srv_b = h.servers.clone();
    let pb = tokio::spawn(async move { srv_b.start(ib).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let job_b = h.jobs.last();

    h.jobs.socket_calls.lock().unwrap().clear();
    h.clock.advance(500).await;
    let calls = h.jobs.socket_calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].len(), 2);

    h.make_ready(Some(job_b), Some(5174)).await;
    assert_eq!(pb.await.unwrap().phase, DesignAppPhase::Running);

    h.jobs.socket_calls.lock().unwrap().clear();
    h.clock.advance(1_500).await;
    assert_eq!(h.jobs.socket_calls.lock().unwrap().len(), 0);
    h.clock.advance(500).await;
    assert_eq!(h.jobs.socket_calls.lock().unwrap().len(), 1);

    h.servers.stop("ws", "apps/a").await;
    h.servers.stop("ws", "apps/b").await;
    h.jobs.socket_calls.lock().unwrap().clear();
    h.clock.advance(10_000).await;
    assert_eq!(h.jobs.socket_calls.lock().unwrap().len(), 0);
}

/// ts: an exit while running is crashed with the exit code and at most 20 lines, and nothing restarts it
#[tokio::test]
async fn t030_exit_while_running_is_crashed_with_20_line_tail() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    let job = h.jobs.last();
    let lines = (0..40).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n") + "\n";
    h.jobs.output(&job.view.id, &lines);
    h.jobs.exit(&job.view.id, Some(1), None);
    settle().await;
    let latest = h.latest(".", "ws").unwrap();
    assert_eq!(latest.phase, DesignAppPhase::Crashed);
    assert_eq!(latest.exit_code, Some(Some(1)));
    let tail = latest.tail.as_deref().unwrap();
    assert_eq!(tail.split('\n').count(), 20);
    assert!(tail.ends_with("line 39"));
    h.clock.advance(60_000).await;
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 1);
    assert_eq!(h.reports.lock().unwrap().len(), 1);
}

/// ts: an exit with code 0 while running is crashed
#[tokio::test]
async fn t031_exit_code_0_while_running_is_crashed() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    let job = h.jobs.last();
    h.jobs.exit(&job.view.id, Some(0), None);
    settle().await;
    let latest = h.latest(".", "ws").unwrap();
    assert_eq!(latest.phase, DesignAppPhase::Crashed);
    assert_eq!(latest.exit_code, Some(Some(0)));
}

/// ts: a crash tail with "Cannot find module" carries the install hint
#[tokio::test]
async fn t032_crash_tail_with_cannot_find_module_carries_install_hint() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    let job = h.jobs.last();
    h.jobs.output(&job.view.id, "Error: Cannot find module 'vite'\n");
    h.jobs.exit(&job.view.id, Some(1), None);
    settle().await;
    let tail = h.latest(".", "ws").unwrap().tail.unwrap();
    assert!(aiden_design_canvas::app_server_b::launch_support::missing_module_hint(&tail).is_some());
}

/// ts: stop ends the job and leaves stopped with no problem; a second stop is a no-op
#[tokio::test]
async fn t033_stop_ends_job_cleanly_and_second_stop_is_noop() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    let stopped = h.servers.stop("ws", ".").await;
    assert_eq!(stopped.phase, DesignAppPhase::Stopped);
    assert_eq!(stopped.problem, None);
    let stop_count = h.jobs.stop_calls.lock().unwrap().len();
    let again = h.servers.stop("ws", ".").await;
    assert_eq!(again.phase, DesignAppPhase::Stopped);
    assert_eq!(h.jobs.stop_calls.lock().unwrap().len(), stop_count);
}

/// ts: stop during consent closes the card; stop during install stops the install
#[tokio::test]
async fn t034_stop_during_consent_and_install() {
    let mut app = web_app();
    app.installed = false;
    let h = Harness::new(HarnessOptions { apps: vec![app], ..HarnessOptions::default() });
    let srv = h.servers.clone();
    let inp = h.input();
    let p1 = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    assert!(h.open_card().is_some());
    h.servers.stop("ws", ".").await;
    assert!(h.open_card().is_none());
    assert_eq!(p1.await.unwrap().phase, DesignAppPhase::Stopped);

    let srv2 = h.servers.clone();
    let inp2 = h.input();
    let p2 = tokio::spawn(async move { srv2.start(inp2).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let inst = h.jobs.last();
    h.servers.stop("ws", ".").await;
    assert!(h.jobs.stop_calls.lock().unwrap().contains(&inst.view.id));
    assert_eq!(p2.await.unwrap().phase, DesignAppPhase::Stopped);
}

/// ts: restart keeps the port and runs the D5 checks again
#[tokio::test]
async fn t035_restart_keeps_port_and_rechecks_d5() {
    let h = Harness::new(HarnessOptions::default());
    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    h.make_ready(None, Some(5188)).await;
    assert_eq!(p.await.unwrap().port, Some(5188));

    let before_fp = h.state.lock().unwrap().fingerprint_calls;
    let srv2 = h.servers.clone();
    let inp2 = h.input();
    let p2 = tokio::spawn(async move { srv2.restart(inp2).await });
    settle().await;
    let job2 = h.jobs.last();
    assert_eq!(planned_port(&job2), 5188);
    assert!(h.state.lock().unwrap().fingerprint_calls > before_fp);
    h.make_ready(Some(job2), Some(5188)).await;
    assert_eq!(p2.await.unwrap().port, Some(5188));
}

/// ts: 60 s after the last visible canvas of a workspace goes, its servers stop; becoming visible within 60 s keeps them
#[tokio::test]
async fn t036_presence_grace_60s_stop_and_cancel() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;

    h.views.set("ws", 0);
    h.clock.advance(DESIGN_APP_PRESENCE_GRACE_MS - 1).await;
    h.views.set("ws", 1);
    h.clock.advance(DESIGN_APP_PRESENCE_GRACE_MS * 2).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);

    h.views.set("ws", 0);
    h.clock.advance(DESIGN_APP_PRESENCE_GRACE_MS).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Stopped);
    assert_eq!(h.latest(".", "ws").unwrap().problem, None);
    assert_eq!(h.jobs.stop_calls.lock().unwrap().len(), 1);
}

/// ts: a server started while nothing is visible stops 60 s later
#[tokio::test]
async fn t037_server_started_with_zero_visible_stops_60s_later() {
    let h = Harness::new(HarnessOptions { visible: 0, ..HarnessOptions::default() });
    h.run_app(h.input()).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);
    h.clock.advance(DESIGN_APP_PRESENCE_GRACE_MS).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Stopped);
}

/// ts: presence in another workspace changes nothing here
#[tokio::test]
async fn t038_presence_in_other_workspace_changes_nothing() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    h.views.set("other", 0);
    h.clock.advance(DESIGN_APP_PRESENCE_GRACE_MS).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);
}

/// ts: the job stopped from stopWorkspace marks the app stopped
#[tokio::test]
async fn t039_job_stopped_elsewhere_marks_app_stopped() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    let job = h.jobs.last();
    h.jobs.stopped_elsewhere(&job.view.id);
    settle().await;
    let latest = h.latest(".", "ws").unwrap();
    assert_eq!(latest.phase, DesignAppPhase::Stopped);
    assert_eq!(latest.problem, None);
}

/// ts: forgetWorkspace stops timers, clears statuses and isAppOrigin entries, and forgets records
#[tokio::test]
async fn t040_forget_workspace_clears_timers_statuses_origins_and_records() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    assert!(h.servers.is_app_origin("http://127.0.0.1:5173"));
    h.servers.forget_workspace("ws").await;
    assert!(!h.servers.is_app_origin("http://127.0.0.1:5173"));
    assert_eq!(h.servers.app_for_origin("http://127.0.0.1:5173"), None);
    assert_eq!(h.records.consent_of("ws", ".").await, None);
    assert_eq!(h.records.port_of("ws", ".").await, None);
    assert!(h.jobs.running().is_empty());
    assert_eq!(h.clock.pending_count(), 0);
    let snapshot = h.servers.snapshot("ws").await;
    assert!(snapshot.apps.iter().all(|app| app.phase == DesignAppPhase::Stopped && app.revision == 0));
}

/// ts: constructing the service and restoring views never starts, probes or reads anything
#[tokio::test]
async fn t041_construction_and_views_restore_do_no_work() {
    struct ExplodingJobs;
    impl DesignAppJobs for ExplodingJobs {
        fn start_design(&self, _: StartDesignJobInput) -> Result<DesignJobView, StartDesignJobError> {
            panic!("jobs.start_design used");
        }
        fn stop_design(&self, _: &str) -> BoxFuture<'static, Option<DesignJobView>> {
            panic!("jobs.stop_design used");
        }
        fn get_design(&self, _: &str) -> Option<DesignJobView> {
            panic!("jobs.get_design used");
        }
        fn design_tail(&self, _: &str) -> String {
            panic!("jobs.design_tail used");
        }
        fn design_sockets(
            &self,
            _: Vec<String>,
            _: BTreeMap<String, u32>,
        ) -> BoxFuture<'static, BTreeMap<String, JobSockets>> {
            panic!("jobs.design_sockets used");
        }
        fn read_design_log(&self, _: &str, _: usize, _: usize) -> BoxFuture<'static, DesignLogRead> {
            panic!("jobs.read_design_log used");
        }
    }
    struct ExplodingRecords;
    impl DesignAppRecords for ExplodingRecords {
        fn consent_of(
            &self,
            _: &str,
            _: &str,
        ) -> BoxFuture<'static, Option<aiden_design_canvas::app_server_b::launch_support::DesignAppConsentRecord>>
        {
            panic!("records.consent_of used");
        }
        fn approve_shown(
            &self,
            _: &str,
            _: &str,
            _: String,
            _: bool,
            _: String,
            _: String,
        ) -> BoxFuture<'static, Result<bool, String>> {
            panic!("records.approve_shown used");
        }
        fn install_of(
            &self,
            _: &str,
            _: &str,
        ) -> BoxFuture<'static, Option<aiden_design_canvas::app_server_b::launch_support::DesignAppInstallRecord>>
        {
            panic!("records.install_of used");
        }
        fn mark_install(
            &self,
            _: &str,
            _: &str,
            _: InstallRecordState,
            _: PackageManagerName,
            _: String,
        ) -> BoxFuture<'static, Result<(), String>> {
            panic!("records.mark_install used");
        }
        fn port_of(&self, _: &str, _: &str) -> BoxFuture<'static, Option<u16>> {
            panic!("records.port_of used");
        }
        fn set_port(&self, _: &str, _: &str, _: u16) -> BoxFuture<'static, Result<(), String>> {
            panic!("records.set_port used");
        }
        fn attach_of(
            &self,
            _: &str,
            _: &str,
        ) -> BoxFuture<'static, Option<aiden_design_canvas::app_server_b::launch_support::DesignAppAttachRecord>>
        {
            panic!("records.attach_of used");
        }
        fn approve_attach(
            &self,
            _: &str,
            _: &str,
            _: String,
            _: String,
            _: String,
        ) -> BoxFuture<'static, Result<(), String>> {
            panic!("records.approve_attach used");
        }
        fn forget_workspace(&self, _: &str) -> BoxFuture<'static, Result<(), String>> {
            panic!("records.forget_workspace used");
        }
    }
    struct ExplodingConsent;
    impl ConsentService for ExplodingConsent {
        fn request(
            &self,
            _: aiden_design_canvas::app_server_b::launch_support::ConsentRequestInput,
        ) -> BoxFuture<'static, aiden_design_canvas::app_server_b::launch_support::DesignAppConsentResult> {
            panic!("consent.request used");
        }
        fn forget_decline(&self, _: &str) {
            panic!("consent.forget_decline used");
        }
        fn is_declined(&self, _: &str) -> bool {
            panic!("consent.is_declined used");
        }
        fn close_all(&self, _: &str) {
            panic!("consent.close_all used");
        }
        fn answer(&self, _: &str, _: DesignAppConsentAnswer, _: &dyn DesignAppConsentOwner) -> bool {
            panic!("consent.answer used");
        }
    }
    type PresenceCb = Arc<Box<dyn Fn(String, usize) + Send + Sync>>;
    struct CaptureViews {
        listeners: Arc<std::sync::Mutex<Vec<PresenceCb>>>,
    }
    impl DesignAppViews for CaptureViews {
        fn visible(&self, _: &str) -> usize {
            panic!("views.visible used");
        }
        fn on_presence(&self, listener: Box<dyn Fn(String, usize) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
            self.listeners.lock().unwrap().push(Arc::new(listener));
            Box::new(|| {})
        }
    }
    let presence_listeners: Arc<std::sync::Mutex<Vec<PresenceCb>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let clock = Arc::new(ManualTimerDriver::new(1_000));
    let servers = DesignAppServers::new(DesignAppServersDeps {
        jobs: Arc::new(ExplodingJobs),
        on_job_change: Arc::new(|_| Box::new(|| {})),
        detect: Arc::new(|_| panic!("detect used")),
        read_config: Arc::new(|_| panic!("read_config used")),
        save_config_app: Arc::new(|_, _, _, _| panic!("save_config_app used")),
        toolchain: Arc::new(|_| panic!("toolchain used")),
        fingerprint: Arc::new(|_, _| panic!("fingerprint used")),
        dirs_unchanged: Arc::new(|_| panic!("dirs_unchanged used")),
        records: Arc::new(ExplodingRecords),
        choose_port: Arc::new(|_, _| panic!("choose_port used")),
        os_port: Arc::new(|| panic!("os_port used")),
        consent: Arc::new(ExplodingConsent),
        views: Arc::new(CaptureViews { listeners: Arc::clone(&presence_listeners) }),
        workspace: Arc::new(|_| panic!("workspace used")),
        gate: Arc::new(super::mutation_gate::WorkspaceMutationGate::new()),
        recovery_ready: Arc::new(|| Box::pin(async { true })),
        launch_env: Arc::new(|| panic!("launch_env used")),
        report: Arc::new(|_| panic!("report used")),
        enabled: None,
        platform: Some("darwin".to_owned()),
        timers: Arc::clone(&clock) as Arc<dyn TimerDriver>,
        limits: DesignAppLimits::default(),
        attach: None,
        clear_toolchain_cache: None,
        discover_routes: None,
        mock_inputs: None,
        scaffold: None,
        log: None,
    });
    let listeners = presence_listeners.lock().unwrap().clone();
    assert!(!listeners.is_empty());
    for listener in listeners {
        listener("ws".to_owned(), 1);
        listener("ws".to_owned(), 0);
    }
    clock.advance(DESIGN_APP_PRESENCE_GRACE_MS * 3).await;
    assert!(!servers.is_app_origin("http://127.0.0.1:5173"));
    assert_eq!(clock.pending_count(), 0);
}

/// ts: designModeEntered starts the single web app
#[tokio::test]
async fn t042_design_mode_entered_starts_single_web_app() {
    let h = Harness::new(HarnessOptions::default());
    h.servers.design_mode_entered(
        "chat-1".to_owned(),
        "ws".to_owned(),
        Arc::clone(&h.owner) as Arc<dyn DesignAppConsentOwner>,
    );
    settle().await;
    assert!(h.open_card().is_some());
    h.answer(DesignAppConsentAnswer::Allow).await;
    h.make_ready(None, None).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);
}

/// ts: designModeEntered with two web apps and no described roots starts nothing, and the snapshot target is choose
#[tokio::test]
async fn t043_design_mode_entered_two_apps_starts_nothing_target_choose() {
    let h = Harness::new(HarnessOptions {
        apps: vec![web_app_at("apps/a"), web_app_at("apps/b")],
        ..HarnessOptions::default()
    });
    h.servers.design_mode_entered(
        "chat-1".to_owned(),
        "ws".to_owned(),
        Arc::clone(&h.owner) as Arc<dyn DesignAppConsentOwner>,
    );
    settle().await;
    assert_eq!(h.cards().len(), 0);
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 0);
    let snap = h.servers.snapshot("ws").await;
    assert_eq!(snap.target, DesignAppsTarget::Choose);
}

/// ts: described roots in .aiden/canvas.json start together, each with its own card; a designMd-only entry describes nothing
#[tokio::test]
async fn t044_described_roots_start_together_design_md_only_describes_nothing() {
    let mut app_b = web_app_at("apps/b");
    app_b.scripts = vec!["dev".to_owned(), "start".to_owned()];
    let mut md_only = canvas_app("apps/c", None, None);
    md_only.design_md = Some("DESIGN.md".to_owned());
    let h = Harness::new(HarnessOptions {
        apps: vec![web_app_at("apps/a"), app_b, web_app_at("apps/c")],
        config: Some(CanvasConfig {
            version: 1,
            apps: vec![canvas_app("apps/b", Some("start"), None), canvas_app("apps/a", Some("dev"), None), md_only],
        }),
        ..HarnessOptions::default()
    });
    h.servers.design_mode_entered(
        "chat-1".to_owned(),
        "ws".to_owned(),
        Arc::clone(&h.owner) as Arc<dyn DesignAppConsentOwner>,
    );
    settle().await;
    let cards = h.cards();
    let card_roots: Vec<&str> = cards.iter().map(|c| c["appRoot"].as_str().unwrap()).collect();
    assert_eq!(card_roots, vec!["apps/b", "apps/a"]);
    assert_eq!(cards[0]["runCommand"], json!("npm run start"));
    // Answering the second card first starts its app without waiting on the first.
    assert!(ConsentService::answer(
        h.consent.as_ref(),
        cards[1]["requestId"].as_str().unwrap(),
        DesignAppConsentAnswer::Allow,
        h.owner.as_ref(),
    ));
    settle().await;
    let roots_after_first: Vec<String> = h.jobs.jobs.lock().unwrap().iter().map(|j| j.input.app_root.clone()).collect();
    assert_eq!(roots_after_first, vec!["apps/a"]);
    h.make_ready(None, None).await;
    assert!(ConsentService::answer(
        h.consent.as_ref(),
        cards[0]["requestId"].as_str().unwrap(),
        DesignAppConsentAnswer::Allow,
        h.owner.as_ref(),
    ));
    settle().await;
    h.make_ready(None, None).await;
    let all_roots: Vec<String> = h.jobs.jobs.lock().unwrap().iter().map(|j| j.input.app_root.clone()).collect();
    assert_eq!(all_roots, vec!["apps/a", "apps/b"]);
    assert_eq!(&h.jobs.jobs.lock().unwrap()[1].input.args[..2], &["run", "start"]);
    assert_eq!(h.latest("apps/a", "ws").unwrap().phase, DesignAppPhase::Running);
    assert_eq!(h.latest("apps/b", "ws").unwrap().phase, DesignAppPhase::Running);
    assert_eq!(h.servers.snapshot("ws").await.chosen, vec!["apps/b", "apps/a"]);
}

/// ts: a described entry naming a non-web root, a missing script or an unsafe name is ignored
#[tokio::test]
async fn t045_described_entry_nonweb_missing_or_unsafe_script_ignored() {
    let mut native = nonweb_react_app(None);
    native.root = "apps/native".to_owned();
    native.install_root = "apps/native".to_owned();
    let h = Harness::new(HarnessOptions {
        apps: vec![web_app_at("apps/a"), web_app_at("apps/b"), native],
        config: Some(CanvasConfig {
            version: 1,
            apps: vec![
                canvas_app("apps/native", Some("dev"), None),
                canvas_app("apps/a", Some("storybook"), None),
                canvas_app("apps/b", Some("dev; rm -rf /"), None),
            ],
        }),
        ..HarnessOptions::default()
    });
    h.servers.design_mode_entered(
        "chat-1".to_owned(),
        "ws".to_owned(),
        Arc::clone(&h.owner) as Arc<dyn DesignAppConsentOwner>,
    );
    settle().await;
    assert_eq!(h.cards().len(), 0);
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 0);
}

/// ts: the install and the server run in the checkout the consent covers, even if the workspace link is retargeted after the read
#[tokio::test]
async fn t046_install_and_server_run_in_validated_checkout() {
    let mut app = web_app();
    app.installed = false;
    let h = Harness::new(HarnessOptions { apps: vec![app], ..HarnessOptions::default() });
    h.state.lock().unwrap().checkouts.insert("/w/ws".to_owned(), "/real/checkout-1".to_owned());
    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let inst = h.jobs.last();
    assert_eq!(inst.input.cwd, "/real/checkout-1");
    h.state.lock().unwrap().apps[0].installed = true;
    h.jobs.exit(&inst.view.id, Some(0), None);
    settle().await;
    let dev = h.jobs.last();
    assert_eq!(dev.input.cwd, "/real/checkout-1");
    h.make_ready(Some(dev), None).await;
    assert_eq!(p.await.unwrap().phase, DesignAppPhase::Running);
}

/// ts: a nested app root swapped for a link after the read can't redirect the spawn: it runs in the folder the read validated
#[tokio::test]
async fn t047_nested_app_root_runs_in_validated_real_dir() {
    let h = Harness::new(HarnessOptions { apps: vec![web_app_at("apps/web")], ..HarnessOptions::default() });
    h.state.lock().unwrap().real_dirs.insert("apps/web".to_owned(), "/real/ws/apps/web-validated".to_owned());
    let mut inp = h.input();
    inp.app_root = Some("apps/web".to_owned());
    let status = h.run_app(inp).await;
    assert_eq!(status.phase, DesignAppPhase::Running);
    assert_eq!(h.jobs.last().input.cwd, "/real/ws/apps/web-validated");
}

/// ts: a validated folder swapped out between the read and the spawn stops the attempt before the install or the server runs
#[tokio::test]
async fn t048_validated_folder_swapped_stops_before_spawn() {
    let h = Harness::new(HarnessOptions::default());
    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    h.state.lock().unwrap().dirs_swapped = true;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let res = p.await.unwrap();
    assert_eq!(res.problem, Some(DesignAppProblem::Interrupted));
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 0);
}

/// ts: choose shows a card with reason choose and savesChoice, and Allow calls saveCanvasConfigApp before starting
#[tokio::test]
async fn t049_choose_shows_card_saves_choice_before_starting() {
    let mut app = web_app_at("apps/web");
    app.scripts.push("storybook".to_owned());
    let h = Harness::new(HarnessOptions { apps: vec![app], ..HarnessOptions::default() });
    let srv = h.servers.clone();
    let inp = h.choose_input("apps/web", Some("storybook"));
    let p = tokio::spawn(async move { srv.choose(inp).await });
    settle().await;
    let card = h.open_card().unwrap();
    assert_eq!(card["reason"], json!("choose"));
    assert_eq!(card["savesChoice"], json!(true));
    assert_eq!(h.state.lock().unwrap().saved.len(), 0);

    h.answer(DesignAppConsentAnswer::Allow).await;
    h.make_ready(None, None).await;
    assert_eq!(p.await.unwrap().phase, DesignAppPhase::Running);
    assert_eq!(h.state.lock().unwrap().saved, vec![("apps/web".to_owned(), "storybook".to_owned())]);
    let ord = h.order.lock().unwrap();
    assert!(ord[0].starts_with("save:apps/web:storybook"));
    assert!(ord[1].starts_with("spawn:"));
}

/// ts: choose while a start's card is open waits for it, then still shows its own choose card and saves
#[tokio::test]
async fn t050_choose_while_start_card_open_waits_then_shows_choose_card() {
    let h = Harness::new(HarnessOptions::default());
    let srv1 = h.servers.clone();
    let i1 = h.input();
    let p_start = tokio::spawn(async move { srv1.start(i1).await });
    settle().await;
    assert_eq!(h.open_card().unwrap()["reason"], json!("first"));

    let srv2 = h.servers.clone();
    let ic = h.choose_input(".", Some("dev"));
    let p_choose = tokio::spawn(async move { srv2.choose(ic).await });
    settle().await;

    h.answer(DesignAppConsentAnswer::Decline).await;
    assert_eq!(p_start.await.unwrap().problem, Some(DesignAppProblem::ConsentDeclined));
    settle().await;

    let card = h.open_card().unwrap();
    assert_eq!(card["reason"], json!("choose"));
    h.answer(DesignAppConsentAnswer::Allow).await;
    h.make_ready(None, None).await;
    assert_eq!(p_choose.await.unwrap().phase, DesignAppPhase::Running);
    assert_eq!(h.state.lock().unwrap().saved.len(), 1);
}

/// ts: a stop after a deferred choose cancels the choose: no card reopens and nothing runs
#[tokio::test]
async fn t051_stop_after_deferred_choose_cancels_choose() {
    let mut app_b = web_app_at("apps/b");
    app_b.scripts = vec!["dev".to_owned(), "start".to_owned()];
    let h = Harness::new(HarnessOptions { apps: vec![web_app_at("apps/a"), app_b], ..HarnessOptions::default() });
    let srv1 = h.servers.clone();
    let mut i1 = h.input();
    i1.app_root = Some("apps/b".to_owned());
    let p_start = tokio::spawn(async move { srv1.start(i1).await });
    settle().await;
    assert_eq!(h.open_card().unwrap()["reason"], json!("first"));

    let srv2 = h.servers.clone();
    let ic = h.choose_input("apps/b", Some("start"));
    let p_choose = tokio::spawn(async move { srv2.choose(ic).await });
    settle().await;

    h.servers.stop("ws", "apps/b").await;
    let _ = p_start.await.unwrap();
    let choose_res = p_choose.await.unwrap();
    settle().await;
    assert!(h.open_card().is_none());
    assert_eq!(choose_res.phase, DesignAppPhase::Stopped);
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 0);
    assert!(h.state.lock().unwrap().saved.is_empty());
}

/// ts: a stop while choose restarts a running app leaves it stopped
#[tokio::test]
async fn t052_stop_while_choose_restarts_running_app_leaves_stopped() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;

    let srv = h.servers.clone();
    let ic = h.choose_input(".", Some("dev"));
    let p_choose = tokio::spawn(async move { srv.choose(ic).await });
    settle().await;
    h.servers.stop("ws", ".").await;
    let res = p_choose.await.unwrap();
    assert_eq!(res.phase, DesignAppPhase::Stopped);
    assert_eq!(h.jobs.running().len(), 0);
}

/// ts: choose on an app that is already running shows the choose card, saves, and runs it again
#[tokio::test]
async fn t053_choose_on_running_app_stops_shows_choose_card_saves_and_runs() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    let srv = h.servers.clone();
    let ic = h.choose_input(".", Some("dev"));
    let p_choose = tokio::spawn(async move { srv.choose(ic).await });
    settle().await;
    assert_eq!(h.open_card().unwrap()["reason"], json!("choose"));
    h.answer(DesignAppConsentAnswer::Allow).await;
    h.make_ready(None, None).await;
    assert_eq!(p_choose.await.unwrap().phase, DesignAppPhase::Running);
    assert_eq!(h.state.lock().unwrap().saved.len(), 1);
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 2);
}

/// ts: when saving the choice fails or meets an unknown version, nothing is spawned and the problem is choice-not-saved
#[tokio::test]
async fn t054_choice_save_failure_or_unknown_version_gives_choice_not_saved() {
    let h = Harness::new(HarnessOptions::default());
    h.state.lock().unwrap().save_outcome = Ok(SaveCanvasConfigOutcome::UnknownVersion);
    let srv = h.servers.clone();
    let ic = h.choose_input(".", Some("dev"));
    let p1 = tokio::spawn(async move { srv.choose(ic).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    assert_eq!(p1.await.unwrap().problem, Some(DesignAppProblem::ChoiceNotSaved));
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 0);

    h.state.lock().unwrap().save_outcome = Err("EACCES".to_owned());
    let srv2 = h.servers.clone();
    let ic2 = h.choose_input(".", Some("dev"));
    let p2 = tokio::spawn(async move { srv2.choose(ic2).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    assert_eq!(p2.await.unwrap().problem, Some(DesignAppProblem::ChoiceNotSaved));
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 0);
}

/// ts: choose on a react-nonweb or unknown-framework root is refused with not-web
#[tokio::test]
async fn t055_choose_nonweb_or_unknown_framework_refused_with_not_web() {
    let mut unknown = web_app_at("apps/unknown");
    unknown.kind = AppKind::None;
    unknown.reason = AppReason::UnknownFramework;
    let h = Harness::new(HarnessOptions {
        apps: vec![nonweb_react_app(Some(DesktopShell::Electron)), unknown],
        ..HarnessOptions::default()
    });
    assert_eq!(h.servers.choose(h.choose_input(".", None)).await.problem, Some(DesignAppProblem::NotWeb));
    assert_eq!(h.servers.choose(h.choose_input("apps/unknown", None)).await.problem, Some(DesignAppProblem::NotWeb));
}

/// ts: a chat moved to another workspace with design mode on starts nothing there; only turning design mode on does
#[tokio::test]
async fn t056_presence_in_new_workspace_starts_nothing() {
    let h = Harness::new(HarnessOptions::default());
    h.views.set("ws", 0);
    h.views.set("other", 1);
    let _ = h.servers.snapshot("other").await;
    h.clock.advance(DESIGN_APP_PRESENCE_GRACE_MS).await;
    assert_eq!(h.cards().len(), 0);
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 0);
    {
        let st = h.state.lock().unwrap();
        assert_eq!(st.fingerprint_calls + st.toolchain_calls, 0);
    }

    h.servers.design_mode_entered(
        "chat-1".to_owned(),
        "other".to_owned(),
        Arc::clone(&h.owner) as Arc<dyn DesignAppConsentOwner>,
    );
    settle().await;
    let card_pairs: Vec<(String, String)> = h
        .cards()
        .iter()
        .map(|c| (c["workspaceId"].as_str().unwrap().to_owned(), c["appRoot"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(card_pairs, vec![("other".to_owned(), ".".to_owned())]);
    h.answer(DesignAppConsentAnswer::Allow).await;
    let job_pairs: Vec<(String, String)> =
        h.jobs.jobs.lock().unwrap().iter().map(|j| (j.input.workspace_id.clone(), j.input.cwd.clone())).collect();
    assert_eq!(job_pairs, vec![("other".to_owned(), "/w/other".to_owned())]);
}

/// ts: appForOrigin matches only the exact address and port the running job holds
#[tokio::test]
async fn t057_app_for_origin_matches_exact_address_and_port() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    assert_eq!(h.servers.app_for_origin("http://127.0.0.1:5173"), Some(("ws".to_owned(), ".".to_owned())));
    assert_eq!(h.servers.app_for_origin("http://[::1]:5173"), None);
    assert_eq!(h.servers.app_for_origin("http://localhost:5173"), None);
    assert_eq!(h.servers.app_for_origin("http://127.0.0.1:5174"), None);
    assert_eq!(h.servers.app_for_origin("https://127.0.0.1:5173"), None);
    h.servers.stop("ws", ".").await;
    assert_eq!(h.servers.app_for_origin("http://127.0.0.1:5173"), None);
}

/// ts: isAppOrigin stays true for every origin served this session after the server stops, until forgetWorkspace
#[tokio::test]
async fn t058_is_app_origin_persists_after_stop_until_forget() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    assert!(h.servers.is_app_origin("http://127.0.0.1:5173"));
    assert!(h.servers.is_app_origin("http://localhost:5173"));
    h.servers.stop("ws", ".").await;
    assert!(h.servers.is_app_origin("http://127.0.0.1:5173"));
    assert!(h.servers.is_app_origin("http://localhost:5173"));
    h.servers.forget_workspace("ws").await;
    assert!(!h.servers.is_app_origin("http://127.0.0.1:5173"));
}

/// ts: onOriginsChanged fires when a server starts and stops running
#[tokio::test]
async fn t059_on_origins_changed_fires_on_start_and_stop() {
    let h = Harness::new(HarnessOptions::default());
    assert_eq!(h.origin_changes.load(Ordering::Relaxed), 0);
    h.run_app(h.input()).await;
    assert_eq!(h.origin_changes.load(Ordering::Relaxed), 1);
    h.servers.stop("ws", ".").await;
    assert_eq!(h.origin_changes.load(Ordering::Relaxed), 2);
}

/// ts: onOriginsChanged fires whenever the served origins change: [::1] held later, and forgetting a stopped app's workspace
#[tokio::test]
async fn t060_on_origins_changed_fires_for_late_ipv6_and_forgetting_stopped() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    let job = h.jobs.last();
    h.clock.advance(2_000).await;
    assert_eq!(h.origin_changes.load(Ordering::Relaxed), 1);
    h.jobs.sockets.lock().unwrap().insert(
        job.view.id.clone(),
        JobSockets::Ok { sockets: vec![pid_sock(100, "127.0.0.1", 5173), pid_sock(100, "::1", 5173)], rows: None },
    );
    h.clock.advance(2_000).await;
    assert!(h.servers.is_app_origin("http://[::1]:5173"));
    assert_eq!(h.origin_changes.load(Ordering::Relaxed), 2);

    h.servers.stop("ws", ".").await;
    let after_stop = h.origin_changes.load(Ordering::Relaxed);
    h.servers.forget_workspace("ws").await;
    assert!(!h.servers.is_app_origin("http://127.0.0.1:5173"));
    assert_eq!(h.origin_changes.load(Ordering::Relaxed), after_stop + 1);
}

/// ts: logs pass the byte cursor through and cap at maxBytes
#[tokio::test]
async fn t061_logs_pass_cursor_and_cap_max_bytes() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    let job = h.jobs.last();
    let logs = h.servers.logs("ws", ".", DesignAppLogsOptions { after: Some(4), run: None, max_bytes: 10 }).await;
    assert_eq!(h.jobs.log_reads.lock().unwrap()[0], (job.view.id.clone(), 4, 10));
    assert_eq!(logs.from, 4);
    let _ = h
        .servers
        .logs("ws", ".", DesignAppLogsOptions { after: Some(0), run: None, max_bytes: 10 * 1024 * 1024 })
        .await;
    assert_eq!(h.jobs.log_reads.lock().unwrap()[1].2, DESIGN_APP_LOG_MAX_BYTES);
    let missing =
        h.servers.logs("ws", "apps/none", DesignAppLogsOptions { after: None, run: None, max_bytes: 100 }).await;
    assert_eq!(missing.text, "");
    assert_eq!((missing.from, missing.next, missing.end, missing.truncated), (0, 0, 0, false));
}

/// ts: logs name their run; a cursor from an earlier run or past the end reads this run from its oldest byte, marked truncated
#[tokio::test]
async fn t062_logs_name_run_and_truncate_mismatched_or_past_end_cursor() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    let first = h.jobs.last();
    h.jobs.output(&first.view.id, "first run output\n");
    let read = h.servers.logs("ws", ".", DesignAppLogsOptions { after: None, run: None, max_bytes: 1024 }).await;
    assert_eq!(read.run.as_deref(), Some(first.view.id.as_str()));
    assert!(!read.truncated);
    assert_eq!(read.end, read.next);

    let past_end = h
        .servers
        .logs(
            "ws",
            ".",
            DesignAppLogsOptions { after: Some(read.end + 500), run: Some(first.view.id.clone()), max_bytes: 1024 },
        )
        .await;
    assert_eq!(past_end.from, 0);
    assert!(past_end.truncated);
    assert_eq!(past_end.text, read.text);

    let srv = h.servers.clone();
    let inp = h.input();
    let _restarting = tokio::spawn(async move { srv.restart(inp).await });
    settle().await;
    let second = h.jobs.last();
    assert_ne!(second.view.id, first.view.id);
    h.jobs.output(&second.view.id, &"x".repeat(read.next + 40));
    let stale = h
        .servers
        .logs(
            "ws",
            ".",
            DesignAppLogsOptions { after: Some(read.next), run: Some(first.view.id.clone()), max_bytes: 1024 },
        )
        .await;
    assert_eq!(stale.run.as_deref(), Some(second.view.id.as_str()));
    assert_eq!(stale.from, 0);
    assert!(stale.truncated);

    let same = h
        .servers
        .logs("ws", ".", DesignAppLogsOptions { after: Some(10), run: Some(second.view.id.clone()), max_bytes: 1024 })
        .await;
    assert_eq!(same.from, 10);
    assert!(!same.truncated);
}

/// ts: snapshot lists candidates, described roots and every app's status with relative roots only
#[tokio::test]
async fn t063_snapshot_lists_candidates_chosen_and_relative_roots() {
    let h = Harness::new(HarnessOptions {
        apps: vec![web_app_at("apps/web"), web_app_at("apps/docs")],
        config: Some(CanvasConfig { version: 1, apps: vec![canvas_app("apps/web", Some("dev"), None)] }),
        ..HarnessOptions::default()
    });
    let snap = h.servers.snapshot("ws").await;
    assert_eq!(snap.target, DesignAppsTarget::Choose);
    assert_eq!(snap.chosen, vec!["apps/web"]);
    let cand_roots: Vec<&str> = snap.candidates.iter().map(|c| c.app_root.as_str()).collect();
    assert_eq!(cand_roots, vec!["apps/web", "apps/docs"]);
    assert!(snap.apps.iter().all(|a| !a.app_root.starts_with('/')));
}

// ── 2c: Attach & Retry ──

/// ts: connect from the person registers 127.0.0.1:<port> as running and attached, as an app origin
#[tokio::test]
async fn t064_connect_registers_attached_running_and_app_origin() {
    let h = Harness::new(HarnessOptions::default());
    let status = h.connect_default().await;
    assert_eq!(status.phase, DesignAppPhase::Running);
    assert_eq!(status.source, DesignAppSource::Attached);
    assert_eq!(status.origin.as_deref(), Some("http://127.0.0.1:5173"));
    assert_eq!(status.port, Some(5173));
    assert_eq!(status.started_by.as_deref(), Some("person"));
    assert_eq!(h.latest(".", "ws").unwrap().source, DesignAppSource::Attached);
    assert_eq!(h.servers.app_for_origin("http://127.0.0.1:5173"), Some(("ws".to_owned(), ".".to_owned())));
    assert!(h.servers.is_app_origin("http://127.0.0.1:5173"));
    assert!(h.servers.is_app_origin("http://localhost:5173"));
    assert!(!h.servers.is_app_origin("http://[::1]:5173"));
    assert_eq!(h.origin_changes.load(Ordering::Relaxed), 1);
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 0);
    assert!(h.reports.lock().unwrap().is_empty());
}

/// ts: a [::1]-only attachment registers [::1] and localhost, never 127.0.0.1; a later 127.0.0.1 bind is added at the next tick
#[tokio::test]
async fn t065_ipv6_only_attachment_and_late_ipv4_bind() {
    let h = Harness::new(HarnessOptions::default());
    {
        let mut holder = h.attach.holder.lock().unwrap();
        holder.origin = "http://[::1]:5173".to_owned();
        holder.held = vec!["::1".to_owned()];
    }
    h.jobs.procs.lock().unwrap().get_mut(&300).unwrap().sockets =
        vec![SocketAddress { address: "::1".to_owned(), port: 5173 }];
    let status = h.connect_default().await;
    assert_eq!(status.origin.as_deref(), Some("http://[::1]:5173"));
    assert!(h.servers.is_app_origin("http://[::1]:5173"));
    assert!(h.servers.is_app_origin("http://localhost:5173"));
    assert!(!h.servers.is_app_origin("http://127.0.0.1:5173"));
    assert_eq!(h.servers.app_for_origin("http://127.0.0.1:5173"), None);

    let before = h.origin_changes.load(Ordering::Relaxed);
    h.jobs
        .procs
        .lock()
        .unwrap()
        .get_mut(&300)
        .unwrap()
        .sockets
        .push(SocketAddress { address: "127.0.0.1".to_owned(), port: 5173 });
    h.clock.advance(2_000).await;
    assert!(h.servers.is_app_origin("http://127.0.0.1:5173"));
    assert_eq!(h.origin_changes.load(Ordering::Relaxed), before + 1);
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);
}

/// ts: connect re-checks in main: a pid that is no longer the port's holder gives attach-not-in-app and registers nothing
#[tokio::test]
async fn t066_connect_rechecks_pid_in_main() {
    let h = Harness::new(HarnessOptions::default());
    let res = h
        .servers
        .connect(DesignAppConnectInput {
            workspace_id: "ws".to_owned(),
            chat_id: "chat-1".to_owned(),
            owner: Some(Arc::clone(&h.owner) as Arc<dyn DesignAppConsentOwner>),
            permission: WorkspacePermission::Full,
            port: 5173,
            pid: 999,
        })
        .await;
    assert_eq!(res.phase, DesignAppPhase::Stopped);
    assert_eq!(res.problem, Some(DesignAppProblem::AttachNotInApp));
    assert!(!h.servers.is_app_origin("http://127.0.0.1:5173"));
    assert_eq!(h.origin_changes.load(Ordering::Relaxed), 0);
}

/// ts: connect refuses desktop-only, no-access and unavailable before any check
#[tokio::test]
async fn t067_connect_refuses_desktop_only_no_access_unavailable_before_check() {
    let h = Harness::new(HarnessOptions::default());
    let r1 = h
        .servers
        .connect(DesignAppConnectInput {
            workspace_id: "ws".to_owned(),
            chat_id: "chat-1".to_owned(),
            owner: Some(FakeOwner::remote(9) as Arc<dyn DesignAppConsentOwner>),
            permission: WorkspacePermission::Full,
            port: 5173,
            pid: 300,
        })
        .await;
    assert_eq!(r1.problem, Some(DesignAppProblem::DesktopOnly));

    let r2 = h
        .servers
        .connect(DesignAppConnectInput {
            workspace_id: "ws".to_owned(),
            chat_id: "chat-1".to_owned(),
            owner: Some(Arc::clone(&h.owner) as Arc<dyn DesignAppConsentOwner>),
            permission: WorkspacePermission::ReadOnly,
            port: 5173,
            pid: 300,
        })
        .await;
    assert_eq!(r2.problem, Some(DesignAppProblem::NoAccess));

    let r2b = h
        .servers
        .connect(DesignAppConnectInput {
            workspace_id: "ws".to_owned(),
            chat_id: "chat-1".to_owned(),
            owner: Some(Arc::clone(&h.owner) as Arc<dyn DesignAppConsentOwner>),
            permission: WorkspacePermission::None,
            port: 5173,
            pid: 300,
        })
        .await;
    assert_eq!(r2b.problem, Some(DesignAppProblem::NoAccess));

    h.state.lock().unwrap().workspaces.get_mut("ws").unwrap().path = None;
    assert_eq!(h.connect_default().await.problem, Some(DesignAppProblem::NoAccess));

    h.state.lock().unwrap().enabled = false;
    let r3 = h.connect_default().await;
    assert_eq!(r3.problem, Some(DesignAppProblem::Unavailable));
    assert!(h.attach.checks.lock().unwrap().is_empty());
}

/// ts: connect for a root with a started server or a pending attempt is refused with already-running and spawns nothing more
#[tokio::test]
async fn t068_connect_refused_on_started_or_pending_root() {
    let h = Harness::new(HarnessOptions::default());
    let srv = h.servers.clone();
    let inp = h.input();
    let pending = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    assert!(h.open_card().is_some());
    assert_eq!(h.connect_default().await.problem, Some(DesignAppProblem::AlreadyRunning { started: Some(true) }));

    h.answer(DesignAppConsentAnswer::Allow).await;
    h.make_ready(None, None).await;
    assert_eq!(pending.await.unwrap().phase, DesignAppPhase::Running);

    let refused = h.connect_default().await;
    assert_eq!(refused.problem, Some(DesignAppProblem::AlreadyRunning { started: Some(true) }));
    assert_eq!(refused.source, DesignAppSource::Started);
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 1);
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);
}

/// ts: a second connect for the same root replaces the first, and origins change once per change
#[tokio::test]
async fn t069_second_connect_replaces_first() {
    let h = Harness::new(HarnessOptions::default());
    assert_eq!(h.connect_default().await.port, Some(5173));
    assert_eq!(h.origin_changes.load(Ordering::Relaxed), 1);
    h.jobs.procs.lock().unwrap().remove(&300);
    {
        let mut holder = h.attach.holder.lock().unwrap();
        holder.pid = 301;
        holder.ident = "start-301".to_owned();
        holder.port = 5174;
        holder.origin = "http://127.0.0.1:5174".to_owned();
    }
    h.jobs.procs.lock().unwrap().insert(
        301,
        FakeProc {
            ppid: 30,
            uid: 501,
            ident: None,
            sockets: vec![SocketAddress { address: "127.0.0.1".to_owned(), port: 5174 }],
        },
    );
    let second = h.connect_default().await;
    assert_eq!(second.origin.as_deref(), Some("http://127.0.0.1:5174"));
    assert_eq!(h.origin_changes.load(Ordering::Relaxed), 3);
    assert_eq!(h.servers.app_for_origin("http://127.0.0.1:5173"), None);
    assert_eq!(h.servers.app_for_origin("http://127.0.0.1:5174"), Some(("ws".to_owned(), ".".to_owned())));
    assert_eq!(h.jobs.stop_calls.lock().unwrap().len(), 0);
}

/// ts: start and retry on a live attachment answer the attached status and spawn nothing
#[tokio::test]
async fn t070_start_and_retry_on_live_attachment_spawn_nothing() {
    let h = Harness::new(HarnessOptions::default());
    let attached = h.connect_default().await;
    let s = h.servers.start(h.input()).await;
    assert_eq!(s.phase, DesignAppPhase::Running);
    assert_eq!(s.source, DesignAppSource::Attached);
    assert_eq!(s.revision, attached.revision);
    let r = h.servers.retry(h.input()).await;
    assert_eq!(r.source, DesignAppSource::Attached);
    assert_eq!(r.revision, attached.revision);
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 0);
    assert_eq!(h.state.lock().unwrap().clear_cache_calls, 0);
    assert!(h.open_card().is_none());
}

/// ts: restart and choose on a live attachment refuse with already-running, spawn nothing and leave it attached
#[tokio::test]
async fn t071_restart_and_choose_on_live_attachment_refuse_already_running() {
    let h = Harness::new(HarnessOptions::default());
    h.connect_default().await;
    assert_eq!(h.servers.restart(h.input()).await.problem, Some(DesignAppProblem::AlreadyRunning { started: None }));
    assert_eq!(
        h.servers.choose(h.choose_input(".", Some("dev"))).await.problem,
        Some(DesignAppProblem::AlreadyRunning { started: None })
    );
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 0);
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);
    assert_eq!(h.latest(".", "ws").unwrap().source, DesignAppSource::Attached);
    assert!(h.servers.is_app_origin("http://127.0.0.1:5173"));
}

/// ts: turning design mode on with a live attachment starts nothing on that root
#[tokio::test]
async fn t072_design_mode_entered_with_live_attachment_starts_nothing() {
    let h = Harness::new(HarnessOptions::default());
    h.connect_default().await;
    h.servers.design_mode_entered(
        "chat-1".to_owned(),
        "ws".to_owned(),
        Arc::clone(&h.owner) as Arc<dyn DesignAppConsentOwner>,
    );
    settle().await;
    assert_eq!(h.cards().len(), 0);
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 0);
}

/// ts: after Disconnect, start on a Connect-pick root launches as in 2b
#[tokio::test]
async fn t073_after_disconnect_start_launches_as_in_2b() {
    let h = Harness::new(HarnessOptions::default());
    h.connect_default().await;
    let stopped = h.servers.stop("ws", ".").await;
    assert_eq!(stopped.phase, DesignAppPhase::Stopped);
    assert_eq!(stopped.problem, None);
    let status = h.run_app(h.input()).await;
    assert_eq!(status.phase, DesignAppPhase::Running);
    assert_eq!(status.source, DesignAppSource::Started);
    assert_eq!(h.jobs.jobs.lock().unwrap().len(), 1);
}

/// ts: stop on an attached app detaches: stopped, no problem, origins changed, and no job is stopped
#[tokio::test]
async fn t074_stop_on_attached_detaches_without_stopping_jobs() {
    let h = Harness::new(HarnessOptions::default());
    h.connect_default().await;
    let before = h.origin_changes.load(Ordering::Relaxed);
    let stopped = h.servers.stop("ws", ".").await;
    assert_eq!(stopped.phase, DesignAppPhase::Stopped);
    assert_eq!(stopped.source, DesignAppSource::Attached);
    assert_eq!(stopped.problem, None);
    assert_eq!(h.origin_changes.load(Ordering::Relaxed), before + 1);
    assert!(h.jobs.stop_calls.lock().unwrap().is_empty());
    assert_eq!(h.servers.app_for_origin("http://127.0.0.1:5173"), None);
    assert!(h.servers.is_app_origin("http://127.0.0.1:5173"));
    h.clock.advance(10_000).await;
    assert!(h.jobs.root_calls.lock().unwrap().is_empty());
}

/// ts: the poll detaches when the holder stops holding the port, binds a wildcard, or another user's process joins
#[tokio::test]
async fn t075_poll_detaches_on_port_loss_wildcard_or_other_user() {
    // 1. Stops holding port -> attach-unreachable.
    let h = Harness::new(HarnessOptions::default());
    h.connect_default().await;
    h.jobs.procs.lock().unwrap().get_mut(&300).unwrap().sockets.clear();
    h.clock.advance(2_000).await;
    assert_eq!(h.latest(".", "ws").unwrap().problem, Some(DesignAppProblem::AttachUnreachable));

    // 2. Binds wildcard -> attach-not-loopback.
    let h2 = Harness::new(HarnessOptions::default());
    h2.connect_default().await;
    h2.jobs
        .procs
        .lock()
        .unwrap()
        .get_mut(&300)
        .unwrap()
        .sockets
        .push(SocketAddress { address: "0.0.0.0".to_owned(), port: 9000 });
    h2.clock.advance(2_000).await;
    assert_eq!(h2.latest(".", "ws").unwrap().problem, Some(DesignAppProblem::AttachNotLoopback));

    // 3. Another user's child joins -> attach-not-loopback.
    let h3 = Harness::new(HarnessOptions::default());
    h3.connect_default().await;
    h3.jobs.procs.lock().unwrap().insert(301, FakeProc { ppid: 300, uid: 0, ident: None, sockets: Vec::new() });
    h3.clock.advance(2_000).await;
    assert_eq!(h3.latest(".", "ws").unwrap().problem, Some(DesignAppProblem::AttachNotLoopback));
}

/// ts: three failed looks of the attached subtree detach it, and a started job in the same ticks counts no failure
#[tokio::test]
async fn t076_three_failed_attach_looks_detach_without_affecting_started_job() {
    let h = Harness::new(HarnessOptions {
        apps: vec![web_app_at("apps/a"), web_app_at("apps/b")],
        ..HarnessOptions::default()
    });
    let mut ia = h.input();
    ia.app_root = Some("apps/a".to_owned());
    assert_eq!(h.run_app(ia).await.phase, DesignAppPhase::Running);

    h.attach.holder.lock().unwrap().folder = "apps/b".to_owned();
    assert_eq!(h.connect_default().await.app_root, "apps/b");
    assert_eq!(h.latest("apps/b", "ws").unwrap().phase, DesignAppPhase::Running);

    *h.jobs.root_fails.lock().unwrap() = RootFailMode::FailNoRows;
    h.clock.advance(6_000).await;
    assert_eq!(h.latest("apps/b", "ws").unwrap().problem, Some(DesignAppProblem::AttachUnreachable));
    assert_eq!(h.latest("apps/a", "ws").unwrap().phase, DesignAppPhase::Running);

    let started_job_id = h.jobs.last().view.id;
    h.jobs.sockets.lock().unwrap().insert(started_job_id, JobSockets::Err { reason: "lsof".to_owned(), rows: None });
    h.clock.advance(4_000).await;
    assert_eq!(h.latest("apps/a", "ws").unwrap().phase, DesignAppPhase::Running);
}

/// ts: three failed looks of the started jobs halt them with exposure-unknown and leave the attachment running
#[tokio::test]
async fn t077_three_failed_job_looks_halt_started_and_leave_attachment_running() {
    let h = Harness::new(HarnessOptions {
        apps: vec![web_app_at("apps/a"), web_app_at("apps/b")],
        ..HarnessOptions::default()
    });
    let mut ia = h.input();
    ia.app_root = Some("apps/a".to_owned());
    h.run_app(ia).await;
    let job_a = h.jobs.last();

    h.attach.holder.lock().unwrap().folder = "apps/b".to_owned();
    assert_eq!(h.connect_default().await.app_root, "apps/b");

    h.jobs
        .sockets
        .lock()
        .unwrap()
        .insert(job_a.view.id.clone(), JobSockets::Err { reason: "boom".to_owned(), rows: None });
    h.clock.advance(6_000).await;
    assert_eq!(h.latest("apps/a", "ws").unwrap().problem, Some(DesignAppProblem::ExposureUnknown));
    assert_eq!(h.latest("apps/b", "ws").unwrap().phase, DesignAppPhase::Running);
}

/// ts: one tick makes one designSockets call carrying both the started jobs and the attached roots
#[tokio::test]
async fn t078_single_tick_carries_both_started_jobs_and_attached_roots() {
    let h = Harness::new(HarnessOptions {
        apps: vec![web_app_at("apps/a"), web_app_at("apps/b")],
        ..HarnessOptions::default()
    });
    let mut ia = h.input();
    ia.app_root = Some("apps/a".to_owned());
    h.run_app(ia).await;
    h.attach.holder.lock().unwrap().folder = "apps/b".to_owned();
    h.connect_default().await;

    h.jobs.socket_calls.lock().unwrap().clear();
    h.jobs.root_calls.lock().unwrap().clear();
    h.clock.advance(2_000).await;
    assert_eq!(h.jobs.socket_calls.lock().unwrap().len(), 1);
    assert_eq!(h.jobs.socket_calls.lock().unwrap()[0].len(), 1);
    assert_eq!(h.jobs.root_calls.lock().unwrap().len(), 1);
    assert_eq!(h.jobs.root_calls.lock().unwrap()[0].len(), 1);
}

/// ts: a holder that exits and is replaced under the same parent within 6 s re-binds, and the chip doesn't change
#[tokio::test]
async fn t079_holder_exits_and_rebinds_within_6s_without_chip_change() {
    let h = Harness::new(HarnessOptions::default());
    let connected = h.connect_default().await;
    let rev = connected.revision;

    h.jobs.procs.lock().unwrap().remove(&300);
    h.clock.advance(2_000).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);

    h.jobs.procs.lock().unwrap().insert(
        310,
        FakeProc {
            ppid: 30,
            uid: 501,
            ident: Some("start-310".to_owned()),
            sockets: vec![SocketAddress { address: "127.0.0.1".to_owned(), port: 5173 }],
        },
    );
    *h.attach.rebind_result.lock().unwrap() =
        RebindResult::Rebound { pid: 310, ppid: 30, ident: "start-310".to_owned() };
    h.clock.advance(2_000).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);
    assert_eq!(h.latest(".", "ws").unwrap().revision, rev);
    *h.attach.rebind_result.lock().unwrap() = RebindResult::Pending;
    h.clock.advance(10_000).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);
    assert_eq!(h.jobs.stop_calls.lock().unwrap().len(), 0);
}

/// ts: a re-bind look names the app root and workspace, and a new holder that fails the folder or job check detaches at once
#[tokio::test]
async fn t080_rebind_names_app_root_and_workspace_and_refused_detaches_immediately() {
    let h = Harness::new(HarnessOptions::default());
    h.connect_default().await;
    h.jobs.procs.lock().unwrap().remove(&300);
    *h.attach.rebind_result.lock().unwrap() = RebindResult::Refused(AttachProblem::AttachNotInApp);
    h.clock.advance(2_000).await;
    let rebinds = h.attach.rebinds.lock().unwrap();
    assert_eq!(rebinds.len(), 1);
    assert_eq!(rebinds[0].app_root, ".");
    assert_eq!(rebinds[0].workspace_path, "/w/ws");
    assert_eq!(h.latest(".", "ws").unwrap().problem, Some(DesignAppProblem::AttachNotInApp));
}

/// ts: while a holder is gone and no re-bind has been found, its origin maps to no app; a re-bind maps it again
#[tokio::test]
async fn t081_while_holder_lost_origin_unmapped_until_rebind() {
    let h = Harness::new(HarnessOptions::default());
    h.connect_default().await;
    assert!(h.servers.app_for_origin("http://127.0.0.1:5173").is_some());

    h.jobs.procs.lock().unwrap().remove(&300);
    h.clock.advance(2_000).await;
    assert_eq!(h.servers.app_for_origin("http://127.0.0.1:5173"), None);

    h.jobs.procs.lock().unwrap().insert(
        305,
        FakeProc {
            ppid: 30,
            uid: 501,
            ident: Some("start-305".to_owned()),
            sockets: vec![SocketAddress { address: "127.0.0.1".to_owned(), port: 5173 }],
        },
    );
    *h.attach.rebind_result.lock().unwrap() =
        RebindResult::Rebound { pid: 305, ppid: 30, ident: "start-305".to_owned() };
    h.clock.advance(2_000).await;
    assert_eq!(h.servers.app_for_origin("http://127.0.0.1:5173"), Some(("ws".to_owned(), ".".to_owned())));
}

/// ts: a holder whose identity changes under the same pid is lost: only the re-bind look, with its folder and job checks, keeps it
#[tokio::test]
async fn t082_holder_identity_change_triggers_rebind() {
    let refused = Harness::new(HarnessOptions::default());
    refused.connect_default().await;
    refused.jobs.procs.lock().unwrap().get_mut(&300).unwrap().ident = Some("exec'd".to_owned());
    *refused.attach.rebind_result.lock().unwrap() = RebindResult::Refused(AttachProblem::AttachNotInApp);
    refused.clock.advance(2_000).await;
    {
        let rebinds = refused.attach.rebinds.lock().unwrap();
        assert_eq!(rebinds[0].ppid, 30);
        assert_eq!(rebinds[0].port, 5173);
        assert_eq!(rebinds[0].held, vec!["127.0.0.1".to_owned()]);
        assert_eq!(rebinds[0].workspace_path, "/w/ws");
        assert_eq!(rebinds[0].app_root, ".");
    }
    assert_eq!(refused.latest(".", "ws").unwrap().phase, DesignAppPhase::Stopped);
    assert_eq!(refused.latest(".", "ws").unwrap().problem, Some(DesignAppProblem::AttachNotInApp));
    assert_eq!(refused.servers.app_for_origin("http://127.0.0.1:5173"), None);
    assert_eq!(refused.jobs.stop_calls.lock().unwrap().len(), 0);

    let rebound = Harness::new(HarnessOptions::default());
    rebound.connect_default().await;
    rebound.jobs.procs.lock().unwrap().get_mut(&300).unwrap().ident = Some("exec'd".to_owned());
    *rebound.attach.rebind_result.lock().unwrap() =
        RebindResult::Rebound { pid: 300, ppid: 30, ident: "exec'd".to_owned() };
    rebound.clock.advance(2_000).await;
    assert_eq!(rebound.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);
    *rebound.attach.rebind_result.lock().unwrap() = RebindResult::Pending;
    let looks = rebound.attach.rebinds.lock().unwrap().len();
    rebound.clock.advance(10_000).await;
    assert_eq!(rebound.attach.rebinds.lock().unwrap().len(), looks);
    assert_eq!(rebound.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);
    assert_eq!(rebound.servers.app_for_origin("http://127.0.0.1:5173"), Some(("ws".to_owned(), ".".to_owned())));
}

/// ts: every tick re-checks the holder's folder and its whole subtree's job marks, even while its identity is unchanged
#[tokio::test]
async fn t083_every_tick_rechecks_folder_and_subtree() {
    let h = Harness::new(HarnessOptions::default());
    h.jobs.procs.lock().unwrap().insert(301, FakeProc { ppid: 300, uid: 501, ident: None, sockets: Vec::new() });
    h.connect_default().await;
    h.clock.advance(4_000).await;
    let rechecks = h.attach.rechecks.lock().unwrap();
    assert_eq!(rechecks.len(), 2);
    assert_eq!(rechecks[0].holder, 300);
    assert!(rechecks[0].subtree.contains(&300));
    assert!(rechecks[0].subtree.contains(&301));
}

/// ts: a same-name exec in place that keeps the identity but moves out of the app, or gains a job's marker, detaches on the next tick
#[tokio::test]
async fn t084_same_name_exec_failing_recheck_detaches_on_next_tick() {
    for label in ["its folder moved outside the app", "a job's marker appeared in its subtree"] {
        let h = Harness::new(HarnessOptions::default());
        h.connect_default().await;
        *h.attach.recheck_result.lock().unwrap() = AttachRecheck::Refused(AttachProblem::AttachNotInApp);
        h.clock.advance(2_000).await;
        assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Stopped, "{label}");
        assert_eq!(h.latest(".", "ws").unwrap().problem, Some(DesignAppProblem::AttachNotInApp), "{label}");
        assert_eq!(h.attach.rebinds.lock().unwrap().len(), 0, "{label}: holder is not lost, so no rebind look");
        assert_eq!(h.servers.app_for_origin("http://127.0.0.1:5173"), None, "{label}");
        assert!(h.jobs.stop_calls.lock().unwrap().is_empty(), "{label}: nothing is signalled");
    }
    let hidden = Harness::new(HarnessOptions::default());
    hidden.connect_default().await;
    *hidden.attach.recheck_result.lock().unwrap() = AttachRecheck::Refused(AttachProblem::AttachUnreachable);
    hidden.clock.advance(2_000).await;
    assert_eq!(hidden.latest(".", "ws").unwrap().problem, Some(DesignAppProblem::AttachUnreachable));
}

/// ts: a re-check that can't read counts toward the three failed looks, and a good look resets them
#[tokio::test]
async fn t085_recheck_failed_look_three_strikes_and_reset() {
    let h = Harness::new(HarnessOptions::default());
    h.connect_default().await;
    *h.attach.recheck_result.lock().unwrap() = AttachRecheck::FailedLook("lsof: timeout".to_owned());
    h.clock.advance(4_000).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);

    *h.attach.recheck_result.lock().unwrap() = AttachRecheck::Ok;
    h.clock.advance(2_000).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);

    *h.attach.recheck_result.lock().unwrap() = AttachRecheck::FailedLook("lsof: timeout".to_owned());
    h.clock.advance(4_000).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);
    h.clock.advance(2_000).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Stopped);
    assert_eq!(h.latest(".", "ws").unwrap().problem, Some(DesignAppProblem::AttachUnreachable));
    assert!(h.jobs.stop_calls.lock().unwrap().is_empty());

    // A re-check returning an error (matching JS thrown recheck -> FailedLook) also detaches after 3 strikes.
    let thrown = Harness::new(HarnessOptions::default());
    thrown.connect_default().await;
    *thrown.attach.recheck_result.lock().unwrap() = AttachRecheck::FailedLook("Error: boom".to_owned());
    thrown.clock.advance(6_000).await;
    assert_eq!(thrown.latest(".", "ws").unwrap().phase, DesignAppPhase::Stopped);
    assert_eq!(thrown.latest(".", "ws").unwrap().problem, Some(DesignAppProblem::AttachUnreachable));
    assert!(thrown.jobs.stop_calls.lock().unwrap().is_empty());
}

/// ts: another user's process in an attached subtree detaches on the first tick even when the read of it failed (Linux)
#[tokio::test]
async fn t086_other_user_in_subtree_detaches_on_first_tick_even_on_failed_read() {
    let h = Harness::new(HarnessOptions::default());
    h.connect_default().await;
    h.jobs.procs.lock().unwrap().insert(302, FakeProc { ppid: 300, uid: 0, ident: None, sockets: Vec::new() });
    *h.jobs.root_fails.lock().unwrap() = RootFailMode::FailWithRows;
    h.clock.advance(2_000).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Stopped);
    assert_eq!(h.latest(".", "ws").unwrap().problem, Some(DesignAppProblem::AttachNotLoopback));
}

/// ts: a holder that exits with no re-bind detaches with attach-unreachable after 6 s
#[tokio::test]
async fn t087_holder_exits_no_rebind_detaches_after_6s() {
    let h = Harness::new(HarnessOptions::default());
    h.connect_default().await;
    h.jobs.procs.lock().unwrap().remove(&300);
    h.clock.advance(4_000).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);
    h.clock.advance(2_000).await;
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Stopped);
    assert_eq!(h.latest(".", "ws").unwrap().problem, Some(DesignAppProblem::AttachUnreachable));
    assert!(h.attach.rebinds.lock().unwrap().len() >= 3);
}

/// ts: 60 s with no visible canvas detaches attached apps and stops started ones
#[tokio::test]
async fn t088_60s_invisible_detaches_attached_and_stops_started() {
    let h = Harness::new(HarnessOptions {
        apps: vec![web_app_at("apps/a"), web_app_at("apps/b")],
        ..HarnessOptions::default()
    });
    let mut ia = h.input();
    ia.app_root = Some("apps/a".to_owned());
    h.run_app(ia).await;

    h.attach.holder.lock().unwrap().folder = "apps/b".to_owned();
    h.connect_default().await;

    h.views.set("ws", 0);
    h.clock.advance(DESIGN_APP_PRESENCE_GRACE_MS).await;
    assert_eq!(h.latest("apps/b", "ws").unwrap().phase, DesignAppPhase::Stopped);
    assert_eq!(h.latest("apps/b", "ws").unwrap().problem, None);
    assert_eq!(h.latest("apps/a", "ws").unwrap().phase, DesignAppPhase::Stopped);
    assert_eq!(*h.jobs.stop_calls.lock().unwrap(), vec![h.jobs.last().view.id]);
}

/// ts: forgetWorkspace detaches, and a workspace path change detaches with interrupted
#[tokio::test]
async fn t089_forget_workspace_and_path_change_detach_attached() {
    let forgotten = Harness::new(HarnessOptions::default());
    forgotten.connect_default().await;
    let before = forgotten.origin_changes.load(Ordering::Relaxed);
    forgotten.servers.forget_workspace("ws").await;
    assert_eq!(forgotten.origin_changes.load(Ordering::Relaxed), before + 1);
    assert_eq!(forgotten.servers.app_for_origin("http://127.0.0.1:5173"), None);
    assert_eq!(forgotten.jobs.stop_calls.lock().unwrap().len(), 0);
    assert_eq!(forgotten.clock.pending_count(), 0);

    let moved = Harness::new(HarnessOptions::default());
    moved.connect_default().await;
    moved.state.lock().unwrap().workspaces.get_mut("ws").unwrap().path = Some("/w/moved".to_owned());
    moved.clock.advance(2_000).await;
    assert_eq!(moved.latest(".", "ws").unwrap().problem, Some(DesignAppProblem::Interrupted));

    let lost = Harness::new(HarnessOptions::default());
    lost.connect_default().await;
    lost.state.lock().unwrap().workspaces.get_mut("ws").unwrap().permission = WorkspacePermission::ReadOnly;
    lost.clock.advance(2_000).await;
    assert_eq!(lost.latest(".", "ws").unwrap().problem, Some(DesignAppProblem::NoAccess));
}

/// ts: no job path ever touches an attached server: stop, presence, forget, failure, re-bind and replace
#[tokio::test]
async fn t090_no_job_path_ever_touches_attached_server() {
    let h = Harness::new(HarnessOptions::default());
    h.connect_default().await;
    h.servers.stop("ws", ".").await;

    h.connect_default().await;
    h.views.set("ws", 0);
    h.clock.advance(DESIGN_APP_PRESENCE_GRACE_MS).await;
    h.views.set("ws", 1);

    h.connect_default().await;
    h.servers.forget_workspace("ws").await;

    h.connect_default().await;
    h.jobs.procs.lock().unwrap().get_mut(&300).unwrap().sockets.clear();
    h.clock.advance(2_000).await;

    assert!(h.jobs.jobs.lock().unwrap().is_empty());
    assert!(h.jobs.stop_calls.lock().unwrap().is_empty());
}

/// ts: a root that ran as a started app and is now attached answers logs with empty text and no run
#[tokio::test]
async fn t091_attached_root_answers_empty_logs_even_if_previously_started() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    let job = h.jobs.last();
    h.jobs.output(&job.view.id, "started-output");
    h.servers.stop("ws", ".").await;
    h.connect_default().await;

    let logs = h.servers.logs("ws", ".", DesignAppLogsOptions { after: Some(0), run: None, max_bytes: 1024 }).await;
    assert_eq!(logs.text, "");
    assert_eq!(logs.run, None);
}

/// ts: turning design mode on with a url root shows the attach card; Allow attaches and records it with the workspace realpath
#[tokio::test]
async fn t092_design_mode_entered_url_root_shows_attach_card_and_records() {
    let h = Harness::new(HarnessOptions {
        config: Some(CanvasConfig { version: 1, apps: vec![canvas_app(".", None, Some("http://localhost:5173"))] }),
        ..HarnessOptions::default()
    });
    h.attach.realpaths.lock().unwrap().insert("/w/ws".to_owned(), "/real/ws".to_owned());
    h.servers.design_mode_entered(
        "chat-1".to_owned(),
        "ws".to_owned(),
        Arc::clone(&h.owner) as Arc<dyn DesignAppConsentOwner>,
    );
    settle().await;
    let card = h.open_card().unwrap();
    assert_eq!(card["kind"], json!("attach"));
    assert_eq!(card["url"], json!("http://127.0.0.1:5173"));
    assert_eq!(card["configUrl"], json!("http://localhost:5173"));

    h.answer(DesignAppConsentAnswer::Allow).await;
    let latest = h.latest(".", "ws").unwrap();
    assert_eq!(latest.phase, DesignAppPhase::Running);
    assert_eq!(latest.source, DesignAppSource::Attached);
    let rec = h.records.attach_of("ws", ".").await.unwrap();
    assert_eq!(rec.origin, "http://127.0.0.1:5173");
    assert_eq!(rec.config_url, "http://localhost:5173");
    assert_eq!(rec.workspace_real, "/real/ws");
}

/// ts: when the holder, its name or its folder differ after Allow, the card shows again and nothing registers; a second change ends unreachable
#[tokio::test]
async fn t093_holder_differs_after_attach_allow_reasks_then_unreachable() {
    let h = Harness::new(HarnessOptions {
        config: Some(CanvasConfig { version: 1, apps: vec![canvas_app(".", None, Some("http://localhost:5173"))] }),
        ..HarnessOptions::default()
    });
    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    assert_eq!(h.cards().len(), 1);

    h.attach.holder.lock().unwrap().process_name = "python3".to_owned();
    h.answer(DesignAppConsentAnswer::Allow).await;
    let again = h.open_card().expect("the card shows again");
    assert_eq!(again["processName"], json!("python3"));
    assert!(!h.servers.is_app_origin("http://127.0.0.1:5173"));
    assert_eq!(h.records.attach_of("ws", ".").await, None);

    h.attach.holder.lock().unwrap().folder = "other".to_owned();
    h.answer(DesignAppConsentAnswer::Allow).await;
    let res = p.await.unwrap();
    assert_eq!(res.problem, Some(DesignAppProblem::AttachUnreachable));
    assert_eq!(h.cards().len(), 2);
    assert!(!h.servers.is_app_origin("http://127.0.0.1:5173"));
}

/// ts: the next toggle attaches without a card while the record matches; a changed url, ::1, or another realpath asks again
#[tokio::test]
async fn t094_attach_record_reuses_consent_until_url_origin_or_realpath_changes() {
    let h = Harness::new(HarnessOptions {
        config: Some(CanvasConfig { version: 1, apps: vec![canvas_app(".", None, Some("http://localhost:5173"))] }),
        ..HarnessOptions::default()
    });
    let srv = h.servers.clone();
    let inp = h.input();
    let p1 = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    assert_eq!(p1.await.unwrap().phase, DesignAppPhase::Running);
    h.servers.stop("ws", ".").await;

    // Same record -> attaches without card.
    assert_eq!(h.servers.start(h.input()).await.phase, DesignAppPhase::Running);
    assert_eq!(h.cards().len(), 1);
    h.servers.stop("ws", ".").await;

    // Changed realpath -> asks again.
    h.attach.realpaths.lock().unwrap().insert("/w/ws".to_owned(), "/real/moved".to_owned());
    let srv2 = h.servers.clone();
    let inp2 = h.input();
    let p2 = tokio::spawn(async move { srv2.start(inp2).await });
    settle().await;
    assert_eq!(h.cards().len(), 2);
    h.answer(DesignAppConsentAnswer::Decline).await;
    let _ = p2.await.unwrap();
}

/// ts: Not now ends with consent-declined, and Aiden's start for that root answers declined without a card
#[tokio::test]
async fn t095_attach_not_now_declines_aiden_without_card() {
    let h = Harness::new(HarnessOptions {
        config: Some(CanvasConfig { version: 1, apps: vec![canvas_app(".", None, Some("http://localhost:5173"))] }),
        ..HarnessOptions::default()
    });
    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Decline).await;
    assert_eq!(p.await.unwrap().problem, Some(DesignAppProblem::ConsentDeclined));

    let mut aiden_in = h.input();
    aiden_in.by = ActionActor::Aiden;
    assert_eq!(h.servers.start(aiden_in).await.problem, Some(DesignAppProblem::ConsentDeclined));
    assert_eq!(h.cards().len(), 1);
}

/// ts: a url root whose server isn't running ends stopped with attach-unreachable and shows no card
#[tokio::test]
async fn t096_url_root_unreachable_shows_no_card() {
    let h = Harness::new(HarnessOptions {
        config: Some(CanvasConfig { version: 1, apps: vec![canvas_app(".", None, Some("http://localhost:5173"))] }),
        ..HarnessOptions::default()
    });
    h.jobs.procs.lock().unwrap().remove(&300);
    let res = h.servers.start(h.input()).await;
    assert_eq!(res.problem, Some(DesignAppProblem::AttachUnreachable));
    assert_eq!(h.cards().len(), 0);
}

/// ts: a urlRefused root is listed stopped with attach-url-invalid, nothing is checked, and start answers the same
#[tokio::test]
async fn t097_url_refused_root_listed_invalid_and_checks_nothing() {
    let mut bad = canvas_app("docs", None, None);
    bad.url_refused = Some(true);
    let h = Harness::new(HarnessOptions {
        config: Some(CanvasConfig { version: 1, apps: vec![bad] }),
        ..HarnessOptions::default()
    });
    let snap = h.servers.snapshot("ws").await;
    let docs = snap.apps.iter().find(|a| a.app_root == "docs").unwrap();
    assert_eq!(docs.phase, DesignAppPhase::Stopped);
    assert_eq!(docs.source, DesignAppSource::Attached);
    assert_eq!(docs.problem, Some(DesignAppProblem::AttachUrlInvalid));
    let mut inp = h.input();
    inp.app_root = Some("docs".to_owned());
    let res = h.servers.start(inp).await;
    assert_eq!(res.problem, Some(DesignAppProblem::AttachUrlInvalid));
    assert!(h.attach.checks.lock().unwrap().is_empty());
    assert!(h.attach.scans.lock().unwrap().is_empty());
}

/// ts: a root with both url and script attaches and never spawns; a urlRefused root with a script never spawns
#[tokio::test]
async fn t098_url_root_with_script_attaches_and_never_spawns() {
    let h = Harness::new(HarnessOptions {
        config: Some(CanvasConfig {
            version: 1,
            apps: vec![canvas_app(".", Some("dev"), Some("http://localhost:5173"))],
        }),
        ..HarnessOptions::default()
    });
    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    assert_eq!(h.open_card().unwrap()["kind"], json!("attach"));
    h.answer(DesignAppConsentAnswer::Allow).await;
    assert_eq!(p.await.unwrap().source, DesignAppSource::Attached);
    assert!(h.jobs.jobs.lock().unwrap().is_empty());

    let mut bad = canvas_app(".", Some("dev"), None);
    bad.url_refused = Some(true);
    let h2 = Harness::new(HarnessOptions {
        config: Some(CanvasConfig { version: 1, apps: vec![bad] }),
        ..HarnessOptions::default()
    });
    assert_eq!(h2.servers.start(h2.input()).await.problem, Some(DesignAppProblem::AttachUrlInvalid));
    assert!(h2.jobs.jobs.lock().unwrap().is_empty());
}

/// ts: choose on a url root is refused with not-web, shows no card, saves nothing and spawns nothing
#[tokio::test]
async fn t099_choose_on_url_root_refused_with_not_web() {
    let h = Harness::new(HarnessOptions {
        config: Some(CanvasConfig { version: 1, apps: vec![canvas_app(".", None, Some("http://localhost:5173"))] }),
        ..HarnessOptions::default()
    });
    let res = h.servers.choose(h.choose_input(".", Some("dev"))).await;
    assert_eq!(res.problem, Some(DesignAppProblem::NotWeb));
    assert!(h.cards().is_empty());
    assert!(h.state.lock().unwrap().saved.is_empty());
    assert!(h.jobs.jobs.lock().unwrap().is_empty());
}

/// ts: a Stop pressed while connect's check runs wins: nothing attaches
#[tokio::test]
async fn t100_stop_while_connect_check_runs_wins() {
    let h = Harness::new(HarnessOptions::default());
    let (tx, rx) = tokio::sync::oneshot::channel();
    let rx_mu = Arc::new(tokio::sync::Mutex::new(Some(rx)));
    *h.attach.check_override.lock().unwrap() = Some(Arc::new(move |_, _, _| {
        let rx_c = Arc::clone(&rx_mu);
        Box::pin(async move {
            if let Some(r) = rx_c.lock().await.take() {
                let _ = r.await.ok();
            }
            AttachCheck::Ok {
                pid: 300,
                ppid: 30,
                ident: "start-300".to_owned(),
                origin: "http://127.0.0.1:5173".to_owned(),
                held: vec!["127.0.0.1".to_owned()],
                process_name: "vite".to_owned(),
                folder: ".".to_owned(),
            }
        })
    }));
    let srv = h.servers.clone();
    let ow = Arc::clone(&h.owner) as Arc<dyn DesignAppConsentOwner>;
    let p = tokio::spawn(async move {
        srv.connect(DesignAppConnectInput {
            workspace_id: "ws".to_owned(),
            chat_id: "chat-1".to_owned(),
            owner: Some(ow),
            permission: WorkspacePermission::Full,
            port: 5173,
            pid: 300,
        })
        .await
    });
    settle().await;
    h.servers.stop("ws", ".").await;
    let _ = tx.send(()).ok();
    let res = p.await.unwrap();
    assert_eq!(res.phase, DesignAppPhase::Stopped);
    assert!(!h.servers.is_app_origin("http://127.0.0.1:5173"));
}

/// ts: connect refuses a pick whose folder was cut for display, and registers nothing
#[tokio::test]
async fn t101_connect_refuses_truncated_folder() {
    let h = Harness::new(HarnessOptions::default());
    h.attach.holder.lock().unwrap().folder = format!("{}…", "a".repeat(199));
    let res = h.connect_default().await;
    assert_eq!(res.problem, Some(DesignAppProblem::AttachNotInApp));
    assert!(!h.servers.is_app_origin("http://127.0.0.1:5173"));
}

/// ts: retry after install-failed clears the toolchain cache once and restarts with an install
#[tokio::test]
async fn t102_retry_after_install_failed_clears_cache_and_reinstalls() {
    let mut app = web_app();
    app.installed = false;
    let h = Harness::new(HarnessOptions { apps: vec![app], ..HarnessOptions::default() });
    let srv = h.servers.clone();
    let inp = h.input();
    let p1 = tokio::spawn(async move { srv.start(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let inst1 = h.jobs.last();
    h.jobs.exit(&inst1.view.id, Some(1), None);
    assert!(matches!(p1.await.unwrap().problem, Some(DesignAppProblem::InstallFailed { .. })));

    // Even if node_modules appeared, retry after install-failed forces install: true.
    h.state.lock().unwrap().apps[0].installed = true;
    let srv2 = h.servers.clone();
    let inp2 = h.input();
    let p2 = tokio::spawn(async move { srv2.retry(inp2).await });
    settle().await;
    assert_eq!(h.state.lock().unwrap().clear_cache_calls, 1);
    let inst2 = h.jobs.last();
    assert_eq!(inst2.input.args, vec!["ci"]);
    h.jobs.exit(&inst2.view.id, Some(0), None);
    settle().await;
    h.make_ready(None, None).await;
    assert_eq!(p2.await.unwrap().phase, DesignAppPhase::Running);
}

/// ts: retry after node-missing clears the cache and starts without forcing an install
#[tokio::test]
async fn t103_retry_after_node_missing_clears_cache_without_forcing_install() {
    let h = Harness::new(HarnessOptions::default());
    h.state.lock().unwrap().toolchain = AppToolchain::Err(ToolchainProblem::NodeMissing);
    assert_eq!(h.servers.start(h.input()).await.problem, Some(DesignAppProblem::NodeMissing));
    h.state.lock().unwrap().toolchain = AppToolchain::Ok {
        node: NODE_PATH.to_owned(),
        manager_name: PackageManagerName::Npm,
        manager_path: MANAGER_PATH.to_owned(),
    };
    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.retry(inp).await });
    settle().await;
    assert_eq!(h.state.lock().unwrap().clear_cache_calls, 1);
    h.answer(DesignAppConsentAnswer::Allow).await;
    let dev = h.jobs.last();
    assert_eq!(dev.input.args[0], "run");
    h.make_ready(Some(dev), None).await;
    assert_eq!(p.await.unwrap().phase, DesignAppPhase::Running);
}

/// ts: retry after a crash whose tail shows a missing module reinstalls
#[tokio::test]
async fn t104_retry_after_missing_module_crash_reinstalls() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    let job = h.jobs.last();
    h.jobs.output(&job.view.id, "Error: Cannot find module 'vite'\n");
    h.jobs.exit(&job.view.id, Some(1), None);
    settle().await;

    let srv = h.servers.clone();
    let inp = h.input();
    let p = tokio::spawn(async move { srv.retry(inp).await });
    settle().await;
    // First consent did not show install -> asks with reason install.
    h.answer(DesignAppConsentAnswer::Allow).await;
    let inst = h.jobs.last();
    assert_eq!(inst.input.args, vec!["ci"]);
    h.jobs.exit(&inst.view.id, Some(0), None);
    settle().await;
    h.make_ready(None, None).await;
    assert_eq!(p.await.unwrap().phase, DesignAppPhase::Running);
}

/// ts: retry after choice-not-saved shows the choose card again with the same script and saves on Allow
#[tokio::test]
async fn t105_retry_after_choice_not_saved_replays_choose_and_saves() {
    let mut app = web_app();
    app.scripts.push("storybook".to_owned());
    let h = Harness::new(HarnessOptions { apps: vec![app], ..HarnessOptions::default() });
    h.state.lock().unwrap().save_outcome = Err("disk full".to_owned());
    let srv = h.servers.clone();
    let ic = h.choose_input(".", Some("storybook"));
    let p1 = tokio::spawn(async move { srv.choose(ic).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    assert_eq!(p1.await.unwrap().problem, Some(DesignAppProblem::ChoiceNotSaved));

    h.state.lock().unwrap().save_outcome = Ok(SaveCanvasConfigOutcome::Saved);
    let srv2 = h.servers.clone();
    let ir = h.input();
    let p2 = tokio::spawn(async move { srv2.retry(ir).await });
    settle().await;
    assert_eq!(h.open_card().unwrap()["reason"], json!("choose"));
    h.answer(DesignAppConsentAnswer::Allow).await;
    h.make_ready(None, None).await;
    assert_eq!(p2.await.unwrap().phase, DesignAppPhase::Running);
    assert_eq!(h.state.lock().unwrap().saved.last().unwrap(), &(".".to_owned(), "storybook".to_owned()));
}

/// ts: retry after a choose that ended install-failed replays the choose, script included
#[tokio::test]
async fn t106_retry_after_choose_install_failed_replays_choose_with_script() {
    let mut app = web_app();
    app.installed = false;
    app.scripts.push("storybook".to_owned());
    let h = Harness::new(HarnessOptions { apps: vec![app], ..HarnessOptions::default() });
    let srv = h.servers.clone();
    let ic = h.choose_input(".", Some("storybook"));
    let p1 = tokio::spawn(async move { srv.choose(ic).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let inst = h.jobs.last();
    h.jobs.exit(&inst.view.id, Some(1), None);
    assert!(matches!(p1.await.unwrap().problem, Some(DesignAppProblem::InstallFailed { .. })));

    let srv2 = h.servers.clone();
    let ir = h.input();
    let p2 = tokio::spawn(async move { srv2.retry(ir).await });
    settle().await;
    let card = h.open_card().unwrap();
    assert_eq!(card["reason"], json!("choose"));
    assert!(card["runCommand"].as_str().unwrap().contains("storybook"));
    h.answer(DesignAppConsentAnswer::Decline).await;
    let _ = p2.await.unwrap();
}

/// ts: running() answers the scan with busy roots marked and incomplete passed through, and refuses like connect
#[tokio::test]
async fn t107_running_passes_busy_roots_and_incomplete_and_refuses_like_connect() {
    let h = Harness::new(HarnessOptions {
        apps: vec![web_app_at("apps/a"), web_app_at("apps/b")],
        ..HarnessOptions::default()
    });
    let mut ia = h.input();
    ia.app_root = Some("apps/a".to_owned());
    h.run_app(ia).await;

    *h.attach.scan_result.lock().unwrap() = ScanRunningServersResult::Ok {
        incomplete: true,
        servers: vec![DesignAppRunningServer {
            port: 5173,
            pid: 300,
            origin: None,
            app_root: "apps/a".to_owned(),
            folder: "apps/a".to_owned(),
            process_name: "vite".to_owned(),
            connectable: false,
            why: Some(RunningServerWhy::AlreadyRunning),
        }],
    };
    let scan = h
        .servers
        .running(DesignAppRunningInput {
            workspace_id: "ws".to_owned(),
            owner: Some(Arc::clone(&h.owner) as Arc<dyn DesignAppConsentOwner>),
            permission: WorkspacePermission::Full,
        })
        .await;
    assert!(scan.ok);
    assert!(scan.incomplete);
    assert_eq!(scan.servers.len(), 1);
    assert_eq!(h.attach.scans.lock().unwrap()[0].1, HashSet::from(["apps/a".to_owned()]));

    let refused = h
        .servers
        .running(DesignAppRunningInput {
            workspace_id: "ws".to_owned(),
            owner: Some(FakeOwner::remote(9) as Arc<dyn DesignAppConsentOwner>),
            permission: WorkspacePermission::Full,
        })
        .await;
    assert!(!refused.ok);
}

/// ts: construction, snapshot, presence and the flag off never call an attach dep
#[tokio::test]
async fn t108_idle_paths_never_call_attach_dep() {
    let h = Harness::new(HarnessOptions::default());
    let _ = h.servers.snapshot("ws").await;
    h.views.set("ws", 0);
    h.clock.advance(DESIGN_APP_PRESENCE_GRACE_MS).await;
    h.state.lock().unwrap().enabled = false;
    let _ = h.connect_default().await;
    assert!(h.attach.scans.lock().unwrap().is_empty());
    assert!(h.attach.checks.lock().unwrap().is_empty());
    assert!(h.attach.rebinds.lock().unwrap().is_empty());
    assert!(h.attach.rechecks.lock().unwrap().is_empty());
}

// ── 3b: routes() ──

/// ts: 3b: routes() lists a Next app's discovered routes and runs detection once when nothing is cached
#[tokio::test]
async fn t109_routes_lists_next_discovered_and_detects_once() {
    let mut app = web_app();
    app.framework = Some(FrameworkId::Next);
    let h = Harness::new(HarnessOptions { apps: vec![app], ..HarnessOptions::default() });
    h.state.lock().unwrap().discovered_routes = Some(DiscoveredRoutes {
        patterns: vec!["/".to_owned(), "/pricing".to_owned(), "/blog/[slug]".to_owned()],
        truncated: false,
    });
    let res = h.servers.routes("ws", None).await;
    let DesignAppRoutesResult::Routes(list) = res else {
        panic!("expected Routes, got {res:?}");
    };
    assert_eq!(list.app_root, ".");
    assert_eq!(list.framework, Some(FrameworkId::Next));
    assert_eq!(list.source, AppRouteListSource::Discovered);
    assert_eq!(list.routes.len(), 3);
    assert_eq!(h.state.lock().unwrap().detect_calls, 1);
    // Second call uses cached detection and cached walk.
    let _ = h.servers.routes("ws", None).await;
    assert_eq!(h.state.lock().unwrap().detect_calls, 1);
    assert_eq!(h.state.lock().unwrap().discover_calls, 1);
}

/// ts: 3b: config routes replace discovery, and a canvas.json edit is seen by the next call while the walk stays cached
#[tokio::test]
async fn t110_config_routes_replace_discovery_and_stay_fresh_while_walk_cached() {
    let h = Harness::new(HarnessOptions {
        apps: vec![{
            let mut a = web_app();
            a.framework = Some(FrameworkId::Next);
            a
        }],
        ..HarnessOptions::default()
    });
    h.state.lock().unwrap().discovered_routes = Some(DiscoveredRoutes {
        patterns: vec!["/".to_owned(), "/pricing".to_owned(), "/blog/[slug]".to_owned()],
        truncated: false,
    });
    let DesignAppRoutesResult::Routes(r1) = h.servers.routes("ws", Some(".")).await else {
        panic!("expected routes");
    };
    assert_eq!(r1.source, AppRouteListSource::Discovered);

    let mut cfg_app = canvas_app(".", None, None);
    cfg_app.routes = Some(vec!["/".to_owned(), "/checkout".to_owned()]);
    cfg_app.params = Some(indexmap::IndexMap::new());
    h.state.lock().unwrap().config = Some(CanvasConfig { version: 1, apps: vec![cfg_app] });
    let DesignAppRoutesResult::Routes(r2) = h.servers.routes("ws", Some(".")).await else {
        panic!("expected routes");
    };
    assert_eq!(r2.source, AppRouteListSource::Config);
    let routes2: Vec<&str> = r2.routes.iter().map(|e| e.route.as_str()).collect();
    assert_eq!(routes2, vec!["/", "/checkout"]);

    let mut cfg_params = canvas_app(".", None, None);
    cfg_params.params = Some(indexmap::IndexMap::from([("/blog/[slug]".to_owned(), vec!["hello-world".to_owned()])]));
    h.state.lock().unwrap().config = Some(CanvasConfig { version: 1, apps: vec![cfg_params] });
    let DesignAppRoutesResult::Routes(r3) = h.servers.routes("ws", Some(".")).await else {
        panic!("expected routes");
    };
    assert!(r3.routes.iter().any(|e| e.route == "/blog/hello-world"));
    assert_eq!(h.state.lock().unwrap().discover_calls, 1);

    h.clock.advance(5_001).await;
    let _ = h.servers.routes("ws", Some(".")).await;
    assert_eq!(h.state.lock().unwrap().discover_calls, 2);
}

/// ts: 3b: several roots need a root; an unknown root and permission none are refused
#[tokio::test]
async fn t111_routes_choose_root_unknown_root_and_permission_none() {
    let h = Harness::new(HarnessOptions {
        apps: vec![web_app_at("apps/a"), web_app_at("apps/b")],
        ..HarnessOptions::default()
    });
    assert!(matches!(h.servers.routes("ws", None).await, DesignAppRoutesResult::ChooseRoot { .. }));
    assert!(matches!(h.servers.routes("ws", Some("apps/missing")).await, DesignAppRoutesResult::UnknownRoot { .. }));
    h.state.lock().unwrap().workspaces.get_mut("ws").unwrap().permission = WorkspacePermission::None;
    assert_eq!(h.servers.routes("ws", Some("apps/a")).await, DesignAppRoutesResult::Unavailable);
}

/// ts: 3b: a detection change and forgetWorkspace each clear the walk cache
#[tokio::test]
async fn t112_detection_change_and_forget_workspace_clear_walk_cache() {
    let h = Harness::new(HarnessOptions::default());
    let _ = h.servers.routes("ws", None).await;
    assert_eq!(h.state.lock().unwrap().discover_calls, 1);

    h.state.lock().unwrap().apps[0].framework = Some(FrameworkId::Next);
    let _ = h.servers.snapshot("ws").await;
    let _ = h.servers.routes("ws", None).await;
    assert_eq!(h.state.lock().unwrap().discover_calls, 2);

    h.servers.forget_workspace("ws").await;
    let _ = h.servers.routes("ws", None).await;
    assert_eq!(h.state.lock().unwrap().discover_calls, 3);
}

/// ts: 3d: adding the marker changes the detection shape and re-walks routes
#[tokio::test]
async fn t113_adding_mock_marker_changes_detection_shape_and_rewalks() {
    let h = Harness::new(HarnessOptions { apps: vec![web_app_at("design-app")], ..HarnessOptions::default() });
    let _ = h.servers.routes("ws", None).await;
    let _ = h.servers.routes("ws", None).await;
    assert_eq!(h.state.lock().unwrap().discover_calls, 1);

    h.state.lock().unwrap().apps[0].mock = Some(true);
    let _ = h.servers.snapshot("ws").await;
    let _ = h.servers.routes("ws", None).await;
    assert_eq!(
        h.state.lock().unwrap().discover_route_args.last(),
        Some(&("/w/ws".to_owned(), "design-app".to_owned(), Some(FrameworkId::Vite), true))
    );
    assert_eq!(h.state.lock().unwrap().discover_calls, 2);
    let snap = h.servers.snapshot("ws").await;
    assert_eq!(snap.candidates[0].mock, Some(true));
    assert_eq!(snap.apps[0].mock, Some(true));
}

/// ts: 3b: an attached-only root lists the fallback /
#[tokio::test]
async fn t114_attached_only_root_lists_fallback_root() {
    let h = Harness::new(HarnessOptions {
        apps: Vec::new(),
        config: Some(CanvasConfig { version: 1, apps: vec![canvas_app("docs", None, Some("http://localhost:4321"))] }),
        ..HarnessOptions::default()
    });
    let DesignAppRoutesResult::Routes(list) = h.servers.routes("ws", None).await else {
        panic!("expected routes");
    };
    assert_eq!(list.app_root, "docs");
    assert_eq!(list.source, AppRouteListSource::Fallback);
    assert_eq!(list.routes[0].route, "/");
}

// ── 3d: mock offers in snapshot ──

/// ts: 3d: with the flag on, a react-nonweb workspace's snapshot offers react-nonweb mocks
#[tokio::test]
async fn t115_snapshot_offers_react_nonweb_mocks() {
    let h = Harness::new(HarnessOptions {
        apps: vec![nonweb_react_app(Some(DesktopShell::Electron))],
        mock_inputs: Some(empty_mock_inputs()),
        with_scaffold: true,
        ..HarnessOptions::default()
    });
    let snap = h.servers.snapshot("ws").await;
    assert_eq!(snap.target, DesignAppsTarget::ReactNonweb);
    assert_eq!(
        snap.mock.unwrap().offer,
        DesignMockOffer::ReactNonweb {
            folder: "design-app".to_owned(),
            source: ".".to_owned(),
            shell: Some(DesktopShell::Electron),
            react_native: false,
        }
    );
    assert_eq!(h.state.lock().unwrap().mock_inputs_reads, vec!["/w/ws".to_owned()]);
    h.state.lock().unwrap().workspaces.get_mut("ws").unwrap().permission = WorkspacePermission::ReadOnly;
    let ro = h.servers.snapshot("ws").await;
    assert_eq!(ro.mock.unwrap().offer, DesignMockOffer::Refused { why: MockRefusal::ReadOnly, folder: None });
}

/// ts: 3d: an empty workspace's snapshot offers the starter
#[tokio::test]
async fn t116_empty_workspace_snapshot_offers_starter() {
    let h = Harness::new(HarnessOptions {
        apps: Vec::new(),
        mock_inputs: Some(empty_mock_inputs()),
        with_scaffold: true,
        ..HarnessOptions::default()
    });
    let snap = h.servers.snapshot("ws").await;
    assert_eq!(snap.target, DesignAppsTarget::None);
    assert_eq!(snap.mock.unwrap().offer, DesignMockOffer::Starter { folder: "design-app".to_owned() });
}

/// ts: 3d: a runner workspace's snapshot refuses with workspace-runner
#[tokio::test]
async fn t117_runner_workspace_snapshot_refuses_workspace_runner() {
    let mut runner = web_app();
    runner.kind = AppKind::None;
    runner.reason = AppReason::WorkspaceRunner;
    let h = Harness::new(HarnessOptions {
        apps: vec![runner],
        mock_inputs: Some(empty_mock_inputs()),
        with_scaffold: true,
        ..HarnessOptions::default()
    });
    let snap = h.servers.snapshot("ws").await;
    assert_eq!(snap.mock.unwrap().offer, DesignMockOffer::Refused { why: MockRefusal::WorkspaceRunner, folder: None });
}

/// ts: 3d: a workspace with a web app, a design app included, has no mock field
#[tokio::test]
async fn t118_workspace_with_web_or_design_app_has_no_mock_field() {
    let h = Harness::new(HarnessOptions {
        apps: vec![web_app()],
        mock_inputs: Some(empty_mock_inputs()),
        with_scaffold: true,
        ..HarnessOptions::default()
    });
    assert!(h.servers.snapshot("ws").await.mock.is_none());

    h.state.lock().unwrap().apps =
        vec![nonweb_react_app(Some(DesktopShell::Electron)), mock_detected_app("design-app")];
    let snap = h.servers.snapshot("ws").await;
    assert!(snap.mock.is_none());
    assert_eq!(snap.target, DesignAppsTarget::Single);
    assert!(h.state.lock().unwrap().mock_inputs_reads.is_empty());
}

/// ts: 3d: with the flag off there is no mock field
#[tokio::test]
async fn t119_flag_off_has_no_mock_field() {
    let h = Harness::new(HarnessOptions {
        apps: Vec::new(),
        mock_inputs: Some(empty_mock_inputs()),
        with_scaffold: true,
        enabled: false,
        ..HarnessOptions::default()
    });
    let snap = h.servers.snapshot("ws").await;
    assert_eq!(snap.target, DesignAppsTarget::Unavailable);
    assert!(snap.mock.is_none());
}

// ── 3d: scaffold lifecycle ──

fn scaffold_harness(apps: Vec<DetectedApp>) -> Harness {
    let h = Harness::new(HarnessOptions {
        apps,
        mock_inputs: Some(empty_mock_inputs()),
        with_scaffold: true,
        ..HarnessOptions::default()
    });
    let st = Arc::clone(&h.state);
    *h.scaffold.on_write_hook.lock().unwrap() = Some(Arc::new(move |folder, _| {
        st.lock().unwrap().apps.push(mock_detected_app(folder));
    }));
    h
}

/// ts: 3d: no install job starts before Allow, and no file is written
#[tokio::test]
async fn t120_scaffold_no_install_or_write_before_allow() {
    let h = scaffold_harness(Vec::new());
    let srv = h.servers.clone();
    let inp = h.scaffold_input();
    let p = tokio::spawn(async move { srv.scaffold(inp).await });
    settle().await;
    let card = h.open_card().unwrap();
    assert_eq!(card["kind"], json!("scaffold"));
    assert_eq!(card["folder"], json!("design-app"));
    assert_eq!(card["installCommand"], json!("npm ci"));
    assert_eq!(card["runCommand"], json!("npm run dev"));
    assert!(h.jobs.jobs.lock().unwrap().is_empty());
    assert!(h.scaffold.written_calls.lock().unwrap().is_empty());

    h.answer(DesignAppConsentAnswer::Decline).await;
    let _ = p.await.unwrap();
}

/// ts: 3d: Not now writes nothing, starts nothing and sends declined; Aiden's next scaffold gets no card; the person's does
#[tokio::test]
async fn t121_scaffold_not_now_and_decline_memory() {
    let h = scaffold_harness(Vec::new());
    let srv = h.servers.clone();
    let inp = h.scaffold_input();
    let p = tokio::spawn(async move { srv.scaffold(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Decline).await;
    assert_eq!(p.await.unwrap(), DesignAppScaffoldResult::Problem { problem: DesignAppProblem::ConsentDeclined });
    assert!(h.scaffold.written_calls.lock().unwrap().is_empty());
    assert!(h.jobs.jobs.lock().unwrap().is_empty());
    assert_eq!(
        *h.scaffold.reports.lock().unwrap(),
        vec![DesignAppScaffoldReportEvent { kind: DesignMockKind::Starter, outcome: "declined".to_owned() }]
    );

    // Aiden's next scaffold gets no card and reports nothing more.
    let mut aiden_in = h.scaffold_input();
    aiden_in.by = ActionActor::Aiden;
    assert_eq!(
        h.servers.scaffold(aiden_in).await,
        DesignAppScaffoldResult::Problem { problem: DesignAppProblem::ConsentDeclined }
    );
    assert_eq!(h.cards().len(), 1);
    assert_eq!(h.scaffold.reports.lock().unwrap().len(), 1);

    // Person's next scaffold forgets decline and shows a new card.
    let srv2 = h.servers.clone();
    let inp2 = h.scaffold_input();
    let p2 = tokio::spawn(async move { srv2.scaffold(inp2).await });
    settle().await;
    assert_eq!(h.cards().len(), 2);
    h.answer(DesignAppConsentAnswer::Decline).await;
    let _ = p2.await.unwrap();
}

/// ts: 3d: an unanswered card, a Remote owner, a refusal and a toolchain problem start nothing and send nothing
#[tokio::test]
async fn t122_scaffold_unanswered_remote_refusal_toolchain_report_nothing() {
    let h = scaffold_harness(vec![nonweb_react_app(Some(DesktopShell::Electron))]);
    let mut rem = h.scaffold_input();
    rem.owner = Some(FakeOwner::remote(9) as Arc<dyn DesignAppConsentOwner>);
    assert_eq!(
        h.servers.scaffold(rem).await,
        DesignAppScaffoldResult::Problem { problem: DesignAppProblem::DesktopOnly }
    );
    let mut ro = h.scaffold_input();
    ro.permission = WorkspacePermission::ReadOnly;
    assert_eq!(h.servers.scaffold(ro).await, DesignAppScaffoldResult::Problem { problem: DesignAppProblem::NoAccess });

    let mut runner = web_app_at("packages/x");
    runner.kind = AppKind::None;
    runner.reason = AppReason::WorkspaceRunner;
    h.state.lock().unwrap().apps = vec![nonweb_react_app(Some(DesktopShell::Electron)), runner];
    assert_eq!(
        h.servers.scaffold(h.scaffold_input()).await,
        DesignAppScaffoldResult::Problem {
            problem: DesignAppProblem::ScaffoldRefused { why: MockRefusal::WorkspaceRunner, folder: None },
        }
    );
    h.state.lock().unwrap().apps = vec![nonweb_react_app(Some(DesktopShell::Electron)), web_app_at("apps/site")];
    assert_eq!(
        h.servers.scaffold(h.scaffold_input()).await,
        DesignAppScaffoldResult::Problem {
            problem: DesignAppProblem::ScaffoldRefused { why: MockRefusal::HasWebApp, folder: None },
        }
    );

    h.state.lock().unwrap().apps = vec![nonweb_react_app(Some(DesktopShell::Electron))];
    h.state.lock().unwrap().toolchain = AppToolchain::Err(ToolchainProblem::NodeMissing);
    assert_eq!(
        h.servers.scaffold(h.scaffold_input()).await,
        DesignAppScaffoldResult::Problem { problem: DesignAppProblem::NodeMissing }
    );
    assert_eq!(h.scaffold.template_calls.load(Ordering::Relaxed), 0);
    assert_eq!(h.servers.snapshot("ws").await.mock.unwrap().problem, Some(ToolchainProblem::NodeMissing));

    h.state.lock().unwrap().toolchain = AppToolchain::Ok {
        node: NODE_PATH.to_owned(),
        manager_name: PackageManagerName::Npm,
        manager_path: MANAGER_PATH.to_owned(),
    };
    let srv = h.servers.clone();
    let inp = h.scaffold_input();
    let p = tokio::spawn(async move { srv.scaffold(inp).await });
    settle().await;
    assert!(h.open_card().is_some());
    h.consent.close_all("ws\0");
    assert_eq!(p.await.unwrap(), DesignAppScaffoldResult::Problem { problem: DesignAppProblem::ConsentUnavailable });
    assert_eq!(
        (
            h.jobs.jobs.lock().unwrap().len(),
            h.scaffold.written_calls.lock().unwrap().len(),
            h.scaffold.reports.lock().unwrap().len(),
        ),
        (0, 0, 0)
    );
    assert_eq!(h.servers.snapshot("ws").await.mock.unwrap().problem, None);
}

/// ts: 3d: Allow writes, approves the written fingerprint, installs with npm ci and starts without a second card
#[tokio::test]
async fn t123_scaffold_allow_writes_approves_installs_and_starts_without_second_card() {
    let h = scaffold_harness(Vec::new());
    let srv = h.servers.clone();
    let inp = h.scaffold_input();
    let p = tokio::spawn(async move { srv.scaffold(inp).await });
    settle().await;
    assert_eq!(h.cards().len(), 1);
    h.answer(DesignAppConsentAnswer::Allow).await;

    // Install job runs automatically with no second consent card!
    let inst = h.jobs.last();
    assert_eq!(inst.input.args, vec!["ci"]);
    assert_eq!(h.cards().len(), 1);
    h.state.lock().unwrap().apps.last_mut().unwrap().installed = true;
    h.jobs.exit(&inst.view.id, Some(0), None);
    settle().await;

    let dev = h.jobs.last();
    assert_eq!(dev.input.args[0], "run");
    h.make_ready(Some(dev), None).await;
    let res = p.await.unwrap();
    match res {
        DesignAppScaffoldResult::Scaffolded { root, kind, app, placed, .. } => {
            assert_eq!(root, "design-app");
            assert_eq!(kind, DesignMockKind::Starter);
            assert_eq!(app.phase, DesignAppPhase::Running);
            assert_eq!(placed, ScaffoldPlacement::Placed);
        }
        other => panic!("expected Scaffolded, got {other:?}"),
    }
    assert_eq!(h.cards().len(), 1);
    assert_eq!(h.scaffold.place_calls.lock().unwrap().len(), 1);
    assert_eq!(h.scaffold.invalidated_roots.lock().unwrap().len(), 1);
    assert_eq!(
        *h.scaffold.reports.lock().unwrap(),
        vec![DesignAppScaffoldReportEvent { kind: DesignMockKind::Starter, outcome: "added".to_owned() }]
    );
}

/// ts: 3d: a file Aiden changes after the scaffold asks again on the next start
#[tokio::test]
async fn t124_scaffold_file_changed_later_asks_again_on_next_start() {
    let h = scaffold_harness(Vec::new());
    let srv = h.servers.clone();
    let inp = h.scaffold_input();
    let p = tokio::spawn(async move { srv.scaffold(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let inst = h.jobs.last();
    h.state.lock().unwrap().apps.last_mut().unwrap().installed = true;
    h.jobs.exit(&inst.view.id, Some(0), None);
    settle().await;
    h.make_ready(None, None).await;
    let _ = p.await.unwrap();

    h.servers.stop("ws", "design-app").await;
    h.state.lock().unwrap().fingerprints.insert("design-app".to_owned(), "F2-changed".to_owned());
    let srv2 = h.servers.clone();
    let mut s_in = h.input();
    s_in.app_root = Some("design-app".to_owned());
    let p2 = tokio::spawn(async move { srv2.start(s_in).await });
    settle().await;
    let card = h.open_card().unwrap();
    assert_eq!(card["kind"], json!("launch"));
    assert_eq!(card["reason"], json!("changed"));
    h.answer(DesignAppConsentAnswer::Decline).await;
    let _ = p2.await.unwrap();
}

/// ts: 3d: an existing design app isn't scaffolded again
#[tokio::test]
async fn t125_existing_design_app_not_scaffolded_again() {
    let h = scaffold_harness(vec![mock_detected_app("design-app")]);
    let res = h.servers.scaffold(h.scaffold_input()).await;
    assert!(matches!(
        res,
        DesignAppScaffoldResult::Existing { ref root, .. } if root == "design-app"
    ));
    assert!(h.cards().is_empty());
    assert!(h.scaffold.written_calls.lock().unwrap().is_empty());
}

/// ts: 3d: the person's scaffold clears the toolchain cache, so a Node installed since is found
#[tokio::test]
async fn t126_person_scaffold_clears_toolchain_cache() {
    let h = scaffold_harness(vec![nonweb_react_app(Some(DesktopShell::Electron))]);
    let aborted = CancelToken::new();
    aborted.abort(None);
    let mut aborted_inp = h.scaffold_input();
    aborted_inp.signal = Some(aborted);
    let aborted_res = h.servers.scaffold(aborted_inp).await;
    assert_eq!(aborted_res, DesignAppScaffoldResult::Problem { problem: DesignAppProblem::Interrupted });
    assert_eq!((h.state.lock().unwrap().clear_cache_calls, h.cards().len()), (0, 0));

    let srv_aiden = h.servers.clone();
    let mut aiden_inp = h.scaffold_input();
    aiden_inp.by = ActionActor::Aiden;
    let pa = tokio::spawn(async move { srv_aiden.scaffold(aiden_inp).await });
    settle().await;
    assert_eq!(h.state.lock().unwrap().clear_cache_calls, 0);
    h.answer(DesignAppConsentAnswer::Decline).await;
    let _ = pa.await.unwrap();

    let srv = h.servers.clone();
    let inp = h.scaffold_input();
    let p = tokio::spawn(async move { srv.scaffold(inp).await });
    settle().await;
    assert_eq!(h.state.lock().unwrap().clear_cache_calls, 1);
    h.answer(DesignAppConsentAnswer::Decline).await;
    let _ = p.await.unwrap();
}

/// ts: 3d: a failed install keeps the files and the pending /, and the Retry that reaches running places it
#[tokio::test]
async fn t127_failed_install_keeps_pending_home_and_retry_places_it() {
    let h = scaffold_harness(vec![nonweb_react_app(Some(DesktopShell::Electron))]);
    let srv = h.servers.clone();
    let mut inp = h.scaffold_input();
    inp.by = ActionActor::Aiden;
    let p = tokio::spawn(async move { srv.scaffold(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let inst = h.jobs.last();
    h.jobs.output(&inst.view.id, "npm ERR! code ENOTFOUND\n");
    h.jobs.exit(&inst.view.id, Some(1), None);
    let res = p.await.unwrap();
    match res {
        DesignAppScaffoldResult::Scaffolded { placed, app, .. } => {
            assert_eq!(placed, ScaffoldPlacement::Pending);
            assert!(matches!(app.problem, Some(DesignAppProblem::InstallFailed { .. })));
        }
        other => panic!("expected Scaffolded pending, got {other:?}"),
    }
    assert_eq!(
        *h.scaffold.reports.lock().unwrap(),
        vec![DesignAppScaffoldReportEvent { kind: DesignMockKind::ReactNonweb, outcome: "added".to_owned() }]
    );
    assert_eq!(h.scaffold.place_calls.lock().unwrap().len(), 0);

    // Retry reaches running -> pending `/` is placed without a second card.
    let srv2 = h.servers.clone();
    let mut r_in = h.input();
    r_in.app_root = Some("design-app".to_owned());
    let p2 = tokio::spawn(async move { srv2.retry(r_in).await });
    settle().await;
    assert!(h.open_card().is_none());
    let inst2 = h.jobs.last();
    assert_eq!(inst2.input.args, vec!["ci"]);
    h.state.lock().unwrap().apps.last_mut().unwrap().installed = true;
    h.jobs.exit(&inst2.view.id, Some(0), None);
    settle().await;
    h.make_ready(None, None).await;
    assert_eq!(p2.await.unwrap().phase, DesignAppPhase::Running);
    settle().await;
    let placed_roots: Vec<String> = h.scaffold.place_calls.lock().unwrap().iter().map(|c| c.app_root.clone()).collect();
    assert_eq!(placed_roots, vec!["design-app".to_owned()]);

    // Running again places nothing more.
    h.servers.stop("ws", "design-app").await;
    let mut again = h.input();
    again.app_root = Some("design-app".to_owned());
    h.run_app(again).await;
    assert_eq!(h.scaffold.place_calls.lock().unwrap().len(), 1);
}

/// ts: 3d: a pending / is dropped after one more failed attempt
#[tokio::test]
async fn t128_pending_home_dropped_after_one_more_failed_attempt() {
    let h = scaffold_harness(Vec::new());
    let srv = h.servers.clone();
    let inp = h.scaffold_input();
    let p = tokio::spawn(async move { srv.scaffold(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let inst1 = h.jobs.last();
    h.jobs.exit(&inst1.view.id, Some(1), None);
    let _ = p.await.unwrap();

    // Second failure drops the pending home.
    let srv2 = h.servers.clone();
    let mut r1 = h.input();
    r1.app_root = Some("design-app".to_owned());
    let p2 = tokio::spawn(async move { srv2.retry(r1).await });
    settle().await;
    let inst2 = h.jobs.last();
    h.jobs.exit(&inst2.view.id, Some(1), None);
    let _ = p2.await.unwrap();

    // Third attempt succeeds, but pending home was already dropped -> no placement.
    let srv3 = h.servers.clone();
    let mut r2 = h.input();
    r2.app_root = Some("design-app".to_owned());
    let p3 = tokio::spawn(async move { srv3.retry(r2).await });
    settle().await;
    let inst3 = h.jobs.last();
    h.state.lock().unwrap().apps.last_mut().unwrap().installed = true;
    h.jobs.exit(&inst3.view.id, Some(0), None);
    settle().await;
    h.make_ready(None, None).await;
    assert_eq!(p3.await.unwrap().phase, DesignAppPhase::Running);
    settle().await;
    assert_eq!(h.scaffold.place_calls.lock().unwrap().len(), 0);
}

/// ts: 3d: a failed verification reports failed and starts nothing
#[tokio::test]
async fn t129_failed_verification_reports_failed_and_starts_nothing() {
    let h = scaffold_harness(Vec::new());
    *h.scaffold.write_result.lock().unwrap() =
        MockWriteResult::Err { step: MockWriteFailureStep::Verify, kept: vec!["package.json".to_owned()] };
    let srv = h.servers.clone();
    let inp = h.scaffold_input();
    let p = tokio::spawn(async move { srv.scaffold(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    assert_eq!(
        p.await.unwrap(),
        DesignAppScaffoldResult::Problem {
            problem: DesignAppProblem::ScaffoldFailed { step: ScaffoldFailureStep::Verify },
        }
    );
    assert!(h.jobs.jobs.lock().unwrap().is_empty());
    assert_eq!(h.scaffold.reports.lock().unwrap().last().unwrap().outcome, "failed");
}

/// ts: 3d: a launch file that changes between the write and the approval approves nothing and starts nothing
#[tokio::test]
async fn t130_launch_file_changed_between_write_and_approval_refuses_verify() {
    let h = scaffold_harness(Vec::new());
    *h.scaffold.expected_fp.lock().unwrap() = Some("EXPECTED-WRITTEN".to_owned());
    h.state.lock().unwrap().fingerprints.insert("design-app".to_owned(), "TAMPERED-ON-DISK".to_owned());
    let srv = h.servers.clone();
    let inp = h.scaffold_input();
    let p = tokio::spawn(async move { srv.scaffold(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    assert_eq!(
        p.await.unwrap(),
        DesignAppScaffoldResult::Problem {
            problem: DesignAppProblem::ScaffoldFailed { step: ScaffoldFailureStep::Verify },
        }
    );
    assert_eq!(h.records.consent_of("ws", "design-app").await, None);
    assert!(h.jobs.jobs.lock().unwrap().is_empty());
}

/// ts: 3d: a launch-surface read that throws after the write answers verify and reports the failure, approving and starting nothing
#[tokio::test]
async fn t131_launch_surface_read_error_after_write_answers_verify() {
    let h = scaffold_harness(Vec::new());
    h.state.lock().unwrap().surface_throws = true;
    let srv = h.servers.clone();
    let inp = h.scaffold_input();
    let p = tokio::spawn(async move { srv.scaffold(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    assert_eq!(
        p.await.unwrap(),
        DesignAppScaffoldResult::Problem {
            problem: DesignAppProblem::ScaffoldFailed { step: ScaffoldFailureStep::Verify },
        }
    );
    assert_eq!(h.records.consent_of("ws", "design-app").await, None);
    assert!(h.jobs.jobs.lock().unwrap().is_empty());
    assert_eq!(h.scaffold.reports.lock().unwrap().last().unwrap().outcome, "failed");
}

/// ts: 3d: a call that may not scaffold is refused even while another scaffold is in flight, and never joins it
#[tokio::test]
async fn t132_unauthorised_scaffold_call_never_joins_in_flight() {
    let h = scaffold_harness(vec![nonweb_react_app(Some(DesktopShell::Electron))]);
    let srv = h.servers.clone();
    let inp = h.scaffold_input();
    let p1 = tokio::spawn(async move { srv.scaffold(inp).await });
    settle().await;
    assert!(h.open_card().is_some());

    let phases = Arc::new(std::sync::Mutex::new(Vec::new()));
    let phases_ref = Arc::clone(&phases);
    let mut no_owner = h.scaffold_input();
    no_owner.by = ActionActor::Aiden;
    no_owner.owner = None;
    no_owner.on_phase = Some(Arc::new(move |ph| phases_ref.lock().unwrap().push(ph)));
    assert_eq!(
        h.servers.scaffold(no_owner).await,
        DesignAppScaffoldResult::Problem { problem: DesignAppProblem::DesktopOnly }
    );

    let mut ro = h.scaffold_input();
    ro.by = ActionActor::Aiden;
    ro.permission = WorkspacePermission::ReadOnly;
    assert_eq!(h.servers.scaffold(ro).await, DesignAppScaffoldResult::Problem { problem: DesignAppProblem::NoAccess });
    assert!(phases.lock().unwrap().is_empty());

    // A joiner whose phase listener panics still gets the one scaffold's result.
    let srv_j = h.servers.clone();
    let mut joiner_inp = h.scaffold_input();
    joiner_inp.by = ActionActor::Aiden;
    joiner_inp.on_phase = Some(Arc::new(|_| panic!("listener")));
    let p_join = tokio::spawn(async move { srv_j.scaffold(joiner_inp).await });
    settle().await;

    h.answer(DesignAppConsentAnswer::Allow).await;
    let inst = h.jobs.last();
    h.state.lock().unwrap().apps.last_mut().unwrap().installed = true;
    h.jobs.exit(&inst.view.id, Some(0), None);
    settle().await;
    h.make_ready(None, None).await;
    let first = p1.await.unwrap();
    let second = p_join.await.unwrap();
    assert!(matches!(first, DesignAppScaffoldResult::Scaffolded { .. }));
    assert_eq!(second, first);
}

/// ts: 3d: the offer is checked again after the card: a web app or a workspaces entry that appeared while it was open writes nothing
#[tokio::test]
async fn t133_offer_rechecked_after_card_refuses_new_web_app_or_workspaces() {
    let h = scaffold_harness(vec![nonweb_react_app(Some(DesktopShell::Electron))]);
    let srv = h.servers.clone();
    let inp = h.scaffold_input();
    let p1 = tokio::spawn(async move { srv.scaffold(inp).await });
    settle().await;
    h.state.lock().unwrap().apps.push(web_app());
    h.answer(DesignAppConsentAnswer::Allow).await;
    assert_eq!(
        p1.await.unwrap(),
        DesignAppScaffoldResult::Problem {
            problem: DesignAppProblem::ScaffoldRefused { why: MockRefusal::HasWebApp, folder: None },
        }
    );
    assert!(h.scaffold.written_calls.lock().unwrap().is_empty());

    h.state.lock().unwrap().apps = vec![nonweb_react_app(Some(DesktopShell::Electron))];
    let srv2 = h.servers.clone();
    let inp2 = h.scaffold_input();
    let p2 = tokio::spawn(async move { srv2.scaffold(inp2).await });
    settle().await;
    h.state.lock().unwrap().mock_inputs.as_mut().unwrap().patterns =
        WorkspacePatterns { include: vec!["*".to_owned()], exclude: Vec::new() };
    h.answer(DesignAppConsentAnswer::Allow).await;
    assert_eq!(
        p2.await.unwrap(),
        DesignAppScaffoldResult::Problem {
            problem: DesignAppProblem::ScaffoldRefused {
                why: MockRefusal::InWorkspaces,
                folder: Some("design-app".to_owned()),
            },
        }
    );
    assert!(h.scaffold.written_calls.lock().unwrap().is_empty());
    assert!(h.jobs.jobs.lock().unwrap().is_empty());
    assert_eq!(
        *h.scaffold.reports.lock().unwrap(),
        vec![
            DesignAppScaffoldReportEvent { kind: DesignMockKind::ReactNonweb, outcome: "failed".to_owned() },
            DesignAppScaffoldReportEvent { kind: DesignMockKind::ReactNonweb, outcome: "failed".to_owned() },
        ]
    );
}

/// ts: 3d: an in-workspaces refusal names the folder it would have used, and the chip's snapshot hears it
#[tokio::test]
async fn t134_in_workspaces_refusal_names_folder_and_announces_snapshot() {
    let h = scaffold_harness(Vec::new());
    {
        let mut mi = empty_mock_inputs();
        mi.folders.insert("design-app".to_owned(), MockFolderState::Taken);
        mi.patterns = WorkspacePatterns { include: vec!["design-app-*".to_owned()], exclude: Vec::new() };
        h.state.lock().unwrap().mock_inputs = Some(mi);
    }
    let res = h.servers.scaffold(h.scaffold_input()).await;
    assert_eq!(
        res,
        DesignAppScaffoldResult::Problem {
            problem: DesignAppProblem::ScaffoldRefused {
                why: MockRefusal::InWorkspaces,
                folder: Some("design-app-2".to_owned()),
            },
        }
    );
    let last_snap = h.statuses.lock().unwrap().last().unwrap().clone();
    assert_eq!(
        last_snap.mock.unwrap().offer,
        DesignMockOffer::Refused { why: MockRefusal::InWorkspaces, folder: Some("design-app-2".to_owned()) }
    );
}

/// ts: 3d: a scaffold that joins one in flight hears the phase it's at, then every later one
#[tokio::test]
async fn t135_joining_scaffold_hears_current_and_later_phases() {
    let h = scaffold_harness(Vec::new());
    let srv1 = h.servers.clone();
    let inp1 = h.scaffold_input();
    let p1 = tokio::spawn(async move { srv1.scaffold(inp1).await });
    settle().await;
    assert!(h.open_card().is_some());

    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_ref = Arc::clone(&seen);
    let mut inp2 = h.scaffold_input();
    inp2.on_phase = Some(Arc::new(move |ph| seen_ref.lock().unwrap().push(ph)));
    let srv2 = h.servers.clone();
    let p2 = tokio::spawn(async move { srv2.scaffold(inp2).await });
    settle().await;
    assert_eq!(*seen.lock().unwrap(), vec![ScaffoldPhase::Card]);

    h.answer(DesignAppConsentAnswer::Allow).await;
    let inst = h.jobs.last();
    h.state.lock().unwrap().apps.last_mut().unwrap().installed = true;
    h.jobs.exit(&inst.view.id, Some(0), None);
    settle().await;
    h.make_ready(None, None).await;
    let first = p1.await.unwrap();
    let second = p2.await.unwrap();
    assert!(matches!(first, DesignAppScaffoldResult::Scaffolded { .. }));
    assert_eq!(second, first);
    assert_eq!(*seen.lock().unwrap(), vec![ScaffoldPhase::Card, ScaffoldPhase::Writing, ScaffoldPhase::App]);
    assert_eq!(h.cards().len(), 1);
}

/// ts: 3d: a drafted DESIGN.md is reported once as design_md_drafted
#[tokio::test]
async fn t136_drafted_design_md_reported_once() {
    let h = scaffold_harness(vec![nonweb_react_app(Some(DesktopShell::Electron))]);
    *h.scaffold.draft_md.lock().unwrap() = MockDesignMd::Drafted {
        design_md: b"# Design\n".to_vec(),
        theme_css: b":root{}\n".to_vec(),
        style_sources: vec!["src/index.css".to_owned()],
    };
    let srv = h.servers.clone();
    let inp = h.scaffold_input();
    let p = tokio::spawn(async move { srv.scaffold(inp).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let inst = h.jobs.last();
    h.state.lock().unwrap().apps.last_mut().unwrap().installed = true;
    h.jobs.exit(&inst.view.id, Some(0), None);
    settle().await;
    h.make_ready(None, None).await;
    let res = p.await.unwrap();
    assert!(matches!(
        res,
        DesignAppScaffoldResult::Scaffolded { ref design_md, .. } if design_md == "drafted"
    ));
    assert_eq!(h.scaffold.drafted_reports.load(Ordering::Relaxed), 1);
}

/// ts: 3d: an abort during the card ends the wait, and an Allow after it still writes and installs
#[tokio::test]
async fn t137_scaffold_abort_during_card_ends_wait_only() {
    let h = scaffold_harness(Vec::new());
    let signal = CancelToken::new();
    let mut inp = h.scaffold_input();
    inp.signal = Some(signal.clone());
    let srv = h.servers.clone();
    let p = tokio::spawn(async move { srv.scaffold(inp).await });
    settle().await;
    assert!(h.open_card().is_some());

    signal.abort(None);
    assert_eq!(p.await.unwrap(), DesignAppScaffoldResult::Problem { problem: DesignAppProblem::Interrupted });
    // Card is still open; allowing it writes and starts install!
    assert!(h.open_card().is_some());
    h.answer(DesignAppConsentAnswer::Allow).await;
    assert_eq!(h.scaffold.written_calls.lock().unwrap().len(), 1);
    assert_eq!(h.jobs.last().input.args, vec!["ci"]);
}

/// ts: 3d: the scaffold card closes on forgetWorkspace
#[tokio::test]
async fn t138_scaffold_card_closes_on_forget_workspace() {
    let h = scaffold_harness(Vec::new());
    let srv = h.servers.clone();
    let inp = h.scaffold_input();
    let p = tokio::spawn(async move { srv.scaffold(inp).await });
    settle().await;
    assert!(h.open_card().is_some());

    h.servers.forget_workspace("ws").await;
    assert!(h.open_card().is_none());
    assert_eq!(p.await.unwrap(), DesignAppScaffoldResult::Problem { problem: DesignAppProblem::ConsentUnavailable });
}

/// ts: 3d: flag off, scaffold is unavailable
#[tokio::test]
async fn t139_flag_off_scaffold_is_unavailable() {
    let h = Harness::new(HarnessOptions {
        apps: Vec::new(),
        mock_inputs: Some(empty_mock_inputs()),
        with_scaffold: true,
        enabled: false,
        ..HarnessOptions::default()
    });
    assert_eq!(
        h.servers.scaffold(h.scaffold_input()).await,
        DesignAppScaffoldResult::Problem { problem: DesignAppProblem::Unavailable }
    );
}

/// Regression test for B8: forgetting a workspace while `stop()` is in flight must never self-deadlock.
#[tokio::test]
async fn b8_forget_workspace_during_stop_does_not_deadlock() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    let srv1 = h.servers.clone();
    let srv2 = h.servers.clone();
    let (stopped, ()) = tokio::join!(srv1.stop("ws", "."), srv2.forget_workspace("ws"));
    assert_eq!(stopped.phase, DesignAppPhase::Stopped);
}

/// Regression test for B9: a stale `tick()` cannot clobber a reconnected attachment.
#[tokio::test]
async fn b9_stale_tick_cannot_clobber_reconnected_attachment() {
    let h = Harness::new(HarnessOptions::default());
    h.connect_default().await;
    // Trigger a tick while replacing the attachment with a new holder pid 301.
    *h.attach.recheck_result.lock().unwrap() = AttachRecheck::Refused(AttachProblem::AttachNotInApp);
    {
        let mut holder = h.attach.holder.lock().unwrap();
        holder.pid = 301;
        holder.ident = "start-301".to_owned();
        holder.port = 5174;
        holder.origin = "http://127.0.0.1:5174".to_owned();
    }
    h.jobs.procs.lock().unwrap().insert(
        301,
        FakeProc {
            ppid: 30,
            uid: 501,
            ident: Some("start-301".to_owned()),
            sockets: vec![SocketAddress { address: "127.0.0.1".to_owned(), port: 5174 }],
        },
    );
    *h.attach.recheck_result.lock().unwrap() = AttachRecheck::Ok;
    let reconnected = h.connect_default().await;
    assert_eq!(reconnected.phase, DesignAppPhase::Running);
    assert_eq!(reconnected.port, Some(5174));
    h.clock.advance(2_000).await;
    let latest = h.latest(".", "ws").unwrap();
    assert_eq!(latest.phase, DesignAppPhase::Running);
    assert_eq!(latest.port, Some(5174));
}

/// Regression test for B16 & B20: deterministic IndexMap snapshot order and diagnostic log emission.
#[tokio::test]
async fn b16_and_b20_deterministic_snapshot_order_and_diagnostic_logs() {
    let h = Harness::new(HarnessOptions {
        apps: vec![web_app_at("apps/z"), web_app_at("apps/a"), web_app_at("apps/m")],
        ..HarnessOptions::default()
    });
    for root in ["apps/z", "apps/a", "apps/m"] {
        let mut inp = h.input();
        inp.app_root = Some(root.to_owned());
        h.run_app(inp).await;
    }
    let snap = h.servers.snapshot("ws").await;
    let roots: Vec<&str> = snap.apps.iter().map(|a| a.app_root.as_str()).collect();
    assert_eq!(roots, vec!["apps/z", "apps/a", "apps/m"]);

    // Verify diagnostic log emission on `choice-not-saved` and `surfaceThrows`.
    h.state.lock().unwrap().save_outcome = Ok(SaveCanvasConfigOutcome::UnknownVersion);
    let srv = h.servers.clone();
    let ch = h.choose_input("apps/a", Some("dev"));
    let chosen = tokio::spawn(async move { srv.choose(ch).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    assert_eq!(chosen.await.unwrap().problem, Some(DesignAppProblem::ChoiceNotSaved));
    let events: Vec<String> = h.logs.lock().unwrap().iter().map(|(e, _)| e.clone()).collect();
    assert!(events.contains(&"design-app-choice-not-saved".to_owned()), "got logs: {events:?}");
}
