//! Desktop e2e tests for v0.2 chat copy, export, and fork summary card UI paths.

use std::fs;

use aiden_chats::store::{CopyForkSummary, CopyVisibleHistory, ForkSummaryUpdate};
use aiden_e2e::{AppHarness, Options};
use aiden_json::{Value, json};
use aiden_shell_core::route::Route;

mod newer_electron_chat;

fn first_chat(app: &AppHarness) -> Option<serde_json::Value> {
    let index_path = app.paths().user_data.join("chats").join("index.json");
    let raw = fs::read_to_string(&index_path).ok()?;
    let metas: Vec<serde_json::Value> = serde_json::from_str(&raw).ok()?;
    let meta = metas
        .into_iter()
        .find(|m| m.get("botId").is_none() && m.get("workspaceId").and_then(|v| v.as_str()) != Some("assistant"))?;
    let id = meta.get("id")?.as_str()?;
    let body = fs::read_to_string(app.paths().user_data.join("chats").join(format!("{id}.json"))).ok()?;
    serde_json::from_str(&body).ok()
}

fn reply_count(chat: &serde_json::Value) -> usize {
    chat.get("messages")
        .and_then(|m| m.as_array())
        .map_or(0, |arr| arr.iter().filter(|m| m.get("role").and_then(|r| r.as_str()) == Some("assistant")).count())
}

/// The chat title menu as React draws it (`ChatTitleMenu`): Rename…, Duplicate chat, then Copy
/// title; Copy title copies and toasts `Chat title copied`.
#[test]
fn chat_title_menu_offers_rename_duplicate_and_copy_title() {
    let mut app = AppHarness::launch(Options::default());
    let clipboard = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clipboard);
    app.finish_lm_studio_onboarding();

    app.send("Hello title menu test");
    app.wait_until("reply saved", |a| first_chat(a).is_some_and(|c| reply_count(&c) == 1));
    let title = first_chat(&app).expect("saved chat")["title"].as_str().expect("chat title").to_owned();

    let title_button =
        app.all("button").into_iter().rfind(|n| n.name() == Some(title.as_str())).expect("top bar chat title button");
    app.h.click_node(&title_button);
    app.wait_until("title menu open", |a| a.role("menuitem", "Copy title").is_some());
    let items: Vec<String> = app.all("menuitem").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(items, vec!["Rename…".to_owned(), "Duplicate chat".to_owned(), "Copy title".to_owned()]);
    assert!(app.role("menuitem", "Export…").is_none(), "React's title menu has no Export item");

    let copy_title = app.role("menuitem", "Copy title").expect("Copy title menuitem");
    app.h.click_node(&copy_title);
    app.wait_until("copy title toast", |a| a.state().live_toasts().iter().any(|t| t == "Chat title copied"));
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some(title.as_str()));

    // Duplicate chat copies the visible conversation into a new chat and opens it.
    let source_id = first_chat(&app).expect("source")["id"].as_str().expect("id").to_owned();
    let title_button =
        app.all("button").into_iter().rfind(|n| n.name() == Some(title.as_str())).expect("top bar chat title button");
    app.h.click_node(&title_button);
    app.wait_until("title menu open again", |a| a.role("menuitem", "Duplicate chat").is_some());
    let duplicate = app.role("menuitem", "Duplicate chat").expect("Duplicate chat menuitem");
    app.h.click_node(&duplicate);
    app.wait_until("duplicate opened", |a| a.state().open_chat_id().is_some_and(|id| id != source_id));
    let copy_id = app.state().open_chat_id().expect("open copy").to_owned();
    let copy = app.state().services.chats.get(&copy_id).expect("read copy").expect("copy saved");
    let copied = copy.get("messages").and_then(Value::as_array).map(Vec::len);
    assert_eq!(copied, Some(2), "the duplicate carries the visible conversation");
}

/// `/copy` copies the newest reply (`copyLatestResponse`) and `/export` saves the chat through
/// the save dialog as a versioned owner-only `.aiden-chat.json` (`chats:export`).
#[test]
fn slash_copy_copies_the_latest_reply_and_slash_export_saves_through_the_dialog() {
    let mut app = AppHarness::launch(Options::default());
    let clipboard = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clipboard);
    app.finish_lm_studio_onboarding();

    app.send("Hello export test");
    app.wait_until("reply saved", |a| first_chat(a).is_some_and(|c| reply_count(&c) == 1));
    let chat = first_chat(&app).expect("saved chat");
    let reply = chat["messages"][1]["content"].as_str().expect("reply text").to_owned();
    assert!(!reply.trim().is_empty());

    // `/copy` → the latest assistant response, `Latest response copied`.
    app.send("/copy");
    app.wait_until("copy toast", |a| a.state().live_toasts().iter().any(|t| t == "Latest response copied"));
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some(reply.as_str()));
    assert_eq!(reply_count(&first_chat(&app).expect("chat")), 1, "/copy sends nothing");

    // `/export` → the save dialog; while open, composer shows "Exporting chat…"; cancelling it clears it and writes nothing.
    app.send("/export");
    app.wait_until("exporting status shown while save dialog open", |a| a.has_text_containing("Exporting chat…"));
    app.answer_file_dialog(None);
    app.wait_until("exporting status cleared on cancel", |a| !a.has_text_containing("Exporting chat…"));
    assert!(!app.state().live_toasts().iter().any(|t| t == "Aiden chat exported"));

    // `/export` again → saved at the chosen path.
    let destination = app.root().join("exported.aiden-chat.json");
    app.send("/export");
    app.wait_until("exporting status shown again", |a| a.has_text_containing("Exporting chat…"));
    app.answer_file_dialog(Some(destination.clone()));
    app.wait_until("export toast shown", |a| a.state().live_toasts().iter().any(|t| t == "Aiden chat exported"));
    assert!(!app.has_text_containing("Exporting chat…"));

    let raw = fs::read_to_string(&destination).expect("read export file");
    let exported: serde_json::Value = serde_json::from_str(&raw).expect("valid export json");
    assert_eq!(exported["schema"].as_str(), Some("aiden.chat.export"));
    assert_eq!(exported["version"].as_u64(), Some(1));
    assert_eq!(exported["chat"]["title"], chat["title"]);
    assert_eq!(exported["chat"]["messages"].as_array().map(Vec::len), Some(2));
    assert_eq!(exported["chat"]["messages"][1]["content"].as_str(), Some(reply.as_str()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&destination).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "chat export must be owner-only 0600");
    }
}

/// A fork with a pending summary (`copyVisibleHistory` + `forkSummary`): the card after the last
/// copied message; Cancel with nothing running says so; an interrupted summary (startup's
/// `settleInterrupted`) offers Retry and Continue without summary through the fork-summary service.
#[test]
fn fork_summary_card_follows_the_fork_summary_service_in_the_desktop_transcript() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    app.send("First question");
    app.wait_until("first reply saved", |a| first_chat(a).is_some_and(|c| reply_count(&c) == 1));
    app.send("Second question");
    app.wait_until("second reply saved", |a| first_chat(a).is_some_and(|c| reply_count(&c) == 2));

    let source = first_chat(&app).expect("source chat");
    let source_id = source["id"].as_str().unwrap().to_owned();
    let workspace_id = source["workspaceId"].as_str().unwrap().to_owned();
    let first_reply_id = source["messages"][1]["id"].as_str().unwrap().to_owned();

    let fork = |app: &mut AppHarness| -> String {
        let mut created = String::new();
        app.h.update(|s, _| {
            let copied = s
                .services
                .chats
                .copy_visible_history_with(CopyVisibleHistory {
                    source_chat_id: &source_id,
                    target_workspace_id: Some(&workspace_id),
                    fork_at: Some((&first_reply_id, "after")),
                    fork_summary: Some(CopyForkSummary { instructions: Some("focus on export") }),
                    ..Default::default()
                })
                .expect("copy_visible_history_with");
            created = copied.get("id").and_then(Value::as_str).unwrap().to_owned();
            s.reload_chats();
            s.navigate(Route::Chat { chat_id: created.clone() });
            s.sync();
        });
        created
    };
    let settle_interrupted = |app: &mut AppHarness, chat_id: &str| {
        app.h.update(|s, _| {
            s.services.fork_summaries.get().expect("fork summary service").settle_interrupted(chat_id).expect("settle");
            s.reload_chats();
            s.sync();
        });
    };

    // Pending: status, focus line, only Cancel. Nothing is running, so Cancel says so.
    let fork_id = fork(&mut app);
    app.wait_until("pending fork summary card visible", |a| {
        a.has_text_containing("Summarizing the original chat") && a.button("Cancel").is_some()
    });
    assert!(app.has_text_containing("Focus: focus on export"));
    app.click_button("Cancel");
    app.wait_until("already finished toast", |a| {
        a.state().live_toasts().iter().any(|t| t == "The summary already finished.")
    });

    // Interrupted → failed with Retry and Continue without summary; Continue clears the card.
    settle_interrupted(&mut app, &fork_id);
    app.wait_until("failed fork summary card visible", |a| {
        a.has_text_containing("Summarizing stopped before it finished.")
            && a.button("Retry").is_some()
            && a.button("Continue without summary").is_some()
    });
    app.click_button("Continue without summary");
    app.wait_until("summary cleared", |a| {
        a.button("Continue without summary").is_none() && !a.has_text_containing("Summarizing")
    });
    let cleared = app.state().services.chats.get(&fork_id).unwrap().unwrap();
    assert!(cleared.get("forkedFrom").and_then(|f| f.get("summary")).is_none(), "skip removes the summary");

    // A second interrupted fork: Retry runs the summary again and it settles in the card.
    let retry_id = fork(&mut app);
    settle_interrupted(&mut app, &retry_id);
    app.wait_until("failed again", |a| a.button("Retry").is_some());
    app.click_button("Retry");
    app.wait_until("retried summary settled", |a| {
        let chat = a.state().services.chats.get(&retry_id).ok().flatten();
        let state = chat
            .as_ref()
            .and_then(|c| c.get("forkedFrom"))
            .and_then(|f| f.get("summary"))
            .and_then(|s| s.get("state"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        matches!(state.as_deref(), Some("ready" | "failed"))
    });
}

/// A ready summary starts collapsed; its toggle opens the rendered text and the file lists.
#[test]
fn ready_fork_summary_expands_to_its_text_and_files() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.send("First question");
    app.wait_until("first reply saved", |a| first_chat(a).is_some_and(|c| reply_count(&c) == 1));
    app.send("Second question");
    app.wait_until("second reply saved", |a| first_chat(a).is_some_and(|c| reply_count(&c) == 2));
    let source = first_chat(&app).expect("source chat");
    let source_id = source["id"].as_str().unwrap().to_owned();
    let workspace_id = source["workspaceId"].as_str().unwrap().to_owned();
    let first_reply_id = source["messages"][1]["id"].as_str().unwrap().to_owned();

    app.h.update(|s, _| {
        let copied = s
            .services
            .chats
            .copy_visible_history_with(CopyVisibleHistory {
                source_chat_id: &source_id,
                target_workspace_id: Some(&workspace_id),
                fork_at: Some((&first_reply_id, "after")),
                fork_summary: Some(CopyForkSummary { instructions: None }),
                ..Default::default()
            })
            .expect("copy_visible_history_with");
        let fork_id = copied.get("id").and_then(Value::as_str).unwrap().to_owned();
        let after = copied
            .get("forkedFrom")
            .and_then(|f| f.get("summary"))
            .and_then(|summary| summary.get("afterMessageId"))
            .and_then(Value::as_str)
            .expect("pending summary anchor")
            .to_owned();
        s.services
            .chats
            .update_fork_summary(&fork_id, &|_, _| {
                ForkSummaryUpdate::Set(json!({
                    "state": "ready",
                    "afterMessageId": after,
                    "text": "Fixed **the parser**.",
                    "files": { "read": ["src/a.ts"], "modified": ["src/b.ts"] },
                }))
            })
            .expect("set ready summary");
        s.reload_chats();
        s.navigate(Route::Chat { chat_id: fork_id });
        s.sync();
    });

    app.wait_until("ready fork summary toggle visible", |a| a.button("What happened after this point").is_some());
    assert!(app.has_text_containing("The model sees this summary. None of it happened in this chat."));
    assert!(!app.has_text_containing("src/a.ts"), "ready summary starts collapsed");

    app.click_button("What happened after this point");
    app.wait_until("ready fork summary expanded", |a| {
        a.has_text_containing("the parser") && a.has_text_containing("src/a.ts") && a.has_text_containing("src/b.ts")
    });
    assert!(!app.has_text_containing("**the parser**"), "the summary renders as markdown");
}

/// `/fork` opens the completed-turn picker, filters turns, and "With summary…" opens the
/// "Fork with summary" dialog wired to `fork_with_summary` + `ForkSummaryCard` + lineage under title.
#[test]
fn fork_picker_and_fork_with_summary_dialog_open_a_forked_chat_with_summary_and_lineage() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    app.send("First alpha turn");
    app.wait_until("first reply saved", |a| first_chat(a).is_some_and(|c| reply_count(&c) == 1));
    app.send("Second beta turn");
    app.wait_until("second reply saved", |a| first_chat(a).is_some_and(|c| reply_count(&c) == 2));

    let source_id = app.state().open_chat_id().expect("open source chat").to_owned();
    let source_title = first_chat(&app).expect("source chat")["title"].as_str().unwrap().to_owned();

    // `/fork` opens the completed-turn picker dialog.
    app.send("/fork");
    app.wait_until("fork picker open", |a| {
        a.has_text_containing("Fork from a completed turn")
            && a.has_text_containing("2 completed turns")
            && a.has_text_containing("Turn 1: First alpha turn")
            && a.has_text_containing("Turn 2: Second beta turn")
    });

    // Filtering by turn number narrows to turn 1; turn 1 has later messages so "With summary…" appears.
    app.h.focus(aiden_desktop::chat_copy_export::FORK_PICKER_SEARCH_KEY);
    app.type_text("1");
    app.wait_until("filtered to turn 1", |a| {
        a.has_text_containing("1 shown · search by text or turn number")
            && a.has_text_containing("Turn 1: First alpha turn")
            && !a.has_text_containing("Turn 2: Second beta turn")
    });

    let with_summary =
        app.role("button", "Fork from turn 1 with a summary of what followed").expect("With summary button on turn 1");
    app.h.click_node(&with_summary);

    // "Fork with summary" confirmation dialog opens with optional focus textarea.
    app.wait_until("fork summary dialog open", |a| {
        a.has_text_containing("Fork with summary")
            && a.has_text_containing("Focus the summary on (optional)")
            && a.button("Fork").is_some()
    });
    app.h.focus(aiden_desktop::chat_copy_export::FORK_SUMMARY_INSTRUCTIONS_KEY);
    app.type_text("parser decisions");
    app.click_button("Fork");

    // A new forked chat opens with a fork summary and fork lineage under the title.
    app.wait_until("forked chat opened", |a| {
        a.state().open_chat_id().is_some_and(|id| id != source_id)
            && a.state().live_toasts().iter().any(|t| t == "Forked — Aiden is summarizing the original chat")
    });
    let fork_id = app.state().open_chat_id().expect("fork chat id").to_owned();
    let forked = app.state().services.chats.get(&fork_id).unwrap().unwrap();
    let instructions = forked
        .get("forkedFrom")
        .and_then(|f| f.get("summary"))
        .and_then(|s| s.get("instructions"))
        .and_then(Value::as_str);
    assert_eq!(instructions, Some("parser decisions"));

    // Lineage sits directly under the title (inside the heading block) and navigates back to source.
    let expected_lineage = format!("Forked from “{source_title}”");
    app.wait_until("fork lineage under title", |a| {
        a.h.by_key("chat-fork-lineage").is_some() && a.role("button", &expected_lineage).is_some()
    });
    let title_rect = app.h.by_key("chat-title").expect("title rect").info.rect;
    let lineage_rect = app.h.by_key("chat-fork-lineage").expect("lineage rect").info.rect;
    assert!(
        lineage_rect[1] >= title_rect[1] + title_rect[3] - 1.0,
        "fork lineage sits under the title, not beside it: title={title_rect:?} lineage={lineage_rect:?}"
    );
    app.click_button(&expected_lineage);
    app.wait_until("navigated back to source", |a| a.state().open_chat_id() == Some(source_id.as_str()));
}

/// The key of the transcript row showing `messages[index]` of the open chat.
fn message_row_key(app: &AppHarness, index: usize) -> String {
    let s = app.state();
    aiden_feature_transcript::list::plan_rows(&s.transcript, &s.transcript_ui)
        .rows
        .iter()
        .find_map(|slot| match slot {
            aiden_feature_transcript::list::RowSlot::Message { index: i, key } if *i == index => Some(key.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no transcript row for message {index}"))
}

/// A later prompt's context menu offers "Edit in fork with summary…": the fork keeps everything
/// before that prompt, puts it in the composer, and starts a summary of what followed; Cancel
/// forks nothing, and the first prompt (nothing before it) offers no summary.
#[test]
fn edit_in_fork_with_summary_from_a_prompt_context_menu_prefills_the_prompt() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    app.send("First alpha turn");
    app.wait_until("first reply saved", |a| first_chat(a).is_some_and(|c| reply_count(&c) == 1));
    app.send("Second beta turn");
    app.wait_until("second reply saved", |a| first_chat(a).is_some_and(|c| reply_count(&c) == 2));
    let source_id = app.state().open_chat_id().expect("open source chat").to_owned();
    let source = first_chat(&app).expect("source chat");
    let second_prompt_id = source["messages"][2]["id"].as_str().expect("second prompt id").to_owned();

    // The first prompt has nothing before it to summarize.
    let first_row = message_row_key(&app, 0);
    assert!(app.h.context_click(&first_row));
    app.wait_until("first prompt menu", |a| a.role("menuitem", "Edit in fork").is_some());
    assert!(app.role("menuitem", "Edit in fork with summary…").is_none());
    app.press("Escape");
    app.wait_until("menu closed", |a| a.role("menuitem", "Edit in fork").is_none());

    // Cancel closes the dialog without forking.
    let second_row = message_row_key(&app, 2);
    assert!(app.h.context_click(&second_row));
    app.wait_until("second prompt menu", |a| a.role("menuitem", "Edit in fork with summary…").is_some());
    let item = app.role("menuitem", "Edit in fork with summary…").unwrap();
    app.h.click_node(&item);
    app.wait_until("edit summary dialog", |a| a.has_text_containing("Edit in fork with summary"));
    app.click_button("Cancel");
    app.wait_until("dialog closed", |a| !a.has_text_containing("Focus the summary on (optional)"));
    assert_eq!(app.state().open_chat_id(), Some(source_id.as_str()));

    assert!(app.h.context_click(&second_row));
    app.wait_until("second prompt menu again", |a| a.role("menuitem", "Edit in fork with summary…").is_some());
    let item = app.role("menuitem", "Edit in fork with summary…").unwrap();
    app.h.click_node(&item);
    app.wait_until("edit summary dialog again", |a| a.button("Fork").is_some());
    app.click_button("Fork");

    app.wait_until("edit fork opened", |a| {
        a.state().open_chat_id().is_some_and(|id| id != source_id)
            && a.state()
                .live_toasts()
                .iter()
                .any(|t| t == "Forked — Aiden is summarizing the original chat. Edit your message and send")
    });
    assert_eq!(app.state().composer.edit.text, "Second beta turn");
    let fork_id = app.state().open_chat_id().expect("fork chat id").to_owned();
    let forked = app.state().services.chats.get(&fork_id).unwrap().unwrap();
    let lineage = forked.get("forkedFrom").expect("fork lineage");
    assert_eq!(lineage.get("position").and_then(Value::as_str), Some("before"));
    assert_eq!(lineage.get("messageId").and_then(Value::as_str), Some(second_prompt_id.as_str()));
    assert!(lineage.get("summary").is_some(), "the fork carries a pending summary: {forked:?}");
    let kept: Vec<&str> = forked
        .get("messages")
        .and_then(Value::as_array)
        .expect("fork messages")
        .iter()
        .filter_map(|m| m.get("content").and_then(Value::as_str))
        .collect();
    assert_eq!(kept.len(), 2, "keeps only the first turn: {kept:?}");
    assert_eq!(kept[0], "First alpha turn");
}

/// `⌘F` opens the floating Find-in-chat bar over the transcript, counts matches across rendered
/// messages, steps with Enter / Shift+Enter, and closes on Escape returning focus.
#[test]
fn find_in_chat_cmd_f_highlights_steps_and_returns_focus_on_escape() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    app.send("Release checklist for Friday");
    app.wait_until("first reply saved", |a| first_chat(a).is_some_and(|c| reply_count(&c) == 1));
    app.send("Second release note");
    app.wait_until("second reply saved", |a| first_chat(a).is_some_and(|c| reply_count(&c) == 2));

    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.press("mod+f");
    app.wait_until("find bar open and focused", |a| {
        a.h.by_key(aiden_feature_transcript::chat_find_bar::CHAT_FIND_BAR_KEY).is_some()
            && a.h.focused().as_deref() == Some(aiden_feature_transcript::chat_find_bar::CHAT_FIND_INPUT_KEY)
    });

    app.type_text("release");
    app.wait_until("find count 1 of 2", |a| a.has_text_containing("1 of 2"));

    app.press("Enter");
    app.wait_until("find count 2 of 2", |a| a.has_text_containing("2 of 2"));

    app.press("shift+Enter");
    app.wait_until("find count back to 1 of 2", |a| a.has_text_containing("1 of 2"));

    app.press("Escape");
    app.wait_until("find bar closed and focus returned to composer", |a| {
        a.h.by_key(aiden_feature_transcript::chat_find_bar::CHAT_FIND_BAR_KEY).is_none()
            && a.h.focused().as_deref() == Some(aiden_desktop::view::COMPOSER_INPUT_KEY)
    });
}

/// An empty chat's `EmptyState` sits inside the transcript's `[data-scroll-content]`
/// (`chat-pane.tsx`), so ⌘F opens the bar there and counts the headline, which stays centred
/// between the top of the conversation and the composer dock.
#[test]
fn find_in_chat_searches_an_empty_chats_empty_state() {
    use aiden_feature_transcript::chat_find_bar::{CHAT_FIND_BAR_KEY, CHAT_FIND_INPUT_KEY};
    use aiden_feature_transcript::list::{EMPTY_STATE_SLOT_KEY, FOOTER_KEY, TRANSCRIPT_KEY};

    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    fs::create_dir_all(app.paths().user_data.join("chats")).expect("create chats dir");
    fs::write(
        app.paths().user_data.join("empty-workspace-chats-migration-v1.json"),
        r#"{"version":1,"pending":null,"complete":true}"#,
    )
    .expect("write migration receipt");
    let mut chat_id = String::new();
    app.h.update(|s, _| {
        let chat = s
            .services
            .chats
            .create(aiden_chats::NewChat {
                workspace_id: Some(aiden_e2e::E2E_WORKSPACE_ID.to_owned()),
                ..aiden_chats::NewChat::default()
            })
            .expect("create chat");
        chat_id = chat.get("id").and_then(Value::as_str).expect("chat id").to_owned();
        s.reload_chats();
        s.navigate(Route::Chat { chat_id: chat_id.clone() });
        s.sync();
    });
    app.wait_until("empty chat shows its empty state in the transcript", |a| {
        a.state().open_chat_id() == Some(chat_id.as_str()) && a.h.by_key(EMPTY_STATE_SLOT_KEY).is_some()
    });

    let [_, top, _, _] = app.h.by_key(TRANSCRIPT_KEY).expect("transcript").info.rect;
    let [_, footer_top, _, _] = app.h.by_key(FOOTER_KEY).expect("composer dock").info.rect;
    let [_, y, _, h] = app.h.by_key("draft-empty-state").expect("empty state").info.rect;
    let centre = y + h / 2.0;
    let expected = (top + footer_top) / 2.0;
    assert!((centre - expected).abs() <= 1.0, "empty state centred: {centre} vs {expected}");

    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.press("mod+f");
    app.wait_until("find bar open and focused", |a| {
        a.h.by_key(CHAT_FIND_BAR_KEY).is_some() && a.h.focused().as_deref() == Some(CHAT_FIND_INPUT_KEY)
    });
    app.type_text("e2e workspace");
    app.wait_until("the headline's workspace name is counted", |a| a.has_text_containing("1 of 1"));
    let rows: Vec<String> = app.state().transcript_ui.find.rows.iter().map(|r| r.row_key.clone()).collect();
    assert_eq!(rows, vec![EMPTY_STATE_SLOT_KEY.to_owned()]);
}

/// Title menu keeps "Duplicate chat" visible and disabled with React's reason while busy.
#[test]
fn duplicate_chat_is_disabled_with_reason_while_busy() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    app.send("Hello busy duplicate test");
    app.wait_until("reply saved", |a| first_chat(a).is_some_and(|c| reply_count(&c) == 1));
    let title = first_chat(&app).expect("saved chat")["title"].as_str().expect("chat title").to_owned();

    let prompt = "Keep answering";
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("streamed reply");
    app.send(prompt);
    app.wait_until("a reply runs", |a| a.button("Stop generating").is_some());

    let title_button =
        app.all("button").into_iter().rfind(|n| n.name() == Some(title.as_str())).expect("top bar chat title button");
    app.h.click_node(&title_button);
    app.wait_until("title menu open", |a| a.role("menuitem", "Duplicate chat").is_some());

    let dup_el = app.h.by_key("chat-title-menu-duplicate").expect("Duplicate chat element");
    assert_eq!(
        dup_el.info.help.as_deref(),
        Some("Finish the current response or approval before forking"),
        "disabled Duplicate chat carries React's forkDisabledReason"
    );
    let tree = app.h.tree();
    let dup_node = tree
        .as_array()
        .into_iter()
        .flatten()
        .find(|n| n["role"] == "menuitem" && n["name"] == "Duplicate chat")
        .expect("Duplicate chat menuitem in a11y tree");
    assert!(
        dup_node["states"].as_array().is_some_and(|s| s.iter().any(|v| v == "disabled")),
        "Duplicate chat is disabled instead of hidden"
    );

    reply.finish(false);
    app.wait_until("Duplicate chat is offered again", |a| {
        a.role("menuitem", "Duplicate chat").is_some() && !a.is_disabled("menuitem", "Duplicate chat")
    });
}

/// Export chat, Duplicate chat, Copy latest response, and Fork from a turn are reachable from
/// both the command palette (`⌘K`) and the app menu (`menu::template` / `menu::deliver`).
#[test]
fn export_duplicate_copy_latest_and_fork_are_reachable_from_palette_and_app_menu() {
    let mut app = AppHarness::launch(Options::default());
    let clipboard = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clipboard);
    app.finish_lm_studio_onboarding();

    app.send("Palette and menu test prompt");
    app.wait_until("reply saved", |a| first_chat(a).is_some_and(|c| reply_count(&c) == 1));
    let chat = first_chat(&app).expect("saved chat");
    let reply = chat["messages"][1]["content"].as_str().expect("reply").to_owned();

    // App menu: Chat submenu enables Find in Chat, Duplicate, Fork…, Export, Copy Last Reply.
    let model = aiden_desktop::menu::template(app.state());
    let chat_menu =
        aiden_keymap::menu::MenuNode::find(&model, "Chat").and_then(|n| n.submenu.as_deref()).expect("Chat submenu");
    for label in ["Find in Chat", "Duplicate", "Fork…", "Export", "Copy Last Reply"] {
        let item = aiden_keymap::menu::MenuNode::find(chat_menu, label)
            .unwrap_or_else(|| panic!("Chat menu should contain {label}"));
        assert_eq!(item.enabled, Some(true), "{label} should be enabled in a settled chat");
    }

    // Command palette: Copy latest response runs through `⌘K`.
    app.press("mod+k");
    app.wait_until("palette open", |a| a.state().command_palette.is_some());
    app.type_text("Copy latest response");
    app.wait_until("copy latest row visible", |a| a.has_text_containing("Copy latest response"));
    app.press("Enter");
    app.wait_until("copy latest toast", |a| a.state().live_toasts().iter().any(|t| t == "Latest response copied"));
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some(reply.as_str()));

    // Command palette: Export chat opens the save dialog and exports.
    let destination = app.root().join("palette-export.aiden-chat.json");
    app.press("mod+k");
    app.wait_until("palette open for export", |a| a.state().command_palette.is_some());
    app.type_text("Export chat");
    app.wait_until("export row visible", |a| a.has_text_containing("Export chat"));
    app.press("Enter");
    app.answer_file_dialog(Some(destination.clone()));
    app.wait_until("palette export toast", |a| a.state().live_toasts().iter().any(|t| t == "Aiden chat exported"));
    assert!(destination.exists());

    // Command palette: Duplicate chat clones into a new chat.
    let source_id = app.state().open_chat_id().expect("open chat").to_owned();
    app.press("mod+k");
    app.wait_until("palette open for duplicate", |a| a.state().command_palette.is_some());
    app.type_text("Duplicate chat");
    app.wait_until("duplicate row visible", |a| a.has_text_containing("Duplicate chat"));
    app.press("Enter");
    app.wait_until("duplicated chat opened", |a| a.state().open_chat_id().is_some_and(|id| id != source_id));
}
