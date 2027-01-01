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

/// The seeded workspace is `permission: "full"` (Never ask), as in TS; approval flows switch it
/// to `"ask"` first, as TS specs do with `workspaces:update`.
fn launched_asking() -> AppHarness {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"));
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
    let mut app = launched_asking();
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
    let mut app = launched_asking();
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
        for provider in &mut s.providers.list {
            provider.models.clear();
        }
    });
    app.pump();
    assert!(app.has_text("Connect a provider in Settings → Models & Providers → Providers to start."));
    app.click_button("Connect a provider");
    app.wait_until("Settings → Models & Providers → Providers", |a| {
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
    assert!(!app.has_text("Connect a provider in Settings → Models & Providers → Providers to start."));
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

/// rust-only: a model on this computer costs its chat nothing (`spendCounts`, spending-service.ts:65), and
/// a chat over its spending limit refuses the next turn before any request leaves. What a paid answer
/// counts is in `account/spending.rs`.
#[test]
fn a_local_answer_costs_nothing_and_a_chat_over_its_limit_is_refused() {
    let mut app = launched();
    app.send("Count this response");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().map(str::to_owned).expect("the chat opened");
    let ledger = std::fs::read_to_string(app.paths().user_data.join("spending.json")).unwrap_or_default();
    assert!(!ledger.contains(&chat_id), "a local answer was counted: {ledger}");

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
    app.wait_until("the spending refusal", |a| {
        a.has_text("This chat reached its $0.01 spending limit. Allow more to keep going.")
    });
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
pub(crate) fn assert_profile_within_allowlist(paths: &aiden_desktop::AppPaths, known: &[&str]) {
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
    let mut app = launched_asking();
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
    // The local model costs nothing, so the ledger gets its amount from here.
    let owner = aiden_limits::spending_core::SpendingOwner::chat(app.state().open_chat_id().expect("the chat opened"));
    app.state().services.limits.spending.record(&owner, 0.5).expect("an amount");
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

/// rust-only: leaving a chat mid-approval detaches its local approval, as TS does
/// (`chat-pane.tsx` unmount → `chat:cancel "lifecycle"` → `llmClient.detachRenderer` →
/// `approvals.detachStream`). The run goes on in the background, the model is told the approval
/// is unavailable, the tool never runs, and the Inbox keeps an Unavailable wait until the chat
/// reopens. Coming back shows the chat without a card to answer.
#[test]
fn e2e_pending_approval_comes_back_with_its_chat() {
    let mut app = launched_asking();
    let handle = app
        .provider
        .enqueue_tool_scenario(scenario("Write the plan file", write_call("plan.txt", "plan"), "Wrote the plan."))
        .expect("scenario");
    app.send("Write the plan file");
    app.wait_until("the approval card", |a| a.button("Allow once").is_some());
    let chat_id = app.state().open_chat_id().map(str::to_owned).expect("the chat opened");
    app.click_button("New Agent");
    app.wait_until("the chat is left", |a| a.state().open_chat_id().is_none());
    assert!(app.button("Allow once").is_none(), "the card followed the person out of its chat");
    // `chats:pendingAttention`: the Inbox reads the detached wait from here.
    let detached = |a: &aiden_e2e::AppHarness, chat_id: &str| {
        a.state()
            .pending_attention(Some(&aiden_json::Value::Array(vec![aiden_json::Value::from(chat_id)])))
            .unwrap_or_default()
            .iter()
            .any(|w| w.kind == aiden_chat_orchestration::pending_attention::ChatPendingAttentionKind::Detached)
    };
    app.wait_until("the detached wait", |a| detached(a, &chat_id));
    app.wait_until("the run finishes in the background", |_| handle.state().completed);
    let results = handle.state().results;
    assert_eq!(results.len(), 1, "one tool result: {results:?}");
    assert_eq!(results[0].0, "write_file");
    assert!(
        aiden_json::to_string(&results[0].1)
            .contains("Approval is unavailable while this response continues in the background."),
        "the model is told the approval is unavailable: {results:?}"
    );
    assert!(!app.workspace_dir().join("plan.txt").exists(), "the detached write never ran");

    app.h.update(|s, _| s.navigate(aiden_shell_core::route::Route::Chat { chat_id: chat_id.clone() }));
    app.wait_until("the chat reopens", |a| a.has_text_containing("Write the plan file"));
    assert!(app.button("Allow once").is_none(), "a detached approval cannot be answered");
    app.wait_until("returning dismisses the wait", |a| !detached(a, &chat_id));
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
        a.has_text_containing(E2E_ASSISTANT_RESPONSE) && a.state().turns.live.len() == 1
    });
    let second_chat = app.state().open_chat_id().map(str::to_owned).expect("the second chat opened");
    assert_ne!(first_chat, second_chat);
    assert!(app.state().turns.live.contains_key(&first_chat), "the first chat stopped replying");

    // `chat.stop` in the second chat has nothing to stop there.
    let mut stopped = false;
    app.h.update(|s, tx| {
        stopped = aiden_desktop::commands::run(s, aiden_keymap::CommandId::ChatStop, tx);
    });
    assert!(!stopped, "Stop ran in a chat that is not replying");
    assert!(app.state().turns.live.contains_key(&first_chat));

    first.push(" the tides.");
    first.finish(false);
    app.wait_until("the first chat's reply to finish", |a| a.state().turns.live.is_empty());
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

/// The open chat can't be read for a moment: its messages stay on screen, and what was saved
/// meanwhile shows once it can be read. When it can't for longer, Aiden says so.
#[test]
fn e2e_a_moment_in_which_the_open_chat_cannot_be_read_keeps_its_messages() {
    let mut app = launched();
    app.send("Keep this conversation");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().map(str::to_owned).expect("the chat opened");
    let file = app.paths().user_data.join("chats").join(format!("{chat_id}.json"));
    let block = || {
        std::fs::remove_file(&file).expect("removed");
        std::fs::create_dir(&file).expect("blocked");
    };
    let reload = |app: &mut AppHarness| {
        app.h.update(|s, _| {
            s.reload_transcript();
            s.sync();
        });
        app.pump();
    };
    let message = aiden_json::json!({ "role": "assistant", "content": "Saved meanwhile" });
    let chats = app.state().services.chats.clone();
    chats.append_message(&chat_id, &message, Default::default()).expect("saved");
    let saved = std::fs::read(&file).expect("saved chat");

    block();
    reload(&mut app);
    assert!(app.has_text(E2E_ASSISTANT_RESPONSE) && !app.has_text("This chat couldn’t be loaded"));
    std::fs::remove_dir(&file).expect("unblocked");
    std::fs::write(&file, &saved).expect("restored");
    app.wait_until("what was saved meanwhile", |a| a.has_text("Saved meanwhile"));

    block();
    reload(&mut app);
    app.wait_until("the notice", |a| {
        a.state().live_toasts().iter().any(|toast| toast.contains("This chat couldn’t be loaded"))
    });
    assert!(app.has_text("Saved meanwhile"), "its messages are still there");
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

/// rust-only: a transcript deadline whose effect the view reads from the clock (the jump
/// button shows `JUMP_BUTTON_SHOW_DELAY_MS` after the reader leaves the end) asks for exactly
/// one redraw when it comes due, though no state changes, and the window is idle again after.
#[test]
fn e2e_a_due_transcript_deadline_redraws_once() {
    let mut app = launched();
    app.send("Hello from the Rust harness");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_for_toasts_to_clear();
    app.advance_clock(5_000);
    assert!(!app.poll_idle(), "idle before the reader scrolls");

    // What the scrollport's `on_far_from_bottom` records when the reader scrolls up.
    app.h.update(|s, _| {
        let now = s.now() as f64;
        s.transcript_ui.set_far(true, now);
    });
    let frames: Vec<bool> = (0..20).map(|_| app.poll_idle()).collect();
    assert_eq!(frames.iter().filter(|redraw| **redraw).count(), 1, "one redraw at the show delay: {frames:?}");
    let now = app.state().now() as f64;
    assert!(app.state().transcript_ui.jump_visible(now));
    assert!(!app.poll_idle(), "idle again once the button is drawn");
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

/// rust-only: `aiden_shell_core::lifecycle`: macOS keeps running when the last window closes,
/// while Linux quits, and window close routes through `CloseFlow`.
#[test]
fn e2e_lifecycle_mac_keeps_running_and_linux_quits_on_last_window_close() {
    use aiden_shell_core::lifecycle::{CloseKind, CloseState};

    let mut mac = AppHarness::launch(
        Options::default().with_workspace("Aiden E2E workspace").with_platform(aiden_core::Platform::MacOs),
    );
    mac.finish_lm_studio_onboarding();
    assert!(mac.state().keeps_running_on_close());
    let mut mac_resp = rune::CloseResponse::Defer;
    mac.h.update(|s, tx| mac_resp = s.handle_close_request(tx));
    assert_eq!(mac_resp, rune::CloseResponse::Close);
    assert_eq!(mac.state().shell_cores.close_flow.state(), &CloseState::Finished(CloseKind::Window));

    let mut linux = AppHarness::launch(
        Options::default().with_workspace("Aiden E2E workspace").with_platform(aiden_core::Platform::Linux),
    );
    linux.finish_lm_studio_onboarding();
    assert!(!linux.state().keeps_running_on_close());
    let mut linux_resp = rune::CloseResponse::Defer;
    linux.h.update(|s, tx| linux_resp = s.handle_close_request(tx));
    assert_eq!(linux_resp, rune::CloseResponse::Close);
    assert_eq!(linux.state().shell_cores.close_flow.state(), &CloseState::Finished(CloseKind::Quit));
}

/// rust-only: `aiden_shell_core::window_controls`: window control commands enforce owner
/// identity and broadcast state updates via `native_ipc`.
#[test]
fn e2e_window_controls_track_and_broadcast_state() {
    use aiden_shell_core::window_controls::{
        WINDOW_GET_STATE_CHANNEL, WINDOW_SHOW_MENU_CHANNEL, WINDOW_STATE_NOTIFICATION_CHANNEL,
        WINDOW_TOGGLE_MAXIMIZE_CHANNEL,
    };

    let mut app = launched();
    let doc_id = app.state().shell_cores.document_id_num;
    let mut state = None;
    app.h.update(|s, tx| state = s.window_control(WINDOW_GET_STATE_CHANNEL, doc_id, None, tx));
    assert_eq!(state, Some(aiden_json::json!({ "maximized": false, "fullScreen": false })));

    let mut foreign = None;
    app.h.update(|s, tx| foreign = s.window_control(WINDOW_TOGGLE_MAXIMIZE_CHANNEL, doc_id + 1, None, tx));
    assert_eq!(foreign, Some(aiden_json::Value::Null));

    let mut toggled = None;
    app.h.update(|s, tx| toggled = s.window_control(WINDOW_TOGGLE_MAXIMIZE_CHANNEL, doc_id, None, tx));
    assert_eq!(toggled, Some(aiden_json::json!({ "maximized": true, "fullScreen": false })));
    assert!(app.state().received_broadcasts().iter().any(|(ch, payload)| {
        ch == WINDOW_STATE_NOTIFICATION_CHANNEL
            && payload == &aiden_json::json!({ "maximized": true, "fullScreen": false })
    }));

    let mut shown = None;
    let menu_arg = aiden_json::json!({ "x": 24, "y": 32 });
    app.h.update(|s, tx| shown = s.window_control(WINDOW_SHOW_MENU_CHANNEL, doc_id, Some(&menu_arg), tx));
    assert_eq!(shown, Some(aiden_json::Value::Bool(true)));
}

/// rust-only: `aiden_shell_core::app_navigation`: `AidenAppNavigation` navigates to requested
/// destinations and acknowledges `blocked` when a modal blocks it.
#[test]
fn e2e_app_navigation_routes_through_aiden_app_navigation() {
    use aiden_shell_core::app_navigation::{AidenDestination, NavigationStatus};
    use aiden_shell_core::route::Route;

    let mut app = launched();
    let mut res = None;
    app.h.update(|s, _| res = Some(s.request_app_navigation("appearance").expect("navigation")));
    let opened = res.unwrap();
    assert_eq!(opened.status, NavigationStatus::Opened);
    assert_eq!(opened.destination, AidenDestination::Appearance);
    assert_eq!(app.state().route(), &Route::Settings { section: Some("appearance".to_owned()) });

    let mut blocked_res = None;
    app.h.update(|s, _| s.onboarding_ui.open = true);
    app.h.update(|s, _| blocked_res = Some(s.request_app_navigation("providers").expect("blocked navigation")));
    let blocked = blocked_res.unwrap();
    assert_eq!(blocked.status, NavigationStatus::Blocked);
    assert_eq!(app.state().route(), &Route::Settings { section: Some("appearance".to_owned()) });
}

/// rust-only: `aiden_shell_core::history`: `GuardedHistory` blocks back/forward traversal while
/// a leave blocker is active and resumes once released.
#[test]
fn e2e_guarded_history_blocks_and_allows_back_forward() {
    use aiden_shell_core::history::BlockerDecision;
    use aiden_shell_core::route::Route;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let mut app = launched();
    app.click_button("Settings");
    app.wait_until("Settings", |a| matches!(a.state().route(), Route::Settings { .. }));

    let block_flag = Arc::new(AtomicBool::new(true));
    let flag = Arc::clone(&block_flag);
    let mut blocker_id = None;
    app.h.update(|s, _| {
        blocker_id = Some(s.add_navigation_blocker(Box::new(move |_| {
            if flag.load(Ordering::SeqCst) { BlockerDecision::Block } else { BlockerDecision::Allow }
        })));
    });

    app.h.update(|s, _| s.traverse_history(-1));
    app.pump();
    assert!(matches!(app.state().route(), Route::Settings { .. }), "blocker stopped Back");

    block_flag.store(false, Ordering::SeqCst);
    app.h.update(|s, _| s.remove_navigation_blocker(blocker_id.unwrap()));
    app.h.update(|s, _| s.traverse_history(-1));
    app.pump();
    assert_eq!(app.state().route(), &Route::Home, "Back moved once blocker released");

    app.h.update(|s, _| s.traverse_history(1));
    app.pump();
    assert!(matches!(app.state().route(), Route::Settings { .. }), "Forward moved back to Settings");
}

/// rust-only: `aiden_shell_core::readiness`: reloading app state cycles `RendererReadinessGate`
/// generation and restores `ready`.
#[test]
fn e2e_readiness_resets_and_recovers_on_state_reload() {
    let mut app = launched();
    let initial_gen = app.state().shell_cores.readiness.generation();
    assert!(app.state().shell_cores.readiness.is_ready());
    assert!(app.state().ready);

    app.h.update(|s, _| s.reload_state());
    app.pump();
    assert_eq!(app.state().shell_cores.readiness.generation(), initial_gen + 1);
    assert!(app.state().shell_cores.readiness.is_ready());
    assert!(app.state().ready);
}

/// rust-only: `aiden_shell_core::drafts`: new drafts inherit and remember `ChatDraftGitMode` per
/// workspace.
#[test]
fn e2e_chat_draft_git_mode_persists_per_workspace() {
    use aiden_shell_core::drafts::ChatDraftGitMode;

    let mut app = launched();
    let ws1_draft = app.state().draft_id.clone();
    assert_eq!(app.state().draft_git_mode(&ws1_draft), ChatDraftGitMode::Checkout);

    app.h.update(|s, _| s.set_draft_git_mode(ChatDraftGitMode::Worktree).expect("set worktree"));
    assert_eq!(app.state().draft_git_mode(&ws1_draft), ChatDraftGitMode::Worktree);

    let ws1_id = app.state().composer_snap.active_workspace_id.clone().expect("ws1");
    app.h.update(|s, _| aiden_feature_composer::ComposerHost::create_scratch_workspace(s));
    app.pump();
    let ws2_id = app.state().composer_snap.active_workspace_id.clone().expect("ws2");
    assert_ne!(ws1_id, ws2_id);
    let ws2_draft = app.state().draft_id.clone();
    assert_eq!(app.state().draft_git_mode(&ws2_draft), ChatDraftGitMode::Checkout);

    app.h.update(move |s, _| {
        s.new_chat(Some(&ws1_id));
    });
    app.pump();
    let restored_draft = app.state().draft_id.clone();
    assert_eq!(app.state().draft_git_mode(&restored_draft), ChatDraftGitMode::Worktree);
}

/// rust-only: `aiden_composer_core::type_focus`: typing printable characters while focus is
/// outside any field focuses the composer and inserts the text.
#[test]
fn e2e_composer_type_focus_routes_unfocused_typing_into_composer() {
    let mut app = launched();
    app.h.update(|s, tx| {
        s.composer.edit.focused = false;
        tx.blur();
    });
    app.pump();
    assert!(app.h.focused().is_none(), "expected no focused element after blur");

    app.type_text("h");
    app.type_text("i");
    assert_eq!(app.state().composer.edit.text, "hi");
    assert_eq!(app.h.focused().as_deref(), Some(aiden_desktop::view::COMPOSER_INPUT_KEY));
}

/// rust-only: `core::native_ipc`: `BroadcastReceivers` delivers `settings:changed` and
/// `settings:appearance-changed` notifications to subscribed receivers only.
#[test]
fn e2e_native_ipc_broadcast_receivers_route_settings_and_appearance() {
    use aiden_desktop::shell_wiring::{APPEARANCE_CHANGED_CHANNEL, AppBroadcastReceiver, SETTINGS_CHANGED_CHANNEL};
    use aiden_feature_settings::SettingsHost;
    use std::collections::BTreeSet;

    let mut app = launched();
    let appearance_only = AppBroadcastReceiver::new();
    let observer = appearance_only.clone();
    app.h.update(move |s, _| {
        s.register_broadcast_receiver(
            "appearance-observer".to_owned(),
            observer,
            Some(BTreeSet::from([APPEARANCE_CHANGED_CHANNEL.to_owned()])),
        );
    });

    app.h.update(|s, _| {
        let mut cfg = s.appearance.clone();
        cfg.mode = aiden_theme::AppearanceMode::Dark;
        SettingsHost::save_appearance(s, &cfg).expect("save appearance");
        SettingsHost::save_settings(s, &aiden_json::json!({ "uiFontSize": 15 })).expect("save settings");
    });

    let main_channels: Vec<String> = app.state().received_broadcasts().into_iter().map(|(c, _)| c).collect();
    assert!(main_channels.iter().any(|c| c == APPEARANCE_CHANGED_CHANNEL));
    assert!(main_channels.iter().any(|c| c == SETTINGS_CHANGED_CHANNEL));

    let filtered_channels: Vec<String> = appearance_only.received().into_iter().map(|(c, _)| c).collect();
    assert_eq!(filtered_channels, vec![APPEARANCE_CHANGED_CHANNEL.to_owned()]);
}

/// rust-only: `aiden_generation_core::coalescer`: the app's generation sink holds streamed
/// deltas for the TS window (`DEFAULT_DELTA_COALESCE_WINDOW_MS`, 16 ms on the app's clock), then
/// delivers them together, and `chat:done` still lands after every earlier delta.
#[test]
fn e2e_generation_delta_coalescer_batches_streamed_deltas() {
    let mut app = launched();
    let stream = app.provider.enqueue_streamed_reply("Coalesce test").expect("stream");
    app.send("Coalesce test");
    app.wait_until("the turn is live", |a| !a.state().turns.live.is_empty());
    let live_text = |a: &AppHarness| a.state().turns.live.values().next().map(|l| l.text.clone()).unwrap_or_default();
    assert_eq!(live_text(&app), "");

    // The app's clock stands still: frames run and background events drain, but the window
    // never passes, so every delta stays in the coalescer.
    for chunk in ["Alpha", " ", "Beta", " ", "Gamma", " ", "Delta"] {
        stream.push(chunk);
    }
    for _ in 0..60 {
        app.h.advance(16.0);
        #[allow(clippy::disallowed_methods, reason = "yields to SSE worker while the fake app clock stands still")]
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(live_text(&app), "", "deltas are held until the coalesce window passes");

    // One window later the whole batch arrives at once, before the run ends.
    app.clock.advance(16);
    app.wait_until("the coalesced batch", |a| !live_text(a).is_empty());
    assert_eq!(live_text(&app), "Alpha Beta Gamma Delta");

    stream.finish(false);
    app.wait_for_reply("Alpha Beta Gamma Delta");
}

/// rust-only: `aiden-e2e` golden mode renders at `RENDER_SCALE` (2.0) with the `RENDER_CONTRACT`
/// base colour, while default `launch` stays 1x.
#[test]
fn e2e_golden_mode_renders_at_contract_scale_and_base() {
    let mut default_app = launched();
    assert_eq!(default_app.h.rt.env.scale, 1.0, "behaviour tests keep the 1x default");
    if let Some(snap) = default_app.h.snap() {
        assert_eq!((snap.width, snap.height), (1280, 800), "default launch renders at 1x");
    }

    for dark in [false, true] {
        let mut golden = AppHarness::launch_golden(Options { dark, ..Options::default() });
        golden.finish_lm_studio_onboarding();
        assert_eq!(golden.h.rt.env.scale, aiden_rune_test::RENDER_SCALE);
        assert_eq!(aiden_rune_test::RENDER_SCALE, 2.0);
        // The contract's reduced motion is the system's, so a settings reload (onboarding, a
        // save) keeps it: the default "System" Reduce Motion follows the OS.
        let contract = aiden_rune_test::golden::contract::contract();
        golden.h.update(|s, _| s.reload_settings());
        golden.pump();
        assert_eq!(golden.state().applied.reduce_motion, contract.reduced_motion);
        if let Some(snap) = golden.h.snap() {
            assert_eq!((snap.width, snap.height), (2560, 1600), "golden mode renders at RENDER_SCALE (2.0)");
        }
        let expected_base = aiden_rune_test::golden::base(dark);
        let encode = |c: f32| if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
        let want = [encode(expected_base.r), encode(expected_base.g), encode(expected_base.b), 1.0];
        let got = golden.h.rt.clear_color();
        assert!(
            got.iter().zip(want.iter()).all(|(g, w)| (g - w).abs() <= 0.5 / 255.0),
            "clear colour {got:?} != expected contract base {want:?}"
        );
    }
}
