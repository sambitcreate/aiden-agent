//! port-of: renderer/components/attach-workspace-dialog.test.tsx
//!
//! The real dialog over the real chat service: each case checks where the chat, its files and its
//! canvas ended up on disk instead of which channel was called.

use std::path::{Path, PathBuf};

use aiden_design_canvas::canvas_store::SaveOptions;
use aiden_design_core::schema::{
    DesignCanvas, DesignCanvasLimits, DesignFrame, DesignFrameKind, DesignPage, empty_design_canvas,
};
use aiden_desktop::attach_workspace::{
    ATTACH_DIALOG_KEY, ATTACH_ERROR_KEY, ATTACH_FILTER_KEY, ATTACH_TRASH_KEY, attach_row_key,
    attachable_project_workspaces,
};
use aiden_desktop::workspaces::{chat_workspace_id, create_chat, create_no_workspace};
use aiden_e2e::{AppHarness, Options};
use aiden_json::{Value, json};

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Alpha").with_workspace("Beta"));
    app.finish_lm_studio_onboarding();
    app
}

fn named(app: &AppHarness, name: &str) -> String {
    app.state().workspaces.iter().find(|w| w.name == name).map(|w| w.id.clone()).expect("a workspace")
}

/// A saved chat in `workspace`, with the dialog open for it.
fn open_for(app: &mut AppHarness, workspace: &str) -> String {
    let workspace = workspace.to_owned();
    let chat = app.with_app(move |s| {
        let chat = create_chat(s, Some(&workspace), Some("Parser")).expect("a chat");
        s.reload_workspaces();
        s.reload_chats();
        chat.get("id").and_then(Value::as_str).expect("its id").to_owned()
    });
    let id = chat.clone();
    app.h.update(move |s, tx| {
        s.sync();
        aiden_desktop::attach_workspace::open(s, &id, tx);
    });
    app.pump();
    chat
}

/// A chat with no workspace: its hidden workspace and folder.
fn hidden(app: &mut AppHarness) -> (String, PathBuf) {
    app.with_app(|s| {
        let record = create_no_workspace(s).expect("a hidden folder");
        let string = |key: &str| record.get(key).and_then(Value::as_str).expect("a field").to_owned();
        (string("id"), PathBuf::from(string("folderPath")))
    })
}

/// What the dialog refused, if it did.
fn refusal(app: &AppHarness) -> Option<Vec<String>> {
    let line = app.h.by_key(ATTACH_ERROR_KEY)?;
    Some(app.within(&line.info.path, "text").iter().filter_map(|n| n.name().map(str::to_owned)).collect())
}

fn home_of(app: &AppHarness, chat: &str) -> Option<String> {
    chat_workspace_id(app.state(), chat)
}

fn save_canvas(app: &AppHarness, workspace: &str, doc: &DesignCanvas) {
    let store = app.state().services.design.canvas_store.clone();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    runtime.block_on(store.save(workspace, doc, 0, SaveOptions::default())).expect("the canvas is saved");
}

fn folder(app: &AppHarness, name: &str) -> PathBuf {
    let record = aiden_desktop::workspace_folder::workspace_record_value(app.state(), &named(app, name));
    record.and_then(|r| r.get("folderPath").and_then(Value::as_str).map(PathBuf::from)).expect("a folder")
}

/// ts: attachableProjectWorkspaces keeps only folder-backed project workspaces sorted by recency
#[test]
fn attachable_project_workspaces_keeps_only_folder_backed_project_workspaces_sorted_by_recency() {
    let record = |id: &str, name: &str, folder: Option<&str>, updated: i64| json!({ "id": id, "name": name, "folderPath": folder, "permission": "ask", "createdAt": 1, "updatedAt": updated });
    let mut no_workspace = record("default", "No workspace", Some("/tmp/nows"), 50);
    no_workspace.as_object_mut().unwrap().insert("noWorkspace", Value::Bool(true));
    let records = [
        no_workspace,
        record("assistant", "Assistant", Some("/tmp/asst"), 40),
        record("folderless", "Folderless", None, 30),
        record("ws-alpha", "Alpha", Some("/Users/me/alpha"), 20),
        record("ws-beta", "Beta", Some("/Users/me/beta"), 100),
    ];
    let ids: Vec<String> = attachable_project_workspaces(&records).into_iter().map(|ws| ws.id).collect();
    assert_eq!(ids, ["ws-beta", "ws-alpha"]);
}

/// ts: AttachWorkspaceDialog attaches immediately when scratch folder is empty
#[test]
fn attach_workspace_dialog_attaches_immediately_when_scratch_folder_is_empty() {
    let mut app = launched();
    let (home, _) = hidden(&mut app);
    let chat = open_for(&mut app, &home);
    let (alpha, beta) = (named(&app, "Alpha"), named(&app, "Beta"));
    assert!(app.h.by_key(&attach_row_key(&alpha)).is_some());
    app.fill(ATTACH_FILTER_KEY, "Beta");
    assert!(app.h.by_key(&attach_row_key(&alpha)).is_none(), "the filter leaves Alpha out");
    app.click_key(&attach_row_key(&beta));
    assert_eq!(refusal(&app), None);
    assert_eq!(home_of(&app, &chat), Some(beta));
    app.wait_until("the dialog closes", |a| a.h.by_key(ATTACH_DIALOG_KEY).is_none());
}

/// ts: AttachWorkspaceDialog shows scratch-file preflight and respects Trash vs Copy
#[test]
fn attach_workspace_dialog_shows_scratch_file_preflight_and_respects_trash_vs_copy() {
    let mut app = launched();
    let (home, scratch) = hidden(&mut app);
    std::fs::write(scratch.join("notes.md"), "a note").expect("a scratch file");
    let chat = open_for(&mut app, &home);
    let alpha = named(&app, "Alpha");
    app.click_key(&attach_row_key(&alpha));
    assert!(app.has_text("notes.md"), "the files are listed first");
    assert_eq!(home_of(&app, &chat), Some(home), "nothing has moved yet");

    app.click_key(ATTACH_TRASH_KEY);
    assert_eq!(refusal(&app), None);
    assert_eq!(home_of(&app, &chat), Some(alpha));
    let copied = |dir: &Path| walk(dir).iter().any(|path| path.ends_with("notes.md"));
    assert!(!copied(&folder(&app, "Alpha")), "the file was left behind");
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        }
        out.push(path);
    }
    out
}

/// ts: AttachWorkspaceDialog says so when the chat's canvas was too large to bring along
#[test]
fn attach_workspace_dialog_says_so_when_the_chats_canvas_was_too_large_to_bring_along() {
    let mut app = launched();
    let (home, _) = hidden(&mut app);
    let beta = named(&app, "Beta");
    let mut sketch = empty_design_canvas();
    let mut note = DesignFrame::new("idea", DesignFrameKind::Note, "idea", "page-1");
    (note.w, note.h, note.text) = (200.0, 120.0, Some("warmer".to_owned()));
    sketch.frames = vec![note];
    save_canvas(&app, &home, &sketch);
    // Beta's canvas has every page it may have, so the chat's page can't join it.
    let mut full = empty_design_canvas();
    full.pages = (0..DesignCanvasLimits::PAGES)
        .map(|i| DesignPage { id: format!("p{i}"), name: format!("Page {}", i + 1), named_for: None })
        .collect();
    save_canvas(&app, &beta, &full);

    let chat = open_for(&mut app, &home);
    app.click_key(&attach_row_key(&beta));
    assert_eq!(home_of(&app, &chat), Some(beta));
    app.wait_until("the toast", |a| a.has_text("The canvas was too large to bring along."));
}

/// ts: from a project workspace the dialog moves the chat: No workspace first, the current workspace left out, no file step
#[test]
fn from_a_project_workspace_the_dialog_moves_the_chat_no_workspace_first_the_current_left_out_no_file_step() {
    let mut app = launched();
    let alpha = named(&app, "Alpha");
    std::fs::write(folder(&app, "Alpha").join("kept.md"), "stays").expect("a project file");
    let chat = open_for(&mut app, &alpha);
    let dialog = app.h.by_key(ATTACH_DIALOG_KEY).expect("the dialog");
    assert_eq!(dialog.name(), Some("Move to workspace"));
    let list = app.within(&dialog.info.path, "list").into_iter().next().expect("the destinations");
    let rows = app.within(&list.info.path, "button");
    let names: Vec<&str> = rows.iter().filter_map(|row| row.name()).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names[0].starts_with("No workspace") && names[1].starts_with("Beta"), "{names:?}");

    app.click_starting("button", "No workspace A new");
    let moved = home_of(&app, &chat).expect("a workspace");
    assert_ne!(moved, alpha);
    assert!(app.state().workspaces.iter().any(|w| w.id == moved && w.no_workspace), "a hidden folder of its own");
    assert!(folder(&app, "Alpha").join("kept.md").exists(), "the project's files stay");
}

/// ts: AttachWorkspaceDialog blocks moving a chat while its workspace has a refused Design canvas, then allows move after discard
#[test]
fn attach_workspace_dialog_blocks_moving_a_chat_while_its_workspace_has_a_refused_design_canvas() {
    let mut app = launched();
    let (alpha, beta) = (named(&app, "Alpha"), named(&app, "Beta"));
    let chat = open_for(&mut app, &alpha);
    let refused = app.state().services.design.refused_workspaces.clone();
    // What an invalid save leaves behind for the window that holds the edits.
    refused.mark("main", &alpha);
    app.click_key(&attach_row_key(&beta));
    assert_eq!(home_of(&app, &chat), Some(alpha.clone()), "the move is blocked");
    assert!(app.h.by_key(ATTACH_ERROR_KEY).is_some());
    assert!(app.has_text_containing("Resolve or discard the unsaved Design canvas error"));

    refused.clear("main", &alpha);
    app.click_key(&attach_row_key(&beta));
    assert_eq!(home_of(&app, &chat), Some(beta), "the move goes through once the refusal is resolved");
}
