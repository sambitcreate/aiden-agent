//! End-to-end verification for Wave 3 W3-5:
//! - AT-safe Type-to-Compose (`type_to_compose`): printable keys & paste chord focus composer,
//!   while Space, F6, modals, menus, drawers, transcript text selection, AccessKit/reading mode,
//!   modifier chords, and IME composition strictly block stray-key capture.
//! - Warm-streak sidebar hover previews (`HoverPreview`): 750 ms cold delay, 0 ms warm streak
//!   within 500 ms, local metadata rendering, menu suppression, and zero stale `region_warnings`.

use aiden_chats::{AppendMeta, NewChat};
use aiden_core::Platform;
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options};
use aiden_json::{Value, json};
use aiden_shell::host::OpenMenu;
use aiden_shell::hover_preview::{COLD_DELAY_MS, HOVER_PREVIEW_KEY};
use aiden_shell::sidebar::chat_key;
use rune::{Key, KeyEvent, Mods};

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

fn active_workspace_id(app: &AppHarness) -> String {
    app.state().composer_snap.active_workspace_id.clone().expect("active workspace id")
}

fn seed_chat(app: &mut AppHarness, workspace_id: &str, id: &str, title: &str, reply: &str) -> String {
    std::fs::create_dir_all(app.paths().user_data.join("chats")).expect("create chats dir");
    let chat = app
        .state()
        .services
        .chats
        .create(NewChat {
            id: Some(id.to_owned()),
            title: Some(title.to_owned()),
            workspace_id: Some(workspace_id.to_owned()),
            ..Default::default()
        })
        .expect("create seeded chat");
    let chat_id = chat.get("id").and_then(Value::as_str).expect("chat id").to_owned();
    app.state()
        .services
        .chats
        .append_message(&chat_id, &json!({ "role": "user", "content": "Hello Aiden" }), AppendMeta::default())
        .expect("append user message");
    app.state()
        .services
        .chats
        .append_message(&chat_id, &json!({ "role": "assistant", "content": reply }), AppendMeta::default())
        .expect("append assistant message");
    app.clock.advance(1_000);
    app.h.update(|s, _| {
        s.reload_chats();
        s.sync();
    });
    app.pump();
    chat_id
}

fn blur_composer(app: &mut AppHarness) {
    app.h.update(|s, tx| {
        s.composer.edit.focused = false;
        tx.blur();
    });
    app.pump();
    assert!(
        !app.state().composer.edit.focused && app.h.focused_node().is_none_or(|n| n.key() != COMPOSER_INPUT_KEY),
        "composer must be unfocused before type-to-compose check"
    );
}

fn send_text_key(app: &mut AppHarness, ch: &str) {
    app.h.rt.key(KeyEvent { key: Key::Text(ch.to_owned()), mods: Mods::default() });
    app.pump();
}

fn send_paste_chord(app: &mut AppHarness) {
    let mods = if Platform::current() == Platform::MacOs {
        Mods { cmd: true, ..Mods::default() }
    } else {
        Mods { ctrl: true, ..Mods::default() }
    };
    app.h.rt.key(KeyEvent { key: Key::Command('v'), mods });
    app.pump();
    app.pump();
}

fn element_center(app: &AppHarness, key: &str) -> (f32, f32) {
    let info = app
        .h
        .elements()
        .into_iter()
        .find(|e| !e.inert && e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
        .unwrap_or_else(|| panic!("missing element `{key}`"));
    (info.rect[0] + info.rect[2] * 0.5, info.rect[1] + info.rect[3] * 0.5)
}

#[test]
fn printable_key_focuses_composer_while_space_and_f6_remain_unaffected() {
    let mut app = launched();
    blur_composer(&mut app);

    // Space must never steal focus to the composer.
    app.h.rt.key(KeyEvent { key: Key::Text(" ".to_owned()), mods: Mods::default() });
    app.pump();
    assert_eq!(app.state().composer.edit.text, "", "Space must not insert into composer");
    assert!(!app.state().composer.edit.focused, "Space must not focus composer");

    // F6 area navigation remains unaffected.
    app.h.rt.key(KeyEvent { key: Key::Function(6), mods: Mods::default() });
    app.pump();
    assert_eq!(app.state().composer.edit.text, "");

    // Ordinary printable key focuses composer and inserts text.
    blur_composer(&mut app);
    send_text_key(&mut app, "h");
    assert!(app.state().composer.edit.focused, "printable key must focus composer");
    assert_eq!(app.state().composer.edit.text, "h");
}

/// rust-only: a slash typed anywhere is the person's, so it opens the commands like one typed in the box
#[test]
fn a_slash_typed_outside_the_composer_opens_the_commands() {
    let mut app = launched();
    blur_composer(&mut app);
    send_text_key(&mut app, "/");
    assert_eq!(app.state().composer.edit.text, "/");
    app.wait_until("the commands", |a| a.h.by_role("listbox", "Slash commands").is_some());
}

#[test]
fn guards_block_type_to_compose_for_modal_menu_drawer_selection_a11y_modifier_and_ime() {
    let mut app = launched();
    let ws = active_workspace_id(&app);
    let chat_id = seed_chat(&mut app, &ws, "ttc-guard-chat", "Guard chat", "Selectable transcript sentence here.");
    app.click_key(&chat_key(&chat_id));
    app.wait_until("transcript shows assistant reply", |a| a.has_text_containing("Selectable transcript sentence"));

    // 1. Open modal (command palette) blocks type-to-compose.
    blur_composer(&mut app);
    app.press("mod+k");
    app.wait_until("palette open", |a| a.state().command_palette.is_some());
    send_text_key(&mut app, "q");
    assert_eq!(app.state().composer.edit.text, "", "open modal must block type-to-compose");
    app.press("Escape");
    app.wait_until("palette closed", |a| a.state().command_palette.is_none());

    // 2. Open menu blocks type-to-compose.
    blur_composer(&mut app);
    app.h.update(|s, _| s.shell.open_menu(OpenMenu::Organize, false));
    app.pump();
    send_text_key(&mut app, "m");
    assert_eq!(app.state().composer.edit.text, "", "open menu must block type-to-compose");
    app.h.update(|s, _| s.shell.close_menu());
    app.pump();

    // 3. Open drawer (design logs drawer) blocks type-to-compose.
    blur_composer(&mut app);
    app.h.update(|s, _| s.design_pane.logs_drawer.open = true);
    app.pump();
    send_text_key(&mut app, "d");
    assert_eq!(app.state().composer.edit.text, "", "open drawer must block type-to-compose");
    app.h.update(|s, _| s.design_pane.logs_drawer.open = false);
    app.pump();

    // 4. Transcript text selection blocks type-to-compose.
    blur_composer(&mut app);
    let reply_key = app
        .h
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref().is_some_and(|t| t.contains("Selectable transcript sentence")))
        .and_then(|e| e.key)
        .expect("assistant reply text element");
    app.h.update(move |_, tx| tx.select_all_text(&reply_key));
    app.pump();
    assert!(app.h.rt.text_selection().is_some(), "transcript text selection should be active");
    send_text_key(&mut app, "s");
    assert_eq!(app.state().composer.edit.text, "", "active text selection must block type-to-compose");
    app.h.update(|_, tx| tx.clear_text_selection());
    app.pump();

    // 5. AccessKit / screen-reader reading mode blocks type-to-compose.
    blur_composer(&mut app);
    app.h.update(|s, _| s.shell.a11y_active = true);
    app.pump();
    send_text_key(&mut app, "a");
    assert_eq!(app.state().composer.edit.text, "", "a11y_active must block type-to-compose");
    app.h.update(|s, _| s.shell.a11y_active = false);
    app.pump();

    // 6. Focused document/transcript reading landmark (`conversation`) blocks type-to-compose.
    blur_composer(&mut app);
    app.h.focus("conversation");
    app.pump();
    assert!(
        app.h.focused_node().is_some_and(|n| n.key().ends_with("conversation")),
        "conversation landmark should hold focus"
    );
    send_text_key(&mut app, "r");
    assert_eq!(app.state().composer.edit.text, "", "focused reading landmark must block type-to-compose");

    // 7. Modifier chord blocks type-to-compose.
    blur_composer(&mut app);
    app.h.rt.key(KeyEvent { key: Key::Text("x".to_owned()), mods: Mods { alt: true, ..Mods::default() } });
    app.pump();
    assert_eq!(app.state().composer.edit.text, "", "modifier chord must block type-to-compose");

    // 8. IME composition active blocks type-to-compose.
    blur_composer(&mut app);
    app.h.rt.state.composer.edit.ime(&rune::Ime::Preedit("に".to_owned(), Some((0, 3)), Vec::new()));
    assert!(app.state().composer.edit.is_composing(), "composer IME preedit should be active");
    send_text_key(&mut app, "n");
    assert_eq!(app.state().composer.edit.text, "", "IME composition must block type-to-compose");
    app.h.rt.state.composer.edit.cancel_composition();
    app.pump();

    // 9. With all guards clear, normal printable key routes into the composer.
    blur_composer(&mut app);
    send_text_key(&mut app, "z");
    assert!(app.state().composer.edit.focused);
    assert_eq!(app.state().composer.edit.text, "z");
}

#[test]
fn paste_chord_focuses_composer_and_pastes_when_unfocused_and_unguarded() {
    let mut app = launched();
    let clipboard = rune::clipboard::memory();
    clipboard.set_text("pasted via type-to-compose");
    app.h.rt.use_clipboard(&clipboard);

    // Blocked when a11y_active is set.
    blur_composer(&mut app);
    app.h.update(|s, _| s.shell.a11y_active = true);
    app.pump();
    send_paste_chord(&mut app);
    assert_eq!(app.state().composer.edit.text, "", "a11y_active must block paste-to-compose");
    app.h.update(|s, _| s.shell.a11y_active = false);
    app.pump();

    // Permitted when unfocused with all guards clear.
    blur_composer(&mut app);
    send_paste_chord(&mut app);
    assert!(app.state().composer.edit.focused, "paste chord must focus composer");
    assert_eq!(app.state().composer.edit.text, "pasted via type-to-compose");
}

#[test]
fn sidebar_hover_preview_uses_750ms_cold_delay_0ms_warm_streak_and_menu_suppression() {
    let mut app = launched();
    let ws = active_workspace_id(&app);
    let c1 = seed_chat(&mut app, &ws, "hp-chat-1", "First long preview chat title", "Reply one");
    let c2 = seed_chat(&mut app, &ws, "hp-chat-2", "Second warm streak chat title", "Reply two");

    let k1 = chat_key(&c1);
    let k2 = chat_key(&c2);
    let (x1, y1) = element_center(&app, &k1);
    let (x2, y2) = element_center(&app, &k2);

    // Cold hover on chat 1: hidden before 750 ms.
    app.h.rt.pointer_move(x1, y1);
    app.pump();
    assert!(app.h.by_key(HOVER_PREVIEW_KEY).is_none(), "preview must not show at 0 ms cold");

    // Advance 400 ms (< 750 ms): still hidden.
    app.advance_clock(400);
    assert!(app.h.by_key(HOVER_PREVIEW_KEY).is_none(), "preview must not show at 400 ms cold");

    // Advance past 750 ms: preview appears with local metadata.
    app.advance_clock(COLD_DELAY_MS as u64 + 50);
    assert!(app.h.by_key(HOVER_PREVIEW_KEY).is_some(), "preview must appear after 750 ms cold delay");
    assert!(app.has_text("First long preview chat title"));
    assert!(app.has_text_containing("Aiden E2E workspace"));

    // Glide to chat 2 while showing: switches at 0 ms!
    app.h.rt.pointer_move(x2, y2);
    app.pump();
    assert!(app.h.by_key(HOVER_PREVIEW_KEY).is_some(), "gliding to another row keeps preview visible at 0 ms");
    assert!(app.has_text("Second warm streak chat title"));

    // Leave sidebar rows, wait 200 ms (< 500 ms warm window), then enter chat 1: shows at 0 ms!
    app.h.rt.pointer_move(900.0, 400.0);
    app.pump();
    assert!(app.h.by_key(HOVER_PREVIEW_KEY).is_none(), "leaving rows hides preview");
    app.advance_clock(200);
    app.h.rt.pointer_move(x1, y1);
    app.pump();
    assert!(app.h.by_key(HOVER_PREVIEW_KEY).is_some(), "re-entering within 500 ms warm window shows at 0 ms");

    // Opening a sidebar menu suppresses the preview immediately.
    app.h.update(|s, _| s.shell.open_menu(OpenMenu::Organize, false));
    app.pump();
    assert!(app.h.by_key(HOVER_PREVIEW_KEY).is_none(), "open menu must suppress hover preview");
    app.h.update(|s, _| s.shell.close_menu());
    app.pump();

    // Opening a desktop modal (command palette) also suppresses the preview immediately.
    app.h.rt.pointer_move(x1, y1);
    app.pump();
    app.advance_clock(COLD_DELAY_MS as u64 + 50);
    assert!(app.h.by_key(HOVER_PREVIEW_KEY).is_some(), "preview re-opens after cold delay");
    app.press("mod+k");
    app.wait_until("palette open", |a| a.state().command_palette.is_some());
    assert!(app.h.by_key(HOVER_PREVIEW_KEY).is_none(), "desktop modal must suppress hover preview");
    app.press("Escape");
    app.wait_until("palette closed", |a| a.state().command_palette.is_none());
}

#[test]
fn live_assistive_technology_blocks_typing_and_paste_without_test_flag() {
    let mut app = launched();
    let clipboard = rune::clipboard::memory();
    clipboard.set_text("should not paste under AT");
    app.h.rt.use_clipboard(&clipboard);

    // Activate Rune's real AccessKit tree so `tx.assistive_technology()` returns `true`
    // while `s.shell.a11y_active` stays `false`.
    let mut link = rune::AccessibilityLink::new();
    link.activate();
    let _ = link.service(&mut app.h.rt, "Aiden");
    assert!(!app.state().shell.a11y_active, "test flag must remain false");

    blur_composer(&mut app);
    send_text_key(&mut app, "a");
    assert_eq!(app.state().composer.edit.text, "", "live tx.assistive_technology() must block printable keys");
    assert!(!app.state().composer.edit.focused, "live tx.assistive_technology() must not steal focus");

    send_paste_chord(&mut app);
    assert_eq!(app.state().composer.edit.text, "", "live tx.assistive_technology() must block paste chord");
    assert!(!app.state().composer.edit.focused, "live tx.assistive_technology() must not focus on paste");
}
