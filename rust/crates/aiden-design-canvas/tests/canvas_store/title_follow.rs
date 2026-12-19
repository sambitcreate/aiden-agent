//! port-of: main/services/design-canvas/title-follow.test.ts

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::canvas_store::{
    BoxFuture, ChatCanvasesStoreBackend, DesignCanvasSaveResult, DesignCanvasStore, DesignCanvasStoreError,
    DesignCanvasUpdated, DesignChatCanvases, DesignChatCanvasesOptions, DesignTitleFollowDeps,
    DesignTitleFollowService, SaveOptions, UpdateOptions, create_design_title_follow,
};
use aiden_design_core::chat_pages::add_chat_page;
use aiden_design_core::pages::rename_page;
use aiden_design_core::schema::DesignCanvas;
use pretty_assertions::assert_eq;
use tokio::sync::Notify;

struct TitleFixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    store: Arc<DesignCanvasStore>,
    workspaces: Arc<Mutex<HashSet<String>>>,
    titles: Arc<Mutex<HashMap<String, String>>>,
    broadcasts: Arc<Mutex<Vec<DesignCanvasUpdated>>>,
    errors: Arc<Mutex<Vec<String>>>,
    follow: DesignTitleFollowService,
}

async fn setup(seed: Option<fn(&DesignCanvas) -> DesignCanvas>) -> TitleFixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("design-canvases");
    let store = Arc::new(DesignCanvasStore::for_root(&root));
    let workspaces = Arc::new(Mutex::new(HashSet::from(["ws-1".to_owned()])));
    let ws_c = Arc::clone(&workspaces);
    let canvases = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: Arc::new(|_| Box::pin(async { Some("ws-1".to_owned()) })),
        workspace_exists: Some(Arc::new(move |ws_id| {
            let ws_c = Arc::clone(&ws_c);
            Box::pin(async move { ws_c.lock().unwrap().contains(&ws_id) })
        })),
        chat_is_live: None,
    }));
    if let Some(seed_fn) = seed {
        store.update("ws-1", |doc| seed_fn(&doc), UpdateOptions::default()).await.unwrap();
    }
    let titles: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
    let broadcasts: Arc<Mutex<Vec<DesignCanvasUpdated>>> = Arc::new(Mutex::new(Vec::new()));
    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let t_c = Arc::clone(&titles);
    let b_c = Arc::clone(&broadcasts);
    let e_c = Arc::clone(&errors);
    let follow = create_design_title_follow(DesignTitleFollowDeps {
        canvases,
        title_of: Arc::new(move |cid| {
            let t_c = Arc::clone(&t_c);
            Box::pin(async move { t_c.lock().unwrap().get(&cid).cloned() })
        }),
        broadcast: Arc::new(move |u| b_c.lock().unwrap().push(u)),
        on_error: Some(Arc::new(move |err| e_c.lock().unwrap().push(err))),
    });
    TitleFixture { _dir: dir, root, store, workspaces, titles, broadcasts, errors, follow }
}

fn with_chat_page(doc: &DesignCanvas) -> DesignCanvas {
    add_chat_page(doc, "chat-b", "New chat", "page-b", Some("page-1"), None).unwrap()
}

/// ts: a chat's rename renames the page made for it and tells open canvases
#[tokio::test]
async fn chat_rename_renames_page_made_for_it_and_broadcasts() {
    let fx = setup(Some(with_chat_page)).await;
    fx.titles.lock().unwrap().insert("chat-b".to_owned(), "Pricing table".to_owned());
    fx.follow.follow("chat-b").await;
    let doc = fx.store.get("ws-1").await.unwrap();
    let names: Vec<&str> = doc.pages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["Page 1", "Pricing table"]);
    assert_eq!(doc.pages[1].named_for.as_deref(), Some("chat-b"));
    assert_eq!(
        *fx.broadcasts.lock().unwrap(),
        vec![DesignCanvasUpdated {
            workspace_id: "ws-1".to_owned(),
            chat_id: "chat-b".to_owned(),
            revision: doc.revision,
            aiden_turn: None,
            step: None,
        }],
    );
}

/// ts: a page the person renamed no longer follows
#[tokio::test]
async fn page_person_renamed_no_longer_follows() {
    let fx = setup(Some(|doc| rename_page(&with_chat_page(doc), "page-b", "Mine"))).await;
    let before = fx.store.get("ws-1").await.unwrap().revision;
    fx.titles.lock().unwrap().insert("chat-b".to_owned(), "Pricing table".to_owned());
    fx.follow.follow("chat-b").await;
    let doc = fx.store.get("ws-1").await.unwrap();
    assert_eq!(doc.pages[1].name, "Mine");
    assert_eq!(doc.revision, before);
    assert!(fx.broadcasts.lock().unwrap().is_empty());
}

/// ts: a rename of a chat with no page made for it writes nothing
#[tokio::test]
async fn rename_of_chat_with_no_page_writes_nothing() {
    let fx = setup(Some(with_chat_page)).await;
    let before = fx.store.get("ws-1").await.unwrap().revision;
    fx.titles.lock().unwrap().insert("chat-a".to_owned(), "Northwind landing".to_owned());
    fx.follow.follow("chat-a").await;
    assert_eq!(fx.store.get("ws-1").await.unwrap().revision, before);
    assert!(fx.broadcasts.lock().unwrap().is_empty());
}

/// ts: a title another page already has gets a number
#[tokio::test]
async fn title_another_page_already_has_gets_a_number() {
    let fx = setup(Some(with_chat_page)).await;
    fx.titles.lock().unwrap().insert("chat-b".to_owned(), "page 1".to_owned());
    fx.follow.follow("chat-b").await;
    let names: Vec<String> = fx.store.get("ws-1").await.unwrap().pages.into_iter().map(|p| p.name).collect();
    assert_eq!(names, vec!["Page 1", "page 1 2"]);
}

struct SpyUpdateStore {
    inner: Arc<DesignCanvasStore>,
    written: Arc<Mutex<Vec<String>>>,
}

impl ChatCanvasesStoreBackend for SpyUpdateStore {
    fn get<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, Result<DesignCanvas, DesignCanvasStoreError>> {
        Box::pin(self.inner.get(workspace_id))
    }

    fn save<'a>(
        &'a self,
        workspace_id: &'a str,
        doc: &'a DesignCanvas,
        base_revision: u64,
        options: SaveOptions<'a>,
    ) -> BoxFuture<'a, Result<DesignCanvasSaveResult, DesignCanvasStoreError>> {
        Box::pin(self.inner.save(workspace_id, doc, base_revision, options))
    }

    fn update<'a>(
        &'a self,
        workspace_id: &'a str,
        mutate: Box<dyn FnOnce(DesignCanvas) -> Result<DesignCanvas, DesignCanvasStoreError> + Send + 'a>,
        options: UpdateOptions<'a>,
    ) -> BoxFuture<'a, Result<DesignCanvas, DesignCanvasStoreError>> {
        Box::pin(self.inner.update_try(workspace_id, mutate, options))
    }

    fn update_if_v3<'a>(
        &'a self,
        workspace_id: &'a str,
        mutate: Box<dyn FnOnce(DesignCanvas) -> Result<DesignCanvas, DesignCanvasStoreError> + Send + 'a>,
        options: UpdateOptions<'a>,
    ) -> BoxFuture<'a, Result<Option<DesignCanvas>, DesignCanvasStoreError>> {
        let written = Arc::clone(&self.written);
        Box::pin(async move {
            let doc = self.inner.update_if_v3_try(workspace_id, mutate, options).await?;
            if let Some(ref d) = doc {
                written.lock().unwrap().push(d.pages[1].name.clone());
            }
            Ok(doc)
        })
    }

    fn named_chats(&self, workspace_id: &str) -> Option<HashSet<String>> {
        self.inner.named_chats(workspace_id)
    }
}

/// ts: two quick renames and an entry running at once end on the newest title
#[tokio::test]
async fn two_quick_renames_coalesce_and_end_on_newest_title() {
    let fx = setup(Some(with_chat_page)).await;
    let written = Arc::new(Mutex::new(Vec::new()));
    let spy_store = Arc::new(SpyUpdateStore { inner: Arc::clone(&fx.store), written: Arc::clone(&written) });
    let gate = Arc::new(Notify::new());
    let gate_entered = Arc::new(Notify::new());
    let reads = Arc::new(AtomicUsize::new(0));

    let t_c = Arc::clone(&fx.titles);
    let r_c = Arc::clone(&reads);
    let g_c = Arc::clone(&gate);
    let ge_c = Arc::clone(&gate_entered);
    let follower = create_design_title_follow(DesignTitleFollowDeps {
        canvases: Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
            store: spy_store,
            workspace_id_of: Arc::new(|_| Box::pin(async { Some("ws-1".to_owned()) })),
            workspace_exists: None,
            chat_is_live: None,
        })),
        title_of: Arc::new(move |cid| {
            let t_c = Arc::clone(&t_c);
            let r_c = Arc::clone(&r_c);
            let g_c = Arc::clone(&g_c);
            let ge_c = Arc::clone(&ge_c);
            Box::pin(async move {
                let title = t_c.lock().unwrap().get(&cid).cloned();
                if r_c.fetch_add(1, Ordering::SeqCst) == 0 {
                    ge_c.notify_one();
                    g_c.notified().await;
                }
                title
            })
        }),
        broadcast: Arc::new(|_| {}),
        on_error: None,
    });

    fx.titles.lock().unwrap().insert("chat-b".to_owned(), "First title".to_owned());
    let f1 = follower.clone();
    let first = tokio::spawn(async move { f1.follow("chat-b").await });
    gate_entered.notified().await;

    fx.titles.lock().unwrap().insert("chat-b".to_owned(), "Second title".to_owned());
    let f2 = follower.clone();
    let second = tokio::spawn(async move { f2.follow("chat-b").await });
    tokio::task::yield_now().await;

    fx.titles.lock().unwrap().insert("chat-b".to_owned(), "Newest title".to_owned());
    let f3 = follower.clone();
    let third = tokio::spawn(async move { f3.follow("chat-b").await });
    tokio::task::yield_now().await;

    gate.notify_one();
    let _ = tokio::join!(first, second, third);

    assert_eq!(fx.store.get("ws-1").await.unwrap().pages[1].name, "Newest title");
    assert_eq!(*written.lock().unwrap(), vec!["First title", "Newest title"]);
    assert_eq!(reads.load(Ordering::SeqCst), 2);
}

/// ts: a follow after the workspace record was removed writes nothing and logs nothing
#[tokio::test]
async fn follow_after_workspace_record_removed_writes_and_logs_nothing() {
    let fx = setup(Some(with_chat_page)).await;
    fx.workspaces.lock().unwrap().remove("ws-1");
    let before = fx.store.get("ws-1").await.unwrap();
    fx.titles.lock().unwrap().insert("chat-b".to_owned(), "Pricing table".to_owned());
    fx.follow.follow("chat-b").await;
    assert_eq!(fx.store.get("ws-1").await.unwrap(), before);
    assert!(fx.broadcasts.lock().unwrap().is_empty());
    assert!(fx.errors.lock().unwrap().is_empty());
}

/// ts: a follow of a chat that is gone writes nothing
#[tokio::test]
async fn follow_of_gone_chat_writes_nothing() {
    let fx = setup(Some(with_chat_page)).await;
    let before = fx.store.get("ws-1").await.unwrap().revision;
    fx.follow.follow("chat-b").await;
    assert_eq!(fx.store.get("ws-1").await.unwrap().revision, before);
    assert!(fx.broadcasts.lock().unwrap().is_empty());
    assert!(fx.errors.lock().unwrap().is_empty());
}

struct CountingStore {
    inner: Arc<DesignCanvasStore>,
    reads: Arc<AtomicUsize>,
}

impl ChatCanvasesStoreBackend for CountingStore {
    fn get<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, Result<DesignCanvas, DesignCanvasStoreError>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Box::pin(self.inner.get(workspace_id))
    }

    fn save<'a>(
        &'a self,
        workspace_id: &'a str,
        doc: &'a DesignCanvas,
        base_revision: u64,
        options: SaveOptions<'a>,
    ) -> BoxFuture<'a, Result<DesignCanvasSaveResult, DesignCanvasStoreError>> {
        Box::pin(self.inner.save(workspace_id, doc, base_revision, options))
    }

    fn update<'a>(
        &'a self,
        workspace_id: &'a str,
        mutate: Box<dyn FnOnce(DesignCanvas) -> Result<DesignCanvas, DesignCanvasStoreError> + Send + 'a>,
        options: UpdateOptions<'a>,
    ) -> BoxFuture<'a, Result<DesignCanvas, DesignCanvasStoreError>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Box::pin(self.inner.update_try(workspace_id, mutate, options))
    }

    fn update_if_v3<'a>(
        &'a self,
        workspace_id: &'a str,
        mutate: Box<dyn FnOnce(DesignCanvas) -> Result<DesignCanvas, DesignCanvasStoreError> + Send + 'a>,
        options: UpdateOptions<'a>,
    ) -> BoxFuture<'a, Result<Option<DesignCanvas>, DesignCanvasStoreError>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Box::pin(self.inner.update_if_v3_try(workspace_id, mutate, options))
    }

    fn named_chats(&self, workspace_id: &str) -> Option<HashSet<String>> {
        self.inner.named_chats(workspace_id)
    }
}

/// ts: once the canvas is known, a title change of a chat with no page made for it reads no canvas, and a page made for it later still follows
#[tokio::test]
async fn once_canvas_known_unnamed_chat_reads_no_canvas_until_page_made() {
    let fx = setup(Some(with_chat_page)).await;
    let fresh = Arc::new(DesignCanvasStore::for_root(&fx.root));
    let reads = Arc::new(AtomicUsize::new(0));
    let counted = Arc::new(CountingStore { inner: Arc::clone(&fresh), reads: Arc::clone(&reads) });
    let t_c = Arc::clone(&fx.titles);
    let follow = create_design_title_follow(DesignTitleFollowDeps {
        canvases: Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
            store: counted,
            workspace_id_of: Arc::new(|_| Box::pin(async { Some("ws-1".to_owned()) })),
            workspace_exists: None,
            chat_is_live: None,
        })),
        title_of: Arc::new(move |cid| {
            let t_c = Arc::clone(&t_c);
            Box::pin(async move { t_c.lock().unwrap().get(&cid).cloned() })
        }),
        broadcast: Arc::new(|_| {}),
        on_error: None,
    });

    fx.titles.lock().unwrap().insert("chat-a".to_owned(), "Northwind landing".to_owned());
    follow.follow("chat-a").await;
    assert_eq!(reads.load(Ordering::SeqCst), 1, "one read learns which chats have pages made for them");
    follow.follow("chat-a").await;
    assert_eq!(reads.load(Ordering::SeqCst), 1, "a chat with no page made for it reads nothing");

    fresh
        .update(
            "ws-1",
            |doc| add_chat_page(&doc, "chat-a", "New chat", "page-a", Some("page-1"), None).unwrap(),
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    follow.follow("chat-a").await;
    let doc = fresh.get("ws-1").await.unwrap();
    assert_eq!(doc.pages.iter().find(|p| p.id == "page-a").map(|p| p.name.as_str()), Some("Northwind landing"));
}

/// ts: title-follow against a pre-v3 store leaves legacy files untouched without migrating
#[tokio::test]
async fn title_follow_against_pre_v3_store_leaves_legacy_files_untouched() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("design-canvases");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("chat-a.json"), r#"{"version":2,"frames":[]}"#).unwrap();

    let store = Arc::new(DesignCanvasStore::for_root(&root));
    let broadcasts: Arc<Mutex<Vec<DesignCanvasUpdated>>> = Arc::new(Mutex::new(Vec::new()));
    let b_c = Arc::clone(&broadcasts);
    let follow = create_design_title_follow(DesignTitleFollowDeps {
        canvases: Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
            store,
            workspace_id_of: Arc::new(|_| Box::pin(async { Some("ws-1".to_owned()) })),
            workspace_exists: None,
            chat_is_live: None,
        })),
        title_of: Arc::new(|_| Box::pin(async { Some("Renamed".to_owned()) })),
        broadcast: Arc::new(move |u| b_c.lock().unwrap().push(u)),
        on_error: None,
    });
    follow.follow("chat-a").await;
    let names: Vec<String> =
        std::fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names, vec!["chat-a.json"]);
    assert!(!parent.path().join("design-canvases-v2-backup").exists());
    assert!(broadcasts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn title_follow_does_not_hang_when_driver_is_dropped_or_new_follow_races_waiter() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::sync::Notify;

    let gate = Arc::new(Notify::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let gate_c = Arc::clone(&gate);
    let calls_c = Arc::clone(&calls);

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(DesignCanvasStore::for_root(dir.path().join("canvases")));
    let canvases = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
        store,
        workspace_id_of: Arc::new(|_| Box::pin(async { Some("ws-1".to_owned()) })),
        workspace_exists: None,
        chat_is_live: None,
    }));
    let svc = create_design_title_follow(DesignTitleFollowDeps {
        canvases,
        title_of: Arc::new(move |_| {
            let g = Arc::clone(&gate_c);
            let n = calls_c.fetch_add(1, Ordering::AcqRel) + 1;
            Box::pin(async move {
                if n == 1 || n == 3 {
                    g.notified().await;
                }
                Some(format!("Title {n}"))
            })
        }),
        broadcast: Arc::new(|_| {}),
        on_error: None,
    });

    // Case 1: Drop the first (driving) future while a waiter is queued behind it.
    let driver = tokio::time::timeout(Duration::from_millis(10), svc.follow("chat-1")).await;
    assert!(driver.is_err(), "driver blocked on gate and was dropped");

    let svc_waiter = svc.clone();
    let waiter = tokio::spawn(async move { svc_waiter.follow("chat-1").await });
    tokio::task::yield_now().await;

    // Release pass 1 -> pass 1 finishes, pass 2 runs and finishes -> waiter must complete promptly!
    gate.notify_waiters();
    tokio::time::timeout(Duration::from_secs(2), waiter).await.expect("waiter hung after dropped driver").unwrap();

    // Case 2: Start pass 3 (blocked on gate), queue pass 4 waiter, finish pass 3 & 4, and
    // immediately start pass 5 before pass 4's waiter is polled again.
    let svc_p3 = svc.clone();
    let p3 = tokio::spawn(async move { svc_p3.follow("chat-1").await });
    tokio::task::yield_now().await;
    let svc_p4 = svc.clone();
    let p4 = tokio::spawn(async move { svc_p4.follow("chat-1").await });
    tokio::task::yield_now().await;

    gate.notify_waiters();
    tokio::time::timeout(Duration::from_secs(2), p3).await.expect("p3 hung").unwrap();
    // Immediately start another follow while p4 might still be waking up.
    let svc_p5 = svc.clone();
    let p5 = tokio::spawn(async move { svc_p5.follow("chat-1").await });
    tokio::time::timeout(Duration::from_secs(2), p4).await.expect("p4 waiter hung behind new follow").unwrap();
    gate.notify_waiters();
    tokio::time::timeout(Duration::from_secs(2), p5).await.expect("p5 hung").unwrap();
}
