//! One rule for a file with unsaved edits (`navigationBlockedReason`, main
//! renderer/components/root-view.tsx and chat-sidebar.tsx): while its editor can be on screen, every
//! way out of the chat waits and says so there; nothing that happens beside the person takes the
//! edit along, and quitting names each file.

use aiden_desktop::app::{AppEvent, UiEvent};
use aiden_desktop::command_palette::PaletteMode;
use aiden_desktop::environment_ui::{FILE_EDITOR_KEY, FILE_SAVE_KEY, TOOLS_SURFACE_KEY};
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options};
use aiden_json::json;
use aiden_shell_core::route::Route;
use aiden_ui::Pal;
use aiden_ui::pal::Tone;

use super::files::{WORKSPACE, editor_text, folder, launch, open, open_files, select};
use crate::managed_worktree::setup_hooks::{git, launch_with_repository, save_setup_hook, worktree_on};
use crate::remote_schedules::{get, launch_and_pair, mutate, text};

const HELD: &str = "Save or discard the open file's edits first";
const CLOSE_DIALOG: &str = "images-close-dialog";

/// `notes.md` of the first workspace with an unsaved edit in the editor.
fn editing(options: Options) -> AppHarness {
    let mut app = launch(options, |dir| std::fs::write(dir.join("notes.md"), "first\n").expect("notes"));
    open(&mut app, "notes.md");
    app.fill(FILE_EDITOR_KEY, "edited\n");
    app
}

fn two_workspaces() -> Options {
    Options::default().with_workspace(WORKSPACE).with_workspace("Second")
}

/// The person tried to go somewhere: the notice shows, with the editor and its Save beside it.
#[track_caller]
fn stays(app: &mut AppHarness, from: &Route, way: &str) {
    app.pump();
    app.pump();
    let toasts = app.state().live_toasts();
    assert!(toasts.iter().any(|toast| toast.contains(HELD)), "{way} says why: {toasts:?}");
    assert_eq!(app.state().route(), from, "{way} goes nowhere");
    assert_eq!(editor_text(app), "edited\n", "{way} keeps the edit");
    let save = app.h.by_key(FILE_SAVE_KEY).unwrap_or_else(|| panic!("{way} leaves Save on screen"));
    assert!(app.hittable(&save), "{way} leaves Save in reach");
    app.wait_for_toasts_to_clear();
}

fn quit_from_the_menu(app: &mut AppHarness) {
    app.h.update(|s, tx| assert!(aiden_desktop::menu::popup_pick(s, "role:quit", tx)));
    app.pump();
}

fn click_primary(app: &mut AppHarness, name: &str) {
    let nav = app.role("navigation", "Primary").expect("the primary navigation");
    let buttons = app.within(&nav.info.path, "button");
    let button = buttons.into_iter().find(|node| node.name() == Some(name)).expect(name);
    app.h.click_node(&button);
    app.pump();
}

#[test]
fn no_view_opens_over_an_unsaved_file() {
    let options = Options::default().with_workspace(WORKSPACE);
    let mut app = editing(options.with_env("AIDEN_EXPERIMENTAL_CREATE_IMAGES", "1"));
    let here = app.state().route().clone();
    for view in ["Scheduled", "Bots", "Images"] {
        click_primary(&mut app, view);
        stays(&mut app, &here, view);
    }
    app.press("mod+n");
    stays(&mut app, &here, "New chat");
    app.press("mod+,");
    stays(&mut app, &here, "Settings");
    app.h.update(|s, tx| aiden_shell::host::SidebarHost::navigate(s, "/profile", tx));
    stays(&mut app, &here, "Profile");

    // Files is closed: the notice brings the editor back, so that Save is there.
    app.h.update(|s, _| s.environment_ui.tools_open = false);
    app.pump();
    app.wait_until("Files to close", |a| a.h.by_key(FILE_SAVE_KEY).is_none_or(|save| !a.hittable(&save)));
    click_primary(&mut app, "Scheduled");
    app.wait_until("the editor again", |a| a.h.by_key(FILE_SAVE_KEY).is_some_and(|save| a.hittable(&save)));
    stays(&mut app, &here, "Scheduled with Files closed");

    app.click_key(FILE_SAVE_KEY);
    app.wait_until("the save", |a| !a.state().environment_ui.file_dirty);
    click_primary(&mut app, "Scheduled");
    app.wait_until("Scheduled", |a| *a.state().route() != here);
}

/// A slash command that leaves the chat waits as well: the composer says why and keeps the words.
#[test]
fn a_slash_command_that_leaves_the_chat_waits_too() {
    let mut app = editing(Options::default().with_workspace(WORKSPACE));
    let here = app.state().route().clone();
    for command in ["/settings", "/providers", "/new"] {
        // Files is closed: the refusal brings the editor back, so that Save is there.
        app.h.update(|s, _| s.environment_ui.tools_open = false);
        app.pump();
        app.wait_until("Files to close", |a| a.h.by_key(FILE_SAVE_KEY).is_none_or(|save| !a.hittable(&save)));
        app.fill(COMPOSER_INPUT_KEY, command);
        app.press("Enter");
        app.wait_until("the editor again", |a| a.h.by_key(FILE_SAVE_KEY).is_some_and(|save| a.hittable(&save)));
        assert!(app.has_text_containing(HELD), "{command} says why");
        assert_eq!(app.state().route(), &here, "{command} goes nowhere");
        assert_eq!(app.state().composer.edit.text, command, "the words stay");
        assert_eq!(editor_text(&app), "edited\n", "{command} keeps the edit");
    }
}

/// Something other than the person (a deep link's target, a turn's own chat) can show another view:
/// the edit waits in its chat, and the way back is open.
#[test]
fn a_view_without_the_editor_never_holds_the_person() {
    let mut app = editing(Options::default().with_workspace(WORKSPACE));
    let here = app.state().route().clone();
    app.h.update(|s, _| s.navigate(Route::parse("/scheduled")));
    app.pump();
    assert_ne!(*app.state().route(), here);
    assert!(!app.is_disabled("button", "Settings"), "nothing here asks for a save the person can't make");
    app.click_button("Go back");
    app.wait_until("the chat again", |a| *a.state().route() == here);
    assert!(!app.state().live_toasts().iter().any(|toast| toast.contains(HELD)));
    assert_eq!(editor_text(&app), "edited\n");
    assert!(app.state().environment_ui.file_dirty);
    app.click_button("Go forward");
    stays(&mut app, &here, "Forward");
}

#[test]
fn the_palette_and_the_workspace_picker_wait_too() {
    let mut app = editing(two_workspaces());
    let here = app.state().route().clone();
    let workspace = app.state().composer_snap.active_workspace_id.clone();
    let count = app.state().workspaces.len();
    let (other, new) = (app.root().join("another-project"), app.root().join("not-there-yet"));
    std::fs::create_dir_all(&other).expect("folder");
    let palette = |app: &mut AppHarness, mode: PaletteMode, query: &str, option: &str| {
        app.h.update(|s, tx| aiden_desktop::command_palette::open(s, mode, tx));
        app.wait_until("the palette", |a| a.h.by_key("command-palette-input").is_some());
        app.type_text(query);
        app.click_starting("option", option);
    };

    palette(&mut app, PaletteMode::Root, "New chat", "New chat");
    stays(&mut app, &here, "New chat in the palette");
    palette(&mut app, PaletteMode::Workspaces, "Second", "Second");
    stays(&mut app, &here, "a workspace in the palette");
    palette(&mut app, PaletteMode::Workspaces, &other.display().to_string(), "Open ");
    stays(&mut app, &here, "a folder in the palette");
    palette(&mut app, PaletteMode::Workspaces, &new.display().to_string(), "Create folder ");
    stays(&mut app, &here, "a new folder in the palette");
    assert!(!new.exists());
    assert_eq!(app.state().workspaces.len(), count, "the folder is not a workspace");

    app.click_key(aiden_feature_composer::PICKER_TRIGGER_KEY);
    app.click_starting("option", "Second");
    stays(&mut app, &here, "the workspace picker");
    assert_eq!(app.state().composer_snap.active_workspace_id, workspace);
}

/// `confirmProtectedAction` before a quit (main/index.ts): the question names the file and, as it is
/// not in the workspace on screen, where it waits.
#[test]
fn quitting_names_an_unsaved_file_that_waits_in_another_workspace() {
    let mut app = editing(two_workspaces());
    select(&mut app, "Second");
    assert!(!app.state().environment_ui.file_dirty, "nothing is unsaved here");

    let quit = |app: &mut AppHarness| {
        quit_from_the_menu(app);
        app.wait_until("the question", |a| a.role("alertdialog", "Discard unsaved edits?").is_some());
        assert!(app.has_text_containing(&format!("“notes.md” in “{WORKSPACE}”")), "{}", app.h.tree());
        assert!(!app.state().services.quit.is_committed());
    };
    quit(&mut app);
    app.click_button("Keep Editing");
    app.wait_until("the question to close", |a| a.h.by_key(CLOSE_DIALOG).is_none());
    assert!(!app.state().services.quit.is_committed());
    assert_eq!(app.state().environment_ui.unsaved_file_in(&folder(&app, WORKSPACE)), Some("notes.md"));

    quit(&mut app);
    app.click_button("Discard Edits and Close");
    app.wait_until("the quit", |a| a.state().services.quit.is_committed());
}

/// Aiden can go on without its window. "Discard" let go of every file then, so no later quit asks,
/// and a paired phone may remove the workspace.
#[test]
fn edits_discarded_with_the_window_are_gone_in_every_workspace() {
    let mut app = editing(two_workspaces().with_platform(aiden_core::Platform::MacOs));
    let (first, second) = (folder(&app, WORKSPACE), folder(&app, "Second"));
    std::fs::create_dir_all(&second).expect("folder");
    std::fs::write(second.join("plan.md"), "second\n").expect("plan");
    select(&mut app, "Second");
    open(&mut app, "plan.md");
    app.fill(FILE_EDITOR_KEY, "edited too\n");
    app.pump();
    assert_eq!(app.state().unsaved_files().len(), 2);

    app.h.update(|s, tx| assert_eq!(s.handle_close_request(tx), rune::CloseResponse::Defer));
    app.wait_until("the question", |a| a.role("alertdialog", "Discard unsaved edits?").is_some());
    app.click_button("Discard Edits and Close");
    app.wait_until("the window to close", |a| a.state().shell_cores.window.destroyed);
    assert!(!app.state().services.quit.is_committed(), "Aiden goes on without its window");
    assert!(app.state().unsaved_files().is_empty(), "{:?}", app.state().unsaved_files());
    assert_eq!(editor_text(&app), "second\n");
    for folder in [&first, &second] {
        assert_eq!(app.state().workspace_changes.unsaved.file_in(folder), None);
    }

    app.state().services.ui.send(UiEvent::App(AppEvent::QuitRequested));
    app.wait_until("the quit", |a| a.state().services.quit.is_committed());
}

/// `color={saveError ? "red" : dirty ? "secondary" : "tertiary"}` (files-panel.tsx:774-791).
#[test]
fn the_editors_status_stands_out_when_there_is_something_to_do() {
    let mut app = editing(Options::default().with_workspace(WORKSPACE));
    let pal = Pal::new(&app.state().applied);
    // The colour glides to its new value.
    let shows = |app: &mut AppHarness, what: &str, ink: rune::Color| {
        app.wait_until(what, |a| {
            let status = a.h.by_key("environment-file-status").expect("the status");
            status.info.text.as_deref() == Some(what) && status.info.text_color == Some(ink)
        });
    };
    shows(&mut app, "Edited", pal.text2);
    let notes = app.workspace_dir().join("notes.md");
    std::fs::remove_file(&notes).expect("remove");
    std::fs::create_dir(&notes).expect("a folder in its place");
    app.click_key(FILE_SAVE_KEY);
    app.wait_until("the refusal", |a| a.state().environment_ui.file_save_error.is_some());
    shows(&mut app, "Save failed", pal.status(Tone::Red).ink);
    std::fs::remove_dir(&notes).expect("remove");
    std::fs::write(&notes, "first\n").expect("the file again");
    app.fill(FILE_EDITOR_KEY, "edited again\n");
    app.click_key(FILE_SAVE_KEY);
    app.wait_until("the save", |a| !a.state().environment_ui.file_dirty);
    shows(&mut app, "Saved", pal.text3);
}

/// A phone has nobody at this computer to ask, so its removal waits for the edit.
#[test]
fn a_phone_cannot_remove_a_workspace_with_an_unsaved_file() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair();
    app.resize((1600.0, 900.0));
    let second = app.root().join("second");
    std::fs::create_dir_all(&second).expect("folder");
    let record = json!({
        "id": "second-workspace", "name": "Second", "folderPath": second.to_string_lossy().as_ref(),
        "permission": "ask", "createdAt": 1, "updatedAt": 1,
    });
    app.h.update(move |s, _| {
        s.services.stores.save_workspace(&record, None).expect("save the second workspace");
        s.reload_workspaces();
        s.sync();
    });
    std::fs::write(app.workspace_dir().join("notes.md"), "first\n").expect("notes");
    open_files(&mut app);
    open(&mut app, "notes.md");
    app.fill(FILE_EDITOR_KEY, "edited\n");
    select(&mut app, "Second");

    let first = aiden_e2e::E2E_WORKSPACE_ID;
    let remove = || {
        let (status, listed) = get(port, "/workspaces", &credential);
        assert_eq!(status, 200, "{listed:?}");
        let listed = listed.get("workspaces").and_then(aiden_json::Value::as_array).cloned().unwrap_or_default();
        let found = listed.iter().find(|workspace| text(workspace, "id") == first).expect("listed");
        mutate(port, "DELETE", &format!("/workspaces/{first}"), &credential, None, Some(text(found, "revision")))
    };
    let (status, refused) = remove();
    assert_eq!(status, 409, "{refused:?}");
    let refused = aiden_json::to_string(&refused);
    assert!(refused.contains("Save or discard the unsaved edits to notes.md on the computer first."), "{refused}");
    app.pump();
    select(&mut app, WORKSPACE);
    assert_eq!(editor_text(&app), "edited\n", "the workspace and its edit are still there");

    app.click_key(FILE_SAVE_KEY);
    app.wait_until("the save", |a| !a.state().environment_ui.file_dirty);
    select(&mut app, "Second");
    let (status, removed) = remove();
    assert_eq!(status, 204, "{removed:?}");
    app.wait_until("the workspace to go", |a| !a.state().workspaces.iter().any(|w| w.id == first));
}

/// A workspace that went another way (another program changed the profile) can't be reached any
/// more: the person hears which edit went with it, and quitting does not ask about it.
#[test]
fn an_edit_whose_workspace_is_gone_is_named_and_forgotten() {
    let mut app = editing(two_workspaces());
    select(&mut app, "Second");
    app.h.update(|s, _| {
        s.services.stores.remove_workspace(aiden_e2e::E2E_WORKSPACE_ID).expect("remove");
        s.reload_workspaces();
    });
    app.pump();
    let toasts = app.state().live_toasts();
    assert!(
        toasts.iter().any(|toast| toast.contains("The unsaved edit to notes.md went with its workspace")),
        "{toasts:?}"
    );
    assert!(app.state().unsaved_files().is_empty());
    quit_from_the_menu(&mut app);
    app.wait_until("the quit", |a| a.state().services.quit.is_committed());
}

/// The panel floats over the chat in a narrow window: a click on its blank space stays on it.
#[test]
fn a_click_on_the_floating_panel_does_not_reach_the_chat_under_it() {
    let mut app = launch(Options::default().with_workspace(WORKSPACE), |dir| {
        std::fs::write(dir.join("notes.md"), "first\n").expect("notes");
    });
    app.resize((1280.0, 800.0));
    app.pump();
    app.click_key("files-search-input");
    // The panel and the composer glide to their places in the narrower window.
    app.h.settle();
    assert!(!in_composer(&app));
    let rect = |app: &AppHarness, key: &str| app.h.by_key(key).unwrap_or_else(|| panic!("{key}")).info.rect;
    let (panel, composer) = (rect(&app, TOOLS_SURFACE_KEY), rect(&app, aiden_feature_composer::COMPOSER_INPUT_KEY));
    let (left, right) = (panel[0].max(composer[0]), (panel[0] + panel[2]).min(composer[0] + composer[2]));
    let y = composer[1] + composer[3] / 2.0;
    assert!(right - left > 20.0 && y < panel[1] + panel[3], "the panel lies over the composer: {panel:?} {composer:?}");
    app.h.press_at((left + right) / 2.0, y);
    app.pump();
    assert!(!in_composer(&app), "the click went through the panel");
}

fn in_composer(app: &AppHarness) -> bool {
    app.h.focused().is_some_and(|key| key.ends_with(aiden_feature_composer::COMPOSER_INPUT_KEY))
}

/// A new worktree opens once the person's setup hooks are done. The open file takes no edit until
/// then, so there is none that opening the worktree could take along.
#[test]
fn a_file_takes_no_edit_while_a_new_worktree_is_set_up() {
    let mut app = launch_with_repository("ask");
    app.resize((1600.0, 900.0));
    std::fs::write(app.workspace_dir().join("notes.md"), "first\n").expect("notes");
    git(app.workspace_dir(), &["add", "."]);
    git(app.workspace_dir(), &["commit", "-q", "-m", "Notes"]);
    open_files(&mut app);
    open(&mut app, "notes.md");
    let go = app.root().join("go");
    save_setup_hook(&app, &format!("while [ ! -e '{}' ]; do sleep 0.05; done", go.display()), false);

    app.h.update(|s, _| {
        s.create_worktree_from_branch("feature/later", |_| ());
        s.sync();
    });
    app.pump();
    app.fill(FILE_EDITOR_KEY, "edited\n");
    assert!(app.state().environment_ui.git_busy, "the hook still ran while the person typed");
    assert_eq!(editor_text(&app), "first\n");
    assert!(!app.state().environment_ui.file_dirty);
    std::fs::write(&go, "").expect("let the hook end");
    app.wait_until("the worktree opens", |a| {
        let id = worktree_on(a, "feature/later").map(|(id, _)| id);
        id.is_some() && a.state().composer_snap.active_workspace_id == id
    });
}
