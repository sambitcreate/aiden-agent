//! port-of: main/services/design-canvas/mock-home.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::canvas_store::store::ChatCanvasesStoreBackend;
use aiden_design_canvas::canvas_store::views::{DesignCanvasViewsOptions, DesignTurnPagesOptions};
use aiden_design_canvas::canvas_tools::mock_home::{
    MockHomeFocusRequest, MockHomeInput, MockHomeOutcome, place_mock_home,
};
use aiden_design_canvas::canvas_tools::runtime_support::{
    ChatUpdateOptions, DesignCanvasStore, DesignCanvasUpdated, DesignCanvasViews, DesignChatCanvases,
    DesignChatCanvasesOptions, DesignTurnPages, SaveOptions, WorkspaceIdOfFn, design_turn_pages,
};
use aiden_design_core::app_frame::AppViewport as DesignAppViewport;
use aiden_design_core::schema::{DesignAuthor, DesignCanvas, DesignFrame, DesignFrameKind, DesignPage, app_route_key};
use tempfile::tempdir;

struct Harness {
    workspace_store: Arc<DesignCanvasStore>,
    store: Arc<DesignChatCanvases>,
    views: DesignCanvasViews,
    focused: Arc<Mutex<Vec<(String, Vec<String>)>>>,
    added: Arc<Mutex<Vec<i64>>>,
    broadcasts: Arc<Mutex<Vec<DesignCanvasUpdated>>>,
    next: Arc<AtomicUsize>,
    design_mode: Arc<AtomicBool>,
}

impl Harness {
    fn new(base: &std::path::Path) -> Self {
        let workspace_store = Arc::new(DesignCanvasStore::for_root(base.join("canvases")));
        let resolver: WorkspaceIdOfFn = Arc::new(|_| Box::pin(async { Some("ws-1".to_owned()) }));
        let store = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
            store: Arc::clone(&workspace_store) as Arc<dyn ChatCanvasesStoreBackend>,
            workspace_id_of: resolver,
            workspace_exists: None,
            chat_is_live: None,
        }));
        Self {
            workspace_store,
            store,
            views: DesignCanvasViews::new(DesignCanvasViewsOptions::default()),
            focused: Arc::new(Mutex::new(Vec::new())),
            added: Arc::new(Mutex::new(Vec::new())),
            broadcasts: Arc::new(Mutex::new(Vec::new())),
            next: Arc::new(AtomicUsize::new(0)),
            design_mode: Arc::new(AtomicBool::new(true)),
        }
    }

    fn pages(&self, page_id: Option<&str>) -> DesignTurnPages {
        let msg = page_id.map(|pid| aiden_design_core::canvas_summary::DesignViewState {
            selection: Vec::new(),
            view_size: None,
            page_id: Some(pid.to_owned()),
        });
        design_turn_pages(DesignTurnPagesOptions {
            chat_id: "chat-1".to_owned(),
            views: Some(self.views.clone()),
            message: msg,
            prefer_kept_view: false,
        })
    }

    async fn place(&self, page_id: Option<&str>) -> MockHomeOutcome {
        let pages = self.pages(page_id);
        let input = MockHomeInput { chat_id: "chat-1", workspace_id: "ws-1", app_root: "design-app", pages: &pages };
        let dm = Arc::clone(&self.design_mode);
        let b = Arc::clone(&self.broadcasts);
        let n = Arc::clone(&self.next);
        let f = Arc::clone(&self.focused);
        let a = Arc::clone(&self.added);
        place_mock_home(
            &input,
            &self.store,
            move |_: &str| {
                let d = Arc::clone(&dm);
                async move { d.load(Ordering::SeqCst) }
            },
            Arc::new(move |u| b.lock().unwrap().push(u)),
            Arc::new(move || format!("id-{}", n.fetch_add(1, Ordering::SeqCst) + 1)),
            &move |req: MockHomeFocusRequest| f.lock().unwrap().push((req.page_id, req.frame_ids)),
            &move |w| a.lock().unwrap().push(w),
            None,
        )
        .await
    }
}

fn home_frames(doc: &DesignCanvas) -> Vec<&DesignFrame> {
    doc.frames
        .iter()
        .filter(|f| {
            f.kind == DesignFrameKind::App
                && f.app_root.as_deref() == Some("design-app")
                && f.route.as_deref() == Some("/")
        })
        .collect()
}

fn note(id: &str, page_id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Note, "Note", page_id);
    f.text = Some("hi".to_owned());
    f.w = 200.0;
    f.h = 120.0;
    f.created_by = DesignAuthor::Person;
    f
}

/// ts: / lands on a page that already has notes and frames, beside them, and is reported once
#[tokio::test]
async fn home_lands_beside_existing_notes_and_is_reported_once() {
    let dir = tempdir().unwrap();
    let h = Harness::new(dir.path());
    h.store
        .update(
            "chat-1",
            |mut next| {
                next.pages.push(DesignPage { id: "p2".to_owned(), name: "Two".to_owned(), named_for: None });
                next.frames = vec![note("n1", "p2"), note("n2", "page-1")];
                next
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();

    assert_eq!(h.place(Some("p2")).await, MockHomeOutcome::Placed);
    let doc = h.workspace_store.get("ws-1").await.unwrap();
    let homes = home_frames(&doc);
    assert_eq!(homes.len(), 1);
    let home = homes[0];
    assert_eq!(home.page_id, "p2");
    assert_eq!(doc.frames.len(), 3);
    let note_frame = doc.frames.iter().find(|f| f.id == "n1").unwrap();
    assert!(home.x >= note_frame.x + note_frame.w || home.y >= note_frame.y + note_frame.h);
    assert_eq!(*h.added.lock().unwrap(), vec![1280]);
    assert_eq!(*h.focused.lock().unwrap(), vec![("p2".to_owned(), vec![home.id.clone()])]);
    assert!(!h.broadcasts.lock().unwrap().is_empty());
}

/// ts: an existing / frame is focused, not duplicated, and not reported
#[tokio::test]
async fn existing_home_frame_focused_not_duplicated_not_reported() {
    let dir = tempdir().unwrap();
    let h = Harness::new(dir.path());
    assert_eq!(h.place(None).await, MockHomeOutcome::Placed);
    h.added.lock().unwrap().clear();
    h.focused.lock().unwrap().clear();

    assert_eq!(h.place(None).await, MockHomeOutcome::Already);
    let doc = h.workspace_store.get("ws-1").await.unwrap();
    let homes = home_frames(&doc);
    assert_eq!(homes.len(), 1);
    assert!(h.added.lock().unwrap().is_empty());
    assert_eq!(*h.focused.lock().unwrap(), vec![(homes[0].page_id.clone(), vec![homes[0].id.clone()])]);
}

/// ts: a chat that left design mode before the write places nothing
#[tokio::test]
async fn chat_that_left_design_mode_places_nothing() {
    let dir = tempdir().unwrap();
    let h = Harness::new(dir.path());
    h.design_mode.store(false, Ordering::SeqCst);
    assert_eq!(h.place(None).await, MockHomeOutcome::Refused);
    assert!(home_frames(&h.workspace_store.get("ws-1").await.unwrap()).is_empty());
    assert!(h.added.lock().unwrap().is_empty());
    assert!(h.focused.lock().unwrap().is_empty());

    // Leaving while the placement waits on the canvas: the save's own check refuses it.
    let asks = Arc::new(AtomicUsize::new(0));
    let pages = h.pages(None);
    let input = MockHomeInput { chat_id: "chat-1", workspace_id: "ws-1", app_root: "design-app", pages: &pages };
    let b = Arc::clone(&h.broadcasts);
    let n = Arc::clone(&h.next);
    let f = Arc::clone(&h.focused);
    let a = Arc::clone(&h.added);
    let outcome = place_mock_home(
        &input,
        &h.store,
        move |_: &str| {
            let asks_c = Arc::clone(&asks);
            async move { asks_c.fetch_add(1, Ordering::SeqCst) == 0 }
        },
        Arc::new(move |u| b.lock().unwrap().push(u)),
        Arc::new(move || format!("id-{}", n.fetch_add(1, Ordering::SeqCst) + 1)),
        &move |req: MockHomeFocusRequest| f.lock().unwrap().push((req.page_id, req.frame_ids)),
        &move |w| a.lock().unwrap().push(w),
        None,
    )
    .await;
    assert_eq!(outcome, MockHomeOutcome::Refused);
    assert!(home_frames(&h.workspace_store.get("ws-1").await.unwrap()).is_empty());
    assert!(h.added.lock().unwrap().is_empty());
}

/// ts: a new design app's / lands even where an earlier design-app's / was taken off the canvas
#[tokio::test]
async fn new_design_app_home_lands_even_after_earlier_removed() {
    let dir = tempdir().unwrap();
    let h = Harness::new(dir.path());
    let app_frame = |id: &str, route: &str| {
        let mut f = DesignFrame::new(id, DesignFrameKind::App, route, "page-1");
        f.app_root = Some("design-app".to_owned());
        f.route = Some(route.to_owned());
        f.viewport = Some(DesignAppViewport { width: 1280, height: 800 });
        f.scale = Some(0.5);
        f.w = 640.0;
        f.h = 418.0;
        f.created_by = DesignAuthor::Aiden;
        f
    };
    h.store
        .update(
            "chat-1",
            move |mut next| {
                next.frames = vec![app_frame("old-home", "/"), app_frame("old-settings", "/settings")];
                next
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();

    let placed = h.workspace_store.get("ws-1").await.unwrap();
    let mut cleared = placed.clone();
    cleared.frames.clear();
    h.workspace_store.save("ws-1", &cleared, placed.revision, SaveOptions::default()).await.unwrap();
    assert_eq!(
        h.workspace_store.get("ws-1").await.unwrap().removed_app_routes,
        Some(vec![app_route_key("design-app", "/"), app_route_key("design-app", "/settings")])
    );

    assert_eq!(h.place(None).await, MockHomeOutcome::Placed);
    let doc = h.workspace_store.get("ws-1").await.unwrap();
    assert_eq!(home_frames(&doc).len(), 1);
    assert_eq!(doc.removed_app_routes, Some(vec![app_route_key("design-app", "/settings")]));
    assert_eq!(*h.added.lock().unwrap(), vec![1280]);
}
