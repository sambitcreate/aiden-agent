//! port-of: main/services/workspace-application-service.test.ts
//!
//! The cases that combine the service with background jobs, app controls, artifacts and the design
//! canvas. The others are in `aiden-remote-host`, whose fixture these share.

#[expect(dead_code, reason = "the fixture is shared; these cases need only part of it")]
#[path = "../../../../crates/aiden-remote-host/tests/parity/workspace_service_support.rs"]
mod support;

use std::cell::{Cell, RefCell};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use aiden_artifacts::store::{
    WorkspaceArtifactContent, WorkspaceArtifactStore, WorkspaceArtifactStoreOptions, WorkspaceArtifactWriteOptions,
};
use aiden_artifacts::types::WorkspaceArtifactRefreshV1;
use aiden_chat_orchestration::background_jobs::{AdoptInput, BackgroundJobs, JobEndReason};
use aiden_chat_orchestration::follow_through::{BACKGROUND_JOB_MARKER, ProcessLookups, try_process_group_members};
use aiden_core::SequentialIds;
use aiden_design_canvas::canvas_store::{
    BoxFuture, DesignCanvasFlushableModule, DesignCanvasFlushableViews, DesignCanvasLoader, DesignCanvasLoaderDeps,
    DesignCanvasStore, DesignCanvasViews, DesignGrantRegistry, DesignWorkspaceCleanupDeps, FlushViewsOptions,
    SaveOptions, WorkspaceAppsCleanup, create_design_workspace_cleanup,
};
use aiden_design_core::schema::{DesignViewport, empty_design_canvas};
use aiden_design_core::view::DesignChatView;
use aiden_genui_core::aiden_ui::{AIDEN_UI_CATALOG_VERSION, ChatUiVisualV1, CompileAumOptions, compile_aum};
use aiden_json::{Value, json};
use aiden_remote_host::workspace_service::{MutationOptions, WorkspaceService};
use aiden_settings_service::app_controls::AppControlOperation;
use aiden_settings_service::app_controls_service::{
    AppControlContext, AppControlHost, AppControlState, AppControlsService, CommitNote, StoredAppOperation,
};
use aiden_settings_service::app_tools::{AidenAppTools, AppControlPanel, AppToolChat, AppToolTurn};
use pretty_assertions::assert_eq;
use support::{Setup, Step, workspace};

const ID: &str = "workspace-1";

fn none() -> MutationOptions<'static> {
    MutationOptions::default()
}

fn plain() -> Setup {
    Setup::new([workspace(json!({}))])
}

/// Opens once, for every waiter.
#[derive(Default)]
struct Gate(Mutex<bool>, std::sync::Condvar);

impl Gate {
    fn open(&self) {
        *self.0.lock().unwrap() = true;
        self.1.notify_all();
    }
    fn wait(&self) {
        let opened = self.0.lock().unwrap();
        let (opened, _) = self.1.wait_timeout_while(opened, Duration::from_secs(10), |open| !*open).unwrap();
        assert!(*opened, "the generation was never cancelled");
    }
}

/// ts: revoking access stops a server still being adopted when its generation is cancelled
#[test]
fn revoking_access_stops_a_server_still_being_adopted_when_its_generation_is_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let cancelled = Arc::new(Gate::default());
    let (looking, adopting) = mpsc::channel();
    let gate = Arc::clone(&cancelled);
    let jobs = BackgroundJobs::new(dir.path())
        .with_settle(Duration::ZERO)
        .with_stop_grace(Duration::from_millis(500))
        .with_port_lookup(None)
        .with_lookups(ProcessLookups {
            group_members: Arc::new(move |group| {
                looking.send(()).ok();
                gate.wait();
                try_process_group_members(group)
            }),
            ..ProcessLookups::default()
        });
    let jobs = Arc::new(jobs);
    let id = jobs.new_job_id();
    let mut server = Command::new("node")
        .args(["-e", "setTimeout(() => {}, 30000)"])
        .env(BACKGROUND_JOB_MARKER, &id)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    let group = i32::try_from(server.id()).unwrap();
    // Reaps the server as soon as it ends, as its shell's parent would.
    let (exited, ended) = mpsc::channel();
    std::thread::spawn(move || exited.send(server.wait()).ok());

    let adoption = std::thread::spawn({
        let (jobs, id, cwd) = (Arc::clone(&jobs), id.clone(), dir.path().to_path_buf());
        move || {
            assert!(cwd.is_dir());
            let input = AdoptInput {
                id: &id,
                chat_id: "chat",
                workspace_id: ID,
                command: "server &",
                description: None,
                group,
                output: None,
            };
            jobs.adopt(input).unwrap().is_some()
        }
    });
    adopting.recv_timeout(Duration::from_secs(10)).expect("the adoption to look at the group");

    let adoption = Mutex::new(Some(adoption));
    let mut setup = plain().hook(move |step| {
        if *step == Step::CancelGenerations {
            cancelled.open();
            let adopted = adoption.lock().unwrap().take().unwrap().join().unwrap();
            assert!(adopted, "the cancelled reply still hands its server over");
        }
        Ok(())
    });
    let stopping = Arc::clone(&jobs);
    setup.follow_through =
        Box::new(move |workspace_id| stopping.stop_workspace(workspace_id, JobEndReason::AccessChanged).map(|()| None));
    let (service, _) = setup.start();
    let saved = service.update(ID, &json!({ "permission": "none" }), none()).unwrap();
    assert_eq!(saved.get("permission"), Some(&Value::from("none")));
    assert_eq!(jobs.get("chat", &id).unwrap().end_reason, Some(JobEndReason::AccessChanged));
    let status = ended.recv_timeout(Duration::from_secs(10)).expect("the server to end").unwrap();
    assert!(status.signal().is_some(), "the server was stopped, it did not finish: {status}");
    jobs.shutdown();
}

struct CanvasModule(DesignCanvasViews);

impl DesignCanvasFlushableModule for CanvasModule {
    fn design_canvas_views(&self) -> &dyn DesignCanvasFlushableViews {
        &self.0
    }
}

/// ts: shared workspace removal registers tracking synchronously before its first await
#[test]
fn shared_workspace_removal_is_tracked_before_its_first_step() {
    let loads = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&loads);
    let loader = Arc::new(DesignCanvasLoader::new(DesignCanvasLoaderDeps {
        load_module: Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(Arc::new(CanvasModule(DesignCanvasViews::default()))) })
        }),
        peek_registered: None,
        on_flush_error: None,
    }));
    // What the removal's own first step sees: the operation is already registered.
    let seen = Arc::new(Mutex::new(None));
    let mut setup = plain().hook({
        let (loader, seen) = (Arc::clone(&loader), Arc::clone(&seen));
        move |step| {
            if *step == Step::CancelGenerations {
                *seen.lock().unwrap() = Some(loader.begin_shutdown());
            }
            Ok(())
        }
    });
    let tracking = Arc::clone(&loader);
    setup.track = Box::new(move || Box::new(tracking.track_blocking()));
    let (service, _) = setup.start();
    service.remove(ID, none()).unwrap();
    assert_eq!(*seen.lock().unwrap(), Some(true), "a removal is tracked from the moment it is admitted");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let options = FlushViewsOptions { drain_budget_ms: Some(1_000) };
    assert_eq!(runtime.block_on(loader.flush_for_shutdown(options)), Ok(false));
    assert_eq!(loads.load(Ordering::SeqCst), 0);
}

/// App controls whose workspace memory change goes through the workspace service.
struct Controls {
    workspaces: WorkspaceService,
    state: AppControlState,
    writes: Cell<usize>,
}

impl AppControlHost for Controls {
    fn read(&self, _: Option<&str>) -> Result<AppControlState, String> {
        Ok(self.state.clone())
    }
    fn commit(&self, operation: &AppControlOperation, _: &AppControlContext<'_>) -> Result<Option<CommitNote>, String> {
        let change = json!({ "memoryEnabled": operation.value.clone() });
        self.workspaces.update(ID, &change, none()).map(|_| None)
    }
    fn load_operations(&self) -> Result<Vec<StoredAppOperation>, String> {
        Ok(Vec::new())
    }
    fn save_operations(&self, _: &[StoredAppOperation]) -> Result<(), String> {
        self.writes.set(self.writes.get() + 1);
        Ok(())
    }
    fn changed(&self) {}
    fn now(&self) -> i64 {
        1
    }
}

#[derive(Default)]
struct Chat(RefCell<Vec<AppControlPanel>>);

impl AppToolChat for Chat {
    fn present(&self, panel: AppControlPanel) -> Result<(), String> {
        self.0.borrow_mut().push(panel);
        Ok(())
    }
    fn open(&self, destination: &str) -> Result<Value, String> {
        Err(format!("{destination} was not asked for"))
    }
}

/// ts: agent workspace Memory redirects before intent while the caller is awaiting its tool
#[test]
fn agent_workspace_memory_redirects_before_intent_while_the_caller_awaits_its_tool() {
    let (workspaces, host) = plain()
        .hook(|step| match step {
            Step::CancelGenerations => Err("caller cannot settle while awaiting its tool".to_owned()),
            _ => Ok(()),
        })
        .start();
    let state = AppControlState { workspace: Some(workspace(json!({}))), ..AppControlState::default() };
    let revision = state.revision("memory.workspace");
    let service = AppControlsService::new(Controls { workspaces, state, writes: Cell::new(0) });
    let (chat, ids) = (Chat::default(), SequentialIds::new(1, 1));
    let tools = AidenAppTools {
        service: &service,
        context: AppControlContext {
            actor: "agent",
            workspace_id: Some(ID),
            target: "This desktop",
            human_gesture: false,
            allowed_controls: None,
            remote: false,
            is_current: &|| true,
            authorize: None,
        },
        turn: AppToolTurn { live_state: true, can_open: true },
        chat: &chat,
        ids: &ids,
    };
    let result = tools
        .execute(
            "aiden_set_preference",
            &json!({
                "control": "memory.workspace", "value": false,
                "expectedRevision": revision, "operationId": "active_caller",
            }),
        )
        .unwrap();
    assert_eq!(result.get("status"), Some(&Value::from("foreground_required")));
    assert_eq!(chat.0.borrow().len(), 1);
    assert_eq!(service.host().writes.get(), 0, "no intent is written down");
    assert!(host.events().is_empty());
    assert!(host.state().saved.is_empty());
}

/// ts: removing a workspace drops its artifacts, and a failure there does not undo the removal
#[test]
fn removing_a_workspace_drops_its_artifacts_and_a_failure_there_does_not_undo_the_removal() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Arc::new(tokio::runtime::Runtime::new().unwrap());
    let store = WorkspaceArtifactStore::new(WorkspaceArtifactStoreOptions::new(dir.path().to_path_buf()));
    let compiled = compile_aum(r#"<Visual title="PRs"><Text>Open</Text></Visual>"#, CompileAumOptions::default());
    let content = WorkspaceArtifactContent {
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
        sources: Vec::new(),
        actions: Vec::new(),
        refresh: WorkspaceArtifactRefreshV1 { on_open: true, interval_seconds: None },
    };
    runtime.block_on(store.create(ID, content, WorkspaceArtifactWriteOptions::default())).unwrap();
    assert_eq!(runtime.block_on(store.list(ID)).unwrap().len(), 1);
    let (service, host) = plain()
        .hook({
            let (store, runtime) = (store.clone(), Arc::clone(&runtime));
            move |step| match step {
                Step::RemoveArtifacts(id) => runtime.block_on(store.remove_workspace(id)),
                _ => Ok(()),
            }
        })
        .start();
    service.remove(ID, none()).unwrap();
    assert!(runtime.block_on(store.list(ID)).unwrap().is_empty());
    assert!(host.events().contains(&"remove-record".to_owned()));

    let (service, host) = plain()
        .hook(|step| match step {
            Step::RemoveArtifacts(_) => Err("disk full".to_owned()),
            _ => Ok(()),
        })
        .start();
    service.remove(ID, none()).unwrap();
    assert!(host.events().contains(&"remove-record".to_owned()));
}

/// ts: removing a workspace ends the design grants on its folder and no others
#[test]
fn removing_a_workspace_ends_the_design_grants_on_its_folder_and_no_others() {
    let grants = Arc::new(DesignGrantRegistry::new());
    let inside = grants.issue("chat-1", "/work/site");
    let elsewhere = grants.issue("chat-2", "/work/other");
    let revoking = Arc::clone(&grants);
    let (service, _) = Setup::new([workspace(json!({ "folderPath": "/work/site" }))])
        .hook(move |step| {
            if let Step::RevokeDesignGrants(root) = step {
                revoking.revoke_root(root);
            }
            Ok(())
        })
        .start();
    service.remove(ID, none()).unwrap();
    assert!(grants.resolve(&inside).is_none());
    assert!(grants.resolve(&elsewhere).is_some());
}

struct Apps {
    forgotten: Mutex<Vec<String>>,
    fails: bool,
}

impl WorkspaceAppsCleanup for Apps {
    fn forget_workspace<'a>(&'a self, workspace_id: &'a str, _: Option<&'a str>) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if self.fails {
                return Err("stop failed".to_owned());
            }
            self.forgotten.lock().unwrap().push(workspace_id.to_owned());
            Ok(())
        })
    }
}

/// The design canvases and views of one profile.
struct Canvases {
    root: tempfile::TempDir,
    store: Arc<DesignCanvasStore>,
    views: DesignCanvasViews,
    runtime: Arc<tokio::runtime::Runtime>,
}

impl Canvases {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(DesignCanvasStore::for_root(root.path().join("canvases")));
        let views = DesignCanvasViews::for_root(root.path().join("views"));
        Self { root, store, views, runtime: Arc::new(tokio::runtime::Runtime::new().unwrap()) }
    }

    fn save(&self, workspace_id: &str) {
        let canvas = empty_design_canvas();
        let saving = self.store.save(workspace_id, &canvas, 0, SaveOptions::default());
        self.runtime.block_on(saving).unwrap();
    }

    fn folder(&self) -> PathBuf {
        self.root.path().join("canvases")
    }

    /// The workspace service whose removals run the real design clean-up.
    fn service(&self, apps: Option<Arc<Apps>>) -> (WorkspaceService, support::FakeHost) {
        let cleanup = create_design_workspace_cleanup(DesignWorkspaceCleanupDeps {
            store: Arc::clone(&self.store) as _,
            views: Arc::new(self.views.clone()),
            apps: apps.map(|apps| apps as Arc<dyn WorkspaceAppsCleanup>),
        });
        let runtime = Arc::clone(&self.runtime);
        plain()
            .hook(move |step| match step {
                Step::RemoveDesignCanvas(id, folder) => {
                    runtime.block_on(cleanup.remove_workspace(id, folder.as_deref()))
                }
                _ => Ok(()),
            })
            .start()
    }
}

/// The canvas files in `folder`.
fn canvas_files(folder: &Path) -> Vec<String> {
    let names = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap());
    names.filter(|name| name.starts_with("workspace")).collect()
}

/// ts: removing a workspace forgets its design apps, and a failure there still deletes the canvas
#[test]
fn removing_a_workspace_forgets_its_design_apps_and_a_failure_there_still_deletes_the_canvas() {
    let canvases = Canvases::new();
    canvases.save(ID);
    let apps = Arc::new(Apps { forgotten: Mutex::default(), fails: false });
    let (service, _) = canvases.service(Some(Arc::clone(&apps)));
    service.remove(ID, none()).unwrap();
    assert_eq!(*apps.forgotten.lock().unwrap(), [ID]);

    canvases.save(ID);
    let (service, host) = canvases.service(Some(Arc::new(Apps { forgotten: Mutex::default(), fails: true })));
    service.remove(ID, none()).unwrap();
    assert!(host.events().contains(&"remove-record".to_owned()));
    assert!(canvas_files(&canvases.folder()).is_empty());
}

/// ts: removing a workspace deletes its design canvas, the copies set aside as corrupt, and its chats' views
#[test]
fn removing_a_workspace_deletes_its_design_canvas_the_corrupt_copies_and_its_chats_views() {
    let canvases = Canvases::new();
    canvases.save(ID);
    canvases.save("workspace-2");
    std::fs::write(canvases.folder().join("workspace-1.json.corrupt-1"), "{").unwrap();
    let view = DesignChatView {
        page_id: "page-1".to_owned(),
        viewport: DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 },
        size: None,
    };
    let views = &canvases.views;
    let view_files = || std::fs::read_dir(canvases.root.path().join("views")).unwrap().count();
    canvases.runtime.block_on(async {
        views.report("chat-1", ID, view, 0, true, None).await.unwrap();
        views.flush(FlushViewsOptions::default()).await.unwrap();
    });
    assert_eq!(view_files(), 1);
    let (service, _) = canvases.service(None);
    service.remove(ID, none()).unwrap();
    assert_eq!(canvas_files(&canvases.folder()), ["workspace-2.json"]);
    assert_eq!(view_files(), 0);
    assert_eq!(canvases.runtime.block_on(views.get("chat-1", ID)).unwrap(), None);

    // A cleanup that fails is logged; the workspace is still removed.
    let (service, host) = plain()
        .hook(|step| match step {
            Step::RemoveDesignCanvas(..) => Err("disk failed".to_owned()),
            _ => Ok(()),
        })
        .start();
    service.remove(ID, none()).unwrap();
    assert!(host.events().contains(&"remove-record".to_owned()));
}
