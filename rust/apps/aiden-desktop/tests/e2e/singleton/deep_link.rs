//! Desktop E2E tests for cross-workspace chat search (UI-19), `chat.copyLink`, removed-workspace
//! chat guard, and strict `aiden://chat/<id>` OS deep-link handling (B-29).
//!
//! port-of: renderer/components/command-palette.test.tsx

use aiden_core::{EnvSnapshot, Platform};
use aiden_desktop::chat_copy_export::COPY_LINK_TOAST;
use aiden_desktop::command_palette::{PALETTE_CONTENT_KEY, PALETTE_INPUT_KEY, PaletteMode, items_for};
use aiden_desktop::singleton::deep_link::{
    CHAT_NOT_FOUND_TOAST, DEEP_LINK_BLOCKED_GIT_BUSY, DEEP_LINK_BLOCKED_UNSAVED_FILE, MISSING_WORKSPACE_TOAST,
    handle_argv, handle_cold_start_argv, handle_incoming_url, mark_ready_and_flush, on_open_url,
    register_protocol_if_enabled, window_open_requests,
};
use aiden_e2e::{AppHarness, Options};
use aiden_keymap::CommandId;
use aiden_shell_core::app_navigation::{AIDEN_DEV_DEEP_LINK_PROTOCOL_ENV, DeepLinkIntake};
use aiden_shell_core::route::Route;
use serde_json::{Value, json};

const T_OLD: f64 = 1_794_413_460_000.0; // 2026-11-11
const T_MID: f64 = 1_794_500_000_000.0;
const T_NEW: f64 = 1_794_600_000_000.0;

fn write_chat(chats_dir: &std::path::Path, id: &str, mut doc: Value) {
    let obj = doc.as_object_mut().expect("chat object");
    obj.insert("id".to_owned(), json!(id));
    if !obj.contains_key("messages") {
        obj.insert(
            "messages".to_owned(),
            json!([{ "id": format!("{id}-m1"), "role": "user", "content": format!("Body {id}"), "createdAt": T_OLD }]),
        );
    }
    std::fs::write(chats_dir.join(format!("{id}.json")), doc.to_string()).unwrap();
}

fn open_search_chats(app: &mut AppHarness) {
    app.press("mod+k");
    app.wait_until("palette open", |a| a.h.by_key(PALETTE_CONTENT_KEY).is_some());
    app.fill(PALETTE_INPUT_KEY, "Search chats");
    app.click_role("option", "Search chats");
    app.wait_until("Search chats mode", |a| {
        a.state().command_palette.as_ref().is_some_and(|p| p.mode == PaletteMode::Chats)
            && a.role("combobox", "Search chats").is_some()
    });
}

fn toast_shown(app: &AppHarness, title: &str) -> bool {
    app.h.elements().iter().any(|e| !e.exiting && e.text.as_deref() == Some(title))
}

/// ts: chat search hides Assistant threads and removed-workspace chats, labels No workspace as Chats, and hints at missing deep links
#[test]
fn e2e_cross_workspace_chat_search_labels_ranking_filtering_and_pasted_links() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Alpha"));
    app.finish_lm_studio_onboarding();

    // Add a second visible workspace ("Beta") alongside "Alpha" and hidden "default" (No workspace).
    let beta_dir = app.paths().home.join("beta-repo");
    std::fs::create_dir_all(&beta_dir).unwrap();
    let mut alpha_id = String::new();
    let mut beta_id = String::new();
    let mut no_ws_id = String::new();
    app.h.update(|s, _| {
        beta_id = aiden_desktop::workspaces::add_folder(s, &beta_dir).unwrap();
        let _ = aiden_desktop::workspaces::create_no_workspace(s).unwrap();
        s.reload_workspaces();
        alpha_id = s.workspaces.iter().find(|w| w.name == "Alpha").unwrap().id.clone();
        no_ws_id = s.workspaces.iter().find(|w| w.no_workspace).unwrap().id.clone();
        aiden_desktop::workspaces::set_active_draft_workspace(s, &alpha_id);
        s.sync();
    });
    app.pump();

    let mut app = app.relaunch_with(|profile| {
        let chats_dir = profile.paths.user_data.join("chats");
        std::fs::create_dir_all(&chats_dir).unwrap();
        write_chat(
            &chats_dir,
            "alpha-tie-01",
            json!({
                "workspaceId": alpha_id,
                "title": "Deploy checklist",
                "createdAt": T_OLD,
                "updatedAt": T_OLD,
            }),
        );
        write_chat(
            &chats_dir,
            "beta-tie-02",
            json!({
                "workspaceId": beta_id,
                "title": "Deploy checklist",
                "createdAt": T_OLD,
                "updatedAt": T_NEW,
            }),
        );
        write_chat(
            &chats_dir,
            "beta-unique-99",
            json!({
                "workspaceId": beta_id,
                "title": "Billing audit",
                "createdAt": T_OLD,
                "updatedAt": T_MID,
            }),
        );
        write_chat(
            &chats_dir,
            "nows-chat-01",
            json!({
                "workspaceId": no_ws_id,
                "title": "Quick scratch note",
                "createdAt": T_OLD,
                "updatedAt": T_OLD,
            }),
        );
        // Must NEVER appear in Search chats: Assistant, Bot, Temporary, feature-owned, removed workspace.
        write_chat(
            &chats_dir,
            "assistant-hidden",
            json!({
                "workspaceId": "assistant",
                "title": "Deploy checklist assistant",
                "createdAt": T_OLD,
                "updatedAt": T_NEW,
            }),
        );
        write_chat(
            &chats_dir,
            "bot-hidden",
            json!({
                "workspaceId": alpha_id,
                "title": "Deploy checklist bot",
                "botId": "bot-1",
                "createdAt": T_OLD,
                "updatedAt": T_NEW,
            }),
        );
        write_chat(
            &chats_dir,
            "temp-hidden",
            json!({
                "workspaceId": alpha_id,
                "title": "Deploy checklist temp",
                "ephemeral": true,
                "createdAt": T_OLD,
                "updatedAt": T_NEW,
            }),
        );
        write_chat(
            &chats_dir,
            "feature-hidden",
            json!({
                "workspaceId": alpha_id,
                "title": "Deploy checklist design",
                "owner": { "kind": "design" },
                "createdAt": T_OLD,
                "updatedAt": T_NEW,
            }),
        );
        write_chat(
            &chats_dir,
            "removed-ws-hidden",
            json!({
                "workspaceId": "ws-removed-gone",
                "title": "Deploy checklist orphan",
                "createdAt": T_OLD,
                "updatedAt": T_NEW,
            }),
        );
    });
    app.h.update(|s, _| {
        s.reload_workspaces();
        s.reload_chats();
        aiden_desktop::workspaces::set_active_draft_workspace(s, &alpha_id);
        s.sync();
    });
    app.pump();

    open_search_chats(&mut app);
    assert!(app.has_text("All workspaces"), "Chats mode header must display 'All workspaces'");

    // Verify excluded chats never appear and hidden No workspace displays "Chats".
    let (all_items, _) = items_for(app.state(), app.state().command_palette.as_ref().unwrap());
    let chat_items: Vec<_> = all_items.iter().filter(|i| i.id.starts_with("chat:")).collect();
    let ids: Vec<&str> = chat_items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids.len(), 4, "only the 4 ordinary chats in live workspaces should appear: {ids:?}");
    assert!(ids.contains(&"chat:alpha-tie-01"));
    assert!(ids.contains(&"chat:beta-tie-02"));
    assert!(ids.contains(&"chat:beta-unique-99"));
    assert!(ids.contains(&"chat:nows-chat-01"));
    let nows_row = chat_items.iter().find(|i| i.id == "chat:nows-chat-01").unwrap();
    assert_eq!(nows_row.workspace_name.as_deref(), Some("Chats"));

    // Active workspace ("Alpha") wins ties on identical titles even though Beta's chat is newer.
    app.fill(PALETTE_INPUT_KEY, "Deploy checklist");
    let (tied, _) = items_for(app.state(), app.state().command_palette.as_ref().unwrap());
    let tied_ids: Vec<&str> = tied.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(tied_ids, vec!["chat:alpha-tie-01", "chat:beta-tie-02"]);

    // Workspace name + combined workspace/title search works across workspaces.
    app.fill(PALETTE_INPUT_KEY, "beta-repo Billing");
    let (ws_hits, _) = items_for(app.state(), app.state().command_palette.as_ref().unwrap());
    assert_eq!(ws_hits.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec!["chat:beta-unique-99"]);

    // 4+ char chat ID prefix matches, short <4 char prefix and date do not.
    app.fill(PALETTE_INPUT_KEY, "beta-uni");
    let (prefix_hits, _) = items_for(app.state(), app.state().command_palette.as_ref().unwrap());
    assert_eq!(prefix_hits.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec!["chat:beta-unique-99"]);

    app.fill(PALETTE_INPUT_KEY, "2026");
    let (date_hits, _) = items_for(app.state(), app.state().command_palette.as_ref().unwrap());
    assert!(date_hits.is_empty(), "dates must not be searchable");

    // Pasting a missing aiden://chat/<id> link shows explicit status banner.
    app.fill(PALETTE_INPUT_KEY, "aiden://chat/does-not-exist-999");
    app.pump();
    assert!(app.h.by_key("chat-deep-link-missing").is_some(), "missing deep-link banner must render");
    assert!(app.has_text("No saved chat matches that link. Check that the link points to a chat on this computer."));

    // Pasting a valid link jumps directly to that chat across workspaces and switches workspace.
    app.fill(PALETTE_INPUT_KEY, "aiden://chat/beta-unique-99");
    let (link_hits, status) = items_for(app.state(), app.state().command_palette.as_ref().unwrap());
    assert!(status.is_none());
    assert_eq!(link_hits.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec!["chat:beta-unique-99"]);
    app.press("Enter");
    app.wait_until("palette closed", |a| a.h.by_key(PALETTE_CONTENT_KEY).is_none());
    assert_eq!(app.state().open_chat_id(), Some("beta-unique-99"));
    assert_eq!(app.state().composer_snap.active_workspace_id.as_deref(), Some(beta_id.as_str()));
}

#[test]
fn e2e_copy_chat_link_and_removed_workspace_chat_guard() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Alpha"));
    app.finish_lm_studio_onboarding();
    let alpha_id = app.state().workspaces.iter().find(|w| w.name == "Alpha").unwrap().id.clone();

    let mut app = app.relaunch_with(|profile| {
        let chats_dir = profile.paths.user_data.join("chats");
        std::fs::create_dir_all(&chats_dir).unwrap();
        write_chat(&chats_dir, "ordinary-1", json!({ "workspaceId": alpha_id, "title": "Ordinary", "createdAt": T_OLD, "updatedAt": T_OLD }));
        write_chat(&chats_dir, "temp-1", json!({ "workspaceId": alpha_id, "title": "Temp", "ephemeral": true, "createdAt": T_OLD, "updatedAt": T_OLD }));
        write_chat(&chats_dir, "assistant-1", json!({ "workspaceId": "assistant", "title": "Assistant", "createdAt": T_OLD, "updatedAt": T_OLD }));
        write_chat(&chats_dir, "bot-1", json!({ "workspaceId": alpha_id, "title": "Bot", "botId": "bot-alpha", "createdAt": T_OLD, "updatedAt": T_OLD }));
        write_chat(&chats_dir, "feature-1", json!({ "workspaceId": alpha_id, "title": "Design", "owner": { "kind": "design" }, "createdAt": T_OLD, "updatedAt": T_OLD }));
        write_chat(&chats_dir, "removed-ws-1", json!({ "workspaceId": "ws-gone", "title": "Orphan", "createdAt": T_OLD, "updatedAt": T_OLD }));
    });
    app.h.update(|s, _| {
        s.reload_workspaces();
        s.reload_chats();
        s.new_chat(Some(&alpha_id));
        s.sync();
    });
    app.pump();

    // Unsaved Home draft cannot copy link.
    assert_eq!(app.state().route(), &Route::Home);
    assert!(!app.state().kernel.commands.can_run(CommandId::ChatCopyLink, app.state()));

    // Ordinary saved chat in live workspace copies `aiden://chat/ordinary-1` and toasts.
    let clipboard = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clipboard);
    app.h.update(|s, _| {
        s.navigate(Route::Chat { chat_id: "ordinary-1".to_owned() });
        s.sync();
    });
    app.pump();
    assert!(app.state().kernel.commands.can_run(CommandId::ChatCopyLink, app.state()));
    app.h.update(|s, tx| {
        assert!(aiden_desktop::commands::run(s, CommandId::ChatCopyLink, tx));
    });
    app.pump();
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some("aiden://chat/ordinary-1"));
    assert!(toast_shown(&app, COPY_LINK_TOAST));

    // Temporary, Assistant, Bot, and feature-owned chats never enable Copy chat link.
    for blocked in ["temp-1", "assistant-1", "bot-1", "feature-1"] {
        app.h.update(|s, _| {
            s.navigate(Route::Chat { chat_id: blocked.to_owned() });
            s.sync();
        });
        app.pump();
        assert!(
            !app.state().kernel.commands.can_run(CommandId::ChatCopyLink, app.state()),
            "chat.copyLink must be disabled for {blocked}"
        );
    }

    // Removed-workspace chat: active workspace stays on Alpha, Copy chat link disabled, toasts error.
    app.h.update(|s, _| {
        s.navigate(Route::Chat { chat_id: "ordinary-1".to_owned() });
        s.sync();
    });
    app.pump();
    assert_eq!(app.state().composer_snap.active_workspace_id.as_deref(), Some(alpha_id.as_str()));

    app.h.update(|s, _| {
        s.navigate(Route::Chat { chat_id: "removed-ws-1".to_owned() });
        s.sync();
    });
    app.pump();
    assert_eq!(
        app.state().composer_snap.active_workspace_id.as_deref(),
        Some(alpha_id.as_str()),
        "opening a chat whose workspace was removed must not switch active_workspace_id"
    );
    assert!(!app.state().kernel.commands.can_run(CommandId::ChatCopyLink, app.state()));
    assert!(toast_shown(&app, MISSING_WORKSPACE_TOAST));
}

#[test]
fn e2e_deep_link_cold_start_warm_dispatch_strict_rejection_and_protocol_gate() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Alpha"));
    app.finish_lm_studio_onboarding();
    let beta_dir = app.paths().home.join("beta-dl");
    std::fs::create_dir_all(&beta_dir).unwrap();
    let mut alpha_id = String::new();
    let mut beta_id = String::new();
    app.h.update(|s, _| {
        beta_id = aiden_desktop::workspaces::add_folder(s, &beta_dir).unwrap();
        s.reload_workspaces();
        alpha_id = s.workspaces.iter().find(|w| w.name == "Alpha").unwrap().id.clone();
    });

    let mut app = app.relaunch_with(|profile| {
        let chats_dir = profile.paths.user_data.join("chats");
        std::fs::create_dir_all(&chats_dir).unwrap();
        write_chat(&chats_dir, "chat-alpha", json!({ "workspaceId": alpha_id, "title": "Alpha Chat", "createdAt": T_OLD, "updatedAt": T_OLD }));
        write_chat(&chats_dir, "chat-beta", json!({ "workspaceId": beta_id, "title": "Beta Chat", "createdAt": T_OLD, "updatedAt": T_NEW }));
        write_chat(&chats_dir, "chat-temp", json!({ "workspaceId": alpha_id, "title": "Temp", "ephemeral": true, "createdAt": T_OLD, "updatedAt": T_OLD }));
        write_chat(&chats_dir, "chat-bot", json!({ "workspaceId": alpha_id, "title": "Bot", "botId": "b1", "createdAt": T_OLD, "updatedAt": T_OLD }));
        write_chat(&chats_dir, "chat-assistant", json!({ "workspaceId": "assistant", "title": "Assistant", "createdAt": T_OLD, "updatedAt": T_OLD }));
        write_chat(&chats_dir, "chat-orphan", json!({ "workspaceId": "ws-missing", "title": "Orphan", "createdAt": T_OLD, "updatedAt": T_OLD }));
    });
    app.pump();

    // 1. Cold-start queueing: simulate pre-ready intake from Home, verify no early route switch, then flush.
    app.h.update(|s, _| {
        s.navigate(Route::Home);
        s.navigation.deep_link = aiden_shell_core::app_navigation::DeepLinkCoordinator::new();
        let argv = vec!["--flag".to_owned(), "aiden://chat/chat-alpha".to_owned()];
        assert_eq!(handle_argv(s, &argv, None), Some(DeepLinkIntake::Queued { chat_id: "chat-alpha".to_owned() }));
        assert_eq!(handle_argv(s, &["--plain-flag".to_owned()], None), None);
        assert_eq!(s.route(), &Route::Home);
        mark_ready_and_flush(s);
    });
    app.pump();
    assert_eq!(app.state().open_chat_id(), Some("chat-alpha"));

    // 2. Warm dispatch closes open command palette and opens target chat in another workspace.
    open_search_chats(&mut app);
    app.h.update(|s, tx| {
        assert_eq!(
            handle_incoming_url(s, "aiden://chat/chat-beta", Some(tx)),
            DeepLinkIntake::Dispatch { chat_id: "chat-beta".to_owned() }
        );
    });
    app.pump();
    assert!(app.h.by_key(PALETTE_CONTENT_KEY).is_none(), "warm deep link must dismiss open command palette");
    assert_eq!(app.state().open_chat_id(), Some("chat-beta"));
    assert_eq!(app.state().composer_snap.active_workspace_id.as_deref(), Some(beta_id.as_str()));

    // 3. Invalid/malformed URLs are rejected with zero navigation and no toast.
    for bad in [
        "aiden://settings/general",
        "aiden://chat/chat-alpha?prompt=rm",
        "aiden://chat/chat-alpha#frag",
        "aiden://chat/a%2Fb",
        "aiden://chat/..",
        "https://example.com/chat/chat-alpha",
    ] {
        app.h.update(|s, tx| {
            let intake = handle_incoming_url(s, bad, Some(tx));
            assert!(matches!(intake, DeepLinkIntake::Rejected { .. }), "expected rejection for {bad}: {intake:?}");
        });
    }
    app.pump();
    assert_eq!(app.state().open_chat_id(), Some("chat-beta"), "rejected URLs must never navigate");
    assert!(!toast_shown(&app, CHAT_NOT_FOUND_TOAST), "rejected malformed URLs must not show not-found toast");

    // 4. Valid-syntax links to missing, Temporary, Bot, Assistant, or removed-workspace chats show
    // not-found toast without changing the active route.
    for unopenable in ["chat-missing", "chat-temp", "chat-bot", "chat-assistant", "chat-orphan"] {
        let url = format!("aiden://chat/{unopenable}");
        app.h.update(|s, tx| {
            assert_eq!(
                handle_incoming_url(s, &url, Some(tx)),
                DeepLinkIntake::Dispatch { chat_id: unopenable.to_owned() }
            );
        });
        app.pump();
        assert_eq!(app.state().open_chat_id(), Some("chat-beta"), "{unopenable} must not change active route");
        assert!(toast_shown(&app, CHAT_NOT_FOUND_TOAST), "{unopenable} must show not-found toast");
    }

    // 5. Protocol registration gate: disabled in debug without opt-in env, enabled with opt-in env.
    let proto_root = tempfile::tempdir().expect("tempdir");
    let proto_paths = aiden_desktop::launch::test_profile(proto_root.path());
    aiden_desktop::launch::bootstrap(&proto_paths).expect("bootstrap");
    let dev_env = EnvSnapshot::default();
    let opted_in_env = EnvSnapshot::from_pairs([(AIDEN_DEV_DEEP_LINK_PROTOCOL_ENV, "1")]);
    let launch = aiden_desktop::launch::launch_env(&dev_env, Platform::MacOs, (1280.0, 800.0));
    let win_state = aiden_desktop::ui_state::load_window_state(&proto_paths.user_data);
    let rune_app = aiden_desktop::rune_app(move || aiden_desktop::App::new(proto_paths, launch), &win_state);
    let handle = rune_app.handle();
    assert!(!register_protocol_if_enabled(&handle, &dev_env, Platform::MacOs));
    assert!(register_protocol_if_enabled(&handle, &opted_in_env, Platform::MacOs));
}

#[test]
fn e2e_on_open_url_brings_closed_window_forward_and_dedups_cold_start_argv() {
    let root = tempfile::tempdir().expect("tempdir");
    let paths = aiden_desktop::launch::test_profile(root.path());
    aiden_desktop::launch::bootstrap(&paths).expect("bootstrap");
    let env = EnvSnapshot::default();
    let launch = aiden_desktop::launch::launch_env(&env, Platform::MacOs, (1280.0, 800.0));
    let win_state = aiden_desktop::ui_state::load_window_state(&paths.user_data);

    let rune_app = aiden_desktop::rune_app(move || aiden_desktop::App::new(paths, launch), &win_state);
    let handle = rune_app.handle();
    let mut rt = rune_app.headless_runtime((1280.0, 800.0), rune::Env::default());
    rt.frame(0.0);

    // Seed an ordinary saved chat in the live default workspace through ChatStore so its index sees it.
    let ws_id = rt.state.workspaces.first().expect("default workspace").id.clone();
    rt.update(|s, _| {
        s.services
            .chats
            .create(aiden_chats::store::NewChat {
                id: Some("closed-win-chat".to_owned()),
                title: Some("Closed Window Target".to_owned()),
                workspace_id: Some(ws_id.clone()),
                ..Default::default()
            })
            .expect("seed closed-win-chat");
        s.reload_chats();
        mark_ready_and_flush(s);
        s.sync();
    });

    // Simulate app hidden / window closed (macOS keep_running with no window open).
    rt.update(|_, tx| tx.hide_app());
    handle.close();
    assert_eq!(rt.take_app_hide_request(), Some(rune::AppHideRequest::Hide));
    let before_opens = window_open_requests(&rt.state);

    // 1. Valid OS link arrives while window is closed/hidden -> unhides, opens window, navigates.
    rt.update(|s, tx| on_open_url(s, "aiden://chat/closed-win-chat", tx));
    assert_eq!(rt.take_app_hide_request(), Some(rune::AppHideRequest::Unhide));
    assert_eq!(window_open_requests(&rt.state), before_opens + 1);
    assert_eq!(rt.state.open_chat_id(), Some("closed-win-chat"));

    // 2. Rejected malformed OS link arrives while hidden -> still brings window forward, no route change.
    rt.update(|_, tx| tx.hide_app());
    handle.close();
    assert_eq!(rt.take_app_hide_request(), Some(rune::AppHideRequest::Hide));
    rt.update(|s, tx| on_open_url(s, "aiden://settings/general", tx));
    assert_eq!(rt.take_app_hide_request(), Some(rune::AppHideRequest::Unhide));
    assert_eq!(window_open_requests(&rt.state), before_opens + 2);
    assert_eq!(rt.state.open_chat_id(), Some("closed-win-chat"));

    // 3. Cold-start argv dedup: a link queued via handle_cold_start_argv is not re-dispatched when
    // Rune also delivers the same launch arg to on_open_url.
    rt.update(|s, tx| {
        s.navigation.deep_link = aiden_shell_core::app_navigation::DeepLinkCoordinator::new();
        let argv = vec!["aiden://chat/missing-once".to_owned()];
        assert_eq!(
            handle_cold_start_argv(s, &argv),
            Some(DeepLinkIntake::Queued { chat_id: "missing-once".to_owned() })
        );
        // Duplicate launch delivery through on_open_url does not enqueue a second copy.
        on_open_url(s, "aiden://chat/missing-once", tx);
        assert_eq!(s.navigation.deep_link.mark_ready_and_drain(), vec!["missing-once".to_owned()]);
    });
}

#[test]
fn e2e_deep_link_blocked_by_unsaved_file_or_running_git_preserves_edits_and_toasts() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Alpha"));
    app.finish_lm_studio_onboarding();
    let beta_dir = app.paths().home.join("beta-guard");
    std::fs::create_dir_all(&beta_dir).unwrap();
    let mut alpha_id = String::new();
    let mut beta_id = String::new();
    app.h.update(|s, _| {
        beta_id = aiden_desktop::workspaces::add_folder(s, &beta_dir).unwrap();
        s.reload_workspaces();
        alpha_id = s.workspaces.iter().find(|w| w.name == "Alpha").unwrap().id.clone();
    });

    let mut app = app.relaunch_with(|profile| {
        let chats_dir = profile.paths.user_data.join("chats");
        std::fs::create_dir_all(&chats_dir).unwrap();
        write_chat(
            &chats_dir,
            "chat-alpha-guard",
            json!({ "workspaceId": alpha_id, "title": "Alpha Guard", "createdAt": T_OLD, "updatedAt": T_OLD }),
        );
        write_chat(
            &chats_dir,
            "chat-beta-guard",
            json!({ "workspaceId": beta_id, "title": "Beta Guard", "createdAt": T_OLD, "updatedAt": T_NEW }),
        );
    });
    app.h.update(|s, _| {
        s.navigate(Route::Chat { chat_id: "chat-alpha-guard".to_owned() });
        s.environment_ui.file_dirty = true;
        s.sync();
    });
    app.pump();

    // 1. Unsaved file edits block cross-workspace deep-link navigation and preserve `file_dirty`.
    app.h.update(|s, tx| {
        assert_eq!(
            handle_incoming_url(s, "aiden://chat/chat-beta-guard", Some(tx)),
            DeepLinkIntake::Dispatch { chat_id: "chat-beta-guard".to_owned() }
        );
    });
    app.pump();
    assert_eq!(app.state().open_chat_id(), Some("chat-alpha-guard"), "unsaved file must hold route");
    assert!(app.state().environment_ui.file_dirty, "unsaved file edits must not be discarded");
    assert!(toast_shown(&app, DEEP_LINK_BLOCKED_UNSAVED_FILE));

    // 2. Running Git operation also blocks deep-link navigation.
    app.h.update(|s, _| {
        s.environment_ui.file_dirty = false;
        s.environment_ui.git_busy = true;
        s.sync();
    });
    app.h.update(|s, tx| {
        assert_eq!(
            handle_incoming_url(s, "aiden://chat/chat-beta-guard", Some(tx)),
            DeepLinkIntake::Dispatch { chat_id: "chat-beta-guard".to_owned() }
        );
    });
    app.pump();
    assert_eq!(app.state().open_chat_id(), Some("chat-alpha-guard"), "running Git must hold route");
    assert!(toast_shown(&app, DEEP_LINK_BLOCKED_GIT_BUSY));

    // 3. Clearing blockers allows the deep link to navigate cleanly.
    app.h.update(|s, _| {
        s.environment_ui.git_busy = false;
        s.sync();
    });
    app.h.update(|s, tx| {
        assert_eq!(
            handle_incoming_url(s, "aiden://chat/chat-beta-guard", Some(tx)),
            DeepLinkIntake::Dispatch { chat_id: "chat-beta-guard".to_owned() }
        );
    });
    app.pump();
    assert_eq!(app.state().open_chat_id(), Some("chat-beta-guard"));
}
