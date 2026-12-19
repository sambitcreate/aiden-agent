//! `WorkspacePicker` (D26): "Choose a workspace" with the recent workspaces, All workspaces,
//! typed path inspection/creation, Open folder…, Clone repository…, Scratch chat and No workspace.

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{PopupMotion, popup_motion};
use aiden_ui::{Motion, Pal, Type};
use rune::{
    Align, El, FileDialogOptions, FileDialogResult, HasPopup, Key, KeyEvent, LiveRegion, ScrollSpec, Side, TextEdit,
    Tx, col, el, icon, row, text, text_input,
};

use super::{shadows, sr_only};
use crate::format::{WorkspaceMenuList, format_relative_time, new_chat_workspace_choices, workspace_menu_list};
use crate::{
    COMPOSER_INPUT_KEY, ComposerHost, ComposerSnapshot, PickerMode, WorkspaceCloneOutcome, WorkspaceClonePreview,
    WorkspaceCloneProgress, WorkspaceCloneRequest, WorkspacePathInspection,
};

/// The trigger's key.
pub const PICKER_TRIGGER_KEY: &str = "workspace-picker-trigger";
/// Clone view URL input key.
pub const CLONE_URL_KEY: &str = "workspace-clone-url";
/// Clone view Destination input key.
pub const CLONE_DEST_KEY: &str = "workspace-clone-destination";
const CLONE_URL_ERROR_KEY: &str = "workspace-clone-url-error";
const MENU_KEY: &str = "workspace-menu";
const SEARCH_KEY: &str = "workspace-search";
const BLOCKED_KEY: &str = "workspace-picker-blocked";

/// One row the list offers, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Choice {
    TypedFolder { query: String, create: bool },
    ExistingPathWorkspace(String),
    Workspace(String),
    AllWorkspaces,
    OpenFolder,
    CloneRepository,
    Scratch,
    NoWorkspace,
}

fn looks_like_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed == "~"
        || trimmed.starts_with("~/")
        || trimmed.starts_with('/')
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || (trimmed.len() >= 3
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':'
            && matches!(trimmed.as_bytes()[2], b'\\' | b'/'))
}

fn no_workspace_active(snap: &ComposerSnapshot) -> bool {
    snap.active_workspace_id.as_deref().is_some_and(|id| snap.workspaces.iter().any(|w| w.id == id && w.no_workspace))
}

fn menu_list<H: ComposerHost>(h: &H) -> WorkspaceMenuList {
    let snap = h.snapshot();
    let picker = &h.composer().picker;
    let choices = new_chat_workspace_choices(&snap.workspaces, &snap.activity, snap.active_workspace_id.as_deref());
    workspace_menu_list(&choices, &picker.query.text, picker.expanded)
}

fn choices_of<H: ComposerHost>(h: &H, list: &WorkspaceMenuList) -> Vec<Choice> {
    let picker = &h.composer().picker;
    let clone_supported = h.supports_workspace_clone();
    let mut out = Vec::new();
    if looks_like_path(&picker.query.text)
        && let Some(insp) = &picker.path_inspection
    {
        match insp {
            WorkspacePathInspection::Folder { .. } => {
                out.push(Choice::TypedFolder { query: picker.query.text.trim().to_owned(), create: false });
            }
            WorkspacePathInspection::Creatable { .. } => {
                out.push(Choice::TypedFolder { query: picker.query.text.trim().to_owned(), create: true });
            }
            WorkspacePathInspection::ExistingWorkspace { workspace_id, .. } => {
                out.push(Choice::ExistingPathWorkspace(workspace_id.clone()));
            }
            WorkspacePathInspection::Invalid { .. } => {}
        }
    }
    out.extend(list.rows.iter().map(|r| Choice::Workspace(r.workspace.id.clone())));
    if list.all_count > 0 {
        out.push(Choice::AllWorkspaces);
    }
    out.push(Choice::OpenFolder);
    if clone_supported {
        out.push(Choice::CloneRepository);
    }
    out.extend([Choice::Scratch, Choice::NoWorkspace]);
    out
}

/// Dispatches any pending typed-path inspection or clone URL preview when the input changed.
pub fn sync_picker_queries<H: ComposerHost>(h: &mut H) {
    if !h.composer().picker.open {
        return;
    }
    match h.composer().picker.mode {
        PickerMode::List => {
            let query = h.composer().picker.query.text.clone();
            if query != h.composer().picker.inspected_query {
                let picker = &mut h.composer_mut().picker;
                picker.inspected_query = query.clone();
                picker.inspect_seq = picker.inspect_seq.wrapping_add(1);
                let seq = picker.inspect_seq;
                picker.path_inspection = None;
                if looks_like_path(&query) {
                    let rel = h.snapshot().active_workspace_id.clone();
                    if let Some(result) = h.inspect_workspace_path(query.trim(), rel.as_deref()) {
                        deliver_path_inspection(h, seq, result);
                    }
                }
            }
        }
        PickerMode::Clone => {
            let url = h.composer().picker.clone_url.text.clone();
            if url != h.composer().picker.clone_preview_url {
                let picker = &mut h.composer_mut().picker;
                picker.clone_preview_url = url.clone();
                picker.clone_preview = None;
                picker.clone_error = None;
                if !url.trim().is_empty()
                    && let Some(preview) = h.preview_workspace_clone(url.trim())
                {
                    let picker = &mut h.composer_mut().picker;
                    if let WorkspaceClonePreview::Ok { destination, .. } = &preview
                        && !picker.clone_destination_edited
                    {
                        picker.clone_destination = TextEdit::new(destination);
                    }
                    picker.clone_preview = Some(preview);
                }
            }
        }
    }
}

/// Delivers an asynchronous typed-path inspection answer. Answers for an older sequence are ignored.
pub fn deliver_path_inspection<H: ComposerHost>(h: &mut H, seq: u64, result: WorkspacePathInspection) {
    let picker = &mut h.composer_mut().picker;
    if picker.inspect_seq != seq {
        return;
    }
    picker.path_inspection = Some(result);
    picker.highlighted = 0;
}

/// Delivers a clone progress update; updates for other clone ids are ignored.
pub fn deliver_clone_progress<H: ComposerHost>(h: &mut H, progress: WorkspaceCloneProgress) {
    let picker = &mut h.composer_mut().picker;
    if picker.clone_id.as_deref() != Some(progress.clone_id.as_str()) {
        return;
    }
    picker.clone_progress = Some((progress.phase, progress.percent));
}

/// Delivers the final outcome of a clone operation.
pub fn deliver_clone_outcome<H: ComposerHost>(h: &mut H, clone_id: &str, outcome: WorkspaceCloneOutcome, tx: &mut Tx) {
    if let WorkspaceCloneOutcome::Ok { ref workspace, .. } = outcome {
        h.register_cloned_workspace(workspace.clone());
    }
    if h.composer().picker.clone_id.as_deref() != Some(clone_id) {
        return;
    }
    {
        let picker = &mut h.composer_mut().picker;
        picker.clone_id = None;
        picker.clone_progress = None;
    }
    match outcome {
        WorkspaceCloneOutcome::Ok { workspace, .. } => {
            h.composer_mut().picker.clone_selecting = true;
            h.composer_mut().picker.clone_error = None;
            if h.select_cloned_workspace(&workspace.id) {
                finish_clone_selection(h, tx);
            }
        }
        WorkspaceCloneOutcome::Err { reason, .. } => {
            h.composer_mut().picker.clone_error = Some(reason);
        }
    }
}

/// Finishes moving the draft after a deferred clone selection resolves.
pub fn finish_clone_selection<H: ComposerHost>(h: &mut H, tx: &mut Tx) {
    h.composer_mut().picker.clone_selecting = false;
    close_picker(h, tx);
}

/// Opens the picker in `List` mode (the trigger, the headline's workspace name, or the palette).
pub fn open_picker<H: ComposerHost>(h: &mut H, tx: &mut Tx) {
    open_picker_in_mode(h, PickerMode::List, tx);
}

/// Opens the picker in the requested mode (`List` or `Clone`). A blocked or busy draft stays closed.
pub fn open_picker_in_mode<H: ComposerHost>(h: &mut H, mode: PickerMode, tx: &mut Tx) {
    let snap = h.snapshot();
    if snap.workspace_blocked_reason.is_some() || snap.workspace_busy_reason.is_some() {
        return;
    }
    let mode = if mode == PickerMode::Clone && !h.supports_workspace_clone() { PickerMode::List } else { mode };
    let picker = &mut h.composer_mut().picker;
    picker.open = true;
    picker.mode = mode;
    picker.expanded = false;
    picker.highlighted = 0;
    picker.query = TextEdit::new("");
    picker.inspected_query.clear();
    picker.path_inspection = None;
    picker.clone_url = TextEdit::new("");
    picker.clone_destination = TextEdit::new("");
    picker.clone_destination_edited = false;
    picker.clone_preview_url.clear();
    picker.clone_preview = None;
    picker.clone_id = None;
    picker.clone_progress = None;
    picker.clone_error = None;
    picker.clone_selecting = false;
    match mode {
        PickerMode::List => tx.focus(SEARCH_KEY, false),
        PickerMode::Clone => tx.focus(CLONE_URL_KEY, false),
    }
}

/// Closes the picker (cancelling any in-flight clone) and returns focus to the message box.
pub fn close_picker<H: ComposerHost>(h: &mut H, tx: &mut Tx) {
    let active_clone = h.composer_mut().picker.clone_id.take();
    if let Some(id) = active_clone {
        h.cancel_workspace_clone(&id);
    }
    let picker = &mut h.composer_mut().picker;
    picker.open = false;
    picker.clone_progress = None;
    picker.clone_selecting = false;
    tx.focus(COMPOSER_INPUT_KEY, false);
}

fn enter_clone_mode<H: ComposerHost>(h: &mut H, tx: &mut Tx) {
    let picker = &mut h.composer_mut().picker;
    picker.mode = PickerMode::Clone;
    picker.clone_url = TextEdit::new("");
    picker.clone_destination = TextEdit::new("");
    picker.clone_destination_edited = false;
    picker.clone_preview_url.clear();
    picker.clone_preview = None;
    picker.clone_id = None;
    picker.clone_progress = None;
    picker.clone_error = None;
    picker.clone_selecting = false;
    tx.focus(CLONE_URL_KEY, false);
}

fn start_clone<H: ComposerHost>(h: &mut H, tx: &mut Tx) {
    let picker = &mut h.composer_mut().picker;
    if picker.clone_id.is_some() || picker.clone_selecting {
        return;
    }
    let url = picker.clone_url.text.trim().to_owned();
    if url.is_empty() {
        return;
    }
    picker.clone_seq = picker.clone_seq.wrapping_add(1);
    let clone_id = format!("clone-{}", picker.clone_seq);
    let destination = if picker.clone_destination_edited {
        let d = picker.clone_destination.text.trim().to_owned();
        (!d.is_empty()).then_some(d)
    } else {
        None
    };
    picker.clone_id = Some(clone_id.clone());
    picker.clone_progress = None;
    picker.clone_error = None;
    tx.focus("workspace-clone-cancel", false);
    let request = WorkspaceCloneRequest { clone_id: clone_id.clone(), url, destination };
    if let Some(outcome) = h.start_workspace_clone(request) {
        deliver_clone_outcome(h, &clone_id, outcome, tx);
    }
}

fn cancel_active_clone<H: ComposerHost>(h: &mut H) -> bool {
    let active = h.composer_mut().picker.clone_id.take();
    if let Some(id) = active {
        h.composer_mut().picker.clone_progress = None;
        h.cancel_workspace_clone(&id);
        true
    } else {
        false
    }
}

fn handle_clone_escape<H: ComposerHost>(h: &mut H, tx: &mut Tx) -> bool {
    if h.composer().picker.clone_selecting {
        return true;
    }
    if cancel_active_clone(h) {
        tx.focus("workspace-clone-view", false);
        return true;
    }
    h.composer_mut().picker.mode = PickerMode::List;
    tx.focus(SEARCH_KEY, false);
    true
}

fn choose<H: ComposerHost + 'static>(h: &mut H, choice: Choice, tx: &mut Tx) {
    if h.snapshot().workspace_busy_reason.is_some() {
        return;
    }
    match choice {
        Choice::TypedFolder { query, create } => {
            let rel = h.snapshot().active_workspace_id.clone();
            match h.open_workspace_path(&query, create, rel.as_deref()) {
                Ok(ws) => {
                    close_picker(h, tx);
                    h.select_workspace(&ws.id);
                    super::shell::sync_design_chip_workspace(h);
                }
                Err(reason) => {
                    h.composer_mut().picker.path_inspection =
                        Some(WorkspacePathInspection::Invalid { code: "open-failed".to_owned(), reason });
                }
            }
        }
        Choice::ExistingPathWorkspace(id) | Choice::Workspace(id) => {
            let current = h.snapshot().active_workspace_id.as_deref() == Some(id.as_str());
            close_picker(h, tx);
            if !current {
                h.select_workspace(&id);
                super::shell::sync_design_chip_workspace(h);
            }
        }
        Choice::AllWorkspaces => {
            let picker = &mut h.composer_mut().picker;
            picker.expanded = true;
            picker.highlighted = 0;
        }
        Choice::OpenFolder => {
            close_picker(h, tx);
            tx.open_folder::<H>(
                FileDialogOptions { title: "Open folder".to_owned(), ..FileDialogOptions::default() },
                |h: &mut H, result: FileDialogResult, _tx: &mut Tx| {
                    if let Ok(Some(path)) = result {
                        h.open_folder(path);
                        super::shell::sync_design_chip_workspace(h);
                    }
                },
            );
        }
        Choice::CloneRepository => {
            enter_clone_mode(h, tx);
        }
        Choice::Scratch => {
            close_picker(h, tx);
            h.create_scratch_workspace();
            super::shell::sync_design_chip_workspace(h);
        }
        Choice::NoWorkspace => {
            let current = no_workspace_active(h.snapshot());
            close_picker(h, tx);
            if !current {
                h.choose_no_workspace();
                super::shell::sync_design_chip_workspace(h);
            }
        }
    }
}

fn search_key<H: ComposerHost + 'static>(h: &mut H, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let choices = choices_of(h, &menu_list(h));
    let picker = &mut h.composer_mut().picker;
    let last = choices.len().saturating_sub(1);
    match ev.key {
        Key::Down => {
            picker.highlighted = if picker.highlighted >= last { 0 } else { picker.highlighted + 1 };
            true
        }
        Key::Up => {
            picker.highlighted = if picker.highlighted == 0 { last } else { picker.highlighted - 1 };
            true
        }
        Key::Enter => {
            if let Some(choice) = choices.get(picker.highlighted.min(last)).cloned() {
                choose(h, choice, tx);
            }
            true
        }
        _ => false,
    }
}

/// The trigger, the blocked reason and (while open) the menu.
pub fn workspace_picker<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> El {
    let snap = host.snapshot();
    let picker = &host.composer().picker;
    let blocked = snap.workspace_blocked_reason.clone();
    let open = picker.open && blocked.is_none();
    let current = snap.active_workspace_id.as_deref().and_then(|id| snap.workspaces.iter().find(|w| w.id == id));
    let shown = match current {
        Some(w) if w.no_workspace => "No workspace".to_owned(),
        // `folderName`: the folder's last path segment, else the workspace name.
        Some(w) => w
            .folder_path
            .as_deref()
            .and_then(|f| f.split('/').rfind(|part| !part.is_empty()))
            .map_or_else(|| w.name.clone(), str::to_owned),
        None => "Workspace".to_owned(),
    };
    let aria_label = match &blocked {
        Some(reason) => format!("{shown}. Workspace unavailable: {reason}"),
        None => format!("{shown}. Choose a workspace."),
    };
    let mut trigger = Button::<H>::new(PICKER_TRIGGER_KEY, &shown)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .content(
            row().items_center().gap(6.0).child(icon(&lucide::FOLDER, 16.0).color(p.text2)).child(
                text(shown.clone())
                    .key("workspace-chip-label")
                    .font(rune::TextStyle { line_height: 21.0, ..t.button })
                    .color(p.text2)
                    .nowrap(),
            ),
        )
        .expanded(open)
        .on_press(|h: &mut H, tx| {
            if h.composer().picker.open {
                close_picker(h, tx);
            } else {
                open_picker(h, tx);
            }
        })
        .build(p, t)
        .label(aria_label)
        .has_popup(HasPopup::Dialog)
        .grow(1.0)
        .min_w(0.0)
        .max_w(256.0);
    // NOTE S-final3: React renders the picker as a fragment, so its trigger (`min-w-0
    // max-w-[16rem] flex-1 shrink`) is a direct flex item of the bar; the wrapper sizes the same
    // way instead of filling the bar, leaving room for the branch chip beside it.
    let mut out = row().grow(1.0).shrink().min_w(0.0).max_w(256.0).items_center();
    if let Some(reason) = &blocked {
        trigger = trigger.described_by(BLOCKED_KEY).help(reason.clone()).description(reason.clone());
        out = out.child(sr_only(text(reason.clone()).key(BLOCKED_KEY).role("status").live_region(LiveRegion::Polite)));
    }
    out = out.child(trigger);
    if open {
        out = out.child(menu(host, m, p, t));
    }
    out
}

fn option_row<H: ComposerHost + 'static>(
    key: String,
    label: String,
    highlighted: bool,
    disabled: bool,
    choice: Choice,
    content: El,
    p: &Pal,
) -> El {
    let mut r = row()
        .key(key)
        .role("option")
        .label(label)
        .focus_selected(highlighted)
        .items_center()
        .gap(10.0)
        .min_h(44.0)
        .px(10.0)
        .py(6.0)
        .radius(aiden_theme::generated::RADII.menu)
        .fill(if highlighted { p.list_selection } else { aiden_ui::pal::CLEAR })
        .hover_fill(p.control)
        .child(content);
    if disabled {
        r = r.aria_disabled(true);
    } else {
        r = r.on_press_tx(move |h: &mut H, tx: &mut Tx| choose(h, choice.clone(), tx));
    }
    r
}

fn clone_view<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> El {
    let picker = &host.composer().picker;
    let cloning = picker.clone_id.is_some();
    let busy = cloning || picker.clone_selecting;
    let invalid_reason = match &picker.clone_preview {
        Some(WorkspaceClonePreview::Invalid { reason, .. }) => Some(reason.as_str()),
        _ => None,
    };

    let mut url_input = text_input(&picker.clone_url, t.regular)
        .key(CLONE_URL_KEY)
        .role("textbox")
        .label("Git URL or owner/repo")
        .placeholder("https://github.com/owner/repo or owner/repo", p.text3)
        .single_line()
        .color(p.text)
        .px(10.0)
        .py(8.0)
        .radius(aiden_theme::generated::RADII.control)
        .fill(p.control)
        .on_key(|h: &mut H, ev, tx| if ev.key == Key::Escape { handle_clone_escape(h, tx) } else { false })
        .autofocus();
    if busy {
        url_input = url_input.aria_disabled(true);
    } else {
        url_input = url_input.on_edit(|h: &mut H| &mut h.composer_mut().picker.clone_url);
    }
    if let Some(reason) = invalid_reason {
        url_input = url_input.described_by(CLONE_URL_ERROR_KEY).description(reason.to_owned()).invalid(true);
    }

    let mut dest_input = text_input(&picker.clone_destination, t.regular)
        .key(CLONE_DEST_KEY)
        .role("textbox")
        .label("Destination")
        .placeholder("Default folder", p.text3)
        .single_line()
        .color(p.text)
        .px(10.0)
        .py(8.0)
        .radius(aiden_theme::generated::RADII.control)
        .fill(p.control);
    if busy {
        dest_input = dest_input.aria_disabled(true);
    } else {
        dest_input = dest_input.on_edit(|h: &mut H| {
            h.composer_mut().picker.clone_destination_edited = true;
            &mut h.composer_mut().picker.clone_destination
        });
    }

    let mut body = col()
        .key("workspace-clone-view")
        .focusable(true)
        .tab_index(-1)
        .w_full()
        .padding(12.0)
        .gap(10.0)
        .on_key(|h: &mut H, ev, tx| if ev.key == Key::Escape { handle_clone_escape(h, tx) } else { false })
        .child(text("Clone repository").font(t.small_strong).color(p.text))
        .child(
            col().w_full().gap(4.0).child(text("Git URL or owner/repo").font(t.mini).color(p.text2)).child(url_input),
        );

    if let Some(reason) = invalid_reason {
        body = body.child(text(reason.to_owned()).key(CLONE_URL_ERROR_KEY).font(t.mini).color(p.support[1].fill));
    }

    body = body
        .child(col().w_full().gap(4.0).child(text("Destination").font(t.mini).color(p.text2)).child(dest_input))
        .child(text("Uses your git credentials. Runs only when you press Clone.").font(t.small).color(p.text3).wrap());

    if let Some((phase, percent)) = &picker.clone_progress {
        let display = match percent {
            Some(pct) => format!("{phase} · {pct}%"),
            None => phase.clone(),
        };
        let bar = aiden_ui::components::controls::progress(
            "workspace-clone-progress",
            "Clone progress",
            percent.map(f64::from),
            p,
        );
        body = body
            .child(text(display).font(t.small).color(p.text2).a11y_hidden())
            .child(sr_only(
                text(phase.clone()).key("workspace-clone-status").role("status").live_region(LiveRegion::Polite),
            ))
            .child(bar);
    }

    if let Some(err) = &picker.clone_error {
        body = body.child(
            text(err.clone())
                .key("workspace-clone-error")
                .role("alert")
                .label(err.clone())
                .font(t.small)
                .color(p.support[1].fill)
                .wrap(),
        );
    }

    let mut footer = row().w_full().justify_end().gap(8.0);
    if busy {
        footer = footer.child(
            Button::<H>::new("workspace-clone-cancel", "Cancel")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(picker.clone_selecting)
                .reduced(m.reduced)
                .on_press(|h: &mut H, _| {
                    cancel_active_clone(h);
                })
                .build(p, t),
        );
    } else {
        footer = footer
            .child(
                Button::<H>::new("workspace-clone-back", "Back")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .reduced(m.reduced)
                    .on_press(|h: &mut H, tx| {
                        h.composer_mut().picker.mode = PickerMode::List;
                        tx.focus(SEARCH_KEY, false);
                    })
                    .build(p, t),
            )
            .child(
                Button::<H>::new("workspace-clone-submit", "Clone")
                    .size(Size::Small)
                    .disabled(picker.clone_url.text.trim().is_empty() || invalid_reason.is_some())
                    .reduced(m.reduced)
                    .on_press(|h: &mut H, tx| start_clone(h, tx))
                    .build(p, t),
            );
    }
    body.child(footer)
}

fn menu<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> El {
    let picker = &host.composer().picker;
    if picker.mode == PickerMode::Clone {
        let content = shadows(
            col()
                .key(MENU_KEY)
                .role("dialog")
                .label("Clone repository")
                .w(384.0)
                .radius(aiden_theme::generated::RADII.popover)
                .fill(p.popover)
                .anchored(PICKER_TRIGGER_KEY.to_owned(), Side::Top, Align::Start, 8.0)
                .modal_tx(true, |h: &mut H, tx: &mut Tx| {
                    close_picker(h, tx);
                })
                .child(clone_view(host, m, p, t)),
            p.elevation.popover,
        );
        return popup_motion(content, PopupMotion::Popover(Side::Top), m);
    }

    let snap = host.snapshot();
    let disabled = snap.workspace_busy_reason.is_some();
    let list = menu_list(host);
    let choices = choices_of(host, &list);
    let highlighted = picker.highlighted.min(choices.len().saturating_sub(1));
    let now = host.now_ms();
    // cmdk `Command.List` names its listbox "Suggestions".
    let mut options = col().key("workspace-options").role("listbox").label("Suggestions").gap(1.0).padding(4.0);
    let mut index = 0usize;

    let mut path_handled = false;
    if looks_like_path(&picker.query.text)
        && let Some(insp) = &picker.path_inspection
    {
        path_handled = true;
        match insp {
            WorkspacePathInspection::Folder { path, is_git_repo } => {
                let title = format!("Open {path}");
                let label = if *is_git_repo { format!("{title} Git repository") } else { title.clone() };
                let mut body = col().min_w(0.0).grow(1.0).child(text(title).font(t.regular).color(p.text).truncate());
                if *is_git_repo {
                    body = body.child(text("Git repository").font(t.small).color(p.text3));
                }
                options = options.child(option_row::<H>(
                    "workspace-option-typed-path".to_owned(),
                    label,
                    index == highlighted,
                    disabled,
                    Choice::TypedFolder { query: picker.query.text.trim().to_owned(), create: false },
                    row()
                        .items_center()
                        .gap(10.0)
                        .w_full()
                        .child(icon(&lucide::FOLDER_OPEN, 18.0).color(p.text2))
                        .child(body),
                    p,
                ));
                index += 1;
            }
            WorkspacePathInspection::Creatable { path } => {
                let label = format!("Create folder and open {path}");
                options = options.child(option_row::<H>(
                    "workspace-option-typed-path".to_owned(),
                    label.clone(),
                    index == highlighted,
                    disabled,
                    Choice::TypedFolder { query: picker.query.text.trim().to_owned(), create: true },
                    row()
                        .items_center()
                        .gap(10.0)
                        .w_full()
                        .child(icon(&lucide::FOLDER_PLUS, 18.0).color(p.text2))
                        .child(text(label).font(t.regular).color(p.text).truncate().min_w(0.0).grow(1.0)),
                    p,
                ));
                index += 1;
            }
            WorkspacePathInspection::ExistingWorkspace { workspace_id, .. } => {
                let ws_name = snap
                    .workspaces
                    .iter()
                    .find(|w| w.id == *workspace_id)
                    .map_or_else(|| workspace_id.clone(), |w| w.name.clone());
                let label = format!("{ws_name} Already a workspace");
                let body = col()
                    .min_w(0.0)
                    .grow(1.0)
                    .child(text(ws_name).font(t.regular).color(p.text).truncate())
                    .child(text("Already a workspace").font(t.small).color(p.text3));
                options = options.child(option_row::<H>(
                    "workspace-option-typed-path".to_owned(),
                    label,
                    index == highlighted,
                    disabled,
                    Choice::ExistingPathWorkspace(workspace_id.clone()),
                    row()
                        .items_center()
                        .gap(10.0)
                        .w_full()
                        .child(icon(&lucide::FOLDER, 18.0).color(p.text2))
                        .child(body),
                    p,
                ));
                index += 1;
            }
            WorkspacePathInspection::Invalid { reason, .. } => {
                options = options.child(
                    text(reason.clone())
                        .key("workspace-path-invalid")
                        .font(t.small)
                        .color(p.text3)
                        .padding(12.0)
                        .wrap(),
                );
            }
        }
    }

    // cmdk `Command.Group heading=…`: a group named by its (hidden) heading around the rows.
    let mut group = col().role("group").label(list.heading).gap(1.0);
    if !path_handled {
        if !list.rows.is_empty() {
            group = group.child(text(list.heading).font(t.mini).color(p.text3).px(10.0).py(4.0).a11y_hidden());
        } else if !picker.query.text.trim().is_empty() {
            options = options.child(
                text(format!("No workspace matches “{}”.", picker.query.text.trim()))
                    .font(t.small)
                    .color(p.text3)
                    .padding(12.0)
                    .wrap(),
            );
        }
    }

    for row_ in &list.rows {
        let w = &row_.workspace;
        let trailing: El = if row_.current {
            icon(&lucide::CHECK, 16.0).color(p.text2).label("Current workspace").role("image")
        } else {
            text(format_relative_time(row_.last_activity_at, now)).font(t.small).color(p.text3).nowrap()
        };
        let label = if row_.current {
            format!("{} Current workspace", w.name)
        } else {
            format!("{} {}", w.name, format_relative_time(row_.last_activity_at, now))
        };
        group = group.child(option_row::<H>(
            format!("workspace-option-{}", w.id),
            label,
            index == highlighted,
            disabled,
            Choice::Workspace(w.id.clone()),
            row()
                .items_center()
                .gap(10.0)
                .w_full()
                .child(icon(&lucide::FOLDER, 18.0).color(p.text2))
                .child(text(w.name.clone()).font(t.regular).color(p.text).truncate().min_w(0.0).grow(1.0))
                .child(trailing),
            p,
        ));
        index += 1;
    }
    if !list.rows.is_empty() {
        options = options.child(group);
    }
    if list.all_count > 0 {
        let label = format!("All workspaces ({})", list.all_count);
        options = options.child(option_row::<H>(
            "workspace-option-all".to_owned(),
            label.clone(),
            index == highlighted,
            disabled,
            Choice::AllWorkspaces,
            row()
                .items_center()
                .gap(10.0)
                .child(icon(&lucide::CHEVRON_RIGHT, 18.0).color(p.text2))
                .child(text(label).font(t.regular).color(p.text2)),
            p,
        ));
        index += 1;
    }
    options = options.child(el().h(1.0).w_full().fill(p.separator).my(4.0).a11y_hidden());
    let action = |key: &str, glyph: &'static rune::Icon, title: &str, detail: Option<&str>, trailing: El| {
        let mut body = col().min_w(0.0).grow(1.0).child(text(title.to_owned()).font(t.regular).color(p.text));
        if let Some(d) = detail {
            body = body.child(text(d.to_owned()).font(t.small).color(p.text3).truncate());
        }
        (
            key.to_owned(),
            row().items_center().gap(10.0).w_full().child(icon(glyph, 18.0).color(p.text2)).child(body).child(trailing),
        )
    };
    let no_ws_current = no_workspace_active(snap);
    let open_folder_shortcut = host.open_folder_shortcut();
    // The option's accessible name is its whole text content, as in cmdk: the shortcut's `<kbd>`
    // and the current-workspace check's `aria-label` both join it.
    let open_folder_label =
        open_folder_shortcut.as_ref().map_or_else(|| "Open folder…".to_owned(), |k| format!("Open folder… {k}"));
    let no_workspace_label = if no_ws_current {
        "No workspace Just chat, with your global settings Current workspace"
    } else {
        "No workspace Just chat, with your global settings"
    };
    let actions = [
        (
            Choice::OpenFolder,
            open_folder_label,
            action(
                "open-folder",
                &lucide::FOLDER_PLUS,
                "Open folder…",
                None,
                open_folder_shortcut.map_or_else(el, |k| {
                    text(k).key("open-folder-shortcut").font(t.small).color(p.text3).nowrap().a11y_hidden()
                }),
            ),
        ),
        (
            Choice::CloneRepository,
            "Clone repository…".to_owned(),
            action("clone-repository", &lucide::GIT_BRANCH, "Clone repository…", None, el()),
        ),
        (
            Choice::Scratch,
            "Scratch chat Uses a new folder in ~/aiden".to_owned(),
            action("scratch", &lucide::MESSAGE_SQUARE, "Scratch chat", Some("Uses a new folder in ~/aiden"), el()),
        ),
        (
            Choice::NoWorkspace,
            no_workspace_label.to_owned(),
            action(
                "no-workspace",
                &lucide::MESSAGE_CIRCLE,
                "No workspace",
                Some("Just chat, with your global settings"),
                if no_ws_current {
                    icon(&lucide::CHECK, 16.0).color(p.text2).label("Current workspace").role("image")
                } else {
                    el()
                },
            ),
        ),
    ];
    let clone_supported = host.supports_workspace_clone();
    for (choice, label, (key, content)) in actions {
        if choice == Choice::CloneRepository && !clone_supported {
            continue;
        }
        options = options.child(option_row::<H>(
            format!("workspace-option-{key}"),
            label,
            index == highlighted,
            disabled,
            choice,
            content,
            p,
        ));
        index += 1;
    }

    let search_input = text_input(&picker.query, t.regular)
        .key(SEARCH_KEY)
        .role("combobox")
        .label("Search workspaces")
        // cmdk's `Command.Input` is always `aria-expanded="true"` (its list is always shown).
        .expanded(true)
        .placeholder("Search or paste a path", p.text2)
        .single_line()
        .color(p.text)
        .grow(1.0)
        .min_w(0.0)
        .on_edit(|h: &mut H| {
            let picker = &mut h.composer_mut().picker;
            picker.highlighted = 0;
            &mut picker.query
        })
        .on_submit(|h: &mut H, tx: &mut Tx| {
            let choices = choices_of(h, &menu_list(h));
            let last = choices.len().saturating_sub(1);
            let idx = h.composer().picker.highlighted.min(last);
            if let Some(choice) = choices.get(idx).cloned() {
                choose(h, choice, tx);
            }
        })
        .on_key(search_key::<H>)
        .autofocus();
    let search = row()
        .h(36.0)
        .w_full()
        .items_center()
        .gap(8.0)
        .px(12.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.separator)
        .child(icon(&lucide::SEARCH, 16.0).color(p.text3).a11y_hidden())
        .child(search_input);

    let content = shadows(
        col()
            .key(MENU_KEY)
            .role("dialog")
            .label("Choose a workspace")
            .w(384.0)
            .radius(aiden_theme::generated::RADII.popover)
            .fill(p.popover)
            .anchored(PICKER_TRIGGER_KEY.to_owned(), Side::Top, Align::Start, 8.0)
            .modal_tx(true, |h: &mut H, tx: &mut Tx| close_picker(h, tx))
            .child(search)
            .child(options.max_h(320.0).min_h(0.0).scroll(ScrollSpec::default())),
        p.elevation.popover,
    );
    popup_motion(content, PopupMotion::Popover(Side::Top), m)
}
