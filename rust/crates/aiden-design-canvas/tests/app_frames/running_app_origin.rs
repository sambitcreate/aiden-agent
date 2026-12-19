//! port-of: main/services/design-canvas/app-frames/running-app-origin.test.ts

use std::collections::HashMap;
use std::sync::Arc;

use aiden_design_canvas::app_frames::running_app_origin::{
    AppOriginOwner, BoardOriginOwner, BoardServerTag, RunningAppProvider, RunningAppServers, RunningBoardProvider,
    running_app_origin, running_board_origin,
};
use aiden_design_canvas::app_frames::support::{BoxFuture, DesignBoardRuntime, DesignBoardSnapshot, DesignBoardStatus};
use aiden_design_core::design_app::{
    DesignAppPhase, DesignAppSource, DesignAppStatus, DesignAppsSnapshot, DesignAppsTarget,
};

struct StubApps {
    apps: Vec<DesignAppStatus>,
    owners: HashMap<String, AppOriginOwner>,
}

impl RunningAppProvider for StubApps {
    fn snapshot<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, DesignAppsSnapshot> {
        let apps = self.apps.clone();
        let ws = workspace_id.to_owned();
        Box::pin(async move {
            DesignAppsSnapshot {
                workspace_id: ws,
                target: DesignAppsTarget::Single,
                apps,
                candidates: Vec::new(),
                chosen: Vec::new(),
            }
        })
    }

    fn app_for_origin(&self, origin: &str) -> Option<AppOriginOwner> {
        self.owners.get(origin).cloned()
    }
}

struct StubBoards {
    boards: Vec<DesignBoardStatus>,
    owners: HashMap<String, BoardOriginOwner>,
}

impl RunningBoardProvider for StubBoards {
    fn snapshot<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, DesignBoardSnapshot> {
        let boards = self.boards.clone();
        let ws = workspace_id.to_owned();
        Box::pin(async move { DesignBoardSnapshot { workspace_id: ws, boards } })
    }

    fn board_for_origin(&self, origin: &str) -> Option<BoardOriginOwner> {
        self.owners.get(origin).cloned()
    }
}

fn app_status(ws: &str, root: &str, phase: DesignAppPhase, origin: Option<&str>) -> DesignAppStatus {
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
        since: 1,
        origin: origin.map(str::to_owned),
        port: Some(5173),
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        mock: None,
        revision: 1,
    }
}

fn board_status(ws: &str, root: &str, phase: DesignAppPhase, origin: Option<&str>) -> DesignBoardStatus {
    DesignBoardStatus {
        workspace_id: ws.to_owned(),
        app_root: root.to_owned(),
        framework: None,
        framework_label: Some("Vite".to_owned()),
        phase,
        since: 1,
        origin: origin.map(str::to_owned),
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

/// ts: the running app's origin, when its holder ties it back to the same workspace and app root
#[tokio::test]
async fn running_origin_matches_holder() {
    let mut owners = HashMap::new();
    owners.insert(
        "http://127.0.0.1:5173".to_owned(),
        AppOriginOwner { workspace_id: "ws-1".to_owned(), app_root: "web".to_owned() },
    );
    let servers = RunningAppServers {
        apps: Arc::new(StubApps {
            apps: vec![app_status("ws-1", "web", DesignAppPhase::Running, Some("http://127.0.0.1:5173"))],
            owners,
        }),
        boards: None,
    };
    assert_eq!(running_app_origin(&servers, "ws-1", "web").await.as_deref(), Some("http://127.0.0.1:5173"));
}

/// ts: an origin whose holder is gone, or whose app root or workspace differs, isn't running
#[tokio::test]
async fn missing_or_mismatched_holder_returns_none() {
    let origin = "http://127.0.0.1:5173";
    let base_apps = vec![app_status("ws-1", "web", DesignAppPhase::Running, Some(origin))];

    let no_holder = RunningAppServers {
        apps: Arc::new(StubApps { apps: base_apps.clone(), owners: HashMap::new() }),
        boards: None,
    };
    assert_eq!(running_app_origin(&no_holder, "ws-1", "web").await, None);

    let mut other_root = HashMap::new();
    other_root
        .insert(origin.to_owned(), AppOriginOwner { workspace_id: "ws-1".to_owned(), app_root: "docs".to_owned() });
    let wrong_root =
        RunningAppServers { apps: Arc::new(StubApps { apps: base_apps.clone(), owners: other_root }), boards: None };
    assert_eq!(running_app_origin(&wrong_root, "ws-1", "web").await, None);

    let mut other_ws = HashMap::new();
    other_ws.insert(origin.to_owned(), AppOriginOwner { workspace_id: "ws-2".to_owned(), app_root: "web".to_owned() });
    let wrong_ws = RunningAppServers { apps: Arc::new(StubApps { apps: base_apps, owners: other_ws }), boards: None };
    assert_eq!(running_app_origin(&wrong_ws, "ws-1", "web").await, None);
}

/// ts: a stopped app, another app root, or an origin that isn't loopback isn't running
#[tokio::test]
async fn stopped_other_root_or_non_loopback_returns_none() {
    let mut owners = HashMap::new();
    owners.insert(
        "http://127.0.0.1:5173".to_owned(),
        AppOriginOwner { workspace_id: "ws-1".to_owned(), app_root: "web".to_owned() },
    );
    owners.insert(
        "https://example.com".to_owned(),
        AppOriginOwner { workspace_id: "ws-1".to_owned(), app_root: "ext".to_owned() },
    );
    let servers = RunningAppServers {
        apps: Arc::new(StubApps {
            apps: vec![
                app_status("ws-1", "web", DesignAppPhase::Stopped, Some("http://127.0.0.1:5173")),
                app_status("ws-1", "ext", DesignAppPhase::Running, Some("https://example.com")),
            ],
            owners,
        }),
        boards: None,
    };
    assert_eq!(running_app_origin(&servers, "ws-1", "web").await, None);
    assert_eq!(running_app_origin(&servers, "ws-1", "other").await, None);
    assert_eq!(running_app_origin(&servers, "ws-1", "ext").await, None);
}

/// ts: 6a (S408, M5): runningBoardOrigin is kind-strict and verifies boardForOrigin server=board
#[tokio::test]
async fn running_board_origin_is_kind_strict() {
    let origin = "http://127.0.0.1:5200";
    let mut good_owners = HashMap::new();
    good_owners.insert(
        origin.to_owned(),
        BoardOriginOwner { workspace_id: "ws-1".to_owned(), app_root: "web".to_owned(), server: BoardServerTag::Board },
    );
    let good: Arc<dyn RunningBoardProvider> = Arc::new(StubBoards {
        boards: vec![board_status("ws-1", "web", DesignAppPhase::Running, Some(origin))],
        owners: good_owners,
    });
    assert_eq!(running_board_origin(Some(&good), "ws-1", "web").await.as_deref(), Some(origin));

    let wrong_root_owners = HashMap::from([(
        origin.to_owned(),
        BoardOriginOwner {
            workspace_id: "ws-1".to_owned(),
            app_root: "other".to_owned(),
            server: BoardServerTag::Board,
        },
    )]);
    let wrong_root: Arc<dyn RunningBoardProvider> = Arc::new(StubBoards {
        boards: vec![board_status("ws-1", "web", DesignAppPhase::Running, Some(origin))],
        owners: wrong_root_owners,
    });
    assert_eq!(running_board_origin(Some(&wrong_root), "ws-1", "web").await, None);
    assert_eq!(running_board_origin(None, "ws-1", "web").await, None);
}

/// X2: canonical `DesignBoardStatus` / `DesignBoardSnapshot` round-trips TS-shaped JSON without loss
/// (omitting `frameworkLabel` when `None`, preserving `problem`, `tail`, `startedBy`, `exitCode`, `signal`).
#[test]
fn x2_design_board_status_and_snapshot_ts_json_round_trip() {
    use aiden_design_canvas::app_server_b::app_tool::DesignBoardSnapshot as AppToolSnapshot;
    use aiden_design_canvas::canvas_tools::handlers::support::DesignBoardSnapshot as HandlerSnapshot;
    use aiden_design_canvas::components::common::{
        DesignBoardSnapshot as CanonicalSnapshot, DesignBoardStatus as CanonicalStatus, DesignStartedBy,
    };
    use aiden_design_core::design_app::{DesignAppProblem, FrameworkId};

    let ts_fixture = serde_json::json!({
        "workspaceId": "ws-1",
        "boards": [
            {
                "workspaceId": "ws-1",
                "appRoot": ".",
                "phase": "crashed",
                "since": 1700000000000_u64,
                "startedBy": "person",
                "exitCode": 1,
                "signal": "SIGTERM",
                "tail": "Error: failed to boot\n",
                "problem": { "problem": "consent-declined" },
                "runtime": "app-vite",
                "revision": 4
            },
            {
                "workspaceId": "ws-1",
                "appRoot": "apps/web",
                "framework": "next",
                "frameworkLabel": "Next.js",
                "phase": "running",
                "since": 1700000000100_u64,
                "origin": "http://127.0.0.1:5200",
                "port": 5200,
                "startedBy": "aiden",
                "runtime": "bundled-vite",
                "revision": 7
            }
        ]
    });

    // All four re-export paths resolve to the exact same Rust type.
    let snap: CanonicalSnapshot = serde_json::from_value(ts_fixture.clone()).expect("valid TS snapshot");
    let snap_af: DesignBoardSnapshot = snap;
    let snap_tool: AppToolSnapshot = snap_af;
    let snap_handler: HandlerSnapshot = snap_tool;

    assert_eq!(snap_handler.workspace_id, "ws-1");
    assert_eq!(snap_handler.boards.len(), 2);

    let crashed: &CanonicalStatus = &snap_handler.boards[0];
    assert_eq!(crashed.framework, None);
    assert_eq!(crashed.framework_label, None);
    assert_eq!(crashed.started_by, Some(DesignStartedBy::Person));
    assert_eq!(crashed.exit_code, Some(Some(1)));
    assert_eq!(crashed.signal.as_deref(), Some("SIGTERM"));
    assert_eq!(crashed.tail.as_deref(), Some("Error: failed to boot\n"));
    assert_eq!(crashed.problem, Some(DesignAppProblem::ConsentDeclined));
    assert_eq!(crashed.runtime, DesignBoardRuntime::AppVite);

    let running: &CanonicalStatus = &snap_handler.boards[1];
    assert_eq!(running.framework, Some(FrameworkId::Next));
    assert_eq!(running.framework_label.as_deref(), Some("Next.js"));
    assert_eq!(running.started_by, Some(DesignStartedBy::Aiden));
    assert_eq!(running.origin.as_deref(), Some("http://127.0.0.1:5200"));
    assert_eq!(running.port, Some(5200));
    assert_eq!(running.runtime, DesignBoardRuntime::BundledVite);

    let round_tripped = serde_json::to_value(&snap_handler).expect("serialize");
    assert_eq!(round_tripped, ts_fixture);
    // Explicitly verify `frameworkLabel` is omitted when `None`.
    assert!(round_tripped["boards"][0].get("frameworkLabel").is_none());
    assert!(round_tripped["boards"][0].get("origin").is_none());
    assert!(round_tripped["boards"][1].get("problem").is_none());
    assert!(round_tripped["boards"][1].get("tail").is_none());
}
