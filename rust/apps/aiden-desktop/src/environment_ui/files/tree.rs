//! Environment → Files (`FilesPanel`, `files-panel.tsx`): the tree with its search and index states
//! (`FilesTreePane`) beside the editor. A narrow panel shows one of the two at a time.

use aiden_ui::ShapeExt as _;
use std::borrow::Cow;

use aiden_icons::lucide;
use aiden_remote_host::workspace_files::WorkspaceFileKind;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{Focus, ListSearch};
use aiden_ui::components::shell::scroll_area_rows;
use aiden_ui::components::skeleton::pulsing;
use aiden_ui::components::text::empty_state;
use aiden_ui::focus::FocusExt as _;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, el, icon, row, text};

use super::editor::editor_pane;
use super::open::GIT_BUSY_REASON;
use crate::app::App;
use crate::environment_ui::{EnvironmentTab, FILE_REFRESH_KEY, presented_environment_tab, resolve_panel_layout};
use crate::hosts::kit;

/// `COMPACT_PANEL_WIDTH`: a narrower panel shows the tree or the editor, never both.
const COMPACT_PANEL_WIDTH: f32 = 540.0;
/// `TREE_ROW_HEIGHT`.
const TREE_ROW_HEIGHT: f32 = 28.0;
/// Both panes' headers (`h-10`).
pub(in crate::environment_ui) const PANE_HEADER_HEIGHT: f32 = 40.0;
const TREE_WIDTH: f32 = 190.0;
const DISABLED_ROW_OPACITY: f32 = 0.45;

const FILES_SEARCH_KEY: &str = "files-search";
/// The search field (`ListSearch::input_key`).
pub const FILES_SEARCH_INPUT_KEY: &str = "files-search-input";
/// The scrolling list of rows.
pub const FILES_LIST_KEY: &str = "environment-files-list";

/// The element key of the row for `path`.
pub(in crate::environment_ui) fn file_row_key(path: &str) -> String {
    format!("file-row-{path}")
}

impl App {
    /// Whether the panel is too narrow for the tree and the editor side by side.
    pub(in crate::environment_ui) fn files_compact(&self) -> bool {
        resolve_panel_layout(self.environment_ui.width, self.environment_container_width()).width < COMPACT_PANEL_WIDTH
    }

    /// The width beside the tree, or of the whole panel when the two take turns.
    pub(super) fn editor_pane_width(&self) -> f32 {
        let panel = resolve_panel_layout(self.environment_ui.width, self.environment_container_width()).width;
        if self.files_compact() { panel } else { panel - TREE_WIDTH }
    }

    /// Whether the person can see the Files tab.
    pub(in crate::environment_ui) fn files_on_screen(&self) -> bool {
        matches!(self.route(), aiden_shell_core::route::Route::Home | aiden_shell_core::route::Route::Chat { .. })
            && self.environment_ui.tools_presented(self.environment_container_width())
            && presented_environment_tab(self) == EnvironmentTab::Files
    }

    /// `onSelectEntry`: a folder opens or closes, a file goes to the editor.
    fn select_file_row(&mut self, path: &str, kind: WorkspaceFileKind, tx: &mut Tx) {
        match kind {
            WorkspaceFileKind::Directory => {
                let expanded = &mut self.environment_ui.files_expanded;
                if !expanded.remove(path) {
                    expanded.insert(path.to_owned());
                }
                self.sync_file_rows();
            }
            WorkspaceFileKind::File => self.open_workspace_file(path, tx),
            WorkspaceFileKind::Symlink => {}
        }
    }
}

/// The Files tab.
pub(in crate::environment_ui) fn files_tab_body(s: &App) -> El {
    let (p, t, m) = kit(s);
    let ui = &s.environment_ui;
    let body = row()
        .key("environment-files-panel")
        .role("tabpanel")
        .label("Files")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(p.background);
    if ui.files_workspace_folder.is_none() {
        let (title, description) = if s.active_environment_folder().is_some() {
            ("File access is off", "Change this workspace from No Access before opening Review or Files.")
        } else {
            ("No workspace folder", "Choose a local workspace to browse and edit files beside the conversation.")
        };
        return body.child(centered(empty_state(title, Some(description.to_owned()), None, false, &p, &t)));
    }
    let compact = s.files_compact();
    let mut body = body;
    if !compact || ui.open_file.is_none() {
        body = body.child(tree_pane(s, compact, m.reduced, &p, &t));
    }
    if !compact {
        body = body.child(el().w(1.0).h_full().fill(p.separator));
    }
    if !compact || ui.open_file.is_some() {
        body = body.child(editor_pane(s, compact, m.reduced, &p, &t));
    }
    body
}

/// Fills the pane and centres `child` in it.
pub(in crate::environment_ui) fn centered(child: El) -> El {
    col().w_full().grow(1.0).min_h(0.0).items_center().justify_center().child(child)
}

/// The rule under a pane's header or over its footer.
pub(in crate::environment_ui) fn rule(p: &Pal) -> El {
    el().w_full().h(1.0).fill(p.separator)
}

fn tree_pane(s: &App, compact: bool, reduced: bool, p: &Pal, t: &Type) -> El {
    let ui = &s.environment_ui;
    let index = s.file_index();
    let loading = index.is_some_and(|index| index.loading);
    let search = ListSearch {
        key: FILES_SEARCH_KEY,
        noun: "workspace files",
        placeholder: Some("Search files"),
        aria_label: None,
        edit: &ui.files.query,
        access: |s: &mut App| &mut s.environment_ui.files.query,
        full_width: true,
        clearable: true,
        clear_label: None,
        focus: Focus {
            focused: ui.files.query_focused,
            set: |s: &mut App, on| s.environment_ui.files.query_focused = on,
        },
    };
    let refresh = Button::<App>::new(FILE_REFRESH_KEY, "Refresh files")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::REFRESH_CW)
        .icon_only()
        .reduced(reduced)
        .disabled(loading || ui.git_busy)
        .on_press(|s: &mut App, _| s.refresh_workspace_files())
        .build(p, t)
        .help("Refresh files");
    let header = row()
        .w_full()
        .h(PANE_HEADER_HEIGHT)
        .items_center()
        .gap(6.0)
        .px(8.0)
        .child(search.build(p, t).min_h(28.0).py(2.0).grow(1.0).min_w(0.0))
        .child(refresh);
    let pane = col()
        .key("environment-files-tree")
        .role("region")
        .label("Workspace files")
        .h_full()
        .min_h(0.0)
        .fill(p.sidebar)
        .child(header)
        .child(rule(p))
        .child(tree_list(s, reduced, p, t))
        .children(index_notice(s).map(|notice| {
            col()
                .w_full()
                .child(rule(p))
                .child(text(notice).key("files-index-notice").font(t.mini).color(p.text3).wrap().px(10.0).py(8.0))
        }));
    if compact { pane.grow(1.0).min_w(0.0) } else { pane.w(TREE_WIDTH).shrink_by(0.0) }
}

/// The footer: a listing that stopped at its limit, or one that failed over an older one.
fn index_notice(s: &App) -> Option<&'static str> {
    let index = s.file_index()?;
    match (index.error.is_some(), index.truncated) {
        (true, true) => Some("Refresh failed. Showing the last index, limited to 4,000 entries."),
        // Electron says this over an empty pane too, where there is no last index to show.
        (true, false) => index.entries.is_some().then_some("Refresh failed. Showing the last file index."),
        (false, true) => Some("Large workspace: showing the first 4,000 entries. Search is limited to this index."),
        (false, false) => None,
    }
}

fn tree_list(s: &App, reduced: bool, p: &Pal, t: &Type) -> El {
    let index = s.file_index();
    let Some(entries) = index.and_then(|index| index.entries.as_ref()) else {
        return match index.and_then(|index| index.error.as_ref()) {
            Some(error) if !index.is_some_and(|index| index.loading) => index_error(s, error, reduced, p, t),
            _ => index_skeleton(p),
        };
    };
    let empty = |title: &str, description: &str| {
        centered(empty_state(title, Some(description.to_owned()), None, false, p, t).px(12.0))
    };
    if entries.is_empty() {
        return empty("Empty workspace", "Files created in this folder will appear here after a refresh.");
    }
    let rows = &s.environment_ui.files.rows;
    if rows.is_empty() {
        return empty("No matching files", "Try a shorter name or path.");
    }
    scroll_area_rows(
        FILES_LIST_KEY,
        rows.len(),
        TREE_ROW_HEIGHT,
        |s: &App, index| {
            Cow::Owned(s.environment_ui.files.rows.get(index).map_or_else(String::new, |e| file_row_key(&e.path)))
        },
        file_row,
    )
    .min_h(0.0)
    .padding(6.0)
}

fn index_error(s: &App, error: &str, reduced: bool, p: &Pal, t: &Type) -> El {
    let retry = Button::<App>::new("files-index-retry", "Try again")
        .size(Size::Small)
        .reduced(reduced)
        .disabled(s.environment_ui.git_busy)
        .on_press(|s: &mut App, _| s.refresh_workspace_files())
        .build(p, t);
    centered(
        col()
            .items_center()
            .gap(8.0)
            .px(16.0)
            .child(icon(&lucide::CIRCLE_ALERT, 20.0).color(p.status(Tone::Red).ink).a11y_hidden())
            .child(
                text(error.to_owned())
                    .key("files-index-error")
                    .font(t.small)
                    .color(p.text2)
                    .wrap()
                    .align(rune::Align::Center),
            )
            .child(retry),
    )
}

/// `FileIndexSkeleton`.
fn index_skeleton(p: &Pal) -> El {
    let bars = [0.62, 0.78, 0.54, 0.84, 0.68, 0.58].into_iter().enumerate().map(|(index, width)| {
        row()
            .w_full()
            .h(TREE_ROW_HEIGHT)
            .items_center()
            .gap(8.0)
            .pr(8.0)
            .pl(8.0 + (index % 3) as f32 * 12.0)
            .child(pulsing(el().size(14.0, 14.0).radius(RADII.xs).fill(p.control)))
            .child(pulsing(el().w_frac(width).h(8.0).radius(RADII.pill).fill(p.control)).shrink())
    });
    col()
        .key("files-index-loading")
        .role("status")
        .label("Loading workspace files")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(8.0)
        .gap(4.0)
        .children(bars)
}

/// One row of the tree, or of the search's flat list of files.
fn file_row(s: &App, index: usize) -> El {
    let (p, t, _) = kit(s);
    let ui = &s.environment_ui;
    let rows = &ui.files.rows;
    let Some(entry) = rows.get(index) else { return el() };
    let directory = entry.kind == WorkspaceFileKind::Directory;
    let expanded = directory && ui.files_expanded.contains(&entry.path);
    let selected = ui.open_file.as_deref() == Some(entry.path.as_str());
    let disabled = entry.kind == WorkspaceFileKind::Symlink || ui.git_busy;
    let glyph = match entry.kind {
        WorkspaceFileKind::Directory if expanded => &lucide::FOLDER_OPEN,
        WorkspaceFileKind::Directory => &lucide::FOLDER,
        _ if entry.symbolic => &lucide::LINK_2,
        _ => &lucide::FILE,
    };
    let chevron = directory
        .then(|| icon(if expanded { &lucide::CHEVRON_DOWN } else { &lucide::CHEVRON_RIGHT }, 12.0).color(p.text3));
    let (name, indent) = if rows.searching() { (&entry.path, 0) } else { (&entry.name, entry.depth) };
    let mut out = row()
        .role("button")
        .label(name.clone())
        .help(if ui.git_busy { GIT_BUSY_REASON.to_owned() } else { entry.path.clone() })
        .w_full()
        .h(TREE_ROW_HEIGHT)
        .items_center()
        .gap(4.0)
        .pr(6.0)
        .pl(4.0 + indent as f32 * 12.0)
        .button_shape()
        .child(el().size(16.0, 16.0).items_center().justify_center().a11y_hidden().children(chevron))
        .child(icon(glyph, 14.0).color(p.text3).a11y_hidden())
        .child(
            text(name.clone())
                .font(t.button)
                .color(if selected { p.text } else { p.text2 })
                .group_color(p.text)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if selected {
        out = out.current(rune::Current::True).fill(p.list_selection);
    } else {
        out = out.hover_group_pointer().hover_fill(p.list_hover).press_fill(p.list_selection);
    }
    if directory {
        out = out.expanded(expanded);
    }
    if disabled {
        return out.disabled(true).opacity(DISABLED_ROW_OPACITY);
    }
    let (path, kind) = (entry.path.clone(), entry.kind);
    out.focusable(true)
        .focus_fill(p.list_selection)
        .focus_inset(&p)
        .on_press(move |s: &mut App, tx: &mut Tx| s.select_file_row(&path, kind, tx))
        .press_on_return()
}
