//! port-of: renderer/components/quick-view-section.test.tsx
//!
//! One Quick View card: collapsing, Open in sidebar, and pointer drags. The TS cases mount a
//! stubbed card; these use the real Changes card, the short one in the middle of three.

use std::path::Path;
use std::process::Command;

use aiden_desktop::quick_view::{
    QUICK_VIEW_COMPARE_BRANCH_KEY, QUICK_VIEW_TOGGLE_KEY, QuickViewLayout, QuickViewSectionId,
};
use aiden_e2e::{AppHarness, Options};

use crate::quick_view_component_cards::card_titles;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .output()
        .expect("run git");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// Quick View with Environment (open, so tall), Changes (+12 −3), and Context.
fn three_cards() -> AppHarness {
    let mut app = AppHarness::launch(Options {
        viewport: (1400.0, 900.0),
        ..Options::default().with_workspace("Aiden E2E workspace")
    });
    let dir = app.workspace_dir().to_path_buf();
    git(&dir, &["init", "-b", "main"]);
    std::fs::write(dir.join("notes.md"), "one\ntwo\nthree\n").expect("write notes.md");
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-m", "Fixture"]);
    let twelve: String = (1..=12).map(|n| format!("line {n}\n")).collect();
    std::fs::write(dir.join("notes.md"), twelve).expect("edit notes.md");
    app.finish_lm_studio_onboarding();
    app.send("Give this chat a context");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    app.wait_until("three cards", |a| card_titles(a) == ["Environment", "Changes", "Context"]);
    app.click_key(&QuickViewSectionId::Environment.header_key());
    settle(&mut app);
    app
}

fn settle(app: &mut AppHarness) {
    for _ in 0..60 {
        app.pump();
    }
}

fn expanded(app: &AppHarness) -> Option<bool> {
    app.h.by_key(&QuickViewSectionId::Changes.header_key()).and_then(|e| e.info.expanded)
}

fn top(app: &AppHarness, id: QuickViewSectionId) -> f32 {
    app.h.by_key(&id.section_key()).expect("the card").info.rect[1]
}

fn layout(app: &AppHarness) -> QuickViewLayout {
    app.state().quick_view.layout.clone()
}

/// The middle of the Changes grip.
fn grip(app: &mut AppHarness) -> (f32, f32) {
    let [x, y, w, h] = app.h.by_key(&QuickViewSectionId::Changes.grip_key()).expect("the grip").info.rect;
    app.h.rt.pointer_move(x + w / 2.0, y + h / 2.0);
    app.pump();
    (x + w / 2.0, y + h / 2.0)
}

/// ts: collapsing hides the rows from the accessibility tree and reports the state
#[test]
fn collapsing_hides_the_rows_from_the_accessibility_tree_and_reports_the_state() {
    let mut app = three_cards();
    let header = QuickViewSectionId::Changes.header_key();
    app.click_key(&header);
    assert_eq!(expanded(&app), Some(true));
    assert!(app.h.by_key(QUICK_VIEW_COMPARE_BRANCH_KEY).is_some());

    app.click_key(&header);
    assert_eq!(expanded(&app), Some(false));
    settle(&mut app);
    // Gone rather than inert: nothing of the body can take focus.
    assert!(!app.h.elements().iter().any(|e| e.key.as_deref() == Some(QUICK_VIEW_COMPARE_BRANCH_KEY)));
    let described = app.h.by_key(&header).and_then(|e| e.info.description).unwrap_or_default();
    assert!(
        described.contains("12 known additions") && described.contains("3 known deletions"),
        "the collapsed header describes its summary in words: {described:?}"
    );

    app.click_key(&header);
    assert_eq!(expanded(&app), Some(true));
    assert!(app.h.by_key(QUICK_VIEW_COMPARE_BRANCH_KEY).is_some());
}

/// ts: the Open in sidebar button opens the tool without collapsing the card
#[test]
fn the_open_in_sidebar_button_opens_the_tool_without_collapsing_the_card() {
    let mut app = three_cards();
    app.click_key(&QuickViewSectionId::Changes.header_key());
    assert_eq!(expanded(&app), Some(true));
    app.click_button("Open Changes in sidebar");
    assert!(app.state().environment_ui.tools_open);
    assert_eq!(app.state().environment_ui.active_tab, aiden_desktop::environment_ui::EnvironmentTab::Review);
    assert!(app.state().quick_view.layout.is_expanded(QuickViewSectionId::Changes));
}

/// ts: dragging the grip past the next card's midpoint drops it there and clears the preview
#[test]
fn dragging_the_grip_past_the_next_card_s_midpoint_drops_it_there_and_clears_the_preview() {
    let mut app = three_cards();
    let (x, y) = grip(&mut app);
    let (changes, context) = (top(&app, QuickViewSectionId::Changes), top(&app, QuickViewSectionId::Context));
    app.h.rt.pointer_down(x, y);
    app.h.rt.pointer_move(x, y + 2.0);
    settle(&mut app);
    assert_eq!(top(&app, QuickViewSectionId::Changes), changes, "moves under the 4px threshold do not start a drag");
    assert_eq!(top(&app, QuickViewSectionId::Context), context);

    app.h.rt.pointer_move(x, y + 80.0);
    settle(&mut app);
    assert!(top(&app, QuickViewSectionId::Changes) > changes + 20.0, "the card follows the pointer");
    assert!(top(&app, QuickViewSectionId::Context) < context - 20.0, "the passed card steps aside");
    assert_eq!(card_titles(&app), ["Environment", "Changes", "Context"], "nothing moves until the drop");

    app.h.rt.pointer_up(x, y + 80.0);
    settle(&mut app);
    assert_eq!(card_titles(&app), ["Environment", "Context", "Changes"]);
    // Both cards rest in their new slots.
    assert!((top(&app, QuickViewSectionId::Context) - changes).abs() < 1.0);
    let context_rect = app.h.by_key(&QuickViewSectionId::Context.section_key()).expect("Context").info.rect;
    assert!((top(&app, QuickViewSectionId::Changes) - (context_rect[1] + context_rect[3] + 8.0)).abs() < 1.0);
}

/// ts: a drag that returns to its own slot or is cancelled does not move the section
#[test]
fn a_drag_that_returns_to_its_own_slot_or_is_cancelled_does_not_move_the_section() {
    let mut app = three_cards();
    let before = layout(&app);
    let (changes, environment) = (top(&app, QuickViewSectionId::Changes), top(&app, QuickViewSectionId::Environment));
    let (x, y) = grip(&mut app);

    app.h.rt.pointer_down(x, y);
    app.h.rt.pointer_move(x, y - 160.0);
    settle(&mut app);
    assert!(top(&app, QuickViewSectionId::Environment) > environment + 20.0, "Environment steps aside");
    app.h.rt.pointer_move(x, y + 6.0);
    settle(&mut app);
    assert!((top(&app, QuickViewSectionId::Environment) - environment).abs() < 1.0);
    app.h.rt.pointer_up(x, y + 6.0);
    settle(&mut app);
    assert_eq!(layout(&app), before);

    app.h.rt.pointer_down(x, y);
    app.h.rt.pointer_move(x, y - 160.0);
    settle(&mut app);
    assert!(top(&app, QuickViewSectionId::Environment) > environment + 20.0);
    app.h.rt.cancel_pointer();
    settle(&mut app);
    assert_eq!(layout(&app), before);
    assert_eq!(card_titles(&app), ["Environment", "Changes", "Context"]);
    assert!((top(&app, QuickViewSectionId::Environment) - environment).abs() < 1.0);
    assert!((top(&app, QuickViewSectionId::Changes) - changes).abs() < 1.0);
}
