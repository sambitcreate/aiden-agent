//! Desktop flows with no single TS spec behind them (rust-only): the v0.1 acceptance paths
//! through the real generation service, approvals, the chat store and the spending ledger.

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ScriptedCall, ToolScenario};

/// rust-only: a message sent from the composer reaches the provider and its reply lands in the
/// transcript, saved in the chat store.
#[test]
fn e2e_send_message_round_trip() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.send("Hello from the Rust harness");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    assert!(app.has_text("Hello from the Rust harness"));
    let chat_id = app.state().open_chat_id().map(str::to_owned).expect("the chat opened");
    let saved = aiden_e2e::read_json(&app.paths().user_data.join("chats").join(format!("{chat_id}.json")));
    let roles: Vec<&str> = saved
        .get("messages")
        .and_then(aiden_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("role").and_then(aiden_json::Value::as_str))
        .collect();
    assert_eq!(roles, vec!["user", "assistant"]);
}

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

fn patch(entries: &[(&str, aiden_json::Value)]) -> aiden_json::Object {
    let mut patch = aiden_json::Object::new();
    for (key, value) in entries {
        patch.insert(*key, value.clone());
    }
    patch
}

fn write_call(path: &str, content: &str) -> ScriptedCall {
    let mut arguments = aiden_json::Object::new();
    arguments.insert("path", aiden_json::Value::from(path));
    arguments.insert("content", aiden_json::Value::from(content));
    ScriptedCall { name: "write_file".to_owned(), arguments }
}

fn scenario(prompt: &str, call: ScriptedCall, final_text: &str) -> ToolScenario {
    ToolScenario { prompt: prompt.to_owned(), calls: vec![call], final_text: final_text.to_owned() }
}

/// rust-only: a workspace write asks first; "Allow in this workspace" runs it, saves a rule the
/// TS loader keeps, and the next matching write in the workspace runs without asking.
#[test]
fn e2e_tool_call_with_approval_round_trip() {
    let mut app = launched();
    let first = app
        .provider
        .enqueue_tool_scenario(scenario("Write the notes file", write_call("notes.txt", "first"), "Wrote the notes."))
        .expect("scenario");
    app.send("Write the notes file");
    app.wait_until("the approval card", |a| a.button("Allow once").is_some());
    assert!(!app.workspace_dir().join("notes.txt").exists(), "the write ran before it was allowed");
    app.click_button("More ways to allow");
    app.click_role("menuitem", "Allow in this workspace");
    app.wait_for_reply("Wrote the notes.");
    assert!(first.state().completed);
    assert_eq!(std::fs::read_to_string(app.workspace_dir().join("notes.txt")).expect("written"), "first");

    // The saved rule survives the TS loader (`normalizeToolApprovalRulesDocument`) whole.
    let saved = aiden_e2e::read_json(&app.paths().user_data.join("tool-approval-rules.json"));
    let normalized = aiden_approvals::rules::normalize_tool_approval_rules_document(&saved);
    assert_eq!(normalized.to_value(), saved, "the TS loader would rewrite the saved rules");
    let rules = saved.get("rules").and_then(aiden_json::Value::as_array).expect("rules");
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].get("toolName").and_then(aiden_json::Value::as_str), Some("write_file"));

    let second = app
        .provider
        .enqueue_tool_scenario(scenario(
            "Update the notes file",
            write_call("notes.txt", "second"),
            "Updated the notes.",
        ))
        .expect("scenario");
    app.send("Update the notes file");
    app.wait_for_reply("Updated the notes.");
    assert!(second.state().completed);
    assert!(app.button("Allow once").is_none(), "the workspace rule did not apply");
    assert_eq!(std::fs::read_to_string(app.workspace_dir().join("notes.txt")).expect("written"), "second");
}

/// rust-only: Deny keeps the workspace untouched and the model hears the refusal.
#[test]
fn e2e_deny_tool_call() {
    let mut app = launched();
    let handle = app
        .provider
        .enqueue_tool_scenario(scenario(
            "Write a secret file",
            write_call("secret.txt", "nope"),
            "Understood, I left it.",
        ))
        .expect("scenario");
    app.send("Write a secret file");
    app.wait_until("the approval card", |a| a.button("Deny").is_some());
    app.click_button("Deny");
    app.wait_for_reply("Understood, I left it.");
    assert!(!app.workspace_dir().join("secret.txt").exists(), "a denied write ran");
    let state = handle.state();
    assert_eq!(state.issued_tool_names, vec!["write_file".to_owned()]);
    let (_, result) = state.results.first().expect("the model received a tool result");
    assert!(aiden_json::to_string(result).to_lowercase().contains("denied"), "{result:?}");
}

/// rust-only (TS `ChatIndex`, chat-layout.tsx): chats saved by an earlier run are in the
/// sidebar at launch, `/` replace-navigates to the active workspace's most recent chat, and an
/// older chat still opens from its row.
#[test]
fn e2e_launch_opens_the_most_recent_chat_and_lists_saved_chats() {
    let mut app = launched();
    app.send("Remember this conversation");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let older = app.state().open_chat_id().map(str::to_owned).expect("the chat opened");
    app.click_button("New Agent");
    app.wait_until("a new draft", |a| a.state().open_chat_id().is_none());
    app.clock.advance(60_000);
    app.send("And this newer one");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let newest = app.state().open_chat_id().map(str::to_owned).expect("the second chat opened");
    assert_ne!(older, newest);

    let mut app = app.relaunch();
    assert_eq!(app.state().open_chat_id(), Some(newest.as_str()), "launch opens the most recent chat");
    assert_eq!(app.state().history.len(), 1, "the redirect replaces `/` rather than pushing");
    let row = format!("chat-{older}");
    app.wait_until("the older chat's row", |a| a.h.by_key(&row).is_some());
    app.click_key(&row);
    app.wait_until("the older chat", |a| a.state().open_chat_id() == Some(older.as_str()));
    assert!(format!("{:?}", app.state().transcript.messages).contains("Remember this conversation"));
}

/// rust-only (TS `ChatIndex`): a workspace with no chats launches into the draft.
#[test]
fn e2e_launch_without_chats_keeps_the_draft() {
    let app = launched().relaunch();
    assert_eq!(app.state().open_chat_id(), None);
    assert!(matches!(app.state().route(), aiden_shell_core::route::Route::Home));
}

/// rust-only (TS command-system-core `modal`): while a provider dialog is open, global
/// shortcuts other than the palette toggle do nothing, even from the dialog's own key field
/// (which is not one of the editable fields that already gate them).
#[test]
fn e2e_global_shortcuts_are_suppressed_while_a_provider_dialog_is_open() {
    let mut app = launched();
    app.send("Keep this chat open");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat = app.state().open_chat_id().map(str::to_owned).expect("the chat opened");
    let openai = aiden_provider_prefs::types::Provider {
        id: "openai".to_owned(),
        label: "OpenAI".to_owned(),
        ..Default::default()
    };
    app.h.update(move |s, tx| aiden_feature_providers::dialogs::choose_builtin(s, &openai, Some("api_key"), tx));
    app.pump();
    assert!(app.state().modal_open());
    assert_eq!(app.h.focused().as_deref(), Some(aiden_feature_providers::dialogs::KEY_INPUT));
    for chord in ["Mod+,", "Mod+n", "Mod+["] {
        app.press(chord);
        assert_eq!(app.state().open_chat_id(), Some(chat.as_str()), "{chord} navigated behind the dialog");
    }
    app.h.update(|s, _| s.providers_ui.key_dialog = None);
    app.pump();
    assert!(!app.state().modal_open());
}

/// rust-only (TS chat-pane.tsx empty draft): with no provider that has models and a key, the
/// draft says how to connect one and its filled button opens Settings → Providers.
#[test]
fn e2e_draft_without_a_ready_provider_offers_connect_a_provider() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.h.update(|s, _| {
        s.onboarding_ui.open = false;
        for provider in &mut s.providers {
            provider.models.clear();
        }
    });
    app.pump();
    assert!(app.has_text("Connect a provider in Settings → Providers to start."));
    app.click_button("Connect a provider");
    app.wait_until("Settings → Providers", |a| {
        matches!(a.state().route(), aiden_shell_core::route::Route::Settings { section: Some(s) } if s == "providers")
    });
}

/// rust-only (TS chat-pane.tsx empty draft): with a ready provider the draft shows only the
/// headline, centred above the composer dock on the chat column.
#[test]
fn e2e_draft_with_a_ready_provider_shows_the_headline_on_the_chat_column() {
    let mut app = launched();
    app.click_button("New Agent");
    app.wait_until("the draft", |a| a.state().open_chat_id().is_none());
    assert!(!app.has_text("Connect a provider in Settings → Providers to start."));
    assert!(app.button("Connect a provider").is_none());
    let rect = |key: &str| app.h.by_key(key).unwrap_or_else(|| panic!("{key} is laid out")).info.rect;
    let (column, composer, headline) =
        (rect("chat-footer-column"), rect(aiden_feature_composer::COMPOSER_KEY), rect("new-chat-headline"));
    // `.chat-content-column` is border-box: 832 wide with the 96 gutter inside, so the
    // composer is 640 wide (as in Electron at 1280x800 with the sidebar open).
    assert!((column[2] - 832.0).abs() < 1.0, "the chat column is {}", column[2]);
    assert!((composer[2] - 640.0).abs() < 1.0, "the composer is {}", composer[2]);
    let (footer_mid, headline_mid) = (composer[0] + composer[2] / 2.0, headline[0] + headline[2] / 2.0);
    assert!((footer_mid - headline_mid).abs() < 1.0, "the headline is centred on the column");
}

/// rust-only: every response is recorded in `spending.json` for its chat, and a chat over its
/// spending limit refuses the next turn before any request leaves.
#[test]
fn e2e_spending_recorded_and_limit_enforced() {
    let mut app = launched();
    app.send("Count this response");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().map(str::to_owned).expect("the chat opened");
    let ledger = aiden_e2e::read_json(&app.paths().user_data.join("spending.json"));
    assert!(aiden_json::to_string(&ledger).contains(&chat_id), "the response was not recorded: {ledger:?}");

    app.state()
        .services
        .stores
        .patch_settings(patch(&[("spendingLimits", aiden_json::json!({ "chatUsd": 0.01 }))]))
        .expect("settings saved");
    let limits = app.state().services.limits.spending.clone();
    limits.record(&aiden_limits::spending_core::SpendingOwner::chat(&chat_id), 0.02).expect("recorded");

    let provider = app.provider.clone();
    let completions = move || provider.requests().iter().filter(|r| r.url.ends_with("/chat/completions")).count();
    let before = completions();
    app.send("This one is over the limit");
    app.wait_until("the spending refusal", |a| a.has_text("This chat reached its spending limit."));
    assert_eq!(completions(), before, "a refused turn still reached the provider");
}

fn files_under(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files_under(&path, out);
        } else {
            out.push(path);
        }
    }
}

/// The store a DataStore recovery sidecar (`.<file>.<sha256|absent>.<uuid>.held|previous`) protects,
/// so the sidecar is judged as its destination: the TS `DataStore` writes the same names and
/// whichever app starts next cleans them up.
fn judged_path(path: &std::path::Path) -> std::path::PathBuf {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return path.to_path_buf() };
    let base = name.strip_prefix('.').and_then(|rest| rest.rsplitn(4, '.').nth(3)).filter(|base| !base.is_empty());
    match (base, path.parent()) {
        (Some(base), Some(dir)) if aiden_fs::store::is_data_store_recovery_file(name, &dir.join(base)) => {
            dir.join(base)
        }
        _ => path.to_path_buf(),
    }
}

/// Every file under userData and the portable root is one `WriteAllowlist::desktop()` grants,
/// apart from `known` (paths relative to the portable root, each a reported gap).
#[track_caller]
fn assert_profile_within_allowlist(paths: &aiden_desktop::AppPaths, known: &[&str]) {
    let mut files = Vec::new();
    files_under(&paths.user_data, &mut files);
    files_under(&paths.config_dir, &mut files);
    let allowlist = aiden_desktop::App::allowlist();
    let refused: Vec<String> = files
        .iter()
        .map(|f| judged_path(f))
        .filter(|f| !known.iter().any(|k| *f == paths.config_dir.join(k)))
        .filter(|f| !allowlist.check(f, &paths.user_data, &paths.config_dir).is_writable())
        .map(|f| format!("{} ({:?})", f.display(), aiden_profile::classify(&f, &paths.user_data, &paths.config_dir)))
        .collect();
    assert!(refused.is_empty(), "the session wrote files outside the desktop allowlist:\n{}", refused.join("\n"));
}

/// rust-only (do no harm, master plan 4.7): a full session (onboarding, a chat, a saved
/// approval rule, a settings change and a relaunch) leaves only files `WriteAllowlist::desktop()`
/// grants in userData and the portable root, and the TS loaders read every one of them back
/// unchanged.
#[test]
fn e2e_writes_stay_inside_the_desktop_allowlist() {
    let mut app = launched();
    app.provider
        .enqueue_tool_scenario(scenario("Write the notes file", write_call("notes.txt", "kept"), "Wrote the notes."))
        .expect("scenario");
    app.send("Write the notes file");
    app.wait_until("the approval card", |a| a.button("Allow once").is_some());
    app.click_button("More ways to allow");
    app.click_role("menuitem", "Allow in this workspace");
    app.wait_for_reply("Wrote the notes.");
    app.state()
        .services
        .stores
        .patch_settings(patch(&[("spendingLimits", aiden_json::json!({ "chatUsd": 5 }))]))
        .expect("settings saved");
    let mut app = app.relaunch();
    app.send("After the relaunch");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);

    let paths = app.paths().clone();
    assert_profile_within_allowlist(&paths, &[]);

    // The TS loaders keep what the Rust app wrote.
    let settings = aiden_e2e::read_json(&paths.user_data.join("settings.json"));
    assert_eq!(
        aiden_config::normalize::normalize_settings_shape(&settings),
        settings,
        "normalizeSettingsShape rewrites settings.json"
    );
    let limits = settings.get("settings").and_then(|s| s.get("spendingLimits")).expect("the limit was saved");
    assert!(aiden_limits::spending::parse_spending_limits_settings(limits).is_some(), "{limits:?}");
    let rules = aiden_e2e::read_json(&paths.user_data.join("tool-approval-rules.json"));
    assert_eq!(aiden_approvals::rules::normalize_tool_approval_rules_document(&rules).to_value(), rules);
    let spending = aiden_e2e::read_json(&paths.user_data.join("spending.json"));
    assert!(aiden_limits::dispatch_ledger::parse_durable_spending_document(Some(&spending)).is_ok(), "{spending:?}");
}

/// rust-only (do no harm, first run): onboarding from an empty profile writes only allowlisted
/// files. Known gap: `aiden-config` writes the portable root's `README.md` on first run as the TS
/// app does, but `WriteAllowlist` classifies it as an unknown profile file; it is the one
/// exception and the test fails if any other file appears.
#[test]
fn e2e_first_run_writes_stay_inside_the_desktop_allowlist() {
    let mut app = AppHarness::launch(Options::default().empty().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.send("Hello after setup");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let paths = app.paths().clone();
    assert_profile_within_allowlist(&paths, &["README.md"]);
    let config = aiden_e2e::read_json(&paths.config_dir.join("config.json"));
    assert!(config.get("providers").is_some(), "onboarding did not save the provider: {config:?}");
}

/// rust-only: a pending approval belongs to its chat. Leaving the chat keeps it; coming back
/// shows the card again, still answerable, and the turn finishes.
#[test]
fn e2e_pending_approval_comes_back_with_its_chat() {
    let mut app = launched();
    let handle = app
        .provider
        .enqueue_tool_scenario(scenario("Write the plan file", write_call("plan.txt", "plan"), "Wrote the plan."))
        .expect("scenario");
    app.send("Write the plan file");
    app.wait_until("the approval card", |a| a.button("Allow once").is_some());
    let chat_id = app.state().open_chat_id().map(str::to_owned).expect("the chat opened");
    app.h.update(|s, _| s.navigate(aiden_shell_core::route::Route::Home));
    app.pump();
    assert!(app.button("Allow once").is_none(), "the card followed the person out of its chat");
    app.h.update(|s, _| s.navigate(aiden_shell_core::route::Route::Chat { chat_id }));
    app.wait_until("the approval card again", |a| a.button("Allow once").is_some());
    app.click_button("Allow once");
    app.wait_for_reply("Wrote the plan.");
    assert!(handle.state().completed);
    assert_eq!(std::fs::read_to_string(app.workspace_dir().join("plan.txt")).expect("written"), "plan");
}

/// rust-only: each chat replies on its own. A second chat sends while the first is still
/// replying, and Stop in the second chat leaves the first one's reply running.
#[test]
fn e2e_two_chats_reply_independently() {
    let mut app = launched();
    let first = app.provider.enqueue_streamed_reply("Keep the first chat busy").expect("held reply");
    app.send("Keep the first chat busy");
    first.push("Still thinking about");
    app.wait_until("the first chat's reply to start", |a| a.has_text_containing("Still thinking about"));
    let first_chat = app.state().open_chat_id().map(str::to_owned).expect("the first chat opened");

    app.h.update(|s, _| s.new_chat(None));
    app.pump();
    assert_eq!(
        app.composer_primary_button().and_then(|b| b.name().map(str::to_owned)).as_deref(),
        Some("Send message")
    );
    app.send("Answer in the second chat");
    app.wait_until("the second chat's reply", |a| {
        a.has_text_containing(E2E_ASSISTANT_RESPONSE) && a.state().live.len() == 1
    });
    let second_chat = app.state().open_chat_id().map(str::to_owned).expect("the second chat opened");
    assert_ne!(first_chat, second_chat);
    assert!(app.state().live.contains_key(&first_chat), "the first chat stopped replying");

    // `chat.stop` in the second chat has nothing to stop there.
    let mut stopped = false;
    app.h.update(|s, tx| {
        let kernel = s.kernel.clone();
        stopped = kernel.commands.dispatch(aiden_keymap::CommandId::ChatStop, s, tx);
    });
    assert!(!stopped, "Stop ran in a chat that is not replying");
    assert!(app.state().live.contains_key(&first_chat));

    first.push(" the tides.");
    first.finish(false);
    app.wait_until("the first chat's reply to finish", |a| a.state().live.is_empty());
    let saved = aiden_e2e::read_json(&app.paths().user_data.join("chats").join(format!("{first_chat}.json")));
    assert!(aiden_json::to_string(&saved).contains("Still thinking about the tides."));
}

/// rust-only: the window's size reaches the app. Narrowing the window below the compact
/// breakpoint collapses the sidebar, as the Electron window's resize does.
#[test]
fn e2e_a_narrow_window_collapses_the_sidebar() {
    let mut app = launched();
    assert!(!app.state().shell.split.state().collapsed);
    app.resize((600.0, 800.0));
    app.wait_until("the sidebar to collapse", |a| a.state().shell.split.state().collapsed);
    assert_eq!(app.state().viewport(), (600.0, 800.0));
    assert!(app.button("Show sidebar").is_some());
}

/// rust-only: a retired surface (`/design`) and a studio (none ship in v0.1) land on the chat
/// home in place of the redirected location, so Back skips them.
#[test]
fn e2e_retired_and_studio_routes_redirect_home() {
    use aiden_shell_core::route::Route;
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.click_button("Settings");
    app.wait_until("Settings", |a| a.role("navigation", "Settings").is_some());
    for location in ["/design", "/design/project-1", "/images"] {
        let route = Route::parse(location);
        assert!(matches!(route, Route::Retired | Route::Studio { .. }), "{location} parses as {route:?}");
        app.h.update(|s, _| s.navigate(Route::Settings { section: None }));
        app.h.update(|s, _| s.navigate(route));
        app.pump();
        assert_eq!(app.state().route(), &Route::Home, "{location} redirects home");
        assert!(!app.has_text("Route not found"));
        app.h.update(|s, _| s.traverse_history(-1));
        app.pump();
        assert!(matches!(app.state().route(), Route::Settings { .. }), "Back from {location} returns to Settings");
    }
}

/// rust-only (TS chat-pane.tsx `chat.isError`): a chat whose file cannot be read shows "This
/// chat couldn’t be loaded" as an alert, not an empty transcript; Try again reads it again.
#[test]
fn e2e_a_chat_that_cannot_be_read_shows_the_load_error_and_retries() {
    let mut app = launched();
    app.send("Keep this conversation");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().map(str::to_owned).expect("the chat opened");
    app.click_button("New Agent");
    app.wait_until("a new draft", |a| a.state().open_chat_id().is_none());

    // A directory where the chat file was: reading it fails with an I/O error, not "missing".
    let file = app.paths().user_data.join("chats").join(format!("{chat_id}.json"));
    let saved = std::fs::read(&file).expect("saved chat");
    std::fs::remove_file(&file).expect("removed");
    std::fs::create_dir(&file).expect("blocked");

    let row = format!("chat-{chat_id}");
    app.wait_until("the chat's row", |a| a.h.by_key(&row).is_some());
    app.click_key(&row);
    app.wait_until("the load error", |a| a.role("alert", "").is_some() || a.has_text("This chat couldn’t be loaded"));
    assert!(app.has_text("This chat couldn’t be loaded"));
    assert!(app.has_text("Your messages are still saved. Try loading the chat again."));
    assert!(app.state().transcript.messages.is_empty(), "no transcript is shown for an unreadable chat");

    std::fs::remove_dir(&file).expect("unblocked");
    std::fs::write(&file, saved).expect("restored");
    app.click_button("Try again");
    app.wait_until("the transcript", |a| !a.state().transcript.messages.is_empty());
    assert!(app.has_text(E2E_ASSISTANT_RESPONSE));
    assert!(!app.has_text("This chat couldn’t be loaded"));
}

/// rust-only: re-rendering (a resize, an appearance change) never re-reads the open chat, so
/// state the transcript holds survives it.
#[test]
fn e2e_a_resize_does_not_reload_the_open_chat() {
    let mut app = launched();
    app.send("Resize keeps me");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().map(str::to_owned).expect("the chat opened");
    // Removing the file behind the open chat: a reload would empty the transcript.
    std::fs::remove_file(app.paths().user_data.join("chats").join(format!("{chat_id}.json"))).expect("removed");
    app.resize((1100.0, 760.0));
    app.pump();
    assert!(app.has_text("Resize keeps me"));
}

/// rust-only (TS `readChat`: `parseStoredMessageFields`, `parseStoredAssistantProtocol`): a
/// stored message with a part the typed model does not know keeps its text; only the bad part
/// is dropped, so no message silently disappears from the transcript.
#[test]
fn e2e_stored_messages_with_unknown_parts_stay_in_the_transcript() {
    use aiden_desktop::app::stored_message;
    let user = aiden_json::json!({
        "id": "u1", "role": "user", "content": "with a file", "createdAt": 1.0,
        "attachments": [{"id": "f1", "kind": "file", "name": "a.txt", "mimeType": "text/plain", "size": 3}],
    });
    let origin = aiden_json::json!({
        "id": "a1", "role": "assistant", "content": "cancelled reply", "createdAt": 2.0,
        "timeline": {"version": 3, "generationId": "g1", "status": "cancelled", "startedAt": 1.0,
            "cancellationOrigin": "some_future_origin", "steps": []},
    });
    let compaction = aiden_json::json!({
        "id": "a2", "role": "assistant", "content": "after compaction", "createdAt": 3.0,
        "timeline": {"version": 3, "generationId": "g2", "status": "completed", "startedAt": 1.0,
            "steps": [{"kind": "compaction", "id": "c1", "startedAt": 1.0}]},
    });
    for (raw, text) in [(user, "with a file"), (origin, "cancelled reply"), (compaction, "after compaction")] {
        let message = stored_message(&raw).unwrap_or_else(|| panic!("{text} was dropped"));
        assert_eq!(message.content.as_ref() as &str, text);
    }
}

/// rust-only: once a reply has streamed and its toasts are gone, the app's `poll` stops asking
/// for frames, so an idle window does not redraw.
#[test]
fn e2e_idle_app_stops_redrawing_after_a_reply() {
    let mut app = launched();
    app.send("Hello from the Rust harness");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_for_toasts_to_clear();
    app.advance_clock(5_000);
    let frames: Vec<bool> = (0..10).map(|_| app.poll_idle()).collect();
    assert_eq!(frames, vec![false; 10], "an idle app must not keep asking for frames");
}

/// rust-only: a freshly launched app with nothing streaming does not redraw while idle.
#[test]
fn e2e_idle_app_stops_redrawing_after_launch() {
    let mut app = launched();
    app.wait_for_toasts_to_clear();
    app.advance_clock(5_000);
    let frames: Vec<bool> = (0..10).map(|_| app.poll_idle()).collect();
    assert_eq!(frames, vec![false; 10], "an idle app must not keep asking for frames");
}
