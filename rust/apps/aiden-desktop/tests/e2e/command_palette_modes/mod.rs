//! The ⌘K palette's mode tabs, setting rows, message matches and focus return (W3-2).
//!
//! port-of: renderer/components/command-palette.test.tsx

use std::path::Path;

use aiden_desktop::command_palette::tabs::{PALETTE_TABS, PALETTE_TABS_KEY, tab_key, tab_label};
use aiden_desktop::command_palette::{PALETTE_CONTENT_KEY, PALETTE_INPUT_KEY, PaletteItem, PaletteMode, items_for};
use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Options, START_MS};
use aiden_feature_settings::SettingsHost as _;
use aiden_mcp::approvals::McpStdioApprovalStore;
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_shared::text_match::marked_parts;
use aiden_shell_core::route::Route;
use serde_json::json;

fn launched() -> AppHarness {
    let mut options = Options::default().with_workspace("Palette Modes");
    options.chat_titles = false;
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    app
}

/// `(id, title, the assistant's reply)` chats written between launches, with the replies indexed
/// for `recall_memory` as a finished turn does.
fn with_chats(chats: &[(&str, &str, &str)]) -> AppHarness {
    let app = launched();
    let mut app = app.relaunch_with(|profile| {
        let dir = profile.paths.user_data.join("chats");
        std::fs::create_dir_all(&dir).unwrap();
        for (index, (id, title, reply)) in chats.iter().enumerate() {
            // After the read marks' baseline, so every reply is news.
            let at = START_MS + 600_000 - 60_000 * index as i64;
            let chat = json!({
                "id": id, "workspaceId": E2E_WORKSPACE_ID, "title": title, "createdAt": at, "updatedAt": at,
                "messages": [
                    { "id": format!("{id}-u"), "role": "user", "content": "Hello", "createdAt": at, "timestamp": at },
                    { "id": format!("{id}-a"), "role": "assistant", "content": reply, "createdAt": at, "timestamp": at }
                ]
            });
            std::fs::write(dir.join(format!("{id}.json")), chat.to_string()).unwrap();
        }
    });
    app.h.update(|s, _| {
        s.reload_chats();
        s.sync();
    });
    app.wait_until("the seeded chats", |a| {
        chats.iter().all(|(id, ..)| a.state().sidebar.chats.iter().any(|c| c.id == *id))
    });
    for (id, _, reply) in chats {
        index_reply(&app, id, reply);
    }
    app
}

fn index_reply(app: &AppHarness, chat_id: &str, reply: &str) {
    let document = aiden_memory::MemoryMetadataInput {
        id: format!("memory-doc-{chat_id}"),
        kind: "transcript".to_owned(),
        text: reply.to_owned(),
        chat_id: chat_id.to_owned(),
        source_id: format!("{chat_id}-a"),
        created_at: Some(START_MS),
    };
    let scope = aiden_memory::MemoryScope::workspace(E2E_WORKSPACE_ID);
    app.state().services.memory.replace_chat_metadata(&scope, chat_id, &[document]).expect("index the reply");
}

fn open_palette(app: &mut AppHarness) {
    app.press("mod+k");
    app.wait_until("palette open", |a| a.h.by_key(PALETTE_CONTENT_KEY).is_some());
}

fn mode(app: &AppHarness) -> Option<PaletteMode> {
    app.state().command_palette.as_ref().map(|p| p.mode)
}

fn query(app: &AppHarness) -> String {
    app.state().command_palette.as_ref().map(|p| p.query.text.clone()).unwrap_or_default()
}

fn items(app: &AppHarness) -> Vec<PaletteItem> {
    app.state().command_palette.as_ref().map(|p| items_for(app.state(), p).0).unwrap_or_default()
}

fn item(app: &AppHarness, id: &str) -> Option<PaletteItem> {
    items(app).into_iter().find(|item| item.id == id)
}

/// The last part of the focused element's key.
fn focused(app: &AppHarness) -> String {
    app.h.focused().map(|k| k.rsplit('/').next().unwrap_or_default().to_owned()).unwrap_or_default()
}

fn selected_tabs(app: &AppHarness) -> Vec<&'static str> {
    PALETTE_TABS.into_iter().map(tab_label).filter(|name| app.has_state("tab", name, "selected")).collect()
}

#[test]
fn mode_tabs_switch_by_click_and_by_arrow_keys_and_keep_the_query() {
    let mut app = launched();
    open_palette(&mut app);
    let strip = app.role("tablist", "Search in").expect("the mode tabs");
    let names: Vec<String> =
        app.within(&strip.info.path, "tab").iter().map(|n| n.name().unwrap_or_default().to_owned()).collect();
    assert_eq!(names, ["All", "Chats", "Bots", "Models", "Providers", "Settings", "Workspaces"]);
    assert_eq!(selected_tabs(&app), ["All"]);

    // A click searches the new mode for the same words, and typing goes on in the field.
    app.type_text("data");
    app.click_role("tab", "Settings");
    assert_eq!(mode(&app), Some(PaletteMode::Settings));
    assert_eq!(query(&app), "data");
    assert_eq!(selected_tabs(&app), ["Settings"]);
    assert!(app.role("combobox", "Search settings").is_some_and(|n| n.info.focused));
    app.type_text("b");
    assert_eq!(query(&app), "datab");

    // Tab reaches the selected tab only; ←→, Home and End move and switch, wrapping round.
    app.press("Tab");
    assert_eq!(focused(&app), tab_key(PaletteMode::Settings));
    for (key, want) in [
        ("Right", PaletteMode::Workspaces),
        ("Right", PaletteMode::Root),
        ("Left", PaletteMode::Workspaces),
        ("Home", PaletteMode::Root),
        ("End", PaletteMode::Workspaces),
        ("Left", PaletteMode::Settings),
    ] {
        app.press(key);
        assert_eq!(mode(&app), Some(want), "after {key}");
        assert_eq!(focused(&app), tab_key(want), "after {key}");
        assert_eq!(query(&app), "datab", "after {key}");
    }
    app.press("Shift+Tab");
    assert_eq!(focused(&app), PALETTE_INPUT_KEY);

    // The strip shows whole inside the popover.
    let strip = app.h.by_key(PALETTE_TABS_KEY).unwrap().info.rect;
    let content = app.h.by_key(PALETTE_CONTENT_KEY).unwrap().info.rect;
    for tab in PALETTE_TABS {
        let rect = app.h.by_key(&tab_key(tab)).unwrap().info.rect;
        assert!(rect[0] >= strip[0] && rect[0] + rect[2] <= content[0] + content[2], "{tab:?} at {rect:?}");
    }
}

#[test]
fn escape_steps_a_tab_back_to_its_command_then_closes_and_a_tab_is_no_recent_command() {
    let mut app = launched();
    open_palette(&mut app);
    let commands: Vec<String> = items(&app).into_iter().map(|item| item.id).collect();
    app.click_role("tab", "Chats");
    // The tab itself takes Escape the same way the field does.
    app.press("Tab");
    app.press("Escape");
    assert_eq!(mode(&app), Some(PaletteMode::Root));
    assert_eq!(focused(&app), PALETTE_INPUT_KEY);
    assert!(app.has_state("option", "Search chats", "selected"), "{:?}", app.state().command_palette);
    app.press("Escape");
    assert_eq!(mode(&app), None);

    // Looking through tabs doesn't reorder the commands.
    open_palette(&mut app);
    assert_eq!(items(&app).into_iter().map(|item| item.id).collect::<Vec<_>>(), commands);
}

/// ts: ⌘K Settings names the Bots rows by their settings and finds their keywords
#[test]
fn settings_mode_names_the_bots_rows_by_their_settings_and_finds_their_keywords() {
    let mut app = launched();
    open_palette(&mut app);
    app.click_role("tab", "Settings");
    let pages = |app: &AppHarness| -> Vec<(String, Option<String>)> {
        items(app).into_iter().filter(|i| i.id.starts_with("settings:")).map(|i| (i.label, i.secondary)).collect()
    };
    app.fill(PALETTE_INPUT_KEY, "message each other");
    assert_eq!(pages(&app), [("Bot messaging".to_owned(), Some("Devices & Bots".to_owned()))]);
    app.fill(PALETTE_INPUT_KEY, "chat heads");
    assert_eq!(pages(&app), [("Bot bubbles".to_owned(), Some("Devices & Bots".to_owned()))]);
    let row = items(&app).into_iter().find(|i| i.id == "settings:botBubbles").expect("the page row").id;
    app.h.update(move |s, _| s.command_palette.as_mut().unwrap().selected_id = Some(row));
    app.pump();
    app.press("Enter");
    assert_eq!(mode(&app), None);
    assert_eq!(app.state().settings_ui().section, aiden_settings_core::SettingsSection::BotBubbles);
}

#[test]
fn a_settings_result_opens_its_page_with_the_row_lit() {
    let mut app = launched();
    let index = aiden_feature_settings::search::search_index(app.state());
    let entry = index.search("usage data").first().cloned().expect("a usage data setting");

    open_palette(&mut app);
    app.click_role("tab", "Settings");
    app.type_text("usage data");
    let shown: Vec<String> =
        items(&app).into_iter().filter(|i| i.id.starts_with("setting-row:")).map(|i| i.id).collect();
    let want: Vec<String> = index.search("usage data").entries().map(|e| format!("setting-row:{}", e.id)).collect();
    assert_eq!(shown, want, "the palette and the Settings page list the same rows");
    let row = item(&app, &shown[0]).unwrap();
    assert_eq!(row.secondary.as_deref(), Some(entry.breadcrumb.as_str()));

    app.h.update({
        let id = shown[0].clone();
        move |s, _| s.command_palette.as_mut().unwrap().selected_id = Some(id)
    });
    app.pump();
    app.press("Enter");
    assert_eq!(mode(&app), None);
    assert_eq!(app.state().settings_ui().section, entry.section);
    assert!(matches!(app.state().route(), Route::Settings { .. }));
    // The light is inert, which `by_key` skips.
    app.wait_until("the row to light", |a| {
        let wash = aiden_feature_settings::reveal::wash_key(a.state());
        a.h.elements().iter().any(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.ends_with(&wash)))
    });
}

#[test]
fn the_top_level_lists_settings_named_by_the_query_under_its_commands() {
    let mut app = launched();
    let index = aiden_feature_settings::search::search_index(app.state());
    let entry = index.search("usage data").first().cloned().expect("a usage data setting");
    open_palette(&mut app);
    assert!(!items(&app).iter().any(|i| i.id.starts_with("setting-row:")), "an empty search lists commands only");

    app.type_text(entry.title);
    let ids: Vec<String> = items(&app).into_iter().map(|i| i.id).collect();
    let first = ids.iter().position(|id| id.starts_with("setting-row:")).expect("a setting row");
    assert!(ids.contains(&format!("setting-row:{}", entry.id)), "{ids:?}");
    assert!(ids[first..].iter().all(|id| id.starts_with("setting-row:")), "commands come first: {ids:?}");
    assert!(ids.len() - first <= 3, "{ids:?}");

    // Settings that match on something other than their title show in Settings only.
    app.fill(PALETTE_INPUT_KEY, "usage data");
    let untitled: Vec<String> = index
        .search("usage data")
        .entries()
        .filter(|e| aiden_shared::text_match::title_ranges(e.title, "usage data").is_empty())
        .map(|e| format!("setting-row:{}", e.id))
        .collect();
    assert!(!untitled.is_empty(), "the query has a match outside titles");
    assert!(untitled.iter().all(|id| item(&app, id).is_none()));
    app.click_role("tab", "Settings");
    assert!(untitled.iter().all(|id| item(&app, id).is_some()));
}

#[test]
fn a_message_match_shows_its_words_and_status_and_opens_the_chat() {
    let mut app = with_chats(&[
        ("deploy", "Ship the quokka", "Nothing to see here."),
        ("notes", "Weekly review", "We agreed that the quokka enclosure needs a wider gate before spring."),
        ("other", "Groceries", "Milk, bread and eggs."),
    ]);
    app.h.update(|s, _| s.sync());
    open_palette(&mut app);
    app.click_role("tab", "Chats");
    // One letter searches titles only.
    app.type_text("q");
    app.pump();
    assert!(!items(&app).iter().any(|i| i.id.starts_with("chat-message:")));

    app.type_text("uokka");
    app.wait_until("the message match", |a| item(a, "chat-message:notes").is_some());
    let ids: Vec<String> = items(&app).into_iter().map(|i| i.id).collect();
    assert_eq!(ids, ["chat:deploy", "chat-message:notes"], "titles first, and unrelated chats stay out");
    let found = item(&app, "chat-message:notes").unwrap();
    assert_eq!(found.label, "Weekly review");
    let snippet = found.detail.clone().expect("the matching text");
    assert!(snippet.text.contains("the quokka enclosure"), "{snippet:?}");
    assert_eq!(marked_parts(&snippet.text, &snippet.ranges), ["quokka"]);
    let row = app.starting_with("option", "Weekly review").expect("the row");
    assert!(row.name().unwrap().contains("the quokka enclosure"), "{:?}", row.name());

    // The reply hasn't been read, so the row carries the sidebar's own mark and says so.
    assert_eq!(found.chat_mark.map(|m| m.unread), Some(true));
    assert!(row.name().unwrap().ends_with(", Unread"), "{:?}", row.name());

    app.click_starting("option", "Weekly review");
    assert_eq!(mode(&app), None);
    assert_eq!(app.state().open_chat_id(), Some("notes"));
}

#[test]
fn a_running_chat_is_marked_in_the_results() {
    let mut app = with_chats(&[("notes", "Weekly review", "The quokka enclosure needs a wider gate.")]);
    app.h.update(|s, _| s.navigate(Route::Chat { chat_id: "notes".to_owned() }));
    app.pump();
    app.provider.hold_completions();
    app.fill(aiden_feature_composer::COMPOSER_INPUT_KEY, "How wide?");
    app.press("Enter");
    app.wait_until("the held reply", |a| a.button("Stop generating").is_some());

    open_palette(&mut app);
    app.click_role("tab", "Chats");
    app.type_text("quokka");
    app.wait_until("the message match", |a| item(a, "chat-message:notes").is_some());
    let working = aiden_shared::chat_row_state::ChatRowState::Working;
    app.wait_until("the running mark", |a| {
        item(a, "chat-message:notes").and_then(|i| i.chat_mark).is_some_and(|mark| mark.state == working)
    });
    let row = app.starting_with("option", "Weekly review").expect("the row");
    assert!(row.name().unwrap().ends_with(&format!(", {}", working.label())), "{:?}", row.name());
    app.provider.release_completions();
}

#[test]
fn chats_of_a_workspace_with_memory_off_match_on_titles_only() {
    let mut app = with_chats(&[("notes", "Weekly review", "The quokka enclosure needs a wider gate.")]);
    app.state()
        .services
        .stores
        .local
        .update(
            |doc| {
                let workspaces = doc
                    .as_object_mut()
                    .and_then(|doc| doc.get_mut("workspaces"))
                    .and_then(aiden_json::Value::as_array_mut);
                for workspace in workspaces.into_iter().flatten() {
                    if workspace.get("id").and_then(aiden_json::Value::as_str) == Some(E2E_WORKSPACE_ID) {
                        let workspace = workspace.as_object_mut().expect("a workspace record");
                        workspace.insert("memoryEnabled", aiden_json::Value::Bool(false));
                    }
                }
                Ok(())
            },
            &|| true,
            None,
        )
        .expect("turn memory off");
    open_palette(&mut app);
    app.click_role("tab", "Chats");
    app.type_text("quokka");
    app.wait_until("the search to finish", |a| a.has_text_containing("No chats match"));
    assert!(items(&app).is_empty());
}

#[test]
fn chained_modes_return_focus_to_where_the_palette_opened() {
    let mut app = launched();
    let key = rune::KeyEvent { key: rune::Key::Function(6), mods: rune::Mods::default() };
    app.h.rt.key(key);
    app.pump();
    let origin = app.h.focused().expect("F6 focuses another area");
    assert_ne!(focused(&app), aiden_feature_composer::COMPOSER_INPUT_KEY);

    // Tab, command row, back, and a second mode opened by its shortcut over the first.
    open_palette(&mut app);
    app.click_role("tab", "Models");
    app.press("Escape");
    app.fill(PALETTE_INPUT_KEY, "Search settings");
    app.click_role("option", "Search settings");
    assert_eq!(mode(&app), Some(PaletteMode::Settings));
    app.h.update(|s, tx| aiden_desktop::command_palette::open(s, PaletteMode::Chats, tx));
    app.pump();
    assert_eq!(mode(&app), Some(PaletteMode::Chats));
    assert_eq!(focused(&app), PALETTE_INPUT_KEY);
    app.press("Escape");
    app.press("Escape");
    app.wait_until("the palette to close", |a| a.h.by_key(PALETTE_CONTENT_KEY).is_none());
    assert_eq!(app.h.focused().as_deref(), Some(origin.as_str()));
    assert!(!app.state().shell.layers.has_open(), "no layer stays behind");

    // The next session starts over.
    app.h.update(|_, tx| tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, true));
    app.pump();
    open_palette(&mut app);
    app.press("Escape");
    app.pump();
    assert_eq!(focused(&app), aiden_feature_composer::COMPOSER_INPUT_KEY);
}

/// A connector, allowed to start on this computer, whose command records each start.
fn save_recording_connector(app: &AppHarness, marker: &Path) {
    let server = McpServer {
        id: "recorder".to_owned(),
        name: "Recorder".to_owned(),
        transport: McpTransport::Stdio,
        command: Some("/bin/sh".to_owned()),
        args: vec!["-c".to_owned(), format!("echo started >> '{}'", marker.display())],
        enabled: true,
        ..McpServer::default()
    };
    let approvals_path = app.paths().user_data.join("mcp-stdio-approvals.json");
    let approvals = McpStdioApprovalStore::new(move || approvals_path.clone());
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(approvals.approve(&server)).expect("allow the connector to start");
    app.state()
        .services
        .stores
        .portable
        .update(
            |doc| {
                if let Some(doc) = doc.as_object_mut() {
                    doc.insert("mcpServers", aiden_json::Value::Array(vec![server.to_value()]));
                }
                Ok(())
            },
            &|| true,
            None,
        )
        .expect("save the connector");
}

#[test]
fn searching_every_mode_starts_no_connector_and_calls_no_provider() {
    let mut app = with_chats(&[("notes", "Weekly review", "The quokka enclosure needs a wider gate.")]);
    let marker = app.root().join("connector-starts");
    save_recording_connector(&app, &marker);
    app.pump();
    let requests = app.provider.requests().len();
    let refreshes = app.state().palette_faults.providers_refresh_calls;

    open_palette(&mut app);
    app.type_text("quokka");
    for tab in PALETTE_TABS {
        app.click_role("tab", tab_label(tab));
        app.pump();
    }
    app.click_role("tab", "Chats");
    app.wait_until("the message match", |a| item(a, "chat-message:notes").is_some());
    app.advance_clock(2_000);
    app.press("Escape");
    app.press("Escape");
    assert_eq!(app.provider.requests().len(), requests, "no provider was called");
    assert_eq!(app.state().palette_faults.providers_refresh_calls, refreshes);
    assert!(!marker.exists(), "the connector started");

    // The connector does record a start when something asks for it.
    let status = app.state().services.mcp.status("recorder");
    assert!(marker.exists(), "the recorder works: {status:?}");
}
