//! "Attach to workspace" / "Move to workspace" (`attach-workspace-dialog.tsx`): moves a chat in
//! place. A No workspace or temporary chat attaches to a project workspace, with a step for the files
//! in its temporary folder when there are any. A project chat moves to another workspace or to No
//! workspace; its files stay where they are.

use std::path::PathBuf;

use aiden_chats::application::{
    AttachFileAction, AttachOptions, AttachTarget, ChatMutationOptions, InspectAttachFilesResult,
};
use aiden_config::workspaces::ASSISTANT_WORKSPACE_ID;
use aiden_icons::lucide;
use aiden_json::Value;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{Focus, input};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer,
};
use aiden_ui::components::text::{Ink, Step, styled};
use aiden_ui::pal::Tone;
use aiden_ui::toast::ToastKind;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, FileDialogOptions, TextEdit, Tx, col, icon, row, text};

use crate::app::App;
use crate::hosts::kit;
use crate::workspaces::NO_WORKSPACE_NAME;

/// What the dialog's keys start with.
const ATTACH_KEY: &str = "main-chat-attach";
/// The dialog's key.
pub const ATTACH_DIALOG_KEY: &str = "main-chat-attach-dialog";
/// The filter field's key.
pub const ATTACH_FILTER_KEY: &str = "main-chat-attach-filter";
/// The No workspace row's key.
pub const ATTACH_NO_WORKSPACE_KEY: &str = "main-chat-attach-no-workspace";
/// "Open folder…"'s key.
pub const ATTACH_OPEN_FOLDER_KEY: &str = "main-chat-attach-open-folder";
/// "Leave behind (Trash)"'s key.
pub const ATTACH_TRASH_KEY: &str = "main-chat-attach-trash";
/// The refusal's key.
pub const ATTACH_ERROR_KEY: &str = "main-chat-attach-error";

/// The key of a workspace's row.
pub fn attach_row_key(workspace_id: &str) -> String {
    format!("{ATTACH_KEY}-ws-{workspace_id}")
}

/// A project workspace a chat can go to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachableWorkspace {
    /// Workspace id.
    pub id: String,
    /// Workspace name.
    pub name: String,
    /// Its folder.
    pub folder: String,
}

/// `attachableProjectWorkspaces`: the workspace records with a folder of their own project, the most
/// recently changed first.
pub fn attachable_project_workspaces(records: &[Value]) -> Vec<AttachableWorkspace> {
    let mut found: Vec<(f64, AttachableWorkspace)> = records
        .iter()
        .filter(|record| record.get("noWorkspace").and_then(Value::as_bool) != Some(true))
        .filter_map(|record| {
            let string = |key: &str| record.get(key).and_then(Value::as_str);
            let id = string("id").filter(|id| *id != ASSISTANT_WORKSPACE_ID)?;
            let folder = string("folderPath").filter(|folder| !folder.is_empty())?;
            let updated_at = record.get("updatedAt").and_then(Value::as_f64).unwrap_or_default();
            let name = string("name").unwrap_or("Workspace").to_owned();
            Some((updated_at, AttachableWorkspace { id: id.to_owned(), name, folder: folder.to_owned() }))
        })
        .collect();
    found.sort_by(|left, right| right.0.total_cmp(&left.0));
    found.into_iter().map(|(_, workspace)| workspace).collect()
}

/// `formatBytes`.
fn format_bytes(bytes: u64) -> String {
    let bytes_f = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes_f / 1024.0)
    } else {
        format!("{:.1} MB", bytes_f / (1024.0 * 1024.0))
    }
}

/// The open dialog, or nothing.
#[derive(Default)]
pub struct AttachWorkspaceState {
    /// The chat the dialog is open for.
    pub chat_id: Option<String>,
    query: TextEdit,
    query_focused: bool,
    error: Option<String>,
    preflight: Option<(AttachableWorkspace, InspectAttachFilesResult)>,
}

fn records(s: &App) -> Vec<Value> {
    let local = s.services.stores.local.load().unwrap_or(Value::Null);
    local.get("workspaces").and_then(Value::as_array).cloned().unwrap_or_default()
}

/// The chat's workspace id, and whether it is a project workspace (the dialog moves, not attaches).
fn source(s: &App, chat_id: &str) -> (Option<String>, bool) {
    let id = crate::workspaces::chat_workspace_id(s, chat_id);
    let moving = id.as_ref().is_some_and(|id| s.workspaces.iter().any(|w| w.id == *id && !w.no_workspace));
    (id, moving)
}

/// `attachWorkspaceBlockedReason`: why this chat can't change workspace now.
pub fn blocked_reason(s: &App, chat_id: &str) -> Option<String> {
    if s.services.admission.requires_append_reconciliation(crate::app::DOCUMENT_ID) {
        return Some("Reload Aiden before moving this chat.".to_owned());
    }
    if s.open_chat_id() == Some(chat_id) {
        if s.open_chat_busy() {
            return Some("Finish or stop the current response before moving this chat.".to_owned());
        }
        if s.environment_ui.file_dirty {
            return Some("Save or discard the open file's edits before moving this chat.".to_owned());
        }
    }
    let refused = source(s, chat_id).0.is_some_and(|id| s.services.design.refused_workspaces.has(&id));
    refused.then(|| aiden_chats::application::design::REFUSED_DESIGN_MOVE_ERROR.to_owned())
}

/// `chat.moveToWorkspace`: whether the chat is one a person can move, and can be moved now. The
/// chat list names no chat of a Bot or of another feature, and the Assistant's stay where they are.
pub fn can_move(s: &App, chat_id: &str) -> bool {
    let listed = s.sidebar.chats.iter().find(|chat| chat.id == chat_id && !chat.draft && chat.remote.is_none());
    let known = listed.is_some_and(|chat| {
        chat.workspace_id != ASSISTANT_WORKSPACE_ID && s.workspaces.iter().any(|w| w.id == chat.workspace_id)
    });
    known && blocked_reason(s, chat_id).is_none()
}

/// Opens the dialog for `chat_id`.
pub fn open(s: &mut App, chat_id: &str, tx: &mut Tx) {
    s.attach_workspace = AttachWorkspaceState { chat_id: Some(chat_id.to_owned()), ..AttachWorkspaceState::default() };
    tx.focus(ATTACH_FILTER_KEY, false);
}

fn close(s: &mut App) {
    s.attach_workspace = AttachWorkspaceState::default();
}

fn refuse(s: &mut App, message: &str) {
    s.attach_workspace.error = Some(message.to_owned());
    s.toast_error_now(message, None);
}

/// `pickWorkspace`: a chat with files in its temporary folder first asks what to do with them.
fn pick(s: &mut App, target: AttachableWorkspace) {
    let Some(chat_id) = s.attach_workspace.chat_id.clone() else { return };
    if source(s, &chat_id).1 {
        return commit(s, Some(&target), None);
    }
    s.attach_workspace.error = None;
    if let Some(reason) = blocked_reason(s, &chat_id) {
        return refuse(s, &reason);
    }
    match s.chat_application().inspect_attach_files(&chat_id) {
        Ok(files) if files.has_files => s.attach_workspace.preflight = Some((target, files)),
        Ok(_) => commit(s, Some(&target), None),
        Err(message) => refuse(s, &message),
    }
}

/// `commitAttach`: `None` is No workspace.
fn commit(s: &mut App, target: Option<&AttachableWorkspace>, file_action: Option<AttachFileAction>) {
    let Some(chat_id) = s.attach_workspace.chat_id.clone() else { return };
    let (owned_target, owned_chat) = (target.cloned(), chat_id.clone());
    if crate::turns::post_turn::run_after_drain(s, &chat_id, move |app| {
        commit_after_drain(app, &owned_chat, owned_target.as_ref(), file_action);
    }) {
        return;
    }
    commit_after_drain(s, &chat_id, target, file_action);
}

fn commit_after_drain(
    s: &mut App,
    chat_id: &str,
    target: Option<&AttachableWorkspace>,
    file_action: Option<AttachFileAction>,
) {
    if s.attach_workspace.chat_id.as_deref() != Some(chat_id) {
        return;
    }
    s.attach_workspace.error = None;
    if let Some(reason) = blocked_reason(s, chat_id) {
        return refuse(s, &reason);
    }
    // `beginFollowThroughMove(chatId)`.
    if let Err(message) = s.follow_through_allows_move(chat_id) {
        return refuse(s, &message);
    }
    let moved = source(s, chat_id).1;
    let destination = target.map_or(AttachTarget::NoWorkspace, |target| AttachTarget::Workspace(target.id.clone()));
    let options = AttachOptions {
        mutation: ChatMutationOptions { reject_feature_owned: true, ..ChatMutationOptions::default() },
        file_action,
        owner: None,
    };
    let result = match s.chat_application().attach_to_workspace(chat_id, &destination, &options) {
        Ok(result) => result,
        Err(message) => return refuse(s, &message),
    };
    close(s);
    // The workspace list must hold a new hidden record before the chat names it.
    s.reload_workspaces();
    s.reload_chats();
    if s.open_chat_id() == Some(chat_id) {
        s.composer_snap.active_workspace_id = result.chat.get("workspaceId").and_then(Value::as_str).map(str::to_owned);
        crate::workspace_folder::refresh_for_open_chat(s);
    }
    s.sync();
    s.refresh_workspace_git_probe();
    let copied = match result.copied_paths.len() {
        0 => String::new(),
        1 => " (1 file copied)".to_owned(),
        count => format!(" ({count} files copied)"),
    };
    let name = target.map_or(NO_WORKSPACE_NAME, |target| target.name.as_str());
    let verb = if moved { "Moved" } else { "Attached" };
    s.toast_now(ToastKind::Success, &format!("{verb} to {name}{copied}"), None);
    if result.canvas_carried == Some(false) {
        s.toast_now(ToastKind::Info, "The canvas was too large to bring along.", None);
    }
}

/// `openFolderAndAttach`.
fn open_folder(s: &mut App, tx: &mut Tx) {
    let Some(chat_id) = s.attach_workspace.chat_id.clone() else { return };
    s.attach_workspace.error = None;
    if let Some(reason) = blocked_reason(s, &chat_id) {
        return refuse(s, &reason);
    }
    let options = FileDialogOptions { title: "Open folder as workspace".to_owned(), ..FileDialogOptions::default() };
    tx.open_folder(options, move |s: &mut App, answer, _| {
        if s.attach_workspace.chat_id.as_deref() != Some(chat_id.as_str()) {
            return;
        }
        match answer {
            Ok(Some(folder)) => attach_folder(s, folder),
            Ok(None) => {}
            Err(_) => refuse(s, "Could not open folder."),
        }
    });
}

fn attach_folder(s: &mut App, folder: PathBuf) {
    let id = match crate::workspaces::add_folder(s, &folder) {
        Ok(id) => id,
        Err(message) => return refuse(s, &message),
    };
    s.reload_workspaces();
    if let Some(target) = attachable_project_workspaces(&records(s)).into_iter().find(|target| target.id == id) {
        pick(s, target);
    }
}

fn error_line(key: String, message: &str, p: &Pal, t: &Type) -> El {
    let red = p.status(Tone::Red);
    col()
        .key(key)
        .role("alert")
        .w_full()
        .radius(RADII.control)
        .fill(red.surface)
        .px(12.0)
        .py(8.0)
        .child(text(message.to_owned()).font(t.small).color(red.ink).wrap())
}

/// One destination: an icon, its name, and where it is.
fn destination<S: 'static>(
    key: &str,
    glyph: &'static rune::Icon,
    name: &str,
    detail: &str,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let content =
        row().w_full().items_center().gap(10.0).child(icon(glyph, 16.0).color(p.toolbar_icon).a11y_hidden()).child(
            col()
                .items_start()
                .grow(1.0)
                .min_w(0.0)
                .child(text(name.to_owned()).font(t.strong).color(p.text).nowrap().truncate())
                .child(text(detail.to_owned()).font(t.mini).color(p.text3).nowrap().truncate()),
        );
    Button::new(key, name)
        .variant(Variant::Transparent)
        .aria_label(format!("{name} {detail}"))
        .content(content)
        .padding(10.0)
        .on_press(on_press)
        .build(p, t)
        .w_full()
        .h(48.0)
}

/// The dialog while open.
pub fn view(s: &App) -> Option<El> {
    let state = &s.attach_workspace;
    let chat_id = state.chat_id.as_deref()?;
    match &state.preflight {
        Some((target, files)) => Some(files_step(s, target, files)),
        None => Some(destination_step(s, chat_id)),
    }
}

fn open_state() -> DialogState {
    let mut state = DialogState::new();
    state.open = true;
    state
}

fn destination_step(s: &App, chat_id: &str) -> El {
    let (source_id, moving) = source(s, chat_id);
    let targets =
        attachable_project_workspaces(&records(s)).into_iter().filter(|w| Some(&w.id) != source_id.as_ref()).collect();
    destination_dialog(
        Destinations {
            key: ATTACH_KEY,
            targets,
            query: &s.attach_workspace.query,
            query_mut: |s: &mut App| &mut s.attach_workspace.query,
            query_focus: Focus {
                focused: s.attach_workspace.query_focused,
                set: |s: &mut App, on| s.attach_workspace.query_focused = on,
            },
            error: s.attach_workspace.error.as_deref(),
            pick: |s, target| pick(s, target),
            no_workspace: moving.then_some((|s| commit(s, None, None)) as fn(&mut App)),
            open_folder,
            close,
            viewport: s.viewport(),
        },
        &kit(s),
    )
}

/// The dialog that asks for a destination, for the main window and for Quick Chat.
pub(crate) struct Destinations<'a, S> {
    /// Its controls' keys start with this; the dialog's own ends in `-dialog`.
    pub key: &'a str,
    /// The project workspaces offered.
    pub targets: Vec<AttachableWorkspace>,
    pub query: &'a TextEdit,
    pub query_mut: fn(&mut S) -> &mut TextEdit,
    pub query_focus: Focus<S>,
    pub error: Option<&'a str>,
    pub pick: fn(&mut S, AttachableWorkspace),
    /// Moves a project chat to No workspace; the dialog then says "Move", not "Attach".
    pub no_workspace: Option<fn(&mut S)>,
    pub open_folder: fn(&mut S, &mut Tx),
    pub close: fn(&mut S),
    pub viewport: (f32, f32),
}

/// Draws [`Destinations`].
pub(crate) fn destination_dialog<S: 'static>(ask: Destinations<'_, S>, (p, t, m): &(Pal, Type, Motion)) -> El {
    let key = ask.key;
    let query = ask.query.text.trim().to_lowercase();
    let targets = ask.targets;
    let candidates: Vec<AttachableWorkspace> = targets
        .into_iter()
        .filter(|w| w.name.to_lowercase().contains(&query) || w.folder.to_lowercase().contains(&query))
        .collect();
    let moving = ask.no_workspace.is_some();
    let mut list = col().role("list").w_full().gap(2.0);
    let no_workspace = ask.no_workspace.filter(|_| NO_WORKSPACE_NAME.to_lowercase().contains(&query));
    let empty = candidates.is_empty() && no_workspace.is_none();
    if let Some(leave) = no_workspace {
        list = list.child(destination(
            &format!("{key}-no-workspace"),
            &lucide::MESSAGE_CIRCLE,
            NO_WORKSPACE_NAME,
            "A new, empty folder of its own",
            move |s: &mut S, _| leave(s),
            p,
            t,
        ));
    }
    for target in candidates {
        let (row, name, folder) = (format!("{key}-ws-{}", target.id), target.name.clone(), target.folder.clone());
        let pick = ask.pick;
        let press = move |s: &mut S, _: &mut Tx| pick(s, target.clone());
        list = list.child(destination(&row, &lucide::FOLDER, &name, &folder, press, p, t));
    }
    if empty {
        let message = if moving {
            "No matching workspaces. Open a folder below to move this chat there."
        } else {
            "No matching workspaces. Open a folder below to attach this chat."
        };
        list = list.child(text(message).font(t.small).color(p.text2).wrap().px(12.0).py(16.0));
    }
    let filter = input(
        &format!("{key}-filter"),
        "Filter workspaces",
        ask.query,
        ask.query_mut,
        "Filter workspaces…",
        (false, false),
        ask.query_focus,
        p,
        t,
    );
    let well = col()
        .w_full()
        .max_h(224.0)
        .scroll(rune::ScrollSpec::default())
        .radius(RADII.card)
        .fill(p.well)
        .padding(6.0)
        .child(list);
    let mut body = col().w_full().gap(10.0).child(filter).child(well);
    if let Some(error) = ask.error {
        body = body.child(error_line(format!("{key}-error"), error, p, t));
    }
    body = body.child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(8.0)
            .pt(4.0)
            .child(
                Button::new(format!("{key}-open-folder"), "Open folder…")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .icon(&lucide::FOLDER_OPEN)
                    .reduced(m.reduced)
                    .on_press(ask.open_folder)
                    .build(p, t),
            )
            .child(row().items_center().gap(4.0).child(icon(&lucide::FOLDER_PLUS, 14.0).color(p.text3)).child(styled(
                "History stays intact",
                Step::Mini,
                Ink::Tertiary,
                p,
                t,
            ))),
    );
    let state = open_state();
    let close = ask.close;
    let footer = dialog_footer(
        DialogActions::<S> {
            key,
            cancel_label: Some("Cancel"),
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(move |s: &mut S, _| close(s)),
            on_confirm: Box::new(|_: &mut S, _| {}),
        },
        &state,
        p,
        t,
    );
    let (title, description) = if moving {
        (
            "Move to workspace",
            "Move this conversation to another workspace. Future replies work in that folder; files stay where they are.",
        )
    } else {
        (
            "Attach to workspace",
            "Move this conversation into a project workspace so future replies work directly in that folder.",
        )
    };
    dialog(
        DialogFrame {
            key: &format!("{key}-dialog"),
            title,
            description: Some(description),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: ask.viewport,
        },
        &state,
        body,
        Some(footer),
        move |s: &mut S, _| close(s),
        m,
        p,
        t,
    )
}

fn files_step(s: &App, target: &AttachableWorkspace, files: &InspectAttachFilesResult) -> El {
    files_dialog(
        FilesQuestion {
            key: ATTACH_KEY,
            target,
            files,
            error: s.attach_workspace.error.as_deref(),
            commit: |s: &mut App, target, action| commit(s, Some(target), Some(action)),
            back: |s| {
                s.attach_workspace.preflight = None;
                s.attach_workspace.error = None;
            },
            close,
            viewport: s.viewport(),
        },
        &kit(s),
    )
}

/// The step that asks what to do with the files in a chat's temporary folder.
pub(crate) struct FilesQuestion<'a, S> {
    /// As [`Destinations::key`].
    pub key: &'a str,
    pub target: &'a AttachableWorkspace,
    pub files: &'a InspectAttachFilesResult,
    pub error: Option<&'a str>,
    pub commit: fn(&mut S, &AttachableWorkspace, AttachFileAction),
    pub back: fn(&mut S),
    pub close: fn(&mut S),
    pub viewport: (f32, f32),
}

/// Draws [`FilesQuestion`].
pub(crate) fn files_dialog<S: 'static>(ask: FilesQuestion<'_, S>, (p, t, m): &(Pal, Type, Motion)) -> El {
    let (key, target, files) = (ask.key, ask.target, ask.files);
    let mut list = col()
        .w_full()
        .max_h(176.0)
        .scroll(rune::ScrollSpec::default())
        .radius(RADII.card)
        .fill(p.well)
        .padding(10.0)
        .gap(6.0);
    for entry in &files.entries {
        list = list.child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(text(entry.relative_path.clone()).font(t.code).color(p.text).nowrap().truncate().min_w(0.0))
                .child(text(format_bytes(entry.size_bytes)).font(t.code).color(p.text3)),
        );
    }
    if files.truncated {
        let shown = format!("Showing first {} files ({} total).", files.entries.len(), format_bytes(files.total_bytes));
        list = list.child(styled(shown, Step::Mini, Ink::Tertiary, p, t));
    }
    let mut body = col().w_full().gap(12.0).child(list);
    if let Some(error) = ask.error {
        body = body.child(error_line(format!("{key}-error"), error, p, t));
    }
    let (left_behind, commit) = (target.clone(), ask.commit);
    body = body.child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(8.0)
            .child(
                text("Or leave these files in Trash and attach only the conversation.")
                    .font(t.mini)
                    .color(p.text3)
                    .wrap()
                    .min_w(0.0)
                    .shrink(),
            )
            .child(
                Button::new(format!("{key}-trash"), "Leave behind (Trash)")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .reduced(m.reduced)
                    .on_press(move |s: &mut S, _| commit(s, &left_behind, AttachFileAction::Trash))
                    .build(p, t)
                    .autofocus(),
            ),
    );
    let state = open_state();
    let copied = target.clone();
    let (back, close) = (ask.back, ask.close);
    let footer = dialog_footer(
        DialogActions::<S> {
            key: &format!("{key}-files"),
            cancel_label: Some("Back"),
            confirm_label: Some("Copy into workspace"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(move |s: &mut S, _| back(s)),
            on_confirm: Box::new(move |s: &mut S, _| commit(s, &copied, AttachFileAction::Copy)),
        },
        &state,
        p,
        t,
    );
    dialog(
        DialogFrame {
            key: &format!("{key}-dialog"),
            title: &format!("Attach to {}", target.name),
            description: Some(
                "This chat created files in its temporary folder. Choose what to do with them before attaching.",
            ),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: ask.viewport,
        },
        &state,
        body,
        Some(footer),
        move |s: &mut S, _| close(s),
        m,
        p,
        t,
    )
}
