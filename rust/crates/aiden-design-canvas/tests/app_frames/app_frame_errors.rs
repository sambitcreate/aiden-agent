//! port-of: main/services/design-canvas/app-frames/app-frame-errors.test.ts

use std::collections::HashSet;

use aiden_design_canvas::app_frames::app_frame_errors::{
    DesignAppFrameErrors, FrameErrorReportInput, FrameErrorServerKind, StoredFrameError,
};
use aiden_design_canvas::app_frames::support::{DesignBoardRuntime, DesignBoardStatus};
use aiden_design_core::app_frame_errors::AppFrameErrorReportOrigin;
use aiden_design_core::design_app::{DesignAppPhase, DesignAppSource, DesignAppStatus};

fn app_status(ws: &str, root: &str, phase: DesignAppPhase, since: u64, revision: u64) -> DesignAppStatus {
    DesignAppStatus {
        workspace_id: ws.to_owned(),
        app_root: root.to_owned(),
        source: DesignAppSource::Started,
        url: None,
        framework: None,
        framework_label: "Vite".to_owned(),
        manager: None,
        script: None,
        phase,
        since,
        origin: (phase == DesignAppPhase::Running).then(|| "http://127.0.0.1:5173".to_owned()),
        port: Some(5173),
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        mock: None,
        revision,
    }
}

fn board_status(ws: &str, root: &str, phase: DesignAppPhase, since: u64) -> DesignBoardStatus {
    DesignBoardStatus {
        workspace_id: ws.to_owned(),
        app_root: root.to_owned(),
        framework: None,
        framework_label: Some("Vite".to_owned()),
        phase,
        since,
        origin: (phase == DesignAppPhase::Running).then(|| "http://127.0.0.1:5200".to_owned()),
        port: Some(5200),
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        runtime: DesignBoardRuntime::BundledVite,
        revision: 1,
    }
}

fn make_report(app_root: &str, route: &str, server: FrameErrorServerKind, msg: Option<&str>) -> FrameErrorReportInput {
    FrameErrorReportInput {
        route: route.to_owned(),
        server,
        error: msg.map(|m| StoredFrameError {
            origin: AppFrameErrorReportOrigin::Page,
            message: m.to_owned(),
            source: Some("src/App.tsx:12".to_owned()),
            more: None,
            app_root: app_root.to_owned(),
        }),
    }
}

/// ts: a report is read back for its frame and route, and null clears it
#[test]
fn report_read_back_and_null_clears() {
    let mut store = DesignAppFrameErrors::new();
    store.sync_status("ws-1", &[app_status("ws-1", "web", DesignAppPhase::Running, 100, 1)]);
    store.report("ws-1", "f1", make_report("web", "/pricing", FrameErrorServerKind::App, Some("boom")));

    let read = store.error_for("ws-1", "f1", Some("/pricing")).expect("stored error");
    assert_eq!(read.message, "boom");
    assert_eq!(read.source.as_deref(), Some("src/App.tsx:12"));

    store.report("ws-1", "f1", make_report("web", "/pricing", FrameErrorServerKind::App, None));
    assert!(store.error_for("ws-1", "f1", Some("/pricing")).is_none());
}

/// ts: at most 200 per workspace, oldest out
#[test]
fn caps_at_200_per_workspace_oldest_out() {
    let mut store = DesignAppFrameErrors::new();
    store.sync_status("ws-1", &[app_status("ws-1", "web", DesignAppPhase::Running, 100, 1)]);
    for i in 0..205 {
        store.report(
            "ws-1",
            &format!("f{i}"),
            make_report("web", "/", FrameErrorServerKind::App, Some(&format!("err-{i}"))),
        );
    }
    assert!(store.error_for("ws-1", "f0", Some("/")).is_none());
    assert!(store.error_for("ws-1", "f4", Some("/")).is_none());
    assert_eq!(store.error_for("ws-1", "f5", Some("/")).map(|e| e.message), Some("err-5".to_owned()));
    assert_eq!(store.error_for("ws-1", "f204", Some("/")).map(|e| e.message), Some("err-204".to_owned()));
}

/// ts: a new run, or the app leaving running, drops that root's entries and no other root's
#[test]
fn new_run_or_stop_drops_only_that_root() {
    let mut store = DesignAppFrameErrors::new();
    store.sync_status(
        "ws-1",
        &[
            app_status("ws-1", "web", DesignAppPhase::Running, 100, 1),
            app_status("ws-1", "admin", DesignAppPhase::Running, 200, 1),
        ],
    );
    store.report("ws-1", "f1", make_report("web", "/", FrameErrorServerKind::App, Some("web boom")));
    store.report("ws-1", "f2", make_report("admin", "/", FrameErrorServerKind::App, Some("admin boom")));

    // Stop web -> drops f1, keeps f2
    store.sync_status(
        "ws-1",
        &[
            app_status("ws-1", "web", DesignAppPhase::Stopped, 100, 2),
            app_status("ws-1", "admin", DesignAppPhase::Running, 200, 1),
        ],
    );
    assert!(store.error_for("ws-1", "f1", Some("/")).is_none());
    assert!(store.error_for("ws-1", "f2", Some("/")).is_some());

    // Restart web (new run) -> fresh run id
    store.sync_status(
        "ws-1",
        &[
            app_status("ws-1", "web", DesignAppPhase::Running, 150, 3),
            app_status("ws-1", "admin", DesignAppPhase::Stopped, 200, 2),
        ],
    );
    assert!(store.error_for("ws-1", "f2", Some("/")).is_none());
    assert!(store.run_of("ws-1", "web").is_some());
}

/// ts: a broadcast about another app, or a revision bump while running, keeps the entries and the run
#[test]
fn other_app_broadcast_or_revision_bump_keeps_entries() {
    let mut store = DesignAppFrameErrors::new();
    store.sync_status("ws-1", &[app_status("ws-1", "web", DesignAppPhase::Running, 100, 1)]);
    let run_before = store.run_of("ws-1", "web");
    store.report("ws-1", "f1", make_report("web", "/", FrameErrorServerKind::App, Some("boom")));

    store.sync_status(
        "ws-1",
        &[
            app_status("ws-1", "web", DesignAppPhase::Running, 100, 2),
            app_status("ws-1", "docs", DesignAppPhase::Running, 200, 1),
        ],
    );
    assert_eq!(store.run_of("ws-1", "web"), run_before);
    assert_eq!(store.error_for("ws-1", "f1", Some("/")).map(|e| e.message), Some("boom".to_owned()));
}

/// ts: a report while the app isn't running is dropped
#[test]
fn report_while_not_running_is_dropped() {
    let mut store = DesignAppFrameErrors::new();
    store.report("ws-1", "f1", make_report("web", "/", FrameErrorServerKind::App, Some("boom")));
    assert!(store.error_for("ws-1", "f1", Some("/")).is_none());

    store.sync_status("ws-1", &[app_status("ws-1", "web", DesignAppPhase::Stopped, 100, 1)]);
    store.report("ws-1", "f1", make_report("web", "/", FrameErrorServerKind::App, Some("boom")));
    assert!(store.error_for("ws-1", "f1", Some("/")).is_none());
}

/// ts: a read with the frame's route changed, or the frame gone, drops the entry
#[test]
fn read_with_route_changed_or_frame_gone_drops_entry() {
    let mut store = DesignAppFrameErrors::new();
    store.sync_status("ws-1", &[app_status("ws-1", "web", DesignAppPhase::Running, 100, 1)]);
    store.report("ws-1", "f1", make_report("web", "/a", FrameErrorServerKind::App, Some("boom")));

    assert!(store.error_for("ws-1", "f1", Some("/b")).is_none());
    assert!(store.error_for("ws-1", "f1", Some("/a")).is_none());

    store.report("ws-1", "f1", make_report("web", "/a", FrameErrorServerKind::App, Some("boom")));
    store.report("ws-1", "f2", make_report("web", "/a", FrameErrorServerKind::App, Some("keep")));
    store.retain("ws-1", &HashSet::from(["f2".to_owned()]));
    assert!(store.error_for("ws-1", "f1", Some("/a")).is_none());
    assert!(store.error_for("ws-1", "f2", Some("/a")).is_some());
}

/// ts: forgetting a workspace drops its entries and runs
#[test]
fn forget_workspace_drops_entries_and_runs() {
    let mut store = DesignAppFrameErrors::new();
    store.sync_status("ws-1", &[app_status("ws-1", "web", DesignAppPhase::Running, 100, 1)]);
    store.report("ws-1", "f1", make_report("web", "/", FrameErrorServerKind::App, Some("boom")));
    store.forget_workspace("ws-1");
    assert!(store.error_for("ws-1", "f1", Some("/")).is_none());
    store.report("ws-1", "f1", make_report("web", "/", FrameErrorServerKind::App, Some("boom2")));
    assert!(store.error_for("ws-1", "f1", Some("/")).is_none());
}

/// ts: Main n4: board and app errors clear independently by stored server kind regardless of route prefix
#[test]
fn board_and_app_errors_clear_independently_by_server_kind() {
    let mut store = DesignAppFrameErrors::new();
    store.sync_status("ws-1", &[app_status("ws-1", "web", DesignAppPhase::Running, 100, 1)]);
    store.sync_board_status("ws-1", &[board_status("ws-1", "web", DesignAppPhase::Running, 200)]);

    store.report(
        "ws-1",
        "app-f",
        make_report("web", "/__aiden/card?foo=1", FrameErrorServerKind::App, Some("app err")),
    );
    store.report("ws-1", "board-f", make_report("web", "/custom", FrameErrorServerKind::Board, Some("board err")));

    // Stopping board clears ONLY board-f
    store.sync_board_status("ws-1", &[board_status("ws-1", "web", DesignAppPhase::Stopped, 200)]);
    assert!(store.error_for("ws-1", "board-f", Some("/custom")).is_none());
    assert_eq!(
        store.error_for("ws-1", "app-f", Some("/__aiden/card?foo=1")).map(|e| e.message),
        Some("app err".to_owned())
    );

    // Restart board, record board error, stop app -> clears ONLY app-f
    store.sync_board_status("ws-1", &[board_status("ws-1", "web", DesignAppPhase::Running, 300)]);
    store.report("ws-1", "board-f", make_report("web", "/custom", FrameErrorServerKind::Board, Some("board err 2")));
    store.sync_status("ws-1", &[app_status("ws-1", "web", DesignAppPhase::Stopped, 100, 2)]);
    assert!(store.error_for("ws-1", "app-f", Some("/__aiden/card?foo=1")).is_none());
    assert_eq!(store.error_for("ws-1", "board-f", Some("/custom")).map(|e| e.message), Some("board err 2".to_owned()));
}
