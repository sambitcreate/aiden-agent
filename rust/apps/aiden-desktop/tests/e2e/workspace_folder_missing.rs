//! port-of: tests/e2e/workspace-folder-missing.spec.ts

use aiden_desktop::workspace_folder::MISSING_FOLDER_NOTICE_KEY;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Node, Options};

const ONE_PIXEL_PNG_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

fn reply_count(app: &AppHarness) -> usize {
    app.state().transcript.messages.iter().filter(|m| m.content.contains(E2E_ASSISTANT_RESPONSE)).count()
}

fn texts_under(app: &AppHarness, path: &str) -> String {
    let prefix = format!("{path}/");
    app.h
        .elements()
        .into_iter()
        .filter(|n| n.path == path || n.path.starts_with(&prefix))
        .filter_map(|n| n.text)
        .collect::<Vec<_>>()
        .join(" ")
}

fn notice_text(app: &AppHarness) -> Option<String> {
    let notice = app.h.by_key(MISSING_FOLDER_NOTICE_KEY)?;
    Some(texts_under(app, &notice.info.path))
}

/// Clicks what `find` returns once a click at its centre lands on it (Playwright actionability).
#[track_caller]
fn click_when_hittable(app: &mut AppHarness, what: &str, find: impl Fn(&AppHarness) -> Option<Node>) {
    app.wait_until(what, |a| find(a).is_some_and(|n| a.hittable(&n)));
    let node = find(app).expect(what);
    app.h.click_node(&node);
    app.pump();
}

/// The `role` named `name` inside the live status callout `notice`.
fn in_notice(app: &AppHarness, notice: &str, role: &str, name: &str) -> Option<Node> {
    let callout = app.role("status", notice)?;
    app.within(&callout.info.path, role).into_iter().find(|n| n.name() == Some(name))
}

/// ts: a moved workspace folder is named above the composer and the message waits until it is back
#[test]
fn a_moved_workspace_folder_is_named_above_the_composer_and_the_message_waits_until_it_is_back() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();

    let workspace_dir = app.workspace_dir().to_path_buf();
    app.send("Hello before the folder moves");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_until("first response settled", |a| reply_count(a) == 1 && a.button("Stop generating").is_none());

    let moved = workspace_dir.with_file_name(format!("{}-moved", workspace_dir.file_name().unwrap().to_string_lossy()));
    std::fs::rename(&workspace_dir, &moved).expect("rename workspace folder away");

    let question = "Are you still there?";
    app.send(question);
    app.wait_until("missing workspace folder notice visible", |a| {
        a.role("status", "Workspace folder missing").is_some()
    });
    let text = notice_text(&app).expect("notice text");
    assert!(text.contains("Aiden E2E workspace"), "notice should name workspace: {text}");
    assert!(text.contains("moved, renamed or deleted"), "notice should explain missing folder: {text}");
    // Nothing was sent: the text stays in the composer and no reply arrives.
    assert_eq!(app.state().composer.edit.text, question);
    assert_eq!(reply_count(&app), 1);

    std::fs::rename(&moved, &workspace_dir).expect("restore workspace folder");
    click_when_hittable(&mut app, "Check again", |a| in_notice(a, "Workspace folder missing", "button", "Check again"));
    app.wait_until("notice cleared after Check again", |a| a.role("status", "Workspace folder missing").is_none());

    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.press("Enter");
    app.wait_until("second response arrives after folder returns", |a| reply_count(a) == 2);
}

/// ts: Continue in a new chat carries a chat whose folder is gone, and the unsent message, into another workspace
#[test]
fn continue_in_a_new_chat_carries_a_chat_whose_folder_is_gone_and_the_unsent_message_into_another_workspace() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();

    let workspace_dir = app.workspace_dir().to_path_buf();
    app.send("Hello before the folder moves");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_until("first response settled", |a| reply_count(a) == 1 && a.button("Stop generating").is_none());

    // A second workspace to continue in, made after the chat so the chat stays in the seeded one.
    let second_dir = app.root().join("another-workspace");
    std::fs::create_dir_all(&second_dir).expect("create second workspace dir");
    app.h.update(|s, _| {
        aiden_desktop::workspaces::create(s, "Another workspace", Some(&second_dir)).expect("create second workspace");
        s.reload_workspaces();
        s.sync();
    });
    app.pump();

    let moved = workspace_dir.with_file_name(format!("{}-moved", workspace_dir.file_name().unwrap().to_string_lossy()));
    std::fs::rename(&workspace_dir, &moved).expect("rename workspace folder away");

    let question = "Where were we?";
    app.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, question);
    // The clipboard paste goes through the composer's real paste path.
    let png = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, ONE_PIXEL_PNG_BASE64).expect("png");
    app.h.update(move |s, _| aiden_feature_composer::ComposerHost::paste_image(s, &png));
    app.wait_until("the pasted image's chip", |a| a.button("Remove Pasted image.png").is_some());
    app.h.update(|s, _| {
        s.composer.chips.quotes = vec![aiden_composer_core::text_quotes::TextQuote {
            id: "q-1".to_owned(),
            source: aiden_composer_core::text_quotes::QuoteSource::File { path: "notes.md".to_owned() },
            text: "Page four".to_owned(),
            truncated: false,
        }];
    });
    app.pump();

    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.press("Enter");
    app.wait_until("missing workspace folder notice visible", |a| {
        a.role("status", "Workspace folder missing").is_some()
    });

    let old_chat = app.state().open_chat_id().expect("the chat").to_owned();
    click_when_hittable(&mut app, "Continue in a new chat", |a| {
        in_notice(a, "Workspace folder missing", "button", "Continue in a new chat")
    });
    click_when_hittable(&mut app, "the Another workspace menu item", |a| a.role("menuitem", "Another workspace"));

    // The new chat has the conversation and the unsent message, and its folder is fine.
    app.wait_until("notice gone in new chat", |a| a.role("status", "Workspace folder missing").is_none());
    let new_chat = app.state().open_chat_id().expect("the new chat").to_owned();
    let record = app.state().services.chats.get(&new_chat).expect("read it").expect("the new chat");
    let from = record.get("forkedFrom").expect("where it was forked").clone();
    assert_eq!(aiden_json::to_string(&from).matches(&old_chat).count(), 1, "{from:?}");
    // The unsent message arrives with its image.
    assert_eq!(app.state().composer.edit.text, question);
    assert!(app.button("Remove Pasted image.png").is_some(), "pasted image carried over");
    assert_eq!(app.state().composer.chips.quotes.len(), 1, "the quote carried over");
    assert!(app.has_text_containing("Hello before the folder moves"));
    assert_eq!(reply_count(&app), 1);

    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.press("Enter");
    app.wait_until("second reply arrives in new workspace", |a| reply_count(a) == 2);
}
