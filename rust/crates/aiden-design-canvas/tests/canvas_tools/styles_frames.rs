//! port-of: main/services/design-canvas/styles-frames.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_design_canvas::canvas_store::views::DesignTurnPagesOptions;
use aiden_design_canvas::canvas_tools::runtime_support::{
    ChatUpdateOptions, DesignCanvasStore, DesignCanvasUpdated, DesignChatCanvases, DesignChatCanvasesOptions,
    WorkspaceIdOfFn, design_turn_pages,
};
use aiden_design_canvas::canvas_tools::styles_frames::{
    DraftedStylesFocus, DraftedStylesOutcome, PlaceStylesInput, PlaceStylesResult, place_drafted_styles_frame,
    place_styles_frame,
};
use aiden_design_core::canvas_summary::CanvasView;
use aiden_design_core::design_app::{DesignAppCandidate, DesignAppsSnapshot, DesignAppsTarget};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignFrame, DesignFrameKind, DesignPage, empty_design_canvas,
};
use tempfile::tempdir;
use tokio::sync::oneshot;

const TEST_VIEW: CanvasView = CanvasView { x: 0, y: 0, w: 2000, h: 1600 };

fn make_new_id() -> impl Fn() -> String + Send + Sync {
    let next = AtomicUsize::new(0);
    move || format!("s{}", next.fetch_add(1, Ordering::SeqCst) + 1)
}

fn two_pages(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.pages = vec![
        DesignPage { id: "page-1".to_owned(), name: "One".to_owned(), named_for: None },
        DesignPage { id: "page-2".to_owned(), name: "Two".to_owned(), named_for: None },
    ];
    doc.frames = frames;
    doc
}

fn place(
    doc: &DesignCanvas,
    app_root: &str,
    page_id: &str,
    created_by: DesignAuthor,
    new_id: &(dyn Fn() -> String + Send + Sync),
) -> (DesignCanvas, PlaceStylesResult) {
    let title = format!("Styles of {app_root}");
    place_styles_frame(
        doc,
        &PlaceStylesInput { app_root, title: &title, page_id, created_by, view: TEST_VIEW, box_override: None },
        new_id,
    )
}

/// ts: places a 960 × 720 frame on the page beside the view
#[test]
fn places_960_by_720_frame_beside_view() {
    let mut note = DesignFrame::new("n", DesignFrameKind::Note, "n", "page-1");
    note.text = Some(String::new());
    note.x = 100.0;
    note.y = 100.0;
    note.w = 240.0;
    note.h = 160.0;
    note.created_by = DesignAuthor::Person;

    let ids = make_new_id();
    let (doc, result) = place(&two_pages(vec![note.clone()]), "apps/web", "page-1", DesignAuthor::Aiden, &ids);
    let PlaceStylesResult::Placed { id, page_id } = result else {
        panic!("expected Placed, got {result:?}");
    };
    assert_eq!(page_id, "page-1");
    let frame = doc.frames.iter().find(|f| f.id == id).unwrap();
    assert_eq!(frame.kind, DesignFrameKind::Styles);
    assert_eq!(frame.title, "Styles of apps/web");
    assert_eq!(frame.app_root.as_deref(), Some("apps/web"));
    assert_eq!((frame.w, frame.h), (960.0, 720.0));
    assert_eq!(frame.created_by, DesignAuthor::Aiden);
    assert_eq!(frame.page_id, "page-1");
    assert_eq!((frame.x, frame.y), (note.x + note.w + 64.0, note.y));
}

/// ts: a second for the same app root on that page is already
#[test]
fn second_for_same_app_root_on_page_is_already() {
    let ids = make_new_id();
    let (doc1, res1) = place(&two_pages(vec![]), "apps/web", "page-1", DesignAuthor::Person, &ids);
    let PlaceStylesResult::Placed { id, .. } = res1 else {
        panic!("expected Placed");
    };
    let (doc2, res2) = place(&doc1, "apps/web", "page-1", DesignAuthor::Person, &ids);
    assert_eq!(res2, PlaceStylesResult::Already { id, page_id: "page-1".to_owned() });
    assert_eq!(doc2, doc1);
}

/// ts: another app root, or another page, places a new one
#[test]
fn another_app_root_or_page_places_new_one() {
    let ids = make_new_id();
    let (doc1, _) = place(&two_pages(vec![]), "apps/web", "page-1", DesignAuthor::Person, &ids);
    let (doc2, res_admin) = place(&doc1, "apps/admin", "page-1", DesignAuthor::Person, &ids);
    let (doc3, res_elsewhere) = place(&doc2, "apps/web", "page-2", DesignAuthor::Person, &ids);
    assert!(matches!(res_admin, PlaceStylesResult::Placed { .. }));
    assert!(matches!(res_elsewhere, PlaceStylesResult::Placed { ref page_id, .. } if page_id == "page-2"));
    assert_eq!(doc3.frames.iter().filter(|f| f.kind == DesignFrameKind::Styles).count(), 3);
}

/// ts: a full canvas answers full
#[test]
fn full_canvas_answers_full() {
    let frames: Vec<DesignFrame> = (0..DesignCanvasLimits::FRAMES_PER_PAGE)
        .map(|i| {
            let mut f = DesignFrame::new(format!("n{i}"), DesignFrameKind::Note, "n", "page-1");
            f.text = Some(String::new());
            f.x = (i * 10) as f64;
            f.w = 40.0;
            f.h = 40.0;
            f.created_by = DesignAuthor::Person;
            f
        })
        .collect();
    let full = two_pages(frames);
    let ids = make_new_id();
    let (doc, result) = place(&full, "apps/web", "page-1", DesignAuthor::Person, &ids);
    assert_eq!(result, PlaceStylesResult::Full);
    assert_eq!(doc, full);
}

/// ts: an Aiden placement on a page with one for that app root is already and changes nothing
#[test]
fn aiden_placement_on_page_with_persons_is_already() {
    let ids = make_new_id();
    let (theirs_doc, theirs_res) = place(&two_pages(vec![]), "apps/web", "page-1", DesignAuthor::Person, &ids);
    let PlaceStylesResult::Placed { id, .. } = theirs_res else {
        panic!("expected Placed");
    };
    let (aidens_doc, aidens_res) = place(&theirs_doc, "apps/web", "page-1", DesignAuthor::Aiden, &ids);
    assert_eq!(aidens_res, PlaceStylesResult::Already { id: id.clone(), page_id: "page-1".to_owned() });
    assert_eq!(aidens_doc, theirs_doc);
    assert_eq!(aidens_doc.frames.iter().find(|f| f.id == id).unwrap().created_by, DesignAuthor::Person);
}

struct DraftedCanvas {
    store: Arc<DesignChatCanvases>,
    workspace_of_chat: Arc<Mutex<Option<String>>>,
    broadcasts: Arc<Mutex<Vec<DesignCanvasUpdated>>>,
    focused: Arc<Mutex<Vec<DraftedStylesFocus>>>,
    next_id: Arc<AtomicUsize>,
}

impl DraftedCanvas {
    fn new(root: &std::path::Path) -> Self {
        let workspace_of_chat = Arc::new(Mutex::new(Some("ws-1".to_owned())));
        let ws_c = Arc::clone(&workspace_of_chat);
        let resolver: WorkspaceIdOfFn = Arc::new(move |_| {
            let ws = ws_c.lock().unwrap().clone();
            Box::pin(async move { ws })
        });
        let store = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
            store: Arc::new(DesignCanvasStore::for_root(root.to_path_buf())),
            workspace_id_of: resolver,
            workspace_exists: None,
            chat_is_live: None,
        }));
        Self {
            store,
            workspace_of_chat,
            broadcasts: Arc::new(Mutex::new(Vec::new())),
            focused: Arc::new(Mutex::new(Vec::new())),
            next_id: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn move_to(&self, ws: &str) {
        *self.workspace_of_chat.lock().unwrap() = Some(ws.to_owned());
    }

    async fn read(&self) -> DesignCanvas {
        self.store.get("chat-1", Some("ws-1")).await.unwrap().doc
    }

    fn snapshot() -> DesignAppsSnapshot {
        DesignAppsSnapshot {
            workspace_id: "ws-1".to_owned(),
            target: DesignAppsTarget::Choose,
            apps: Vec::new(),
            candidates: vec![DesignAppCandidate {
                app_root: "apps/web".to_owned(),
                framework: None,
                framework_label: "Next.js".to_owned(),
                script: None,
                name: Some("Web shop".to_owned()),
                mock: None,
            }],
            chosen: Vec::new(),
        }
    }

    async fn place(&self, app_root: &str) -> DraftedStylesOutcome {
        let pages = design_turn_pages(DesignTurnPagesOptions {
            chat_id: "chat-1".to_owned(),
            views: None,
            message: None,
            prefer_kept_view: false,
        });
        let b = Arc::clone(&self.broadcasts);
        let f = Arc::clone(&self.focused);
        let n = Arc::clone(&self.next_id);
        place_drafted_styles_frame::<_, _, _, _, fn() -> std::future::Ready<()>, _>(
            "chat-1",
            "ws-1",
            app_root,
            &self.store,
            &pages,
            |_| async { Self::snapshot() },
            || async { true },
            None,
            Arc::new(move |u| b.lock().unwrap().push(u)),
            &move |req| f.lock().unwrap().push(req),
            &move || format!("drafted-{}", n.fetch_add(1, Ordering::SeqCst) + 1),
            None,
        )
        .await
    }
}

/// ts: after a draft, Aiden's Styles frame lands on the turn's page titled with the app's label, and the chat is focused on it
#[tokio::test]
async fn after_draft_styles_frame_lands_titled_with_app_label_and_focused() {
    let dir = tempdir().unwrap();
    let canvas = DraftedCanvas::new(dir.path());
    let outcome = canvas.place("apps/web").await;
    let DraftedStylesOutcome::Placed { id, .. } = outcome else {
        panic!("expected Placed, got {outcome:?}");
    };
    let doc = canvas.read().await;
    let frame = doc.frames.iter().find(|f| f.id == id).unwrap();
    assert_eq!(frame.kind, DesignFrameKind::Styles);
    assert_eq!(frame.app_root.as_deref(), Some("apps/web"));
    assert_eq!(frame.title, "Web shop");
    assert_eq!(frame.created_by, DesignAuthor::Aiden);
    assert_eq!(frame.page_id, doc.pages[0].id);
    assert_eq!((frame.w, frame.h), (960.0, 720.0));
    let bcasts = canvas.broadcasts.lock().unwrap().clone();
    assert!(!bcasts.is_empty());
    assert_eq!(bcasts.last().unwrap().revision, doc.revision);
    assert_eq!(
        *canvas.focused.lock().unwrap(),
        vec![DraftedStylesFocus { page_id: doc.pages[0].id.clone(), frame_ids: vec![id] }]
    );

    // A root the snapshot doesn't know is titled with the root itself.
    let other = canvas.place("packages/site").await;
    let DraftedStylesOutcome::Placed { id: other_id, .. } = other else {
        panic!("expected Placed");
    };
    assert_eq!(canvas.read().await.frames.iter().find(|f| f.id == other_id).unwrap().title, "packages/site");
}

/// ts: after a draft, a page that already has one for the app is focused and nothing is saved
#[tokio::test]
async fn after_draft_existing_page_focused_and_nothing_saved() {
    let dir = tempdir().unwrap();
    let canvas = DraftedCanvas::new(dir.path());
    let first = canvas.place("apps/web").await;
    let DraftedStylesOutcome::Placed { id, page_id } = first else {
        panic!("expected Placed");
    };
    let before = canvas.read().await;
    let bcount = canvas.broadcasts.lock().unwrap().len();
    let again = canvas.place("apps/web").await;
    assert_eq!(again, DraftedStylesOutcome::Already { id: id.clone(), page_id: page_id.clone() });
    assert_eq!(canvas.read().await.revision, before.revision);
    assert_eq!(canvas.broadcasts.lock().unwrap().len(), bcount);
    assert_eq!(canvas.focused.lock().unwrap().last().unwrap(), &DraftedStylesFocus { page_id, frame_ids: vec![id] });
}

/// ts: after a draft, leaving design mode while it waits places nothing, and nothing is focused
#[tokio::test]
async fn after_draft_leaving_design_mode_places_nothing() {
    let dir = tempdir().unwrap();
    let canvas = DraftedCanvas::new(dir.path());
    let checks = Arc::new(AtomicUsize::new(0));
    let checks_c = Arc::clone(&checks);
    let pages = design_turn_pages(DesignTurnPagesOptions {
        chat_id: "chat-1".to_owned(),
        views: None,
        message: None,
        prefer_kept_view: false,
    });
    let b = Arc::clone(&canvas.broadcasts);
    let f = Arc::clone(&canvas.focused);
    let n = Arc::clone(&canvas.next_id);

    let outcome = place_drafted_styles_frame::<_, _, _, _, fn() -> std::future::Ready<()>, _>(
        "chat-1",
        "ws-1",
        "apps/web",
        &canvas.store,
        &pages,
        |_| async { DraftedCanvas::snapshot() },
        move || {
            let c = Arc::clone(&checks_c);
            async move { c.fetch_add(1, Ordering::SeqCst) == 0 }
        },
        None,
        Arc::new(move |u| b.lock().unwrap().push(u)),
        &move |req| f.lock().unwrap().push(req),
        &move || format!("drafted-{}", n.fetch_add(1, Ordering::SeqCst) + 1),
        None,
    )
    .await;
    assert_eq!(outcome, DraftedStylesOutcome::SkippedUnavailable);
    assert_eq!(checks.load(Ordering::SeqCst), 2);
    assert!(canvas.read().await.frames.is_empty());
    assert!(canvas.broadcasts.lock().unwrap().is_empty());
    assert!(canvas.focused.lock().unwrap().is_empty());
}

/// ts: after a draft, a chat that moved to another workspace since its turn places nothing there
#[tokio::test]
async fn after_draft_moved_workspace_places_nothing() {
    let dir = tempdir().unwrap();
    let canvas = DraftedCanvas::new(dir.path());
    canvas.move_to("ws-2");
    assert_eq!(canvas.place("apps/web").await, DraftedStylesOutcome::SkippedUnavailable);
    canvas.move_to("ws-1");
    assert!(canvas.read().await.frames.is_empty());
    assert!(canvas.broadcasts.lock().unwrap().is_empty());
    assert!(canvas.focused.lock().unwrap().is_empty());
}

/// ts: after a draft, the placement waits for a design-mode entry still claiming the chat's page
#[tokio::test]
async fn after_draft_waits_for_pending_entry() {
    let dir = tempdir().unwrap();
    let canvas = Arc::new(DraftedCanvas::new(dir.path()));
    let (tx, rx) = oneshot::channel::<()>();

    let canvas_c = Arc::clone(&canvas);
    let placing = tokio::spawn(async move {
        let pages = design_turn_pages(DesignTurnPagesOptions {
            chat_id: "chat-1".to_owned(),
            views: None,
            message: None,
            prefer_kept_view: false,
        });
        let b = Arc::clone(&canvas_c.broadcasts);
        let f = Arc::clone(&canvas_c.focused);
        let n = Arc::clone(&canvas_c.next_id);
        place_drafted_styles_frame(
            "chat-1",
            "ws-1",
            "apps/web",
            &canvas_c.store,
            &pages,
            |_| async { DraftedCanvas::snapshot() },
            || async { true },
            Some(|| async {
                let _ = rx.await;
            }),
            Arc::new(move |u| b.lock().unwrap().push(u)),
            &move |req| f.lock().unwrap().push(req),
            &move || format!("drafted-{}", n.fetch_add(1, Ordering::SeqCst) + 1),
            None,
        )
        .await
    });

    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(canvas.read().await.frames.is_empty(), "nothing lands before the entry settles");
    let _ = tx.send(());
    let outcome = placing.await.unwrap();
    assert!(matches!(outcome, DraftedStylesOutcome::Placed { .. }));
    assert_eq!(canvas.read().await.frames.len(), 1);
}

/// ts: after a draft, a full page answers full and saves nothing
#[tokio::test]
async fn after_draft_full_page_answers_full_and_saves_nothing() {
    let dir = tempdir().unwrap();
    let canvas = DraftedCanvas::new(dir.path());
    canvas
        .store
        .update(
            "chat-1",
            |mut next| {
                let pid = next.pages[0].id.clone();
                next.frames = (0..DesignCanvasLimits::FRAMES_PER_PAGE)
                    .map(|i| {
                        let mut f = DesignFrame::new(format!("n{i}"), DesignFrameKind::Note, "n", &pid);
                        f.text = Some(String::new());
                        f.x = (i * 10) as f64;
                        f.w = 40.0;
                        f.h = 40.0;
                        f.created_by = DesignAuthor::Person;
                        f
                    })
                    .collect();
                next
            },
            ChatUpdateOptions { workspace_id: Some("ws-1".to_owned()), ..ChatUpdateOptions::default() },
        )
        .await
        .unwrap();
    let revision = canvas.read().await.revision;
    assert_eq!(canvas.place("apps/web").await, DraftedStylesOutcome::SkippedFull);
    assert_eq!(canvas.read().await.revision, revision);
    assert!(canvas.focused.lock().unwrap().is_empty());
}
