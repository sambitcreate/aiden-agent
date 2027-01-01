//! The first start after the switch from Electron, on a profile with the Local Storage a real
//! Electron left in it (made-up words, `aiden_testkit::electron_profile`).

use aiden_desktop::composer::drafts::DRAFTS_FILE;
use aiden_desktop::core::external_editors::PREFERRED_EDITOR_STORAGE_KEY;
use aiden_desktop::ui_state::RUST_UI_STATE_FILE;
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options, Profile};
use aiden_feature_terminal::TerminalPlacement;
use aiden_shell_core::sidebar::organize::{SidebarChatSort, SidebarView};
use aiden_testkit::electron_profile::ElectronProfile;

/// A profile only Electron has used: its chats, its Local Storage, nothing of this app's window.
fn as_electron_left_it(profile: &Profile) {
    let user_data = &profile.paths.user_data;
    for own in [DRAFTS_FILE, RUST_UI_STATE_FILE] {
        drop(std::fs::remove_file(user_data.join(own)));
    }
    let config = aiden_e2e::read_json(&user_data.join("config.json"));
    let workspace = config.get("workspaces").and_then(|all| all.as_array()?.first()?.get("id")).cloned();
    std::fs::create_dir_all(user_data.join("chats")).unwrap();
    for id in ["chat-a", "chat-unicode"] {
        let chat = aiden_json::json!({
            "id": id, "workspaceId": workspace.clone().unwrap(), "title": id, "createdAt": 1.0, "updatedAt": 1.0,
            "messages": [{ "id": format!("{id}-m1"), "role": "user", "content": "Hello", "createdAt": 1.0 }]
        });
        std::fs::write(user_data.join("chats").join(format!("{id}.json")), aiden_json::to_string(&chat)).unwrap();
    }
    ElectronProfile::recorded().write_to(user_data);
}

fn open_chat(app: &mut AppHarness, id: &str) {
    app.h.update(|s, tx| aiden_shell::host::SidebarHost::open_chat(s, id, tx));
    app.pump();
}

fn composer(app: &AppHarness) -> &str {
    &app.state().composer.edit.text
}

fn switched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Website"));
    app.finish_lm_studio_onboarding();
    app.relaunch_with(as_electron_left_it)
}

#[test]
fn words_typed_in_electron_wait_in_their_chats_once_and_electrons_files_stay_as_they_were() {
    let mut app = switched();
    open_chat(&mut app, "chat-unicode");
    assert_eq!(composer(&app), "Grüße, 漢字 and 🎉");
    open_chat(&mut app, "chat-a");
    assert!(composer(&app).starts_with("the latest wording\nline 0 of a long message\n"), "{}", composer(&app));

    // A message taller than the box goes on where the person clicks into it.
    let waited = composer(&app).to_owned();
    app.click_key(COMPOSER_INPUT_KEY);
    app.type_text("~");
    let edited = composer(&app);
    assert_eq!((edited.len(), edited.replacen('~', "", 1)), (waited.len() + 1, waited));

    // The person clears one of them here: Electron's copy does not come back.
    app.fill(COMPOSER_INPUT_KEY, "");
    let mut app = app.relaunch();
    let saved = aiden_e2e::read_json(&app.paths().user_data.join(DRAFTS_FILE));
    let ids: Vec<&String> = saved.as_object().unwrap().keys().filter(|id| !id.starts_with("host-studio")).collect();
    assert_eq!(ids, ["chat-unicode"], "only the words still unsent in a chat that is on this computer");
    open_chat(&mut app, "chat-a");
    assert_eq!(composer(&app), "");
    open_chat(&mut app, "chat-unicode");
    assert_eq!(composer(&app), "Grüße, 漢字 and 🎉");
    ElectronProfile::recorded().assert_untouched(&app.paths().user_data);
}

#[test]
fn view_choices_made_in_electron_are_there_and_later_ones_made_here_win() {
    let mut app = switched();
    let seen = |app: &AppHarness| {
        let s = app.state();
        (s.shell.split.width(), s.shell.split.state().collapsed, s.shell.view, s.terminal.placement)
    };
    assert_eq!(seen(&app), (322.0, true, SidebarView::Recent, TerminalPlacement::Side));
    let s = app.state();
    assert_eq!(s.shell.chat_sort, SidebarChatSort::Created);
    assert_eq!(s.shell.project_order, ["local:ws-notes", "local:ws-site"]);
    assert!(s.shell.expanded.contains("ws-notes"), "{:?}", s.shell.expanded);
    let saved = aiden_desktop::ui_state::load(s);
    assert_eq!(saved.get(PREFERRED_EDITOR_STORAGE_KEY).and_then(aiden_json::Value::as_str), Some("vscode"));

    app.h.update(|s, tx| {
        use aiden_shell_core::split::SplitEvent;
        aiden_shell::split::split_event(s, SplitEvent::SetCollapsed(false), tx);
        aiden_shell::split::split_event(s, SplitEvent::Commit(260.0), tx);
        aiden_desktop::terminal::move_to(s, TerminalPlacement::Bottom, tx);
    });
    app.pump();
    let app = app.relaunch();
    assert_eq!(seen(&app), (260.0, false, SidebarView::Recent, TerminalPlacement::Bottom));
    ElectronProfile::recorded().assert_untouched(&app.paths().user_data);
}

/// Electron's data can be damaged: the app starts with nothing taken over, and without a message
/// to a person who can't do anything about it.
#[test]
fn a_damaged_local_storage_does_not_stop_the_first_start() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Website"));
    app.finish_lm_studio_onboarding();
    let mut app = app.relaunch_with(|profile| {
        as_electron_left_it(profile);
        std::fs::write(profile.paths.user_data.join("Local Storage/leveldb/000003.ldb"), b"broken").unwrap();
    });
    open_chat(&mut app, "chat-a");
    assert_eq!(composer(&app), "");
    assert_eq!(app.state().shell.split.width(), aiden_shell_core::split::SIDEBAR_DEFAULT_WIDTH);
}
