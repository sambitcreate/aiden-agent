//! port-of: main/services/design-canvas/cleanup.test.ts

use std::sync::{Arc, Mutex};

use aiden_chats::application::design::{DesignChatCleanup, DesignChatCleanupScope};
use aiden_design_canvas::canvas_store::{
    BoxFuture, CleanupStoreBackend, CleanupViewsBackend, DesignCanvasStore, DesignCanvasUpdated, DesignChatCleanupDeps,
    DesignWorkspaceCleanupDeps, StylesWatchCleanup, WorkspaceAppsCleanup, WorkspaceCleanupStoreBackend,
    WorkspaceCleanupViewsBackend, create_design_chat_cleanup, create_design_workspace_cleanup,
};
use aiden_design_core::schema::{DesignCanvas, empty_design_canvas};
use pretty_assertions::assert_eq;

struct EmptyNoopStore;
impl CleanupStoreBackend for EmptyNoopStore {
    fn update_for_cleanup<'a>(
        &'a self,
        _workspace_id: &'a str,
        mutate: Box<dyn FnOnce(DesignCanvas) -> Option<DesignCanvas> + Send + 'a>,
    ) -> BoxFuture<'a, Result<Option<DesignCanvas>, String>> {
        Box::pin(async move {
            if mutate(empty_design_canvas()).is_some() {
                return Err("an empty canvas has nothing of the chat's, so the updater refuses before this".to_owned());
            }
            Ok(None)
        })
    }
}

struct RecordingViews {
    forgotten: Arc<Mutex<Vec<(String, String)>>>,
}
impl CleanupViewsBackend for RecordingViews {
    fn forget<'a>(&'a self, chat_id: &'a str, workspace_id: &'a str) -> BoxFuture<'a, Result<(), String>> {
        let forgotten = Arc::clone(&self.forgotten);
        let c = chat_id.to_owned();
        let w = workspace_id.to_owned();
        Box::pin(async move {
            forgotten.lock().unwrap().push((c, w));
            Ok(())
        })
    }
}

struct RecordingStylesWatch {
    cleared: Arc<Mutex<Vec<String>>>,
}
impl StylesWatchCleanup for RecordingStylesWatch {
    fn clear_chat(&self, chat_id: &str) {
        self.cleared.lock().unwrap().push(chat_id.to_owned());
    }
}

/// ts: forgetChat for a move clears the chat's style watches
#[tokio::test]
async fn forget_chat_for_move_clears_style_watches() {
    let cleared = Arc::new(Mutex::new(Vec::new()));
    let forgotten = Arc::new(Mutex::new(Vec::new()));
    let cleanup = create_design_chat_cleanup(DesignChatCleanupDeps {
        store: Arc::new(EmptyNoopStore),
        views: Arc::new(RecordingViews { forgotten: Arc::clone(&forgotten) }),
        broadcast: None,
        styles_watch: Some(Arc::new(RecordingStylesWatch { cleared: Arc::clone(&cleared) })),
    });
    // Exercise both async method and synchronous aiden_chats::application::design::DesignChatCleanup port!
    cleanup.forget_chat("chat-1", "workspace-1", DesignChatCleanupScope::Move).unwrap();
    assert_eq!(*cleared.lock().unwrap(), vec!["chat-1"]);
    assert_eq!(*forgotten.lock().unwrap(), vec![("chat-1".to_owned(), "workspace-1".to_owned())]);
}

/// ts: forgetChat without a stylesWatch dependency still forgets the view
#[tokio::test]
async fn forget_chat_without_styles_watch_still_forgets_view() {
    let forgotten = Arc::new(Mutex::new(Vec::new()));
    let cleanup = create_design_chat_cleanup(DesignChatCleanupDeps {
        store: Arc::new(EmptyNoopStore),
        views: Arc::new(RecordingViews { forgotten: Arc::clone(&forgotten) }),
        broadcast: None,
        styles_watch: None,
    });
    cleanup.forget_chat_async("chat-1", "workspace-1", DesignChatCleanupScope::All).await.unwrap();
    assert_eq!(*forgotten.lock().unwrap(), vec![("chat-1".to_owned(), "workspace-1".to_owned())]);
}

struct RecordingEventStore(Arc<Mutex<Vec<String>>>);
impl WorkspaceCleanupStoreBackend for RecordingEventStore {
    fn delete<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, Result<(), String>> {
        let ev = Arc::clone(&self.0);
        let ws = workspace_id.to_owned();
        Box::pin(async move {
            ev.lock().unwrap().push(format!("delete:{ws}"));
            Ok(())
        })
    }
}

struct RecordingEventViews(Arc<Mutex<Vec<String>>>);
impl WorkspaceCleanupViewsBackend for RecordingEventViews {
    fn remove_workspace<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, Result<(), String>> {
        let ev = Arc::clone(&self.0);
        let ws = workspace_id.to_owned();
        Box::pin(async move {
            ev.lock().unwrap().push(format!("views:{ws}"));
            Ok(())
        })
    }
}

struct RecordingEventApps(Arc<Mutex<Vec<String>>>);
impl WorkspaceAppsCleanup for RecordingEventApps {
    fn forget_workspace<'a>(
        &'a self,
        workspace_id: &'a str,
        _folder_path: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), String>> {
        let ev = Arc::clone(&self.0);
        let ws = workspace_id.to_owned();
        Box::pin(async move {
            ev.lock().unwrap().push(format!("apps:{ws}"));
            Ok(())
        })
    }
}

/// ts: forgetWorkspaceApps stops workspace apps without deleting the canvas or views
#[tokio::test]
async fn forget_workspace_apps_stops_apps_without_deleting_canvas_or_views() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let cleanup = create_design_workspace_cleanup(DesignWorkspaceCleanupDeps {
        store: Arc::new(RecordingEventStore(Arc::clone(&events))),
        views: Arc::new(RecordingEventViews(Arc::clone(&events))),
        apps: Some(Arc::new(RecordingEventApps(Arc::clone(&events)))),
    });
    cleanup.forget_workspace_apps("workspace-1", None).await.unwrap();
    assert_eq!(*events.lock().unwrap(), vec!["apps:workspace-1"]);
}

/// ts: forgetChat against a pre-v3 store leaves legacy files untouched without migrating
#[tokio::test]
async fn forget_chat_against_pre_v3_store_leaves_legacy_files_untouched() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("design-canvases");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("chat-1.json"), r#"{"version":2,"frames":[]}"#).unwrap();

    let store = Arc::new(DesignCanvasStore::for_root(&root));
    let forgotten = Arc::new(Mutex::new(Vec::new()));
    let broadcast: Arc<Mutex<Vec<DesignCanvasUpdated>>> = Arc::new(Mutex::new(Vec::new()));
    let broadcast_c = Arc::clone(&broadcast);
    let cleanup = create_design_chat_cleanup(DesignChatCleanupDeps {
        store,
        views: Arc::new(RecordingViews { forgotten: Arc::clone(&forgotten) }),
        broadcast: Some(Arc::new(move |u| broadcast_c.lock().unwrap().push(u))),
        styles_watch: None,
    });
    cleanup.forget_chat_async("chat-1", "workspace-1", DesignChatCleanupScope::All).await.unwrap();

    let names: Vec<String> =
        std::fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names, vec!["chat-1.json"]);
    assert!(!parent.path().join("design-canvases-v2-backup").exists());
    assert!(broadcast.lock().unwrap().is_empty());
    assert_eq!(*forgotten.lock().unwrap(), vec![("chat-1".to_owned(), "workspace-1".to_owned())]);
}

#[tokio::test]
async fn workspace_cleanup_runs_app_stop_and_delete_concurrently() {
    use aiden_design_canvas::canvas_store::{
        DesignWorkspaceCleanupDeps, WorkspaceAppsCleanup, WorkspaceCleanupStoreBackend, WorkspaceCleanupViewsBackend,
        create_design_workspace_cleanup,
    };
    use std::time::Duration;
    use tokio::sync::Notify;

    struct BarrierApps {
        deleted_signal: Arc<Notify>,
    }
    impl WorkspaceAppsCleanup for BarrierApps {
        fn forget_workspace<'a>(
            &'a self,
            _workspace_id: &'a str,
            _folder_path: Option<&'a str>,
        ) -> aiden_design_canvas::canvas_store::BoxFuture<'a, Result<(), String>> {
            let sig = Arc::clone(&self.deleted_signal);
            Box::pin(async move {
                // Only finishes once store.delete has run — would deadlock if run sequentially!
                sig.notified().await;
                Ok(())
            })
        }
    }

    struct SignalingStore {
        deleted_signal: Arc<Notify>,
    }
    impl WorkspaceCleanupStoreBackend for SignalingStore {
        fn delete<'a>(
            &'a self,
            _workspace_id: &'a str,
        ) -> aiden_design_canvas::canvas_store::BoxFuture<'a, Result<(), String>> {
            let sig = Arc::clone(&self.deleted_signal);
            Box::pin(async move {
                tokio::task::yield_now().await;
                sig.notify_waiters();
                Ok(())
            })
        }
    }

    struct NoopViews;
    impl WorkspaceCleanupViewsBackend for NoopViews {
        fn remove_workspace<'a>(
            &'a self,
            _workspace_id: &'a str,
        ) -> aiden_design_canvas::canvas_store::BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
    }

    let sig = Arc::new(Notify::new());
    let svc = create_design_workspace_cleanup(DesignWorkspaceCleanupDeps {
        store: Arc::new(SignalingStore { deleted_signal: Arc::clone(&sig) }),
        views: Arc::new(NoopViews),
        apps: Some(Arc::new(BarrierApps { deleted_signal: sig })),
    });
    tokio::time::timeout(Duration::from_secs(2), svc.remove_workspace("ws-1", None))
        .await
        .expect("remove_workspace deadlocked instead of running apps stop and delete concurrently")
        .unwrap();
}
