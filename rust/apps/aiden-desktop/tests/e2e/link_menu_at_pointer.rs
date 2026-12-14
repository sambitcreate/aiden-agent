//! Rust-only e2e (the TS twin is `renderer/lib/link-opener.tsx`'s `openContextMenu(event)`,
//! positioned at `clientX`/`clientY`): a chat link's right-click menu opens where the pointer
//! pressed, not at a fixed corner.

use aiden_e2e::{AppHarness, Options, ToolScenario};

/// The menu's rect `[x, y, w, h]`.
fn menu_rect(app: &AppHarness) -> [f32; 4] {
    app.h.by_key(aiden_feature_transcript::link_open::LINK_CONTEXT_MENU_KEY).expect("link menu").info.rect
}

/// The menu hangs from the press: its left edge at the pointer, or (flipped when there is no
/// room to the right, as Radix's collision handling does) its right edge; its top just below.
fn at_pointer(menu: [f32; 4], (x, y): (f32, f32)) -> bool {
    let left = (menu[0] - x).abs() <= 8.0;
    let right = (menu[0] + menu[2] - x).abs() <= 8.0;
    (left || right) && (menu[1] - y).abs() <= 24.0
}

fn right_click(app: &mut AppHarness, (x, y): (f32, f32)) {
    app.h.rt.secondary_down(x, y);
    app.h.rt.secondary_up(x, y);
    app.h.rt.frame(0.0);
    app.pump();
}

#[test]
fn a_chat_link_s_context_menu_opens_at_the_pointer_where_it_was_right_clicked() {
    let mut app = AppHarness::launch(Options::default().with_workspace("prompt-lab"));
    app.finish_lm_studio_onboarding();
    let prompt = "Link menu scenario: share a long link.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![],
            final_text: "Read [the long documentation page about link menus](https://example.test/docs).".to_owned(),
        })
        .expect("enqueue link reply");
    app.send(prompt);
    let name = "the long documentation page about link menus";
    app.wait_until("the link", |a| a.role("link", name).is_some());
    assert_eq!(scenario.state().error, None);
    app.advance_clock(1000);
    let link = app.role("link", name).expect("link");
    let rect = link.info.rect;
    let near = (rect[0] + 6.0, rect[1] + rect[3] / 2.0);
    let far = (rect[0] + rect[2] - 6.0, rect[1] + rect[3] / 2.0);

    right_click(&mut app, near);
    app.wait_until("the link menu", |a| a.role("menuitem", "Copy link").is_some());
    let first = menu_rect(&app);
    assert!(at_pointer(first, near), "menu {first:?}, press {near:?}");
    app.press("Escape");
    app.wait_until("the menu closes", |a| a.role("menuitem", "Copy link").is_none());

    right_click(&mut app, far);
    app.wait_until("the link menu again", |a| a.role("menuitem", "Copy link").is_some());
    let second = menu_rect(&app);
    assert!(at_pointer(second, far), "menu {second:?}, press {far:?}");
    assert!((second[0] - first[0]).abs() > 8.0, "the menu moved with the pointer: {first:?} -> {second:?}");
}
