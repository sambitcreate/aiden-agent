//! port-of: main/services/design-canvas/artifact-frames.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::canvas_store::store::ChatCanvasesStoreBackend;
use aiden_design_canvas::canvas_store::views::{DesignCanvasViewsOptions, DesignTurnPagesOptions};
use aiden_design_canvas::canvas_tools::artifact_frames::{
    CanvasArtifact, CanvasImage, PendingEntryFn, PlacedImagesOutcome, place_artifact_frames, place_artifacts_on_canvas,
    place_image_frames, place_images_on_canvas,
};
use aiden_design_canvas::canvas_tools::runtime_support::{
    ChatUpdateOptions, DesignCanvasStore, DesignCanvasUpdated, DesignCanvasViews, DesignChatCanvases,
    DesignChatCanvasesOptions, DesignTurnPages, WorkspaceIdOfFn, design_turn_pages,
};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignFrame, DesignFrameKind, DesignPage, DesignViewport, empty_design_canvas,
};
use aiden_design_core::view::DesignChatView;
use indexmap::IndexMap;
use tempfile::tempdir;

fn make_ids() -> impl Fn() -> String + Send + Sync {
    let next = AtomicUsize::new(0);
    move || format!("frame-{}", next.fetch_add(1, Ordering::SeqCst) + 1)
}

fn canvas(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.frames = frames;
    doc
}

fn on_page(page_id: &str) -> DesignChatView {
    DesignChatView { page_id: page_id.to_owned(), viewport: DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 }, size: None }
}

struct SharedCanvas {
    workspace_store: Arc<DesignCanvasStore>,
    store: Arc<DesignChatCanvases>,
    views: DesignCanvasViews,
    broadcasts: Arc<Mutex<Vec<DesignCanvasUpdated>>>,
}

impl SharedCanvas {
    fn new(base: &std::path::Path) -> Self {
        let workspace_store = Arc::new(DesignCanvasStore::for_root(base.to_path_buf()));
        let resolver: WorkspaceIdOfFn = Arc::new(|chat_id: String| {
            let ws = chat_id.starts_with("chat-").then(|| "ws-1".to_owned());
            Box::pin(async move { ws })
        });
        let store = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
            store: Arc::clone(&workspace_store) as Arc<dyn ChatCanvasesStoreBackend>,
            workspace_id_of: resolver,
            workspace_exists: None,
            chat_is_live: None,
        }));
        let views = DesignCanvasViews::new(DesignCanvasViewsOptions::default());
        Self { workspace_store, store, views, broadcasts: Arc::new(Mutex::new(Vec::new())) }
    }

    async fn read(&self) -> DesignCanvas {
        self.workspace_store.get("ws-1").await.unwrap()
    }

    fn pages(&self, chat_id: &str) -> DesignTurnPages {
        design_turn_pages(DesignTurnPagesOptions {
            chat_id: chat_id.to_owned(),
            views: Some(self.views.clone()),
            message: None,
            prefer_kept_view: false,
        })
    }

    fn broadcast_fn(&self) -> Arc<dyn Fn(DesignCanvasUpdated) + Send + Sync> {
        let b = Arc::clone(&self.broadcasts);
        Arc::new(move |u| b.lock().unwrap().push(u))
    }
}

/// ts: a new visual lands beside what is in view, as Aiden's artifact frame
#[test]
fn new_visual_lands_beside_view() {
    let mut page = DesignFrame::new("p", DesignFrameKind::File, "Home", "page-1");
    page.path = Some("design/home.html".to_owned());
    page.x = 0.0;
    page.y = 0.0;
    page.w = 640.0;
    page.h = 436.0;
    page.design_width = Some(1280);
    page.created_by = DesignAuthor::Person;

    let ids = make_ids();
    let res = place_artifact_frames(
        &canvas(vec![page.clone()]),
        &[CanvasArtifact { media_id: "m1".to_owned(), title: "Pricing table".to_owned() }],
        ids,
        "chat-1",
        &on_page("page-1"),
    );
    assert!(res.changed);
    let placed = &res.doc.frames[1];
    assert_eq!(placed.kind, DesignFrameKind::Artifact);
    assert_eq!(placed.media_id.as_deref(), Some("m1"));
    assert_eq!(placed.title, "Pricing table");
    assert_eq!(placed.created_by, DesignAuthor::Aiden);
    assert!(placed.x >= page.x + page.w, "it does not cover the person's page");
}

/// ts: drawing a visual again under the same title swaps its media and keeps where the person put it
#[test]
fn redrawing_same_title_swaps_media_and_keeps_position() {
    let ids = make_ids();
    let first = place_artifact_frames(
        &canvas(vec![]),
        &[CanvasArtifact { media_id: "m1".to_owned(), title: "Chart".to_owned() }],
        &ids,
        "chat-1",
        &on_page("page-1"),
    )
    .doc;
    let mut moved = first.clone();
    moved.frames[0].x = 4000.0;
    moved.frames[0].y = -200.0;
    moved.frames[0].w = 900.0;
    moved.frames[0].h = 700.0;

    let res = place_artifact_frames(
        &moved,
        &[CanvasArtifact { media_id: "m2".to_owned(), title: "Chart".to_owned() }],
        &ids,
        "chat-1",
        &on_page("page-1"),
    );
    assert!(res.changed);
    assert_eq!(res.doc.frames.len(), 1);
    let f = &res.doc.frames[0];
    assert_eq!(f.id, first.frames[0].id);
    assert_eq!(f.media_id.as_deref(), Some("m2"));
    assert_eq!((f.x, f.y, f.w, f.h), (4000.0, -200.0, 900.0, 700.0));
}

/// ts: a person's frame with the same title is never swapped, and a visual already there changes nothing
#[test]
fn persons_frame_never_swapped_and_duplicate_changes_nothing() {
    let mut mine = DesignFrame::new("mine", DesignFrameKind::Artifact, "Chart", "page-1");
    mine.media_id = Some("m0".to_owned());
    mine.w = 640.0;
    mine.h = 480.0;
    mine.created_by = DesignAuthor::Person;

    let ids = make_ids();
    let first = place_artifact_frames(
        &canvas(vec![mine]),
        &[CanvasArtifact { media_id: "m1".to_owned(), title: "Chart".to_owned() }],
        &ids,
        "chat-1",
        &on_page("page-1"),
    );
    assert_eq!(first.doc.frames.len(), 2);
    assert_eq!(first.doc.frames[0].media_id.as_deref(), Some("m0"));

    let again = place_artifact_frames(
        &first.doc,
        &[CanvasArtifact { media_id: "m1".to_owned(), title: "Chart".to_owned() }],
        &ids,
        "chat-1",
        &on_page("page-1"),
    );
    assert!(!again.changed);
    assert_eq!(again.doc, first.doc);
}

/// ts: a locked frame or one on another page keeps its visual, and two visuals of one reply never share a frame
#[test]
fn locked_or_other_page_keeps_visual_and_two_visuals_never_share() {
    let aiden = |id: &str, locked: bool, page_id: &str| {
        let mut f = DesignFrame::new(id, DesignFrameKind::Artifact, "Chart", page_id);
        f.media_id = Some(format!("old-{id}"));
        f.w = 640.0;
        f.h = 480.0;
        f.chat_id = Some("chat-1".to_owned());
        f.created_by = DesignAuthor::Aiden;
        if locked {
            f.locked = Some(true);
        }
        f
    };
    let with_pages = |frames: Vec<DesignFrame>| {
        let mut doc = canvas(frames);
        doc.pages.push(DesignPage { id: "page-2".to_owned(), name: "Archive".to_owned(), named_for: None });
        doc
    };

    let locked = place_artifact_frames(
        &with_pages(vec![aiden("pinned", true, "page-1")]),
        &[CanvasArtifact { media_id: "m1".to_owned(), title: "Chart".to_owned() }],
        make_ids(),
        "chat-1",
        &on_page("page-1"),
    )
    .doc;
    assert_eq!(locked.frames.iter().find(|f| f.id == "pinned").unwrap().media_id.as_deref(), Some("old-pinned"));
    assert_eq!(locked.frames.iter().filter(|f| f.media_id.as_deref() == Some("m1")).count(), 1);

    let elsewhere = place_artifact_frames(
        &with_pages(vec![aiden("archived", false, "page-2")]),
        &[CanvasArtifact { media_id: "m1".to_owned(), title: "Chart".to_owned() }],
        make_ids(),
        "chat-1",
        &on_page("page-1"),
    )
    .doc;
    assert_eq!(elsewhere.frames.iter().find(|f| f.id == "archived").unwrap().media_id.as_deref(), Some("old-archived"));
    assert_eq!(elsewhere.frames.iter().find(|f| f.media_id.as_deref() == Some("m1")).unwrap().page_id, "page-1");

    let twice = place_artifact_frames(
        &with_pages(vec![aiden("earlier", false, "page-1")]),
        &[
            CanvasArtifact { media_id: "a".to_owned(), title: "Chart".to_owned() },
            CanvasArtifact { media_id: "b".to_owned(), title: "Chart".to_owned() },
        ],
        make_ids(),
        "chat-1",
        &on_page("page-1"),
    )
    .doc;
    let mut ids_media: Vec<String> = twice.frames.iter().filter_map(|f| f.media_id.clone()).collect();
    ids_media.sort();
    assert_eq!(ids_media, vec!["a", "b"]);
    assert_eq!(twice.frames.iter().find(|f| f.id == "earlier").unwrap().media_id.as_deref(), Some("a"));

    let fresh = place_artifact_frames(
        &canvas(vec![]),
        &[
            CanvasArtifact { media_id: "a".to_owned(), title: "Chart".to_owned() },
            CanvasArtifact { media_id: "b".to_owned(), title: "Chart".to_owned() },
        ],
        make_ids(),
        "chat-1",
        &on_page("page-1"),
    )
    .doc;
    assert_eq!(fresh.frames.len(), 2);
}

/// ts: several visuals in one reply land in a row without stacking
#[test]
fn several_visuals_land_without_stacking() {
    let doc = place_artifact_frames(
        &canvas(vec![]),
        &[
            CanvasArtifact { media_id: "a".to_owned(), title: "A".to_owned() },
            CanvasArtifact { media_id: "b".to_owned(), title: "B".to_owned() },
            CanvasArtifact { media_id: "c".to_owned(), title: "C".to_owned() },
        ],
        make_ids(),
        "chat-1",
        &on_page("page-1"),
    )
    .doc;
    for i in 0..doc.frames.len() {
        for j in (i + 1)..doc.frames.len() {
            let a = &doc.frames[i];
            let b = &doc.frames[j];
            let overlap = a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
            assert!(!overlap, "{} and {} overlap", a.title, b.title);
        }
    }
}

/// ts: the stored canvas is saved and announced only when a visual actually changed it
#[tokio::test]
async fn stored_canvas_saved_and_announced_only_when_changed() {
    let dir = tempdir().unwrap();
    let shared = SharedCanvas::new(dir.path());
    let ids = make_ids();
    let bcast = shared.broadcast_fn();

    let place = |media_id: &str, title: &str| {
        let pages = shared.pages("chat-1");
        let art = vec![CanvasArtifact { media_id: media_id.to_owned(), title: title.to_owned() }];
        let store = &shared.store;
        let ids_ref = &ids;
        let bcast_c = Arc::clone(&bcast);
        async move { place_artifacts_on_canvas("chat-1", store, &pages, &art, None, bcast_c, ids_ref, None).await.unwrap() }
    };

    assert!(place("m1", "Chart").await);
    assert!(!place("m1", "Chart").await);
    assert!(place("m2", "Chart").await);

    let doc = shared.read().await;
    let media_ids: Vec<&str> = doc.frames.iter().filter_map(|f| f.media_id.as_deref()).collect();
    assert_eq!(media_ids, vec!["m2"]);
    let bcasts: Vec<(String, String, u64)> = shared
        .broadcasts
        .lock()
        .unwrap()
        .iter()
        .map(|u| (u.workspace_id.clone(), u.chat_id.clone(), u.revision))
        .collect();
    assert_eq!(bcasts, vec![("ws-1".to_owned(), "chat-1".to_owned(), 1), ("ws-1".to_owned(), "chat-1".to_owned(), 2)]);
}

/// ts: a saved image lands in its own image frame with the image's shape, and the same file keeps its frame
#[test]
fn saved_image_lands_with_shape_and_same_file_keeps_frame() {
    let mut page = DesignFrame::new("p", DesignFrameKind::File, "Home", "page-1");
    page.path = Some("design/home.html".to_owned());
    page.w = 640.0;
    page.h = 436.0;
    page.design_width = Some(1280);
    page.created_by = DesignAuthor::Person;

    let ids = make_ids();
    let wide = place_image_frames(
        &canvas(vec![page.clone()]),
        &[
            CanvasImage { path: "design/assets/hero.png".to_owned(), width: 1536.0, height: 1024.0 },
            CanvasImage { path: "design/assets/hero-2.png".to_owned(), width: 1024.0, height: 1536.0 },
        ],
        &ids,
        &on_page("page-1"),
    );
    assert!(wide.changed);
    assert_eq!(wide.frame_ids, vec!["frame-1", "frame-2"]);
    let landscape = &wide.doc.frames[1];
    let portrait = &wide.doc.frames[2];
    assert_eq!(landscape.kind, DesignFrameKind::Image);
    assert_eq!(landscape.path.as_deref(), Some("design/assets/hero.png"));
    assert_eq!(landscape.title, "hero.png");
    assert_eq!(landscape.created_by, DesignAuthor::Aiden);
    assert!(landscape.w > landscape.h && portrait.h > portrait.w);
    assert!((landscape.w / landscape.h - 1.5).abs() < 0.02);
    assert!(landscape.x >= page.x + page.w || landscape.y >= page.y + page.h);

    let mut moved = wide.doc.clone();
    for f in &mut moved.frames {
        if f.id == "frame-1" {
            f.x = 3000.0;
        }
    }
    let again = place_image_frames(
        &moved,
        &[CanvasImage { path: "design/assets/hero.png".to_owned(), width: 1536.0, height: 1024.0 }],
        &ids,
        &on_page("page-1"),
    );
    assert!(!again.changed);
    assert_eq!(again.frame_ids, vec!["frame-1"]);
    assert_eq!(again.doc.frames.iter().find(|f| f.id == "frame-1").unwrap().x, 3000.0);
}

/// ts: saved images are placed on the stored canvas only while the late check still allows it
#[tokio::test]
async fn saved_images_placed_only_while_late_check_allows() {
    let dir = tempdir().unwrap();
    let shared = SharedCanvas::new(dir.path());
    let design_mode_on = Arc::new(AtomicBool::new(false));
    let bcast = shared.broadcast_fn();

    let place = || {
        let pages = shared.pages("chat-1");
        let flag = Arc::clone(&design_mode_on);
        let imgs = vec![CanvasImage { path: "design/assets/logo.webp".to_owned(), width: 512.0, height: 512.0 }];
        let store = &shared.store;
        let bcast_c = Arc::clone(&bcast);
        async move {
            let ids = make_ids();
            place_images_on_canvas(
                "chat-1",
                store,
                &pages,
                &imgs,
                None,
                Some(move || {
                    let f = Arc::clone(&flag);
                    async move { f.load(Ordering::SeqCst) }
                }),
                bcast_c,
                &ids,
                None,
            )
            .await
            .unwrap()
        }
    };

    assert_eq!(place().await, None);
    assert!(shared.read().await.frames.is_empty());

    design_mode_on.store(true, Ordering::SeqCst);
    assert_eq!(
        place().await,
        Some(PlacedImagesOutcome { frame_ids: vec!["frame-1".to_owned()], page_id: "page-1".to_owned() })
    );
    assert_eq!(
        place().await,
        Some(PlacedImagesOutcome { frame_ids: vec!["frame-1".to_owned()], page_id: "page-1".to_owned() })
    );
    let revs: Vec<u64> = shared.broadcasts.lock().unwrap().iter().map(|u| u.revision).collect();
    assert_eq!(revs, vec![1]);
    let frame = &shared.read().await.frames[0];
    assert_eq!(frame.w, frame.h);
}

/// ts: an artifact frame lands on the chat's view page and carries the chat that drew it
#[tokio::test]
async fn artifact_frame_lands_on_chats_view_page_and_carries_chat() {
    let dir = tempdir().unwrap();
    let shared = SharedCanvas::new(dir.path());
    shared
        .store
        .update(
            "chat-1",
            |mut next| {
                next.pages.push(DesignPage { id: "p2".to_owned(), name: "Pricing".to_owned(), named_for: None });
                next
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    shared.views.report("chat-2", "ws-1", on_page("p2"), 0, true, None).await.unwrap();

    let placed = place_artifacts_on_canvas(
        "chat-2",
        &shared.store,
        &shared.pages("chat-2"),
        &[CanvasArtifact { media_id: "m1".to_owned(), title: "Chart".to_owned() }],
        None,
        shared.broadcast_fn(),
        &make_ids(),
        None,
    )
    .await
    .unwrap();
    assert!(placed);
    let doc = shared.read().await;
    assert_eq!(doc.frames[0].page_id, "p2");
    assert_eq!(doc.frames[0].chat_id.as_deref(), Some("chat-2"));
}

/// ts: another chat's same-titled visual gets its own frame instead of swapping this chat's
#[test]
fn another_chats_same_titled_visual_gets_own_frame() {
    let first = place_artifact_frames(
        &canvas(vec![]),
        &[CanvasArtifact { media_id: "a1".to_owned(), title: "Chart".to_owned() }],
        make_ids(),
        "chat-1",
        &on_page("page-1"),
    )
    .doc;
    let res = place_artifact_frames(
        &first,
        &[CanvasArtifact { media_id: "b1".to_owned(), title: "Chart".to_owned() }],
        || "b-frame".to_owned(),
        "chat-2",
        &on_page("page-1"),
    );
    assert_eq!(res.doc.frames.len(), 2);
    assert_eq!(res.doc.frames.iter().find(|f| f.id == first.frames[0].id).unwrap().media_id.as_deref(), Some("a1"));
    let pairs: Vec<(Option<&str>, Option<&str>)> =
        res.doc.frames.iter().map(|f| (f.media_id.as_deref(), f.chat_id.as_deref())).collect();
    assert_eq!(pairs, vec![(Some("a1"), Some("chat-1")), (Some("b1"), Some("chat-2"))]);
}

/// ts: saved images land on the page the turn works on, which the result names
#[tokio::test]
async fn saved_images_land_on_turn_page() {
    let dir = tempdir().unwrap();
    let shared = SharedCanvas::new(dir.path());
    shared
        .store
        .update(
            "chat-1",
            |mut next| {
                next.pages.push(DesignPage { id: "p2".to_owned(), name: "Pricing".to_owned(), named_for: None });
                next
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    shared.views.report("chat-1", "ws-1", on_page("page-1"), 0, true, None).await.unwrap();

    let turn_pages = design_turn_pages(DesignTurnPagesOptions {
        chat_id: "chat-1".to_owned(),
        views: Some(shared.views.clone()),
        message: Some(aiden_design_core::canvas_summary::DesignViewState {
            selection: Vec::new(),
            view_size: None,
            page_id: Some("p2".to_owned()),
        }),
        prefer_kept_view: false,
    });
    let placed = place_images_on_canvas::<fn() -> std::future::Ready<bool>, _>(
        "chat-1",
        &shared.store,
        &turn_pages,
        &[CanvasImage { path: "design/assets/logo.webp".to_owned(), width: 512.0, height: 512.0 }],
        None,
        None,
        shared.broadcast_fn(),
        &make_ids(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(placed, Some(PlacedImagesOutcome { frame_ids: vec!["frame-1".to_owned()], page_id: "p2".to_owned() }));
    assert_eq!(shared.read().await.frames[0].page_id, "p2");
}

/// ts: an artifact placed in a turn claims for a chat with none
#[tokio::test]
async fn artifact_placed_in_turn_claims_for_chat_with_none() {
    let dir = tempdir().unwrap();
    let shared = SharedCanvas::new(dir.path());
    shared
        .store
        .update(
            "chat-1",
            |mut next| {
                next.pages.push(DesignPage { id: "p2".to_owned(), name: "Pricing".to_owned(), named_for: None });
                next.chat_pages = IndexMap::from([("chat-1".to_owned(), "page-1".to_owned())]);
                next
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    shared.views.report("chat-2", "ws-1", on_page("p2"), 0, true, None).await.unwrap();

    let placed = place_artifacts_on_canvas(
        "chat-2",
        &shared.store,
        &shared.pages("chat-2"),
        &[CanvasArtifact { media_id: "m1".to_owned(), title: "Chart".to_owned() }],
        None,
        shared.broadcast_fn(),
        &make_ids(),
        None,
    )
    .await
    .unwrap();
    assert!(placed);
    let doc = shared.read().await;
    assert_eq!(doc.revision, 2, "the claim rides on the placement's write");
    assert_eq!(
        doc.chat_pages,
        IndexMap::from([("chat-1".to_owned(), "page-1".to_owned()), ("chat-2".to_owned(), "p2".to_owned())])
    );

    // An artifact already there writes nothing, so it claims nothing either.
    shared
        .store
        .update(
            "chat-1",
            |mut next| {
                next.chat_pages = IndexMap::from([("chat-1".to_owned(), "page-1".to_owned())]);
                next
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    let again = place_artifacts_on_canvas(
        "chat-2",
        &shared.store,
        &shared.pages("chat-2"),
        &[CanvasArtifact { media_id: "m1".to_owned(), title: "Chart".to_owned() }],
        None,
        shared.broadcast_fn(),
        &make_ids(),
        None,
    )
    .await
    .unwrap();
    assert!(!again);
    assert_eq!(shared.read().await.chat_pages, IndexMap::from([("chat-1".to_owned(), "page-1".to_owned())]));
}

/// ts: a saved image placed in a turn claims for a chat with none, and keeps a claim it has
#[tokio::test]
async fn saved_image_placed_in_turn_claims_and_keeps_claim() {
    let dir = tempdir().unwrap();
    let shared = SharedCanvas::new(dir.path());
    shared
        .store
        .update(
            "chat-1",
            |mut next| {
                next.pages.push(DesignPage { id: "p2".to_owned(), name: "Pricing".to_owned(), named_for: None });
                next
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    shared.views.report("chat-1", "ws-1", on_page("p2"), 0, true, None).await.unwrap();

    place_images_on_canvas::<fn() -> std::future::Ready<bool>, _>(
        "chat-1",
        &shared.store,
        &shared.pages("chat-1"),
        &[CanvasImage { path: "design/a.png".to_owned(), width: 10.0, height: 10.0 }],
        None,
        None,
        shared.broadcast_fn(),
        &make_ids(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(shared.read().await.chat_pages, IndexMap::from([("chat-1".to_owned(), "p2".to_owned())]));

    shared.views.report("chat-1", "ws-1", on_page("page-1"), 0, true, None).await.unwrap();
    place_images_on_canvas::<fn() -> std::future::Ready<bool>, _>(
        "chat-1",
        &shared.store,
        &shared.pages("chat-1"),
        &[CanvasImage { path: "design/b.png".to_owned(), width: 10.0, height: 10.0 }],
        None,
        None,
        shared.broadcast_fn(),
        &|| "frame-b".to_owned(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(shared.read().await.chat_pages, IndexMap::from([("chat-1".to_owned(), "p2".to_owned())]));
}

/// C8: both `place_artifacts_on_canvas` and `place_images_on_canvas` await `pending_entry`
/// before calling `workspace_id_of` or mutating the canvas.
#[tokio::test]
async fn artifact_and_image_placement_wait_for_pending_entry_before_workspace_lookup() {
    let dir = tempdir().unwrap();
    let events = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let ev_ws = Arc::clone(&events);
    let workspace_store = Arc::new(DesignCanvasStore::for_root(dir.path().to_path_buf()));
    let resolver: WorkspaceIdOfFn = Arc::new(move |_| {
        ev_ws.lock().unwrap().push("workspace_id_of");
        Box::pin(async { Some("ws-1".to_owned()) })
    });
    let store = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&workspace_store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: resolver,
        workspace_exists: None,
        chat_is_live: None,
    }));
    let views = DesignCanvasViews::new(DesignCanvasViewsOptions::default());

    let (tx1, rx1) = tokio::sync::oneshot::channel::<()>();
    let rx1_slot = Arc::new(tokio::sync::Mutex::new(Some(rx1)));
    let ev1 = Arc::clone(&events);
    let pending1: PendingEntryFn = Arc::new(move || {
        let slot = Arc::clone(&rx1_slot);
        let ev = Arc::clone(&ev1);
        Box::pin(async move {
            ev.lock().unwrap().push("pending_start");
            if let Some(rx) = slot.lock().await.take() {
                let _ = rx.await;
            }
            ev.lock().unwrap().push("pending_done");
        })
    });

    let store_a = Arc::clone(&store);
    let pages_a = design_turn_pages(DesignTurnPagesOptions {
        chat_id: "chat-1".to_owned(),
        views: Some(views.clone()),
        message: None,
        prefer_kept_view: false,
    });
    let task_a = tokio::spawn(async move {
        place_artifacts_on_canvas(
            "chat-1",
            &store_a,
            &pages_a,
            &[CanvasArtifact { media_id: "m1".to_owned(), title: "Chart".to_owned() }],
            Some(&pending1),
            Arc::new(|_| {}),
            &make_ids(),
            None,
        )
        .await
        .unwrap()
    });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(*events.lock().unwrap(), vec!["pending_start"]);
    let _ = tx1.send(());
    assert!(task_a.await.unwrap());
    assert_eq!(*events.lock().unwrap(), vec!["pending_start", "pending_done", "workspace_id_of"]);

    events.lock().unwrap().clear();
    let (tx2, rx2) = tokio::sync::oneshot::channel::<()>();
    let rx2_slot = Arc::new(tokio::sync::Mutex::new(Some(rx2)));
    let ev2 = Arc::clone(&events);
    let pending2: PendingEntryFn = Arc::new(move || {
        let slot = Arc::clone(&rx2_slot);
        let ev = Arc::clone(&ev2);
        Box::pin(async move {
            ev.lock().unwrap().push("pending_start");
            if let Some(rx) = slot.lock().await.take() {
                let _ = rx.await;
            }
            ev.lock().unwrap().push("pending_done");
        })
    });

    let store_b = Arc::clone(&store);
    let pages_b = design_turn_pages(DesignTurnPagesOptions {
        chat_id: "chat-1".to_owned(),
        views: Some(views.clone()),
        message: None,
        prefer_kept_view: false,
    });
    let task_b = tokio::spawn(async move {
        place_images_on_canvas::<fn() -> std::future::Ready<bool>, _>(
            "chat-1",
            &store_b,
            &pages_b,
            &[CanvasImage { path: "design/hero.png".to_owned(), width: 400.0, height: 300.0 }],
            Some(&pending2),
            None,
            Arc::new(|_| {}),
            &make_ids(),
            None,
        )
        .await
        .unwrap()
    });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(*events.lock().unwrap(), vec!["pending_start"]);
    let _ = tx2.send(());
    assert!(task_b.await.unwrap().is_some());
    assert_eq!(*events.lock().unwrap(), vec!["pending_start", "pending_done", "workspace_id_of"]);
}
