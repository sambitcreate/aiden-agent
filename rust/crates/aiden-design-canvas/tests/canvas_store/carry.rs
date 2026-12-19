//! port-of: main/services/design-canvas/carry.test.ts

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_chats::application::design::{DesignCanvasCarry, DesignCanvasCarryInput, DesignCanvasCarryOutcome};
use aiden_design_canvas::canvas_store::{
    DesignCanvasCarryDeps, DesignCanvasCarryService, DesignCanvasStore, DesignCanvasUpdated, DesignCanvasViews,
    SaveOptions, UpdateOptions, create_design_canvas_carry,
};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignFrame, DesignFrameKind, DesignPage, empty_design_canvas,
};
use indexmap::IndexMap;
use pretty_assertions::assert_eq;

struct CarryFixture {
    dir: tempfile::TempDir,
    store: Arc<DesignCanvasStore>,
    views: DesignCanvasViews,
    carry: DesignCanvasCarryService,
    broadcasts: Arc<Mutex<Vec<DesignCanvasUpdated>>>,
}

fn setup() -> CarryFixture {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(DesignCanvasStore::for_root(dir.path()));
    let views = DesignCanvasViews::default();
    let broadcasts = Arc::new(Mutex::new(Vec::new()));
    let bc = Arc::clone(&broadcasts);
    let seq = Arc::new(AtomicUsize::new(0));
    let carry = create_design_canvas_carry(DesignCanvasCarryDeps {
        store: Arc::clone(&store),
        views: views.clone(),
        broadcast: Some(Arc::new(move |u| bc.lock().unwrap().push(u))),
        new_id: Arc::new(move || format!("new-{}", seq.fetch_add(1, Ordering::SeqCst) + 1)),
        is_live: None,
    });
    CarryFixture { dir, store, views, carry, broadcasts }
}

fn make_frame(id: &str, kind: DesignFrameKind) -> DesignFrame {
    let mut f = DesignFrame::new(id, kind, id, "page-1");
    f.w = 200.0;
    f.h = 120.0;
    f.created_by = DesignAuthor::Aiden;
    f
}

fn hidden_canvas() -> DesignCanvas {
    let mut doc = empty_design_canvas();
    let mut hero = make_frame("hero", DesignFrameKind::File);
    hero.path = Some("design/hero.html".to_owned());
    hero.chat_id = Some("chat-1".to_owned());

    let mut idea = make_frame("idea", DesignFrameKind::Note);
    idea.text = Some("warmer".to_owned());

    let mut left_behind = make_frame("left-behind", DesignFrameKind::Image);
    left_behind.path = Some("tmp/scratch.png".to_owned());

    doc.frames = vec![hero, idea, left_behind];
    doc
}

/// ts: a copied chat's pages land after the workspace's, named after the chat, with frames following their files; the chat is shown its first page
#[tokio::test]
async fn copied_chat_pages_land_after_workspace_named_after_chat_and_shown() {
    let fx = setup();
    fx.store.save("hidden", &hidden_canvas(), 0, SaveOptions::default()).await.unwrap();
    let mut proj = empty_design_canvas();
    let mut theirs = make_frame("theirs", DesignFrameKind::Note);
    theirs.text = Some(String::new());
    proj.frames = vec![theirs];
    fx.store.save("project", &proj, 0, SaveOptions::default()).await.unwrap();

    let copied = vec![("design/hero.html".to_owned(), "aiden-scratch/design/hero.html".to_owned())];
    let outcome = fx
        .carry
        .carry(&DesignCanvasCarryInput {
            chat_id: "chat-1",
            label: "Brand refresh",
            from_workspace_id: "hidden",
            to_workspace_id: "project",
            copied: &copied,
        })
        .unwrap();
    assert_eq!(outcome, DesignCanvasCarryOutcome::Carried);

    let merged = fx.store.get("project").await.unwrap();
    let names: Vec<&str> = merged.pages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["Page 1", "Brand refresh · Page 1"]);

    let carried_page = &merged.pages[1].id;
    let carried_frames: Vec<(&str, Option<&str>)> = merged
        .frames
        .iter()
        .filter(|f| &f.page_id == carried_page)
        .map(|f| (f.id.as_str(), f.path.as_deref()))
        .collect();
    assert_eq!(
        carried_frames,
        vec![("hero", Some("aiden-scratch/design/hero.html")), ("idea", None)],
        "a frame whose file was not copied stays behind",
    );
    assert_eq!(fx.views.get("chat-1", "project").await.unwrap().map(|v| v.page_id), Some(carried_page.clone()));
    assert_eq!(
        *fx.broadcasts.lock().unwrap(),
        vec![DesignCanvasUpdated {
            workspace_id: "project".to_owned(),
            chat_id: "chat-1".to_owned(),
            revision: merged.revision,
            aiden_turn: None,
            step: None,
        }],
    );
    assert_eq!(fx.store.get("hidden").await.unwrap().frames.len(), 3, "the hidden canvas is only read");
}

/// ts: a canvas too large to bring along changes nothing and says so
#[tokio::test]
async fn canvas_too_large_changes_nothing_and_returns_too_large() {
    let fx = setup();
    fx.store.save("hidden", &hidden_canvas(), 0, SaveOptions::default()).await.unwrap();
    let mut full = empty_design_canvas();
    full.pages = (0..DesignCanvasLimits::PAGES)
        .map(|i| DesignPage { id: format!("p{i}"), name: format!("Page {}", i + 1), named_for: None })
        .collect();
    fx.store.save("project", &full, 0, SaveOptions::default()).await.unwrap();
    let before = fx.store.get("project").await.unwrap();

    let copied = vec![("design/hero.html".to_owned(), "design/hero.html".to_owned())];
    let outcome = fx
        .carry
        .carry_async(&DesignCanvasCarryInput {
            chat_id: "chat-1",
            label: "Chat",
            from_workspace_id: "hidden",
            to_workspace_id: "project",
            copied: &copied,
        })
        .await
        .unwrap();
    assert_eq!(outcome, DesignCanvasCarryOutcome::TooLarge);
    assert_eq!(fx.store.get("project").await.unwrap(), before);
    assert_eq!(fx.views.get("chat-1", "project").await.unwrap(), None);
}

/// ts: a hidden workspace with nothing on its canvas writes no canvas for the project
#[tokio::test]
async fn empty_hidden_workspace_writes_no_project_canvas() {
    let fx = setup();
    let outcome = fx
        .carry
        .carry_async(&DesignCanvasCarryInput {
            chat_id: "chat-1",
            label: "Chat",
            from_workspace_id: "hidden",
            to_workspace_id: "project",
            copied: &[],
        })
        .await
        .unwrap();
    assert_eq!(outcome, DesignCanvasCarryOutcome::Nothing);
    let json_files: Vec<String> = std::fs::read_dir(fx.dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".json"))
        .collect();
    assert!(json_files.is_empty());
}

/// ts: an attached chat claims the first page it brought along, and the hidden canvas's own claims and marks stay behind
#[tokio::test]
async fn attached_chat_claims_first_brought_page_and_hidden_claims_stay_behind() {
    let fx = setup();
    fx.store
        .update(
            "hidden",
            |current| {
                let mut doc = hidden_canvas();
                doc.pages = vec![DesignPage {
                    id: "page-1".to_owned(),
                    name: "Page 1".to_owned(),
                    named_for: Some("chat-1".to_owned()),
                }];
                doc.chat_pages.insert("chat-1".to_owned(), "page-1".to_owned());
                doc.chat_pages.insert("chat-7".to_owned(), "page-1".to_owned());
                doc.revision = current.revision;
                doc
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    fx.store
        .update(
            "project",
            |mut current| {
                current.chat_pages.insert("chat-2".to_owned(), "page-1".to_owned());
                current
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();

    let copied = vec![("design/hero.html".to_owned(), "design/hero.html".to_owned())];
    fx.carry
        .carry_async(&DesignCanvasCarryInput {
            chat_id: "chat-1",
            label: "Brand refresh",
            from_workspace_id: "hidden",
            to_workspace_id: "project",
            copied: &copied,
        })
        .await
        .unwrap();

    let merged = fx.store.get("project").await.unwrap();
    let carried_page = &merged.pages[1];
    let mut expected_claims = IndexMap::new();
    expected_claims.insert("chat-2".to_owned(), "page-1".to_owned());
    expected_claims.insert("chat-1".to_owned(), carried_page.id.clone());
    assert_eq!(merged.chat_pages, expected_claims);
    assert_eq!(carried_page.named_for, None, "carried pages are named after the chat, not made for it");
}

/// ts: at a full set of chat pages, the pages still come over without a claim
#[tokio::test]
async fn at_full_chat_pages_pages_still_come_over_without_claim() {
    let fx = setup();
    fx.store.save("hidden", &hidden_canvas(), 0, SaveOptions::default()).await.unwrap();
    fx.store
        .update(
            "project",
            |mut current| {
                for i in 0..DesignCanvasLimits::CHAT_PAGES {
                    current.chat_pages.insert(format!("chat-other-{i}"), "page-1".to_owned());
                }
                current
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();

    let copied = vec![("design/hero.html".to_owned(), "design/hero.html".to_owned())];
    let outcome = fx
        .carry
        .carry_async(&DesignCanvasCarryInput {
            chat_id: "chat-1",
            label: "Chat",
            from_workspace_id: "hidden",
            to_workspace_id: "project",
            copied: &copied,
        })
        .await
        .unwrap();
    assert_eq!(outcome, DesignCanvasCarryOutcome::Carried);

    let merged = fx.store.get("project").await.unwrap();
    assert_eq!(merged.pages.len(), 2);
    assert_eq!(merged.chat_pages.get("chat-1"), None);
    assert_eq!(
        fx.views.get("chat-1", "project").await.unwrap().map(|v| v.page_id),
        Some(merged.pages[1].id.clone()),
        "the chat is still shown its page",
    );
}

/// ts: at a full set of chat pages, a gone chat's entry makes room for the attached chat's claim
#[tokio::test]
async fn at_full_chat_pages_gone_chat_makes_room_for_claim() {
    let fx = setup();
    fx.store.save("hidden", &hidden_canvas(), 0, SaveOptions::default()).await.unwrap();
    fx.store
        .update(
            "project",
            |mut current| {
                for i in 0..DesignCanvasLimits::CHAT_PAGES {
                    current.chat_pages.insert(format!("chat-other-{i}"), "page-1".to_owned());
                }
                current
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();

    let asked: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let asked_c = Arc::clone(&asked);
    let carry = create_design_canvas_carry(DesignCanvasCarryDeps {
        store: Arc::new(DesignCanvasStore::for_root(fx.dir.path())),
        views: DesignCanvasViews::default(),
        broadcast: None,
        new_id: Arc::new(|| "carried-page".to_owned()),
        is_live: Some(Arc::new(move |chat_ids, _ws| {
            let asked_c = Arc::clone(&asked_c);
            Box::pin(async move {
                asked_c.lock().unwrap().push(chat_ids.clone());
                Ok(chat_ids.into_iter().filter(|id| id != "chat-other-7").collect::<HashSet<_>>())
            })
        })),
    });

    let copied = vec![("design/hero.html".to_owned(), "design/hero.html".to_owned())];
    carry
        .carry_async(&DesignCanvasCarryInput {
            chat_id: "chat-1",
            label: "Chat",
            from_workspace_id: "hidden",
            to_workspace_id: "project",
            copied: &copied,
        })
        .await
        .unwrap();

    let merged = fx.store.get("project").await.unwrap();
    assert_eq!(merged.chat_pages.get("chat-1").map(String::as_str), Some("carried-page"));
    assert_eq!(merged.chat_pages.get("chat-other-7"), None);
    assert_eq!(merged.chat_pages.len(), DesignCanvasLimits::CHAT_PAGES);
    assert_eq!(asked.lock().unwrap().len(), 1);
}

/// ts: when nothing comes along, no claim is made
#[tokio::test]
async fn when_nothing_comes_along_no_claim_is_made() {
    let fx = setup();
    let mut hidden = empty_design_canvas();
    let mut left_behind = make_frame("left-behind", DesignFrameKind::Image);
    left_behind.path = Some("tmp/scratch.png".to_owned());
    hidden.frames = vec![left_behind];
    fx.store.save("hidden", &hidden, 0, SaveOptions::default()).await.unwrap();

    let mut proj = empty_design_canvas();
    let mut theirs = make_frame("theirs", DesignFrameKind::Note);
    theirs.text = Some(String::new());
    proj.frames = vec![theirs];
    fx.store.save("project", &proj, 0, SaveOptions::default()).await.unwrap();

    let outcome = fx
        .carry
        .carry_async(&DesignCanvasCarryInput {
            chat_id: "chat-1",
            label: "Chat",
            from_workspace_id: "hidden",
            to_workspace_id: "project",
            copied: &[],
        })
        .await
        .unwrap();
    assert_eq!(outcome, DesignCanvasCarryOutcome::Nothing);
    assert!(fx.store.get("project").await.unwrap().chat_pages.is_empty());
}
