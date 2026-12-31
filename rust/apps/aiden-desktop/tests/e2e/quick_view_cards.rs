//! port-of: tests/e2e/quick-view-cards.spec.ts
//!
//! Quick View cards in `aiden-desktop`: collapsing, reload persistence, keyboard and pointer
//! reordering with status announcements, live Git cleanliness visibility, hover grip placement,
//! and opening the workspace folder in the system file manager.

use std::path::Path;
use std::process::Command;

use aiden_core::OpenRequest;
use aiden_desktop::quick_view::{
    QUICK_VIEW_COMPARE_BRANCH_KEY, QUICK_VIEW_OPEN_FOLDER_KEY, QUICK_VIEW_PANEL_KEY, QUICK_VIEW_STATUS_KEY,
    QUICK_VIEW_TOGGLE_KEY, QuickViewSectionId,
};
use aiden_e2e::{AppHarness, Options};

/// Initializes a Git repository with one empty commit; `edits` adds an uncommitted `notes.md`.
fn init_repository(workspace_dir: &Path, edits: bool) {
    let status = Command::new("git").args(["init", "-b", "main"]).arg(workspace_dir).status().expect("git init");
    assert!(status.success(), "git init failed");
    let status = Command::new("git")
        .arg("-C")
        .arg(workspace_dir)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "Fixture"])
        .status()
        .expect("git commit");
    assert!(status.success(), "git commit failed");
    if edits {
        std::fs::write(workspace_dir.join("notes.md"), "Uncommitted edit\n").expect("write notes.md");
    }
}

fn section_order(app: &AppHarness) -> Vec<String> {
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting)
        .filter_map(|e| e.key.as_deref().and_then(|k| k.strip_prefix("quick-view-section-")).map(str::to_owned))
        .collect()
}

fn status_text(app: &AppHarness) -> String {
    app.h.by_key(QUICK_VIEW_STATUS_KEY).and_then(|e| e.info.text).unwrap_or_default()
}

/// Rust-only: what a screen reader is told while a card moves is not drawn over the cards.
#[test]
fn the_line_that_tells_a_cards_place_is_not_drawn() {
    let options = Options { viewport: (1400.0, 900.0), dark: true, ..Options::default() };
    let mut app = AppHarness::launch(options.with_workspace("Aiden E2E workspace"));
    let workspace_dir = app.workspace_dir().to_path_buf();
    init_repository(&workspace_dir, true);
    app.finish_lm_studio_onboarding();
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    app.h.focus("quick-view-grip-changes");
    app.press("Space");
    app.h.settle();
    assert_eq!(status_text(&app), "Picked up Changes, position 2 of 2.");
    app.h.advance(1000.0);
    let Some(told) = app.h.snap() else { return };
    app.h.update(|s, _| s.quick_view.announcement.clear());
    app.h.settle();
    let silent = app.h.snap().expect("the picture");
    let width = told.width as usize;
    let differs = told.rgba.chunks(4).zip(silent.rgba.chunks(4)).enumerate().filter(|(_, (a, b))| a != b);
    let places: Vec<(usize, usize)> = differs.map(|(at, _)| (at % width, at / width)).collect();
    assert!(places.is_empty(), "the line is drawn: {:?} to {:?}, {}", places.first(), places.last(), places.len());
}

/// ts: sections collapse, survive a reload, and reorder by keyboard and pointer
#[test]
fn sections_collapse_survive_a_reload_and_reorder_by_keyboard_and_pointer() {
    let mut app = AppHarness::launch(Options {
        viewport: (1400.0, 900.0),
        ..Options::default().with_workspace("Aiden E2E workspace")
    });
    let workspace_dir = app.workspace_dir().to_path_buf();
    init_repository(&workspace_dir, true);
    app.finish_lm_studio_onboarding();

    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    assert!(app.h.by_key(QUICK_VIEW_PANEL_KEY).is_some(), "Quick View complementary panel must be visible");

    // Every card starts closed; open Changes, then close it again.
    assert_eq!(app.h.by_key(&QuickViewSectionId::Changes.header_key()).and_then(|e| e.info.expanded), Some(false));
    assert!(app.h.by_key(QUICK_VIEW_COMPARE_BRANCH_KEY).is_none());

    app.click_key(&QuickViewSectionId::Changes.header_key());
    assert_eq!(app.h.by_key(&QuickViewSectionId::Changes.header_key()).and_then(|e| e.info.expanded), Some(true));
    assert!(app.h.by_key(QUICK_VIEW_COMPARE_BRANCH_KEY).is_some());

    app.click_key(&QuickViewSectionId::Changes.header_key());
    assert_eq!(app.h.by_key(&QuickViewSectionId::Changes.header_key()).and_then(|e| e.info.expanded), Some(false));
    assert!(app.h.by_key(QUICK_VIEW_COMPARE_BRANCH_KEY).is_none());

    // Uncommitted edit -> Environment and Changes show; no messages/subagents -> Context & Subagents stay out.
    assert_eq!(section_order(&app), vec!["environment", "changes"]);

    // Keyboard reorder: Space picks up, arrows move keeping focus on grip, Escape puts back,
    // Enter picks/drops, End moves to end.
    let grip = "quick-view-grip-changes";
    app.h.focus(grip);
    assert_eq!(app.h.focused().as_deref(), Some(grip));

    app.press("Space");
    assert_eq!(status_text(&app), "Picked up Changes, position 2 of 2.");

    app.press("ArrowUp");
    assert_eq!(section_order(&app), vec!["changes", "environment"]);
    assert_eq!(app.h.focused().as_deref(), Some(grip));
    assert_eq!(status_text(&app), "Changes, position 1 of 2.");

    app.press("Escape");
    assert_eq!(section_order(&app), vec!["environment", "changes"]);
    assert_eq!(app.h.focused().as_deref(), Some(grip));
    assert_eq!(status_text(&app), "Moved Changes back to position 2 of 2.");
    assert!(app.h.by_key(QUICK_VIEW_PANEL_KEY).is_some());

    app.press("Enter");
    app.press("ArrowUp");
    app.press("Enter");
    assert_eq!(section_order(&app), vec!["changes", "environment"]);
    assert_eq!(app.h.focused().as_deref(), Some(grip));
    assert_eq!(status_text(&app), "Dropped Changes at position 1 of 2.");

    app.press("Space");
    app.press("End");
    app.press("Space");
    assert_eq!(section_order(&app), vec!["environment", "changes"]);

    // Pointer: drag Changes above Environment.
    let from = app.h.by_key(grip).expect("Changes grip").info.rect;
    let target = app.h.by_key("quick-view-section-environment").expect("Environment card").info.rect;
    let sx = from[0] + from[2] / 2.0;
    let sy = from[1] + from[3] / 2.0;
    let ty = target[1] - 20.0;
    app.h.rt.pointer_move(sx, sy);
    app.pump();
    assert!(app.h.by_key(grip).expect("grip hovered").info.opacity > 0.0);
    app.h.rt.pointer_down(sx, sy);
    app.pump();
    for step in 1..=12 {
        let y = sy + (ty - sy) * (step as f32 / 12.0);
        app.h.rt.pointer_move(sx, y);
        app.pump();
    }
    app.h.rt.pointer_up(sx, ty);
    app.pump();
    assert_eq!(section_order(&app), vec!["changes", "environment"]);

    // Open Environment card, then relaunch/reload: Quick View stays open with the same order and expanded card.
    app.click_key(&QuickViewSectionId::Environment.header_key());
    assert_eq!(app.h.by_key(&QuickViewSectionId::Environment.header_key()).and_then(|e| e.info.expanded), Some(true));

    let mut reopened = app.relaunch();
    reopened.wait_until("Quick View restored after reload", |a| a.h.by_key(QUICK_VIEW_PANEL_KEY).is_some());
    assert_eq!(section_order(&reopened), vec!["changes", "environment"]);
    assert_eq!(reopened.h.by_key(&QuickViewSectionId::Changes.header_key()).and_then(|e| e.info.expanded), Some(false));
    assert_eq!(
        reopened.h.by_key(&QuickViewSectionId::Environment.header_key()).and_then(|e| e.info.expanded),
        Some(true)
    );
}

/// ts: Changes leaves once the repository is clean, with no commits to push or a PR
#[test]
fn changes_leaves_once_the_repository_is_clean_with_no_commits_to_push_or_a_pr() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let workspace_dir = app.workspace_dir().to_path_buf();
    init_repository(&workspace_dir, true);
    let add = Command::new("git").arg("-C").arg(&workspace_dir).args(["add", "notes.md"]).status().expect("git add");
    assert!(add.success());
    app.finish_lm_studio_onboarding();

    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    assert_eq!(
        app.h.by_key(&QuickViewSectionId::Environment.header_key()).and_then(|e| e.info.description),
        Some("main".to_owned()),
    );
    assert!(app.h.by_key("quick-view-section-changes").is_some());

    let rm = Command::new("git")
        .arg("-C")
        .arg(&workspace_dir)
        .args(["rm", "-q", "-f", "notes.md"])
        .status()
        .expect("git rm");
    assert!(rm.success());

    // Advance past the 1s poll interval so Quick View refreshes git status.
    app.advance_clock(1_500);
    app.wait_until("Changes card leaves once repo is clean", |a| a.h.by_key("quick-view-section-changes").is_none());
    assert!(app.h.by_key(&QuickViewSectionId::Environment.header_key()).is_some());
}

/// ts: the grip sits at the right edge and appears on hover
#[test]
fn the_grip_sits_at_the_right_edge_and_appears_on_hover() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let workspace_dir = app.workspace_dir().to_path_buf();
    init_repository(&workspace_dir, false);
    app.finish_lm_studio_onboarding();

    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    let card_key = "quick-view-section-environment";
    let grip_key = "quick-view-grip-environment";
    assert!(app.h.by_key(card_key).is_some());

    // Move pointer away from the card first so the grip hides.
    app.h.rt.pointer_move(0.0, 0.0);
    app.wait_until("grip hidden when unhovered", |a| a.h.by_key(grip_key).is_some_and(|e| e.info.opacity <= 0.01));

    // Hover the card so the grip appears.
    app.h.hover(card_key);
    app.wait_until("grip visible on card hover", |a| a.h.by_key(grip_key).is_some_and(|e| e.info.opacity > 0.9));

    let card = app.h.by_key(card_key).expect("card").info.rect;
    let grip = app.h.by_key(grip_key).expect("grip").info.rect;
    let right_gap = (card[0] + card[2]) - (grip[0] + grip[2]);
    assert!(right_gap < 16.0, "expected grip within 16px of card right edge, got {right_gap}px");
}

/// ts: the Environment card's header shows the workspace folder in the file manager
#[test]
fn the_environment_card_s_header_shows_the_workspace_folder_in_the_file_manager() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let workspace_dir = app.workspace_dir().to_path_buf();
    app.finish_lm_studio_onboarding();

    app.click_key(QUICK_VIEW_TOGGLE_KEY);

    let open_btn = app.h.by_key(QUICK_VIEW_OPEN_FOLDER_KEY).expect("open workspace folder button");
    let label = open_btn.info.label.as_deref().unwrap_or("");
    assert!(
        label == "Show Aiden E2E workspace in Finder" || label == "Show Aiden E2E workspace in Files",
        "unexpected open folder button label: {label:?}",
    );

    app.click_key(QUICK_VIEW_OPEN_FOLDER_KEY);

    let opened = app.opener.requests();
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0], OpenRequest::Reveal(workspace_dir));
}

/// Rust-only: leaving a held card's grip puts the card back (`useReorderDraft`'s blur).
#[test]
fn a_held_card_goes_back_when_focus_leaves_its_grip() {
    let mut app = AppHarness::launch(Options {
        viewport: (1400.0, 900.0),
        ..Options::default().with_workspace("Aiden E2E workspace")
    });
    let workspace_dir = app.workspace_dir().to_path_buf();
    init_repository(&workspace_dir, true);
    app.finish_lm_studio_onboarding();
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    assert_eq!(section_order(&app), vec!["environment", "changes"]);

    app.h.focus("quick-view-grip-changes");
    app.press("Space");
    app.press("ArrowUp");
    assert_eq!(section_order(&app), vec!["changes", "environment"]);
    app.h.focus(&QuickViewSectionId::Environment.header_key());
    app.pump();
    assert_eq!(section_order(&app), vec!["environment", "changes"]);
    assert_eq!(status_text(&app), "Moved Changes back to position 2 of 2.");
}
