//! 1:1 Rune port of `renderer/components/remote-new-chat-pickers.tsx` and the new chat's
//! `RemoteFolderBrowserDialog` (`renderer/main/remote-new-chat-view.tsx`).
//!
//! Pickers for a new chat that can run on another Mac: which machine, which of that host's
//! projects, and which of its models. Every choice comes from the host; none of them lists this
//! Mac's projects or models for a remote chat. The composer places the machine and project
//! pickers in its context bar (`remoteContext`) and the model picker in its action row
//! (`modelPicker`).

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_peer::hosts::host_resources::{
    HostBrowserPage, HostBrowserRoot, HostModelCatalog, HostModelChoice, host_model_choice_needed,
};
use aiden_peer::hosts::new_chat_targets::{NewChatMachine, RemoteProjectChoice};
use aiden_peer::hosts::remote_new_chat::HostFolderPlace;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::command::{CommandItem, rank};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, PopupMotion, dialog, dialog_footer, popup_motion,
};
use aiden_ui::{Motion, Pal, Type};
use rune::{Align, El, HasPopup, Key, KeyEvent, ScrollSpec, Side, Tx, col, el, icon, row, text, text_input};

use crate::peer_project_clone_dialog::remote_folder_list;
use crate::remote_new_chat_view::{SCRATCH_PROJECT, remote_model_picker_providers};

/// The machine picker trigger's key (`data-new-chat-machine`).
pub const REMOTE_MACHINE_TRIGGER_KEY: &str = "new-chat-machine-trigger";
/// The project picker trigger's key (`data-remote-project`).
pub const REMOTE_PROJECT_TRIGGER_KEY: &str = "remote-new-project-trigger";
/// The model picker trigger's key, the model menu's anchor.
pub const REMOTE_MODEL_TRIGGER_KEY: &str = "remote-new-model-chip";
/// The project picker popover.
pub const REMOTE_PROJECT_PICKER_KEY: &str = "remote-project-picker";
/// Its search field (`CommandInput autoFocus`).
pub const REMOTE_PROJECT_SEARCH_KEY: &str = "remote-project-search";
/// The folder browser dialog.
pub const REMOTE_FOLDER_BROWSER_KEY: &str = "remote-folder-browser";

/// `TRIGGER_CLASS`'s `max-w-[14rem]`, `max-[520px]:max-w-[9rem]` below a 520 px window.
pub fn trigger_max_w(viewport_w: f32) -> f32 {
    if viewport_w > 0.0 && viewport_w <= 520.0 { 144.0 } else { 224.0 }
}

/// `TRIGGER_CLASS` (`h-7 min-w-0 shrink gap-1.5 px-2 text-secondary`) on a built trigger.
fn trigger_frame(button: El, viewport_w: f32) -> El {
    button.h(28.0).min_w(0.0).shrink().max_w(trigger_max_w(viewport_w))
}

fn trigger_label(label: String, p: &Pal, t: &Type) -> El {
    text(label).font(t.button).color(p.text2).truncate().min_w(0.0).shrink()
}

/// `RemoteMachinePicker`'s trigger: "Runs on {label}. Choose where this chat runs", the local
/// monitor or a host's globe, the label and a chevron. `None` when no paired Mac could run it
/// (the composer omits `machinePicker`).
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn remote_machine_picker_trigger<S: 'static>(
    machines: &[NewChatMachine],
    selected: &str,
    local_label: &str,
    disabled: bool,
    open: bool,
    viewport_w: f32,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    if machines.is_empty() {
        return None;
    }
    let current = machines.iter().find(|m| m.host.id == selected);
    let label = current.map_or_else(|| local_label.to_owned(), |m| m.host.label.clone());
    let glyph = if current.is_some() { &lucide::GLOBE } else { &lucide::MONITOR };
    let content = row()
        .items_center()
        .gap(6.0)
        .min_w(0.0)
        .child(icon(glyph, 16.0).color(p.text2).a11y_hidden())
        .child(trigger_label(label.clone(), p, t))
        .child(icon(&lucide::CHEVRON_DOWN, 14.0).color(p.text3).a11y_hidden());
    let button = Button::<S>::new(REMOTE_MACHINE_TRIGGER_KEY, label.clone())
        .variant(Variant::Transparent)
        .size(Size::Small)
        .padding(8.0)
        .content(content)
        .aria_label(format!("Runs on {label}. Choose where this chat runs"))
        .expanded(open)
        .disabled(disabled)
        .on_press(on_press)
        .build(p, t)
        .has_popup(HasPopup::Menu);
    Some(trigger_frame(button, viewport_w))
}

/// `RemoteProjectPicker`'s shown name: the project's, "No project" for scratch, else "Choose a project".
pub fn remote_project_label(projects: &[RemoteProjectChoice], selected: &str) -> String {
    projects.iter().find(|pr| pr.id == selected).map(|pr| pr.name.clone()).unwrap_or_else(|| {
        if selected == SCRATCH_PROJECT { "No project".to_owned() } else { "Choose a project".to_owned() }
    })
}

/// `RemoteProjectPicker`'s trigger: "Project on {host}: {label}", a folder (or a crossed folder
/// for scratch) and the name.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn remote_project_picker_trigger<S: 'static>(
    host_label: &str,
    projects: &[RemoteProjectChoice],
    selected: &str,
    disabled: bool,
    open: bool,
    viewport_w: f32,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let label = remote_project_label(projects, selected);
    let glyph = if selected == SCRATCH_PROJECT { &lucide::FOLDER_X } else { &lucide::FOLDER };
    let content = row()
        .items_center()
        .gap(6.0)
        .min_w(0.0)
        .child(icon(glyph, 16.0).color(p.text2).a11y_hidden())
        .child(trigger_label(label.clone(), p, t));
    let aria = format!("Project on {host_label}: {label}");
    let button = Button::<S>::new(REMOTE_PROJECT_TRIGGER_KEY, aria.clone())
        .variant(Variant::Transparent)
        .size(Size::Small)
        .padding(8.0)
        .content(content)
        .aria_label(aria)
        .expanded(open)
        .disabled(disabled)
        .on_press(on_press)
        .build(p, t)
        .has_popup(HasPopup::Dialog);
    trigger_frame(button, viewport_w)
}

/// `RemoteModelPicker`'s trigger: the host provider's logo (or a spinner while the catalog
/// loads), the model's name and a chevron. Disabled while no provider lists a model.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn remote_model_picker_trigger<S: 'static>(
    host_label: &str,
    catalog: Option<&HostModelCatalog>,
    loading: bool,
    selected: Option<&HostModelChoice>,
    disabled: bool,
    open: bool,
    viewport_w: f32,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let providers = remote_model_picker_providers(catalog, selected);
    let chosen = selected.and_then(|sel| {
        providers
            .iter()
            .find(|pv| pv.id == sel.provider_id)
            .and_then(|pv| pv.models.iter().find(|m| m.id == sel.model_id).map(|m| (pv.id.clone(), m.label.clone())))
    });
    let label = chosen.as_ref().map(|(_, l)| l.clone()).unwrap_or_else(|| {
        let label = if loading {
            "Loading models…"
        } else if host_model_choice_needed(catalog, selected) {
            "Choose a model"
        } else {
            "Computer default"
        };
        label.to_owned()
    });
    let aria = format!("Model on {host_label}: {label}");
    let mut content = row().items_center().gap(6.0).min_w(0.0);
    if loading {
        content = content.child(icon(&lucide::LOADER_CIRCLE, 14.0).color(p.text2).a11y_hidden());
    } else if let Some((provider, _)) = &chosen
        && let Some(logo) = aiden_ui::components::marks::provider_icon(provider, 14.0, p)
    {
        content = content.child(logo.key(format!("remote-new-model-provider-{provider}")).a11y_hidden());
    }
    content =
        content.child(trigger_label(label, p, t)).child(icon(&lucide::CHEVRON_DOWN, 14.0).color(p.text3).a11y_hidden());
    let button = Button::<S>::new(REMOTE_MODEL_TRIGGER_KEY, aria.clone())
        .variant(Variant::Transparent)
        .size(Size::Small)
        .padding(8.0)
        .content(content)
        .aria_label(aria)
        .expanded(open)
        .disabled(disabled || providers.is_empty())
        .on_press(on_press)
        .build(p, t)
        .has_popup(HasPopup::Menu);
    trigger_frame(button, viewport_w)
}

// ---------------------------------------------------------------------------------------------
// RemoteProjectPicker's popover (`Popover` + `Command`).

/// The project picker's search and highlighted row (`Popover open` + cmdk's value).
#[derive(Debug, Clone, Default)]
pub struct RemoteProjectPickerState {
    pub open: bool,
    pub query: rune::TextEdit,
    pub highlighted: usize,
}

impl RemoteProjectPickerState {
    /// Opens with an empty search on the first row.
    pub fn open(&mut self) {
        *self = Self { open: true, ..Self::default() };
    }
}

/// One choice in the project picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteProjectPick {
    /// A listed project's id, or [`SCRATCH_PROJECT`].
    Project(String),
    /// "Choose a folder on {host}…".
    Browse,
}

/// The picker's rows in cmdk order: each `CommandItem`'s `value` filters on the search, the best
/// match first (cmdk's default sort), ties in list order.
pub fn remote_project_picker_rows(
    host_label: &str,
    projects: &[RemoteProjectChoice],
    can_create: bool,
    can_browse: bool,
    query: &str,
) -> Vec<RemoteProjectPick> {
    let mut items: Vec<(RemoteProjectPick, String)> = projects
        .iter()
        .map(|pr| {
            (
                RemoteProjectPick::Project(pr.id.clone()),
                format!("{} {} {}", pr.name, pr.detail.as_deref().unwrap_or_default(), pr.id),
            )
        })
        .collect();
    if can_create {
        if can_browse {
            items.push((RemoteProjectPick::Browse, format!("choose a folder on {host_label} browse")));
        }
        items.push((
            RemoteProjectPick::Project(SCRATCH_PROJECT.to_owned()),
            "don't work in a project scratch".to_owned(),
        ));
    }
    let mut ranked: Vec<(usize, usize, RemoteProjectPick)> = items
        .into_iter()
        .enumerate()
        .filter_map(|(i, (pick, value))| rank(&CommandItem::new(&value, &value), query).map(|r| (r, i, pick)))
        .collect();
    ranked.sort_by_key(|(r, i, _)| (*r, *i));
    ranked.into_iter().map(|(_, _, pick)| pick).collect()
}

/// A picker row chosen: `(state, pick, tx)`.
pub type RemoteProjectPickFn<S> = Rc<dyn Fn(&mut S, RemoteProjectPick, &mut Tx)>;
/// A shared action with no payload.
pub type RemotePickerActionFn<S> = Rc<dyn Fn(&mut S, &mut Tx)>;
/// The picker's visible rows, recomputed from the host's state.
pub type RemoteProjectRowsFn<S> = Rc<dyn Fn(&S) -> Vec<RemoteProjectPick>>;
/// Opens a root (`None`) or a folder in the browser.
pub type RemoteFolderOpenFn<S> = Rc<dyn Fn(&mut S, Option<HostFolderPlace>, &mut Tx)>;
/// A one-owner action with no payload.
pub type RemoteFolderActionFn<S> = Box<dyn Fn(&mut S, &mut Tx)>;

/// What the picker's rows do.
pub struct RemoteProjectPickerHandlers<S> {
    pub state: fn(&mut S) -> &mut RemoteProjectPickerState,
    /// A row was chosen (the popover closes first).
    pub pick: RemoteProjectPickFn<S>,
    /// Escape or a press outside.
    pub dismiss: RemotePickerActionFn<S>,
    /// Recomputes the visible rows for the keyboard (the host's current list and grants).
    pub rows: RemoteProjectRowsFn<S>,
}

impl<S> Clone for RemoteProjectPickerHandlers<S> {
    fn clone(&self) -> Self {
        Self {
            state: self.state,
            pick: Rc::clone(&self.pick),
            dismiss: Rc::clone(&self.dismiss),
            rows: Rc::clone(&self.rows),
        }
    }
}

#[allow(clippy::too_many_arguments)] // cmdk's `CommandItem` props: key, label, selection, size, value, content.
fn pick_row<S: 'static>(
    key: String,
    label: String,
    on: bool,
    min_h: f32,
    pick: RemoteProjectPick,
    content: El,
    handlers: &RemoteProjectPickerHandlers<S>,
    p: &Pal,
) -> El {
    let chosen = handlers.pick.clone();
    row()
        .key(key)
        .role("option")
        .label(label)
        .focus_selected(on)
        .items_center()
        .gap(10.0)
        .min_h(min_h)
        .px(10.0)
        .py(6.0)
        .radius(RADII.menu)
        .fill(if on { p.list_selection } else { aiden_ui::pal::CLEAR })
        .hover_fill(p.control)
        .child(content)
        .on_press(move |s: &mut S, tx: &mut Tx| chosen(s, pick.clone(), tx))
}

/// `RemoteProjectPicker`'s `PopoverContent` (`side="top" align="start" sideOffset={8}` `p-0`,
/// `w-[min(24rem,calc(100vw-2rem))]`) with its `Command`: the search, the host's projects
/// (name, detail, current check), then "Choose a folder on {host}…" and "Don’t work in a
/// project" when the host lets this Mac create projects.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn remote_project_picker_popover<S: 'static>(
    host_label: &str,
    projects: &[RemoteProjectChoice],
    selected: &str,
    can_create: bool,
    can_browse: bool,
    state: &RemoteProjectPickerState,
    handlers: RemoteProjectPickerHandlers<S>,
    viewport_w: f32,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let query = state.query.text.trim().to_owned();
    let rows = remote_project_picker_rows(host_label, projects, can_create, can_browse, &query);
    let highlighted = state.highlighted.min(rows.len().saturating_sub(1));
    let check = |p: &Pal| icon(&lucide::CHECK, 16.0).color(p.text2).label("Current project").role("image");
    let mut list =
        col().key("remote-project-options").role("listbox").label("Suggestions").gap(1.0).padding(4.0).max_h(288.0);
    if rows.is_empty() {
        list = list.child(
            row().w_full().justify_center().py(24.0).child(text("No matching projects.").font(t.small).color(p.text3)),
        );
    }
    let mut separated = false;
    for (index, pick) in rows.iter().enumerate() {
        let on = index == highlighted;
        // cmdk's `CommandSeparator` between the host's projects and the create rows, shown only
        // while nothing is searched.
        let creates = matches!(pick, RemoteProjectPick::Browse)
            || matches!(pick, RemoteProjectPick::Project(id) if id == SCRATCH_PROJECT);
        if creates && !separated && query.is_empty() && !projects.is_empty() {
            separated = true;
            list = list.child(el().h(1.0).w_full().fill(p.separator).my(4.0).a11y_hidden());
        }
        match pick {
            RemoteProjectPick::Project(id) if id == SCRATCH_PROJECT => {
                let current = selected == SCRATCH_PROJECT;
                let detail = format!("Use a new scratch folder on {host_label}");
                let mut body = row()
                    .items_center()
                    .gap(10.0)
                    .w_full()
                    .child(icon(&lucide::FOLDER_X, 18.0).color(p.text2).a11y_hidden())
                    .child(
                        col()
                            .min_w(0.0)
                            .grow(1.0)
                            .child(text("Don’t work in a project").font(t.regular).color(p.text))
                            .child(text(detail.clone()).font(t.small).color(p.text3).truncate()),
                    );
                if current {
                    body = body.child(check(p));
                }
                let label = if current {
                    format!("Don’t work in a project {detail} Current project")
                } else {
                    format!("Don’t work in a project {detail}")
                };
                list = list.child(pick_row(
                    "remote-project-option-scratch".to_owned(),
                    label,
                    on,
                    48.0,
                    pick.clone(),
                    body,
                    &handlers,
                    p,
                ));
            }
            RemoteProjectPick::Project(id) => {
                let Some(project) = projects.iter().find(|pr| &pr.id == id) else { continue };
                let current = project.id == selected;
                let mut name = col()
                    .min_w(0.0)
                    .grow(1.0)
                    .child(text(project.name.clone()).font(t.regular).color(p.text).truncate());
                if let Some(detail) = &project.detail {
                    name = name.child(text(detail.clone()).font(t.small).color(p.text3).truncate());
                }
                let mut body = row()
                    .items_center()
                    .gap(10.0)
                    .w_full()
                    .child(icon(&lucide::FOLDER, 18.0).color(p.text2).a11y_hidden())
                    .child(name);
                if current {
                    body = body.child(check(p));
                }
                let mut label = project.name.clone();
                if let Some(detail) = &project.detail {
                    label = format!("{label} {detail}");
                }
                if current {
                    label = format!("{label} Current project");
                }
                list = list.child(pick_row(
                    format!("remote-project-option-{}", project.id),
                    label,
                    on,
                    44.0,
                    pick.clone(),
                    body,
                    &handlers,
                    p,
                ));
            }
            RemoteProjectPick::Browse => {
                let label = format!("Choose a folder on {host_label}…");
                let body = row()
                    .items_center()
                    .gap(10.0)
                    .w_full()
                    .child(icon(&lucide::FOLDER_OPEN, 18.0).color(p.text2).a11y_hidden())
                    .child(text(label.clone()).font(t.regular).color(p.text).truncate().min_w(0.0).grow(1.0));
                list = list.child(pick_row(
                    "remote-project-option-browse".to_owned(),
                    label,
                    on,
                    44.0,
                    pick.clone(),
                    body,
                    &handlers,
                    p,
                ));
            }
        }
    }

    let access = handlers.state;
    let key_handlers = handlers.clone();
    let submit_handlers = handlers.clone();
    let placeholder = format!("Search projects on {host_label}");
    let search = row()
        .h(36.0)
        .w_full()
        .items_center()
        .gap(8.0)
        .px(12.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.separator)
        .child(icon(&lucide::SEARCH, 16.0).color(p.text3).a11y_hidden())
        .child(
            text_input(&state.query, t.regular)
                .key(REMOTE_PROJECT_SEARCH_KEY)
                .role("combobox")
                .label(placeholder.clone())
                .expanded(true)
                .placeholder(placeholder, p.text2)
                .single_line()
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .on_edit(move |s: &mut S| {
                    let st = access(s);
                    st.highlighted = 0;
                    &mut st.query
                })
                .on_submit(move |s: &mut S, tx: &mut Tx| {
                    let rows = (submit_handlers.rows)(s);
                    let idx = (submit_handlers.state)(s).highlighted.min(rows.len().saturating_sub(1));
                    if let Some(pick) = rows.get(idx).cloned() {
                        (submit_handlers.pick)(s, pick, tx);
                    }
                })
                .on_key(move |s: &mut S, ev: &KeyEvent, _tx: &mut Tx| {
                    let count = (key_handlers.rows)(s).len();
                    let st = (key_handlers.state)(s);
                    let last = count.saturating_sub(1);
                    match ev.key {
                        Key::Down => {
                            st.highlighted = (st.highlighted + 1).min(last);
                            true
                        }
                        Key::Up => {
                            st.highlighted = st.highlighted.saturating_sub(1);
                            true
                        }
                        _ => false,
                    }
                })
                .autofocus(),
        );
    let dismiss = handlers.dismiss.clone();
    let mut content = col()
        .key(REMOTE_PROJECT_PICKER_KEY)
        .role("dialog")
        .label(format!("Choose a project on {host_label}"))
        .w(384.0_f32.min((viewport_w - 32.0).max(192.0)))
        .radius(RADII.popover)
        .fill(p.popover)
        .anchored(REMOTE_PROJECT_TRIGGER_KEY.to_owned(), Side::Top, Align::Start, 8.0)
        .modal_tx(true, move |s: &mut S, tx: &mut Tx| dismiss(s, tx))
        .child(search)
        .child(list.min_h(0.0).scroll(ScrollSpec::default()));
    for shadow in p.elevation.popover.iter().map(aiden_ui::pal::to_shadow) {
        content = content.box_shadow(shadow);
    }
    popup_motion(content, PopupMotion::Popover(Side::Top), m).raise()
}

// ---------------------------------------------------------------------------------------------
// RemoteFolderBrowserDialog.

/// `RemoteFolderBrowserDialog`'s state: the `roots`/`children` queries and `busy`.
#[derive(Debug, Clone, Default)]
pub struct RemoteFolderBrowserState {
    pub dialog: DialogState,
    /// `roots.data` (`None` until the first answer).
    pub roots: Option<Vec<HostBrowserRoot>>,
    pub roots_error: Option<String>,
    pub roots_loading: bool,
    pub place: Option<HostFolderPlace>,
    pub pages: Vec<HostBrowserPage>,
    pub loading: bool,
    pub error: Option<String>,
    pub busy: bool,
}

impl RemoteFolderBrowserState {
    pub fn opened() -> Self {
        let mut dialog = DialogState::default();
        dialog.open = true;
        Self { dialog, roots_loading: true, ..Self::default() }
    }

    /// `children.hasNextPage`.
    pub fn has_more(&self) -> bool {
        self.pages.last().is_some_and(|page| page.next_cursor.is_some())
    }
}

/// What the folder browser does.
pub struct RemoteFolderBrowserHandlers<S> {
    pub on_open: RemoteFolderOpenFn<S>,
    pub on_load_more: RemoteFolderActionFn<S>,
    pub on_confirm: RemoteFolderActionFn<S>,
    pub on_close: RemotePickerActionFn<S>,
}

/// `RemoteFolderBrowserDialog`: "Choose a folder on {host}", the host's shared roots then a
/// folder's subfolders (`RemoteFolderList`), and "Use this folder" ("Creating project…" while
/// busy), disabled until a folder is open.
pub fn remote_folder_browser_dialog<S: 'static>(
    state: &RemoteFolderBrowserState,
    host_label: &str,
    viewport: (f32, f32),
    handlers: RemoteFolderBrowserHandlers<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let on_open = handlers.on_open.clone();
    let loading = if state.place.is_some() { state.loading } else { state.roots_loading };
    let body = remote_folder_list::<S>(
        host_label,
        state.roots.as_deref().unwrap_or_default(),
        state.roots_error.as_deref(),
        state.place.as_ref(),
        &state.pages,
        loading,
        state.error.as_deref(),
        state.has_more(),
        state.busy,
        move |s: &mut S, place, tx: &mut Tx| on_open(s, place, tx),
        handlers.on_load_more,
        p,
        t,
    );
    let mut dialog_state = state.dialog.clone();
    dialog_state.busy = state.busy;
    let busy = state.busy;
    let cancel = handlers.on_close.clone();
    let footer = dialog_footer(
        DialogActions {
            key: "remote-folder-browser-actions",
            cancel_label: None,
            confirm_label: Some(if busy { "Creating project…" } else { "Use this folder" }),
            confirm_hidden: false,
            confirm_disabled: state.place.is_none(),
            confirm_destructive: false,
            on_cancel: Box::new(move |s: &mut S, tx: &mut Tx| {
                if !busy {
                    cancel(s, tx);
                }
            }),
            on_confirm: handlers.on_confirm,
        },
        &dialog_state,
        p,
        t,
    );
    let title = format!("Choose a folder on {host_label}");
    let close = handlers.on_close;
    dialog(
        DialogFrame {
            key: REMOTE_FOLDER_BROWSER_KEY,
            title: &title,
            description: Some("The new project uses this folder on that computer."),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport,
        },
        &dialog_state,
        body,
        Some(footer),
        move |s: &mut S, tx: &mut Tx| {
            if !busy {
                close(s, tx);
            }
        },
        m,
        p,
        t,
    )
}
