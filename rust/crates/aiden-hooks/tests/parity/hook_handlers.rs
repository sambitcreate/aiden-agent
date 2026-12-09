//! port-of: main/handlers/hooks.test.ts

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_hooks::{
    HookChange, HookChangeReason, HookHandlerDeps, HookHandlers, HookOrigin, HookProposalInput, HookRawRun, HookRunFn,
    HookScope, HookService, HookServiceDeps, HookStatus, HooksOverview, HooksWorkspaceLabel,
};
use serde_json::{Value, json};
use tempfile::TempDir;

struct Fixture {
    _dir: TempDir,
    base: String,
    workspace: String,
    runs: Arc<Mutex<Vec<String>>>,
    broadcasts: Arc<Mutex<Vec<HookChange>>>,
    handlers: HookHandlers,
    service: Option<HookService>,
    allow_sender: Arc<AtomicBool>,
}

async fn make_fixture(started: bool, env: BTreeMap<String, String>, hooks_supported: bool) -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = fs::canonicalize(dir.path()).expect("realpath").to_string_lossy().into_owned();
    let workspace = Path::new(&base).join("repo").to_string_lossy().into_owned();
    fs::create_dir_all(Path::new(&workspace).join(".aiden")).expect("mkdir");
    let runs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let runs_c = runs.clone();
    let run: HookRunFn = Arc::new(move |hook, _, _| {
        let runs_c = runs_c.clone();
        Box::pin(async move {
            runs_c.lock().expect("lock").push(hook.handler.command);
            HookRawRun {
                started_at: 0,
                duration_ms: 4,
                exit_code: Some(0),
                timed_out: false,
                output_limit_exceeded: false,
                aborted: false,
                stdout: String::new(),
                stderr: String::new(),
                spawn_error: None,
            }
        })
    });
    let service = if started {
        let mut deps = HookServiceDeps::new(Path::new(&base).join("profile/hooks"), Path::new(&base).to_path_buf());
        deps.env = env.clone();
        deps.run = Some(run);
        let svc = HookService::new(deps);
        svc.load().await.expect("load");
        Some(svc)
    } else {
        None
    };

    let broadcasts: Arc<Mutex<Vec<HookChange>>> = Arc::new(Mutex::new(Vec::new()));
    let broadcasts_c = broadcasts.clone();
    let svc_c = service.clone();
    let ws_c = workspace.clone();
    let allow_sender = Arc::new(AtomicBool::new(true));
    let allow_c = allow_sender.clone();
    let handlers = HookHandlers::new(HookHandlerDeps {
        service: Arc::new(move || svc_c.clone()),
        workspaces: Arc::new(move || {
            vec![
                HooksWorkspaceLabel { workspace_root: ws_c.clone(), name: "Repo".to_owned() },
                HooksWorkspaceLabel { workspace_root: "relative/ignored".to_owned(), name: "Ignored".to_owned() },
            ]
        }),
        broadcast: Arc::new(move |change| {
            broadcasts_c.lock().expect("lock").push(change.clone());
        }),
        env,
        hooks_supported: Arc::new(move || hooks_supported),
        require_sender: Arc::new(move || {
            if allow_c.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err("Hooks settings need the active window.".to_owned())
            }
        }),
    });

    Fixture { _dir: dir, base, workspace, runs, broadcasts, handlers, service, allow_sender }
}

impl Fixture {
    async fn invoke(&self, channel: &str, args: &[Value]) -> Result<Value, String> {
        self.allow_sender.store(true, Ordering::SeqCst);
        self.handlers.handle(channel, args).await
    }

    async fn invoke_non_window(&self, channel: &str, args: &[Value]) -> Result<Value, String> {
        self.allow_sender.store(false, Ordering::SeqCst);
        self.handlers.handle(channel, args).await
    }

    async fn list(&self) -> HooksOverview {
        let v = self.invoke("hooks:list", &[]).await.expect("list");
        serde_json::from_value(v).expect("overview")
    }
}

/// ts: the list covers global hooks and each workspace's repo file, with workspace names
#[tokio::test]
async fn list_covers_global_hooks_and_workspace_repo_files() {
    let f = make_fixture(true, BTreeMap::new(), true).await;
    fs::write(
        Path::new(&f.workspace).join(".aiden/hooks.json"),
        json!({ "hooks": { "PreToolUse": [{ "matcher": "Bash", "hooks": [{ "type": "command", "command": "./guard.sh" }] }] } }).to_string(),
    )
    .expect("w");
    let saved = f
        .invoke("hooks:save", &[json!({ "scope": { "kind": "global" }, "event": "Stop", "command": "  ./done.sh  " })])
        .await
        .expect("save");
    assert_eq!(saved["ok"], json!(true));
    assert_eq!(saved["value"]["handler"]["command"], json!("./done.sh"));

    let overview = f.list().await;
    assert!(overview.available);
    assert_eq!(
        overview.workspaces,
        vec![HooksWorkspaceLabel { workspace_root: f.workspace.clone(), name: "Repo".to_owned() }]
    );
    assert_eq!(overview.hooks.len(), 2);
    let done = overview.hooks.iter().find(|h| h.handler.command == "./done.sh").expect("done");
    assert_eq!(done.status, HookStatus::Active);
    assert_eq!(done.scope, HookScope::Global);
    let repo = overview.hooks.iter().find(|h| h.handler.command == "./guard.sh").expect("repo");
    assert_eq!(repo.status, HookStatus::WaitingForApproval);
    assert_eq!(repo.scope, HookScope::Workspace { workspace_root: f.workspace.clone() });
}

/// ts: a repo hook is approved only for the digest the owner saw
#[tokio::test]
async fn repo_hook_approved_only_for_shown_digest() {
    let f = make_fixture(true, BTreeMap::new(), true).await;
    let file = Path::new(&f.workspace).join(".aiden/hooks.json");
    fs::write(
        &file,
        json!({ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "./check.sh" }] }] } }).to_string(),
    )
    .expect("w");
    let seen = f.list().await.hooks.remove(0);

    fs::write(
        &file,
        json!({ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "./other.sh" }] }] } }).to_string(),
    )
    .expect("w");
    let current = f.list().await.hooks.remove(0);
    let stale = f.invoke("hooks:approveDigest", &[json!(current.id), json!(seen.digest)]).await.expect("ok");
    assert_eq!(stale["ok"], json!(false));
    assert_eq!(f.list().await.hooks[0].status, HookStatus::WaitingForApproval);

    let approved = f.invoke("hooks:approveDigest", &[json!(current.id), json!(current.digest)]).await.expect("ok");
    assert_eq!(approved["ok"], json!(true));
    assert_eq!(f.list().await.hooks[0].status, HookStatus::Active);
    assert!(f.broadcasts.lock().expect("lock").iter().any(|c| c.reason == HookChangeReason::Hooks));

    assert!(f.invoke("hooks:approveDigest", &[json!(current.id)]).await.is_err());
    assert!(f.invoke("hooks:approveDigest", &[json!(current.id), json!("ABC")]).await.is_err());
}

/// ts: save refuses hooks for folders that are not workspaces, and bad fields
#[tokio::test]
async fn save_refuses_non_workspace_folders_and_bad_fields() {
    let f = make_fixture(true, BTreeMap::new(), true).await;
    let elsewhere = Path::new(&f.base).join("elsewhere").to_string_lossy().into_owned();
    let bad_requests = vec![
        json!({ "scope": { "kind": "workspace", "workspaceRoot": elsewhere }, "event": "Stop", "command": "./x.sh" }),
        json!({ "scope": { "kind": "workspace", "workspaceRoot": "repo" }, "event": "Stop", "command": "./x.sh" }),
        json!({ "scope": { "kind": "chat", "chatId": "c" }, "event": "Stop", "command": "./x.sh" }),
        json!({ "scope": { "kind": "global" }, "event": "TeammateIdle", "command": "./x.sh" }),
        json!({ "scope": { "kind": "global" }, "event": "Stop", "command": "   " }),
        json!({ "scope": { "kind": "global" }, "event": "Stop", "command": "a\u{0000}b" }),
        json!({ "scope": { "kind": "global" }, "event": "Stop", "command": "x".repeat(4097) }),
        json!({ "scope": { "kind": "global" }, "event": "Stop", "command": "./x.sh", "timeout": 121 }),
        json!({ "scope": { "kind": "global" }, "event": "Stop", "command": "./x.sh", "timeout": 1.5 }),
        json!({ "scope": { "kind": "global" }, "event": "Stop", "command": "./x.sh", "failClosed": true }),
        json!({ "scope": { "kind": "global" }, "event": "PreToolUse", "command": "./x.sh", "failClosed": "yes" }),
        json!({ "scope": { "kind": "global" }, "event": "Stop", "command": "./x.sh", "async": "yes" }),
        json!({ "scope": { "kind": "global" }, "event": "Stop", "command": "./x.sh", "async": true, "timeout": 601 }),
        json!({ "scope": { "kind": "global" }, "event": "PreToolUse", "command": "./x.sh", "async": true, "failClosed": true }),
        Value::Null,
    ];
    for req in bad_requests {
        let err = f.invoke("hooks:save", std::slice::from_ref(&req)).await.expect_err(&format!("should refuse {req}"));
        assert!(err.contains("Invalid hooks request"));
    }
    assert!(f.list().await.hooks.is_empty());

    let ws_hook = f
        .invoke(
            "hooks:save",
            &[json!({
                "scope": { "kind": "workspace", "workspaceRoot": format!("{}/", f.workspace) },
                "event": "PreToolUse",
                "matcher": "Bash",
                "command": "./guard.sh",
                "timeout": 10,
                "failClosed": true,
                "name": "Guard"
            })],
        )
        .await
        .expect("ok");
    assert_eq!(ws_hook["ok"], json!(true));
    assert_eq!(ws_hook["value"]["scope"], json!({ "kind": "workspace", "workspaceRoot": f.workspace }));
    assert_eq!(ws_hook["value"]["handler"]["failClosed"], json!(true));
    assert_eq!(ws_hook["value"]["handler"]["timeout"], json!(10.0));
    assert_eq!(ws_hook["value"]["name"], json!("Guard"));
}

/// ts: switches, pause, delete and the run log go through the service; Test runs once per call
#[tokio::test]
async fn switches_pause_delete_run_log_and_test() {
    let f = make_fixture(true, BTreeMap::new(), true).await;
    let saved = f
        .invoke("hooks:save", &[json!({ "scope": { "kind": "global" }, "event": "Stop", "command": "./done.sh" })])
        .await
        .expect("save");
    let id = saved["value"]["id"].as_str().expect("id").to_owned();
    let digest = saved["value"]["digest"].as_str().expect("digest").to_owned();

    assert_eq!(f.invoke("hooks:setEnabled", &[json!(id), json!(false)]).await.expect("ok"), json!(true));
    assert_eq!(f.list().await.hooks[0].status, HookStatus::Disabled);
    assert!(f.invoke("hooks:setEnabled", &[json!(id), json!("false")]).await.is_err());
    assert_eq!(f.invoke("hooks:setEnabled", &[json!(id), json!(true)]).await.expect("ok"), json!(true));
    assert_eq!(f.invoke("hooks:setEnabled", &[json!("global:missing"), json!(false)]).await.expect("ok"), json!(false));

    assert_eq!(f.invoke("hooks:setPaused", &[json!(true)]).await.expect("ok"), json!(true));
    assert!(f.list().await.paused);
    assert!(f.invoke("hooks:setPaused", &[json!(1)]).await.is_err());
    let _ = f.invoke("hooks:setPaused", &[json!(false)]).await.expect("ok");

    assert!(f.runs.lock().expect("lock").is_empty());
    assert!(f.invoke("hooks:test", &[json!(id)]).await.is_err());
    let stale = f.invoke("hooks:test", &[json!(id), json!("0".repeat(64))]).await.expect("ok");
    assert_eq!(stale["ok"], json!(false));
    assert!(stale["reason"].as_str().is_some_and(|r| r.contains("changed since it was shown")));
    assert!(f.runs.lock().expect("lock").is_empty());

    let tested = f.invoke("hooks:test", &[json!(id), json!(digest)]).await.expect("ok");
    assert_eq!(tested["ok"], json!(true));
    assert_eq!(tested["value"]["exitCode"], json!(0));
    assert_eq!(*f.runs.lock().expect("lock"), vec!["./done.sh"]);
    assert!(f.invoke("hooks:runLog", &[json!(id)]).await.expect("ok").is_array());

    let deleted = f.invoke("hooks:delete", &[json!(id)]).await.expect("ok");
    assert_eq!(deleted["ok"], json!(true));
    assert!(f.list().await.hooks.is_empty());
    for bad in [json!(""), json!(7), json!("x".repeat(301)), json!("a\nb")] {
        assert!(f.invoke("hooks:delete", &[bad]).await.is_err());
    }
}

/// ts: agent proposals are listed, then approved or rejected by id
#[tokio::test]
async fn agent_proposals_listed_approved_or_rejected() {
    let f = make_fixture(true, BTreeMap::new(), true).await;
    let svc = f.service.as_ref().expect("svc");
    let keep = svc
        .propose_hook(HookProposalInput {
            scope: HookScope::Chat { chat_id: "chat-1".to_owned() },
            event: "Stop".to_owned(),
            matcher: None,
            handler: Some(json!({ "type": "command", "command": "./keep.sh" })),
            name: None,
            existing_id: None,
            delete: false,
            origin: HookOrigin::Agent,
        })
        .await
        .expect("keep");
    let drop_p = svc
        .propose_hook(HookProposalInput {
            scope: HookScope::Chat { chat_id: "chat-1".to_owned() },
            event: "Stop".to_owned(),
            matcher: None,
            handler: Some(json!({ "type": "command", "command": "./drop.sh" })),
            name: None,
            existing_id: None,
            delete: false,
            origin: HookOrigin::Agent,
        })
        .await
        .expect("drop");

    let mut prop_ids: Vec<String> = f.list().await.proposals.into_iter().map(|p| p.id).collect();
    prop_ids.sort();
    let mut expected = vec![keep.id.clone(), drop_p.id.clone()];
    expected.sort();
    assert_eq!(prop_ids, expected);
    assert!(f.list().await.hooks.is_empty());

    assert_eq!(f.invoke("hooks:rejectProposal", &[json!(drop_p.id)]).await.expect("ok"), json!(true));
    let approved = f.invoke("hooks:approveProposal", &[json!(keep.id)]).await.expect("ok");
    assert_eq!(approved["ok"], json!(true));
    let overview = f.list().await;
    assert!(overview.proposals.is_empty());
    assert_eq!(overview.hooks.len(), 1);
    assert_eq!(overview.hooks[0].handler.command, "./keep.sh");
    assert_eq!(overview.hooks[0].status, HookStatus::Active);
    assert!(f.broadcasts.lock().expect("lock").iter().any(|c| c.reason == HookChangeReason::Proposals));

    let again = f.invoke("hooks:approveProposal", &[json!(keep.id)]).await.expect("ok");
    assert_eq!(again["ok"], json!(false));
    assert!(f.invoke("hooks:approveProposal", &[json!({ "id": keep.id })]).await.is_err());
}

/// ts: an async hook may run up to 600 seconds; one Aiden waits for stops at 120
#[tokio::test]
async fn async_hook_up_to_600s_sync_stops_at_120() {
    let f = make_fixture(true, BTreeMap::new(), true).await;
    let bg = f
        .invoke(
            "hooks:save",
            &[json!({ "scope": { "kind": "global" }, "event": "Stop", "command": "./slow.sh", "async": true, "timeout": 600 })],
        )
        .await
        .expect("ok");
    assert_eq!(bg["ok"], json!(true));
    assert_eq!(bg["value"]["handler"]["async"], json!(true));
    assert_eq!(bg["value"]["handler"]["timeout"], json!(600.0));
    assert!(
        f.invoke(
            "hooks:save",
            &[json!({ "scope": { "kind": "global" }, "event": "Stop", "command": "./slow.sh", "timeout": 600 })]
        )
        .await
        .is_err()
    );
}

/// ts: a hook that can never fire for its scope is refused with the reason
#[tokio::test]
async fn hook_that_never_fires_for_scope_is_refused() {
    let f = make_fixture(true, BTreeMap::new(), true).await;
    let saved = f
        .invoke(
            "hooks:save",
            &[json!({ "scope": { "kind": "workspace", "workspaceRoot": f.workspace }, "event": "RoutineRun", "command": "./r.sh" })],
        )
        .await
        .expect("ok");
    assert_eq!(saved["ok"], json!(false));
    assert!(saved["reason"].as_str().is_some_and(|r| r.contains("RoutineRun hooks never run for a workspace")));
    assert!(f.list().await.hooks.is_empty());
}

/// ts: on a host that can't run hooks nothing is listed and every change is refused
#[tokio::test]
async fn unsupported_host_lists_nothing_and_refuses_changes() {
    let f = make_fixture(true, BTreeMap::new(), false).await;
    let overview = f.list().await;
    assert!(!overview.available);
    assert!(overview.hooks.is_empty());
    assert!(
        f.invoke("hooks:save", &[json!({ "scope": { "kind": "global" }, "event": "Stop", "command": "./x.sh" })])
            .await
            .expect_err("err")
            .contains("need macOS or Linux")
    );
    assert!(f.invoke("hooks:setPaused", &[json!(true)]).await.expect_err("err").contains("need macOS or Linux"));
}

/// ts: before the service starts the list says so, and writes are refused
#[tokio::test]
async fn before_service_starts_list_says_so_and_writes_refused() {
    let mut env = BTreeMap::new();
    env.insert("AIDEN_HOOKS".to_owned(), "0".to_owned());
    let f = make_fixture(false, env, true).await;
    let overview = f.list().await;
    assert!(!overview.available);
    assert!(overview.disabled_by_environment);
    assert!(f.invoke("hooks:setPaused", &[json!(true)]).await.expect_err("err").contains("still starting"));
}

/// ts: every hooks channel refuses a sender that is not an Aiden window before touching the service
#[tokio::test]
async fn every_channel_refuses_non_window_sender() {
    let f = make_fixture(true, BTreeMap::new(), true).await;
    fs::write(
        Path::new(&f.workspace).join(".aiden/hooks.json"),
        json!({ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "./check.sh" }] }] } }).to_string(),
    )
    .expect("w");
    let repo = f.list().await.hooks.remove(0);
    let before = f.broadcasts.lock().expect("lock").len();

    let calls: Vec<(&str, Vec<Value>)> = vec![
        ("hooks:list", vec![]),
        ("hooks:save", vec![json!({ "scope": { "kind": "global" }, "event": "Stop", "command": "./x.sh" })]),
        ("hooks:approveDigest", vec![json!(repo.id), json!(repo.digest)]),
        ("hooks:setEnabled", vec![json!(repo.id), json!(false)]),
        ("hooks:setPaused", vec![json!(true)]),
        ("hooks:test", vec![json!(repo.id), json!(repo.digest)]),
        ("hooks:runLog", vec![json!(repo.id)]),
        ("hooks:delete", vec![json!(repo.id)]),
        ("hooks:approveProposal", vec![json!("proposal-1")]),
        ("hooks:rejectProposal", vec![json!("proposal-1")]),
    ];
    for (channel, args) in calls {
        let err = f.invoke_non_window(channel, &args).await.expect_err(channel);
        assert!(err.contains("need the active window"), "{channel}: {err}");
    }
    assert!(f.runs.lock().expect("lock").is_empty());
    assert_eq!(f.broadcasts.lock().expect("lock").len(), before);
    let after = f.list().await;
    assert!(!after.paused);
    assert_eq!(after.hooks[0].status, HookStatus::WaitingForApproval);
}
