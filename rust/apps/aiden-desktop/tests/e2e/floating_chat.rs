//! port-of: tests/e2e/floating-chat.spec.ts

use aiden_desktop::quick_chat::state::QuickChatAttachment;
use aiden_desktop::quick_chat::view::{
    ATTACH_DIALOG_KEY, ATTACH_WORKSPACE_BTN_KEY, ATTACHED_WORKSPACE_KEY, EXPAND_MODAL_KEY, INPUT_KEY, MINI_MODAL_KEY,
    SEND_BTN_KEY, STARTER_BAR_KEY, STATUS_PILL_KEY, STOP_BTN_KEY, TARGET_CHIP_KEY,
};
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, E2E_WORKSPACE_ID, Options};
use aiden_keymap::CommandId;
use aiden_shell_core::quick_chat::{
    QUICK_CHAT_STAGE_SIZES_MODAL, QUICK_CHAT_STAGE_SIZES_STARTER, QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER,
    QuickChatWindowMode, RectBounds, compute_quick_chat_initial_bounds, compute_quick_chat_transition_bounds,
};
use aiden_theme::AppearanceMode;
use rune::TextEdit;
use serde_json::Value;

fn launch_seeded() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

fn open_quick_chat(app: &mut AppHarness) {
    // `quickChat:toggle` (the global `quickChat.toggle` shortcut's handler; opens the secondary
    // Quick Chat Rune window without rendering an overlay inside the main window).
    app.h.update(|s, _| {
        assert!(
            aiden_desktop::quick_chat::toggle(s, aiden_shell_core::quick_chat::QuickChatOpenSource::Command),
            "quickChat:toggle must open Quick Chat"
        );
    });
    app.pump();
    assert!(app.quick_chat_visible(), "Quick Chat secondary window must be visible");
    assert!(app.quick_chat.by_key(INPUT_KEY).is_some(), "Quick Chat input must appear in its own window");
    assert!(app.h.by_key(INPUT_KEY).is_none(), "Quick Chat must NOT render as a layer inside the main window");
}

fn main_text(app: &AppHarness) -> String {
    app.h.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join(" ")
}

fn qc_text(app: &AppHarness) -> String {
    app.quick_chat.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join(" ")
}

/// `previewAppearance(page, mode)`: preview the saved appearance with `mode` (no save), which
/// propagates through the Quick Chat bridge to the secondary window.
fn preview_appearance(app: &mut AppHarness, mode: AppearanceMode) {
    app.h.update(|s, _| {
        let mut config = s.appearance.clone();
        config.mode = mode;
        aiden_feature_settings::SettingsHost::preview_appearance(s, &config);
    });
    app.pump();
}

/// `auditAccessibility(quickPage, { surface })` over the Quick Chat secondary window's a11y tree:
/// every control has an accessible name and every dialog is named.
fn audit_quick_chat(app: &AppHarness, surface: &str) -> Vec<String> {
    const NAMED: [&str; 14] = [
        "button",
        "link",
        "menuitem",
        "menu-item",
        "menu-item-radio",
        "textbox",
        "text-input",
        "multiline-text-input",
        "switch",
        "check-box",
        "combo-box",
        "slider",
        "dialog",
        "alert-dialog",
    ];
    fn walk(node: &Value, inside: bool, surface: &str, out: &mut Vec<String>, found: &mut bool) {
        let key = node.get("key").and_then(Value::as_str).unwrap_or("");
        let own = key.rsplit('/').next().unwrap_or("");
        let inside = inside || own.starts_with("quick-chat") || own.starts_with("qc-");
        *found |= inside;
        let role = node.get("role").and_then(Value::as_str).unwrap_or("");
        let name = node.get("name").and_then(Value::as_str).unwrap_or("");
        if inside && NAMED.contains(&role) && name.trim().is_empty() {
            out.push(format!("{surface}: a {role} ({key}) has no accessible name"));
        }
        for child in node.get("children").and_then(Value::as_array).into_iter().flatten() {
            walk(child, inside, surface, out, found);
        }
    }
    let mut problems = Vec::new();
    let mut found = false;
    walk(&app.quick_chat.a11y(), false, surface, &mut problems, &mut found);
    assert!(found, "{surface}: the Quick Chat surface is not in the secondary window's accessibility tree");
    problems
}

/// `expectSquircleButtons(quickPage)`: every visible Quick Chat button in the secondary window
/// draws the 16 px button squircle (`--radius-button` with `corner-shape: squircle`).
fn expect_squircle_buttons(app: &AppHarness) {
    let failures: Vec<String> = app
        .quick_chat
        .elements()
        .into_iter()
        .filter(|e| e.role == "button" && !e.exiting && e.rect[2] > 0.0 && e.rect[3] > 0.0)
        .filter(|e| {
            let own = e.key.as_deref().unwrap_or("").rsplit('/').next().unwrap_or("").to_owned();
            own.starts_with("quick-chat") || own.starts_with("qc-")
        })
        .filter(|e| (e.radius - aiden_ui::components::button::BUTTON_CORNER).abs() > 0.01)
        .map(|e| format!("{} (radius {})", e.label.clone().or(e.key.clone()).unwrap_or_default(), e.radius))
        .collect();
    assert_eq!(failures, Vec::<String>::new(), "Quick Chat buttons without the button squircle");
}

/// `quickPage.locator("html")` has `data-appearance-scheme`: the palette the Quick Chat
/// secondary window renders with is the main window's (it follows the preview through the bridge).
fn quick_chat_follows_main_scheme(app: &AppHarness) -> bool {
    use aiden_desktop::quick_chat::QuickChatHost;
    app.quick_chat.state().qc_look().0.window_base == app.state().qc_look().0.window_base
}

/// The light + dark audit the TS test runs on each Quick Chat state.
fn audit_both_schemes(app: &mut AppHarness, surface: &str) {
    use aiden_desktop::quick_chat::QuickChatHost;
    assert_eq!(audit_quick_chat(app, surface), Vec::<String>::new());
    let light_base = app.quick_chat.state().qc_look().0.window_base;
    preview_appearance(app, AppearanceMode::Dark);
    assert!(app.state().applied.dark(), "{surface}: preview did not switch to dark");
    assert!(quick_chat_follows_main_scheme(app), "{surface}: Quick Chat window did not switch to dark");
    assert!(app.quick_chat.state().qc_look().0.window_base != light_base, "{surface}: Quick Chat palette unchanged");
    assert_eq!(audit_quick_chat(app, &format!("{surface}-dark")), Vec::<String>::new());
    preview_appearance(app, AppearanceMode::Light);
    assert!(!app.state().applied.dark(), "{surface}: preview did not switch back to light");
    assert!(quick_chat_follows_main_scheme(app), "{surface}: Quick Chat window did not switch back to light");
}

/// `input.fill(text); input.press("Enter")` in the Quick Chat window.
fn fill_and_enter(app: &mut AppHarness, text: &str) {
    app.quick_chat.focus(INPUT_KEY);
    app.quick_chat.type_text(text);
    app.quick_chat.press("Enter");
}

/// ts: floating starter morphs to mini-modal, stays ephemeral until attached to a workspace, and passes a11y + squircle checks
#[test]
fn floating_starter_morphs_to_mini_modal_stays_ephemeral_until_attached_to_workspace() {
    let mut app = launch_seeded();

    open_quick_chat(&mut app);
    assert!(app.quick_chat.by_key(STARTER_BAR_KEY).is_some());
    assert_eq!(app.quick_chat.by_key(TARGET_CHIP_KEY).unwrap().name(), Some("Temporary"));
    assert!(!qc_text(&app).to_lowercase().contains("share screen"));

    // Verify starter window stage size (624x240) via aiden-shell-core placement.
    let starter_bounds = app.quick_chat.state().bounds.expect("starter bounds applied");
    assert_eq!(
        (starter_bounds.width, starter_bounds.height),
        (QUICK_CHAT_STAGE_SIZES_STARTER.width, QUICK_CHAT_STAGE_SIZES_STARTER.height)
    );

    // Accessibility & squircle checks on State 1 Floating Starter (light + dark).
    expect_squircle_buttons(&app);
    audit_both_schemes(&mut app, "quick-chat-starter");

    // Send a prompt -> morphs to State 2 Floating Mini-Modal and streams reply through shared desktop runner.
    fill_and_enter(&mut app, "Summarize floating chat architecture briefly");
    app.pump();
    assert!(app.quick_chat.by_key(MINI_MODAL_KEY).is_some());
    assert!(
        app.quick_chat.by_key(STATUS_PILL_KEY).is_some_and(|n| n.name().is_some_and(|t| t.contains("Temporary"))),
        "status pill must read Temporary"
    );

    // Verify modal window stage size (572x700) via aiden-shell-core transition bounds.
    let modal_bounds = app.quick_chat.state().bounds.expect("modal bounds applied");
    assert_eq!(
        (modal_bounds.width, modal_bounds.height),
        (QUICK_CHAT_STAGE_SIZES_MODAL.width, QUICK_CHAT_STAGE_SIZES_MODAL.height)
    );

    // Wait for streaming reply to arrive and finish.
    app.wait_until("quick chat response settled", |a| {
        a.quick_chat.by_key(STOP_BTN_KEY).is_none() && qc_text(a).contains(E2E_ASSISTANT_RESPONSE)
    });

    // Ephemeral chat must stay hidden from the main window's sidebar.
    let qc_chat_id = app.quick_chat_state().chat.as_ref().expect("active quick chat").id.clone();
    assert!(
        !app.state().sidebar.chats.iter().any(|c| c.id == qc_chat_id),
        "ephemeral chat must stay hidden from the main window sidebar"
    );

    // Accessibility & squircle checks on State 2 Floating Mini-Modal (light + dark).
    expect_squircle_buttons(&app);
    audit_both_schemes(&mut app, "quick-chat-modal");

    // Attach the temporary chat in-place to the seeded project workspace via the unified status pill.
    assert!(app.quick_chat.click(STATUS_PILL_KEY));
    assert!(app.quick_chat.click(ATTACH_WORKSPACE_BTN_KEY));
    assert!(app.quick_chat.by_key(ATTACH_DIALOG_KEY).is_some());
    assert!(app.quick_chat.click(&format!("quick-chat-attach-ws-{E2E_WORKSPACE_ID}")));
    app.pump();

    // Status pill disappears, dialog closes, and attached workspace appears in header.
    assert!(app.quick_chat.by_key(STATUS_PILL_KEY).is_none());
    assert!(app.quick_chat.by_key(ATTACH_DIALOG_KEY).is_none());
    assert!(app.quick_chat.by_key(ATTACHED_WORKSPACE_KEY).is_some());
    assert!(qc_text(&app).contains("Aiden E2E workspace"));
    assert!(
        app.state().sidebar.chats.iter().any(|c| c.id == qc_chat_id),
        "attached chat must now appear in the main window sidebar"
    );
}

/// ts: expanding mid-stream hands off live generation seamlessly to the main window without aborting
#[test]
fn expanding_mid_stream_hands_off_live_generation_seamlessly_to_main_window_without_aborting() {
    let mut app = launch_seeded();

    app.provider.hold_completions();
    open_quick_chat(&mut app);
    fill_and_enter(&mut app, "Hold stream then expand to main window");
    app.pump();
    assert!(app.quick_chat.by_key(MINI_MODAL_KEY).is_some());

    // Ensure the generation request reached the mock model and is actively held.
    app.wait_until("completion request reached mock provider", |a| {
        a.provider
            .requests()
            .iter()
            .any(|r| aiden_json::to_string(&r.body).contains("Hold stream then expand to main window"))
    });

    // Click Expand mid-stream!
    assert!(app.quick_chat.click(EXPAND_MODAL_KEY));
    app.pump();

    // Main window navigates to the active chat, Quick Chat hides, and our user message is visible.
    assert!(!app.quick_chat_visible(), "Quick Chat secondary window hides after handoff");
    assert_eq!(app.state().quick_chat_bridge.main_window_open_requests(), 1, "Expand raises the main window");
    app.wait_until("main window shows expanded user message", |a| {
        main_text(a).contains("Hold stream then expand to main window")
    });

    // Release completion -> Main Window finishes streaming seamlessly without aborting!
    app.provider.release_completions();
    app.wait_until("main window finishes streaming", |a| {
        !a.state().open_chat_busy() && main_text(a).contains(E2E_ASSISTANT_RESPONSE)
    });

    // Main window shows the Temporary badge & Save + Attach… controls on the expanded ephemeral chat.
    assert!(main_text(&app).contains("Temporary"), "main window must show Temporary badge for expanded ephemeral chat");
    assert!(app.h.by_key("main-chat-save-ephemeral").is_some(), "main window must show Save button");
    assert!(app.h.by_key("main-chat-attach-ephemeral").is_some(), "main window must show Attach… button");

    // Clicking Attach… opens the workspace picker and moves the ephemeral chat into the workspace.
    let expanded_id = app.state().open_chat_id().expect("expanded chat open").to_owned();
    assert!(app.h.click("main-chat-attach-ephemeral"));
    assert!(app.h.by_key("main-chat-attach-dialog").is_some());
    assert!(app.h.click(&format!("main-chat-attach-ws-{E2E_WORKSPACE_ID}")));
    app.pump();
    assert!(app.h.by_key("main-chat-attach-dialog").is_none());
    assert!(app.h.by_key("main-chat-ephemeral-banner").is_none(), "Temporary banner clears after attaching");
    assert!(
        app.state().sidebar.chats.iter().any(|c| c.id == expanded_id),
        "attached chat must appear in the main window sidebar"
    );
}

#[test]
fn e2e_quick_chat_window_placement_modes_and_blur_semantics() {
    let mut app = launch_seeded();
    let display = RectBounds { x: 100, y: 50, width: 1440, height: 900 };
    app.state().quick_chat_bridge.set_work_area_override(Some(display));

    open_quick_chat(&mut app);
    let expected_starter = compute_quick_chat_initial_bounds(display, QuickChatWindowMode::Starter);
    assert_eq!(app.quick_chat.state().bounds, Some(expected_starter));
    assert_eq!(app.state().quick_chat_bridge.main_window_open_requests(), 0, "opening Quick Chat never raises main");

    // Opening the target popover transitions to `starter-popover` (624x600), anchored at bottom center.
    assert!(app.quick_chat.click(TARGET_CHIP_KEY));
    app.pump();
    let expected_popover =
        compute_quick_chat_transition_bounds(expected_starter, display, QuickChatWindowMode::StarterPopover);
    assert_eq!(
        (expected_popover.width, expected_popover.height),
        (QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER.width, QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER.height)
    );
    assert_eq!(app.quick_chat.state().bounds, Some(expected_popover));

    // A blur inside the show/resize suppression window (`DEFAULT_BLUR_SUPPRESS_MS`) is ignored.
    app.blur_quick_chat();
    assert!(app.quick_chat_visible(), "blur right after a show or resize must not hide Quick Chat");

    // Past it, blur in starter/starter-popover hides Quick Chat and resets mode back to `starter`.
    app.clock.advance(600);
    app.blur_quick_chat();
    assert!(!app.quick_chat_visible(), "blur in starter-popover must hide Quick Chat");
    assert_eq!(app.quick_chat_state().window_mode, QuickChatWindowMode::Starter);

    // Reopen, send to enter modal, and verify blur keeps modal open when `quickChatKeepOpenOnBlur` is true.
    open_quick_chat(&mut app);
    assert_eq!(app.quick_chat.state().bounds, Some(expected_starter), "reopens in starter at the same place");
    fill_and_enter(&mut app, "Stay open on blur in modal");
    app.pump();
    assert_eq!(app.quick_chat_state().window_mode, QuickChatWindowMode::Modal);
    app.clock.advance(600);
    app.blur_quick_chat();
    assert!(app.quick_chat_visible(), "pinned modal must stay visible on blur when keepOpenOnBlur is enabled");

    // Escape hides it; the chat and `modal` mode survive the hide and come back on the next toggle.
    let chat_id = app.quick_chat_state().chat.as_ref().expect("modal chat").id.clone();
    app.quick_chat.press("Escape");
    app.pump();
    assert!(!app.quick_chat_visible(), "Escape hides Quick Chat");
    assert_eq!(app.quick_chat_state().window_mode, QuickChatWindowMode::Modal, "hide preserves modal");
    open_quick_chat(&mut app);
    assert_eq!(app.quick_chat_state().chat.as_ref().map(|c| c.id.as_str()), Some(chat_id.as_str()));
    assert!(app.quick_chat.by_key(MINI_MODAL_KEY).is_some(), "reopened Quick Chat restores the mini-modal");
    assert_eq!(
        app.quick_chat.state().bounds,
        Some(compute_quick_chat_initial_bounds(display, QuickChatWindowMode::Modal)),
        "modal reopens centred on the work area"
    );

    // The global shortcut toggles it closed again.
    app.h.update(|s, _| {
        assert!(!aiden_desktop::quick_chat::toggle(s, aiden_shell_core::quick_chat::QuickChatOpenSource::Hotkey));
    });
    app.pump();
    assert!(!app.quick_chat_visible(), "a second toggle hides Quick Chat");
}

#[test]
fn e2e_quick_chat_image_attachment_reaches_turn_end_to_end() {
    let mut app = launch_seeded();
    open_quick_chat(&mut app);

    // Attach a 1x1 PNG image directly to Quick Chat's composer and send.
    let png_base64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=";
    app.quick_chat.update(|qc, _| {
        qc.state.attachments.push(QuickChatAttachment {
            id: "qc-img-1".to_owned(),
            name: "sample.png".to_owned(),
            mime_type: "image/png".to_owned(),
            size: 68,
            text: None,
            kind: "image".to_owned(),
            data: Some(png_base64.to_owned()),
        });
        qc.state.input = TextEdit::new("Describe this quick chat image");
    });
    assert!(app.quick_chat.click(SEND_BTN_KEY));
    app.pump();

    app.wait_until("quick chat image turn settled", |a| {
        a.quick_chat.by_key(STOP_BTN_KEY).is_none() && qc_text(a).contains(E2E_ASSISTANT_RESPONSE)
    });

    let bodies: Vec<String> = app.provider.requests().iter().map(|r| aiden_json::to_string(&r.body)).collect();
    assert!(
        bodies.iter().any(|b| b.contains("Describe this quick chat image") && b.contains(png_base64)),
        "provider request must include the attached image base64 payload; got: {bodies:?}"
    );
}

#[test]
fn e2e_quick_chat_global_shortcut_registers_via_fake_seam_when_enabled() {
    // Enable global shortcuts via env snapshot; headless AppHarness uses the fake shortcut seam
    // (never registers a real OS-global shortcut).
    let mut app = AppHarness::launch(Options::default().with_env("AIDEN_DEV_GLOBAL_SHORTCUTS", "1"));
    app.finish_lm_studio_onboarding();
    assert_eq!(
        app.state().menu.shortcut_status().get(&CommandId::QuickChatToggle),
        Some(&true),
        "QuickChatToggle global shortcut should reconcile as registered via the headless seam"
    );
}

/// `setShortcutRecordingSuspended`: recording a chord in Settings → Keyboard shortcuts releases
/// the Quick Chat global shortcut (so ⇧⌘Space is recorded instead of toggling Quick Chat), and
/// ending the recording claims it again.
#[test]
fn e2e_recording_a_shortcut_releases_the_quick_chat_global_shortcut_until_it_ends() {
    let mut app = AppHarness::launch(Options::default().with_env("AIDEN_DEV_GLOBAL_SHORTCUTS", "1"));
    app.finish_lm_studio_onboarding();
    let claimed = |app: &AppHarness| app.state().menu.shortcut_status().get(&CommandId::QuickChatToggle).copied();
    assert_eq!(claimed(&app), Some(true));

    if app.role("navigation", "Settings").is_none() {
        app.click_button("Settings");
        app.h.settle();
    }
    if app.button("Keyboard shortcuts").is_some_and(|node| !app.hittable(&node)) {
        app.h.wheel(aiden_feature_settings::shell::SIDEBAR_SCROLL_KEY, -400.0);
        app.pump();
        app.h.settle();
    }
    app.click_button("Keyboard shortcuts");
    app.pump();
    let record = aiden_feature_settings::shortcuts::record_key(CommandId::QuickChatToggle);
    let key = record.clone();
    app.h.update(move |_, tx| tx.scroll_into_view(&key));
    app.pump();
    app.h.settle();
    assert!(app.h.click(&record), "the Quick Chat recorder button is on the page");
    app.pump();
    assert!(app.state().menu.recording_suspended(), "recording suspends global shortcuts");
    assert_eq!(claimed(&app), Some(false), "Quick Chat's global shortcut is released while recording");

    app.h.press("Escape");
    app.pump();
    assert!(!app.state().menu.recording_suspended(), "Escape ends the recording");
    assert_eq!(claimed(&app), Some(true), "Quick Chat's global shortcut is claimed again");
}
