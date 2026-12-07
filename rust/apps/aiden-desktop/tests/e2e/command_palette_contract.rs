//! port-of: renderer/lib/command-palette-contract.test.ts
//!
//! The TS file pins source shapes of `command-palette.tsx`; these ports assert the behaviour
//! those shapes guarantee, through the real ⌘K palette.

use aiden_desktop::command_palette::{PALETTE_CONTENT_KEY, PALETTE_INPUT_KEY, PaletteMode, items_for};
use aiden_e2e::{AppHarness, Options};
use aiden_keymap::CommandId;
use aiden_theme::AppearanceConfig;
use aiden_theme::AppearanceMode;
use aiden_theme::intent::reconcile_runtime_event;
use serde_json::{Value, json};

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Palette Contract"));
    app.finish_lm_studio_onboarding();
    app
}

fn open_palette(app: &mut AppHarness) {
    app.press("mod+k");
    app.wait_until("palette open", |a| a.h.by_key(PALETTE_CONTENT_KEY).is_some());
}

fn enter_mode(app: &mut AppHarness, title: &str, mode: PaletteMode) {
    open_palette(app);
    app.fill(PALETTE_INPUT_KEY, title);
    app.click_role("option", title);
    app.wait_until("palette mode", |a| a.state().command_palette.as_ref().is_some_and(|p| p.mode == mode));
}

/// The AccessKit node keyed `key`.
fn a11y_node(tree: &Value, key: &str) -> Option<Value> {
    if tree["key"] == key {
        return Some(tree.clone());
    }
    tree["children"].as_array()?.iter().find_map(|c| a11y_node(c, key))
}

fn palette_ids(app: &AppHarness) -> Vec<(String, bool)> {
    let Some(pal) = app.state().command_palette.as_ref() else { return Vec::new() };
    items_for(app.state(), pal).0.into_iter().map(|item| (item.id, item.disabled)).collect()
}

/// ts: delayed model selection cannot close a later palette session
#[test]
fn delayed_model_selection_cannot_close_a_later_palette_session() {
    let mut app = launched();
    enter_mode(&mut app, "Change model", PaletteMode::Models);
    let picked = {
        let pal = app.state().command_palette.as_ref().unwrap();
        let (items, _) = items_for(app.state(), pal);
        let id = aiden_desktop::command_palette::resolved_selected_id(&items, pal.selected_id.as_deref()).unwrap();
        items.into_iter().find(|item| item.id == id).unwrap()
    };

    // Choosing closes this session before the selection work (provider re-read, save) runs.
    app.press("Enter");
    assert!(app.h.by_key(PALETTE_CONTENT_KEY).is_none(), "the originating session closed at once");
    let aiden_desktop::command_palette::PaletteAction::SelectModel { provider_id, model } = picked.action else {
        panic!("a model row was selected: {picked:?}");
    };
    assert_eq!(app.state().providers.selection.provider_id, provider_id);
    assert_eq!(app.state().providers.selection.model, model);

    // A palette opened afterwards belongs to nobody's pending work and stays open.
    open_palette(&mut app);
    app.advance_clock(1_000);
    assert!(app.h.by_key(PALETTE_CONTENT_KEY).is_some(), "the later session stays open");
}

/// ts: delayed appearance persistence cannot close a later palette session
#[test]
fn delayed_appearance_persistence_cannot_close_a_later_palette_session() {
    // Intent ownership: a stale runtime event cannot supersede a newer intent.
    let stale = AppearanceConfig { mode: AppearanceMode::Dark, ..AppearanceConfig::default() };
    let newer = AppearanceConfig { mode: AppearanceMode::Light, ..stale.clone() };
    assert!(reconcile_runtime_event(&newer, Some(4), 5).supersedes_pending);
    assert!(!reconcile_runtime_event(&newer, Some(5), 5).supersedes_pending);

    let mut app = launched();
    open_palette(&mut app);
    // Appearance rows answer a typed search at the top level.
    app.fill(PALETTE_INPUT_KEY, "dark");
    app.click_role("option", "Use dark appearance");
    assert!(app.h.by_key(PALETTE_CONTENT_KEY).is_none(), "the originating session closed before persisting");
    app.wait_until("dark appearance applied", |a| a.state().appearance.mode == AppearanceMode::Dark);
    // The Appearance save settles after its debounce.
    app.advance_clock(1_000);
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(app.paths().user_data.join("settings.json")).unwrap()).unwrap();
    assert_eq!(saved["settings"]["appearance"]["mode"], json!("dark"), "persisted: {saved}");

    open_palette(&mut app);
    app.advance_clock(1_000);
    assert!(app.h.by_key(PALETTE_CONTENT_KEY).is_some(), "the later session stays open");
}

/// ts: current model and appearance values are exposed to assistive technology
#[test]
fn current_model_and_appearance_values_are_exposed_to_assistive_technology() {
    let mut app = launched();
    enter_mode(&mut app, "Change model", PaletteMode::Models);
    let pal = app.state().command_palette.as_ref().unwrap();
    let (items, _) = items_for(app.state(), pal);
    let current_model = items.iter().find(|item| item.current).expect("the current model is marked");
    assert_eq!(items.iter().filter(|item| item.current).count(), 1);
    let tree = app.h.a11y();
    let node = a11y_node(&tree, &format!("palette-opt-{}", current_model.id)).expect("current model row");
    assert_eq!(node["current"], json!("true"), "{node}");
    let other = items.iter().find(|item| !item.current && !item.force_mount);
    if let Some(other) = other {
        let node = a11y_node(&tree, &format!("palette-opt-{}", other.id)).expect("other model row");
        assert_eq!(node.get("current"), None, "{node}");
    }
    app.press("Escape");

    // Settings → appearance rows: the saved mode (System by default) is the current one.
    app.press("Escape");
    enter_mode(&mut app, "Search settings", PaletteMode::Settings);
    let tree = app.h.a11y();
    let system = a11y_node(&tree, "palette-opt-appearance:system").expect("Follow system appearance row");
    assert_eq!(system["current"], json!("true"), "{system}");
    let dark = a11y_node(&tree, "palette-opt-appearance:dark").expect("Use dark appearance row");
    assert_eq!(dark.get("current"), None, "{dark}");
}

/// ts: dynamic command registration invalidates palette availability
#[test]
fn dynamic_command_registration_invalidates_palette_availability() {
    let mut app = launched();
    open_palette(&mut app);
    // No chat is open: chat-only commands that show "when available" are not offered.
    let delete = format!("cmd:{}", CommandId::ChatDelete.as_str());
    assert!(!palette_ids(&app).iter().any(|(id, _)| *id == delete));
    app.press("Escape");

    // Open a saved chat: the palette offers Delete chat at once, enabled.
    let ws_id = app.state().workspaces.first().map(|w| w.id.clone()).unwrap();
    let chats_dir = app.paths().user_data.join("chats");
    std::fs::create_dir_all(&chats_dir).unwrap();
    let chat = json!({
        "id": "dyn", "workspaceId": ws_id, "title": "Dynamic", "createdAt": 1.0, "updatedAt": 1.0,
        "messages": [{ "id": "dyn-m1", "role": "user", "content": "Dynamic", "createdAt": 1.0 }]
    });
    std::fs::write(chats_dir.join("dyn.json"), chat.to_string()).unwrap();
    app.h.update(|s, tx| {
        s.reload_chats();
        s.sync();
        aiden_shell::host::SidebarHost::open_chat(s, "dyn", tx);
    });
    app.pump();
    open_palette(&mut app);
    assert!(palette_ids(&app).contains(&(delete, false)), "{:?}", palette_ids(&app));
}

/// ts: command palette uses spacing instead of separator rules
#[test]
fn command_palette_uses_spacing_instead_of_separator_rules() {
    let mut app = launched();
    open_palette(&mut app);

    let dialog = app.h.by_key(PALETTE_CONTENT_KEY).expect("palette dialog");
    let prefix = format!("{}/", dialog.info.path);
    let descendants: Vec<_> = app.h.elements().into_iter().filter(|e| e.path.starts_with(&prefix)).collect();
    assert!(
        !descendants.iter().any(|e| e.role == "separator"),
        "command palette must use spacing, never separator rules"
    );
    let all_text: String = descendants.iter().filter_map(|e| e.text.as_deref()).collect::<Vec<_>>().join(" ");
    for forbidden in ["↑↓ Navigate", "↩ Run", "Local app actions"] {
        assert!(!all_text.contains(forbidden), "unexpected footer hint: {forbidden}");
    }
}
