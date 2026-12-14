//! port-of: main/services/aiden-remote-router.test.ts
//!
//! v0.4 desktop-controller host routes and peer route trust disclosure cases.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_json::{Value, json};
use aiden_remote_host::state::DeviceType;
use base64::Engine as _;

use crate::aiden_remote_router::sse_text;
use crate::support::{App, Options, RecordingHostRuns, error_code};

const HOST_GRANTS: &[&str] = &["server:read", "chat:read", "chat:write", "host:events", "runs:observe", "runs:control"];

fn string_list(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default()
}

/// ts: a desktop without the grants is refused on every host route
#[tokio::test]
async fn a_desktop_without_the_grants_is_refused_on_every_host_route() {
    let mut opts = Options {
        v3: true,
        host_feed: true,
        device_type: DeviceType::Mac,
        accepts_progress: true,
        ..Options::default()
    };
    let run_calls = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    opts.host_runs = Some(RecordingHostRuns::fixture(Arc::clone(&run_calls)));
    let mac = App::new(opts).await;

    for path in ["/host/events", "/runs/run-1/events"] {
        let response = mac.get(path).await;
        assert_eq!(response.status, 403, "{path}");
    }
    let cancel = mac
        .send(App::authed("POST", "/runs/run-1/cancel").header("idempotency-key", &"k".repeat(16)).json(&json!({})))
        .await;
    assert_eq!(cancel.status, 403);
    assert_eq!(error_code(&cancel), "capability_denied");
    // NOTE R-peers: the run port records into its own list, so both lists must stay clean.
    let recorded = mac.calls.lock().unwrap();
    assert!(!recorded.iter().any(|c| c.starts_with("host-feed") || c.starts_with("run-")));
    assert!(run_calls.lock().unwrap().is_empty(), "no run port call: {:?}", run_calls.lock().unwrap());
}

/// ts: a desktop controller is told about, negotiates and reaches the host routes
#[tokio::test]
async fn a_desktop_controller_is_told_about_negotiates_and_reaches_the_host_routes() {
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut opts = Options {
        v3: true,
        host_feed: true,
        device_type: DeviceType::Linux,
        accepts_progress: true,
        ..Options::with(HOST_GRANTS)
    };
    opts.host_runs = Some(RecordingHostRuns::fixture(Arc::clone(&calls)));
    let mac = App::new(opts).await;

    let server = mac.get("/server").await.json().unwrap();
    let caps = string_list(&server, "capabilities");
    let server_caps = string_list(&server, "serverCapabilities");
    let features = string_list(&server, "features");
    for capability in ["host:events", "runs:observe", "runs:control"] {
        assert!(caps.iter().any(|c| c == capability), "{capability}");
        assert!(server_caps.iter().any(|c| c == capability), "{capability}");
    }
    for feature in ["host-events-v1", "run-streams-v1", "run-control-v1", "chat-messages-window-v1"] {
        assert!(features.iter().any(|f| f == feature), "{feature}");
    }

    let feed = mac.send(App::authed("GET", "/host/events").header("last-event-id", "epoch_a:12")).await;
    assert_eq!(feed.status, 200);
    let _ = sse_text(feed).await;
    let disagreeing =
        mac.send(App::authed("GET", "/host/events?after=epoch_a:11").header("last-event-id", "epoch_a:12")).await;
    assert_eq!(disagreeing.status, 400);

    let run = mac.send(App::authed("GET", "/runs/run-1/events").header("last-event-id", "7")).await;
    assert_eq!(run.status, 200);
    let _ = sse_text(run).await;
    let gone = mac.get("/runs/run-old/events").await;
    assert_eq!(gone.status, 404);
    assert_eq!(error_code(&gone), "run_gone");
    let resumed_current =
        mac.send(App::authed("GET", "/chats/chat-1/runs/current/events").header("last-event-id", "3")).await;
    assert_eq!(resumed_current.status, 400);

    let keyless = mac.send(App::authed("POST", "/runs/run-1/cancel").json(&json!({}))).await;
    assert_eq!(keyless.status, 400);
    let cancelled = mac
        .send(App::authed("POST", "/runs/run-1/cancel").header("idempotency-key", "key-cancel-000001").json(&json!({})))
        .await;
    assert_eq!(cancelled.status, 202);
    assert_eq!(cancelled.json().unwrap().get("cancelRequested").and_then(Value::as_bool), Some(true));

    let mut observed: Vec<String> = mac
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.starts_with("host-feed") || c.starts_with("run-"))
        .cloned()
        .collect();
    observed.extend(calls.lock().unwrap().iter().cloned());
    assert_eq!(
        observed,
        vec![
            "host-feed:device-authorized-12345678:epoch_a:12".to_owned(),
            "run-events:device-authorized-12345678:run-1:7".to_owned(),
            "run-cancel:device-authorized-12345678:run-1:key-cancel-000001".to_owned(),
        ]
    );

    let negotiate =
        mac.send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["runs:observe"]}))).await;
    assert_eq!(negotiate.status, 200);
}

/// ts: route trust is disclosed only after desktop authentication
#[tokio::test]
async fn route_trust_is_disclosed_only_after_desktop_authentication() {
    let spki = format!("sha256/{}", base64::engine::general_purpose::STANDARD.encode([0u8; 32]));
    for device_type in [DeviceType::Mac, DeviceType::Linux, DeviceType::Iphone, DeviceType::Android] {
        let reads = Arc::new(AtomicUsize::new(0));
        let route = json!({
            "endpoint": "https://peer.fixture.ts.net/api/aiden/v1",
            "serverSpkiSha256": spki.as_str(),
        });
        let route_clone = route.clone();
        let reads_clone = Arc::clone(&reads);
        let app = App::new(Options {
            device_type,
            peer_routes: Some(Arc::new(move || {
                let reads = Arc::clone(&reads_clone);
                let route = route_clone.clone();
                Box::pin(async move {
                    reads.fetch_add(1, Ordering::SeqCst);
                    Ok(vec![route])
                })
            })),
            ..Options::default()
        })
        .await;

        let public_response = app.send(App::anon("GET", "/health?detail=host")).await;
        assert!(public_response.json().unwrap().get("peerRoutes").is_none());
        assert_eq!(reads.load(Ordering::SeqCst), 0, "discovery cannot read route trust");

        let rejected = app.send(App::anon("GET", "/server")).await;
        assert_ne!(rejected.status, 200);
        assert_eq!(reads.load(Ordering::SeqCst), 0, "unauthenticated requests cannot read route trust");

        let response = app.get("/server").await;
        assert_eq!(response.status, 200);
        let server = response.json().unwrap();
        let features = string_list(&server, "features");
        if matches!(device_type, DeviceType::Mac | DeviceType::Linux) {
            assert_eq!(server.get("peerRoutes"), Some(&json!([route])));
            assert!(features.iter().any(|f| f == "peer-routes-v1"));
            assert_eq!(reads.load(Ordering::SeqCst), 1);
        } else {
            assert!(server.get("peerRoutes").is_none());
            assert!(!features.iter().any(|f| f == "peer-routes-v1"));
            assert_eq!(reads.load(Ordering::SeqCst), 0, "phone requests cannot trigger route discovery");
        }
    }
}

/// ts: revision 71: a workspace's saved pages list by name and open as sandboxed snapshots, never by path
#[tokio::test]
async fn revision_71_saved_pages_list_by_name_and_open_as_sandboxed_snapshots_never_by_path() {
    use aiden_artifacts::types::WorkspaceArtifactView;
    use aiden_remote_server::workspace_artifacts::{
        AIDEN_REMOTE_WORKSPACE_ARTIFACT_TITLE_MAX_CHARS, AidenRemoteWorkspaceArtifactService, VISUAL_VIEWER_CSP,
        VisualViewerAppearance, VisualViewerSource, WorkspaceArtifactListFn, WorkspaceArtifactRenderFn,
    };

    fn page(id: &str, title: &str, updated_at: u64) -> WorkspaceArtifactView {
        serde_json::from_value(serde_json::json!({
            "artifact": {
                "version": 1,
                "id": id,
                "workspaceId": "workspace-1",
                "visual": {
                    "version": 1,
                    "kind": "ui",
                    "id": id,
                    "title": title,
                    "catalogVersion": 1,
                    "tree": { "k": "0", "t": "Visual", "c": [] },
                    "fallbackText": title,
                    "dataJson": r#"{"label":"Static"}"#
                },
                "markup": "<Visual />",
                "sources": [{
                    "name": "metrics",
                    "kind": "shell",
                    "command": "echo ok",
                    "parse": "json"
                }],
                "actions": [],
                "refresh": { "onOpen": false },
                "revision": 1,
                "createdAt": updated_at,
                "updatedAt": updated_at
            },
            "snapshot": {
                "revision": 1,
                "refreshedAt": updated_at,
                "sources": {
                    "metrics": {
                        "status": "ok",
                        "at": updated_at,
                        "dataJson": r#"{"count":3}"#
                    }
                }
            },
            "digest": "digest"
        }))
        .expect("fixture view")
    }

    let long_prefix: String = "Quarterly revenue by region "
        .repeat(10)
        .chars()
        .take(AIDEN_REMOTE_WORKSPACE_ARTIFACT_TITLE_MAX_CHARS - 1)
        .collect();
    let long_title = format!("{long_prefix}é");
    let listed: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let rendered: Arc<std::sync::Mutex<Vec<(VisualViewerSource, VisualViewerAppearance)>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let views = Arc::new(vec![
        page("artifact_fixture_01", "Weekly metrics", 1_787_077_200_000), // 2026-08-18T18:20:00.000Z
        page("artifact_fixture_02", "Release checklist", 1_787_148_000_000), // 2026-08-19T14:00:00.000Z
        page("artifact/../escape", "Unsafe id", 1_787_184_000_000),       // 2026-08-20T00:00:00.000Z
        page("artifact_fixture_03", &long_title, 1_786_957_200_000),      // 2026-08-17T09:00:00.000Z
    ]);

    let make_service = |render_enabled: bool| {
        let listed = Arc::clone(&listed);
        let rendered = Arc::clone(&rendered);
        let views = Arc::clone(&views);
        let list_fn: WorkspaceArtifactListFn = Arc::new(move |workspace_id| {
            let listed = Arc::clone(&listed);
            let views = Arc::clone(&views);
            Box::pin(async move {
                listed.lock().unwrap().push(workspace_id);
                Ok((*views).clone())
            })
        });
        let render_fn: Option<WorkspaceArtifactRenderFn> = render_enabled.then(|| {
            let f: WorkspaceArtifactRenderFn = Arc::new(move |source, appearance| {
                let rendered = Arc::clone(&rendered);
                Box::pin(async move {
                    let title = match &source {
                        VisualViewerSource::Ui { title, .. } | VisualViewerSource::Html { title, .. } => title.clone(),
                    };
                    rendered.lock().unwrap().push((source, appearance));
                    Ok(format!("<!DOCTYPE html><title>{title}</title>{}", "<p>page</p>".repeat(400)))
                })
            });
            f
        });
        Arc::new(AidenRemoteWorkspaceArtifactService::new(list_fn, render_fn))
    };

    let app = App::new(Options {
        capabilities: vec!["server:read", "workspace:read"],
        workspace_artifacts: Some(make_service(true)),
        ..Options::default()
    })
    .await;

    let response = app.get("/workspaces/workspace-1/artifacts").await;
    assert_eq!(response.status, 200);
    let body = response.json().unwrap();
    assert_eq!(
        body.get("artifacts"),
        Some(&json!([
            { "id": "artifact_fixture_02", "title": "Release checklist", "kind": "page", "updatedAt": "2026-08-19T14:00:00.000Z" },
            { "id": "artifact_fixture_01", "title": "Weekly metrics", "kind": "page", "updatedAt": "2026-08-18T18:20:00.000Z" },
            { "id": "artifact_fixture_03", "title": long_title.as_str(), "kind": "page", "updatedAt": "2026-08-17T09:00:00.000Z" },
        ]))
    );
    assert!(!aiden_json::to_string(&body).contains("markup"), "only the summary leaves the host");

    let document = app
        .send(
            App::authed("GET", "/workspaces/workspace-1/artifacts/artifact_fixture_01/document?scheme=dark")
                .header("accept-encoding", "identity"),
        )
        .await;
    assert_eq!(document.status, 200);
    assert!(document.header("content-type").unwrap_or("").starts_with("text/html"));
    assert_eq!(document.header("content-security-policy"), Some(VISUAL_VIEWER_CSP));
    let etag = document.header("etag").expect("etag").to_owned();
    let html = String::from_utf8(document.body_bytes()).expect("utf8 html");
    assert!(html.contains("<title>Weekly metrics</title>"), "{html}");
    {
        let r = rendered.lock().unwrap();
        let (VisualViewerSource::Ui { visual, .. }, appearance) = &r[0] else {
            panic!("expected Ui source");
        };
        assert_eq!(appearance.scheme, "dark");
        let parsed: serde_json::Value =
            serde_json::from_str(visual.data_json.as_deref().expect("data_json")).expect("json");
        assert_eq!(parsed, serde_json::json!({ "label": "Static", "metrics": { "count": 3 } }));
    }

    let again = app
        .send(
            App::authed("GET", "/workspaces/workspace-1/artifacts/artifact_fixture_01/document?scheme=dark")
                .header("if-none-match", &etag),
        )
        .await;
    assert_eq!(again.status, 304);

    assert_eq!(app.get("/workspaces/workspace-1/artifacts/artifact_fixture_03/document").await.status, 200);
    assert_eq!(app.get("/workspaces/workspace-1/artifacts/artifact_missing/document").await.status, 404);
    assert_eq!(
        app.get("/workspaces/workspace-1/artifacts/artifact_fixture_01/document?scheme=sepia").await.status,
        400
    );

    let before = listed.lock().unwrap().len();
    assert_eq!(app.get("/workspaces/workspace-hidden/artifacts").await.status, 404);
    assert_eq!(app.get("/workspaces/workspace-hidden/artifacts/artifact_fixture_01/document").await.status, 404);
    assert_eq!(listed.lock().unwrap().len(), before, "a hidden workspace's store is never read");

    let no_read = App::new(Options {
        capabilities: vec!["server:read"],
        workspace_artifacts: Some(make_service(true)),
        ..Options::default()
    })
    .await;
    assert_eq!(no_read.get("/workspaces/workspace-1/artifacts").await.status, 403);

    let list_only = App::new(Options {
        capabilities: vec!["server:read", "workspace:read"],
        workspace_artifacts: Some(make_service(false)),
        ..Options::default()
    })
    .await;
    assert_eq!(list_only.get("/workspaces/workspace-1/artifacts").await.status, 200);
    assert_eq!(list_only.get("/workspaces/workspace-1/artifacts/artifact_fixture_01/document").await.status, 404);

    let unwired = App::new(Options { capabilities: vec!["server:read", "workspace:read"], ..Options::default() }).await;
    assert_eq!(unwired.get("/workspaces/workspace-1/artifacts").await.status, 404);
}
