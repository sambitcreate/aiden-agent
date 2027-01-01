//! port-of: tests/e2e/floating-chat.spec.ts

mod handoff;

use aiden_desktop::quick_chat::state::QuickChatAttachment;
use aiden_desktop::quick_chat::view::{
    ATTACH_DIALOG_KEY, ATTACH_WORKSPACE_BTN_KEY, ATTACHED_WORKSPACE_KEY, EXPAND_MODAL_KEY, INPUT_KEY, MINI_MODAL_KEY,
    SEND_BTN_KEY, STARTER_BAR_KEY, STARTER_CARD_KEY, STATUS_PILL_KEY, STOP_BTN_KEY, TARGET_CHIP_KEY, VOICE_BTN_KEY,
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
    // `aria-label={`Chat mode: ${targetChipLabel(…)}`}` (`floating-composer.tsx:488`).
    assert_eq!(app.quick_chat.by_key(TARGET_CHIP_KEY).unwrap().name(), Some("Chat mode: Temporary"));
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

    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::Shortcut);
    app.pump();
    assert!(app.has_text("Global · Active"), "the page knows what the system granted");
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

/// LM Studio with `count` discovered chat models, onboarded.
fn launch_with_models(count: usize) -> (AppHarness, String, Vec<String>) {
    let catalog = (0..count).map(|i| format!("Aiden E2E Model {i:02}")).collect();
    let opts = Options { catalog: Some(catalog), ..Options::default().with_workspace("Aiden E2E workspace") };
    let mut app = AppHarness::launch(opts);
    app.finish_lm_studio_onboarding();
    let provider = app.state().providers.selection.provider_id.clone();
    let models = app.state().providers.list.iter().find(|p| p.id == provider).map(|p| p.models.clone()).unwrap();
    (app, provider, models)
}

/// The Other models row for `model` in Quick Chat's picker.
fn qc_row_key(provider: &str, model: &str) -> String {
    aiden_feature_models::list::row_key(
        aiden_feature_models::popover::LIST_KEY,
        &aiden_provider_prefs::model_picker_data::encode_selection(provider, model),
    )
}

/// The main window's saved new-chat model (`lastProviderId` / `lastModel`).
fn saved_new_chat_model(app: &AppHarness) -> (Option<Value>, Option<Value>) {
    let raw = app.state().services.settings.get_raw().ok();
    let get = |key: &str| {
        raw.as_ref().and_then(|v| v.get(key)).map(|v| serde_json::to_value(v).expect("settings value json"))
    };
    (get("lastProviderId"), get("lastModel"))
}

/// `key`'s rect in the Quick Chat window, read even while an open popover makes it inert.
/// Opens Quick Chat's model popover and lets the window settle at its `starter-popover` size.
fn open_qc_model_popover(app: &mut AppHarness) {
    assert!(app.quick_chat.click(aiden_feature_models::popover::TRIGGER_KEY), "the model trigger opens the popover");
    app.wait_until("Quick Chat grows to its popover size", |a| {
        let (w, h) = a.quick_chat.viewport();
        (w, h)
            == (
                QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER.width as f32,
                QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER.height as f32,
            )
    });
    app.pump();
}

/// port-of: main/windows/quick-chat-window-core.test.ts, renderer/quick-chat/floating-chat-app.test.tsx
/// rust-only (a main v0.74 title): compact stage removes the transparent shadow gutter on Wayland tiling compositors
#[test]
fn e2e_quick_chat_card_is_the_whole_window_on_a_tiling_wayland_desktop() {
    let open_on = |desktop: &str| {
        let mut app = AppHarness::launch(
            Options::default()
                .with_platform(aiden_core::Platform::Linux)
                .with_env("XDG_SESSION_TYPE", "wayland")
                .with_env("XDG_CURRENT_DESKTOP", desktop),
        );
        app.finish_lm_studio_onboarding();
        open_quick_chat(&mut app);
        // The window takes its size on the next frame.
        app.pump();
        app
    };
    let window = |app: &AppHarness| app.quick_chat.state().bounds.map(|b| (b.width, b.height));

    // Elsewhere the card keeps a transparent gutter for its shadow.
    let gnome = open_on("GNOME");
    let starter = QUICK_CHAT_STAGE_SIZES_STARTER;
    assert_eq!(window(&gnome), Some((starter.width, starter.height)));
    let card = qc_rect(&gnome, STARTER_CARD_KEY);
    assert_eq!((card[0], card[2]), (56.0, 512.0));
    assert!(card[1] > 0.0 && card[1] + card[3] < starter.height as f32, "{card:?}");
    drop(gnome);

    let mut app = open_on("Hyprland");
    assert_eq!(window(&app), Some((512, 132)));
    assert_eq!(qc_rect(&app, STARTER_CARD_KEY), [0.0, 0.0, 512.0, 132.0]);

    assert!(app.quick_chat.click(TARGET_CHIP_KEY));
    app.pump();
    app.pump();
    assert_eq!(window(&app), Some((512, 492)));
    assert_eq!(qc_rect(&app, STARTER_CARD_KEY), [0.0, 360.0, 512.0, 132.0], "the card keeps its size");
    snap(&mut app, "quick-chat-compact-popover");
    assert!(app.quick_chat.click(TARGET_CHIP_KEY));
    app.pump();
    app.pump();

    fill_and_enter(&mut app, "Hello from Hyprland");
    snap(&mut app, "quick-chat-compact-starter");
    app.wait_until("the conversation", |app| app.quick_chat.by_key(MINI_MODAL_KEY).is_some());
    app.wait_until("the answer", |app| qc_text(app).contains(E2E_ASSISTANT_RESPONSE));
    snap(&mut app, "quick-chat-compact-modal");
    app.pump();
    assert_eq!(qc_rect(&app, MINI_MODAL_KEY), [0.0, 0.0, 460.0, 592.0]);
}

/// Offscreen screenshot of the Quick Chat window for review when `AIDEN_SNAP_DIR` is set.
fn snap(app: &mut AppHarness, name: &str) {
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        drop(app.quick_chat.snap_to(std::path::Path::new(&dir).join(format!("{name}.png"))));
    }
}

fn qc_rect(app: &AppHarness, key: &str) -> [f32; 4] {
    app.quick_chat
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
        .unwrap_or_else(|| panic!("`{key}` in Quick Chat"))
        .target
}

/// `FloatingComposer` reuses `AgentModelPopover` (`showDetails={false}`): Quick Chat opens the
/// main window's Agent Slider popover above its trigger (side top, align end), with Other models
/// and its filter but no detail card. A pick there is Quick Chat's own: the main window's
/// new-chat model stays.
#[test]
fn quick_chat_picker_is_the_agent_slider_popover_and_keeps_its_pick_local() {
    use aiden_feature_models::popover::{OTHER_MODELS_KEY, POPOVER_KEY, THUMB_KEY, TRIGGER_KEY};
    let (mut app, provider, models) = launch_with_models(3);
    let main_before = app.state().providers.selection.clone();
    let saved_before = saved_new_chat_model(&app);
    open_quick_chat(&mut app);
    let start = app.quick_chat_state().selected_model.clone();
    assert_eq!((start.provider_id.as_str(), start.model.as_str()), (provider.as_str(), main_before.model.as_str()));
    let target = models.iter().find(|m| **m != start.model).cloned().expect("another model");
    // The main window's picker lists the same entries Quick Chat's does.
    let target_label = aiden_feature_models::list::model_entries(app.state())
        .0
        .into_iter()
        .find(|e| e.provider_id == provider && e.model == target)
        .map(|e| e.label)
        .expect("the target's entry");
    let other = models.iter().find(|m| **m != target).cloned().expect("a model the filter hides");

    open_qc_model_popover(&mut app);
    assert!(app.quick_chat.by_role("dialog", "Choose agent").is_some(), "the Choose agent popover opens");
    assert!(app.quick_chat.by_role("slider", "Agent Slider").is_some(), "the first open seeds the Agent Slider");
    assert!(app.quick_chat.by_key(THUMB_KEY).is_some_and(|n| n.info.focused), "the slider's thumb takes focus");
    assert!(app.quick_chat.by_key(OTHER_MODELS_KEY).is_some(), "Other models is offered");
    // The starter window grows to `starter-popover` while the popover is open.
    assert_eq!(app.quick_chat_state().window_mode, QuickChatWindowMode::StarterPopover);
    let bounds = app.quick_chat.state().bounds.expect("bounds");
    assert_eq!(
        (bounds.width, bounds.height),
        (QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER.width, QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER.height)
    );
    // `side="top" align="end"`: above the trigger, right edges aligned, inside the window.
    let [tx, ty, tw, _] = qc_rect(&app, TRIGGER_KEY);
    let [px, py, pw, ph] = qc_rect(&app, POPOVER_KEY);
    assert!(py + ph <= ty + 0.5, "the popover sits above its trigger: {:?} vs {:?}", [px, py, pw, ph], [tx, ty, tw]);
    assert!(
        (px + pw - (tx + tw)).abs() <= 1.0,
        "the popover right edge meets the trigger: {:?} vs {:?}",
        [px, py, pw, ph],
        [tx, ty, tw]
    );
    let (vw, _) = app.quick_chat.viewport();
    assert!(px >= 0.0 && py >= 0.0 && px + pw <= vw + 0.5, "the popover stays inside the window");
    // The seeded slider is saved where the main window reads it (portable `config.json`).
    app.pump();
    assert!(app.state().agent_slider.is_some(), "the main window reads the slider Quick Chat seeded");

    // Other models (⌘L), filtered, with no detail card in Quick Chat.
    app.quick_chat.press("mod+l");
    app.pump();
    assert!(app.quick_chat.by_role("heading", "Other models").is_some(), "⌘L shows Other models");
    assert!(app.quick_chat.by_key("model-detail-card").is_none(), "Quick Chat shows no detail card");
    app.quick_chat.type_text(&target_label);
    app.pump();
    assert!(app.quick_chat.by_key(&qc_row_key(&provider, &target)).is_some(), "the filter finds the model");
    assert!(app.quick_chat.by_key(&qc_row_key(&provider, &other)).is_none(), "the filter hides the rest");
    assert!(app.quick_chat.click(&qc_row_key(&provider, &target)));
    app.pump();

    assert!(app.quick_chat.by_key(POPOVER_KEY).is_none(), "a pick closes the popover");
    assert_eq!(app.quick_chat_state().window_mode, QuickChatWindowMode::Starter, "the window shrinks back");
    let picked = app.quick_chat_state().selected_model.clone();
    assert_eq!((picked.provider_id.as_str(), picked.model.as_str()), (provider.as_str(), target.as_str()));
    let trigger = app.quick_chat.by_key(TRIGGER_KEY).expect("trigger");
    assert!(
        trigger.name().is_some_and(|n| n.starts_with(&format!("Selected model: {target_label}"))),
        "the trigger names the picked model: {:?}",
        trigger.name()
    );
    // The main window's new-chat model is untouched.
    let main_after = app.state().providers.selection.clone();
    assert_eq!((main_after.provider_id, main_after.model), (main_before.provider_id, main_before.model));
    assert_eq!(saved_new_chat_model(&app), saved_before, "lastProviderId / lastModel stay");
}

/// A stop without a model, fixed from Quick Chat's popover, saves to the slider the main
/// window's popover reads, and Quick Chat moves to that stop.
#[test]
fn a_stop_fixed_in_quick_chat_reaches_the_main_window_slider() {
    use aiden_provider_prefs::agent_slider_view::{AgentSliderSettings, AgentSliderStop};
    let (mut app, provider, models) = launch_with_models(3);
    let main_before = app.state().providers.selection.clone();
    let (p, m, models_2) = (provider.clone(), models[0].clone(), models[2].clone());
    app.h.update(move |s, _| {
        let slider = AgentSliderSettings {
            stops: vec![
                AgentSliderStop {
                    id: "stop_fast".to_owned(),
                    label: "Fast".to_owned(),
                    provider_id: Some(p.clone()),
                    model: Some(m),
                    thinking_level: None,
                },
                AgentSliderStop {
                    id: "stop_deep".to_owned(),
                    label: "Deep".to_owned(),
                    provider_id: Some(p.clone()),
                    model: Some(models_2.clone()),
                    thinking_level: None,
                },
                AgentSliderStop {
                    id: "stop_spare".to_owned(),
                    label: "Spare".to_owned(),
                    provider_id: None,
                    model: None,
                    thinking_level: None,
                },
            ],
            home_stop_id: "stop_fast".to_owned(),
        };
        aiden_feature_models::ModelsHost::save_agent_slider(s, slider).expect("save slider");
    });
    app.pump();
    open_quick_chat(&mut app);

    open_qc_model_popover(&mut app);
    assert!(app.quick_chat.by_role("list", "Stops without a model to run").is_some());
    assert!(app.quick_chat.click("agent-stop-reassign-stop_spare"));
    app.pump();
    assert!(app.quick_chat.by_role("heading", "Choose a model for Spare").is_some());
    assert!(app.quick_chat.click(&qc_row_key(&provider, &models[1])));
    app.pump();

    let stop = app
        .state()
        .agent_slider
        .as_ref()
        .and_then(|s| s.stops.iter().find(|s| s.id == "stop_spare").cloned())
        .expect("the main window's slider has the stop");
    assert_eq!(
        (stop.provider_id.as_deref(), stop.model.as_deref()),
        (Some(provider.as_str()), Some(models[1].as_str())),
        "the stop's model reached the main window's slider"
    );
    let picked = app.quick_chat_state().selected_model.clone();
    assert_eq!(picked.model, models[1], "Quick Chat moves to the fixed stop");
    assert!(
        app.quick_chat
            .by_key(aiden_feature_models::popover::TRIGGER_KEY)
            .and_then(|n| n.name().map(str::to_owned))
            .is_some_and(|n| n.contains("Spare on the Agent Slider")),
        "the trigger names the stop"
    );
    assert_eq!(app.state().providers.selection.model, main_before.model, "the main window's pick stays");
}

/// Quick Chat's Agent Slider step shortcuts (⌥⌘] / ⌥⌘[ unless rebound) move its own pick to the
/// neighbouring stop, read from the main window's bindings; the main window's pick stays.
#[test]
fn agent_slider_shortcuts_step_quick_chats_own_pick() {
    use aiden_provider_prefs::agent_slider_view::{AgentSliderSettings, AgentSliderStop};
    let (mut app, provider, models) = launch_with_models(3);
    let main_before = app.state().providers.selection.clone();
    let first = main_before.model.clone();
    let rest: Vec<String> = models.iter().filter(|m| **m != first).cloned().collect();
    let order = [first.clone(), rest[0].clone(), rest[1].clone()];
    let p = provider.clone();
    let stops_order = order.clone();
    app.h.update(move |s, _| {
        let stops = ["stop_a", "stop_b", "stop_c"]
            .iter()
            .zip(stops_order.iter())
            .map(|(id, model)| AgentSliderStop {
                id: (*id).to_owned(),
                label: (*id).to_owned(),
                provider_id: Some(p.clone()),
                model: Some(model.clone()),
                thinking_level: None,
            })
            .collect();
        let slider = AgentSliderSettings { stops, home_stop_id: "stop_a".to_owned() };
        aiden_feature_models::ModelsHost::save_agent_slider(s, slider).expect("save slider");
    });
    app.pump();
    let next = app.state().bindings().get(CommandId::AgentSliderNext).map(str::to_owned).expect("a next binding");
    let previous =
        app.state().bindings().get(CommandId::AgentSliderPrevious).map(str::to_owned).expect("a previous binding");
    // `Command+Alt+]` → the harness chord `mod+alt+]`.
    let chord = |accelerator: &str| {
        accelerator
            .split('+')
            .map(|part| match part.to_ascii_lowercase().as_str() {
                "command" | "cmd" | "commandorcontrol" | "cmdorctrl" => "mod".to_owned(),
                "alt" | "option" => "alt".to_owned(),
                "control" | "ctrl" => "ctrl".to_owned(),
                "shift" => "shift".to_owned(),
                _ => part.to_owned(),
            })
            .collect::<Vec<_>>()
            .join("+")
    };
    open_quick_chat(&mut app);
    assert_eq!(app.quick_chat_state().selected_model.model, order[0]);

    app.quick_chat.press(&chord(&next));
    app.pump();
    assert_eq!(app.quick_chat_state().selected_model.model, order[1], "{next} steps to the next stop");
    app.quick_chat.press(&chord(&next));
    app.pump();
    assert_eq!(app.quick_chat_state().selected_model.model, order[2]);
    app.quick_chat.press(&chord(&previous));
    app.pump();
    assert_eq!(app.quick_chat_state().selected_model.model, order[1], "{previous} steps back");
    assert_eq!(app.state().providers.selection.model, main_before.model, "the main window's pick stays");
}

/// `resolveVisibleModelSelection`: when the saved new-chat model is hidden in Settings, Quick
/// Chat starts on a visible model, and its Other models list leaves the hidden one out.
#[test]
fn quick_chat_never_starts_on_a_model_hidden_in_settings() {
    let (mut app, provider, models) = launch_with_models(3);
    let saved = app.state().providers.selection.model.clone();
    let hidden_map = aiden_json::json!({ provider.clone(): [saved.clone()] });
    app.h.update(move |s, _| {
        s.services
            .stores
            .settings
            .mutate(|document| {
                if let Some(settings) = document
                    .as_object_mut()
                    .and_then(|root| root.get_mut("settings"))
                    .and_then(aiden_json::Value::as_object_mut)
                {
                    settings.insert("hiddenModelsByProvider", hidden_map.clone());
                }
                Ok(())
            })
            .expect("hide the saved model");
        s.reload_settings();
    });
    app.pump();
    open_quick_chat(&mut app);
    let start = app.quick_chat_state().selected_model.clone();
    assert_eq!(start.provider_id, provider);
    assert_ne!(start.model, saved, "Quick Chat does not start on the hidden model");
    assert!(models.contains(&start.model), "it starts on a visible model");

    open_qc_model_popover(&mut app);
    app.quick_chat.press("mod+l");
    app.pump();
    assert!(app.quick_chat.by_key(&qc_row_key(&provider, &start.model)).is_some(), "a visible model is listed");
    assert!(app.quick_chat.by_key(&qc_row_key(&provider, &saved)).is_none(), "the hidden model is not listed");
}

/// `sweepOrphanedEphemeralChats` (main/index.ts:3590): a temporary chat that a quit or a crash left
/// behind goes at the next start. The files are as Electron v0.74 writes them.
#[test]
fn temporary_chats_left_behind_go_at_the_next_start_and_no_others() {
    let app = launch_seeded();
    let chat = |id: &str, workspace: &str| {
        let message = serde_json::json!({ "id": format!("{id}-m1"), "role": "user", "content": id, "createdAt": 5 });
        serde_json::json!({
            "id": id, "title": id, "workspaceId": workspace, "createdAt": 5, "updatedAt": 5, "messages": [message],
        })
    };
    let with = |mut chat: Value, key: &str, value: Value| {
        chat[key] = value;
        chat
    };
    let temporary = |id: &str| with(chat(id, E2E_WORKSPACE_ID), "ephemeral", Value::Bool(true));
    let bot = with(temporary("of-a-bot"), "botId", Value::from("bot-1"));
    let kept = [
        chat("ordinary", E2E_WORKSPACE_ID),
        // Kept with "Continue in Aiden", so its own file no longer says temporary; the index does.
        chat("promoted", E2E_WORKSPACE_ID),
        with(temporary("of-the-assistant"), "workspaceId", Value::from("assistant")),
        bot,
    ];
    let left = [temporary("left-1"), temporary("left-2")];
    let listed = |chat: &Value, ephemeral: bool| {
        let mut meta = chat.clone();
        let fields = meta.as_object_mut().expect("a chat");
        fields.remove("messages");
        if ephemeral {
            fields.insert("ephemeral".to_owned(), Value::Bool(true));
        }
        meta
    };
    let mut index: Vec<Value> = kept.iter().chain(&left).map(|chat| listed(chat, chat["id"] == "promoted")).collect();
    index.push(listed(&temporary("unreadable"), true));

    const HALF_A_CHAT: &str = "{\"id\":\"unreadable\",\"ephemeral\":true,";
    let folder = app.paths().user_data.join("chats");
    let file = |id: &str| folder.join(format!("{id}.json"));
    let app = app.relaunch_with(|_| {
        std::fs::create_dir_all(&folder).expect("the chats folder");
        for chat in kept.iter().chain(&left) {
            std::fs::write(file(chat["id"].as_str().expect("an id")), chat.to_string()).expect("a chat");
        }
        std::fs::write(file("unreadable"), HALF_A_CHAT).expect("half a chat");
        std::fs::write(folder.join("index.json"), Value::from(index).to_string()).expect("the index");
    });
    for id in ["left-1", "left-2"] {
        assert!(!file(id).exists(), "{id} is gone");
    }
    for id in ["ordinary", "promoted", "of-a-bot", "of-the-assistant"] {
        assert!(file(id).exists(), "{id} stays");
    }
    // The chat store moves what it cannot read aside, whole (`quarantinePayload`).
    let mut names = std::fs::read_dir(&folder).expect("the chats folder").flatten().map(|entry| entry.path());
    let aside = names.find(|path| path.to_string_lossy().contains("/.unreadable.json.")).expect("the unreadable chat");
    assert_eq!(std::fs::read_to_string(aside).expect("its text"), HALF_A_CHAT);
    let shown = |id: &str| app.state().sidebar.chats.iter().any(|chat| chat.id == id);
    assert!(shown("ordinary") && shown("promoted"), "the sidebar has them");
}

/// `!temporaryChat` (llm-client.ts:3721): a goal is kept for a chat that stays.
#[test]
fn a_temporary_chat_is_not_offered_to_suggest_a_goal() {
    let mut app = launch_seeded();
    open_quick_chat(&mut app);
    fill_and_enter(&mut app, "Tidy the project until it builds");
    app.wait_until("the answer", |app| qc_text(app).contains(E2E_ASSISTANT_RESPONSE));
    let turns: Vec<String> = app
        .provider
        .requests()
        .iter()
        .map(|request| aiden_json::to_string(&request.body))
        .filter(|body| body.contains("Tidy the project until it builds") && body.contains("schedule_task"))
        .collect();
    assert!(!turns.is_empty(), "the turn has its other tools");
    assert!(turns.iter().all(|body| !body.contains("propose_goal")));
}

/// Rust-only: Quick Chat draws its conversation with the main window's transcript (`MessageList
/// compact`): what you said is a bubble at the end, the answer runs from the start, and Markdown is
/// drawn, not spelled out.
#[test]
fn quick_chat_draws_the_conversation_as_the_main_window_does() {
    let mut app = launch_seeded();
    open_quick_chat(&mut app);
    fill_and_enter(&mut app, "What is **on** my plate?");
    app.wait_until("the answer", |app| qc_text(app).contains(E2E_ASSISTANT_RESPONSE));
    let words = |app: &AppHarness, needle: &str| {
        let found =
            app.quick_chat.elements().into_iter().find(|e| e.text.as_deref().is_some_and(|t| t.contains(needle)));
        found.unwrap_or_else(|| panic!("no {needle:?} in {}", qc_text(app))).rect
    };
    let card = qc_rect(&app, MINI_MODAL_KEY);
    let (asked, answered) = (words(&app, "my plate?"), words(&app, E2E_ASSISTANT_RESPONSE));
    assert!(asked[0] > card[0] + card[2] / 4.0, "the question is at the end: {asked:?} in {card:?}");
    assert!(answered[0] - card[0] < 32.0, "the answer starts at the card's edge: {answered:?} in {card:?}");
    assert!(asked[1] < answered[1], "in the order they were said");
}

/// Rust-only: a formula is typeset off the window's thread, so Quick Chat draws a finished answer
/// again when it is ready, as the main window does.
#[test]
fn quick_chat_typesets_the_formulas_of_an_answer() {
    const TEX: &str = "\\int_0^{7} \\frac{x}{q} \\neq \\sqrt{7}";
    let mut app = launch_seeded();
    app.provider
        .enqueue_tool_scenario(aiden_e2e::ToolScenario {
            prompt: "Show me a formula".to_owned(),
            calls: Vec::new(),
            final_text: format!("Here it is.\n\n$$\n{TEX}\n$$\n\nThat is all."),
        })
        .expect("a scripted reply");
    open_quick_chat(&mut app);
    fill_and_enter(&mut app, "Show me a formula");
    app.wait_until("the typeset formula", |app| {
        app.quick_chat.elements().iter().any(|e| e.role == "img" && e.label.as_deref() == Some(TEX))
    });
}

/// Rust-only: Quick Chat's mic is the main window's recorder. The words go into the box that
/// asked for them, and the main window's box stays as it was.
#[test]
fn words_spoken_into_quick_chat_stay_in_quick_chat() {
    let (base_url, seen) = crate::voice_dictation::transcription_server("call the plumber");
    aiden_desktop::providers::services::install_memory_keyring_for_test();
    let options = Options::default().with_workspace("Aiden E2E workspace").with_env("OPENAI_API_KEY", "sk-test-voice");
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    crate::voice_dictation::route_openai_to(&mut app, &base_url);
    app.h.update(|s, _| {
        s.services
            .settings
            .set(&aiden_json::json!({ "voiceProvider": "openai", "voiceModel": "gpt-4o-mini-transcribe" }))
            .expect("settings saved");
    });
    open_quick_chat(&mut app);
    app.quick_chat.focus(INPUT_KEY);
    app.quick_chat.type_text("Remind me:");
    app.quick_chat.click(VOICE_BTN_KEY);
    app.wait_until("Quick Chat listens", |app| {
        app.quick_chat.by_key(VOICE_BTN_KEY).is_some_and(|mic| mic.name() == Some("Stop voice input"))
    });
    assert!(app.button("Stop recording").is_none(), "the main window's mic is not the one that listens");
    for _ in 0..20 {
        app.pump();
    }
    app.quick_chat.click(VOICE_BTN_KEY);
    app.wait_until("the words", |app| app.quick_chat.state().state.input.text.contains("call the plumber"));
    assert!(!seen.lock().unwrap().is_empty(), "the recording was sent");
    assert_eq!(app.quick_chat.state().state.input.text, "Remind me: call the plumber");
    assert_eq!(app.state().composer.edit.text, "", "the main message box is untouched");
    app.wait_until("the mic rests", |app| {
        app.quick_chat.by_key(VOICE_BTN_KEY).is_some_and(|mic| mic.name() == Some("Voice input"))
    });
}
