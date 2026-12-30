//! `<userData>/rust-ui-state.json` (D12): the Rust shell's own layout preferences (sidebar width
//! and collapse, sidebar sort and view), and `main-window-state.json` in the TS shape.

use aiden_fs::{WriteAtomic, WriteJson, write_json_atomic};
use aiden_json::{Object, Value};
use aiden_shell_core::window_state::MainWindowState;

use crate::app::App;

/// The UI state file name.
pub const RUST_UI_STATE_FILE: &str = "rust-ui-state.json";
/// The window state file name.
pub const MAIN_WINDOW_STATE_FILE: &str = "main-window-state.json";

/// The saved UI preferences.
pub fn load(s: &App) -> Object {
    load_from(&s.paths.user_data)
}

/// The saved UI preferences under `user_data`.
pub fn load_from(user_data: &std::path::Path) -> Object {
    let path = user_data.join(RUST_UI_STATE_FILE);
    aiden_fs::read_regular_utf8_file(&path)
        .ok()
        .and_then(|text| aiden_json::parse(&text).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// Writes the UI state file at `path`. Only this account may read it: a Bot's unsent words can be in
/// it. A file an earlier version left open to others is closed by the same write.
pub(crate) fn write_at(path: &std::path::Path, state: Object) -> Result<(), String> {
    let write = WriteAtomic { mode: Some(0o600), ..WriteAtomic::default() };
    let options = WriteJson { space: Some(2), trailing_newline: true, write };
    write_json_atomic(path, &Value::Object(state), options).map_err(|error| error.to_string())
}

/// Whether the sidebar was closed, and its width (`SplitViewRoot`, `renderer/components/ui-split-view.tsx`).
pub(crate) fn saved_split(saved: &Object) -> (bool, f32) {
    use aiden_shell_core::split::{SIDEBAR_COLLAPSED_KEY, SIDEBAR_WIDTH_KEY, parse_saved_width};
    let get = |key: &str| saved.get(key).and_then(Value::as_str);
    (get(SIDEBAR_COLLAPSED_KEY) == Some("1"), parse_saved_width(get(SIDEBAR_WIDTH_KEY)))
}

/// Restores the sidebar preferences the shell persisted (`aiden-agent.sidebar.v1:*`); unknown
/// spellings keep the defaults.
pub fn restore_sidebar(shell: &mut aiden_shell::host::ShellUi, saved: &Object) {
    use aiden_shell_core::sidebar::organize::{SidebarChatSort, SidebarProjectSort, SidebarView};
    let get = |key: &str| saved.get(&format!("aiden-agent.sidebar.v1:{key}")).and_then(Value::as_str);
    let list = |value: &str| value.split(',').filter(|s| !s.is_empty()).map(str::to_owned).collect::<Vec<_>>();
    if let Some(view) = get("view").and_then(SidebarView::parse) {
        shell.view = view;
    }
    if let Some(sort) = get("chatSort").and_then(SidebarChatSort::parse) {
        shell.chat_sort = sort;
    }
    if let Some(sort) = get("projectSort").and_then(SidebarProjectSort::parse) {
        shell.project_sort = sort;
    }
    if let Some(order) = get("projectOrder") {
        shell.project_order = list(order);
    }
    if let Some(ids) = get("expandedWorkspaceIds") {
        shell.expanded = list(ids).into_iter().collect();
    }
}

/// The saved computer filter and cross-computer grouping.
pub fn restore_machines(sidebar: &mut aiden_feature_peers::PeerHostSidebarState, saved: &Object) {
    use aiden_shell_core::sidebar::organize::{SidebarProjectGrouping, parse_sidebar_machine_filter};
    let get = |key: &str| saved.get(&format!("aiden-agent.sidebar.v1:{key}")).and_then(Value::as_str);
    if let Some(filter) = get("machineFilter").and_then(parse_sidebar_machine_filter) {
        sidebar.filter = crate::peer_sidebar::peer_filter(&filter);
    }
    if let Some(grouping) = get("projectGrouping").and_then(SidebarProjectGrouping::parse) {
        sidebar.grouping = crate::peer_sidebar::peer_grouping(grouping);
    }
}

/// Saves one preference (`aiden-agent.sidebar-width`, …).
pub fn persist(s: &mut App, key: &str, value: &str) {
    let mut state = load(s);
    state.insert(key.to_owned(), Value::from(value));
    write(s, state);
}

/// Saves one preference the person set; `false` when it could not be written, for a caller that
/// says so in place.
pub(crate) fn try_persist(s: &App, key: &str, value: &str) -> bool {
    let mut state = load(s);
    state.insert(key.to_owned(), Value::from(value));
    write_state(s, state)
}

/// Saves one value under `user_data` from code that does not hold the window's state. Best-effort:
/// nothing the person set depends on it.
pub(crate) fn persist_to(user_data: &std::path::Path, key: &str, value: &str) {
    let mut state = load_from(user_data);
    state.insert(key.to_owned(), Value::from(value));
    if let Err(error) = write_at(&user_data.join(RUST_UI_STATE_FILE), state) {
        eprintln!("aiden: {key} could not be saved ({error})");
    }
}

/// Forgets one preference (`localStorage.removeItem`).
pub fn remove(s: &mut App, key: &str) {
    let mut state = load(s);
    if state.remove(key).is_some() {
        write(s, state);
    }
}

/// Forgets one value under `user_data` from code that does not hold the window's state.
pub(crate) fn remove_from(user_data: &std::path::Path, key: &str) {
    let mut state = load_from(user_data);
    if state.remove(key).is_some()
        && let Err(error) = write_at(&user_data.join(RUST_UI_STATE_FILE), state)
    {
        eprintln!("aiden: {key} could not be removed ({error})");
    }
}

/// Saves the whole set after several changes at once; nothing is written when none differ.
pub(crate) fn replace(s: &mut App, state: Object) {
    if load(s) != state {
        write(s, state);
    }
}

/// Like [`replace`] when the caller already loaded `before`, skipping a second disk read.
pub(crate) fn replace_if_changed(s: &mut App, before: &Object, state: Object) {
    if *before != state {
        write(s, state);
    }
}

fn write(s: &mut App, state: Object) {
    if !write_state(s, state) {
        s.toast_error_now("Your layout could not be saved.", None);
    }
}

fn write_state(s: &App, state: Object) -> bool {
    let path = s.paths.user_data.join(RUST_UI_STATE_FILE);
    crate::write_guard::check(&path, &s.paths);
    write_at(&path, state).is_ok()
}

/// Saves the window's bounds (`main-window-state.json`).
pub fn save_window_state(s: &App, state: &MainWindowState) -> Result<(), String> {
    let path = s.paths.user_data.join(MAIN_WINDOW_STATE_FILE);
    crate::write_guard::check(&path, &s.paths);
    let options = WriteJson { space: Some(2), trailing_newline: true, write: WriteAtomic::default() };
    write_json_atomic(&path, &state.to_value(), options).map_err(|e| e.to_string())
}

/// The saved window state (missing or invalid reads as the default).
pub fn load_window_state(user_data: &std::path::Path) -> MainWindowState {
    let value = aiden_fs::read_regular_utf8_file(&user_data.join(MAIN_WINDOW_STATE_FILE))
        .ok()
        .and_then(|text| aiden_json::parse(&text).ok());
    aiden_shell_core::window_state::normalize_main_window_state(value.as_ref())
}
