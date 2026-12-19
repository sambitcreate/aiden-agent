//! port-of: tests/e2e/draft-agent-chats.spec.ts
//!
//! Partial: legacy-chat migration, unreadable history, late receipts and the New chat in…
//! picker flows are excluded in the desktop ledger shard with their milestones.

use std::path::Path;

use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_json::Value;

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

/// `regularChats(root)`: saved chats outside Bots and the assistant, with their messages.
fn regular_chats(root: &Path) -> Vec<Value> {
    let Some(index) = aiden_e2e::read_optional_json(&root.join("chats").join("index.json")) else { return Vec::new() };
    index
        .as_array()
        .into_iter()
        .flatten()
        .filter(|chat| {
            chat.get("botId").is_none() && chat.get("workspaceId").and_then(Value::as_str) != Some("assistant")
        })
        .filter_map(|chat| chat.get("id").and_then(Value::as_str))
        .map(|id| aiden_e2e::read_json(&root.join("chats").join(format!("{id}.json"))))
        .collect()
}

fn draft_rows(app: &AppHarness) -> Vec<String> {
    app.state().sidebar.chats.iter().filter(|c| c.draft).map(|c| c.id.clone()).collect()
}

fn palette_option_names(app: &AppHarness) -> Vec<String> {
    let Some(list) = app.h.by_key("command-palette-list") else { return Vec::new() };
    app.within(&list.info.path, "option").iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

fn palette_search_focused(app: &AppHarness) -> bool {
    app.h.focused().as_deref() == Some(aiden_desktop::command_palette::PALETTE_INPUT_KEY)
}

fn composer(app: &AppHarness) -> String {
    app.state().composer.edit.text.clone()
}

/// The composer textbox, found the way TS does (`page.locator("textarea")`): by element, not by
/// accessible name. The Rune textbox is named by its placeholder, so `role("textbox", "Message")`
/// was a Rust-only assumption.
fn composer_input(app: &AppHarness) -> bool {
    app.h.by_key(COMPOSER_INPUT_KEY).is_some()
}

/// The composer's accessible name: its placeholder (`textarea[placeholder]`).
fn composer_placeholder(app: &AppHarness) -> String {
    app.h.by_key(COMPOSER_INPUT_KEY).and_then(|n| n.name().map(str::to_owned)).unwrap_or_default()
}

/// `toBeEditable()`: the composer takes clicks and is not disabled.
fn composer_editable(app: &AppHarness) -> bool {
    app.h
        .by_key(COMPOSER_INPUT_KEY)
        .is_some_and(|n| app.hittable(&n) && !app.has_state("textbox", n.name().unwrap_or_default(), "disabled"))
}

fn messages_with_role<'a>(chat: &'a Value, role: &str) -> Vec<&'a str> {
    chat.get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some(role))
        .filter_map(|m| m.get("content").and_then(Value::as_str))
        .collect()
}

/// ts: abandoned drafts never persist; first send creates exactly one conversation and survives promotion
#[test]
fn abandoned_drafts_never_persist_first_send_creates_exactly_one_conversation_and_survives_promotion() {
    let mut app = launched();
    let root = app.paths().user_data.clone();
    assert!(regular_chats(&root).is_empty());
    app.fill(COMPOSER_INPUT_KEY, "Unsent draft stays off disk");
    app.click_button("Settings");
    assert!(regular_chats(&root).is_empty());
    // Leaving keeps the unsent text in this session only, never on disk.
    app.click_button("Back to app");
    app.wait_until("the composer", composer_input);
    assert_eq!(composer(&app), "Unsent draft stays off disk");
    assert!(regular_chats(&root).is_empty());
    for _ in 0..3 {
        app.click_button("New Agent");
        app.wait_until("the composer", composer_input);
    }
    // The typed draft is kept; repeated New Agent reuses one empty draft.
    assert_eq!(draft_rows(&app).len(), 2, "{:?}", draft_rows(&app));
    assert!(regular_chats(&root).is_empty());
    app.send("First persisted draft message");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chats = regular_chats(&root);
    assert_eq!(chats.len(), 1);
    assert!(!messages_with_role(&chats[0], "assistant").is_empty());
    assert_eq!(messages_with_role(&chats[0], "user"), vec!["First persisted draft message"]);
    let sent = chats[0].get("id").and_then(Value::as_str).expect("id").to_owned();
    app.click_button("New Agent");
    app.fill(COMPOSER_INPUT_KEY, "Another abandoned draft");

    let mut app = app.relaunch();
    app.wait_until("the composer", composer_input);
    let ids: Vec<String> =
        regular_chats(&root).iter().filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
    assert_eq!(ids, vec![sent]);
}

/// ts: the sidebar + starts a draft in its workspace and reuses only an empty draft
#[test]
fn the_sidebar_plus_starts_a_draft_in_its_workspace_and_reuses_only_an_empty_draft() {
    // Chat titles off: the fake provider answers the title request within the same pump as the
    // reply, so the seed title the TS test sees before the model title lands would never render.
    let mut app =
        AppHarness::launch(Options { chat_titles: false, ..Options::default().with_workspace("Aiden E2E workspace") });
    app.finish_lm_studio_onboarding();
    let root = app.paths().user_data.clone();
    // `addWorkspace("Second workspace")`: created through workspaces:create, then read back.
    let mut created = String::new();
    app.h.update(|s, _| {
        created = aiden_desktop::workspaces::create(s, "Second workspace", None).expect("create the second workspace");
        s.reload_workspaces();
        s.sync();
    });
    let workspace_id = created;
    app.pump();
    let header_key = format!("ws-{workspace_id}-head");
    let plus_key = format!("ws-{workspace_id}-new");
    let draft_id = |app: &AppHarness| app.state().sidebar.open_chat.clone();

    // Expanding a workspace never starts a chat or replaces the open draft.
    let initial_draft = draft_rows(&app);
    assert_eq!(initial_draft.len(), 1, "{initial_draft:?}");
    let initial_draft = initial_draft[0].clone();
    // A workspace without a folder says so after its name (`workspaceAccessibleName`).
    let header_name = format!("Second workspace, No folder · {}", workspace_id.chars().take(8).collect::<String>());
    app.click_button(&format!("Expand {header_name}"));
    let collapse = format!("Collapse {header_name}");
    app.wait_until("the expanded workspace", |a| a.button(&collapse).is_some());
    assert!(app.has_state("button", &collapse, "expanded"), "workspace header did not expose aria-expanded=true");
    assert_eq!(draft_rows(&app), vec![initial_draft.clone()]);
    assert_eq!(draft_id(&app), Some(initial_draft.clone()));

    // Focus anywhere in the workspace row reveals its actions for keyboard navigation.
    app.h.rt.pointer_move(1.0, 1.0);
    app.pump();
    assert_eq!(app.h.focused().as_deref(), Some(format!("ws-{workspace_id}").as_str()));
    app.wait_until("the revealed +", |a| a.h.by_key(&plus_key).is_some_and(|n| n.info.opacity > 0.99));
    assert!(
        app.h.by_key(&plus_key).expect("New chat in Second workspace").info.opacity > 0.98,
        "the + is hidden while its row has focus"
    );
    app.h.focus(COMPOSER_INPUT_KEY);
    app.pump();
    app.wait_until("the hidden +", |a| a.h.by_key(&plus_key).is_some_and(|n| n.info.opacity <= 0.01));
    // The + remains keyboard reachable while it is hidden.
    app.h.focus(&plus_key);
    app.pump();
    app.wait_until("the focused + revealed", |a| a.h.by_key(&plus_key).is_some_and(|n| n.info.opacity > 0.99));
    assert!(
        app.h.by_key(&plus_key).expect("New chat in Second workspace").info.opacity > 0.98,
        "focusing the + does not reveal it"
    );
    app.press("Enter");
    app.wait_until("the new draft's composer", |a| {
        a.state().composer.edit.focused && a.h.focused().as_deref() == Some(COMPOSER_INPUT_KEY)
    });
    let second_draft = draft_rows(&app);
    assert_eq!(second_draft.len(), 1, "{second_draft:?}");
    assert_ne!(second_draft[0], initial_draft);
    let second_draft = second_draft[0].clone();
    assert_eq!(draft_row_title(&app, &second_draft), "New chat");
    assert_eq!(
        app.h.by_key(&format!("draft-{second_draft}")).and_then(|n| n.name().map(str::to_owned)).as_deref(),
        Some("New chat")
    );
    assert_eq!(draft_id(&app), Some(second_draft.clone()));

    // An empty draft is reused by every entry point instead of stacking drafts.
    app.h.hover(&header_key);
    app.pump();
    app.click_button("New chat in Second workspace");
    app.wait_until("the reused draft's composer", |a| {
        a.state().composer.edit.focused && a.h.focused().as_deref() == Some(COMPOSER_INPUT_KEY)
    });
    assert_eq!(draft_id(&app), Some(second_draft.clone()));
    app.click_button("New Agent");
    app.wait_until("the reused draft's composer", |a| {
        a.state().composer.edit.focused && a.h.focused().as_deref() == Some(COMPOSER_INPUT_KEY)
    });
    assert_eq!(draft_id(&app), Some(second_draft.clone()));
    assert_eq!(draft_rows(&app), vec![second_draft.clone()]);

    // A draft with text is never reused, and it is kept for the user to return to.
    app.fill(COMPOSER_INPUT_KEY, "Keep typing here");
    app.h.hover(&header_key);
    app.pump();
    app.click_button("New chat in Second workspace");
    app.wait_until("two draft rows", |a| draft_rows(a).len() == 2);
    assert_eq!(composer(&app), "");
    assert!(app.state().composer.edit.focused);
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_INPUT_KEY));
    assert_eq!(draft_row_title(&app, &second_draft), "New chat");
    let typed_row = format!("draft-{second_draft}");
    assert_eq!(app.h.by_key(&typed_row).and_then(|n| n.name().map(str::to_owned)).as_deref(), Some("New chat"));
    let open_draft = draft_id(&app).expect("the newly opened draft row");
    assert_ne!(open_draft, second_draft, "the typed draft stayed open");
    assert!(draft_rows(&app).contains(&open_draft));
    assert!(app.h.by_key(&format!("draft-{open_draft}")).is_some());

    // Its row reopens it with the text intact; the empty draft left behind goes.
    app.h.click(&typed_row);
    app.wait_until("the typed draft reopened", |a| composer(a) == "Keep typing here");
    assert!(app.state().composer.edit.focused);
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_INPUT_KEY));
    assert_eq!(draft_id(&app), Some(second_draft.clone()));
    app.wait_until("the empty draft to go", |a| draft_rows(a).len() == 1);
    assert_eq!(draft_rows(&app), vec![second_draft.clone()]);
    assert!(regular_chats(&root).is_empty());

    // Sending from the revived draft saves it in its workspace and drops the row.
    app.fill(COMPOSER_INPUT_KEY, "Started from the sidebar plus");
    app.press("Enter");
    // TS `getByRole("button", { name: /^Started from the sidebar plus/u })`: the saved chat's
    // seed title shows (the model title replaces it only after the first turn finishes).
    app.wait_until("the seed title row", |a| a.starting_with("button", "Started from the sidebar plus").is_some());
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chats = regular_chats(&root);
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0].get("id").and_then(Value::as_str), Some(second_draft.as_str()));
    assert_eq!(chats[0].get("workspaceId").and_then(Value::as_str), Some(workspace_id.as_str()));
    assert_eq!(messages_with_role(&chats[0], "user"), vec!["Started from the sidebar plus"]);
    assert!(draft_rows(&app).is_empty(), "{:?}", draft_rows(&app));
}

/// A draft row's title from the sidebar snapshot (`data-draft-chat` row text).
fn draft_row_title(app: &AppHarness, id: &str) -> String {
    app.state().sidebar.chats.iter().find(|c| c.id == id).map(|c| c.title.clone()).expect("a draft row")
}

/// ts: Back from Settings reopens an empty new agent instead of a missing chat
#[test]
fn back_from_settings_reopens_an_empty_new_agent_instead_of_a_missing_chat() {
    let mut app = launched();
    let root = app.paths().user_data.clone();
    let rows = draft_rows(&app);
    assert_eq!(rows.len(), 1, "{rows:?}");
    let draft_id = rows[0].clone();
    for _ in 0..2 {
        app.click_button("Settings");
        app.click_button("Back to app");
        app.wait_until("an editable composer", composer_editable);
        assert!(!app.has_text_containing("no longer available"));
        assert!(!composer_placeholder(&app).contains("no longer available"), "{}", composer_placeholder(&app));
        // The same blank agent comes back, still renderer-only.
        assert_eq!(draft_rows(&app), vec![draft_id.clone()]);
        assert!(regular_chats(&root).is_empty());
    }
    app.send("Sent after a trip to Settings");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let ids: Vec<String> =
        regular_chats(&root).iter().filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
    assert_eq!(ids, vec![draft_id]);
}

fn write_json(path: &Path, value: &Value) {
    std::fs::write(path, aiden_json::to_string(value)).unwrap();
}

fn chat_index(root: &Path) -> Vec<Value> {
    let Some(Value::Array(rows)) = aiden_e2e::read_optional_json(&root.join("chats").join("index.json")) else {
        return Vec::new();
    };
    rows
}

fn seed_empty_chat(root: &Path, id: &str, workspace_id: &str) {
    let chats_dir = root.join("chats");
    std::fs::create_dir_all(&chats_dir).unwrap();
    let now = 1_767_225_600_000.0;
    let chat = aiden_json::json!({
        "id": id,
        "workspaceId": workspace_id,
        "title": "New chat",
        "messages": [],
        "createdAt": now,
        "updatedAt": now,
    });
    write_json(&chats_dir.join(format!("{id}.json")), &chat);
    let meta = aiden_json::json!({
        "id": id,
        "workspaceId": workspace_id,
        "title": "New chat",
        "createdAt": now,
        "updatedAt": now,
    });
    let mut rows = chat_index(root);
    rows.push(meta);
    write_json(&chats_dir.join("index.json"), &Value::Array(rows));
}

/// ts: startup migration removes legacy empty chats once and keeps sent conversations
#[test]
fn startup_migration_removes_legacy_empty_chats_once_and_keeps_sent_conversations() {
    let mut app = launched();
    let root = app.paths().user_data.clone();
    app.send("Keep this real conversation");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let before = chat_index(&root);
    let workspace_id = before
        .iter()
        .find(|c| c.get("botId").is_none() && c.get("workspaceId").and_then(Value::as_str) != Some("assistant"))
        .and_then(|c| c.get("workspaceId").and_then(Value::as_str))
        .expect("workspaceId")
        .to_owned();

    let journal_root = root.join("pi-compaction-sessions");
    let journal_path = journal_root.join("private-empty.jsonl");
    let journal = format!(
        "{}\n",
        aiden_json::to_string(&aiden_json::json!({
            "type": "session",
            "version": 3,
            "id": "private-empty",
            "timestamp": "2026-08-31T12:00:00.000Z",
            "cwd": journal_root.to_string_lossy().as_ref(),
            "metadata": { "kind": "aiden-chat-compaction-v1", "chatId": "private-empty" }
        }))
    );
    let private_journal = format!(
        "{journal}{}\n",
        aiden_json::to_string(&aiden_json::json!({
            "type": "message",
            "id": "private-message",
            "parentId": null,
            "timestamp": "2026-08-31T12:00:01.000Z",
            "message": { "role": "user", "content": "Private journal history", "timestamp": 1 }
        }))
    );
    let promoted_path = journal_root.join("promoted-empty.jsonl");

    // Seed on disk before relaunch.
    let app = {
        let mut promoted_receipt_path = std::path::PathBuf::new();
        let reopened = app.relaunch_with(|profile| {
            let root = &profile.paths.user_data;
            std::fs::create_dir_all(&journal_root).unwrap();
            for id in ["legacy-empty", "private-empty", "header-only-empty", "promoted-empty"] {
                seed_empty_chat(root, id, &workspace_id);
            }
            std::fs::write(&journal_path, &private_journal).unwrap();
            std::fs::write(
                journal_root.join("header-only-empty.jsonl"),
                journal.replace("private-empty", "header-only-empty"),
            )
            .unwrap();
            std::fs::write(&promoted_path, journal.replace("private-empty", "promoted-empty")).unwrap();
            let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
            let clock = aiden_core::FakeClock::new(1_767_225_600_000);
            let ids = aiden_core::SequentialIds::new(100, 1);
            let promoted = rt
                .block_on(aiden_compaction::session_migration::migrate_pi_session_journal(
                    &promoted_path,
                    "promoted-empty",
                    &clock,
                    &ids,
                ))
                .expect("migrate promoted-empty");
            promoted_receipt_path = promoted.receipt_path.clone();
            let backup_path = promoted.receipt.get("backupPath").and_then(Value::as_str).expect("backupPath");
            let journal_index_path = journal_root.join("aiden-journal-index.json");
            let mut journal_index = aiden_e2e::read_optional_json(&journal_index_path)
                .unwrap_or_else(|| aiden_json::json!({ "version": 1, "chats": {} }));
            if let Some(chats) =
                journal_index.as_object_mut().and_then(|o| o.get_mut("chats")).and_then(Value::as_object_mut)
            {
                chats.insert(
                    "promoted-empty",
                    aiden_json::json!([
                        promoted_path.to_string_lossy().as_ref(),
                        backup_path,
                        promoted.receipt_path.to_string_lossy().as_ref(),
                    ]),
                );
            }
            write_json(&journal_index_path, &journal_index);
            drop(std::fs::remove_file(root.join("empty-workspace-chats-migration-v1.json")));
            let ids: Vec<String> = chat_index(root)
                .iter()
                .filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_owned))
                .collect();
            for expected in ["legacy-empty", "private-empty", "header-only-empty", "promoted-empty"] {
                assert!(ids.iter().any(|id| id == expected), "missing seeded {expected}");
            }
            assert_eq!(std::fs::read_to_string(&journal_path).unwrap(), private_journal);
        });
        assert!(!promoted_receipt_path.exists(), "promoted receipt removed with empty chat");
        reopened
    };

    assert!(composer_input(&app));
    let idx = chat_index(&root);
    assert!(!idx.iter().any(|c| c.get("id").and_then(Value::as_str) == Some("legacy-empty")));
    assert!(idx.iter().any(|c| c.get("id").and_then(Value::as_str) == Some("private-empty")));
    assert_eq!(std::fs::read_to_string(&journal_path).unwrap(), private_journal);
    assert!(!idx.iter().any(|c| c.get("id").and_then(Value::as_str) == Some("header-only-empty")));
    assert!(!idx.iter().any(|c| c.get("id").and_then(Value::as_str) == Some("promoted-empty")));
    assert!(
        regular_chats(&root).iter().any(|c| messages_with_role(c, "user").contains(&"Keep this real conversation"))
    );
    let marker = aiden_e2e::read_json(&root.join("empty-workspace-chats-migration-v1.json"));
    assert_eq!(marker.get("complete").and_then(Value::as_bool), Some(true));

    // Relaunch with a new empty chat created after migration: it must NOT be swept.
    let _app = app.relaunch_with(|profile| {
        seed_empty_chat(&profile.paths.user_data, "later-remote-empty", &workspace_id);
        assert!(
            chat_index(&profile.paths.user_data)
                .iter()
                .any(|c| c.get("id").and_then(Value::as_str) == Some("later-remote-empty"))
        );
    });
    assert!(chat_index(&root).iter().any(|c| c.get("id").and_then(Value::as_str) == Some("later-remote-empty")));
}

/// ts: unreadable private history preserves candidates without leaving a future migration sweep
#[test]
fn unreadable_private_history_preserves_candidates_without_leaving_a_future_migration_sweep() {
    let app = launched();
    let root = app.paths().user_data.clone();
    let journal_root = root.join("pi-compaction-sessions");
    let corrupt_journal = journal_root.join("unreadable.jsonl.corrupt-test");
    let marker = root.join("empty-workspace-chats-migration-v1.json");

    let app = app.relaunch_with(|profile| {
        seed_empty_chat(&profile.paths.user_data, "uncertain-empty", "default");
        std::fs::create_dir_all(&journal_root).unwrap();
        std::fs::write(&corrupt_journal, "{broken header").unwrap();
        drop(std::fs::remove_file(&marker));
        assert!(
            chat_index(&profile.paths.user_data)
                .iter()
                .any(|c| c.get("id").and_then(Value::as_str) == Some("uncertain-empty"))
        );
        assert_eq!(std::fs::read_to_string(&corrupt_journal).unwrap(), "{broken header");
    });

    assert!(composer_input(&app));
    assert_eq!(aiden_e2e::read_json(&marker).get("complete").and_then(Value::as_bool), Some(true));
    assert!(chat_index(&root).iter().any(|c| c.get("id").and_then(Value::as_str) == Some("uncertain-empty")));

    let _app = app.relaunch_with(|profile| {
        drop(std::fs::remove_file(&corrupt_journal));
        seed_empty_chat(&profile.paths.user_data, "created-after-migration", "default");
        assert!(
            chat_index(&profile.paths.user_data)
                .iter()
                .any(|c| c.get("id").and_then(Value::as_str) == Some("created-after-migration"))
        );
    });
    assert!(chat_index(&root).iter().any(|c| c.get("id").and_then(Value::as_str) == Some("created-after-migration")));
}

/// ts: failed first send retains its draft and retry commits once
#[test]
fn failed_first_send_retains_its_draft_and_retry_commits_once() {
    let mut app = launched();
    let root = app.paths().user_data.clone();
    // Temporarily place a regular file where `chats` directory would be created so first send fails
    // at the real storage boundary.
    let chats_path = root.join("chats");
    drop(std::fs::remove_dir_all(&chats_path));
    std::fs::write(&chats_path, "block").unwrap();

    app.fill(COMPOSER_INPUT_KEY, "Recover this first message");
    app.press("Enter");
    app.pump();
    assert_eq!(composer(&app), "Recover this first message", "failed first send keeps draft text");
    assert!(regular_chats(&root).is_empty(), "failed first send saves no chat");

    // Restore storage and retry: commits exactly once.
    std::fs::remove_file(&chats_path).unwrap();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("Enter");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chats = regular_chats(&root);
    assert_eq!(chats.len(), 1);
    assert_eq!(messages_with_role(&chats[0], "user"), vec!["Recover this first message"]);
    assert!(!messages_with_role(&chats[0], "assistant").is_empty());
}

/// ts: New chat in… opens a draft in the chosen workspace from the chevron, the shortcut and the menu
#[test]
fn new_chat_in_opens_a_draft_in_the_chosen_workspace_from_the_chevron_the_shortcut_and_the_menu() {
    // The TS fixture starts with no folder workspace: the first chat is in No workspace.
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let root = app.paths().user_data.clone();
    let mut target_id = String::new();
    app.h.update(|s, _| {
        target_id = aiden_desktop::workspaces::create(s, "Palette target", None).expect("create Palette target");
        s.reload_workspaces();
        s.sync();
    });
    app.pump();

    // 1. Chevron beside New Agent.
    app.h.hover("nav-new-agent");
    app.pump();
    app.click_button("New chat in…");
    app.wait_until("Search workspaces combobox", |a| a.role("combobox", "Search workspaces").is_some());
    assert!(palette_search_focused(&app), "the workspace search takes focus");
    // Folder workspaces come first; the new chat is in No workspace, which is marked current.
    let options = palette_option_names(&app);
    assert!(options[0].starts_with("Palette target"), "{options:?}");
    assert!(options[1].starts_with("No workspace") && options[1].ends_with("current"), "{options:?}");
    assert!(app.starting_with("option", "Open folder…").is_some());
    // `aria-current="true"` on the No workspace row.
    let palette = app.state().command_palette.as_ref().expect("palette open");
    let (items, _) = aiden_desktop::command_palette::items_for(app.state(), palette);
    assert!(items[1].label == "No workspace" && items[1].current, "No workspace is the current row");
    // Esc returns to the command list, then closes the palette.
    app.press("Escape");
    app.wait_until("Search commands combobox", |a| a.role("combobox", "Search commands").is_some());
    assert!(palette_search_focused(&app), "the command search takes focus");
    app.press("Escape");
    app.wait_until("palette closed", |a| a.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_none());

    // 2. Native File menu item ("New Chat in…").
    app.h.update(|s, tx| {
        assert!(aiden_desktop::menu::deliver(s, aiden_keymap::CommandId::ChatNewIn, tx));
    });
    app.pump();
    app.wait_until("Search workspaces from menu", |a| a.role("combobox", "Search workspaces").is_some());
    assert!(palette_search_focused(&app), "the workspace search takes focus");
    app.press("Escape");
    assert!(palette_search_focused(&app), "the command search takes focus");
    app.wait_until("back to Search commands", |a| a.role("combobox", "Search commands").is_some());
    app.press("Escape");
    app.wait_until("palette closed after menu", |a| {
        a.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_none()
    });

    // 3. Keyboard shortcut (Cmd/Ctrl+Shift+N) from outside a text field.
    app.h.focus("nav-new-agent");
    app.press("mod+shift+n");
    app.wait_until("Search workspaces from shortcut", |a| a.role("combobox", "Search workspaces").is_some());
    assert!(palette_search_focused(&app), "the workspace search takes focus");
    app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "palette");
    app.wait_until("Palette target filtered", |a| {
        palette_option_names(a).first().is_some_and(|name| name.starts_with("Palette target"))
    });
    app.press("Enter");
    app.wait_until("palette closed after pick", |a| {
        a.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_none()
    });
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_INPUT_KEY), "the composer takes focus");
    assert_eq!(draft_rows(&app).len(), 1);

    app.send("Started from New chat in");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chats = regular_chats(&root);
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0].get("workspaceId").and_then(Value::as_str), Some(target_id.as_str()));
}

/// ts: New chat in… opens a typed path as a workspace and offers Clone
#[test]
fn new_chat_in_opens_a_typed_path_as_a_workspace_and_offers_clone() {
    let mut app = launched();
    let folder = app.paths().home.join("palette-folder");
    std::fs::create_dir_all(&folder).unwrap();

    app.h.focus("nav-new-agent");
    app.press("mod+shift+n");
    app.wait_until("Search workspaces", |a| a.role("combobox", "Search workspaces").is_some());
    assert!(app.starting_with("option", "Clone repository…").is_some());

    // A folder that is missing only its last segment can be created.
    app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "~/palette-folder/missing/deeper");
    app.wait_until("parent missing message", |a| a.has_text("The parent folder doesn't exist."));
    assert!(palette_option_names(&app).is_empty(), "no options for an invalid path");

    app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "~/palette-folder");
    app.wait_until("Open path option", |a| {
        a.starting_with("option", "Open /")
            .is_some_and(|n| n.name().is_some_and(|name| name.ends_with("palette-folder")))
    });
    let open = app.starting_with("option", "Open /").and_then(|n| n.name().map(str::to_owned)).unwrap_or_default();
    assert!(app.has_state("option", &open, "selected"), "{open} is selected");
    app.press("Enter");
    app.wait_until("palette closed", |a| a.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_none());
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_INPUT_KEY), "the composer takes focus");
    assert!(app.has_text("What should we build in ") && app.role("button", "palette-folder").is_some());
}

/// ts: New chat in… Open folder… lets the picker make a new folder and starts the chat there
#[test]
fn new_chat_in_open_folder_lets_the_picker_make_a_new_folder_and_starts_the_chat_there() {
    let mut app = launched();
    let new_folder = app.paths().home.join("brand-new-project");
    std::fs::create_dir_all(&new_folder).unwrap();

    app.h.focus("nav-new-agent");
    app.press("mod+shift+n");
    app.wait_until("Search workspaces", |a| a.role("combobox", "Search workspaces").is_some());
    app.click_starting("option", "Open folder…");
    app.wait_until("palette closed", |a| a.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_none());
    // The picker Aiden asks for is the native folder picker, which can make a new folder.
    app.wait_until("a folder dialog", |a| a.h.rt.file_dialog().is_some());
    let asked = app.h.rt.file_dialog().map(|(kind, _)| kind);
    assert_eq!(asked, Some(rune::FileDialogKind::Folder));
    app.answer_file_dialog(Some(new_folder.clone()));
    app.wait_until("the new folder's headline", |a| {
        a.has_text("What should we build in ") && a.role("button", "brand-new-project").is_some()
    });
    assert!(app.h.rt.file_dialog().is_none(), "the picker was asked once");
}

/// ts: late first-send receipt cannot navigate back or start a response in a different draft
#[test]
fn late_first_send_receipt_cannot_navigate_back_or_start_a_response_in_a_different_draft() {
    let mut app = launched();
    let root = app.paths().user_data.clone();

    // Hold the draft's first send right after chat creation + user-message append.
    app.h.update(|s, _| s.turns.test_seams.hold_after_append = true);
    app.send("Committed before navigating away");
    assert_eq!(regular_chats(&root).len(), 1, "first-send chat persisted on disk");

    // Navigate to a fresh draft and type a different prompt before the late receipt resolves.
    app.click_button("New Agent");
    app.wait_until("fresh draft open", |a| a.state().open_chat_id().is_none());
    let destination_draft = app.state().draft_id.clone();
    app.fill(COMPOSER_INPUT_KEY, "Keep the new draft here");

    // Release the late first-send receipt.
    app.h.update(|s, _| s.release_pending_post_append_starts());
    app.pump();

    // The sidebar publishes the committed chat, but route & composer stay on the new draft,
    // the saved chat has only the user message, and 0 /chat/completions requests were sent.
    app.wait_until("committed chat visible in sidebar", |a| {
        a.state().sidebar.chats.iter().any(|c| !c.draft && c.title.starts_with("Committed before navigating away"))
    });
    assert_eq!(app.state().open_chat_id(), None, "must stay on the new draft");
    assert_eq!(app.state().draft_id, destination_draft, "must stay on the same destination draft");
    assert_eq!(app.state().composer.edit.text, "Keep the new draft here");
    let chats = regular_chats(&root);
    assert_eq!(chats.len(), 1);
    let roles: Vec<&str> = chats[0]
        .get("messages")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(|m| m.get("role").and_then(Value::as_str)).collect())
        .unwrap_or_default();
    assert_eq!(roles, vec!["user"]);
    let completions = app.provider.requests().iter().filter(|r| r.url.ends_with("/chat/completions")).count();
    assert_eq!(completions, 0, "late receipt must not start a generation");
}
