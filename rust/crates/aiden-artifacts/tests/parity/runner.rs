//! port-of: main/services/workspace-artifacts/runner.test.ts

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_agent_core::CancelSignal;
use aiden_artifacts::argv_runner::{run_argv_plan, run_bounded_shell};
use aiden_artifacts::file_policy::{ArtifactFileError, artifact_file_allowed, read_workspace_artifact_file};
use aiden_artifacts::runner::{
    RunShellFn, WorkspaceArtifactActionResult, WorkspaceArtifactRefreshOptions, WorkspaceArtifactRunContext,
    WorkspaceArtifactRunner, WorkspaceArtifactRunnerDeps, workspace_artifact_folder_key,
};
use aiden_artifacts::store::{
    WorkspaceArtifactContent, WorkspaceArtifactStore, WorkspaceArtifactStoreOptions, WorkspaceArtifactWriteOptions,
    workspace_artifact_digest,
};
use aiden_artifacts::template::{WorkspaceArtifactArgvCommand, WorkspaceArtifactArgvStep, WorkspaceArtifactConnector};
use aiden_artifacts::types::{
    WorkspaceArtifactActionV1, WorkspaceArtifactChangeReason, WorkspaceArtifactParamType, WorkspaceArtifactParamV1,
    WorkspaceArtifactParse, WorkspaceArtifactPermission, WorkspaceArtifactRefreshV1, WorkspaceArtifactSourceResultV1,
    WorkspaceArtifactSourceStatus, WorkspaceArtifactSourceV1, WorkspaceArtifactsChangedEvent,
};
use aiden_genui_core::aiden_ui::{AIDEN_UI_CATALOG_VERSION, ChatUiVisualV1, CompileAumOptions, compile_aum};
use indexmap::IndexMap;
use regex::Regex;
use serde_json::json;
use tempfile::TempDir;

fn shell_source() -> WorkspaceArtifactSourceV1 {
    WorkspaceArtifactSourceV1::Shell {
        name: "pulls".to_owned(),
        command: r#"printf '[{"number":12}]'"#.to_owned(),
        parse: WorkspaceArtifactParse::Json,
    }
}

fn file_source() -> WorkspaceArtifactSourceV1 {
    WorkspaceArtifactSourceV1::File {
        name: "todo".to_owned(),
        file: "TODO.md".to_owned(),
        parse: WorkspaceArtifactParse::Lines,
    }
}

fn echo_action() -> WorkspaceArtifactActionV1 {
    WorkspaceArtifactActionV1 {
        name: "note".to_owned(),
        label: "Write note".to_owned(),
        command: "printf '%s' {{text}}".to_owned(),
        params: vec![WorkspaceArtifactParamV1 {
            name: "text".to_owned(),
            param_type: WorkspaceArtifactParamType::String,
        }],
    }
}

fn now_ms() -> u64 {
    aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()).max(0) as u64
}

#[derive(Default)]
struct SetupOptions {
    sources: Option<Vec<WorkspaceArtifactSourceV1>>,
    approved: bool,
    read_delay_ms: u64,
    before_read: Option<Arc<dyn Fn() + Send + Sync>>,
    persisted: Option<Box<dyn FnOnce(String) -> String>>,
    run_shell: Option<RunShellFn>,
}

struct RunnerFixture {
    _dir: TempDir,
    folder: PathBuf,
    store: WorkspaceArtifactStore,
    events: Arc<Mutex<Vec<WorkspaceArtifactsChangedEvent>>>,
    commands: Arc<Mutex<Vec<String>>>,
    button_runs: Arc<Mutex<Vec<Vec<WorkspaceArtifactArgvStep>>>>,
    runner: WorkspaceArtifactRunner,
}

impl RunnerFixture {
    fn ctx(&self, permission: WorkspaceArtifactPermission) -> WorkspaceArtifactRunContext {
        WorkspaceArtifactRunContext { folder_path: Some(self.folder.clone()), permission }
    }

    async fn digest(&self) -> String {
        self.store.get("ws1", "art1").await.unwrap().unwrap().digest
    }
}

async fn setup(opts: SetupOptions) -> RunnerFixture {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("workspace");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("TODO.md"), "ship it\n\nreview #12\n").unwrap();

    let open_store = || {
        let mut s = WorkspaceArtifactStoreOptions::new(dir.path().join("store"));
        s.new_id = Arc::new(|| "art1".to_owned());
        WorkspaceArtifactStore::new(s)
    };
    let mut store = open_store();
    let events: Arc<Mutex<Vec<WorkspaceArtifactsChangedEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let commands: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let button_runs: Arc<Mutex<Vec<Vec<WorkspaceArtifactArgvStep>>>> = Arc::new(Mutex::new(Vec::new()));

    let compiled =
        compile_aum(r#"<Visual title="PRs"><Text>{len($pulls)}</Text></Visual>"#, CompileAumOptions::default());
    let sources = opts.sources.unwrap_or_else(|| vec![shell_source(), file_source()]);
    let actions = vec![echo_action()];
    let write_opts = if opts.approved {
        WorkspaceArtifactWriteOptions {
            approved_digest: Some(workspace_artifact_digest(&sources, &actions)),
            ..Default::default()
        }
    } else {
        WorkspaceArtifactWriteOptions::default()
    };
    store
        .create(
            "ws1",
            WorkspaceArtifactContent {
                title: "PRs".to_owned(),
                description: None,
                visual: ChatUiVisualV1 {
                    version: 1,
                    kind: "ui".to_owned(),
                    id: "x".to_owned(),
                    tool_call_id: None,
                    title: "PRs".to_owned(),
                    layout: None,
                    catalog_version: AIDEN_UI_CATALOG_VERSION,
                    tree: compiled.tree.unwrap(),
                    data_json: None,
                    state: None,
                    fallback_text: String::new(),
                },
                markup: None,
                markup_dropped: false,
                initial_state: None,
                sources,
                actions,
                refresh: WorkspaceArtifactRefreshV1 { on_open: true, interval_seconds: None },
            },
            write_opts,
        )
        .await
        .unwrap();

    if let Some(transform) = opts.persisted {
        let file = dir.path().join("store/ws1.json");
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, transform(text)).unwrap();
        store = open_store();
    }

    let commands_c = commands.clone();
    let custom_shell = opts.run_shell;
    let button_runs_c = button_runs.clone();
    let events_c = events.clone();
    let read_delay = opts.read_delay_ms;
    let before_read = opts.before_read;

    let mut deps = WorkspaceArtifactRunnerDeps::production(
        store.clone(),
        Arc::new(|| aiden_core::EnvSnapshot::capture_all().iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect()),
        Arc::new(move |ev| events_c.lock().unwrap().push(ev)),
    );
    deps.run_shell = Arc::new(move |cmd, cwd, env_map, timeout_ms, max_bytes, sig| {
        commands_c.lock().unwrap().push(cmd.clone());
        if let Some(ref custom) = custom_shell {
            custom(cmd, cwd, env_map, timeout_ms, max_bytes, sig)
        } else {
            Box::pin(async move { Ok(run_bounded_shell(&cmd, &cwd, &env_map, timeout_ms, max_bytes, sig).await) })
        }
    });
    deps.run_argv = Arc::new(move |plan| {
        button_runs_c.lock().unwrap().push(plan.steps.clone());
        Box::pin(async move { Ok(run_argv_plan(plan).await) })
    });
    deps.read_file = Arc::new(move |root, file, sig| {
        let br = before_read.clone();
        Box::pin(async move {
            if read_delay > 0 {
                tokio::time::sleep(Duration::from_millis(read_delay)).await;
            }
            tokio::task::spawn_blocking(move || {
                let cb_ref: Option<&dyn Fn()> = br.as_deref().map(|f| f as &dyn Fn());
                read_workspace_artifact_file(&root, &file, sig.as_ref(), cb_ref)
            })
            .await
            .unwrap_or(Err(ArtifactFileError::Unreadable("task failed".to_owned())))
        })
    });
    let runner = WorkspaceArtifactRunner::new(deps);
    RunnerFixture { _dir: dir, folder, store, events, commands, button_runs, runner }
}

async fn until(mut check: impl FnMut() -> bool) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting");
}

fn reuse_opts(art: &aiden_artifacts::types::WorkspaceArtifactV1) -> WorkspaceArtifactRefreshOptions {
    WorkspaceArtifactRefreshOptions { reuse_from: Some((art.revision, art.sources.clone())) }
}

/// ts: a refresh runs commands in the workspace folder, reads files, and saves what it found
#[tokio::test]
async fn refresh_runs_commands_reads_files_and_saves() {
    let f = setup(SetupOptions::default()).await;
    let res = f
        .runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(res["pulls"].status, WorkspaceArtifactSourceStatus::Ok);
    assert_eq!(res["pulls"].data_json.as_deref(), Some(r#"[{"number":12}]"#));
    assert_eq!(res["todo"].status, WorkspaceArtifactSourceStatus::Ok);
    assert_eq!(res["todo"].data_json.as_deref(), Some(r#"["ship it","review #12"]"#));
    let saved = f.store.get("ws1", "art1").await.unwrap().unwrap().snapshot.unwrap();
    assert_eq!(saved.sources["pulls"].data_json.as_deref(), Some(r#"[{"number":12}]"#));
    assert_eq!(
        *f.events.lock().unwrap(),
        vec![WorkspaceArtifactsChangedEvent {
            workspace_id: "ws1".to_owned(),
            artifact_id: "art1".to_owned(),
            reason: WorkspaceArtifactChangeReason::Refreshed,
            chat_id: None,
        }]
    );
}

/// ts: under Ask, commands wait for approval while workspace files still load
#[tokio::test]
async fn under_ask_commands_wait_while_files_load() {
    let f = setup(SetupOptions::default()).await;
    let res = f
        .runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Ask),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(res["pulls"].status, WorkspaceArtifactSourceStatus::Blocked);
    assert!(res["pulls"].error.as_deref().unwrap().contains("allow"));
    assert_eq!(res["todo"].status, WorkspaceArtifactSourceStatus::Ok);
    assert!(f.commands.lock().unwrap().is_empty());
}

/// ts: an approved page runs under Ask; no access runs nothing
#[tokio::test]
async fn approved_page_runs_under_ask_none_runs_nothing() {
    let f = setup(SetupOptions { approved: true, ..Default::default() }).await;
    let ok = f
        .runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Ask),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(ok["pulls"].status, WorkspaceArtifactSourceStatus::Ok);
    let none = f
        .runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::None),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(none["pulls"].status, WorkspaceArtifactSourceStatus::Blocked);
    assert_eq!(none["todo"].status, WorkspaceArtifactSourceStatus::Blocked);
    assert_eq!(f.commands.lock().unwrap().len(), 1);
}

/// ts: a refresh after a save keeps a fresh read of a source the save left unchanged and runs the ones it changed
#[tokio::test]
async fn refresh_after_save_reuses_unchanged_fresh_source() {
    let counted = WorkspaceArtifactSourceV1::Shell {
        name: "count".to_owned(),
        command: "printf '[1,2]'".to_owned(),
        parse: WorkspaceArtifactParse::Json,
    };
    let f = setup(SetupOptions { sources: Some(vec![shell_source(), counted.clone()]), ..Default::default() }).await;
    f.runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(f.commands.lock().unwrap().len(), 2);
    let first = f.store.get("ws1", "art1").await.unwrap().unwrap();
    let save = |sources: Vec<WorkspaceArtifactSourceV1>, title: &str| {
        let mut v = first.artifact.visual.clone();
        v.title = title.to_owned();
        f.store.replace(
            "ws1",
            "art1",
            WorkspaceArtifactContent {
                title: title.to_owned(),
                description: None,
                visual: v,
                markup: None,
                markup_dropped: false,
                initial_state: None,
                sources,
                actions: vec![echo_action()],
                refresh: first.artifact.refresh.clone(),
            },
            WorkspaceArtifactWriteOptions::default(),
        )
    };
    let renamed = save(vec![shell_source(), counted], "Open PRs").await.unwrap();
    let kept = f
        .runner
        .refresh("ws1", "art1", f.ctx(WorkspaceArtifactPermission::Full), None, reuse_opts(&first.artifact))
        .await
        .unwrap();
    assert_eq!(f.commands.lock().unwrap().len(), 2);
    assert_eq!(kept["pulls"].at, first.snapshot.as_ref().unwrap().sources["pulls"].at);
    assert_eq!(kept["count"].data_json.as_deref(), Some("[1,2]"));
    assert_eq!(f.store.get("ws1", "art1").await.unwrap().unwrap().snapshot.unwrap().revision, renamed.revision);

    let changed = WorkspaceArtifactSourceV1::Shell {
        name: "count".to_owned(),
        command: "printf '[3]'".to_owned(),
        parse: WorkspaceArtifactParse::Json,
    };
    save(vec![shell_source(), changed], "Open PRs again").await.unwrap();
    let mixed = f
        .runner
        .refresh("ws1", "art1", f.ctx(WorkspaceArtifactPermission::Full), None, reuse_opts(&renamed))
        .await
        .unwrap();
    assert_eq!(&f.commands.lock().unwrap()[2..], &["printf '[3]'".to_owned()]);
    assert_eq!(mixed["count"].data_json.as_deref(), Some("[3]"));

    f.runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(f.commands.lock().unwrap().len(), 5);
}

/// ts: a refresh after a save runs a source again once its last read is older than the page's refresh interval
#[tokio::test]
async fn refresh_after_save_reruns_source_older_than_interval() {
    let f = setup(SetupOptions { sources: Some(vec![shell_source()]), ..Default::default() }).await;
    let before = f.store.get("ws1", "art1").await.unwrap().unwrap().artifact;
    let read_at = now_ms() - 90_000;
    let folder_key = workspace_artifact_folder_key(&std::fs::canonicalize(&f.folder).unwrap());
    let mut read = IndexMap::new();
    read.insert(
        "pulls".to_owned(),
        WorkspaceArtifactSourceResultV1 {
            status: WorkspaceArtifactSourceStatus::Ok,
            at: read_at,
            data_json: Some("[]".to_owned()),
            error: None,
            folder: Some(folder_key),
            policy_denied: None,
        },
    );
    f.store.save_snapshot("ws1", &before.id, before.revision, &before.sources, &read).await.unwrap();
    let slow = f
        .store
        .replace(
            "ws1",
            "art1",
            WorkspaceArtifactContent {
                title: "PRs".to_owned(),
                description: None,
                visual: before.visual.clone(),
                markup: None,
                markup_dropped: false,
                initial_state: None,
                sources: vec![shell_source()],
                actions: vec![echo_action()],
                refresh: WorkspaceArtifactRefreshV1 { on_open: true, interval_seconds: Some(120) },
            },
            WorkspaceArtifactWriteOptions::default(),
        )
        .await
        .unwrap();
    let res = f
        .runner
        .refresh("ws1", "art1", f.ctx(WorkspaceArtifactPermission::Full), None, reuse_opts(&before))
        .await
        .unwrap();
    assert_eq!(res["pulls"].at, read_at);
    assert_eq!(f.commands.lock().unwrap().len(), 0);

    f.store.save_snapshot("ws1", &slow.id, slow.revision, &slow.sources, &read).await.unwrap();
    f.store
        .replace(
            "ws1",
            "art1",
            WorkspaceArtifactContent {
                title: "PRs now".to_owned(),
                description: None,
                visual: before.visual.clone(),
                markup: None,
                markup_dropped: false,
                initial_state: None,
                sources: vec![shell_source()],
                actions: vec![echo_action()],
                refresh: WorkspaceArtifactRefreshV1 { on_open: true, interval_seconds: None },
            },
            WorkspaceArtifactWriteOptions::default(),
        )
        .await
        .unwrap();
    let reread = f
        .runner
        .refresh("ws1", "art1", f.ctx(WorkspaceArtifactPermission::Full), None, reuse_opts(&slow))
        .await
        .unwrap();
    assert_eq!(f.commands.lock().unwrap().len(), 1);
    assert_eq!(reread["pulls"].data_json.as_deref(), Some(r#"[{"number":12}]"#));
}

/// ts: a refresh after a save runs a source again when the page is refreshed in another folder than the one it was read in
#[tokio::test]
async fn refresh_after_save_reruns_when_folder_changed() {
    let f = setup(SetupOptions { sources: Some(vec![shell_source()]), ..Default::default() }).await;
    f.runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    let before = f.store.get("ws1", "art1").await.unwrap().unwrap().artifact;
    let save = |title: &str| {
        let mut v = before.visual.clone();
        v.title = title.to_owned();
        f.store.replace(
            "ws1",
            "art1",
            WorkspaceArtifactContent {
                title: title.to_owned(),
                description: None,
                visual: v,
                markup: None,
                markup_dropped: false,
                initial_state: None,
                sources: vec![shell_source()],
                actions: vec![echo_action()],
                refresh: before.refresh.clone(),
            },
            WorkspaceArtifactWriteOptions::default(),
        )
    };
    let renamed = save("Open PRs").await.unwrap();
    let other = f._dir.path().join("workspace-other");
    std::fs::create_dir(&other).unwrap();
    let other_ctx =
        WorkspaceArtifactRunContext { folder_path: Some(other), permission: WorkspaceArtifactPermission::Full };
    let moved = f.runner.refresh("ws1", "art1", other_ctx.clone(), None, reuse_opts(&before)).await.unwrap();
    assert_eq!(f.commands.lock().unwrap().len(), 2);
    assert_eq!(moved["pulls"].status, WorkspaceArtifactSourceStatus::Ok);

    save("Open PRs again").await.unwrap();
    f.runner.refresh("ws1", "art1", other_ctx, None, reuse_opts(&renamed)).await.unwrap();
    assert_eq!(f.commands.lock().unwrap().len(), 2);

    let current = f.store.get("ws1", "art1").await.unwrap().unwrap().artifact;
    let mut no_folder = IndexMap::new();
    no_folder.insert(
        "pulls".to_owned(),
        WorkspaceArtifactSourceResultV1 {
            status: WorkspaceArtifactSourceStatus::Ok,
            at: now_ms(),
            data_json: Some("[]".to_owned()),
            error: None,
            folder: None,
            policy_denied: None,
        },
    );
    f.store.save_snapshot("ws1", &current.id, current.revision, &current.sources, &no_folder).await.unwrap();
    save("Open PRs once more").await.unwrap();
    f.runner
        .refresh("ws1", "art1", f.ctx(WorkspaceArtifactPermission::Full), None, reuse_opts(&current))
        .await
        .unwrap();
    assert_eq!(f.commands.lock().unwrap().len(), 3);
}

/// ts: a read kept across a save still follows the access the page has now
#[tokio::test]
async fn reused_read_still_follows_current_access() {
    let f = setup(SetupOptions { sources: Some(vec![shell_source()]), ..Default::default() }).await;
    f.runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    let before = f.store.get("ws1", "art1").await.unwrap().unwrap().artifact;
    f.store
        .replace(
            "ws1",
            "art1",
            WorkspaceArtifactContent {
                title: "Open PRs".to_owned(),
                description: None,
                visual: before.visual.clone(),
                markup: None,
                markup_dropped: false,
                initial_state: None,
                sources: vec![shell_source()],
                actions: vec![echo_action()],
                refresh: before.refresh.clone(),
            },
            WorkspaceArtifactWriteOptions::default(),
        )
        .await
        .unwrap();
    let res = f
        .runner
        .refresh("ws1", "art1", f.ctx(WorkspaceArtifactPermission::Ask), None, reuse_opts(&before))
        .await
        .unwrap();
    assert_eq!(res["pulls"].status, WorkspaceArtifactSourceStatus::Blocked);
    assert_eq!(f.commands.lock().unwrap().len(), 1);
}

/// ts: a file read kept across a save is read again, and refused, once the file has become a link out of the workspace
#[tokio::test]
async fn reused_file_read_refused_once_file_becomes_escaping_symlink() {
    let f = setup(SetupOptions { sources: Some(vec![file_source()]), ..Default::default() }).await;
    let first = f
        .runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(first["todo"].status, WorkspaceArtifactSourceStatus::Ok);
    let before = f.store.get("ws1", "art1").await.unwrap().unwrap().artifact;
    f.store
        .replace(
            "ws1",
            "art1",
            WorkspaceArtifactContent {
                title: "Open PRs".to_owned(),
                description: None,
                visual: before.visual.clone(),
                markup: None,
                markup_dropped: false,
                initial_state: None,
                sources: vec![file_source()],
                actions: vec![echo_action()],
                refresh: before.refresh.clone(),
            },
            WorkspaceArtifactWriteOptions::default(),
        )
        .await
        .unwrap();
    std::fs::write(f.folder.join("TODO.md"), "edited since\n").unwrap();
    let kept = f
        .runner
        .refresh("ws1", "art1", f.ctx(WorkspaceArtifactPermission::Full), None, reuse_opts(&before))
        .await
        .unwrap();
    assert_eq!(kept["todo"].at, first["todo"].at);

    let outside = f._dir.path().join("secret.md");
    std::fs::write(&outside, "outside\n").unwrap();
    std::fs::remove_file(f.folder.join("TODO.md")).unwrap();
    symlink(&outside, f.folder.join("TODO.md")).unwrap();
    let renamed = f.store.get("ws1", "art1").await.unwrap().unwrap().artifact;
    f.store
        .replace(
            "ws1",
            "art1",
            WorkspaceArtifactContent {
                title: "PRs again".to_owned(),
                description: None,
                visual: renamed.visual.clone(),
                markup: None,
                markup_dropped: false,
                initial_state: None,
                sources: vec![file_source()],
                actions: vec![echo_action()],
                refresh: renamed.refresh.clone(),
            },
            WorkspaceArtifactWriteOptions::default(),
        )
        .await
        .unwrap();
    let refused = f
        .runner
        .refresh("ws1", "art1", f.ctx(WorkspaceArtifactPermission::Full), None, reuse_opts(&renamed))
        .await
        .unwrap();
    assert_eq!(refused["todo"].status, WorkspaceArtifactSourceStatus::Error);
    assert_eq!(refused["todo"].error.as_deref(), Some("TODO.md is missing or leads outside the workspace folder."));
    assert!(refused["todo"].data_json.is_none());
}

/// ts: a failing source reports why and keeps the data it had
#[tokio::test]
async fn failing_source_reports_why_and_keeps_previous_data() {
    let f = setup(SetupOptions { sources: Some(vec![shell_source()]), ..Default::default() }).await;
    f.runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    let art = f.store.get("ws1", "art1").await.unwrap().unwrap().artifact;
    f.store
        .replace(
            "ws1",
            "art1",
            WorkspaceArtifactContent {
                title: "PRs".to_owned(),
                description: None,
                visual: art.visual,
                markup: None,
                markup_dropped: false,
                initial_state: None,
                sources: vec![WorkspaceArtifactSourceV1::Shell {
                    name: "pulls".to_owned(),
                    command: "echo 'gh: not logged in' >&2; exit 4".to_owned(),
                    parse: WorkspaceArtifactParse::Json,
                }],
                actions: Vec::new(),
                refresh: art.refresh,
            },
            WorkspaceArtifactWriteOptions::default(),
        )
        .await
        .unwrap();
    let res = f
        .runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    assert!(Regex::new(r"(?s)code 4.*not logged in").unwrap().is_match(res["pulls"].error.as_deref().unwrap()));
    let saved = f.store.get("ws1", "art1").await.unwrap().unwrap().snapshot.unwrap();
    assert_eq!(saved.sources["pulls"].status, WorkspaceArtifactSourceStatus::Error);
    assert_eq!(saved.sources["pulls"].data_json.as_deref(), Some(r#"[{"number":12}]"#));
}

/// ts: a file source cannot follow a link out of the workspace
#[tokio::test]
async fn file_source_cannot_follow_link_out_of_workspace() {
    let f = setup(SetupOptions {
        sources: Some(vec![WorkspaceArtifactSourceV1::File {
            name: "todo".to_owned(),
            file: "escape.md".to_owned(),
            parse: WorkspaceArtifactParse::Lines,
        }]),
        ..Default::default()
    })
    .await;
    let outside = f._dir.path().join("secret.md");
    std::fs::write(&outside, "secret\n").unwrap();
    symlink(&outside, f.folder.join("escape.md")).unwrap();
    let res = f
        .runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(res["todo"].status, WorkspaceArtifactSourceStatus::Error);
    assert!(res["todo"].data_json.is_none());
}

/// ts: a file source's error does not tell a file that exists outside the workspace from one that does not
#[tokio::test]
async fn file_source_error_does_not_leak_outside_existence() {
    let sources = vec![
        WorkspaceArtifactSourceV1::File {
            name: "there".into(),
            file: "there.md".into(),
            parse: WorkspaceArtifactParse::Text,
        },
        WorkspaceArtifactSourceV1::File {
            name: "gone".into(),
            file: "gone.md".into(),
            parse: WorkspaceArtifactParse::Text,
        },
        WorkspaceArtifactSourceV1::File {
            name: "beyond".into(),
            file: "out/secret.md".into(),
            parse: WorkspaceArtifactParse::Text,
        },
        WorkspaceArtifactSourceV1::File {
            name: "beyondGone".into(),
            file: "out/nothing.md".into(),
            parse: WorkspaceArtifactParse::Text,
        },
        WorkspaceArtifactSourceV1::File {
            name: "inside".into(),
            file: "nope.md".into(),
            parse: WorkspaceArtifactParse::Text,
        },
    ];
    let f = setup(SetupOptions { sources: Some(sources.clone()), ..Default::default() }).await;
    let outside = f._dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("secret.md"), "secret\n").unwrap();
    symlink(outside.join("secret.md"), f.folder.join("there.md")).unwrap();
    symlink(outside.join("nothing.md"), f.folder.join("gone.md")).unwrap();
    symlink(&outside, f.folder.join("out")).unwrap();
    let res = f
        .runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    let seen = |name: &str| {
        let r = &res[name];
        let file = match sources.iter().find(|s| s.name() == name).unwrap() {
            WorkspaceArtifactSourceV1::File { file, .. } => file.as_str(),
            _ => "",
        };
        (r.status, r.policy_denied.unwrap_or(false), r.error.as_deref().unwrap().replace(file, "FILE"))
    };
    assert_eq!(seen("there"), seen("gone"));
    assert_eq!(seen("beyond"), seen("beyondGone"));
    assert_eq!(res["there"].error.as_deref(), Some("there.md is missing or leads outside the workspace folder."));
    assert_eq!(res["inside"].error.as_deref(), Some("There is no file at nope.md."));
}

/// ts: refreshes of the same page at once share one run
#[tokio::test]
async fn concurrent_refreshes_of_same_page_share_one_run() {
    let f = setup(SetupOptions { sources: Some(vec![shell_source()]), ..Default::default() }).await;
    let (a, b) = tokio::join!(
        f.runner.refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default()
        ),
        f.runner.refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default()
        ),
    );
    a.unwrap();
    b.unwrap();
    assert_eq!(f.commands.lock().unwrap().len(), 1);
}

/// ts: a button runs its saved command with the page's value as one literal argument, without a shell
#[tokio::test]
async fn button_runs_saved_command_with_literal_argument_without_shell() {
    let f = setup(SetupOptions::default()).await;
    let value = "$(touch hacked); `id` 'quoted'";
    let res = f
        .runner
        .run_action(
            "ws1",
            "art1",
            "note",
            &[json!(value)],
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            &f.digest().await,
        )
        .await
        .unwrap();
    assert_eq!(res, WorkspaceArtifactActionResult { ok: true, output: value.to_owned() });
    assert_eq!(
        *f.button_runs.lock().unwrap(),
        vec![vec![WorkspaceArtifactArgvStep {
            connector: WorkspaceArtifactConnector::Semi,
            pipeline: vec![WorkspaceArtifactArgvCommand {
                argv: vec!["printf".into(), "%s".into(), value.into()],
                redirects: Vec::new(),
                paths: None,
                env: None,
            }],
        }]]
    );
    assert!(f.commands.lock().unwrap().is_empty());
    assert!(!f.folder.join("hacked").exists());
}

/// ts: a button cancelled before its command starts runs nothing
#[tokio::test]
async fn button_cancelled_before_start_runs_nothing() {
    let f = setup(SetupOptions::default()).await;
    let sig = CancelSignal::new();
    sig.cancel();
    assert!(
        f.runner
            .run_action(
                "ws1",
                "art1",
                "note",
                &[json!("x")],
                f.ctx(WorkspaceArtifactPermission::Full),
                Some(sig),
                &f.digest().await
            )
            .await
            .unwrap_err()
            .contains("Cancelled")
    );
}

/// ts: buttons follow the workspace's access and only exist if the page declared them
#[tokio::test]
async fn buttons_follow_access_and_must_be_declared() {
    let f = setup(SetupOptions::default()).await;
    let d = f.digest().await;
    assert!(
        f.runner
            .run_action("ws1", "art1", "note", &[json!("x")], f.ctx(WorkspaceArtifactPermission::Ask), None, &d)
            .await
            .unwrap_err()
            .contains("Allow this page")
    );
    assert!(
        f.runner
            .run_action("ws1", "art1", "note", &[json!("x")], f.ctx(WorkspaceArtifactPermission::None), None, &d)
            .await
            .unwrap_err()
            .contains("access is off")
    );
    assert!(
        f.runner
            .run_action("ws1", "art1", "rm", &[], f.ctx(WorkspaceArtifactPermission::Full), None, &d)
            .await
            .unwrap_err()
            .contains(r#"no button named "rm""#)
    );
    assert!(
        f.runner
            .run_action("ws1", "art1", "note", &[json!("-rf")], f.ctx(WorkspaceArtifactPermission::Full), None, &d)
            .await
            .unwrap_err()
            .contains(r#"cannot start with "-""#)
    );
}

/// ts: a button pressed on an older version of the page does not run the newer command
#[tokio::test]
async fn button_pressed_on_older_version_does_not_run_newer_command() {
    let f = setup(SetupOptions::default()).await;
    let before = f.store.get("ws1", "art1").await.unwrap().unwrap();
    let mut act = echo_action();
    act.command = "printf '%s!' {{text}}".to_owned();
    f.store
        .replace(
            "ws1",
            "art1",
            WorkspaceArtifactContent {
                title: "PRs".to_owned(),
                description: None,
                visual: before.artifact.visual,
                markup: None,
                markup_dropped: false,
                initial_state: None,
                sources: before.artifact.sources,
                actions: vec![act],
                refresh: before.artifact.refresh,
            },
            WorkspaceArtifactWriteOptions::default(),
        )
        .await
        .unwrap();
    assert!(
        f.runner
            .run_action(
                "ws1",
                "art1",
                "note",
                &[json!("x")],
                f.ctx(WorkspaceArtifactPermission::Full),
                None,
                &before.digest
            )
            .await
            .unwrap_err()
            .contains("changed")
    );
    assert!(f.commands.lock().unwrap().is_empty());
    assert!(f.button_runs.lock().unwrap().is_empty());
}

/// ts: a refresh asked for after the page's commands changed reads the new commands, and the old run saves nothing
#[tokio::test]
async fn refresh_after_command_change_reads_new_and_old_saves_nothing() {
    let slow = WorkspaceArtifactSourceV1::Shell {
        name: "v".to_owned(),
        command: r#"sleep 0.3; printf '"OLD"'"#.to_owned(),
        parse: WorkspaceArtifactParse::Json,
    };
    let f = setup(SetupOptions { sources: Some(vec![slow]), ..Default::default() }).await;
    let runner_old = f.runner.clone();
    let ctx = f.ctx(WorkspaceArtifactPermission::Full);
    let old = tokio::spawn(async move {
        runner_old.refresh("ws1", "art1", ctx, None, WorkspaceArtifactRefreshOptions::default()).await.unwrap()
    });
    until(|| f.commands.lock().unwrap().len() == 1).await;
    let art = f.store.get("ws1", "art1").await.unwrap().unwrap().artifact;
    f.store
        .replace(
            "ws1",
            "art1",
            WorkspaceArtifactContent {
                title: "PRs".to_owned(),
                description: None,
                visual: art.visual,
                markup: None,
                markup_dropped: false,
                initial_state: None,
                sources: vec![WorkspaceArtifactSourceV1::Shell {
                    name: "v".to_owned(),
                    command: r#"printf '"NEW"'"#.to_owned(),
                    parse: WorkspaceArtifactParse::Json,
                }],
                actions: vec![echo_action()],
                refresh: art.refresh,
            },
            WorkspaceArtifactWriteOptions::default(),
        )
        .await
        .unwrap();
    let fresh = f
        .runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(fresh["v"].data_json.as_deref(), Some("\"NEW\""));
    assert_eq!(old.await.unwrap()["v"].data_json.as_deref(), Some("\"OLD\""));
    assert_eq!(
        f.store.get("ws1", "art1").await.unwrap().unwrap().snapshot.unwrap().sources["v"].data_json.as_deref(),
        Some("\"NEW\"")
    );
}

/// ts: one caller cancelling leaves a shared refresh running for the others; the last one out stops it
#[tokio::test]
async fn one_caller_cancelling_leaves_shared_refresh_running_last_stops_it() {
    let slow = WorkspaceArtifactSourceV1::Shell {
        name: "v".to_owned(),
        command: "sleep 0.6; printf 1".to_owned(),
        parse: WorkspaceArtifactParse::Json,
    };
    let f = setup(SetupOptions { sources: Some(vec![slow]), ..Default::default() }).await;
    let turn = CancelSignal::new();
    let r1 = f.runner.clone();
    let c1 = f.ctx(WorkspaceArtifactPermission::Full);
    let from_tab = tokio::spawn(async move {
        r1.refresh("ws1", "art1", c1, None, WorkspaceArtifactRefreshOptions::default()).await.unwrap()
    });
    let r2 = f.runner.clone();
    let c2 = f.ctx(WorkspaceArtifactPermission::Full);
    let t2 = turn.clone();
    let from_turn = tokio::spawn(async move {
        r2.refresh("ws1", "art1", c2, Some(t2), WorkspaceArtifactRefreshOptions::default()).await.unwrap()
    });
    until(|| f.commands.lock().unwrap().len() == 1).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    turn.cancel();
    assert_eq!(from_turn.await.unwrap()["v"].error.as_deref(), Some("Cancelled."));
    assert_eq!(from_tab.await.unwrap()["v"].data_json.as_deref(), Some("1"));
    assert_eq!(
        f.store.get("ws1", "art1").await.unwrap().unwrap().snapshot.unwrap().sources["v"].data_json.as_deref(),
        Some("1")
    );
    assert_eq!(f.commands.lock().unwrap().len(), 1);

    let alone = CancelSignal::new();
    let started = now_ms();
    let r3 = f.runner.clone();
    let c3 = f.ctx(WorkspaceArtifactPermission::Full);
    let a3 = alone.clone();
    let cancelled = tokio::spawn(async move {
        r3.refresh("ws1", "art1", c3, Some(a3), WorkspaceArtifactRefreshOptions::default()).await.unwrap()
    });
    until(|| f.commands.lock().unwrap().len() == 2).await;
    alone.cancel();
    assert_eq!(cancelled.await.unwrap()["v"].error.as_deref(), Some("Cancelled."));
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(f.store.get("ws1", "art1").await.unwrap().unwrap().snapshot.unwrap().sources["v"].at < started);
}

/// ts: a folder that is gone runs nothing and says so
#[tokio::test]
async fn gone_folder_runs_nothing_and_says_so() {
    let f = setup(SetupOptions::default()).await;
    std::fs::remove_dir_all(&f.folder).unwrap();
    let res = f
        .runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(res["pulls"].error.as_deref(), Some("The workspace folder is unavailable."));
    assert_eq!(res["todo"].error.as_deref(), Some("The workspace folder is unavailable."));
    assert!(
        f.runner
            .run_action(
                "ws1",
                "art1",
                "note",
                &[json!("x")],
                f.ctx(WorkspaceArtifactPermission::Full),
                None,
                &f.digest().await
            )
            .await
            .unwrap_err()
            .contains("unavailable")
    );
    assert!(f.commands.lock().unwrap().is_empty());
}

/// ts: file sources explain problems in terms of the page, within the source size limit
#[tokio::test]
async fn file_sources_explain_problems_within_size_limit() {
    let f = setup(SetupOptions {
        sources: Some(vec![
            WorkspaceArtifactSourceV1::File {
                name: "missing".into(),
                file: "nope.md".into(),
                parse: WorkspaceArtifactParse::Text,
            },
            WorkspaceArtifactSourceV1::File {
                name: "big".into(),
                file: "big.txt".into(),
                parse: WorkspaceArtifactParse::Text,
            },
            WorkspaceArtifactSourceV1::File {
                name: "through".into(),
                file: "a.txt/x".into(),
                parse: WorkspaceArtifactParse::Text,
            },
        ]),
        ..Default::default()
    })
    .await;
    std::fs::write(f.folder.join("big.txt"), "x".repeat(300 * 1024)).unwrap();
    std::fs::write(f.folder.join("a.txt"), "a").unwrap();
    let res = f
        .runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(res["missing"].error.as_deref(), Some("There is no file at nope.md."));
    assert_eq!(res["big"].error.as_deref(), Some("big.txt is larger than the 256 KiB an artifact can read."));
    assert_eq!(res["through"].error.as_deref(), Some("a.txt/x cannot be read."));
}

/// ts: a command that cannot be started says so without the system's message, which names full paths
#[tokio::test]
async fn unstartable_command_says_so_without_full_path() {
    let f = setup(SetupOptions {
        sources: Some(vec![shell_source()]),
        run_shell: Some(Arc::new(|_cmd, cwd, _, _, _, _| {
            Box::pin(async move { Err(format!("spawn /bin/sh ENOENT in {}", cwd.display())) })
        })),
        ..Default::default()
    })
    .await;
    let res = f
        .runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(res["pulls"].status, WorkspaceArtifactSourceStatus::Error);
    assert_eq!(res["pulls"].error.as_deref(), Some("The command cannot be run."));
    assert!(!res["pulls"].error.as_deref().unwrap().contains(f.folder.to_str().unwrap()));
}

/// ts: a source named like a property every object has still runs when a refresh keeps other reads
#[tokio::test]
async fn source_named_to_string_still_runs_when_refresh_reuses() {
    let named = WorkspaceArtifactSourceV1::Shell {
        name: "toString".to_owned(),
        command: "printf '[7]'".to_owned(),
        parse: WorkspaceArtifactParse::Json,
    };
    let f = setup(SetupOptions { sources: Some(vec![shell_source(), named]), ..Default::default() }).await;
    f.runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    let first = f.store.get("ws1", "art1").await.unwrap().unwrap();
    let changed = WorkspaceArtifactSourceV1::Shell {
        name: "toString".to_owned(),
        command: "printf '[8]'".to_owned(),
        parse: WorkspaceArtifactParse::Json,
    };
    f.store
        .replace(
            "ws1",
            "art1",
            WorkspaceArtifactContent {
                title: "PRs".to_owned(),
                description: None,
                visual: first.artifact.visual.clone(),
                markup: None,
                markup_dropped: false,
                initial_state: None,
                sources: vec![shell_source(), changed],
                actions: vec![echo_action()],
                refresh: first.artifact.refresh.clone(),
            },
            WorkspaceArtifactWriteOptions::default(),
        )
        .await
        .unwrap();
    let res = f
        .runner
        .refresh("ws1", "art1", f.ctx(WorkspaceArtifactPermission::Full), None, reuse_opts(&first.artifact))
        .await
        .unwrap();
    assert_eq!(res["toString"].status, WorkspaceArtifactSourceStatus::Ok);
    assert_eq!(res["toString"].data_json.as_deref(), Some("[8]"));
    assert_eq!(res["pulls"].at, first.snapshot.unwrap().sources["pulls"].at);
}

/// ts: a failing command reports the start and the end of what it printed, and bad JSON says where
#[tokio::test]
async fn failing_command_reports_start_and_end_and_bad_json_says_where() {
    let f = setup(SetupOptions {
        sources: Some(vec![
            WorkspaceArtifactSourceV1::Shell {
                name: "noisy".into(),
                command: r#"for i in $(seq 1 200); do echo "line $i of the log" >&2; done; exit 3"#.into(),
                parse: WorkspaceArtifactParse::Text,
            },
            WorkspaceArtifactSourceV1::Shell {
                name: "comma".into(),
                command: "printf '{\"open\": 2,\n \"closed\": 5,\n}'".into(),
                parse: WorkspaceArtifactParse::Json,
            },
            WorkspaceArtifactSourceV1::File {
                name: "chatty".into(),
                file: "report.json".into(),
                parse: WorkspaceArtifactParse::Json,
            },
            WorkspaceArtifactSourceV1::Shell {
                name: "emoji".into(),
                command: r#"printf a >&2; for i in $(seq 1 400); do printf '\360\237\230\200' >&2; done; exit 3"#
                    .into(),
                parse: WorkspaceArtifactParse::Text,
            },
        ]),
        ..Default::default()
    })
    .await;
    std::fs::write(f.folder.join("report.json"), "Fetching...\n[{\"n\":1}]").unwrap();
    let res = f
        .runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    let noisy = res["noisy"].error.as_deref().unwrap();
    assert!(noisy.starts_with("Exited with code 3. line 1 of the log"), "{noisy}");
    assert!(noisy.ends_with("line 200 of the log"), "{noisy}");
    assert!(noisy.chars().count() <= 500);
    assert!(
        Regex::new(r#"not valid JSON: at line 3, column 1, near ".*⟨here⟩\}""#)
            .unwrap()
            .is_match(res["comma"].error.as_deref().unwrap())
    );
    assert!(
        Regex::new(r#"not valid JSON: at line 1, column 1, near "⟨here⟩Fetching\.\.\."#)
            .unwrap()
            .is_match(res["chatty"].error.as_deref().unwrap())
    );
    let emoji = res["emoji"].error.as_deref().unwrap();
    assert!(Regex::new(r"^Exited with code 3\. a😀+ … 😀+$").unwrap().is_match(emoji), "{emoji}");
}

/// ts: a file replaced while it is read keeps the page's last data, marked as an error, and is not called a credential file
#[tokio::test]
async fn file_replaced_mid_read_keeps_last_data_not_credential() {
    let swap = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let swap_c = swap.clone();
    let folder_slot: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
    let folder_c = folder_slot.clone();
    let f = setup(SetupOptions {
        sources: Some(vec![file_source()]),
        before_read: Some(Arc::new(move || {
            if !swap_c.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            let dir = folder_c.lock().unwrap().clone().unwrap();
            std::fs::rename(dir.join("TODO.md"), dir.join("TODO.old")).unwrap();
            std::fs::write(dir.join("TODO.md"), "rewritten\n").unwrap();
        })),
        ..Default::default()
    })
    .await;
    *folder_slot.lock().unwrap() = Some(f.folder.clone());
    assert_eq!(
        f.runner
            .refresh(
                "ws1",
                "art1",
                f.ctx(WorkspaceArtifactPermission::Full),
                None,
                WorkspaceArtifactRefreshOptions::default()
            )
            .await
            .unwrap()["todo"]
            .status,
        WorkspaceArtifactSourceStatus::Ok
    );
    swap.store(true, std::sync::atomic::Ordering::SeqCst);
    let r = f
        .runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap()["todo"]
        .clone();
    assert_eq!(r.status, WorkspaceArtifactSourceStatus::Error);
    assert!(r.policy_denied.is_none());
    assert!(r.error.as_deref().unwrap().starts_with("TODO.md changed while Aiden was reading it"));
    assert!(!r.error.as_deref().unwrap().to_ascii_lowercase().contains("credential"));
    let saved = f.store.get("ws1", "art1").await.unwrap().unwrap().snapshot.unwrap().sources["todo"].clone();
    assert_eq!(saved.status, WorkspaceArtifactSourceStatus::Error);
    assert_eq!(saved.data_json.as_deref(), Some(r#"["ship it","review #12"]"#));
    swap.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        f.runner
            .refresh(
                "ws1",
                "art1",
                f.ctx(WorkspaceArtifactPermission::Full),
                None,
                WorkspaceArtifactRefreshOptions::default()
            )
            .await
            .unwrap()["todo"]
            .data_json
            .as_deref(),
        Some(r#"["rewritten"]"#)
    );
}

/// ts: allowing a page while a refresh is running starts a fresh read rather than joining the blocked one
#[tokio::test]
async fn allowing_page_mid_refresh_starts_fresh_read() {
    let f = setup(SetupOptions { read_delay_ms: 200, ..Default::default() }).await;
    let r1 = f.runner.clone();
    let c1 = f.ctx(WorkspaceArtifactPermission::Ask);
    let before = tokio::spawn(async move {
        r1.refresh("ws1", "art1", c1, None, WorkspaceArtifactRefreshOptions::default()).await.unwrap()
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    let view = f.store.get("ws1", "art1").await.unwrap().unwrap();
    f.store.approve("ws1", "art1", &view.digest).await.unwrap();
    let after = f
        .runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Ask),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(after["pulls"].status, WorkspaceArtifactSourceStatus::Ok);
    assert_eq!(before.await.unwrap()["pulls"].status, WorkspaceArtifactSourceStatus::Blocked);
    assert_eq!(
        f.store.get("ws1", "art1").await.unwrap().unwrap().snapshot.unwrap().sources["pulls"].status,
        WorkspaceArtifactSourceStatus::Ok
    );
    assert_eq!(f.commands.lock().unwrap().len(), 1);
}

/// ts: a run that started with more access never overwrites what a later, narrower refresh saved
#[tokio::test]
async fn earlier_broader_run_never_overwrites_later_narrower_refresh() {
    let slow = WorkspaceArtifactSourceV1::Shell {
        name: "v".to_owned(),
        command: "sleep 0.3; printf 1".to_owned(),
        parse: WorkspaceArtifactParse::Json,
    };
    let f = setup(SetupOptions { sources: Some(vec![slow]), ..Default::default() }).await;
    let r1 = f.runner.clone();
    let c1 = f.ctx(WorkspaceArtifactPermission::Full);
    let full = tokio::spawn(async move {
        r1.refresh("ws1", "art1", c1, None, WorkspaceArtifactRefreshOptions::default()).await.unwrap()
    });
    until(|| f.commands.lock().unwrap().len() == 1).await;
    assert_eq!(
        f.runner
            .refresh(
                "ws1",
                "art1",
                f.ctx(WorkspaceArtifactPermission::None),
                None,
                WorkspaceArtifactRefreshOptions::default()
            )
            .await
            .unwrap()["v"]
            .status,
        WorkspaceArtifactSourceStatus::Blocked
    );
    assert_eq!(full.await.unwrap()["v"].data_json.as_deref(), Some("1"));
    let saved = f.store.get("ws1", "art1").await.unwrap().unwrap().snapshot.unwrap().sources["v"].clone();
    assert_eq!(saved.status, WorkspaceArtifactSourceStatus::Blocked);
    assert!(saved.data_json.is_none());
}

/// ts: a newer refresh that is cancelled leaves the earlier one to save
#[tokio::test]
async fn cancelled_newer_refresh_leaves_earlier_one_to_save() {
    let slow = WorkspaceArtifactSourceV1::Shell {
        name: "v".to_owned(),
        command: "sleep 0.3; printf 1".to_owned(),
        parse: WorkspaceArtifactParse::Json,
    };
    let f = setup(SetupOptions { sources: Some(vec![slow]), approved: true, ..Default::default() }).await;
    let r1 = f.runner.clone();
    let c1 = f.ctx(WorkspaceArtifactPermission::Full);
    let from_tab = tokio::spawn(async move {
        r1.refresh("ws1", "art1", c1, None, WorkspaceArtifactRefreshOptions::default()).await.unwrap()
    });
    until(|| f.commands.lock().unwrap().len() == 1).await;
    let turn = CancelSignal::new();
    let r2 = f.runner.clone();
    let c2 = f.ctx(WorkspaceArtifactPermission::Ask);
    let t2 = turn.clone();
    let from_turn = tokio::spawn(async move {
        r2.refresh("ws1", "art1", c2, Some(t2), WorkspaceArtifactRefreshOptions::default()).await.unwrap()
    });
    until(|| f.commands.lock().unwrap().len() == 2).await;
    turn.cancel();
    assert_eq!(from_turn.await.unwrap()["v"].error.as_deref(), Some("Cancelled."));
    assert_eq!(from_tab.await.unwrap()["v"].data_json.as_deref(), Some("1"));
    assert_eq!(
        f.store.get("ws1", "art1").await.unwrap().unwrap().snapshot.unwrap().sources["v"].data_json.as_deref(),
        Some("1")
    );
}

/// ts: the same folder reached through a link shares one refresh
#[tokio::test]
async fn same_folder_through_symlink_shares_one_refresh() {
    let f = setup(SetupOptions { sources: Some(vec![shell_source()]), ..Default::default() }).await;
    let link = f._dir.path().join("workspace-link");
    symlink(&f.folder, &link).unwrap();
    let (a, b) = tokio::join!(
        f.runner.refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default()
        ),
        f.runner.refresh(
            "ws1",
            "art1",
            WorkspaceArtifactRunContext { folder_path: Some(link), permission: WorkspaceArtifactPermission::Full },
            None,
            WorkspaceArtifactRefreshOptions::default()
        ),
    );
    a.unwrap();
    b.unwrap();
    assert_eq!(f.commands.lock().unwrap().len(), 1);
}

/// ts: artifact reads deny canonical credential aliases and inode/path replacement before reading
#[tokio::test]
async fn artifact_reads_deny_canonical_credential_aliases_and_replacement() {
    let f = setup(SetupOptions::default()).await;
    std::fs::write(f.folder.join(".env"), "PRIVATE_FIXTURE_VALUE").unwrap();
    symlink(".env", f.folder.join("ordinary.txt")).unwrap();
    assert!(
        read_workspace_artifact_file(&f.folder, "ordinary.txt", None, None)
            .unwrap_err()
            .to_string()
            .contains("Credential files")
    );
    assert!(!artifact_file_allowed(&f.folder, "ordinary.txt").unwrap());
    assert_eq!(read_workspace_artifact_file(&f.folder, "TODO.md", None, None).unwrap(), "ship it\n\nreview #12\n");

    std::fs::create_dir(f.folder.join("safe")).unwrap();
    std::fs::write(f.folder.join("safe/data.txt"), "ordinary").unwrap();
    std::fs::create_dir(f.folder.join(".private")).unwrap();
    std::fs::write(f.folder.join(".private/data.txt"), "PRIVATE_FIXTURE_VALUE").unwrap();
    let dir = f.folder.clone();
    let err = read_workspace_artifact_file(
        &f.folder,
        "safe/data.txt",
        None,
        Some(&move || {
            std::fs::rename(dir.join("safe"), dir.join("held")).unwrap();
            symlink(".private", dir.join("safe")).unwrap();
        }),
    )
    .unwrap_err();
    assert!(matches!(err, ArtifactFileError::Changed(_) | ArtifactFileError::Unsafe(_)), "{err:?}");
}

/// ts: a file read whose workspace folder is not a folder fails with that lasting reason, not as a change the next refresh fixes
#[tokio::test]
async fn file_read_when_workspace_folder_not_a_folder_fails_as_unsafe() {
    let f = setup(SetupOptions { sources: Some(vec![file_source()]), ..Default::default() }).await;
    let not_a_folder = f.folder.join("TODO.md");
    let err = read_workspace_artifact_file(&not_a_folder, "TODO.md", None, None).unwrap_err();
    assert!(matches!(err, ArtifactFileError::Unsafe(_)), "{err:?}");
    let msg = err.to_string();
    assert!(msg.starts_with("Aiden could not safely read TODO.md: the workspace folder, or a folder on the way to the file, is a link or not a folder"), "{msg}");
    assert!(!msg.contains("changed while") && !msg.contains("next refresh") && !msg.contains("unsafe_source"));
    assert!(matches!(artifact_file_allowed(&not_a_folder, "TODO.md").unwrap_err(), ArtifactFileError::Unsafe(_)));
}

/// ts: a file Aiden may not read says it cannot be read, not that it changed while it was read
#[tokio::test]
async fn unreadable_file_says_cannot_be_read_not_changed() {
    let f = setup(SetupOptions { sources: Some(vec![file_source()]), ..Default::default() }).await;
    let todo = f.folder.join("TODO.md");
    std::fs::set_permissions(&todo, std::fs::Permissions::from_mode(0o000)).unwrap();
    let res = f
        .runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    let _ = std::fs::set_permissions(&todo, std::fs::Permissions::from_mode(0o644));
    assert_eq!(res["todo"].status, WorkspaceArtifactSourceStatus::Error);
    assert_eq!(res["todo"].error.as_deref(), Some("TODO.md cannot be read."));
}

/// ts: a file replaced mid-read by a link to a file Aiden may not read counts as a change, and never says whether the link's target can be read
#[tokio::test]
async fn file_replaced_mid_read_by_link_to_unreadable_file_counts_as_change() {
    let f = setup(SetupOptions { sources: Some(vec![file_source()]), ..Default::default() }).await;
    let outside = tempfile::tempdir().unwrap();
    let locked = outside.path().join("locked.txt");
    std::fs::write(&locked, "PRIVATE_FIXTURE_VALUE").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let dir = f.folder.clone();
    let locked_c = locked.clone();
    let err = read_workspace_artifact_file(
        &f.folder,
        "TODO.md",
        None,
        Some(&move || {
            std::fs::remove_file(dir.join("TODO.md")).unwrap();
            symlink(&locked_c, dir.join("TODO.md")).unwrap();
        }),
    )
    .unwrap_err();
    let _ = std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644));
    assert!(matches!(err, ArtifactFileError::Changed(_)), "{err:?}");
}

/// ts: a file replaced mid-read by another file Aiden may not read counts as a change, not as a file that cannot be read
#[tokio::test]
async fn file_replaced_mid_read_by_unreadable_file_counts_as_change() {
    let f = setup(SetupOptions { sources: Some(vec![file_source()]), ..Default::default() }).await;
    let todo = f.folder.join("TODO.md");
    let todo_c = todo.clone();
    let err = read_workspace_artifact_file(
        &f.folder,
        "TODO.md",
        None,
        Some(&move || {
            std::fs::remove_file(&todo_c).unwrap();
            std::fs::write(&todo_c, "PRIVATE_FIXTURE_VALUE").unwrap();
            std::fs::set_permissions(&todo_c, std::fs::Permissions::from_mode(0o000)).unwrap();
        }),
    )
    .unwrap_err();
    let _ = std::fs::set_permissions(&todo, std::fs::Permissions::from_mode(0o644));
    assert!(matches!(err, ArtifactFileError::Changed(_)), "{err:?}");
    assert!(!err.to_string().contains("cannot be read"));
}

/// ts: a folder on the path replaced mid-read by a link to a folder with a file Aiden may not read never says whether that file can be read
#[tokio::test]
async fn folder_replaced_mid_read_by_link_never_leaks_readability() {
    let f = setup(SetupOptions { sources: Some(vec![file_source()]), ..Default::default() }).await;
    std::fs::create_dir(f.folder.join("notes")).unwrap();
    std::fs::write(f.folder.join("notes/TODO.md"), "ship it\n").unwrap();
    let outside = tempfile::tempdir().unwrap();
    let locked = outside.path().join("TODO.md");
    std::fs::write(&locked, "PRIVATE_FIXTURE_VALUE").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let dir = f.folder.clone();
    let out_p = outside.path().to_path_buf();
    let err = read_workspace_artifact_file(
        &f.folder,
        "notes/TODO.md",
        None,
        Some(&move || {
            std::fs::remove_dir_all(dir.join("notes")).unwrap();
            symlink(&out_p, dir.join("notes")).unwrap();
        }),
    )
    .unwrap_err();
    let _ = std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644));
    assert!(!err.to_string().contains("cannot be read"));
    assert!(matches!(err, ArtifactFileError::Changed(_) | ArtifactFileError::Unsafe(_)), "{err:?}");
}

/// ts: a workspace folder swapped mid-read for a link to a folder with a file Aiden may not read never says whether that file can be read
#[tokio::test]
async fn workspace_folder_swapped_mid_read_for_link_never_leaks_readability() {
    let f = setup(SetupOptions { sources: Some(vec![file_source()]), ..Default::default() }).await;
    let outside = tempfile::tempdir().unwrap();
    let locked = outside.path().join("TODO.md");
    std::fs::write(&locked, "PRIVATE_FIXTURE_VALUE").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let dir = f.folder.clone();
    let held = f._dir.path().join("workspace.held");
    let out_p = outside.path().to_path_buf();
    let err = read_workspace_artifact_file(
        &f.folder,
        "TODO.md",
        None,
        Some(&move || {
            std::fs::rename(&dir, &held).unwrap();
            symlink(&out_p, &dir).unwrap();
        }),
    )
    .unwrap_err();
    let _ = std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644));
    assert!(!err.to_string().contains("cannot be read"));
    assert!(matches!(err, ArtifactFileError::Changed(_) | ArtifactFileError::Unsafe(_)), "{err:?}");
}

/// ts: a file check or read in a workspace folder that is gone says the folder is gone, never the system's message, which names its full path
#[tokio::test]
async fn file_check_or_read_in_gone_folder_says_folder_gone() {
    let f = setup(SetupOptions { sources: Some(vec![file_source()]), ..Default::default() }).await;
    let gone = f.folder.join("removed");
    let e1 = artifact_file_allowed(&gone, "TODO.md").unwrap_err().to_string();
    assert_eq!(e1, "The workspace folder is gone, so Aiden could not read TODO.md.");
    assert!(!e1.contains(f.folder.to_str().unwrap()));
    let e2 = read_workspace_artifact_file(&gone, "TODO.md", None, None).unwrap_err().to_string();
    assert_eq!(e2, "The workspace folder is gone, so Aiden could not read TODO.md.");
    assert!(!e2.contains(f.folder.to_str().unwrap()));
}

/// ts: denied file refreshes erase cached good data instead of preserving it as a transient failure
#[tokio::test]
async fn denied_file_refreshes_erase_cached_good_data() {
    let source = WorkspaceArtifactSourceV1::File {
        name: "private".to_owned(),
        file: "legacy.txt".to_owned(),
        parse: WorkspaceArtifactParse::Text,
    };
    let f = setup(SetupOptions {
        sources: Some(vec![source.clone()]),
        persisted: Some(Box::new(|doc| doc.replace(r#""file":"legacy.txt""#, r#""file":".env""#))),
        ..Default::default()
    })
    .await;
    let art = f.store.get("ws1", "art1").await.unwrap().unwrap().artifact;
    assert_eq!(
        art.sources,
        vec![WorkspaceArtifactSourceV1::File {
            name: "private".to_owned(),
            file: ".env".to_owned(),
            parse: WorkspaceArtifactParse::Text,
        }]
    );
    let mut r = IndexMap::new();
    r.insert(
        "private".to_owned(),
        WorkspaceArtifactSourceResultV1 {
            status: WorkspaceArtifactSourceStatus::Ok,
            at: 1,
            data_json: Some("\"PRIVATE_FIXTURE_VALUE\"".to_owned()),
            error: None,
            folder: None,
            policy_denied: None,
        },
    );
    f.store.save_snapshot("ws1", &art.id, art.revision, &art.sources, &r).await.unwrap();
    let res = f
        .runner
        .refresh(
            "ws1",
            "art1",
            f.ctx(WorkspaceArtifactPermission::Full),
            None,
            WorkspaceArtifactRefreshOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(res["private"].policy_denied, Some(true));
    assert!(!serde_json::to_string(&f.store.list("ws1").await.unwrap()).unwrap().contains("PRIVATE_FIXTURE_VALUE"));
}

/// ts: a check runs the sources it is given once, under the same access as a refresh, and saves nothing
#[tokio::test]
async fn check_runs_sources_once_under_same_access_and_saves_nothing() {
    let f = setup(SetupOptions::default()).await;
    let sources = vec![
        WorkspaceArtifactSourceV1::Shell {
            name: "pulls".to_owned(),
            command: r#"printf '{"open":2}'"#.to_owned(),
            parse: WorkspaceArtifactParse::Json,
        },
        file_source(),
    ];
    let blocked = f.runner.check(&sources, false, f.ctx(WorkspaceArtifactPermission::Ask), None).await;
    assert_eq!(blocked["pulls"].status, WorkspaceArtifactSourceStatus::Blocked);
    assert_eq!(blocked["todo"].status, WorkspaceArtifactSourceStatus::Ok);
    assert!(f.commands.lock().unwrap().is_empty());

    let allowed = f.runner.check(&sources, true, f.ctx(WorkspaceArtifactPermission::Ask), None).await;
    assert_eq!(allowed["pulls"].data_json.as_deref(), Some(r#"{"open":2}"#));
    assert_eq!(f.commands.lock().unwrap().len(), 1);

    let none = f.runner.check(&sources, true, f.ctx(WorkspaceArtifactPermission::None), None).await;
    assert_eq!(none["pulls"].status, WorkspaceArtifactSourceStatus::Blocked);
    assert!(f.store.get("ws1", "art1").await.unwrap().unwrap().snapshot.is_none());
    assert!(f.events.lock().unwrap().is_empty());
}
