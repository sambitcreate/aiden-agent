//! port-of: main/services/workspace-artifacts/store.test.ts

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_artifacts::store::{
    WorkspaceArtifactContent, WorkspaceArtifactStore, WorkspaceArtifactStoreOptions, WorkspaceArtifactWriteOptions,
    WriteFold, free_workspace_artifact_title, workspace_artifact_digest,
};
use aiden_artifacts::types::{
    WORKSPACE_ARTIFACT_LIMITS, WorkspaceArtifactActionV1, WorkspaceArtifactParamType, WorkspaceArtifactParamV1,
    WorkspaceArtifactParse, WorkspaceArtifactRefreshV1, WorkspaceArtifactSourceResultV1, WorkspaceArtifactSourceStatus,
    WorkspaceArtifactSourceV1, resolve_workspace_artifact_command, workspace_artifact_action_problem,
};
use aiden_genui_core::aiden_ui::{AIDEN_UI_CATALOG_VERSION, ChatUiVisualV1, CompileAumOptions, compile_aum};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tempfile::TempDir;

struct StoreFixture {
    dir: TempDir,
    clock: Arc<AtomicU64>,
    ids: Arc<AtomicU64>,
    store: WorkspaceArtifactStore,
}

impl StoreFixture {
    fn open() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(AtomicU64::new(1_000));
        let ids = Arc::new(AtomicU64::new(0));
        let store = Self::make_store(dir.path(), clock.clone(), ids.clone());
        Self { dir, clock, ids, store }
    }

    fn make_store(root: &std::path::Path, clock: Arc<AtomicU64>, ids: Arc<AtomicU64>) -> WorkspaceArtifactStore {
        let mut opts = WorkspaceArtifactStoreOptions::new(root.to_path_buf());
        opts.now = Arc::new(move || clock.fetch_add(1, Ordering::SeqCst) + 1);
        opts.new_id = Arc::new(move || format!("art{}", ids.fetch_add(1, Ordering::SeqCst) + 1));
        WorkspaceArtifactStore::new(opts)
    }

    fn reopen(&self) -> WorkspaceArtifactStore {
        Self::make_store(self.dir.path(), self.clock.clone(), self.ids.clone())
    }
}

fn page(title: &str) -> ChatUiVisualV1 {
    let compiled = compile_aum(
        &format!(r#"<Visual title="{title}"><Text>{{len($pulls)}} open</Text></Visual>"#),
        CompileAumOptions::default(),
    );
    ChatUiVisualV1 {
        version: 1,
        kind: "ui".to_owned(),
        id: "pending".to_owned(),
        tool_call_id: None,
        title: title.to_owned(),
        layout: None,
        catalog_version: AIDEN_UI_CATALOG_VERSION,
        tree: compiled.tree.unwrap(),
        data_json: compiled.data_json,
        state: compiled.state,
        fallback_text: compiled.fallback_text,
    }
}

fn heading(text: &str) -> ChatUiVisualV1 {
    let compiled =
        compile_aum(&format!(r#"<Visual title="x"><Text>{text}</Text></Visual>"#), CompileAumOptions::default());
    let mut p = page("Open PRs");
    p.tree = compiled.tree.unwrap();
    p.fallback_text = compiled.fallback_text;
    p
}

fn pulls_source() -> WorkspaceArtifactSourceV1 {
    WorkspaceArtifactSourceV1::Shell {
        name: "pulls".to_owned(),
        command: "gh pr list --json number".to_owned(),
        parse: WorkspaceArtifactParse::Json,
    }
}

fn default_content() -> WorkspaceArtifactContent {
    WorkspaceArtifactContent {
        title: "Open PRs".to_owned(),
        description: None,
        visual: page("Open PRs"),
        markup: None,
        markup_dropped: false,
        initial_state: None,
        sources: vec![pulls_source()],
        actions: Vec::new(),
        refresh: WorkspaceArtifactRefreshV1 { on_open: true, interval_seconds: None },
    }
}

fn allowed(c: &WorkspaceArtifactContent) -> WorkspaceArtifactWriteOptions<'static> {
    WorkspaceArtifactWriteOptions {
        approved_digest: Some(workspace_artifact_digest(&c.sources, &c.actions)),
        ..Default::default()
    }
}

fn state_map(v: Value) -> IndexMap<String, Value> {
    match v {
        Value::Object(o) => o.into_iter().collect(),
        _ => IndexMap::new(),
    }
}

/// ts: artifacts persist per workspace and survive a restart
#[tokio::test]
async fn artifacts_persist_per_workspace_and_survive_restart() {
    let f = StoreFixture::open();
    let created = f
        .store
        .create(
            "ws1",
            default_content(),
            WorkspaceArtifactWriteOptions { chat_id: Some("chat-1".to_owned()), ..Default::default() },
        )
        .await
        .unwrap();
    assert_eq!(created.id, "art1");
    assert_eq!(created.visual.id, "art1");
    assert_eq!(created.revision, 1);
    assert_eq!(created.created_by_chat_id.as_deref(), Some("chat-1"));
    assert!(created.approved_digest.is_none());
    assert!(f.store.list("ws2").await.unwrap().is_empty());

    let listed = f.reopen().list("ws1").await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].artifact.visual.title, "Open PRs");
    assert_eq!(listed[0].digest, workspace_artifact_digest(&[pulls_source()], &[]));
}

/// ts: a workspace keeps titles unique and stops at its artifact limit
#[tokio::test]
async fn workspace_keeps_titles_unique_and_stops_at_limit() {
    let f = StoreFixture::open();
    let first = f.store.create("ws1", default_content(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert!(
        f.store
            .create("ws1", default_content(), WorkspaceArtifactWriteOptions::default())
            .await
            .unwrap_err()
            .contains(&format!("already exists here (id {})", first.id))
    );
    let mut c2 = default_content();
    c2.title = "Second".to_owned();
    let second = f.store.create("ws1", c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert!(
        f.store
            .rename("ws1", &second.id, "Open PRs")
            .await
            .unwrap_err()
            .contains(&format!("(id {}) is already named \"Open PRs\"", first.id))
    );
    for index in 2..WORKSPACE_ARTIFACT_LIMITS.per_workspace {
        let mut c = default_content();
        c.title = format!("Page {index}");
        f.store.create("ws1", c, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    }
    let mut extra = default_content();
    extra.title = "One more".to_owned();
    assert!(
        f.store
            .create("ws1", extra, WorkspaceArtifactWriteOptions::default())
            .await
            .unwrap_err()
            .contains("Update or delete one first")
    );
}

/// ts: an approval covers only the exact commands that were approved
#[tokio::test]
async fn approval_covers_only_exact_commands() {
    let f = StoreFixture::open();
    let mut stale_c = default_content();
    stale_c.title = "Stale".to_owned();
    let mut empty_c = default_content();
    empty_c.sources.clear();
    let stale = f.store.create("ws1", stale_c, allowed(&empty_c)).await.unwrap();
    assert!(stale.approved_digest.is_none());
    f.store.delete("ws1", &stale.id).await.unwrap();

    let c = default_content();
    let created = f.store.create("ws1", c.clone(), allowed(&c)).await.unwrap();
    assert_eq!(created.approved_digest.as_deref(), Some(workspace_artifact_digest(&[pulls_source()], &[]).as_str()));

    let mut repage_c = default_content();
    repage_c.title = "Pulls".to_owned();
    repage_c.visual = page("Pulls");
    let repaged =
        f.store.replace("ws1", &created.id, repage_c, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert_eq!(repaged.revision, 2);
    assert_eq!(repaged.approved_digest, created.approved_digest);
    assert_eq!(repaged.visual.title, "Pulls");

    let mut changed_c = default_content();
    changed_c.sources = vec![WorkspaceArtifactSourceV1::Shell {
        name: "pulls".to_owned(),
        command: "rm -rf .".to_owned(),
        parse: WorkspaceArtifactParse::Json,
    }];
    let changed =
        f.store.replace("ws1", &created.id, changed_c, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert!(changed.approved_digest.is_none());
    assert!(
        f.store
            .approve("ws1", &created.id, created.approved_digest.as_deref().unwrap())
            .await
            .unwrap_err()
            .contains("changed after you looked")
    );
    let view = f.store.get("ws1", &created.id).await.unwrap().unwrap();
    let approved = f.store.approve("ws1", &created.id, &view.digest).await.unwrap();
    assert_eq!(approved.approved_digest.as_deref(), Some(view.digest.as_str()));
}

/// ts: an unchanged save makes no version but still records an approval the person just gave
#[tokio::test]
async fn unchanged_save_makes_no_version_but_records_approval() {
    let f = StoreFixture::open();
    let c = default_content();
    let created = f.store.create("ws1", c.clone(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let same = f.store.replace("ws1", &created.id, c.clone(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert_eq!(same.revision, 1);
    assert!(f.store.history("ws1", &created.id).await.unwrap().is_empty());
    let approved = f.store.replace("ws1", &created.id, c.clone(), allowed(&c)).await.unwrap();
    assert_eq!(approved.revision, 1);
    assert_eq!(approved.approved_digest.as_deref(), Some(workspace_artifact_digest(&[pulls_source()], &[]).as_str()));
    assert_eq!(
        f.store.get("ws1", &created.id).await.unwrap().unwrap().artifact.approved_digest,
        approved.approved_digest
    );
}

/// ts: replacing the revision a caller saved earlier keeps no version for it
#[tokio::test]
async fn replacing_folded_revision_keeps_no_version() {
    let f = StoreFixture::open();
    let created = f.store.create("ws1", default_content(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c1 = default_content();
    c1.description = Some("one".to_owned());
    let first = f.store.replace("ws1", &created.id, c1, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c2 = default_content();
    c2.description = Some("two".to_owned());
    let second = f
        .store
        .replace(
            "ws1",
            &created.id,
            c2,
            WorkspaceArtifactWriteOptions {
                fold: Some(WriteFold { revision: first.revision, title: first.visual.title.clone() }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut c3 = default_content();
    c3.description = Some("three".to_owned());
    f.store
        .replace(
            "ws1",
            &created.id,
            c3,
            WorkspaceArtifactWriteOptions {
                fold: Some(WriteFold { revision: first.revision, title: first.visual.title }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let revs: Vec<u64> = f.store.history("ws1", &created.id).await.unwrap().into_iter().map(|e| e.revision).collect();
    assert_eq!(revs, vec![second.revision, created.revision]);
}

/// ts: a failed refresh keeps the last good data and drops sources that were removed
#[tokio::test]
async fn failed_refresh_keeps_last_good_data_and_drops_removed_sources() {
    let f = StoreFixture::open();
    let todo = WorkspaceArtifactSourceV1::File {
        name: "todo".to_owned(),
        file: "TODO.md".to_owned(),
        parse: WorkspaceArtifactParse::Lines,
    };
    let mut c = default_content();
    c.sources = vec![pulls_source(), todo];
    let artifact = f.store.create("ws1", c, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut r1 = IndexMap::new();
    r1.insert(
        "pulls".to_owned(),
        WorkspaceArtifactSourceResultV1 {
            status: WorkspaceArtifactSourceStatus::Ok,
            at: 1,
            data_json: Some("[1]".to_owned()),
            error: None,
            folder: None,
            policy_denied: None,
        },
    );
    r1.insert(
        "todo".to_owned(),
        WorkspaceArtifactSourceResultV1 {
            status: WorkspaceArtifactSourceStatus::Ok,
            at: 1,
            data_json: Some(r#"["a"]"#.to_owned()),
            error: None,
            folder: None,
            policy_denied: None,
        },
    );
    f.store.save_snapshot("ws1", &artifact.id, artifact.revision, &artifact.sources, &r1).await.unwrap();

    let mut r2 = IndexMap::new();
    r2.insert(
        "pulls".to_owned(),
        WorkspaceArtifactSourceResultV1 {
            status: WorkspaceArtifactSourceStatus::Error,
            at: 2,
            data_json: None,
            error: Some("gh: offline".to_owned()),
            folder: None,
            policy_denied: None,
        },
    );
    let after = f.store.save_snapshot("ws1", &artifact.id, artifact.revision, &artifact.sources, &r2).await.unwrap();
    assert_eq!(after.sources.get("pulls").unwrap().data_json.as_deref(), Some("[1]"));
    assert_eq!(after.sources.get("pulls").unwrap().error.as_deref(), Some("gh: offline"));
    assert_eq!(after.sources.get("todo").unwrap().data_json.as_deref(), Some(r#"["a"]"#));

    let narrowed = f
        .store
        .replace("ws1", &artifact.id, default_content(), WorkspaceArtifactWriteOptions::default())
        .await
        .unwrap();
    let snap = f
        .store
        .save_snapshot("ws1", &narrowed.id, narrowed.revision, &narrowed.sources, &IndexMap::new())
        .await
        .unwrap();
    let keys: Vec<_> = snap.sources.keys().cloned().collect();
    assert_eq!(keys, vec!["pulls".to_owned()]);
}

/// ts: deleting an artifact removes its snapshot, and removing the workspace removes its files
#[tokio::test]
async fn deleting_artifact_removes_snapshot_and_removing_workspace_removes_files() {
    let f = StoreFixture::open();
    let artifact = f.store.create("ws1", default_content(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut r = IndexMap::new();
    r.insert(
        "pulls".to_owned(),
        WorkspaceArtifactSourceResultV1 {
            status: WorkspaceArtifactSourceStatus::Ok,
            at: 1,
            data_json: Some("[]".to_owned()),
            error: None,
            folder: None,
            policy_denied: None,
        },
    );
    f.store.save_snapshot("ws1", &artifact.id, artifact.revision, &artifact.sources, &r).await.unwrap();
    assert!(f.store.delete("ws1", &artifact.id).await.unwrap());
    assert!(!f.store.delete("ws1", &artifact.id).await.unwrap());
    assert!(f.store.list("ws1").await.unwrap().is_empty());

    f.store.create("ws1", default_content(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    f.store.remove_workspace("ws1").await.unwrap();
    let names: Vec<String> = std::fs::read_dir(f.dir.path())
        .unwrap()
        .filter_map(|e| e.ok().and_then(|e| e.file_name().into_string().ok()))
        .filter(|n| n.starts_with("ws1"))
        .collect();
    assert!(names.is_empty());
    assert!(f.store.list("ws1").await.unwrap().is_empty());
}

/// ts: an entry edited into an invalid shape is set aside, not repaired, and survives later writes
#[tokio::test]
async fn invalid_entry_is_set_aside_and_survives_writes() {
    let f = StoreFixture::open();
    f.store.create("ws1", default_content(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c2 = default_content();
    c2.title = "Second".to_owned();
    f.store.create("ws1", c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let file = f.dir.path().join("ws1.json");
    let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    doc["artifacts"][0]["sources"] = json!([{ "name": "x", "kind": "file", "file": "../../etc/passwd" }]);
    std::fs::write(&file, serde_json::to_string(&doc).unwrap()).unwrap();

    let reopened = f.reopen();
    let titles: Vec<_> = reopened.list("ws1").await.unwrap().into_iter().map(|v| v.artifact.visual.title).collect();
    assert_eq!(titles, vec!["Second".to_owned()]);
    let mut c3 = default_content();
    c3.title = "Third".to_owned();
    reopened.create("ws1", c3, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        written["unreadable"][0]["sources"],
        json!([{ "name": "x", "kind": "file", "file": "../../etc/passwd" }])
    );
}

/// ts: a page saved before a placeholder rule tightened stays listed, with that action turned off
#[tokio::test]
async fn page_saved_before_rule_tightened_stays_listed_with_action_off() {
    let f = StoreFixture::open();
    let fetch = WorkspaceArtifactActionV1 {
        name: "fetch".to_owned(),
        label: "Fetch".to_owned(),
        command: "git fetch origin {{ref}}".to_owned(),
        params: vec![WorkspaceArtifactParamV1 {
            name: "ref".to_owned(),
            param_type: WorkspaceArtifactParamType::String,
        }],
    };
    let mut c = default_content();
    c.actions = vec![fetch.clone()];
    let created = f.store.create("ws1", c, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let file = f.dir.path().join("ws1.json");
    let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let mut stale = fetch.clone();
    stale.name = "probe".to_owned();
    stale.label = "Probe".to_owned();
    stale.command = "git fetch --upload-p {{ref}} .".to_owned();
    doc["artifacts"][0]["actions"].as_array_mut().unwrap().push(serde_json::to_value(&stale).unwrap());
    std::fs::write(&file, serde_json::to_string(&doc).unwrap()).unwrap();

    let reopened = f.reopen();
    let kept = reopened.get("ws1", &created.id).await.unwrap().unwrap().artifact;
    let names: Vec<_> = kept.actions.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, vec!["fetch", "probe"]);
    let probe = kept.actions.iter().find(|a| a.name == "probe").unwrap();
    assert!(workspace_artifact_action_problem(probe).is_some());
    assert!(resolve_workspace_artifact_command(probe, &[json!("./x.sh")]).unwrap_err().contains("Probe is turned off"));
    assert!(workspace_artifact_action_problem(&kept.actions[0]).is_none());
    assert_eq!(
        resolve_workspace_artifact_command(&kept.actions[0], &[json!("main")]).unwrap().preview(),
        "GIT_LITERAL_PATHSPECS=1 git fetch origin 'main'"
    );

    let mut c2 = default_content();
    c2.title = "Second".to_owned();
    reopened.create("ws1", c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c_clean = default_content();
    c_clean.actions = vec![fetch];
    reopened.replace("ws1", &created.id, c_clean, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(written["artifacts"].as_array().unwrap().len(), 2);
    assert!(written.get("unreadable").is_none());
    let earlier = f.reopen().revision("ws1", &created.id, created.revision).await.unwrap().unwrap();
    let enames: Vec<_> = earlier.actions.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(enames, vec!["fetch", "probe"]);
}

/// ts: an approval given while a button was turned off asks again once a later release's rules turn it on
#[tokio::test]
async fn approval_while_button_off_asks_again_when_turned_on() {
    let f = StoreFixture::open();
    let comment = WorkspaceArtifactActionV1 {
        name: "comment".to_owned(),
        label: "Comment".to_owned(),
        command: "gh issue comment {{issue}} --body {{text}}".to_owned(),
        params: vec![
            WorkspaceArtifactParamV1 { name: "issue".to_owned(), param_type: WorkspaceArtifactParamType::String },
            WorkspaceArtifactParamV1 { name: "text".to_owned(), param_type: WorkspaceArtifactParamType::String },
        ],
    };
    let mut c = default_content();
    c.actions = vec![comment.clone()];
    let created = f.store.create("ws1", c, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert!(workspace_artifact_action_problem(&comment).is_none());
    let shown_while_off =
        aiden_artifacts::store::workspace_artifact_digest_with(&[pulls_source()], &[comment.clone()], &|_| true);
    let file = f.dir.path().join("ws1.json");
    let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    doc["artifacts"][0]["approvedDigest"] = json!(shown_while_off);
    std::fs::write(&file, serde_json::to_string(&doc).unwrap()).unwrap();

    let view = f.reopen().get("ws1", &created.id).await.unwrap().unwrap();
    assert_eq!(view.artifact.approved_digest.as_deref(), Some(shown_while_off.as_str()));
    assert_ne!(view.digest, shown_while_off);
    assert_eq!(
        view.digest,
        aiden_artifacts::store::workspace_artifact_digest_with(&[pulls_source()], &[comment], &|_| false)
    );
    let approved = f.store.approve("ws1", &created.id, &view.digest).await.unwrap();
    assert_eq!(approved.approved_digest.as_deref(), Some(view.digest.as_str()));
}

/// ts: a page set aside earlier comes back once it reads again, and a copy of a live page stays aside
#[tokio::test]
async fn set_aside_page_returns_when_readable_and_duplicate_stays_aside() {
    let f = StoreFixture::open();
    let first = f.store.create("ws1", default_content(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c2 = default_content();
    c2.title = "Second".to_owned();
    let second = f.store.create("ws1", c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let file = f.dir.path().join("ws1.json");
    let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let mut stale_copy = doc["artifacts"][0].clone();
    stale_copy["description"] = json!("stale copy");
    let second_raw = doc["artifacts"][1].clone();
    doc["unreadable"] = json!([second_raw, stale_copy]);
    doc["artifacts"] = json!([doc["artifacts"][0].clone()]);
    std::fs::write(&file, serde_json::to_string(&doc).unwrap()).unwrap();

    let reopened = f.reopen();
    let mut ids: Vec<_> = reopened.list("ws1").await.unwrap().into_iter().map(|v| v.artifact.id).collect();
    ids.sort();
    let mut want = vec![first.id.clone(), second.id.clone()];
    want.sort();
    assert_eq!(ids, want);
    assert!(reopened.get("ws1", &first.id).await.unwrap().unwrap().artifact.description.is_none());
    reopened.rename("ws1", &second.id, "Back").await.unwrap();
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(written["artifacts"].as_array().unwrap().len(), 2);
    assert_eq!(written["unreadable"].as_array().unwrap().len(), 1);
    assert_eq!(written["unreadable"][0]["description"], "stale copy");
}

/// ts: page state is saved only while it stays small and wire-safe
#[tokio::test]
async fn page_state_saved_only_while_small_and_wire_safe() {
    let f = StoreFixture::open();
    let artifact = f.store.create("ws1", default_content(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    f.store.save_state("ws1", &artifact.id, artifact.revision, state_map(json!({ "tab": "mine" }))).await.unwrap();
    assert_eq!(
        serde_json::to_value(&f.store.get("ws1", &artifact.id).await.unwrap().unwrap().artifact.visual.state).unwrap(),
        json!({ "tab": "mine" })
    );
    assert!(
        f.store
            .save_state("ws1", &artifact.id, artifact.revision, state_map(json!({ "blob": "x".repeat(5_000) })))
            .await
            .unwrap_err()
            .contains("too large")
    );
    assert!(
        f.store
            .save_state("ws1", &artifact.id, artifact.revision, state_map(json!({ "token": "x" })))
            .await
            .unwrap_err()
            .contains("reserved")
    );
}

/// ts: the state the markup declared is kept apart from the state the person saves
#[tokio::test]
async fn declared_initial_state_kept_apart_from_saved_state() {
    let f = StoreFixture::open();
    let declared = state_map(json!({ "tab": "all" }));
    let mut c = default_content();
    c.visual.state = Some(declared.clone());
    c.initial_state = Some(declared.clone());
    let created = f.store.create("ws1", c, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    f.store.save_state("ws1", &created.id, created.revision, state_map(json!({ "tab": "mine" }))).await.unwrap();
    let saved = f.reopen().get("ws1", &created.id).await.unwrap().unwrap().artifact;
    assert_eq!(serde_json::to_value(&saved.visual.state).unwrap(), json!({ "tab": "mine" }));
    assert_eq!(serde_json::to_value(&saved.initial_state).unwrap(), json!({ "tab": "all" }));

    let mut c2 = default_content();
    c2.visual.state = Some(state_map(json!({ "tab": "open" })));
    c2.initial_state = Some(state_map(json!({ "tab": "open" })));
    f.store.replace("ws1", &created.id, c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert_eq!(
        serde_json::to_value(&f.store.get("ws1", &created.id).await.unwrap().unwrap().artifact.initial_state).unwrap(),
        json!({ "tab": "open" })
    );
    f.store.replace("ws1", &created.id, default_content(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert!(f.store.get("ws1", &created.id).await.unwrap().unwrap().artifact.initial_state.is_none());
    let restored = f.store.restore("ws1", &created.id, 1, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert_eq!(serde_json::to_value(&restored.initial_state).unwrap(), json!({ "tab": "all" }));
}

/// ts: a colliding title takes the first free number, staying within the title limit
#[test]
fn colliding_title_takes_first_free_number_within_limit() {
    let set = |items: &[&str]| -> HashSet<String> { items.iter().map(|s| (*s).to_owned()).collect() };
    assert_eq!(free_workspace_artifact_title("PRs", &set(&["Other"])).unwrap(), "PRs");
    assert_eq!(free_workspace_artifact_title("PRs", &set(&["PRs", "PRs (2)"])).unwrap(), "PRs (3)");
    let long = "x".repeat(WORKSPACE_ARTIFACT_LIMITS.title_chars);
    let free = free_workspace_artifact_title(&long, &set(&[&long])).unwrap();
    assert_eq!(free.len(), WORKSPACE_ARTIFACT_LIMITS.title_chars);
    assert!(free.ends_with(" (2)"));
}

/// ts: each update keeps the version it replaced, at most five per page, newest first
#[tokio::test]
async fn each_update_keeps_replaced_version_max_five_newest_first() {
    let f = StoreFixture::open();
    let mut c1 = default_content();
    c1.visual = heading("v1");
    let created = f.store.create("ws1", c1, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    for version in 2..=7 {
        let mut c = default_content();
        c.visual = heading(&format!("v{version}"));
        f.store.replace("ws1", &created.id, c, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    }
    let history = f.reopen().history("ws1", &created.id).await.unwrap();
    let revs: Vec<u64> = history.iter().map(|e| e.revision).collect();
    assert_eq!(revs, vec![6, 5, 4, 3, 2]);
    assert_eq!(history[0].title, "Open PRs");
    assert!(history[0].needs_approval);

    f.store.rename("ws1", &created.id, "Pulls").await.unwrap();
    f.store.save_state("ws1", &created.id, created.revision, state_map(json!({ "tab": "mine" }))).await.unwrap();
    let view = f.store.get("ws1", &created.id).await.unwrap().unwrap();
    f.store.approve("ws1", &created.id, &view.digest).await.unwrap();
    assert_eq!(f.store.history("ws1", &created.id).await.unwrap().len(), 5);
    let mut want = IndexMap::new();
    want.insert(created.id.clone(), vec![6, 5, 4, 3, 2]);
    assert_eq!(f.store.earlier_revisions("ws1").await.unwrap(), want);
}

/// ts: restore brings an earlier page back as a new revision under the current name, and can itself be undone
#[tokio::test]
async fn restore_brings_earlier_page_back_under_current_name_and_can_undo() {
    let f = StoreFixture::open();
    let mut c1 = default_content();
    c1.visual = heading("first");
    c1.description = Some("Before".to_owned());
    let created = f.store.create("ws1", c1, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c2 = default_content();
    c2.visual = heading("second");
    c2.title = "Pulls".to_owned();
    c2.description = Some("After".to_owned());
    f.store.replace("ws1", &created.id, c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();

    let restored = f.store.restore("ws1", &created.id, 1, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert_eq!(restored.revision, 3);
    assert_eq!(restored.visual.title, "Pulls");
    assert_eq!(restored.description.as_deref(), Some("Before"));
    assert!(restored.visual.fallback_text.contains("first"));

    let history: Vec<_> =
        f.store.history("ws1", &created.id).await.unwrap().into_iter().map(|e| (e.revision, e.title)).collect();
    assert_eq!(history, vec![(2, "Pulls".to_owned()), (1, "Open PRs".to_owned())]);
    let undone = f.store.restore("ws1", &created.id, 2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert_eq!(undone.revision, 4);
    assert!(undone.visual.fallback_text.contains("second"));
}

/// ts: a restore keeps an approval only when it brings back the commands already approved
#[tokio::test]
async fn restore_keeps_approval_only_for_already_approved_commands() {
    let f = StoreFixture::open();
    let c1 = default_content();
    let created = f.store.create("ws1", c1.clone(), allowed(&c1)).await.unwrap();
    let risky = WorkspaceArtifactSourceV1::Shell {
        name: "pulls".to_owned(),
        command: "gh pr list --json number,title".to_owned(),
        parse: WorkspaceArtifactParse::Json,
    };
    let mut c2 = default_content();
    c2.visual = heading("two");
    f.store.replace("ws1", &created.id, c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c3 = default_content();
    c3.sources = vec![risky.clone()];
    f.store.replace("ws1", &created.id, c3.clone(), allowed(&c3)).await.unwrap();
    let summaries: Vec<_> = f
        .store
        .history("ws1", &created.id)
        .await
        .unwrap()
        .into_iter()
        .map(|e| (e.revision, e.needs_approval))
        .collect();
    assert_eq!(summaries, vec![(2, true), (1, true)]);

    let back = f.store.restore("ws1", &created.id, 2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert!(back.approved_digest.is_none());
    let view = f.store.get("ws1", &created.id).await.unwrap().unwrap();
    f.store.approve("ws1", &created.id, &view.digest).await.unwrap();
    let same = f.store.restore("ws1", &created.id, 1, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert_eq!(same.approved_digest.as_deref(), Some(workspace_artifact_digest(&[pulls_source()], &[]).as_str()));
    let unforced = f.store.restore("ws1", &created.id, 3, allowed(&c1)).await.unwrap();
    assert!(unforced.approved_digest.is_none());
    let forced = f.store.restore("ws1", &created.id, 3, allowed(&c3)).await.unwrap();
    assert_eq!(forced.approved_digest.as_deref(), Some(workspace_artifact_digest(&[risky], &[]).as_str()));
}

/// ts: a version needs allowing whenever its commands differ from what the page has allowed, even while the page waits
#[tokio::test]
async fn version_needs_allowing_whenever_commands_differ() {
    let f = StoreFixture::open();
    let created = f.store.create("ws1", default_content(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c2 = default_content();
    c2.visual = heading("two");
    f.store.replace("ws1", &created.id, c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c3 = default_content();
    c3.visual = heading("three");
    c3.sources.clear();
    f.store.replace("ws1", &created.id, c3, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c4 = default_content();
    c4.visual = heading("four");
    f.store.replace("ws1", &created.id, c4, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let h1: Vec<_> = f
        .store
        .history("ws1", &created.id)
        .await
        .unwrap()
        .into_iter()
        .map(|e| (e.revision, e.needs_approval))
        .collect();
    assert_eq!(h1, vec![(3, false), (2, true), (1, true)]);
    let view = f.store.get("ws1", &created.id).await.unwrap().unwrap();
    f.store.approve("ws1", &created.id, &view.digest).await.unwrap();
    let h2: Vec<_> = f
        .store
        .history("ws1", &created.id)
        .await
        .unwrap()
        .into_iter()
        .map(|e| (e.revision, e.needs_approval))
        .collect();
    assert_eq!(h2, vec![(3, false), (2, false), (1, false)]);
}

/// ts: restoring a version that is no longer kept fails clearly
#[tokio::test]
async fn restoring_pruned_version_fails_clearly() {
    let f = StoreFixture::open();
    let created = f.store.create("ws1", default_content(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    for version in 2..=7 {
        let mut c = default_content();
        c.visual = heading(&format!("v{version}"));
        f.store.replace("ws1", &created.id, c, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    }
    assert!(
        f.store
            .restore("ws1", &created.id, 1, WorkspaceArtifactWriteOptions::default())
            .await
            .unwrap_err()
            .contains("Revision 1 of this artifact is no longer kept")
    );
    assert!(
        f.store
            .restore("ws1", &created.id, 7, WorkspaceArtifactWriteOptions::default())
            .await
            .unwrap_err()
            .contains("no longer kept")
    );
    assert_eq!(f.store.get("ws1", &created.id).await.unwrap().unwrap().artifact.revision, 7);
}

/// ts: deleting a page forgets its earlier versions
#[tokio::test]
async fn deleting_page_forgets_earlier_versions() {
    let f = StoreFixture::open();
    let created = f.store.create("ws1", default_content(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut co = default_content();
    co.title = "Other".to_owned();
    let other = f.store.create("ws1", co, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c2 = default_content();
    c2.visual = heading("two");
    f.store.replace("ws1", &created.id, c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut co2 = default_content();
    co2.title = "Other".to_owned();
    co2.visual = heading("two");
    f.store.replace("ws1", &other.id, co2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    f.store.delete("ws1", &created.id).await.unwrap();
    let mut want = IndexMap::new();
    want.insert(other.id, vec![1]);
    assert_eq!(f.reopen().earlier_revisions("ws1").await.unwrap(), want);
}

/// ts: a delete that lands while a replace is still keeping its earlier version leaves no history behind
#[tokio::test]
async fn concurrent_delete_during_replace_leaves_no_history() {
    let f = StoreFixture::open();
    let created = f.store.create("ws1", default_content(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c2 = default_content();
    c2.visual = heading("two");
    f.store.replace("ws1", &created.id, c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c3 = default_content();
    c3.visual = heading("three");
    let (r_res, d_res) = tokio::join!(
        f.store.replace("ws1", &created.id, c3, WorkspaceArtifactWriteOptions::default()),
        f.store.delete("ws1", &created.id),
    );
    let _ = r_res;
    assert!(d_res.unwrap());
    assert!(f.reopen().earlier_revisions("ws1").await.unwrap().is_empty());
    let file: Value =
        serde_json::from_str(&std::fs::read_to_string(f.dir.path().join("ws1.history.json")).unwrap()).unwrap();
    assert_eq!(file["revisions"], json!({}));
}

/// ts: removing a workspace while a replace is still keeping its earlier version leaves no history file
#[tokio::test]
async fn removing_workspace_during_replace_leaves_no_history_file() {
    let f = StoreFixture::open();
    let created = f.store.create("ws1", default_content(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c2 = default_content();
    c2.visual = heading("two");
    let (_r, _rm) = tokio::join!(
        f.store.replace("ws1", &created.id, c2, WorkspaceArtifactWriteOptions::default()),
        f.store.remove_workspace("ws1"),
    );
    assert!(!f.dir.path().join("ws1.history.json").exists());
}

/// ts: a history file that cannot be cleared does not stop a delete
#[tokio::test]
async fn history_file_cannot_be_cleared_does_not_stop_delete() {
    let dir = tempfile::tempdir().unwrap();
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let errors_c = errors.clone();
    let mut opts = WorkspaceArtifactStoreOptions::new(dir.path().to_path_buf());
    opts.on_history_error = Arc::new(move |e| errors_c.lock().unwrap().push(e.to_owned()));
    let store = WorkspaceArtifactStore::new(opts);
    let created = store.create("ws1", default_content(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    std::fs::create_dir(dir.path().join("ws1.history.json")).unwrap();
    assert!(store.delete("ws1", &created.id).await.unwrap());
    assert!(store.list("ws1").await.unwrap().is_empty());
    assert_eq!(errors.lock().unwrap().len(), 1);
}

/// ts: a damaged history file is tolerated: bad entries are dropped and pages still save
#[tokio::test]
async fn damaged_history_file_is_tolerated() {
    let f = StoreFixture::open();
    let created = f.store.create("ws1", default_content(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c2 = default_content();
    c2.visual = heading("two");
    f.store.replace("ws1", &created.id, c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let file = f.dir.path().join("ws1.history.json");
    let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let good = doc["revisions"][&created.id][0].clone();
    let mut bad_src = good.clone();
    bad_src["revision"] = json!(9);
    bad_src["sources"] = json!([{ "name": "x", "kind": "file", "file": "../../etc/passwd" }]);
    let mut with_app = good.clone();
    with_app["revision"] = json!(10);
    with_app["approvedDigest"] = json!("f".repeat(64));
    doc["revisions"][&created.id] = json!([good.clone(), bad_src, with_app]);
    doc["revisions"]["../escape"] = json!([good]);
    std::fs::write(&file, serde_json::to_string(&doc).unwrap()).unwrap();

    let reopened = f.reopen();
    let mut want = IndexMap::new();
    want.insert(created.id.clone(), vec![10, 1]);
    assert_eq!(reopened.earlier_revisions("ws1").await.unwrap(), want);
    assert!(
        reopened
            .restore("ws1", &created.id, 10, WorkspaceArtifactWriteOptions::default())
            .await
            .unwrap()
            .approved_digest
            .is_none()
    );

    std::fs::write(&file, "{ not json").unwrap();
    let after = f.reopen();
    let mut c3 = default_content();
    c3.visual = heading("three");
    let saved = after.replace("ws1", &created.id, c3, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert_eq!(saved.revision, 4);
    let mut want2 = IndexMap::new();
    want2.insert(created.id, vec![3]);
    assert_eq!(after.earlier_revisions("ws1").await.unwrap(), want2);
}

/// ts: history that would outgrow its file drops the oldest versions instead of failing the save
#[tokio::test]
async fn history_outgrowing_file_drops_oldest_versions() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(AtomicU64::new(1_000));
    let ids = Arc::new(AtomicU64::new(0));
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let errors_c = errors.clone();
    let mut opts = WorkspaceArtifactStoreOptions::new(dir.path().to_path_buf());
    opts.now = Arc::new(move || clock.fetch_add(1, Ordering::SeqCst) + 1);
    opts.new_id = Arc::new(move || format!("art{}", ids.fetch_add(1, Ordering::SeqCst) + 1));
    opts.history_max_bytes = 7_000;
    opts.on_history_error = Arc::new(move |e| errors_c.lock().unwrap().push(e.to_owned()));
    let store = WorkspaceArtifactStore::new(opts);

    let mut c1 = default_content();
    c1.visual = heading(&"a".repeat(800));
    let first = store.create("ws1", c1, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c2 = default_content();
    c2.title = "Second".to_owned();
    c2.visual = heading(&"b".repeat(800));
    let second = store.create("ws1", c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    for version in 0..4 {
        let mut u1 = default_content();
        u1.visual = heading(&format!("a{version}").repeat(400));
        store.replace("ws1", &first.id, u1, WorkspaceArtifactWriteOptions::default()).await.unwrap();
        let mut u2 = default_content();
        u2.title = "Second".to_owned();
        u2.visual = heading(&format!("b{version}").repeat(400));
        store.replace("ws1", &second.id, u2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    }
    assert!(errors.lock().unwrap().is_empty());
    assert!(std::fs::metadata(dir.path().join("ws1.history.json")).unwrap().len() <= 7_000);
    let mut want = IndexMap::new();
    want.insert(first.id.clone(), vec![4]);
    want.insert(second.id.clone(), vec![4, 3]);
    assert_eq!(store.earlier_revisions("ws1").await.unwrap(), want);
    assert_eq!(store.get("ws1", &first.id).await.unwrap().unwrap().artifact.revision, 5);
}

/// ts: history that would outgrow its file drops older versions' markup before any version, and a restore says so
#[tokio::test]
async fn history_outgrowing_file_drops_markup_before_versions() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(AtomicU64::new(1_000));
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let make = || {
        let c = clock.clone();
        let e = errors.clone();
        let mut opts = WorkspaceArtifactStoreOptions::new(dir.path().to_path_buf());
        opts.now = Arc::new(move || c.fetch_add(1, Ordering::SeqCst) + 1);
        opts.new_id = Arc::new(|| "art1".to_owned());
        opts.history_max_bytes = 9_000;
        opts.on_history_error = Arc::new(move |msg| e.lock().unwrap().push(msg.to_owned()));
        WorkspaceArtifactStore::new(opts)
    };
    let store = make();
    let mk = |v: usize| format!(r#"<Visual title="Open PRs">{}</Visual>"#, format!("v{v} ").repeat(600));
    let mut c1 = default_content();
    c1.visual = heading("v1");
    c1.markup = Some(mk(1));
    store.create("ws1", c1, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    for version in 2..=6 {
        let mut c = default_content();
        c.visual = heading(&format!("v{version}"));
        c.markup = Some(mk(version));
        store.replace("ws1", "art1", c, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    }
    assert!(errors.lock().unwrap().is_empty());
    assert!(std::fs::metadata(dir.path().join("ws1.history.json")).unwrap().len() <= 9_000);
    let reopened = make();
    let mut want = IndexMap::new();
    want.insert("art1".to_owned(), vec![5, 4, 3, 2, 1]);
    assert_eq!(reopened.earlier_revisions("ws1").await.unwrap(), want);
    let oldest = reopened.revision("ws1", "art1", 1).await.unwrap().unwrap();
    assert!(oldest.markup.is_none());
    assert_eq!(oldest.markup_dropped, Some(true));
    assert_eq!(reopened.revision("ws1", "art1", 5).await.unwrap().unwrap().markup.as_deref(), Some(mk(5).as_str()));
    assert_eq!(reopened.get("ws1", "art1").await.unwrap().unwrap().artifact.markup.as_deref(), Some(mk(6).as_str()));
    let restored = reopened.restore("ws1", "art1", 1, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert_eq!(restored.visual.fallback_text, heading("v1").fallback_text);
    assert!(restored.markup.is_none());
    assert_eq!(restored.markup_dropped, Some(true));
}

/// ts: pages that would outgrow their file drop the least recently changed pages' markup, the saved page's last
#[tokio::test]
async fn pages_outgrowing_file_drop_least_recently_changed_markup() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(AtomicU64::new(1_000));
    let ids = Arc::new(AtomicU64::new(0));
    let make = || {
        let c = clock.clone();
        let i = ids.clone();
        let mut opts = WorkspaceArtifactStoreOptions::new(dir.path().to_path_buf());
        opts.now = Arc::new(move || c.fetch_add(1, Ordering::SeqCst) + 1);
        opts.new_id = Arc::new(move || format!("art{}", i.fetch_add(1, Ordering::SeqCst) + 1));
        opts.artifacts_max_bytes = 12_000;
        WorkspaceArtifactStore::new(opts)
    };
    let store = make();
    let mk = |word: &str| format!(r#"<Visual title="x">{}</Visual>"#, format!("{word} ").repeat(1_000));
    let mut ca = default_content();
    ca.title = "A".to_owned();
    ca.markup = Some(mk("aaa"));
    store.create("ws1", ca, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut cb = default_content();
    cb.title = "B".to_owned();
    cb.markup = Some(mk("bbb"));
    store.create("ws1", cb, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut ca2 = default_content();
    ca2.title = "A".to_owned();
    ca2.visual = heading("a2");
    ca2.markup = Some(mk("aa2"));
    store.replace("ws1", "art1", ca2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut cc = default_content();
    cc.title = "C".to_owned();
    cc.markup = Some(mk("ccc"));
    store.create("ws1", cc, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert!(std::fs::metadata(dir.path().join("ws1.json")).unwrap().len() <= 12_000);
    let pages: BTreeMap<_, _> =
        make().list("ws1").await.unwrap().into_iter().map(|v| (v.artifact.visual.title.clone(), v.artifact)).collect();
    assert_eq!(pages.len(), 3);
    assert!(pages["B"].markup.is_none());
    assert_eq!(pages["B"].markup_dropped, Some(true));
    assert_eq!(pages["A"].markup.as_deref(), Some(mk("aa2").as_str()));
    assert_eq!(pages["C"].markup.as_deref(), Some(mk("ccc").as_str()));

    let mut cd = default_content();
    cd.title = "D".to_owned();
    cd.markup = Some(mk(&"d".repeat(12)));
    let huge = store.create("ws1", cd, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert!(huge.markup.is_none());
    assert_eq!(huge.markup_dropped, Some(true));
    let after: BTreeMap<_, _> = make()
        .list("ws1")
        .await
        .unwrap()
        .into_iter()
        .map(|v| (v.artifact.visual.title.clone(), v.artifact.markup))
        .collect();
    assert_eq!(after["A"].as_deref(), Some(mk("aa2").as_str()));
    assert_eq!(after["C"].as_deref(), Some(mk("ccc").as_str()));

    store.delete("ws1", &huge.id).await.unwrap();
    store.delete("ws1", "art3").await.unwrap();
    let mut cb2 = default_content();
    cb2.title = "B".to_owned();
    cb2.markup = Some(mk("bbb"));
    let resaved = store.replace("ws1", "art2", cb2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert_eq!(resaved.revision, 1);
    assert_eq!(resaved.markup.as_deref(), Some(mk("bbb").as_str()));
    assert!(resaved.markup_dropped.is_none());
}

/// ts: saving one page's state near the size cap drops only that page's markup, and fails rather than drop another's
#[tokio::test]
async fn saving_state_near_cap_drops_only_that_pages_markup() {
    let dir = tempfile::tempdir().unwrap();
    let ids = Arc::new(AtomicU64::new(0));
    let make = |cap: Option<usize>| {
        let i = ids.clone();
        let mut opts = WorkspaceArtifactStoreOptions::new(dir.path().to_path_buf());
        opts.new_id = Arc::new(move || format!("art{}", i.fetch_add(1, Ordering::SeqCst) + 1));
        if let Some(c) = cap {
            opts.artifacts_max_bytes = c;
        }
        WorkspaceArtifactStore::new(opts)
    };
    let mk = |word: &str| format!(r#"<Visual title="x">{}</Visual>"#, format!("{word} ").repeat(1_000));
    let loose = make(None);
    let mut c1 = default_content();
    c1.title = "Other".to_owned();
    c1.markup = Some(mk("aaa"));
    let other = loose.create("ws1", c1, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c2 = default_content();
    c2.title = "Saving".to_owned();
    c2.markup = Some(mk("bbb"));
    let saving = loose.create("ws1", c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let size = || std::fs::metadata(dir.path().join("ws1.json")).unwrap().len() as usize;

    let tight = make(Some(size() + 1_000));
    tight
        .save_state("ws1", &saving.id, saving.revision, state_map(json!({ "note": "x".repeat(2_000) })))
        .await
        .unwrap();
    let pages: BTreeMap<_, _> =
        make(None).list("ws1").await.unwrap().into_iter().map(|v| (v.artifact.id.clone(), v.artifact)).collect();
    assert_eq!(pages[&other.id].markup.as_deref(), Some(mk("aaa").as_str()));
    assert!(pages[&saving.id].markup.is_none());
    assert_eq!(pages[&saving.id].markup_dropped, Some(true));
    assert_eq!(serde_json::to_value(&pages[&saving.id].visual.state).unwrap(), json!({ "note": "x".repeat(2_000) }));

    let full = make(Some(size() + 100));
    assert!(
        full.save_state("ws1", &saving.id, saving.revision, state_map(json!({ "note": "y".repeat(4_000) })))
            .await
            .is_err()
    );
    let pages2: BTreeMap<_, _> =
        make(None).list("ws1").await.unwrap().into_iter().map(|v| (v.artifact.id.clone(), v.artifact)).collect();
    assert_eq!(pages2[&other.id].markup.as_deref(), Some(mk("aaa").as_str()));
    assert_eq!(serde_json::to_value(&pages2[&saving.id].visual.state).unwrap(), json!({ "note": "x".repeat(2_000) }));
}

/// ts: a history write that fails is reported, and the update still succeeds
#[tokio::test]
async fn failing_history_write_is_reported_and_update_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let e = errors.clone();
    let mut opts = WorkspaceArtifactStoreOptions::new(dir.path().to_path_buf());
    opts.on_history_error = Arc::new(move |msg| e.lock().unwrap().push(msg.to_owned()));
    let store = WorkspaceArtifactStore::new(opts);
    let created = store.create("ws1", default_content(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    std::fs::create_dir(dir.path().join("ws1.history.json")).unwrap();
    let mut c2 = default_content();
    c2.visual = heading("two");
    let saved = store.replace("ws1", &created.id, c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert_eq!(saved.revision, 2);
    assert_eq!(store.get("ws1", &created.id).await.unwrap().unwrap().artifact.revision, 2);
    assert_eq!(errors.lock().unwrap().len(), 1);
}

/// ts: a restore that cannot keep the current version is refused, and nothing is lost
#[tokio::test]
async fn restore_that_cannot_keep_current_version_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let e = errors.clone();
    let mut opts = WorkspaceArtifactStoreOptions::new(dir.path().to_path_buf());
    opts.on_history_error = Arc::new(move |msg| e.lock().unwrap().push(msg.to_owned()));
    let store = WorkspaceArtifactStore::new(opts);
    let mut c1 = default_content();
    c1.visual = heading("one");
    let created = store.create("ws1", c1, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c2 = default_content();
    c2.visual = heading("two");
    store.replace("ws1", &created.id, c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let hf = dir.path().join("ws1.history.json");
    std::fs::remove_file(&hf).unwrap();
    std::fs::create_dir(&hf).unwrap();
    assert!(
        store
            .restore("ws1", &created.id, 1, WorkspaceArtifactWriteOptions::default())
            .await
            .unwrap_err()
            .contains("could not keep the current version")
    );
    let unchanged = store.get("ws1", &created.id).await.unwrap().unwrap().artifact;
    assert_eq!(unchanged.revision, 2);
    assert_eq!(unchanged.visual.fallback_text, heading("two").fallback_text);
    assert_eq!(errors.lock().unwrap().len(), 1);
    std::fs::remove_dir(&hf).unwrap();
    let restored = store.restore("ws1", &created.id, 1, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert_eq!(restored.revision, 3);
    let revs: Vec<u64> = store.history("ws1", &created.id).await.unwrap().into_iter().map(|h| h.revision).collect();
    assert_eq!(revs, vec![2, 1]);
}

/// ts: state saved from a revision the page has left does not overwrite the new one
#[tokio::test]
async fn state_saved_from_left_revision_does_not_overwrite_new_one() {
    let f = StoreFixture::open();
    let mut c1 = default_content();
    c1.visual = heading("one");
    let created = f.store.create("ws1", c1, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    f.store.save_state("ws1", &created.id, 1, state_map(json!({ "tab": "kept" }))).await.unwrap();
    let mut c2 = default_content();
    c2.visual = heading("two");
    f.store.replace("ws1", &created.id, c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let restored = f.store.restore("ws1", &created.id, 1, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    f.store.save_state("ws1", &created.id, 2, state_map(json!({ "tab": "late" }))).await.unwrap();
    assert_eq!(
        serde_json::to_value(&f.store.get("ws1", &created.id).await.unwrap().unwrap().artifact.visual.state).unwrap(),
        json!({ "tab": "kept" })
    );
    f.store.save_state("ws1", &created.id, restored.revision, state_map(json!({ "tab": "fresh" }))).await.unwrap();
    assert_eq!(
        serde_json::to_value(&f.store.get("ws1", &created.id).await.unwrap().unwrap().artifact.visual.state).unwrap(),
        json!({ "tab": "fresh" })
    );
}

/// ts: ids from outside are checked before they reach the file system
#[tokio::test]
async fn ids_from_outside_checked_before_fs() {
    let f = StoreFixture::open();
    assert!(f.store.list("../escape").await.unwrap_err().contains("workspace identifier"));
    assert!(f.store.delete("ws1", "../x").await.unwrap_err().contains("artifact identifier"));
}

/// ts: legacy file-source snapshots are purged before the first list and remain absent on disk
#[tokio::test]
async fn legacy_file_source_snapshots_purged_before_first_list() {
    let f = StoreFixture::open();
    let mut c = default_content();
    c.sources = vec![WorkspaceArtifactSourceV1::File {
        name: "old".to_owned(),
        file: "alias.txt".to_owned(),
        parse: WorkspaceArtifactParse::Text,
    }];
    let artifact = f.store.create("ws1", c, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let snap_file = f.dir.path().join("ws1.snapshots.json");
    std::fs::write(
        &snap_file,
        serde_json::to_string(&json!({
            "version": 1,
            "snapshots": {
                &artifact.id: { "revision": 1, "refreshedAt": 1, "sources": { "old": { "status": "ok", "at": 1, "dataJson": "\"LEGACY_PRIVATE_VALUE\"" } } }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let listed = f.reopen().list("ws1").await.unwrap();
    assert_eq!(listed[0].artifact.sources.len(), 1);
    assert!(listed[0].snapshot.as_ref().unwrap().sources.get("old").unwrap().data_json.is_none());
    assert!(!serde_json::to_string(&listed).unwrap().contains("LEGACY_PRIVATE_VALUE"));
    assert!(!std::fs::read_to_string(&snap_file).unwrap().contains("LEGACY_PRIVATE_VALUE"));
}

/// ts: canonical policy changes invalidate validated caches before get while transient IO preserves ordinary data
#[tokio::test]
async fn canonical_policy_invalidates_caches_while_transient_io_preserves() {
    let f = StoreFixture::open();
    let mut c = default_content();
    c.sources = vec![WorkspaceArtifactSourceV1::File {
        name: "data".to_owned(),
        file: "alias.txt".to_owned(),
        parse: WorkspaceArtifactParse::Text,
    }];
    let artifact = f.store.create("ws1", c, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut r = IndexMap::new();
    r.insert(
        "data".to_owned(),
        WorkspaceArtifactSourceResultV1 {
            status: WorkspaceArtifactSourceStatus::Ok,
            at: 1,
            data_json: Some("\"previous-data\"".to_owned()),
            error: None,
            folder: None,
            policy_denied: None,
        },
    );
    f.store.save_snapshot("ws1", &artifact.id, artifact.revision, &artifact.sources, &r).await.unwrap();

    let mut t_opts = WorkspaceArtifactStoreOptions::new(f.dir.path().to_path_buf());
    t_opts.file_source_allowed = Some(Arc::new(|_, _| Box::pin(async { Err("ENOENT".to_owned()) })));
    let transient = WorkspaceArtifactStore::new(t_opts);
    assert_eq!(
        transient
            .get("ws1", &artifact.id)
            .await
            .unwrap()
            .unwrap()
            .snapshot
            .unwrap()
            .sources
            .get("data")
            .unwrap()
            .data_json
            .as_deref(),
        Some("\"previous-data\"")
    );

    let mut d_opts = WorkspaceArtifactStoreOptions::new(f.dir.path().to_path_buf());
    d_opts.file_source_allowed = Some(Arc::new(|_, _| Box::pin(async { Ok(false) })));
    let denied = WorkspaceArtifactStore::new(d_opts);
    assert!(
        denied
            .get("ws1", &artifact.id)
            .await
            .unwrap()
            .unwrap()
            .snapshot
            .unwrap()
            .sources
            .get("data")
            .unwrap()
            .data_json
            .is_none()
    );
    let mut r2 = IndexMap::new();
    r2.insert(
        "data".to_owned(),
        WorkspaceArtifactSourceResultV1 {
            status: WorkspaceArtifactSourceStatus::Error,
            at: 2,
            data_json: None,
            error: Some("denied".to_owned()),
            folder: None,
            policy_denied: Some(true),
        },
    );
    denied.save_snapshot("ws1", &artifact.id, artifact.revision, &artifact.sources, &r2).await.unwrap();
    assert!(
        denied
            .get("ws1", &artifact.id)
            .await
            .unwrap()
            .unwrap()
            .snapshot
            .unwrap()
            .sources
            .get("data")
            .unwrap()
            .data_json
            .is_none()
    );
}

/// ts: one listing asks the file policy once per file however many pages read it, and asks again on the next listing
#[tokio::test]
async fn one_listing_asks_file_policy_once_per_file() {
    let f = StoreFixture::open();
    let shared = WorkspaceArtifactSourceV1::File {
        name: "data".to_owned(),
        file: "notes.md".to_owned(),
        parse: WorkspaceArtifactParse::Text,
    };
    let mut c1 = default_content();
    c1.title = "One".to_owned();
    c1.sources = vec![shared.clone()];
    f.store.create("ws1", c1, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c2 = default_content();
    c2.title = "Two".to_owned();
    c2.sources = vec![
        shared,
        WorkspaceArtifactSourceV1::File {
            name: "other".to_owned(),
            file: "todo.md".to_owned(),
            parse: WorkspaceArtifactParse::Text,
        },
    ];
    f.store.create("ws1", c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();

    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let a = asked.clone();
    let mut opts = WorkspaceArtifactStoreOptions::new(f.dir.path().to_path_buf());
    opts.file_source_allowed = Some(Arc::new(move |_, file| {
        a.lock().unwrap().push(file.to_owned());
        Box::pin(async { Ok(true) })
    }));
    let counting = WorkspaceArtifactStore::new(opts);
    assert_eq!(counting.list("ws1").await.unwrap().len(), 2);
    let mut sorted = asked.lock().unwrap().clone();
    sorted.sort();
    assert_eq!(sorted, vec!["notes.md".to_owned(), "todo.md".to_owned()]);
    counting.list("ws1").await.unwrap();
    assert_eq!(asked.lock().unwrap().len(), 4);
}

/// ts: no write stores a file source that names a credential path
#[tokio::test]
async fn no_write_stores_credential_file_source() {
    let f = StoreFixture::open();
    let secrets = WorkspaceArtifactSourceV1::File {
        name: "env".to_owned(),
        file: ".env".to_owned(),
        parse: WorkspaceArtifactParse::Text,
    };
    let mut bad = default_content();
    bad.sources = vec![secrets];
    assert!(
        f.store
            .create("ws1", bad.clone(), WorkspaceArtifactWriteOptions::default())
            .await
            .unwrap_err()
            .contains("Credential files")
    );
    let created = f.store.create("ws1", default_content(), WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert!(
        f.store
            .replace("ws1", &created.id, bad, WorkspaceArtifactWriteOptions::default())
            .await
            .unwrap_err()
            .contains("Credential files")
    );
    assert_eq!(f.store.get("ws1", &created.id).await.unwrap().unwrap().artifact.sources, created.sources);
}

/// ts: each version keeps the markup it was saved from, up to the markup limit, across a restart
#[tokio::test]
async fn each_version_keeps_markup_up_to_limit_across_restart() {
    let f = StoreFixture::open();
    let mut c1 = default_content();
    c1.markup = Some(r#"<Visual title="Open PRs">first</Visual>"#.to_owned());
    f.store.create("ws1", c1, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let mut c2 = default_content();
    c2.markup = Some(r#"<Visual title="Open PRs">second</Visual>"#.to_owned());
    c2.visual.layout = Some("wide".to_owned());
    f.store.replace("ws1", "art1", c2, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    let reopened = f.reopen();
    assert_eq!(
        reopened.get("ws1", "art1").await.unwrap().unwrap().artifact.markup.as_deref(),
        Some(r#"<Visual title="Open PRs">second</Visual>"#)
    );
    assert_eq!(
        reopened.revision("ws1", "art1", 1).await.unwrap().unwrap().markup.as_deref(),
        Some(r#"<Visual title="Open PRs">first</Visual>"#)
    );
    let mut c3 = default_content();
    c3.markup = Some("x".repeat(WORKSPACE_ARTIFACT_LIMITS.markup_chars + 1));
    let saved = reopened.replace("ws1", "art1", c3, WorkspaceArtifactWriteOptions::default()).await.unwrap();
    assert_eq!(saved.revision, 3);
    assert!(f.reopen().get("ws1", "art1").await.unwrap().unwrap().artifact.markup.is_none());
}
