//! port-of: renderer/lib/no-workspace-send.test.ts
//!
//! The TS cases drive an injected API; here the real app owns the profile, its workspaces and its
//! drafts, so each case runs on a real profile folder.

use std::collections::HashMap;

use aiden_core::{EnvSnapshot, Platform};
use aiden_desktop::App;
use aiden_desktop::launch::{bootstrap, launch_env, test_profile};
use aiden_desktop::workspaces::{
    add_folder, create_chat, create_no_workspace, group_workspace_id, no_workspace_home,
    prepare_no_workspace_for_draft_mutation,
};
use aiden_feature_composer::WorkspaceEntry;
use aiden_feature_composer::format::new_chat_workspace_choices;
use aiden_shared::chat_row_state::ChatRowState;
use aiden_shell_core::inbox::view::{InboxLocalChat, InboxWorkspace, local_inbox_entries};

/// The app over an empty profile in `root`, with its `default` Chats home.
fn app(root: &std::path::Path) -> App {
    let paths = test_profile(root);
    bootstrap(&paths).expect("bootstrap the profile");
    App::new(paths, launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0)))
}

fn id_of(record: &aiden_json::Value) -> String {
    record.get("id").and_then(aiden_json::Value::as_str).expect("a workspace id").to_owned()
}

fn new_hidden(app: &mut App) -> String {
    let id = id_of(&create_no_workspace(app).expect("a hidden folder"));
    app.reload_workspaces();
    id
}

fn record(id: &str, created_at: i64) -> WorkspaceEntry {
    WorkspaceEntry::new(id, id, created_at)
}

fn hidden(id: &str, created_at: i64) -> WorkspaceEntry {
    WorkspaceEntry { no_workspace: true, name: "No workspace".to_owned(), ..record(id, created_at) }
}

/// ts: a No workspace draft keeps an unused hidden folder and never makes another
#[test]
fn a_no_workspace_draft_keeps_an_unused_hidden_folder_and_never_makes_another() {
    let root = tempfile::tempdir().expect("profile");
    let mut app = app(root.path());
    let unused = new_hidden(&mut app);
    let before = app.workspaces.len();
    assert_eq!(prepare_no_workspace_for_draft_mutation(&mut app, &unused), Ok(unused));
    app.reload_workspaces();
    assert_eq!(app.workspaces.len(), before);
}

/// ts: a draft in a hidden folder that already holds a chat is saved in a fresh folder
#[test]
fn a_draft_in_a_hidden_folder_that_already_holds_a_chat_is_saved_in_a_fresh_folder() {
    let root = tempfile::tempdir().expect("profile");
    let mut app = app(root.path());
    create_chat(&mut app, Some("default"), Some("older chat")).expect("the older chat");
    let first = prepare_no_workspace_for_draft_mutation(&mut app, "default").expect("a fresh folder");
    let second = prepare_no_workspace_for_draft_mutation(&mut app, "default").expect("another fresh folder");
    assert_ne!(first, "default");
    assert_ne!(second, "default");
    assert_ne!(first, second, "every send gets its own");
    for id in [first, second] {
        assert!(app.workspaces.iter().any(|w| w.id == id && w.no_workspace), "{id} is a hidden workspace");
    }
}

/// ts: the Chats group is represented by the default home, else the oldest hidden record
#[test]
fn the_chats_group_is_represented_by_the_default_home_else_the_oldest_hidden_record() {
    let home = |workspaces: &[WorkspaceEntry]| no_workspace_home(workspaces).map(|w| w.id.clone());
    let project = record("project", 1);
    assert_eq!(home(std::slice::from_ref(&project)), None);
    assert_eq!(home(&[project.clone(), hidden("b", 9), hidden("a", 5)]).as_deref(), Some("a"));
    assert_eq!(home(&[hidden("a", 5), hidden("default", 7)]).as_deref(), Some("default"));
    let choices = new_chat_workspace_choices(&[project, hidden("a", 5)], &[], None);
    assert_eq!(choices.iter().map(|c| c.workspace.id.as_str()).collect::<Vec<_>>(), ["project"]);
}

/// ts: indexed group resolution preserves pass-through and first-match duplicate-id rules
#[test]
fn indexed_group_resolution_preserves_pass_through_and_first_match_duplicate_id_rules() {
    let only_projects = [record("project-a", 1), record("project-b", 2)];
    for id in ["project-a", "project-b", "unregistered"] {
        assert_eq!(group_workspace_id(id, &only_projects), id);
    }
    let with_duplicates = [
        record("project", 1),
        hidden("hidden-home", 2),
        hidden("hidden-other", 5),
        record("dup-project-first", 6),
        hidden("dup-project-first", 7),
        hidden("dup-hidden-first", 8),
        record("dup-hidden-first", 9),
    ];
    for (id, group) in [
        ("project", "project"),
        ("hidden-home", "hidden-home"),
        ("hidden-other", "hidden-home"),
        ("dup-project-first", "dup-project-first"),
        ("dup-hidden-first", "hidden-home"),
        ("missing", "missing"),
    ] {
        assert_eq!(group_workspace_id(id, &with_duplicates), group, "{id}");
    }
}

/// ts: localInboxEntries and indexed draft grouping match linear scans with O(N + W) workspace id reads
///
/// Rust records have no observable reads, so the cost is the index the Inbox builds once; what is
/// checked here is that it agrees with a linear scan over every branch of 5,000 x 5,000 rows.
#[test]
fn local_inbox_entries_and_indexed_draft_grouping_match_linear_scans_with_o_n_w_workspace_id_reads() {
    const COUNT: usize = 5_000;
    let mut workspaces = vec![record("project-0", 1), record("project-1", 2), record("dup-id", 3), hidden("dup-id", 4)];
    workspaces.extend((0..COUNT - 4).map(|index| hidden(&format!("hidden-{index}"), index as i64 + 10)));
    let inbox_workspaces: Vec<InboxWorkspace> = workspaces
        .iter()
        .map(|w| InboxWorkspace { id: w.id.clone(), name: w.name.clone(), no_workspace: w.no_workspace })
        .collect();
    let workspace_of = |index: usize| match index {
        0 => Some("assistant".to_owned()),
        1 => None,
        2 => Some("default".to_owned()),
        3 => Some("project-0".to_owned()),
        4 => Some("removed-workspace".to_owned()),
        5 => Some("dup-id".to_owned()),
        _ if index.is_multiple_of(50) => Some(format!("project-{}", index % 2)),
        _ => Some(format!("hidden-{}", index % (COUNT - 4))),
    };
    let chats: Vec<InboxLocalChat> = (0..COUNT)
        .map(|index| InboxLocalChat {
            id: format!("chat-{index}"),
            title: format!("chat-{index}"),
            workspace_id: workspace_of(index),
            bot_id: (index == 3).then(|| "bot-1".to_owned()),
            has_feature_owner: false,
            created_at: 1_000.0 + index as f64,
            updated_at: 2_000.0 + index as f64,
            last_assistant_at: None,
            last_assistant_message_id: None,
            last_assistant_failed: false,
        })
        .collect();
    let entries = local_inbox_entries(
        Some("darwin"),
        &chats,
        &inbox_workspaces,
        None,
        |_| ChatRowState::Idle,
        |_| false,
        &HashMap::new(),
        |_| None,
    );
    let linear = |index: usize| -> Option<String> {
        let id = workspace_of(index);
        let found = id.as_deref().and_then(|id| workspaces.iter().find(|w| w.id == id));
        match (found, id.as_deref()) {
            _ if index == 3 => None,
            (Some(w), _) if w.no_workspace => Some("Chats".to_owned()),
            (Some(w), _) => Some(w.name.clone()),
            (None, Some("removed-workspace")) => None,
            (None, Some("assistant")) => Some("Assistant".to_owned()),
            (None, _) => Some("Scheduled".to_owned()),
        }
    };
    let expected: Vec<(String, String)> =
        (0..COUNT).filter_map(|index| Some((format!("chat-{index}"), linear(index)?))).collect();
    let actual: Vec<(String, String)> = entries.into_iter().map(|entry| (entry.title, entry.project)).collect();
    assert_eq!(actual.len(), COUNT - 2, "only the Bot chat and removed-workspace chat are excluded");
    assert!(actual == expected, "the Inbox's index agrees with a linear scan");

    for index in 0..25 {
        let (id, group) = match index {
            0 => ("project-0".to_owned(), "project-0"),
            1 => ("dup-id".to_owned(), "dup-id"),
            2 => ("unregistered-ws".to_owned(), "unregistered-ws"),
            // The Chats home is the oldest hidden record.
            _ => (format!("hidden-{}", COUNT - 5 - index), "dup-id"),
        };
        assert_eq!(group_workspace_id(&id, &workspaces), group, "{id}");
    }
}

/// ts: deleting a No workspace chat moves drafts aimed at its released folder to the Chats home
#[test]
fn deleting_a_no_workspace_chat_moves_drafts_aimed_at_its_released_folder_to_the_chats_home() {
    let root = tempfile::tempdir().expect("profile");
    let mut app = app(root.path());
    let project = root.path().join("project");
    std::fs::create_dir(&project).expect("project folder");
    let project = add_folder(&mut app, &project).expect("project workspace");
    let released = new_hidden(&mut app);
    let chat = create_chat(&mut app, Some(&released), Some("to delete")).expect("its chat");
    let chat_id = chat.get("id").and_then(aiden_json::Value::as_str).expect("chat id").to_owned();

    // Three drafts: one in the project, one being saved in the hidden folder, and the open one.
    let project_draft = leave_draft(&mut app, &project);
    let saving = leave_draft(&mut app, &released);
    app.shell_cores.drafts.begin_send(&saving).expect("the draft is being saved");
    app.new_chat(Some(&released));
    let stranded = app.draft_id.clone();

    let count = app.workspaces.len();
    let service = app.chat_application();
    service.remove(&chat_id, &Default::default()).expect("delete the chat");
    aiden_desktop::workspaces::after_chat_deleted(&mut app, Some(&released));

    assert!(!app.workspaces.iter().any(|w| w.id == released), "the folder went with its chat");
    assert_eq!(app.workspaces.len(), count - 1, "nothing new was made");
    assert_eq!(app.composer_snap.active_workspace_id.as_deref(), Some("default"));
    assert_eq!(draft_workspace(&app, &stranded), "default");
    assert_eq!(draft_workspace(&app, &project_draft), project, "other drafts stay put");
    assert_eq!(draft_workspace(&app, &saving), released, "a saving draft stays put");
}

/// ts: a stranded draft gets a new hidden folder when no Chats home is left
#[test]
fn a_stranded_draft_gets_a_new_hidden_folder_when_no_chats_home_is_left() {
    let root = tempfile::tempdir().expect("profile");
    let mut app = app(root.path());
    let released = new_hidden(&mut app);
    app.new_chat(Some(&released));
    for id in ["default", released.as_str()] {
        app.services.stores.remove_workspace(id).expect("remove the record");
    }
    app.reload_workspaces();
    aiden_desktop::workspaces::rehome_stranded_drafts(&mut app);

    let home = app.composer_snap.active_workspace_id.clone().expect("the draft has a folder");
    assert!(home != released && home != "default", "{home}");
    assert!(app.workspaces.iter().any(|w| w.id == home && w.no_workspace), "a new hidden folder");
}

/// ts: releasing a folder no draft uses makes nothing new
#[test]
fn releasing_a_folder_no_draft_uses_makes_nothing_new() {
    let root = tempfile::tempdir().expect("profile");
    let mut app = app(root.path());
    let project = root.path().join("project");
    std::fs::create_dir(&project).expect("project folder");
    let project = add_folder(&mut app, &project).expect("project workspace");
    let released = new_hidden(&mut app);
    app.new_chat(Some(&project));
    for id in ["default", released.as_str()] {
        app.services.stores.remove_workspace(id).expect("remove the record");
    }
    app.reload_workspaces();
    aiden_desktop::workspaces::rehome_stranded_drafts(&mut app);
    app.reload_workspaces();

    assert_eq!(app.composer_snap.active_workspace_id.as_deref(), Some(project.as_str()));
    assert!(!app.workspaces.iter().any(|w| w.no_workspace), "no hidden folder was made");
}

/// Leaves a draft with unsent text in `workspace`, then opens a new one.
fn leave_draft(app: &mut App, workspace: &str) -> String {
    app.new_chat(Some(workspace));
    let id = app.draft_id.clone();
    app.composer.edit = rune::TextEdit::new("unsent");
    app.sync();
    app.new_chat(None);
    app.composer.edit = rune::TextEdit::new("");
    id
}

fn draft_workspace(app: &App, id: &str) -> String {
    app.shell_cores.drafts.get(id).map(|draft| draft.chat.workspace_id.clone()).unwrap_or_default()
}
