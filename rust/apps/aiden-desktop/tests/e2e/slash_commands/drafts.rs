//! Unsent words survive a quit and a crash (`renderer/lib/composer-draft-store.ts`).

use std::path::PathBuf;

use aiden_desktop::composer::drafts::DRAFTS_FILE;
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options, read_optional_json};
use aiden_json::Value;
use aiden_shell_core::route::Route;

use super::{draft, started};

fn drafts_file(app: &AppHarness) -> PathBuf {
    app.paths().user_data.join(DRAFTS_FILE)
}

/// Opens the chat or page at `path`, as a link does.
pub(super) fn open(app: &mut AppHarness, path: &str) {
    let route = match path.strip_prefix("/chat/") {
        Some(chat_id) => Route::Chat { chat_id: chat_id.to_owned() },
        None if path == "/" => Route::Home,
        None => Route::NotFound { pathname: path.to_owned() },
    };
    app.with_app(|s| s.navigate(route));
    app.pump();
}

/// The words saved on disk for each chat.
fn saved(app: &AppHarness) -> Vec<String> {
    let drafts = read_optional_json(&drafts_file(app));
    drafts
        .as_ref()
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(_, draft)| draft.get("text").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

pub(super) fn write(app: &mut AppHarness, text: &str) {
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text(text);
    app.pump();
}

#[test]
fn a_chats_unsent_words_come_back_after_a_quit() {
    let mut app = started();
    let chat = app.state().open_chat_id().map(str::to_owned).expect("the chat is open");
    write(&mut app, "ask about trains");
    // Quitting does not wait for the pause that normally saves them.
    let mut app = app.relaunch();
    app.with_app(|s| s.navigate(aiden_shell_core::route::Route::Chat { chat_id: chat }));
    app.pump();
    assert_eq!(draft(&app), "ask about trains");
}

#[test]
fn words_saved_after_a_pause_survive_a_crash() {
    let mut app = started();
    let chat = app.state().open_chat_id().map(str::to_owned).expect("the chat is open");
    write(&mut app, "ask about ferries");
    assert!(saved(&app).is_empty(), "typing does not write to disk");
    app.advance_clock(400);
    app.wait_until("a pause saves the words", |a| saved(a) == ["ask about ferries"]);
    let mut app = app.relaunch_after_crash(|_| {});
    app.with_app(|s| s.navigate(aiden_shell_core::route::Route::Chat { chat_id: chat }));
    app.pump();
    assert_eq!(draft(&app), "ask about ferries");
}

#[test]
fn sending_or_clearing_takes_the_words_off_the_disk() {
    let mut app = started();
    write(&mut app, "first");
    app.advance_clock(400);
    app.wait_until("saved", |a| !saved(a).is_empty());
    app.press("Enter");
    app.wait_until("a sent message is no draft", |a| saved(a).is_empty());
}

#[test]
fn a_new_chats_words_come_back_too() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Draft Words"));
    app.finish_lm_studio_onboarding();
    write(&mut app, "plan the garden");
    let app = app.relaunch();
    assert_eq!(draft(&app), "plan the garden");
}

#[test]
fn a_deleted_chats_words_are_gone_after_a_relaunch() {
    let mut app = started();
    write(&mut app, "never mind");
    app.advance_clock(400);
    app.wait_until("saved", |a| !saved(a).is_empty());
    app.h.update(|s, tx| assert!(aiden_desktop::commands::run(s, aiden_keymap::CommandId::ChatDelete, tx)));
    app.pump();
    app.click_button("Delete");
    app.wait_until("the words leave the disk with the chat", |a| saved(a).is_empty());
    let app = app.relaunch();
    assert_eq!(draft(&app), "");
    assert!(saved(&app).is_empty());
}

/// Only this account reads the words, also where an earlier version left the file open to others.
#[cfg(unix)]
#[test]
fn others_on_this_computer_cannot_read_the_words() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut app = started();
    let file = drafts_file(&app);
    std::fs::write(&file, "{}").expect("write");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("open to others");
    write(&mut app, "ask about pay");
    app.advance_clock(400);
    app.wait_until("saved", |a| saved(a) == ["ask about pay"]);
    let mode = std::fs::metadata(&file).expect("the file").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// A new chat belongs to a workspace. A list of workspaces that cannot be read says nothing about
/// which ones are gone.
#[test]
fn a_new_chats_words_outlive_a_workspace_list_that_cannot_be_read() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Draft Words"));
    app.finish_lm_studio_onboarding();
    write(&mut app, "plan the garden");
    let config = app.paths().user_data.join("config.json");
    let mut readable = Vec::new();
    let app = app.relaunch_with(|_| {
        readable = std::fs::read(&config).expect("the workspaces");
        std::fs::write(&config, "{ broken").expect("break the file");
    });
    assert_eq!(saved(&app), ["plan the garden"]);
    let app = app.relaunch_with(|_| std::fs::write(&config, &readable).expect("repair the file"));
    assert_eq!(draft(&app), "plan the garden");
}

#[test]
fn a_new_chats_words_go_with_its_workspace() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Draft Words"));
    app.finish_lm_studio_onboarding();
    write(&mut app, "plan the garden");
    let file = drafts_file(&app);
    let mut app = app.relaunch_with(|_| {
        let gone = r#"{ "draft-1": { "text": "plan the garden", "workspaceId": "removed" } }"#;
        std::fs::write(&file, gone).expect("a draft of a workspace that is gone");
    });
    assert_eq!(draft(&app), "");
    app.wait_until("the words leave the disk", |a| saved(a).is_empty());
}

/// Words that could not be saved are tried again after a while.
#[test]
fn a_save_that_failed_is_tried_again() {
    let mut app = started();
    let file = drafts_file(&app);
    // No file can take the place of a folder.
    std::fs::create_dir(&file).expect("block the file");
    write(&mut app, "ask about boats");
    app.advance_clock(400);
    for _ in 0..20 {
        app.pump();
        aiden_e2e::pause(std::time::Duration::from_millis(5));
    }
    std::fs::remove_dir(&file).expect("unblock the file");
    for _ in 0..50 {
        app.advance_clock(1_000);
        aiden_e2e::pause(std::time::Duration::from_millis(5));
        if !saved(&app).is_empty() {
            break;
        }
    }
    assert_eq!(saved(&app), ["ask about boats"]);
}

/// Quitting tries once more, and does not wait for the next try's turn.
#[test]
fn quitting_saves_words_that_could_not_be_saved_before() {
    let mut app = started();
    let chat = app.state().open_chat_id().map(str::to_owned).expect("the chat is open");
    let file = drafts_file(&app);
    std::fs::create_dir(&file).expect("block the file");
    write(&mut app, "ask about canoes");
    app.advance_clock(400);
    for _ in 0..20 {
        app.pump();
        aiden_e2e::pause(std::time::Duration::from_millis(5));
    }
    std::fs::remove_dir(&file).expect("unblock the file");
    let mut app = app.relaunch();
    open(&mut app, &format!("/chat/{chat}"));
    assert_eq!(draft(&app), "ask about canoes");
}

/// Dictation may still change the words it shows, so they are not the person's until it ends.
#[test]
fn words_dictation_is_still_hearing_are_not_saved() {
    let mut app = started();
    let chat = app.state().open_chat_id().map(str::to_owned).expect("the chat is open");
    write(&mut app, "Fix the bug");
    app.advance_clock(400);
    app.wait_until("saved", |a| saved(a) == ["Fix the bug"]);
    app.with_app(|s| {
        s.composer_dictation.start_recording("Fix the bug", 11, 11, Some("composer-1".to_owned()));
        let shown = s.composer_dictation.apply_stream_text("composer-1", "on safari", "").expect("live words");
        s.composer.edit = rune::TextEdit::new(&shown);
    });
    assert_eq!(draft(&app), "Fix the bug on safari");
    app.advance_clock(2_000);
    for _ in 0..20 {
        app.pump();
        aiden_e2e::pause(std::time::Duration::from_millis(5));
    }
    assert_eq!(saved(&app), ["Fix the bug"]);
    // Another chat ends it (`resetKey: chatId`), and the words before it stay.
    open(&mut app, "/");
    assert_eq!(draft(&app), "");
    open(&mut app, &format!("/chat/{chat}"));
    assert_eq!(draft(&app), "Fix the bug");
    assert!(!app.state().composer_dictation.is_textbox_readonly());
}

/// `<Composer key={draftKey}>`: a chat on another computer keeps its own words, apart from its
/// computer's other chats and from every chat here.
#[test]
fn a_remote_chats_words_stay_with_that_chat() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = crate::peers_remote_chat::launch("Studio project");
    let mut mac_a = crate::peers_remote_chat::launch("Laptop project");
    let host = crate::peers_remote_chat::paired_chat(&mut mac_a, &mut mac_b);
    let chat = format!("/host/{host}/chat/{}", crate::peers_remote_chat::remote_chat_id(&mac_a));
    let elsewhere = [format!("/host/{host}/chat/another"), format!("/host/{host}/new"), "/".to_owned()];
    write(&mut mac_a, "ask about the release");
    for other in &elsewhere {
        open(&mut mac_a, other);
        assert_eq!(draft(&mac_a), "", "{other}");
        open(&mut mac_a, &chat);
        assert_eq!(draft(&mac_a), "ask about the release");
    }

    let mut mac_a = mac_a.relaunch();
    assert_eq!(draft(&mac_a), "", "the new chat here");
    for other in &elsewhere {
        open(&mut mac_a, other);
        assert_eq!(draft(&mac_a), "", "{other} after the relaunch");
    }
    open(&mut mac_a, &chat);
    assert_eq!(draft(&mac_a), "ask about the release");

    // Forgetting the computer forgets what was typed for its chats.
    open(&mut mac_a, "/");
    mac_a.wait_until("saved", |a| saved(a) == ["ask about the release"]);
    mac_a.with_app(|s| {
        use aiden_feature_settings::SettingsHost as _;
        s.peer_host_remove(&host).expect("the computer is forgotten");
    });
    mac_a.wait_until("the words leave the disk", |a| saved(a).is_empty());
    open(&mut mac_a, &chat);
    assert_eq!(draft(&mac_a), "");
}
