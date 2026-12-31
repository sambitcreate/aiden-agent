//! port-of: main/services/design-canvas/store.test.ts

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_design_canvas::canvas_store::{
    ChatCanvasesStoreBackend, ChatSaveOptions, ChatUpdateOptions, DESIGN_CANVAS_BACKUP_PENDING,
    DESIGN_CANVAS_LAYOUT_MARKER, DesignCanvasSaveResult, DesignCanvasStore, DesignCanvasStoreError,
    DesignCanvasStoreOptions, DesignChatCanvases, DesignChatCanvasesOptions, SaveOptions, UpdateOptions,
};
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::chat_pages::{add_chat_page, apply_stored_claims, claim_page};
use aiden_design_core::component_frame::component_card_key;
use aiden_design_core::pages::{add_page, delete_page};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignFrame, DesignFrameKind, app_route_key, empty_design_canvas,
};
use aiden_fs::{WriteAtomic, WriteJson, write_json_atomic};
use aiden_json::{Value, json};
use indexmap::IndexMap;
use pretty_assertions::assert_eq;
use tokio::sync::Notify;

fn temp_root() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("design-canvases");
    (dir, root)
}

fn v3_root() -> (tempfile::TempDir, PathBuf) {
    let (dir, root) = temp_root();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join(DESIGN_CANVAS_LAYOUT_MARKER), "").unwrap();
    (dir, root)
}

fn sorted_dir(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

fn with_note(mut doc: DesignCanvas, id: &str) -> DesignCanvas {
    let mut f = DesignFrame::new(id, DesignFrameKind::Note, id, "page-1");
    f.w = 200.0;
    f.h = 120.0;
    f.text = Some(id.to_owned());
    f.created_by = DesignAuthor::Person;
    doc.frames.push(f);
    doc
}

fn with_app(mut doc: DesignCanvas, id: &str, route: &str, app_root: &str) -> DesignCanvas {
    let mut f = DesignFrame::new(id, DesignFrameKind::App, route, "page-1");
    f.w = 640.0;
    f.h = 436.0;
    f.app_root = Some(app_root.to_owned());
    f.route = Some(route.to_owned());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.scale = Some(0.5);
    f.created_by = DesignAuthor::Aiden;
    doc.frames.push(f);
    doc
}

fn v2_document_json() -> String {
    aiden_json::to_string(&json!({
        "version": 2,
        "revision": 3,
        "pages": [{ "id": "page-1", "name": "Page 1", "viewport": { "x": 0, "y": 0, "zoom": 1 } }],
        "activePageId": "page-1",
        "frames": [],
        "comments": []
    }))
}

fn chat_canvases(root: &Path, map: &[(&str, Option<&str>)]) -> (Arc<DesignCanvasStore>, DesignChatCanvases) {
    let store = Arc::new(DesignCanvasStore::for_root(root));
    let ws_map: HashMap<String, Option<String>> =
        map.iter().map(|&(k, v)| (k.to_owned(), v.map(str::to_owned))).collect();
    let chats = DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: Arc::new(move |cid| {
            let res = ws_map.get(&cid).cloned().flatten();
            Box::pin(async move { res })
        }),
        workspace_exists: None,
        chat_is_live: None,
    });
    (store, chats)
}

fn page_ids_of(doc: &DesignCanvas) -> Vec<String> {
    doc.pages.iter().map(|p| p.id.clone()).collect()
}

fn map_of(pairs: &[(&str, &str)]) -> IndexMap<String, String> {
    pairs.iter().map(|&(k, v)| (k.to_owned(), v.to_owned())).collect()
}

async fn claimed_store(
    ids: &[&str],
    chat_pages: &[(&str, &str)],
) -> (tempfile::TempDir, PathBuf, DesignCanvasStore, DesignCanvas) {
    let (dir, root) = temp_root();
    let store = DesignCanvasStore::for_root(&root);
    let ids_owned: Vec<String> = ids.iter().map(|s| (*s).to_owned()).collect();
    let cp = map_of(chat_pages);
    let doc = store
        .update(
            "ws-1",
            move |mut current| {
                for id in &ids_owned {
                    current = add_page(&current, id, Some(id), None);
                }
                current.chat_pages = cp;
                current
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    (dir, root, store, doc)
}

async fn save_ok(
    store: &DesignCanvasStore,
    doc: &DesignCanvas,
    options: SaveOptions<'_>,
) -> (u64, Option<IndexMap<String, String>>, Option<IndexMap<String, String>>) {
    let current = store.get("ws-1").await.unwrap();
    match store.save("ws-1", doc, current.revision, options).await.unwrap() {
        DesignCanvasSaveResult::Ok { revision, chat_pages, named_for } => (revision, chat_pages, named_for),
        other => panic!("expected Ok save, got {other:?}"),
    }
}

/// ts: an unknown workspace reads as an empty canvas at revision 0
#[tokio::test]
async fn unknown_workspace_reads_empty_canvas_at_revision_0() {
    let (_dir, root) = temp_root();
    assert_eq!(DesignCanvasStore::for_root(&root).get("ws-1").await.unwrap(), empty_design_canvas());
}

/// ts: a save at the current revision lands and survives a new store
#[tokio::test]
async fn save_at_current_revision_lands_and_survives_new_store() {
    let (_dir, root) = temp_root();
    let store = DesignCanvasStore::for_root(&root);
    let result = store.save("ws-1", &with_note(empty_design_canvas(), "a"), 0, SaveOptions::default()).await.unwrap();
    assert_eq!(result, DesignCanvasSaveResult::Ok { revision: 1, chat_pages: None, named_for: None });

    let reread = DesignCanvasStore::for_root(&root).get("ws-1").await.unwrap();
    assert_eq!(reread.revision, 1);
    let ids: Vec<&str> = reread.frames.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(ids, vec!["a"]);

    assert_eq!(std::fs::metadata(root.join("ws-1.json")).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(&root).unwrap().permissions().mode() & 0o777, 0o700);
}

/// ts: a save from a stale revision conflicts and returns the stored document
#[tokio::test]
async fn save_from_stale_revision_conflicts_and_returns_stored_doc() {
    let (_dir, root) = temp_root();
    let store = DesignCanvasStore::for_root(&root);
    store.save("ws-1", &with_note(empty_design_canvas(), "first"), 0, SaveOptions::default()).await.unwrap();
    let stale =
        store.save("ws-1", &with_note(empty_design_canvas(), "second"), 0, SaveOptions::default()).await.unwrap();
    match stale {
        DesignCanvasSaveResult::Conflict { doc } => {
            assert_eq!(doc.revision, 1);
            let ids: Vec<&str> = doc.frames.iter().map(|f| f.id.as_str()).collect();
            assert_eq!(ids, vec!["first"]);
        }
        other => panic!("expected conflict, got {other:?}"),
    }
}

/// ts: two concurrent saves from the same base admit exactly one
#[tokio::test]
async fn two_concurrent_saves_from_same_base_admit_exactly_one() {
    let (_dir, root) = temp_root();
    let store = Arc::new(DesignCanvasStore::for_root(&root));
    let left = with_note(empty_design_canvas(), "left");
    let right = with_note(empty_design_canvas(), "right");
    let (r1, r2) = tokio::join!(
        store.save("ws-1", &left, 0, SaveOptions::default()),
        store.save("ws-1", &right, 0, SaveOptions::default()),
    );
    let ok_count =
        [r1.unwrap(), r2.unwrap()].into_iter().filter(|r| matches!(r, DesignCanvasSaveResult::Ok { .. })).count();
    assert_eq!(ok_count, 1);
    assert_eq!(store.get("ws-1").await.unwrap().revision, 1);
}

/// ts: update runs in order with saves on the same workspace
#[tokio::test]
async fn update_runs_in_order_with_saves_on_same_workspace() {
    let (_dir, root) = temp_root();
    let store = Arc::new(DesignCanvasStore::for_root(&root));
    let person = with_note(empty_design_canvas(), "person");
    let (saved, updated) = tokio::join!(
        store.save("ws-1", &person, 0, SaveOptions::default()),
        store.update("ws-1", |doc| with_note(doc, "aiden"), UpdateOptions::default()),
    );
    assert_eq!(saved.unwrap(), DesignCanvasSaveResult::Ok { revision: 1, chat_pages: None, named_for: None });
    assert_eq!(updated.unwrap().revision, 2);
    let ids: Vec<String> = store.get("ws-1").await.unwrap().frames.into_iter().map(|f| f.id).collect();
    assert_eq!(ids, vec!["person", "aiden"]);
}

/// ts: update refuses a mutation that yields an invalid document
#[tokio::test]
async fn update_refuses_mutation_yielding_invalid_document() {
    let (_dir, root) = temp_root();
    let store = DesignCanvasStore::for_root(&root);
    assert!(store.update_value("ws-1", |_| json!({ "version": 2 }), UpdateOptions::default()).await.is_err());
    assert_eq!(store.get("ws-1").await.unwrap().revision, 0);
}

/// ts: a save of an invalid document is refused with its issues
#[tokio::test]
async fn save_of_invalid_document_refused_with_issues() {
    let (_dir, root) = temp_root();
    let store = DesignCanvasStore::for_root(&root);
    let result = store.save_value("ws-1", json!({ "version": 2 }), 0, SaveOptions::default()).await.unwrap();
    match result {
        DesignCanvasSaveResult::Invalid { issues } => assert!(!issues.is_empty()),
        other => panic!("expected invalid, got {other:?}"),
    }
    assert!(!root.join("ws-1.json").exists());
}

/// ts: delete removes the canvas file and the workspace reads empty again
#[tokio::test]
async fn delete_removes_canvas_file_and_workspace_reads_empty_again() {
    let (_dir, root) = temp_root();
    let store = DesignCanvasStore::for_root(&root);
    store.save("ws-1", &with_note(empty_design_canvas(), "a"), 0, SaveOptions::default()).await.unwrap();
    store.delete("ws-1").await.unwrap();
    assert!(!root.join("ws-1.json").exists());
    assert_eq!(store.get("ws-1").await.unwrap().revision, 0);
    store.delete("ws-1").await.unwrap();
}

/// ts: delete also removes that workspace's set-aside corrupt copies and nobody else's
#[tokio::test]
async fn delete_removes_workspace_corrupt_copies_only() {
    let (_dir, root) = v3_root();
    std::fs::write(root.join("ws-1.json"), "{ not json").unwrap();
    std::fs::write(root.join("ws-10.json.corrupt-1"), "other").unwrap();
    let store = DesignCanvasStore::for_root(&root);
    store.get("ws-1").await.unwrap();
    store.delete("ws-1").await.unwrap();
    assert_eq!(sorted_dir(&root), vec![DESIGN_CANVAS_LAYOUT_MARKER, "ws-10.json.corrupt-1"]);
}

/// ts: refuses workspace ids that fail isWorkspaceArtifactWorkspaceId
#[tokio::test]
async fn refuses_invalid_workspace_ids() {
    let touched = Arc::new(AtomicBool::new(false));
    let t1 = Arc::clone(&touched);
    let t2 = Arc::clone(&touched);
    let store = DesignCanvasStore::new(DesignCanvasStoreOptions {
        root: Arc::new(move || {
            t1.store(true, Ordering::SeqCst);
            PathBuf::from("/nonexistent-aiden-root")
        }),
        write_json: Some(Arc::new(move |_, _| {
            t2.store(true, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        })),
        write_marker_json: None,
        max_document_bytes: None,
    });
    let long_id = "x".repeat(129);
    for ws_id in ["", "../escape", "a/b", "..", ".", &long_id, "ws\0", "ws.1", "ws:1"] {
        assert_eq!(store.get(ws_id).await.unwrap_err(), DesignCanvasStoreError::InvalidWorkspaceId, "{ws_id:?}");
        assert_eq!(
            store.save(ws_id, &empty_design_canvas(), 0, SaveOptions::default()).await.unwrap_err(),
            DesignCanvasStoreError::InvalidWorkspaceId,
        );
        assert_eq!(
            store.update(ws_id, |doc| doc, UpdateOptions::default()).await.unwrap_err(),
            DesignCanvasStoreError::InvalidWorkspaceId,
        );
        assert_eq!(store.delete(ws_id).await.unwrap_err(), DesignCanvasStoreError::InvalidWorkspaceId);
    }
    assert!(!touched.load(Ordering::SeqCst));
}

/// ts: a corrupt canvas file reads as empty and is set aside, not overwritten by the next save
#[tokio::test]
async fn corrupt_canvas_file_reads_empty_and_is_set_aside() {
    let (_dir, root) = v3_root();
    std::fs::write(root.join("ws-1.json"), "{ not json").unwrap();
    let store = DesignCanvasStore::for_root(&root);
    assert_eq!(store.get("ws-1").await.unwrap(), empty_design_canvas());

    assert_eq!(
        store.save("ws-1", &with_note(empty_design_canvas(), "fresh"), 0, SaveOptions::default()).await.unwrap(),
        DesignCanvasSaveResult::Ok { revision: 1, chat_pages: None, named_for: None },
    );
    let asides: Vec<String> = sorted_dir(&root).into_iter().filter(|n| n.starts_with("ws-1.json.corrupt-")).collect();
    assert_eq!(asides.len(), 1);
    assert_eq!(std::fs::read_to_string(root.join(&asides[0])).unwrap(), "{ not json");
    let ids: Vec<String> = store.get("ws-1").await.unwrap().frames.into_iter().map(|f| f.id).collect();
    assert_eq!(ids, vec!["fresh"]);
}

/// ts: a canvas file that fails the schema is set aside too
#[tokio::test]
async fn canvas_file_failing_schema_is_set_aside() {
    let (_dir, root) = v3_root();
    std::fs::write(root.join("ws-1.json"), r#"{"version":9}"#).unwrap();
    let store = DesignCanvasStore::for_root(&root);
    assert_eq!(store.get("ws-1").await.unwrap(), empty_design_canvas());
    let names = sorted_dir(&root);
    assert!(!names.iter().any(|n| n == "ws-1.json"));
    assert_eq!(names.iter().filter(|n| n.starts_with("ws-1.json.corrupt-")).count(), 1);
}

/// ts: a failed write leaves the stored revision unchanged
#[tokio::test]
async fn failed_write_leaves_stored_revision_unchanged() {
    let (_dir, root) = temp_root();
    let fail = Arc::new(AtomicBool::new(false));
    let fail_c = Arc::clone(&fail);
    let root_c = root.clone();
    let store = DesignCanvasStore::new(DesignCanvasStoreOptions {
        root: Arc::new(move || root_c.clone()),
        write_json: Some(Arc::new(move |target, value| {
            let should_fail = fail_c.load(Ordering::SeqCst);
            Box::pin(async move {
                if should_fail {
                    return Err("disk full".to_owned());
                }
                write_json_atomic(
                    &target,
                    &value,
                    WriteJson {
                        space: None,
                        trailing_newline: false,
                        write: WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..Default::default() },
                    },
                )
                .map_err(|e| e.to_string())
            })
        })),
        write_marker_json: None,
        max_document_bytes: None,
    });
    store.save("ws-1", &with_note(empty_design_canvas(), "a"), 0, SaveOptions::default()).await.unwrap();
    fail.store(true, Ordering::SeqCst);
    let err = store.save("ws-1", &with_note(empty_design_canvas(), "b"), 1, SaveOptions::default()).await.unwrap_err();
    assert!(err.to_string().contains("disk full"));
    fail.store(false, Ordering::SeqCst);
    let current = store.get("ws-1").await.unwrap();
    assert_eq!(current.revision, 1);
    assert_eq!(
        store.save("ws-1", &with_note(current, "b"), 1, SaveOptions::default()).await.unwrap(),
        DesignCanvasSaveResult::Ok { revision: 2, chat_pages: None, named_for: None },
    );
}

/// ts: a canvas too large to read back is refused and the previous one stays
#[tokio::test]
async fn canvas_too_large_refused_and_previous_stays() {
    let (_dir, root) = temp_root();
    let root_c = root.clone();
    let store = DesignCanvasStore::new(DesignCanvasStoreOptions {
        root: Arc::new(move || root_c.clone()),
        write_json: None,
        write_marker_json: None,
        max_document_bytes: Some(4096),
    });
    store.save("ws-1", &with_note(empty_design_canvas(), "kept"), 0, SaveOptions::default()).await.unwrap();
    let mut big = store.get("ws-1").await.unwrap();
    for i in 0..40 {
        big = with_note(big, &format!("big-{i}"));
    }
    let result = store.save("ws-1", &big, 1, SaveOptions::default()).await.unwrap();
    assert!(matches!(result, DesignCanvasSaveResult::Invalid { .. }));
    let big_clone = big.clone();
    assert!(store.update("ws-1", move |_| big_clone, UpdateOptions::default()).await.is_err());

    let current = store.get("ws-1").await.unwrap();
    assert_eq!(current.revision, 1);
    let ids: Vec<String> = current.frames.into_iter().map(|f| f.id).collect();
    assert_eq!(ids, vec!["kept"]);
}

/// ts: a save that fits only without the app routes remembered as taken off is refused, and the stored canvas still reads back
#[tokio::test]
async fn save_fitting_only_without_remembered_removed_routes_is_refused() {
    let (_dir, root) = v3_root();
    let removed_app_routes: Vec<String> =
        (0..30).map(|i| app_route_key("apps/web", &format!("/{}-{i}", "p".repeat(80)))).collect();
    let mut seeded = empty_design_canvas();
    seeded.revision = 1;
    seeded.removed_app_routes = Some(removed_app_routes);
    std::fs::write(root.join("ws-1.json"), aiden_json::to_string(&aiden_json::to_value(&seeded).unwrap())).unwrap();

    let root_c = root.clone();
    let store = DesignCanvasStore::new(DesignCanvasStoreOptions {
        root: Arc::new(move || root_c.clone()),
        write_json: None,
        write_marker_json: None,
        max_document_bytes: Some(4096),
    });
    let mut doc = store.get("ws-1").await.unwrap();
    assert_eq!(doc.removed_app_routes.as_ref().map(Vec::len), Some(30));
    for i in 0..12 {
        doc = with_note(doc, &format!("note-{i}"));
    }
    let mut saved = doc.clone();
    saved.removed_app_routes = None;
    assert!(aiden_json::to_string(&aiden_json::to_value(&saved).unwrap()).len() < 4096);

    let result = store.save("ws-1", &saved, 1, SaveOptions::default()).await.unwrap();
    assert!(matches!(result, DesignCanvasSaveResult::Invalid { .. }));
    let current = store.get("ws-1").await.unwrap();
    assert_eq!(current.revision, 1);
    assert_eq!(current.removed_app_routes.as_ref().map(Vec::len), Some(30));
}

/// ts: a canvas file over the read cap is set aside instead of being overwritten
#[tokio::test]
async fn canvas_file_over_read_cap_is_set_aside() {
    let (_dir, root) = v3_root();
    let mut val = aiden_json::to_value(&empty_design_canvas()).unwrap();
    val.as_object_mut().unwrap().insert("padding", Value::from("x".repeat(8192).as_str()));
    let big = aiden_json::to_string(&val);
    std::fs::write(root.join("ws-1.json"), &big).unwrap();

    let root_c = root.clone();
    let store = DesignCanvasStore::new(DesignCanvasStoreOptions {
        root: Arc::new(move || root_c.clone()),
        write_json: None,
        write_marker_json: None,
        max_document_bytes: Some(4096),
    });
    assert_eq!(store.get("ws-1").await.unwrap(), empty_design_canvas());
    store.save("ws-1", &with_note(empty_design_canvas(), "fresh"), 0, SaveOptions::default()).await.unwrap();
    let asides: Vec<String> = sorted_dir(&root).into_iter().filter(|n| n.starts_with("ws-1.json.corrupt-")).collect();
    assert_eq!(asides.len(), 1);
    assert_eq!(std::fs::read_to_string(root.join(&asides[0])).unwrap(), big);
}

/// ts: once a workspace's record is gone, its canvas is refused and no file is written back
#[tokio::test]
async fn removed_workspace_record_refuses_canvas_and_writes_nothing() {
    let (_dir, root) = temp_root();
    let store = Arc::new(DesignCanvasStore::for_root(&root));
    let records = Arc::new(Mutex::new(HashSet::from(["ws-1".to_owned()])));
    let rec_c = Arc::clone(&records);
    let chats = DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: Arc::new(|_| Box::pin(async { Some("ws-1".to_owned()) })),
        workspace_exists: Some(Arc::new(move |ws_id| {
            let rec_c = Arc::clone(&rec_c);
            Box::pin(async move { rec_c.lock().unwrap().contains(&ws_id) })
        })),
        chat_is_live: None,
    });
    chats.save("chat-a", &with_note(empty_design_canvas(), "a"), 0, ChatSaveOptions::default()).await.unwrap();
    records.lock().unwrap().remove("ws-1");
    store.delete("ws-1").await.unwrap();

    for err in [
        chats
            .save("chat-a", &with_note(empty_design_canvas(), "late"), 1, ChatSaveOptions::default())
            .await
            .unwrap_err(),
        chats
            .update(
                "chat-a",
                |doc| with_note(doc, "late"),
                ChatUpdateOptions { workspace_id: Some("ws-1".to_owned()), ..Default::default() },
            )
            .await
            .unwrap_err(),
        chats.get("chat-a", None).await.unwrap_err(),
    ] {
        assert!(err.to_string().contains("This workspace is no longer available"));
    }
    assert_eq!(sorted_dir(&root), vec![DESIGN_CANVAS_LAYOUT_MARKER]);
}

/// ts: a write that saw the workspace live before its removal does not bring the deleted canvas back
#[tokio::test]
async fn write_seeing_workspace_live_before_removal_does_not_bring_deleted_canvas_back() {
    let (_dir, root) = temp_root();
    let store = Arc::new(DesignCanvasStore::for_root(&root));
    let records = Arc::new(Mutex::new(HashSet::from(["ws-1".to_owned()])));
    let checks = Arc::new(AtomicUsize::new(0));
    let first_answered = Arc::new(Notify::new());
    let release_first = Arc::new(Notify::new());

    let rec_c = Arc::clone(&records);
    let chk_c = Arc::clone(&checks);
    let fa_c = Arc::clone(&first_answered);
    let rf_c = Arc::clone(&release_first);
    let chats = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: Arc::new(|_| Box::pin(async { Some("ws-1".to_owned()) })),
        workspace_exists: Some(Arc::new(move |ws_id| {
            let rec_c = Arc::clone(&rec_c);
            let chk_c = Arc::clone(&chk_c);
            let fa_c = Arc::clone(&fa_c);
            let rf_c = Arc::clone(&rf_c);
            Box::pin(async move {
                let live = rec_c.lock().unwrap().contains(&ws_id);
                if chk_c.fetch_add(1, Ordering::SeqCst) == 0 {
                    fa_c.notify_one();
                    rf_c.notified().await;
                }
                live
            })
        })),
        chat_is_live: None,
    }));

    let chats_c = Arc::clone(&chats);
    let pending = tokio::spawn(async move {
        chats_c.save("chat-a", &with_note(empty_design_canvas(), "late"), 0, ChatSaveOptions::default()).await
    });
    first_answered.notified().await;

    records.lock().unwrap().remove("ws-1");
    store.delete("ws-1").await.unwrap();
    release_first.notify_one();

    let err = pending.await.unwrap().unwrap_err();
    assert!(err.to_string().contains("This workspace is no longer available"));
    assert_eq!(sorted_dir(&root), vec![DESIGN_CANVAS_LAYOUT_MARKER]);
}

/// ts: two chats of one workspace read and write the same document
#[tokio::test]
async fn two_chats_of_one_workspace_read_and_write_same_document() {
    let (_dir, root) = temp_root();
    let (_store, chats) = chat_canvases(&root, &[("chat-a", Some("ws-1")), ("chat-b", Some("ws-1"))]);
    let saved =
        chats.save("chat-a", &with_note(empty_design_canvas(), "from-a"), 0, ChatSaveOptions::default()).await.unwrap();
    assert_eq!(saved.workspace_id, "ws-1");
    assert_eq!(saved.result, DesignCanvasSaveResult::Ok { revision: 1, chat_pages: None, named_for: None });

    let read = chats.get("chat-b", None).await.unwrap();
    assert_eq!(read.workspace_id, "ws-1");
    assert_eq!(read.doc.frames.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), vec!["from-a"]);

    let updated = chats.update("chat-b", |doc| with_note(doc, "from-b"), ChatUpdateOptions::default()).await.unwrap();
    assert_eq!(updated.workspace_id, "ws-1");
    assert_eq!(updated.doc.revision, 2);

    let stale =
        chats.save("chat-a", &with_note(empty_design_canvas(), "again"), 1, ChatSaveOptions::default()).await.unwrap();
    assert!(matches!(stale.result, DesignCanvasSaveResult::Conflict { .. }));
    assert_eq!(sorted_dir(&root), vec![DESIGN_CANVAS_LAYOUT_MARKER, "ws-1.json"]);
}

/// ts: chats of different workspaces get different documents
#[tokio::test]
async fn chats_of_different_workspaces_get_different_documents() {
    let (_dir, root) = temp_root();
    let (_store, chats) = chat_canvases(&root, &[("chat-a", Some("ws-1")), ("chat-b", Some("ws-2"))]);
    chats.save("chat-a", &with_note(empty_design_canvas(), "a"), 0, ChatSaveOptions::default()).await.unwrap();
    let other = chats.get("chat-b", None).await.unwrap();
    assert_eq!(other.workspace_id, "ws-2");
    assert_eq!(other.doc, empty_design_canvas());
}

/// ts: a chat that is gone has no canvas, and a workspace the caller resolved is used as it is
#[tokio::test]
async fn gone_chat_has_no_canvas_and_caller_resolved_workspace_is_used() {
    let (_dir, root) = temp_root();
    let (_store, chats) = chat_canvases(&root, &[("chat-a", Some("ws-1"))]);
    assert!(chats.get("gone", None).await.unwrap_err().to_string().contains("no longer available"));
    assert!(
        chats
            .update("gone", |doc| doc, ChatUpdateOptions::default())
            .await
            .unwrap_err()
            .to_string()
            .contains("no longer available")
    );
    assert_eq!(chats.get("../x", None).await.unwrap_err(), DesignCanvasStoreError::InvalidChatId);

    let read = chats
        .update(
            "chat-a",
            |doc| with_note(doc, "there"),
            ChatUpdateOptions { workspace_id: Some("ws-2".to_owned()), ..Default::default() },
        )
        .await
        .unwrap();
    assert_eq!(read.workspace_id, "ws-2");
    assert_eq!(chats.get("chat-a", None).await.unwrap().doc.revision, 0);
    assert_eq!(chats.get("chat-a", Some("../ws")).await.unwrap_err(), DesignCanvasStoreError::InvalidWorkspaceId);
}

/// ts: first access backs up v2 per-chat files to a sibling folder and writes the layout marker, once
#[tokio::test]
async fn first_access_backs_up_v2_files_and_writes_layout_marker_once() {
    let (_dir, root) = temp_root();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("chat-1.json"), v2_document_json()).unwrap();
    std::fs::write(root.join("chat-1.json.corrupt-1"), "{ not json").unwrap();

    let (store, chats) = chat_canvases(&root, &[("chat-1", Some("ws-1")), ("chat-2", Some("ws-2"))]);
    assert_eq!(chats.get("chat-1", None).await.unwrap().doc, empty_design_canvas());
    assert_eq!(sorted_dir(&root), vec![DESIGN_CANVAS_LAYOUT_MARKER]);

    let backup_dir = PathBuf::from(format!("{}-v2-backup", root.display()));
    assert_eq!(sorted_dir(&backup_dir), vec!["chat-1.json", "chat-1.json.corrupt-1"]);
    assert_eq!(std::fs::read_to_string(backup_dir.join("chat-1.json")).unwrap(), v2_document_json());
    assert_eq!(std::fs::read_to_string(backup_dir.join("chat-1.json.corrupt-1")).unwrap(), "{ not json");

    assert_eq!(chats.consume_v2_backup_notice(None).await.unwrap(), Some(backup_dir.to_string_lossy().into_owned()));
    assert_eq!(store.consume_v2_backup_notice(None).await.unwrap(), None);
    assert_eq!(DesignCanvasStore::for_root(&root).consume_v2_backup_notice(None).await.unwrap(), None);

    std::fs::write(root.join("later.txt"), "kept").unwrap();
    chats.get("chat-2", None).await.unwrap();
    DesignCanvasStore::for_root(&root).get("ws-3").await.unwrap();
    assert_eq!(sorted_dir(&root), vec![DESIGN_CANVAS_LAYOUT_MARKER, "later.txt"]);
}

/// ts: first access on an empty or missing root creates no empty v2 backup folder or notice
#[tokio::test]
async fn first_access_on_empty_or_missing_root_creates_no_backup_folder() {
    let (_dir, root) = temp_root();
    let store = DesignCanvasStore::for_root(&root);
    assert_eq!(store.get("ws-1").await.unwrap(), empty_design_canvas());
    assert_eq!(sorted_dir(&root), vec![DESIGN_CANVAS_LAYOUT_MARKER]);
    assert!(!PathBuf::from(format!("{}-v2-backup", root.display())).exists());
    assert_eq!(store.consume_v2_backup_notice(None).await.unwrap(), None);
}

/// ts: when a sibling -v2-backup folder already exists, migration allocates a timestamped sibling without clobbering it
#[tokio::test]
async fn existing_v2_backup_allocates_timestamped_sibling() {
    let (_dir, root) = temp_root();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("chat-1.json"), v2_document_json()).unwrap();
    let existing = PathBuf::from(format!("{}-v2-backup", root.display()));
    std::fs::create_dir_all(&existing).unwrap();
    std::fs::write(existing.join("keep.txt"), "existing").unwrap();

    let store = DesignCanvasStore::for_root(&root);
    store.get("ws-1").await.unwrap();
    let notice = store.consume_v2_backup_notice(None).await.unwrap().unwrap();
    let existing_str = existing.to_string_lossy();
    assert!(
        notice != existing_str && notice.starts_with(&format!("{existing_str}-")),
        "unexpected backup dir: {notice}"
    );
    assert_eq!(std::fs::read_to_string(existing.join("keep.txt")).unwrap(), "existing");
    assert_eq!(std::fs::read_to_string(Path::new(&notice).join("chat-1.json")).unwrap(), v2_document_json());
}

/// ts: cleanup paths (updateIfV3, workspaceIds, delete) never migrate or touch pre-v3 files
#[tokio::test]
async fn cleanup_paths_never_migrate_or_touch_pre_v3_files() {
    let (_dir, root) = temp_root();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("chat-1.json"), v2_document_json()).unwrap();
    let store = DesignCanvasStore::for_root(&root);
    assert_eq!(store.workspace_ids().await.unwrap(), Vec::<String>::new());
    assert_eq!(store.update_if_v3("ws-1", |doc| with_note(doc, "n"), UpdateOptions::default()).await.unwrap(), None);
    store.delete("ws-1").await.unwrap();
    store.delete("chat-1").await.unwrap();
    assert_eq!(sorted_dir(&root), vec!["chat-1.json"]);
    assert!(!PathBuf::from(format!("{}-v2-backup", root.display())).exists());
}

/// ts: concurrent consumeV2BackupNotice calls return the backup path to exactly one caller
#[tokio::test]
async fn concurrent_consume_v2_backup_notice_returns_to_exactly_one_caller() {
    let (_dir, root) = temp_root();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("chat-1.json"), v2_document_json()).unwrap();
    let store = Arc::new(DesignCanvasStore::for_root(&root));
    let (r1, r2, r3) = tokio::join!(
        store.consume_v2_backup_notice(None),
        store.consume_v2_backup_notice(None),
        store.consume_v2_backup_notice(None),
    );
    let non_null: Vec<String> = [r1.unwrap(), r2.unwrap(), r3.unwrap()].into_iter().flatten().collect();
    assert_eq!(non_null, vec![format!("{}-v2-backup", root.display())]);
}

/// ts: migration interrupted between final move and marker write resumes from pending pointer and preserves the one-time notice
#[tokio::test]
async fn interrupted_migration_resumes_from_pending_pointer_and_preserves_notice() {
    let (_dir, root) = temp_root();
    let backup_dir = PathBuf::from(format!("{}-v2-backup", root.display()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&backup_dir).unwrap();
    std::fs::write(backup_dir.join("chat-1.json"), v2_document_json()).unwrap();
    std::fs::write(root.join("chat-2.json"), v2_document_json()).unwrap();
    let backup_str = backup_dir.to_string_lossy().into_owned();
    std::fs::write(root.join(DESIGN_CANVAS_BACKUP_PENDING), aiden_json::to_string(&json!({ "backupDir": backup_str })))
        .unwrap();

    let store = DesignCanvasStore::for_root(&root);
    assert_eq!(store.get("ws-1").await.unwrap(), empty_design_canvas());
    assert_eq!(sorted_dir(&root), vec![DESIGN_CANVAS_LAYOUT_MARKER]);
    assert_eq!(sorted_dir(&backup_dir), vec!["chat-1.json", "chat-2.json"]);
    assert_eq!(store.consume_v2_backup_notice(None).await.unwrap(), Some(backup_str));

    // Interruption after ALL entries moved (root holds only the pending pointer).
    let (_dir2, root2) = temp_root();
    let backup_dir2 = PathBuf::from(format!("{}-v2-backup", root2.display()));
    std::fs::create_dir_all(&root2).unwrap();
    std::fs::create_dir_all(&backup_dir2).unwrap();
    std::fs::write(backup_dir2.join("only-chat.json"), v2_document_json()).unwrap();
    let backup_str2 = backup_dir2.to_string_lossy().into_owned();
    std::fs::write(
        root2.join(DESIGN_CANVAS_BACKUP_PENDING),
        aiden_json::to_string(&json!({ "backupDir": backup_str2 })),
    )
    .unwrap();

    let store2 = DesignCanvasStore::for_root(&root2);
    assert_eq!(store2.get("ws-1").await.unwrap(), empty_design_canvas());
    assert_eq!(sorted_dir(&root2), vec![DESIGN_CANVAS_LAYOUT_MARKER]);
    assert_eq!(store2.consume_v2_backup_notice(None).await.unwrap(), Some(backup_str2));
    assert_eq!(store2.consume_v2_backup_notice(None).await.unwrap(), None);
}

/// ts: concurrent first calls on different workspaces clear the old files once and lose no save
#[tokio::test]
async fn concurrent_first_calls_on_different_workspaces_clear_once_and_lose_no_save() {
    let (_dir, root) = temp_root();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("chat-1.json"), "{}").unwrap();
    let store = Arc::new(DesignCanvasStore::for_root(&root));
    let one = with_note(empty_design_canvas(), "one");
    let two = with_note(empty_design_canvas(), "two");
    let (s1, s2, g3) = tokio::join!(
        store.save("ws-1", &one, 0, SaveOptions::default()),
        store.save("ws-2", &two, 0, SaveOptions::default()),
        store.get("ws-3"),
    );
    assert_eq!(s1.unwrap(), DesignCanvasSaveResult::Ok { revision: 1, chat_pages: None, named_for: None });
    assert_eq!(s2.unwrap(), DesignCanvasSaveResult::Ok { revision: 1, chat_pages: None, named_for: None });
    assert_eq!(g3.unwrap(), empty_design_canvas());
    assert_eq!(sorted_dir(&root), vec![DESIGN_CANVAS_LAYOUT_MARKER, "ws-1.json", "ws-2.json"]);
}

/// ts: a v2 document at a workspace path is set aside as corrupt
#[tokio::test]
async fn v2_document_at_workspace_path_is_set_aside_as_corrupt() {
    let (_dir, root) = v3_root();
    std::fs::write(root.join("ws-1.json"), v2_document_json()).unwrap();
    let store = DesignCanvasStore::for_root(&root);
    assert_eq!(store.get("ws-1").await.unwrap(), empty_design_canvas());
    let names = sorted_dir(&root);
    assert!(!names.iter().any(|n| n == "ws-1.json"));
    assert_eq!(names.iter().filter(|n| n.starts_with("ws-1.json.corrupt-")).count(), 1);
}

/// ts: a person's save cannot add or move a claim
#[tokio::test]
async fn person_save_cannot_add_or_move_claim() {
    let (_dir, _root, store, mut doc) = claimed_store(&["P2"], &[("A", "page-1")]).await;
    doc.chat_pages = map_of(&[("A", "P2"), ("B", "page-1")]);
    let (_, chat_pages, _) = save_ok(&store, &doc, SaveOptions::default()).await;
    assert_eq!(store.get("ws-1").await.unwrap().chat_pages, map_of(&[("A", "page-1")]));
    assert_eq!(chat_pages, Some(map_of(&[("A", "page-1")])));

    let cur = store.get("ws-1").await.unwrap();
    let (_, cp_plain, nf_plain) = save_ok(&store, &with_note(cur, "n"), SaveOptions::default()).await;
    assert_eq!(cp_plain, None);
    assert_eq!(nf_plain, None);
}

/// ts: a stale claim in a save after the chat's own turn does not move it back
#[tokio::test]
async fn stale_claim_in_save_after_turn_does_not_move_it_back() {
    let (_dir, _root, store, held) = claimed_store(&["P", "Q"], &[("A", "P")]).await;
    let turned = store
        .update(
            "ws-1",
            |mut current| {
                current.chat_pages = map_of(&[("A", "Q")]);
                current
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    let mut to_save = with_note(held, "n");
    to_save.revision = turned.revision;
    let result = store.save("ws-1", &to_save, turned.revision, SaveOptions::default()).await.unwrap();
    assert!(matches!(result, DesignCanvasSaveResult::Ok { .. }));
    let stored = store.get("ws-1").await.unwrap();
    assert_eq!(stored.chat_pages.get("A").map(String::as_str), Some("Q"));
    assert_eq!(stored.frames.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), vec!["n"]);
}

/// ts: an undo that brings a deleted page back brings its claims back
#[tokio::test]
async fn undo_bringing_deleted_page_back_restores_claims() {
    let (_dir, _root, store, before) = claimed_store(&["P2"], &[("B", "P2")]).await;
    save_ok(&store, &delete_page(&before, "P2"), SaveOptions::default()).await;
    assert_eq!(store.get("ws-1").await.unwrap().chat_pages, map_of(&[("B", "page-1")]));
    save_ok(&store, &before, SaveOptions::default()).await;
    let stored = store.get("ws-1").await.unwrap();
    assert_eq!(page_ids_of(&stored), vec!["page-1", "P2"]);
    assert_eq!(stored.chat_pages, map_of(&[("B", "P2")]));
}

/// ts: undoing a turn that added and used a page puts the chat back on its own page, and redoing it brings the claim back
#[tokio::test]
async fn undoing_and_redoing_turn_adding_and_using_page_restores_claims() {
    let (_dir, _root, store, start) = claimed_store(&["p2"], &[("A", "page-1"), ("B", "p2")]).await;
    let mut server = start.clone();
    let mut past: Vec<DesignCanvas> = Vec::new();
    let mut future: Vec<DesignCanvas> = Vec::new();

    // B's turn: canvas_page add Q, then use Q.
    let turned = store
        .update(
            "ws-1",
            |current| claim_page(&add_page(&current, "q", Some("Q"), Some("p2")), "B", "q", None).unwrap(),
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    past.push(server.clone());
    server = turned;

    // Undo: save previous snapshot; apply stored claims into server & history steps.
    let target = past.pop().unwrap();
    future.push(server.clone());
    let (rev, cp, nf) = match store.save("ws-1", &target, server.revision, SaveOptions::default()).await.unwrap() {
        DesignCanvasSaveResult::Ok { revision, chat_pages, named_for } => (revision, chat_pages, named_for),
        other => panic!("expected ok, got {other:?}"),
    };
    server = target;
    server.revision = rev;
    if let (Some(cp), Some(nf)) = (cp, nf) {
        server = apply_stored_claims(&server, &cp, &nf);
        for step in &mut future {
            *step = apply_stored_claims(step, &cp, &nf);
        }
    }
    let stored = store.get("ws-1").await.unwrap();
    assert_eq!(page_ids_of(&stored), vec!["page-1", "p2"]);
    assert_eq!(stored.chat_pages, map_of(&[("A", "page-1"), ("B", "p2")]));
    assert_eq!(server.chat_pages, stored.chat_pages);

    // Redo: save future snapshot; apply stored claims.
    let redo_target = future.pop().unwrap();
    let (rev, cp, nf) = match store.save("ws-1", &redo_target, server.revision, SaveOptions::default()).await.unwrap() {
        DesignCanvasSaveResult::Ok { revision, chat_pages, named_for } => (revision, chat_pages, named_for),
        other => panic!("expected ok, got {other:?}"),
    };
    server = redo_target;
    server.revision = rev;
    if let (Some(cp), Some(nf)) = (cp, nf) {
        server = apply_stored_claims(&server, &cp, &nf);
    }
    let stored = store.get("ws-1").await.unwrap();
    assert_eq!(page_ids_of(&stored), vec!["page-1", "p2", "q"]);
    assert_eq!(stored.chat_pages, map_of(&[("A", "page-1"), ("B", "q")]));
    assert_eq!(server.chat_pages, stored.chat_pages);
}

/// ts: an undo that brings a deleted page back restores its chats from the record, even when the save's copy carried them elsewhere
#[tokio::test]
async fn undo_restores_chats_from_record_even_if_save_carried_them_elsewhere() {
    let (_dir, _root, store, before) = claimed_store(&["P2"], &[("B", "P2")]).await;
    save_ok(&store, &delete_page(&before, "P2"), SaveOptions::default()).await;
    let mut carried = before.clone();
    carried.chat_pages = map_of(&[("B", "page-1")]);
    save_ok(&store, &carried, SaveOptions::default()).await;
    assert_eq!(store.get("ws-1").await.unwrap().chat_pages, map_of(&[("B", "P2")]));
}

/// ts: a renderer cannot move another chat's claim to a new page id
#[tokio::test]
async fn renderer_cannot_move_other_chat_claim_to_new_page() {
    let (_dir, _root, store, doc) = claimed_store(&[], &[("B", "page-1")]).await;
    let mut with_new = add_page(&doc, "P9", Some("New"), None);
    with_new.chat_pages = map_of(&[("B", "P9")]);
    save_ok(&store, &with_new, SaveOptions::default()).await;
    let stored = store.get("ws-1").await.unwrap();
    assert_eq!(page_ids_of(&stored), vec!["page-1", "P9"]);
    assert_eq!(stored.chat_pages, map_of(&[("B", "page-1")]));
}

/// ts: a page Aiden deletes is recorded, so the person's undo of a later edit cannot resurrect claims for it unless it brings the page back
#[tokio::test]
async fn aiden_deleted_page_recorded_for_undo_restore() {
    let (_dir, _root, store, before) = claimed_store(&["P2"], &[("B", "P2")]).await;
    store.update("ws-1", |current| delete_page(&current, "P2"), UpdateOptions::default()).await.unwrap();
    let cur = store.get("ws-1").await.unwrap();
    save_ok(&store, &with_note(cur, "n"), SaveOptions::default()).await;
    assert_eq!(store.get("ws-1").await.unwrap().chat_pages, map_of(&[("B", "page-1")]));
    save_ok(&store, &before, SaveOptions::default()).await;
    assert_eq!(store.get("ws-1").await.unwrap().chat_pages, map_of(&[("B", "P2")]));
}

/// ts: a save that deletes a page moves its chats to the first page, even when the renderer's copy forgot them
#[tokio::test]
async fn save_deleting_page_moves_chats_to_first_page_even_when_renderer_forgot() {
    let (_dir, _root, store, doc) = claimed_store(&["P2"], &[("B", "P2")]).await;
    let mut deleted = delete_page(&doc, "P2");
    deleted.chat_pages.clear();
    let (_, cp, _) = save_ok(&store, &deleted, SaveOptions::default()).await;
    assert_eq!(store.get("ws-1").await.unwrap().chat_pages, map_of(&[("B", "page-1")]));
    assert_eq!(cp, Some(map_of(&[("B", "page-1")])));
}

/// ts: a save cannot mark a page as following a chat
#[tokio::test]
async fn save_cannot_mark_page_named_for_chat() {
    let (_dir, _root, store, mut doc) = claimed_store(&["P2"], &[]).await;
    for page in &mut doc.pages {
        if page.id == "P2" {
            page.named_for = Some("A".to_owned());
        }
    }
    let (_, _, nf) = save_ok(&store, &doc, SaveOptions::default()).await;
    assert_eq!(store.get("ws-1").await.unwrap().pages.iter().find(|p| p.id == "P2").unwrap().named_for, None);
    assert_eq!(nf, Some(IndexMap::new()));
}

/// ts: a chat deleted or moved after its page was deleted is not brought back by undoing the delete
#[tokio::test]
async fn chat_deleted_or_moved_after_page_delete_not_brought_back_by_undo() {
    let (_dir, _root, store, before) = claimed_store(&["P2"], &[("B", "P2"), ("C", "P2"), ("D", "P2")]).await;
    save_ok(&store, &delete_page(&before, "P2"), SaveOptions::default()).await;
    store
        .update(
            "ws-1",
            |mut current| {
                current.chat_pages = map_of(&[("D", "page-1")]);
                current
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    save_ok(&store, &before, SaveOptions::default()).await;
    assert_eq!(store.get("ws-1").await.unwrap().chat_pages, map_of(&[("D", "P2")]));
}

/// ts: undoing the delete of a page made for a chat that now uses another page brings back its namedFor
#[tokio::test]
async fn undoing_delete_of_named_page_for_chat_on_other_page_restores_named_for() {
    let (_dir, root) = temp_root();
    let store = DesignCanvasStore::for_root(&root);
    let before = store
        .update(
            "ws-1",
            |current| add_chat_page(&current, "A", "Landing", "pa", None, None).unwrap(),
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    save_ok(&store, &delete_page(&before, "pa"), SaveOptions::default()).await;
    store
        .update(
            "ws-1",
            |current| {
                let mut next = add_page(&current, "P3", Some("Other"), None);
                next.chat_pages = map_of(&[("A", "P3")]);
                next
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    let mut undo_doc = add_page(&before, "P3", Some("Other"), None);
    undo_doc.chat_pages = map_of(&[("A", "P3")]);
    let (_, cp, nf) = save_ok(&store, &undo_doc, SaveOptions::default()).await;
    let stored = store.get("ws-1").await.unwrap();
    let pa = stored.pages.iter().find(|p| p.id == "pa").unwrap();
    assert_eq!(pa.name, "Landing");
    assert_eq!(pa.named_for.as_deref(), Some("A"));
    assert_eq!(stored.chat_pages, map_of(&[("A", "P3")]));
    assert_eq!(cp, None);
    assert_eq!(nf, None);
}

/// ts: a write whose beforeWrite throws leaves the delete record unchanged
#[tokio::test]
async fn before_write_error_leaves_delete_record_unchanged() {
    let (_dir, _root, store, before) = claimed_store(&["P2"], &[("B", "P2")]).await;
    store.update("ws-1", |current| delete_page(&current, "P2"), UpdateOptions::default()).await.unwrap();
    let current = store.get("ws-1").await.unwrap();
    let err = store
        .save(
            "ws-1",
            &before,
            current.revision,
            SaveOptions {
                before_write: Some(Box::new(|| {
                    Box::pin(async { Err(DesignCanvasStoreError::BeforeWrite("workspace gone".to_owned())) })
                })),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("workspace gone"));
    assert_eq!(store.get("ws-1").await.unwrap().chat_pages, map_of(&[("B", "page-1")]));
    save_ok(&store, &before, SaveOptions::default()).await;
    assert_eq!(store.get("ws-1").await.unwrap().chat_pages, map_of(&[("B", "P2")]));
}

/// ts: deleting the same page id twice and undoing restores the claims of the newest delete only
#[tokio::test]
async fn deleting_same_page_twice_restores_claims_of_newest_delete_only() {
    let (_dir, _root, store, original) = claimed_store(&["P2", "P3"], &[("B", "P2"), ("D", "P2")]).await;
    save_ok(&store, &delete_page(&original, "P2"), SaveOptions::default()).await;
    store
        .update(
            "ws-1",
            |mut current| {
                current.chat_pages.insert("D".to_owned(), "P3".to_owned());
                current
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    let mut undo1 = original.clone();
    undo1.chat_pages = map_of(&[("B", "P2"), ("D", "P2")]);
    save_ok(&store, &undo1, SaveOptions::default()).await;
    assert_eq!(store.get("ws-1").await.unwrap().chat_pages, map_of(&[("B", "P2"), ("D", "P3")]));

    let shared = store
        .update(
            "ws-1",
            |mut current| {
                current.chat_pages = map_of(&[("B", "P2"), ("C", "P2"), ("D", "page-1")]);
                current
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    save_ok(&store, &delete_page(&shared, "P2"), SaveOptions::default()).await;
    store
        .update(
            "ws-1",
            |mut current| {
                current.chat_pages.insert("B".to_owned(), "P3".to_owned());
                current
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    let mut undo2 = original.clone();
    undo2.chat_pages = map_of(&[("B", "P2"), ("C", "P2"), ("D", "P2")]);
    save_ok(&store, &undo2, SaveOptions::default()).await;
    assert_eq!(store.get("ws-1").await.unwrap().chat_pages, map_of(&[("B", "P3"), ("C", "P2"), ("D", "page-1")]));
}

/// ts: a page deleted again with no one on it replaces the older delete's record, so its undo brings no one back
#[tokio::test]
async fn page_deleted_again_empty_replaces_older_record() {
    let (_dir, _root, store, original) = claimed_store(&["P2", "P3"], &[("D", "P2")]).await;
    save_ok(&store, &delete_page(&original, "P2"), SaveOptions::default()).await;
    store
        .update(
            "ws-1",
            |mut current| {
                current.chat_pages = map_of(&[("D", "P3")]);
                current
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    let mut back = original.clone();
    back.chat_pages = map_of(&[("D", "P3")]);
    save_ok(&store, &back, SaveOptions::default()).await;

    let before = store.update("ws-1", |current| delete_page(&current, "P3"), UpdateOptions::default()).await.unwrap();
    assert_eq!(before.chat_pages, map_of(&[("D", "page-1")]));
    save_ok(&store, &delete_page(&before, "P2"), SaveOptions::default()).await;
    let mut undo = before.clone();
    undo.chat_pages = map_of(&[("D", "P2")]);
    save_ok(&store, &undo, SaveOptions::default()).await;
    assert_eq!(store.get("ws-1").await.unwrap().chat_pages, map_of(&[("D", "page-1")]));
}

/// ts: a workspace delete that fails keeps the delete record
#[tokio::test]
async fn failed_workspace_delete_keeps_delete_record() {
    let (_dir, root, store, before) = claimed_store(&["P2"], &[("B", "P2")]).await;
    let after_delete =
        store.update("ws-1", |current| delete_page(&current, "P2"), UpdateOptions::default()).await.unwrap();
    std::fs::remove_file(root.join("ws-1.json")).unwrap();
    std::fs::create_dir(root.join("ws-1.json")).unwrap();
    std::fs::write(root.join("ws-1.json/x"), "").unwrap();
    assert!(store.delete("ws-1").await.is_err());

    std::fs::remove_dir_all(root.join("ws-1.json")).unwrap();
    write_json_atomic(&root.join("ws-1.json"), &aiden_json::to_value(&after_delete).unwrap(), WriteJson::default())
        .unwrap();
    save_ok(&store, &before, SaveOptions::default()).await;
    assert_eq!(store.get("ws-1").await.unwrap().chat_pages, map_of(&[("B", "P2")]));
}

/// ts: undoing the delete of a page made for a chat that has since moved does not bring back its namedFor
#[tokio::test]
async fn undoing_delete_of_moved_chat_page_does_not_restore_named_for() {
    let (_dir, root) = temp_root();
    let store = Arc::new(DesignCanvasStore::for_root(&root));
    let asked: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let asked_c = Arc::clone(&asked);
    let chats = DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: Arc::new(|_| Box::pin(async { Some("ws-1".to_owned()) })),
        workspace_exists: None,
        chat_is_live: Some(Arc::new(move |chat_id, ws_id| {
            let asked_c = Arc::clone(&asked_c);
            Box::pin(async move {
                asked_c.lock().unwrap().push((chat_id.clone(), ws_id));
                Ok(chat_id != "A")
            })
        })),
    });
    let before = store
        .update(
            "ws-1",
            |current| {
                let d1 = add_chat_page(&current, "A", "Landing", "pa", None, None).unwrap();
                add_chat_page(&d1, "C", "Other", "pc", None, None).unwrap()
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    let after_delete = delete_page(&delete_page(&before, "pa"), "pc");
    chats.save("chat-x", &after_delete, before.revision, ChatSaveOptions::default()).await.unwrap();
    store
        .update(
            "ws-1",
            |mut current| {
                current.chat_pages = map_of(&[("C", "page-1")]);
                current
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    let current = store.get("ws-1").await.unwrap();
    let mut restore = before.clone();
    restore.chat_pages = map_of(&[("C", "page-1")]);
    let saved = chats.save("chat-x", &restore, current.revision, ChatSaveOptions::default()).await.unwrap();
    assert!(matches!(saved.result, DesignCanvasSaveResult::Ok { .. }));
    let stored = store.get("ws-1").await.unwrap();
    assert_eq!(stored.pages.iter().find(|p| p.id == "pa").unwrap().named_for, None);
    assert_eq!(stored.pages.iter().find(|p| p.id == "pc").unwrap().named_for.as_deref(), Some("C"));
    assert!(asked.lock().unwrap().iter().any(|(c, w)| c == "A" && w == "ws-1"));
}

/// rust-only (`designChatIsLive` throws, `main/services/design-canvas/main.ts:118`): an undo while the chats cannot be
/// read fails, so the page's chat is not taken for a deleted one
#[tokio::test]
async fn an_undo_while_the_chats_cannot_be_read_fails_and_keeps_the_claim() {
    let (_dir, root) = temp_root();
    let store = Arc::new(DesignCanvasStore::for_root(&root));
    let readable = Arc::new(AtomicBool::new(false));
    let readable_c = Arc::clone(&readable);
    let chats = DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: Arc::new(|_| Box::pin(async { Some("ws-1".to_owned()) })),
        workspace_exists: None,
        chat_is_live: Some(Arc::new(move |_, _| {
            let readable = readable_c.load(Ordering::SeqCst);
            Box::pin(async move { if readable { Ok(true) } else { Err("The chats could not be read.".to_owned()) } })
        })),
    });
    let before = store
        .update(
            "ws-1",
            |current| add_chat_page(&current, "A", "Landing", "pa", None, None).unwrap(),
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    chats.save("chat-x", &delete_page(&before, "pa"), before.revision, ChatSaveOptions::default()).await.unwrap();
    let revision = store.get("ws-1").await.unwrap().revision;

    assert!(chats.save("chat-x", &before, revision, ChatSaveOptions::default()).await.is_err());
    readable.store(true, Ordering::SeqCst);
    chats.save("chat-x", &before, revision, ChatSaveOptions::default()).await.unwrap();
    let stored = store.get("ws-1").await.unwrap();
    assert_eq!(stored.pages.iter().find(|p| p.id == "pa").unwrap().named_for.as_deref(), Some("A"));
}

/// ts: a save that brings back no page made for a chat asks about no chat's liveness
#[tokio::test]
async fn save_restoring_no_named_page_asks_no_liveness() {
    let (_dir, root) = temp_root();
    let store = Arc::new(DesignCanvasStore::for_root(&root));
    let asked = Arc::new(AtomicUsize::new(0));
    let asked_c = Arc::clone(&asked);
    let chats = DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: Arc::new(|_| Box::pin(async { Some("ws-1".to_owned()) })),
        workspace_exists: None,
        chat_is_live: Some(Arc::new(move |_, _| {
            asked_c.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(true) })
        })),
    });
    let named = store
        .update(
            "ws-1",
            |current| {
                let d1 = add_chat_page(&current, "A", "Landing", "pa", None, None).unwrap();
                add_chat_page(&d1, "B", "Pricing", "pb", None, None).unwrap()
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    let res =
        chats.save("chat-x", &with_note(named.clone(), "n"), named.revision, ChatSaveOptions::default()).await.unwrap();
    assert!(matches!(res.result, DesignCanvasSaveResult::Ok { .. }));
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

/// ts: a chat that moves away while an undo waits its turn does not get its page's namedFor back
#[tokio::test]
async fn chat_moving_while_undo_waits_does_not_get_named_for_back() {
    let (_dir, root) = temp_root();
    let store = Arc::new(DesignCanvasStore::for_root(&root));
    let live = Arc::new(Mutex::new(HashSet::from(["A".to_owned()])));
    let live_c = Arc::clone(&live);
    let chats = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: Arc::new(|_| Box::pin(async { Some("ws-1".to_owned()) })),
        workspace_exists: None,
        chat_is_live: Some(Arc::new(move |cid, _| {
            let live_c = Arc::clone(&live_c);
            Box::pin(async move { Ok(live_c.lock().unwrap().contains(&cid)) })
        })),
    }));
    let before = store
        .update(
            "ws-1",
            |current| add_chat_page(&current, "A", "Landing", "pa", None, None).unwrap(),
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    let deleted =
        chats.save("chat-x", &delete_page(&before, "pa"), before.revision, ChatSaveOptions::default()).await.unwrap();
    assert!(matches!(deleted.result, DesignCanvasSaveResult::Ok { .. }));
    let revision = store.get("ws-1").await.unwrap().revision;

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let ent_c = Arc::clone(&entered);
    let rel_c = Arc::clone(&release);
    let store_c = Arc::clone(&store);
    let holding = tokio::spawn(async move {
        let _ = store_c
            .update(
                "ws-1",
                |current| current,
                UpdateOptions {
                    before_write: Some(Box::new(move || {
                        Box::pin(async move {
                            ent_c.notify_one();
                            rel_c.notified().await;
                            Err(DesignCanvasStoreError::BeforeWrite("held only".to_owned()))
                        })
                    })),
                    by_person: false,
                },
            )
            .await;
    });
    entered.notified().await;

    let mut restore = before.clone();
    restore.chat_pages = map_of(&[("A", "page-1")]);
    let chats_c = Arc::clone(&chats);
    let undo =
        tokio::spawn(async move { chats_c.save("chat-x", &restore, revision, ChatSaveOptions::default()).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    live.lock().unwrap().remove("A");
    release.notify_one();
    holding.await.unwrap();
    assert!(matches!(undo.await.unwrap().unwrap().result, DesignCanvasSaveResult::Ok { .. }));
    assert_eq!(store.get("ws-1").await.unwrap().pages.iter().find(|p| p.id == "pa").unwrap().named_for, None);
}

/// ts: 3b: a person's save that removes a route's last frame notes it, unless their undo did
#[tokio::test]
async fn person_save_removing_last_route_frame_notes_it_unless_undone() {
    let (_dir, root) = temp_root();
    let store = DesignCanvasStore::for_root(&root);
    let shown = store
        .update(
            "ws-1",
            |doc| with_app(with_app(doc, "a", "/pricing", "."), "b", "/pricing", "."),
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    let mut minus_a = shown.clone();
    minus_a.frames.retain(|f| f.id != "a");
    let one_left = store.save("ws-1", &minus_a, shown.revision, SaveOptions::default()).await.unwrap();
    assert!(matches!(one_left, DesignCanvasSaveResult::Ok { .. }));
    assert_eq!(store.get("ws-1").await.unwrap().removed_app_routes, None);

    let mut current = store.get("ws-1").await.unwrap();
    let rev = current.revision;
    current.frames.clear();
    store.save("ws-1", &current, rev, SaveOptions::default()).await.unwrap();
    assert_eq!(store.get("ws-1").await.unwrap().removed_app_routes, Some(vec![app_route_key(".", "/pricing")]));

    let (_dir2, other) = temp_root();
    let undo_store = DesignCanvasStore::for_root(&other);
    let mut placed =
        undo_store.update("ws-1", |doc| with_app(doc, "a", "/pricing", "."), UpdateOptions::default()).await.unwrap();
    let rev = placed.revision;
    placed.frames.clear();
    undo_store
        .save(
            "ws-1",
            &placed,
            rev,
            SaveOptions { undone_routes: HashSet::from([app_route_key(".", "/pricing")]), ..Default::default() },
        )
        .await
        .unwrap();
    assert_eq!(undo_store.get("ws-1").await.unwrap().removed_app_routes, None);
}

/// ts: 3b: an update that shows a route again forgets it, and one that removes a route notes nothing
#[tokio::test]
async fn update_showing_route_again_forgets_it_and_aiden_removal_notes_nothing() {
    let (_dir, root) = temp_root();
    let store = DesignCanvasStore::for_root(&root);
    let mut placed =
        store.update("ws-1", |doc| with_app(doc, "a", "/pricing", "."), UpdateOptions::default()).await.unwrap();
    let rev = placed.revision;
    placed.frames.clear();
    store.save("ws-1", &placed, rev, SaveOptions::default()).await.unwrap();
    assert_eq!(store.get("ws-1").await.unwrap().removed_app_routes, Some(vec![app_route_key(".", "/pricing")]));
    store.update("ws-1", |doc| with_app(doc, "b", "/pricing", "."), UpdateOptions::default()).await.unwrap();
    assert_eq!(store.get("ws-1").await.unwrap().removed_app_routes, None);
    store
        .update(
            "ws-1",
            |mut doc| {
                doc.frames.clear();
                doc
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(store.get("ws-1").await.unwrap().removed_app_routes, None);
}

/// ts: 3c: update with byPerson notes a removed app route, and without it notes nothing
#[tokio::test]
async fn update_with_by_person_notes_removed_app_route() {
    let (_dir, root) = temp_root();
    let store = DesignCanvasStore::for_root(&root);
    store.update("ws-1", |doc| with_app(doc, "a", "/pricing", "."), UpdateOptions::default()).await.unwrap();
    store
        .update(
            "ws-1",
            |mut doc| {
                doc.frames.clear();
                doc
            },
            UpdateOptions { by_person: true, ..Default::default() },
        )
        .await
        .unwrap();
    assert_eq!(store.get("ws-1").await.unwrap().removed_app_routes, Some(vec![app_route_key(".", "/pricing")]));

    let (_dir2, other) = temp_root();
    let plain = DesignCanvasStore::for_root(&other);
    plain.update("ws-1", |doc| with_app(doc, "a", "/pricing", "."), UpdateOptions::default()).await.unwrap();
    plain
        .update(
            "ws-1",
            |mut doc| {
                doc.frames.clear();
                doc
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(plain.get("ws-1").await.unwrap().removed_app_routes, None);
}

/// ts: 3c: DesignChatCanvases.update forwards byPerson
#[tokio::test]
async fn design_chat_canvases_update_forwards_by_person() {
    let (_dir, root) = temp_root();
    let (store, chats) = chat_canvases(&root, &[("chat-1", Some("ws-1"))]);
    chats.update("chat-1", |doc| with_app(doc, "a", "/pricing", "."), ChatUpdateOptions::default()).await.unwrap();
    chats
        .update(
            "chat-1",
            |mut doc| {
                doc.frames.clear();
                doc
            },
            ChatUpdateOptions { by_person: true, ..Default::default() },
        )
        .await
        .unwrap();
    assert_eq!(store.get("ws-1").await.unwrap().removed_app_routes, Some(vec![app_route_key(".", "/pricing")]));
}

/// ts: 3c: save's onCommitted gets the written document, through both stores
#[tokio::test]
async fn save_on_committed_gets_written_document_through_both_stores() {
    let (_dir, root) = temp_root();
    let (store, chats) = chat_canvases(&root, &[("chat-1", Some("ws-1"))]);
    let placed = store
        .update("ws-1", |doc| with_app(with_note(doc, "n"), "a", "/pricing", "."), UpdateOptions::default())
        .await
        .unwrap();
    let committed: Arc<Mutex<Vec<DesignCanvas>>> = Arc::new(Mutex::new(Vec::new()));
    let c1 = Arc::clone(&committed);
    let mut without_a = placed.clone();
    without_a.frames.retain(|f| f.id != "a");
    store
        .save(
            "ws-1",
            &without_a,
            placed.revision,
            SaveOptions { on_committed: Some(Box::new(move |doc| c1.lock().unwrap().push(doc))), ..Default::default() },
        )
        .await
        .unwrap();
    let latest = store.get("ws-1").await.unwrap();
    assert_eq!(*committed.lock().unwrap(), vec![latest]);
    assert_eq!(committed.lock().unwrap()[0].removed_app_routes, Some(vec![app_route_key(".", "/pricing")]));

    let current = store.get("ws-1").await.unwrap();
    let c2 = Arc::clone(&committed);
    chats
        .save(
            "chat-1",
            &with_app(current.clone(), "b", "/about", "."),
            current.revision,
            ChatSaveOptions {
                on_committed: Some(Box::new(move |doc| c2.lock().unwrap().push(doc))),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let latest_after = store.get("ws-1").await.unwrap();
    assert_eq!(committed.lock().unwrap().len(), 2);
    assert_eq!(committed.lock().unwrap()[1], latest_after);

    let c3 = Arc::clone(&committed);
    chats
        .save(
            "chat-1",
            &current,
            current.revision,
            ChatSaveOptions {
                on_committed: Some(Box::new(move |doc| c3.lock().unwrap().push(doc))),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(committed.lock().unwrap().len(), 2);
}

/// ts: 3c: a throwing onCommitted doesn't fail the save
#[tokio::test]
async fn throwing_on_committed_does_not_fail_save() {
    let (_dir, root) = temp_root();
    let store = DesignCanvasStore::for_root(&root);
    let mut placed = store.update("ws-1", |doc| with_note(doc, "n"), UpdateOptions::default()).await.unwrap();
    let rev = placed.revision;
    placed.frames.clear();
    let result = store
        .save(
            "ws-1",
            &placed,
            rev,
            SaveOptions { on_committed: Some(Box::new(|_| panic!("listener broke"))), ..Default::default() },
        )
        .await
        .unwrap();
    assert!(matches!(result, DesignCanvasSaveResult::Ok { .. }));
    assert!(store.get("ws-1").await.unwrap().frames.is_empty());
}

/// ts: 6a: a person's save that removes a component card's last frame notes it, unless undoneCards names it; showing again clears it
#[tokio::test]
async fn person_save_removing_component_card_notes_it_unless_undone_and_reshow_clears() {
    let (_dir, root) = temp_root();
    let (store, chats) = chat_canvases(&root, &[("chat-1", Some("ws-1"))]);
    let with_card = |mut doc: DesignCanvas, id: &str| {
        let mut f = DesignFrame::new(id, DesignFrameKind::Component, "Primary", "page-1");
        f.w = 160.0;
        f.h = 126.0;
        f.app_root = Some(".".to_owned());
        f.component_file = Some("src/Button.canvas.tsx".to_owned());
        f.export_name = Some("Primary".to_owned());
        f.viewport = Some(AppViewport { width: 320, height: 180 });
        f.scale = Some(0.5);
        f.created_by = DesignAuthor::Aiden;
        doc.frames.push(f);
        doc
    };
    let key = component_card_key(".", "src/Button.canvas.tsx", "Primary");
    let mut placed = store.update("ws-1", |doc| with_card(doc, "c1"), UpdateOptions::default()).await.unwrap();
    let rev = placed.revision;
    placed.frames.clear();
    let undone = chats
        .save(
            "chat-1",
            &placed,
            rev,
            ChatSaveOptions { undone_cards: HashSet::from([key.clone()]), ..Default::default() },
        )
        .await
        .unwrap();
    assert!(matches!(undone.result, DesignCanvasSaveResult::Ok { .. }));
    assert_eq!(store.get("ws-1").await.unwrap().removed_component_cards, None);

    let mut placed2 = store.update("ws-1", |doc| with_card(doc, "c2"), UpdateOptions::default()).await.unwrap();
    let rev2 = placed2.revision;
    placed2.frames.clear();
    let removed = chats.save("chat-1", &placed2, rev2, ChatSaveOptions::default()).await.unwrap();
    assert!(matches!(removed.result, DesignCanvasSaveResult::Ok { .. }));
    assert_eq!(store.get("ws-1").await.unwrap().removed_component_cards, Some(vec![key]));

    store.update("ws-1", |doc| with_card(doc, "c3"), UpdateOptions::default()).await.unwrap();
    assert_eq!(store.get("ws-1").await.unwrap().removed_component_cards, None);
}

#[tokio::test]
async fn store_decodes_invalid_utf8_lossily_and_prunes_idle_workspace_chains() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("canvases");
    let store = DesignCanvasStore::for_root(&root);

    // Seed v3 layout and write a valid canvas containing a raw invalid UTF-8 byte in a page name.
    let initial = store.get("ws-utf8").await.unwrap();
    assert_eq!(store.active_chain_count(), 0, "chain lock must be pruned once idle");

    let mut raw = aiden_json::to_string(&aiden_json::to_value(&initial).unwrap()).into_bytes();
    // Replace "Page 1" with "Page \xff" inside the JSON string.
    let needle = b"Page 1";
    let pos = raw.windows(needle.len()).position(|w| w == needle).expect("default page name");
    raw[pos + 5] = 0xff;
    std::fs::write(root.join("ws-utf8.json"), &raw).unwrap();

    let loaded = store.get("ws-utf8").await.unwrap();
    assert_eq!(loaded.pages[0].name, "Page \u{FFFD}");
    assert!(
        std::fs::read_dir(&root)
            .unwrap()
            .filter_map(Result::ok)
            .all(|e| !e.file_name().to_string_lossy().contains(".corrupt-")),
        "invalid UTF-8 inside valid JSON must decode lossily instead of being set aside as corrupt"
    );
    assert_eq!(store.active_chain_count(), 0, "chain lock must be pruned once idle");
}
