//! port-of: renderer/components/chat-top-bar-presence.test.tsx
//!
//! The header's presence cases drive the real desktop app: the tool strip's presence scope is
//! the open chat, folder access comes from the workspace's stored permission, and a focused
//! tool that leaves hands focus to its neighbour.

use aiden_chats::NewChat;
use aiden_core::Platform;
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options};
use aiden_json::Value;
use aiden_shell::host::TopBarToolTab;
use aiden_shell::top_bar::{TERMINAL_TOGGLE_KEY, TOOLS_MENU_KEY, tool_button_key};
use aiden_shell_core::route::Route;

fn launched() -> AppHarness {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_platform(Platform::MacOs));
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();
    app.fill(COMPOSER_INPUT_KEY, "Presence check");
    app.click_button("Send message");
    app.wait_until("chat title menu", |a| a.state().top.persisted && a.state().top.chat_id.is_some());
    // Finish the window's own entrance so the strip's opacity is the strip's own.
    app.advance_clock(500);
    app.h.settle();
    app.pump();
    app
}

fn workspace_id(app: &AppHarness) -> String {
    app.state().composer_snap.active_workspace_id.clone().expect("active workspace")
}

fn set_access(app: &mut AppHarness, permission: &str) {
    let ws = workspace_id(app);
    let permission = permission.to_owned();
    app.h.update(move |s, _| s.set_workspace_permission(&ws, &permission));
    app.pump();
}

fn chat_suffix(app: &AppHarness) -> String {
    app.state().top.chat_id.clone().unwrap_or_default()
}

fn presence_key(tool: &str, chat: &str) -> String {
    format!("{tool}-presence-{chat}")
}

fn opacity(app: &AppHarness, key: &str) -> Option<f32> {
    app.h
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
        .map(|e| e.opacity)
}

/// The strip control's opacity relative to the chat page it sits in: a page-level fade (the
/// window's own entrance) is not the tool strip's entrance.
fn strip_opacity(app: &AppHarness, key: &str) -> Option<f32> {
    let page = opacity(app, "chat-body").filter(|p| *p > 0.01)?;
    opacity(app, key).map(|o| (o / page).min(1.0))
}

fn new_chat_in_workspace(app: &mut AppHarness, title: &str) -> String {
    let ws = workspace_id(app);
    let created = app
        .state()
        .services
        .chats
        .create(NewChat { title: Some(title.to_owned()), workspace_id: Some(ws), ..NewChat::default() })
        .expect("create chat");
    let id = created.get("id").and_then(Value::as_str).expect("chat id").to_owned();
    let target = id.clone();
    app.h.update(move |s, _| {
        s.reload_chats();
        s.navigate(Route::Chat { chat_id: target.clone() });
    });
    app.pump();
    app.wait_until("the other chat", |a| a.state().top.chat_id.as_deref() == Some(id.as_str()));
    // The chat page's own entrance is not the tool strip's: settle it before timing the strip.
    app.h.settle();
    app.pump();
    id
}

/// ts: turning access on slides Terminal and Files in; a first render or another chat does not animate
#[test]
fn turning_access_on_slides_terminal_and_files_in_first_render_or_chat_switch_does_not_animate() {
    let mut app = launched();
    let chat = chat_suffix(&app);
    let term = presence_key(TERMINAL_TOGGLE_KEY, &chat);
    let files = presence_key(&tool_button_key(TopBarToolTab::Files), &chat);

    // The first render is still.
    assert_eq!(strip_opacity(&app, &term), Some(1.0), "the first render is still");
    assert_eq!(strip_opacity(&app, &files), Some(1.0), "the first render is still");

    // Access off mid-chat: both leave.
    set_access(&mut app, "none");
    app.wait_until("Terminal out of the header", |a| a.h.by_role("button", "Show terminal").is_none());
    assert!(app.h.by_role("button", "Show Files").is_none());

    // Access on mid-chat: both slide in.
    set_access(&mut app, "ask");
    let term_now = opacity(&app, &term).expect("Terminal presence");
    let files_now = opacity(&app, &files).expect("Files presence");
    assert!(term_now < 1.0, "access on mid-chat slides Terminal in: {term_now}");
    assert!(files_now < 1.0, "access on mid-chat slides Files in: {files_now}");
    app.advance_clock(400);
    app.h.settle();
    app.pump();
    assert_eq!(opacity(&app, &term), Some(1.0));
    assert_eq!(opacity(&app, &files), Some(1.0));

    // Another chat lands the next chat's header at once (the scope reset skips the entrance).
    let _other = new_chat_in_workspace(&mut app, "Second chat");
    let next = chat_suffix(&app);
    assert_ne!(next, chat, "the chat switched");
    assert_eq!(
        strip_opacity(&app, &presence_key(TERMINAL_TOGGLE_KEY, &next)),
        Some(1.0),
        "no entrance animation on a switch"
    );
    assert_eq!(
        strip_opacity(&app, &presence_key(&tool_button_key(TopBarToolTab::Files), &next)),
        Some(1.0),
        "no entrance animation on a switch"
    );
}

/// ts: a button leaving mid-chat can't be used on its way out and hands focus to its neighbour
#[test]
fn a_button_leaving_mid_chat_cant_be_used_on_its_way_out_and_hands_focus_to_its_neighbour() {
    let mut app = launched();
    let chat = chat_suffix(&app);
    let files_key = tool_button_key(TopBarToolTab::Files);
    let files_presence = presence_key(&files_key, &chat);

    app.h.focus(&files_key);
    app.pump();
    assert_eq!(app.h.focused().as_deref(), Some(files_key.as_str()));
    set_access(&mut app, "none");
    app.pump();

    let leaving = app
        .h
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k == files_presence || k.ends_with(&format!("/{files_presence}"))))
        .expect("it stays for its slide-out");
    assert!(leaving.exiting, "it is exiting");
    assert!(leaving.inert, "it can't be clicked or focused while it goes");
    assert_eq!(app.h.focused().as_deref(), Some(TOOLS_MENU_KEY), "focus moves to the next control, not the page");

    app.h.settle();
    assert!(app.h.by_key(&files_key).is_none(), "then it is gone");
}

/// ts: a chat switch mid-slide shows the next chat's header at once
#[test]
fn a_chat_switch_mid_slide_shows_the_next_chats_header_at_once() {
    let mut app = launched();
    let first = chat_suffix(&app);
    set_access(&mut app, "none");
    app.wait_until("Terminal out of the header", |a| a.h.by_role("button", "Show terminal").is_none());
    let other = new_chat_in_workspace(&mut app, "Second chat");

    // Files starts sliding in.
    set_access(&mut app, "ask");
    let sliding = opacity(&app, &presence_key(&tool_button_key(TopBarToolTab::Files), &chat_suffix(&app)));
    assert!(sliding.is_some_and(|o| o < 1.0), "Files starts sliding in: {sliding:?}");

    // The next chat has access off: Files must not linger while its slide-in runs out.
    let back = first.clone();
    app.h.update(move |s, _| {
        s.set_workspace_permission(&workspace_id_of(s), "none");
        s.reload_chats();
        s.navigate(Route::Chat { chat_id: back });
    });
    app.pump();
    app.wait_until("the first chat", |a| a.state().top.chat_id.as_deref() == Some(first.as_str()));
    assert!(app.h.by_role("button", "Show Files").is_none(), "gone before the next paint");
    assert!(app.h.by_role("button", "Show terminal").is_none());
    let _ = other;

    // Back with access on it slides in again; a switch to a third chat lands it fully at once.
    set_access(&mut app, "ask");
    assert!(
        opacity(&app, &presence_key(&tool_button_key(TopBarToolTab::Files), &first)).is_some_and(|o| o < 1.0),
        "slides in mid-chat"
    );
    let third = new_chat_in_workspace(&mut app, "Third chat");
    assert!(app.h.by_key(&tool_button_key(TopBarToolTab::Files)).is_some(), "the half-done slide is finished");
    assert_eq!(
        strip_opacity(&app, &presence_key(&tool_button_key(TopBarToolTab::Files), &chat_suffix(&app))),
        Some(1.0),
        "the next chat shows its header at once"
    );
    let _ = third;
}

fn workspace_id_of(s: &aiden_desktop::app::App) -> String {
    s.composer_snap.active_workspace_id.clone().expect("active workspace")
}
