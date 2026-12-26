//! How the panel opens and closes (`bot-workbench.tsx:366-374`, `workbench-panel.tsx:466-476`).

use aiden_e2e::AppHarness;

use super::{TOGGLE, is_open, planner};

const ROOM: &str = "bot-side-panel-room";

fn rect(app: &AppHarness, key: &str) -> Option<[f32; 4]> {
    let end = format!("/{key}");
    app.h.elements().into_iter().find(|e| e.key.as_deref() == Some(key) || e.path.ends_with(&end)).map(|e| e.rect)
}

fn room(app: &AppHarness) -> f32 {
    rect(app, ROOM).expect("the panel's room")[2]
}

/// rust-only: the room beside the chat eases open and shut, and the panel slides in over it.
#[test]
fn the_panel_eases_open_and_shut_beside_the_chat() {
    let mut app = planner();
    app.h.settle();
    assert_eq!(room(&app), 0.0);
    app.click_key(TOGGLE);
    app.h.advance(40.0);
    let (opening, sliding) = (room(&app), rect(&app, "bot-side-panel").expect("the panel")[0]);
    app.h.settle();
    let (open, landed) = (room(&app), rect(&app, "bot-side-panel").expect("the panel")[0]);
    assert!(opening > 0.0 && opening < open, "{opening} on the way to {open}");
    assert!(sliding > landed, "{sliding} on the way to {landed}");
    app.click_button("Close Bot panel");
    app.h.advance(40.0);
    let closing = room(&app);
    assert!(closing > 0.0 && closing < open, "{closing} on the way back");
    app.h.settle();
    assert_eq!(room(&app), 0.0);
    assert!(!is_open(&app));
}

/// rust-only: with reduced motion both are at once.
#[test]
fn with_reduced_motion_the_panel_opens_and_closes_at_once() {
    let mut app = planner();
    app.h.update(|s, _| s.applied.reduce_motion = true);
    app.h.settle();
    app.click_key(TOGGLE);
    let (opened, at) = (room(&app), rect(&app, "bot-side-panel").expect("the panel")[0]);
    app.h.settle();
    assert_eq!((room(&app), rect(&app, "bot-side-panel").expect("the panel")[0]), (opened, at));
    assert!(opened > 0.0);
    app.click_button("Close Bot panel");
    assert_eq!(room(&app), 0.0);
}
