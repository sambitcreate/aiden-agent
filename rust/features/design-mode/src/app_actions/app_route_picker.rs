//! Add ▸ Page from app… (`renderer/design/app-route-picker.tsx`) and the Add menu's
//! `Page from app…` item (`renderer/design/design-toolbar.tsx`).

use std::collections::HashMap;

use aiden_design_core::app_routes::{
    AppRouteEntry, AppRouteList, AppRouteListSource, RouteParam, fill_route, is_concrete_route, is_param_value,
    is_route_pattern, pattern_params,
};
use aiden_design_core::design_app::{DesignAppsSnapshot, DesignAppsTarget};
use aiden_theme::generated::RADII;
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::button::{Button, Size as ButtonSize, Variant as ButtonVariant};
use aiden_ui::components::field::{SelectSize, hover_border, select_trigger};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem, MenuKey,
    MenuNav, MenuState, PopupMotion, dialog, dialog_footer, menu, menu_trigger, popup_motion,
};
use aiden_ui::focus_return::{ClosingFocus, return_closing_focus};
use aiden_ui::layers::LayerStack;
use aiden_ui::motion::Motion;
use aiden_ui::pal::{Pal, Tone, to_shadow};
use aiden_ui::typo::Type;
use rune::{Align, El, Key, ScrollSpec, Side, TextEdit, Tx, col, el, row, text, text_input};

/// The rows shown at most; past it, the person refines the filter (`APP_ROUTE_PICKER_ROWS`).
pub const APP_ROUTE_PICKER_ROWS: usize = 200;

/// Truncation notice line (`TRUNCATED_LINE`).
pub const ROUTE_TRUNCATED_LINE: &str = "Not every route is listed: type /path, or list routes in .aiden/canvas.json";

/// One selectable app root in a multi-app workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppRouteRootOption {
    pub app_root: String,
    pub label: String,
}

/// Load error for `AppRoutesAnswer`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppRoutesError {
    Unavailable,
    NoApp,
}

/// Answer from `source.load(appRoot)` (`AppRoutesAnswer`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppRoutesAnswer {
    Loaded { apps: Vec<AppRouteRootOption>, app_root: String, list: AppRouteList },
    Error(AppRoutesError),
}

/// Place error for `AppRoutePlaceAnswer`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppRoutePlaceError {
    Unavailable,
    BadRoute,
    UnknownRoot,
    Full,
    Unsaved,
}

impl AppRoutePlaceError {
    /// Human-readable message shown inside the picker's alert region (`PLACE_ERRORS`).
    pub const fn message(self) -> &'static str {
        match self {
            Self::BadRoute => "That address isn't a page of this app.",
            Self::Full => "This page is full. Remove a frame or use another page.",
            Self::UnknownRoot => "That app isn't in this workspace any more.",
            Self::Unavailable => "Pages from your app can't be added right now.",
            Self::Unsaved => "The canvas couldn't be saved, so the page wasn't added. Try again in a moment.",
        }
    }
}

/// Answer from `source.place(appRoot, route)` (`AppRoutePlaceAnswer`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppRoutePlaceAnswer {
    Placed { frame_id: String, page_id: String },
    Already { frame_id: String, page_id: String },
    Error(AppRoutePlaceError),
}

/// Viewport dimensions forwarded to main when placing a route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteViewSize {
    pub w: i64,
    pub h: i64,
}

/// Request sent to main's route placer once pending canvas saves flush.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppRoutePlaceRequest {
    pub app_root: String,
    pub route: String,
    pub page_id: String,
    pub view_size: Option<RouteViewSize>,
}

/// Flush-first route placement (`appRoutePlacer` in `app-route-picker.tsx`):
/// flushes the pending canvas save first; if the save fails or returns `false`, returns
/// `AppRoutePlaceAnswer::Error(AppRoutePlaceError::Unsaved)` without calling `place`.
pub fn app_route_place<F, P>(
    app_root: &str,
    route: &str,
    flush: F,
    page_id: &str,
    view_size: Option<RouteViewSize>,
    place: P,
) -> AppRoutePlaceAnswer
where
    F: FnOnce() -> Result<bool, ()>,
    P: FnOnce(AppRoutePlaceRequest) -> AppRoutePlaceAnswer,
{
    let saved = flush().unwrap_or(false);
    if !saved {
        return AppRoutePlaceAnswer::Error(AppRoutePlaceError::Unsaved);
    }
    place(AppRoutePlaceRequest {
        app_root: app_root.to_owned(),
        route: route.to_owned(),
        page_id: page_id.to_owned(),
        view_size,
    })
}

/// Source description line shown beneath the route list (`SOURCE_LINES`).
pub const fn route_source_line(source: AppRouteListSource) -> &'static str {
    match source {
        AppRouteListSource::Discovered => "From your app's files",
        AppRouteListSource::Config => "From .aiden/canvas.json",
        AppRouteListSource::Fallback => "Only / found: list routes in .aiden/canvas.json",
    }
}

fn decode_uri_component(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Prefills a single-parameter dynamic pattern from the first concrete route in `routes` with the
/// same `pattern` (`prefilled`). Handles catch-all parameters in the middle of a pattern.
pub fn prefilled_params(pattern: &str, routes: &[AppRouteEntry]) -> HashMap<String, String> {
    let params = pattern_params(pattern);
    if params.len() != 1 {
        return HashMap::new();
    }
    let Some(filled) = routes.iter().find(|e| e.pattern.as_deref() == Some(pattern) && is_concrete_route(&e.route))
    else {
        return HashMap::new();
    };
    let parts: Vec<&str> = pattern.split('/').collect();
    let Some(index) = parts.iter().position(|seg| seg.contains('[')) else {
        return HashMap::new();
    };
    let after = parts.len().saturating_sub(1).saturating_sub(index);
    let segments: Vec<&str> = filled.route.split('/').collect();
    let decode = |part: &str| decode_uri_component(part).unwrap_or_else(|| part.to_owned());
    let param = &params[0];
    let value = if param.catch_all {
        let end = if after > 0 { segments.len().saturating_sub(after) } else { segments.len() };
        if index <= end {
            segments[index..end].iter().map(|s| decode(s)).collect::<Vec<_>>().join("/")
        } else {
            String::new()
        }
    } else {
        segments.get(index).map_or_else(String::new, |s| decode(s))
    };
    let mut out = HashMap::new();
    out.insert(param.name.clone(), value);
    out
}

/// One displayed row in [`AppRoutePickerState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutePickerRow {
    pub key: String,
    pub route: String,
    pub params: Vec<RouteParam>,
    pub typed: bool,
}

/// Computes the filtered rows (up to [`APP_ROUTE_PICKER_ROWS`]) and hidden count (`rowsFor`).
pub fn rows_for_routes(list: &AppRouteList, filter: &str) -> (Vec<RoutePickerRow>, usize) {
    let needle = filter.trim().to_lowercase();
    let matching: Vec<&AppRouteEntry> =
        list.routes.iter().filter(|entry| needle.is_empty() || entry.route.to_lowercase().contains(&needle)).collect();
    let all_rows: Vec<RoutePickerRow> = matching
        .iter()
        .map(|entry| RoutePickerRow {
            key: entry.route.clone(),
            route: entry.route.clone(),
            params: if is_concrete_route(&entry.route) {
                Vec::new()
            } else if is_route_pattern(&entry.route) {
                pattern_params(&entry.route)
            } else {
                Vec::new()
            },
            typed: false,
        })
        .collect();
    let total = all_rows.len();
    let mut shown: Vec<RoutePickerRow> = all_rows.into_iter().take(APP_ROUTE_PICKER_ROWS).collect();
    let typed = filter.trim();
    if typed.starts_with('/') && is_concrete_route(typed) && !list.routes.iter().any(|e| e.route == typed) {
        shown.push(RoutePickerRow {
            key: format!("typed:{typed}"),
            route: typed.to_owned(),
            params: Vec::new(),
            typed: true,
        });
    }
    let hidden = total.saturating_sub(APP_ROUTE_PICKER_ROWS);
    (shown, hidden)
}

/// Computes the concrete route for `row` given typed parameter values, or `None` when missing or
/// unsafe (`routeOf`).
pub fn route_of_row(row: &RoutePickerRow, values: &HashMap<String, String>) -> Option<String> {
    if row.params.is_empty() {
        return is_concrete_route(&row.route).then(|| row.route.clone());
    }
    for param in &row.params {
        let value = values.get(&param.name).map_or("", String::as_str);
        if param.optional && value.is_empty() {
            continue;
        }
        if !is_param_value(value, param.catch_all) {
            return None;
        }
    }
    fill_route(&row.route, values)
}

/// Ticket for an in-flight route list load (`loadSeq`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteLoadSeq(pub u64);

/// Actions requested by [`app_route_picker`] from the host/source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoutePickerAction {
    Load { seq: RouteLoadSeq, app_root: Option<String> },
    Place { app_root: String, route: String },
    Closed,
}

/// State machine for `AppRoutePicker`.
#[derive(Clone, Debug)]
pub struct AppRoutePickerState {
    pub dialog: DialogState,
    pub layers: LayerStack,
    pub answer: Option<AppRoutesAnswer>,
    pub filter: TextEdit,
    pub filter_focused: bool,
    pub active: usize,
    pub values: HashMap<String, HashMap<String, TextEdit>>,
    pub app_select: MenuState,
    pub problem: Option<String>,
    pub busy: bool,
    pub load_seq: u64,
    /// Set when focus is currently inside a dynamic row's parameter `<Input>`, so pointer hover
    /// over another row never steals active selection.
    pub param_input_focused: Option<(String, String)>,
    /// Last option text revealed via keyboard ArrowUp/ArrowDown (mirrors `scrollIntoView` in TS).
    pub scrolled_into_view: Vec<String>,
    fallback_edit: TextEdit,
}

impl Default for AppRoutePickerState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppRoutePickerState {
    /// Creates a closed route picker.
    pub fn new() -> Self {
        Self {
            dialog: DialogState::new(),
            layers: LayerStack::new(),
            answer: None,
            filter: TextEdit::new(""),
            filter_focused: false,
            active: 0,
            values: HashMap::new(),
            app_select: MenuState::new(),
            problem: None,
            busy: false,
            load_seq: 0,
            param_input_focused: None,
            scrolled_into_view: Vec::new(),
            fallback_edit: TextEdit::new(""),
        }
    }

    /// Opens the dialog, resets the filter, starts a fresh load, and returns its load sequence.
    pub fn open(&mut self, opener: Option<&str>) -> RouteLoadSeq {
        self.dialog.open(&mut self.layers, opener);
        self.filter = TextEdit::new("");
        self.filter_focused = false;
        self.app_select.set_open(&mut self.layers, false, false);
        self.param_input_focused = None;
        self.start_load()
    }

    /// Starts loading routes (for initial open or switching app root), bumping `load_seq`.
    pub fn start_load(&mut self) -> RouteLoadSeq {
        self.load_seq += 1;
        self.answer = None;
        self.problem = None;
        RouteLoadSeq(self.load_seq)
    }

    /// Closes the dialog and bumps `load_seq` so any in-flight load from this opening is dropped.
    pub fn close(&mut self) {
        self.load_seq += 1;
        self.filter_focused = false;
        self.app_select.set_open(&mut self.layers, false, false);
        self.param_input_focused = None;
        self.dialog.close(&mut self.layers);
    }

    /// Applies a load reply if its `seq` still matches the newest load.
    pub fn resolve_load(&mut self, seq: RouteLoadSeq, next: AppRoutesAnswer) -> bool {
        if seq.0 != self.load_seq {
            return false;
        }
        self.active = 0;
        self.values.clear();
        if let AppRoutesAnswer::Loaded { list, .. } = &next {
            for entry in &list.routes {
                if !is_concrete_route(&entry.route) && is_route_pattern(&entry.route) {
                    let seeded = prefilled_params(&entry.route, &list.routes);
                    let edits: HashMap<String, TextEdit> =
                        seeded.into_iter().map(|(k, v)| (k, TextEdit::new(v))).collect();
                    self.values.insert(entry.route.clone(), edits);
                }
            }
        }
        self.answer = Some(next);
        true
    }

    /// Resolves a failed load into `Unavailable` if `seq` is still live.
    pub fn reject_load(&mut self, seq: RouteLoadSeq) -> bool {
        self.resolve_load(seq, AppRoutesAnswer::Error(AppRoutesError::Unavailable))
    }

    /// Applies a place answer: closes on `Placed`/`Already`, or shows the error alert while
    /// staying open.
    pub fn resolve_place(&mut self, answer: AppRoutePlaceAnswer) -> bool {
        self.busy = false;
        self.dialog.busy = false;
        match answer {
            AppRoutePlaceAnswer::Placed { .. } | AppRoutePlaceAnswer::Already { .. } => {
                self.close();
                true
            }
            AppRoutePlaceAnswer::Error(err) => {
                self.problem = Some(err.message().to_owned());
                false
            }
        }
    }

    /// Current loaded rows and hidden count.
    pub fn current_rows(&self) -> (Vec<RoutePickerRow>, usize) {
        match &self.answer {
            Some(AppRoutesAnswer::Loaded { list, .. }) => rows_for_routes(list, &self.filter.text),
            _ => (Vec::new(), 0),
        }
    }

    /// Clamped active row index.
    pub fn active_index(&self, row_count: usize) -> usize {
        if row_count == 0 { 0 } else { self.active.min(row_count - 1) }
    }

    /// Parameter string map for a route pattern.
    pub fn row_param_values(&self, route: &str) -> HashMap<String, String> {
        self.values.get(route).map(|m| m.iter().map(|(k, v)| (k.clone(), v.text.clone())).collect()).unwrap_or_default()
    }

    /// Concrete route of the currently active row, or `None` if not placeable.
    pub fn current_placeable(&self) -> Option<(String, String)> {
        let Some(AppRoutesAnswer::Loaded { app_root, .. }) = &self.answer else {
            return None;
        };
        let (rows, _) = self.current_rows();
        let row = rows.get(self.active_index(rows.len()))?;
        let vals = self.row_param_values(&row.route);
        let route = route_of_row(row, &vals)?;
        Some((app_root.clone(), route))
    }

    /// Concrete route of a specific row, or `None` if not placeable.
    pub fn row_placeable(&self, row: &RoutePickerRow) -> Option<(String, String)> {
        let Some(AppRoutesAnswer::Loaded { app_root, .. }) = &self.answer else {
            return None;
        };
        let vals = self.row_param_values(&row.route);
        let route = route_of_row(row, &vals)?;
        Some((app_root.clone(), route))
    }

    /// Moves active selection via ArrowUp/ArrowDown, recording the revealed row for scroll-into-view.
    pub fn step_active(&mut self, down: bool) -> Option<usize> {
        let (rows, _) = self.current_rows();
        if rows.is_empty() {
            return None;
        }
        let idx = self.active_index(rows.len());
        let next = (idx + if down { 1 } else { rows.len() - 1 }) % rows.len();
        self.active = next;
        let label = if rows[next].typed { format!("Go to {}", rows[next].route) } else { rows[next].route.clone() };
        self.scrolled_into_view.push(label);
        Some(next)
    }

    /// Handles pointer hover over option `at`: leaves active alone while typing in a parameter field.
    pub fn pointer_move_option(&mut self, at: usize) {
        if self.param_input_focused.is_some() {
            return;
        }
        self.active = at;
    }

    /// Returns a mutable reference to a parameter's `TextEdit` (creating it if absent).
    pub fn param_edit_mut(&mut self, route: &str, param: &str) -> &mut TextEdit {
        self.values.entry(route.to_owned()).or_default().entry(param.to_owned()).or_insert_with(|| TextEdit::new(""))
    }
}

/// Renders the `AppRoutePicker` modal dialog using `aiden-ui`'s `dialog`, `dialog_footer`, and
/// `select_trigger` primitives.
#[allow(clippy::too_many_arguments, reason = "explicit Rune state accessors and theme tokens")]
pub fn app_route_picker<S: 'static, A>(
    prefix: &str,
    viewport: (f32, f32),
    state: &AppRoutePickerState,
    access: A,
    on_action: fn(&mut S, RoutePickerAction, &mut Tx),
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> Option<El>
where
    A: Fn(&mut S) -> &mut AppRoutePickerState + Copy + 'static,
{
    if !state.dialog.open {
        return None;
    }
    let list_key = format!("{prefix}-list");
    let filter_key = format!("{prefix}-filter");
    let app_trigger_key = format!("{prefix}-app-select");

    let loaded = match &state.answer {
        Some(AppRoutesAnswer::Loaded { apps, app_root, list }) => Some((apps, app_root, list)),
        _ => None,
    };
    let (rows, hidden) = state.current_rows();
    let active_idx = state.active_index(rows.len());
    let current_placeable = state.current_placeable();

    let mut body = col().key(format!("{prefix}-content")).gap(12.0);

    // Multi-app root picker (`Select` backed by shared `aiden-ui` menu popup).
    if let Some((apps, app_root, _)) = loaded
        && apps.len() >= 2
    {
        let current_label =
            apps.iter().find(|a| &a.app_root == app_root).map_or(app_root.as_str(), |a| a.label.as_str());
        let selected_idx = apps.iter().position(|a| &a.app_root == app_root).unwrap_or(0);
        let app_menu_key = format!("{prefix}-app-options");
        let app_ids_and_labels: Vec<(String, String)> =
            apps.iter().map(|a| (a.app_root.clone(), a.label.clone())).collect();
        let first_focus_key = app_ids_and_labels
            .get(selected_idx)
            .or_else(|| app_ids_and_labels.first())
            .map(|(id, _)| format!("{app_menu_key}-{id}"));
        let trigger_key_for_key = app_trigger_key.clone();
        let trigger = select_trigger(
            &app_trigger_key,
            "App",
            current_label,
            state.app_select.open,
            (SelectSize::Default, false),
            move |s: &mut S| {
                let st = access(s);
                let next = !st.app_select.open;
                st.app_select.set_open(&mut st.layers, next, next);
                if next {
                    st.app_select.highlighted = Some(selected_idx);
                }
            },
            p,
            t,
        )
        .on_key({
            let first_focus_key = first_focus_key.clone();
            move |s: &mut S, ev, tx| match ev.key {
                Key::Enter | Key::Down | Key::Up => {
                    let st = access(s);
                    st.app_select.set_open(&mut st.layers, true, true);
                    st.app_select.highlighted = Some(selected_idx);
                    if let Some(k) = &first_focus_key {
                        tx.focus(k.clone(), true);
                    }
                    true
                }
                Key::Text(ref txt) if txt == " " => {
                    let st = access(s);
                    st.app_select.set_open(&mut st.layers, true, true);
                    st.app_select.highlighted = Some(selected_idx);
                    if let Some(k) = &first_focus_key {
                        tx.focus(k.clone(), true);
                    }
                    true
                }
                Key::Escape if access(s).app_select.open => {
                    let st = access(s);
                    st.app_select.set_open(&mut st.layers, false, false);
                    return_closing_focus(Some(&trigger_key_for_key), &ClosingFocus::default(), true, tx);
                    true
                }
                _ => false,
            }
        });
        body = body.child(trigger);
        if state.app_select.open {
            let entries: Vec<MenuEntry> = apps
                .iter()
                .map(|app| MenuEntry::Radio {
                    item: MenuItem::new(&app.app_root, &app.label),
                    checked: &app.app_root == app_root,
                })
                .collect();
            let trigger_sel = app_trigger_key.clone();
            let trigger_key_nav = app_trigger_key.clone();
            let menu_key_nav = app_menu_key.clone();
            let app_list = menu(
                &app_menu_key,
                &app_trigger_key,
                &entries,
                state.app_select.highlighted,
                MenuHandlers {
                    select: std::rc::Rc::new(move |s: &mut S, id: &str, tx: &mut Tx| {
                        let st = access(s);
                        st.app_select.set_open(&mut st.layers, false, false);
                        let seq = st.start_load();
                        return_closing_focus(Some(&trigger_sel), &ClosingFocus::default(), tx.focus_visible(), tx);
                        on_action(s, RoutePickerAction::Load { seq, app_root: Some(id.to_owned()) }, tx);
                    }),
                    highlight: std::rc::Rc::new(move |s: &mut S, row_idx| {
                        access(s).app_select.hover(row_idx);
                    }),
                    dismiss: Box::new(move |s: &mut S, _tx| {
                        let st = access(s);
                        st.app_select.set_open(&mut st.layers, false, false);
                    }),
                },
                m,
                p,
                t,
            )
            .on_key(move |s: &mut S, ev, tx| {
                let nav: Vec<MenuNav<'_>> =
                    app_ids_and_labels.iter().map(|(_, lbl)| MenuNav::new(lbl, false)).collect();
                let st = access(s);
                match st.app_select.key(&mut st.layers, &ev.key, &nav) {
                    MenuKey::Moved => {
                        if let Some(idx) = st.app_select.highlighted
                            && let Some((id, _)) = app_ids_and_labels.get(idx)
                        {
                            tx.focus(format!("{menu_key_nav}-{id}"), true);
                        }
                        true
                    }
                    MenuKey::Activate(idx) => {
                        if let Some((id, _)) = app_ids_and_labels.get(idx) {
                            let chosen = id.clone();
                            let st = access(s);
                            st.app_select.set_open(&mut st.layers, false, false);
                            let seq = st.start_load();
                            return_closing_focus(Some(&trigger_key_nav), &ClosingFocus::default(), true, tx);
                            on_action(s, RoutePickerAction::Load { seq, app_root: Some(chosen) }, tx);
                        }
                        true
                    }
                    MenuKey::Closed => {
                        return_closing_focus(Some(&trigger_key_nav), &ClosingFocus::default(), true, tx);
                        true
                    }
                    MenuKey::Kept => true,
                    MenuKey::Ignored => false,
                }
            });
            body = body.child(app_list);
        }
    }

    // Filter combobox input (visible focus deepening + hover border matching `aiden_ui::field`).
    let mut filter_input = text_input(&state.filter, t.regular)
        .key(filter_key.clone())
        .role("combobox")
        .label("Filter routes")
        .expanded(true)
        .controls(list_key.clone())
        .single_line()
        .placeholder("Filter routes, or type /path", p.text2)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .no_focus_ring()
        .on_focus_change(move |s: &mut S, on: bool, _| {
            access(s).filter_focused = on;
        })
        .on_edit(move |s: &mut S| &mut access(s).filter)
        .on_input_change(move |s: &mut S, _| {
            access(s).active = 0;
        })
        .on_submit(move |s: &mut S, tx| {
            let place = {
                let st = access(s);
                if st.busy {
                    None
                } else if let Some((app_root, route)) = st.current_placeable() {
                    st.busy = true;
                    st.dialog.busy = true;
                    st.problem = None;
                    Some((app_root, route))
                } else {
                    None
                }
            };
            if let Some((app_root, route)) = place {
                on_action(s, RoutePickerAction::Place { app_root, route }, tx);
            }
        })
        .on_key_preview({
            let list_key = list_key.clone();
            move |s: &mut S, ev, tx| match ev.key {
                Key::Down | Key::Up => {
                    let down = ev.key == Key::Down;
                    if let Some(next) = access(s).step_active(down) {
                        tx.scroll_into_view(format!("{list_key}-option-{next}"));
                    }
                    true
                }
                Key::Escape => {
                    let opener = access(s).dialog.opener.clone();
                    let closing = access(s).dialog.closing.clone();
                    access(s).close();
                    on_action(s, RoutePickerAction::Closed, tx);
                    return_closing_focus(opener.as_deref(), &closing, true, tx);
                    true
                }
                _ => false,
            }
        });
    if !rows.is_empty() {
        filter_input = filter_input.active_descendant(format!("{list_key}-option-{active_idx}"));
    }
    let filter_shell = row()
        .key(format!("{prefix}-filter-shell"))
        .items_center()
        .h(32.0)
        .px(12.0)
        .radius(RADII.control)
        .border(1.0, p.border_field)
        .hover_border(hover_border(p))
        .fill(if state.filter_focused { p.control } else { p.input })
        .focus_within_flat()
        .child(filter_input);
    body = body.child(filter_shell);

    // Status or route listbox.
    match &state.answer {
        None => {
            body = body.child(
                text("Reading your app's routes…")
                    .key(format!("{prefix}-status"))
                    .role("status")
                    .font(t.small)
                    .color(p.text2),
            );
        }
        Some(AppRoutesAnswer::Error(err)) => {
            let msg = match err {
                AppRoutesError::NoApp => "No web app in this workspace",
                AppRoutesError::Unavailable => AppRoutePlaceError::Unavailable.message(),
            };
            body = body.child(text(msg).key(format!("{prefix}-status")).role("status").font(t.small).color(p.text2));
        }
        Some(AppRoutesAnswer::Loaded { list, .. }) => {
            let mut listbox = col()
                .key(list_key.clone())
                .role("listbox")
                .label("Routes")
                .max_h((viewport.1 * 0.48).min(320.0))
                .scroll(ScrollSpec::default());

            for (at, row_item) in rows.iter().enumerate() {
                let selected = at == active_idx;
                let display = if row_item.typed { format!("Go to {}", row_item.route) } else { row_item.route.clone() };
                let row_for_dbl = row_item.clone();
                let mut opt = row()
                    .key(format!("{list_key}-option-{at}"))
                    .role("option")
                    .label(display.clone())
                    .focus_selected(selected)
                    .items_center()
                    .gap(8.0)
                    .min_h(36.0)
                    .px(10.0)
                    .py(4.0)
                    .radius(RADII.menu)
                    .fill(if selected { p.control } else { aiden_ui::pal::CLEAR })
                    .on_hover_change(move |s: &mut S, inside: bool, _| {
                        if inside {
                            access(s).pointer_move_option(at);
                        }
                    })
                    .on_press(move |s: &mut S| {
                        access(s).active = at;
                    })
                    .on_double_press(move |s: &mut S, tx: &mut Tx| {
                        let place = {
                            let st = access(s);
                            if st.busy {
                                None
                            } else if let Some((app_root, route)) = st.row_placeable(&row_for_dbl) {
                                st.busy = true;
                                st.dialog.busy = true;
                                st.problem = None;
                                Some((app_root, route))
                            } else {
                                None
                            }
                        };
                        if let Some((app_root, route)) = place {
                            on_action(s, RoutePickerAction::Place { app_root, route }, tx);
                        }
                    })
                    .child(text(display).font(t.regular).color(p.text));

                for param in &row_item.params {
                    let route_k = row_item.route.clone();
                    let param_k = param.name.clone();
                    let route_edit = route_k.clone();
                    let param_edit = param_k.clone();
                    let route_foc = route_k.clone();
                    let param_foc = param_k.clone();
                    let param_focused = state.param_input_focused.as_ref() == Some(&(route_k, param_k));
                    let row_enter = row_item.clone();
                    let edit_ref = state
                        .values
                        .get(&row_item.route)
                        .and_then(|m| m.get(&param.name))
                        .unwrap_or(&state.fallback_edit);

                    let inp = text_input(edit_ref, t.regular)
                        .key(format!("{list_key}-option-{at}-param-{}", param.name))
                        .label(param.name.clone())
                        .single_line()
                        .placeholder(param.name.clone(), p.text2)
                        .caret(p.text, p.list_selection)
                        .color(p.text)
                        .w(128.0)
                        .h(28.0)
                        .no_focus_ring()
                        .on_focus_change(move |s: &mut S, on: bool, _| {
                            let st = access(s);
                            if on {
                                st.active = at;
                                st.param_input_focused = Some((route_foc.clone(), param_foc.clone()));
                            } else if st.param_input_focused.as_ref() == Some(&(route_foc.clone(), param_foc.clone())) {
                                st.param_input_focused = None;
                            }
                        })
                        .on_edit(move |s: &mut S| access(s).param_edit_mut(&route_edit, &param_edit))
                        .on_double_press(|_: &mut S| {
                            // Double-clicking inside a value field selects text there and adds nothing.
                        })
                        .on_submit(move |s: &mut S, tx| {
                            let place = {
                                let st = access(s);
                                if st.busy {
                                    None
                                } else if let Some((app_root, route)) = st.row_placeable(&row_enter) {
                                    st.busy = true;
                                    st.dialog.busy = true;
                                    st.problem = None;
                                    Some((app_root, route))
                                } else {
                                    None
                                }
                            };
                            if let Some((app_root, route)) = place {
                                on_action(s, RoutePickerAction::Place { app_root, route }, tx);
                            }
                        });
                    opt = opt.child(
                        row()
                            .items_center()
                            .px(8.0)
                            .h(28.0)
                            .radius(RADII.control)
                            .border(1.0, p.border_field)
                            .hover_border(hover_border(p))
                            .fill(if param_focused { p.control } else { p.input })
                            .focus_within_flat()
                            .child(inp),
                    );
                }
                listbox = listbox.child(opt);
            }
            body = body.child(listbox);

            if hidden > 0 {
                body = body.child(text(format!("{hidden} more: refine the filter")).font(t.small).color(p.text2));
            }
            if list.truncated {
                body = body.child(text(ROUTE_TRUNCATED_LINE).font(t.small).color(p.text2));
            }
            body = body.child(text(route_source_line(list.source)).font(t.small).color(p.text3));
        }
    }

    if let Some(problem) = &state.problem {
        body = body.child(
            text(problem.clone())
                .key(format!("{prefix}-alert"))
                .role("alert")
                .font(t.small)
                .color(p.status(Tone::Red).ink),
        );
    }

    let footer = dialog_footer(
        DialogActions {
            key: prefix,
            cancel_label: None,
            confirm_label: Some("Add"),
            confirm_hidden: false,
            confirm_disabled: current_placeable.is_none(),
            confirm_destructive: false,
            on_cancel: Box::new(move |s: &mut S, tx: &mut Tx| {
                let opener = access(s).dialog.opener.clone();
                let closing = access(s).dialog.closing.clone();
                access(s).close();
                on_action(s, RoutePickerAction::Closed, tx);
                return_closing_focus(opener.as_deref(), &closing, tx.focus_visible(), tx);
            }),
            on_confirm: Box::new(move |s: &mut S, tx: &mut Tx| {
                let place = {
                    let st = access(s);
                    if st.busy {
                        None
                    } else if let Some((app_root, route)) = st.current_placeable() {
                        st.busy = true;
                        st.dialog.busy = true;
                        st.problem = None;
                        Some((app_root, route))
                    } else {
                        None
                    }
                };
                if let Some((app_root, route)) = place {
                    on_action(s, RoutePickerAction::Place { app_root, route }, tx);
                }
            }),
        },
        &state.dialog,
        p,
        t,
    );

    Some(dialog(
        DialogFrame {
            key: prefix,
            title: "Add a page from your app",
            description: None,
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &state.dialog,
        body,
        Some(footer),
        move |s: &mut S, tx: &mut Tx| {
            access(s).close();
            on_action(s, RoutePickerAction::Closed, tx);
        },
        m,
        p,
        t,
    ))
}

// ── Toolbar Add menu (`Page from app…` integration from `design-toolbar.tsx`) ─

/// Whether the workspace snapshot exposes at least one web app (`hasApp` in `design-toolbar.tsx`).
pub fn snapshot_has_app(snapshot: Option<&DesignAppsSnapshot>) -> bool {
    let Some(snap) = snapshot else {
        return false;
    };
    snap.target != DesignAppsTarget::Unavailable && (!snap.apps.is_empty() || !snap.candidates.is_empty())
}

/// State of the toolbar's `Add` menu with integrated `AppRoutePicker`.
#[derive(Clone, Debug, Default)]
pub struct DesignAddMenuState {
    pub menu: MenuState,
    pub layers: LayerStack,
    pub picker: AppRoutePickerState,
}

impl DesignAddMenuState {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Renders the toolbar `Add` button, its dropdown menu (`Group`, `File…`, `Image…`, plus
/// `Page from app…` when `design_live` is enabled), and the `AppRoutePicker` dialog.
#[allow(clippy::too_many_arguments, reason = "explicit Rune state accessors and theme tokens")]
pub fn design_add_menu<S: 'static>(
    prefix: &str,
    viewport: (f32, f32),
    design_live: bool,
    can_add_files: bool,
    snapshot: Option<&DesignAppsSnapshot>,
    state: &DesignAddMenuState,
    access: fn(&mut S) -> &mut DesignAddMenuState,
    on_picker_action: fn(&mut S, RoutePickerAction, &mut Tx),
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let trigger_key = format!("{prefix}-add-trigger");
    let picker_prefix = format!("{prefix}-route-picker");
    let has_app = snapshot_has_app(snapshot);

    let trigger = menu_trigger(
        Button::new(trigger_key.clone(), "")
            .aria_label("Add")
            .icon(&aiden_icons::lucide::PLUS)
            .icon_only()
            .size(ButtonSize::Small)
            .variant(ButtonVariant::Bar)
            .reduced(m.reduced)
            .on_press(move |s: &mut S, _tx| {
                let st = access(s);
                let next = !st.menu.open;
                st.menu.set_open(&mut st.layers, next, false);
            })
            .build(p, t)
            .on_key(move |s: &mut S, ev, _| {
                if ev.key == Key::Enter {
                    let st = access(s);
                    st.menu.set_open(&mut st.layers, true, true);
                    return true;
                }
                false
            }),
        state.menu.open,
    );

    let mut root = el().key(format!("{prefix}-add-root")).child(trigger);

    if state.menu.open {
        let mut menu_col = col()
            .key(format!("{prefix}-add-menu"))
            .role("menu")
            .min_w(192.0)
            .radius(RADII.popover)
            .fill(p.popover)
            .padding(4.0)
            .anchored(trigger_key.clone(), Side::Bottom, Align::Start, 6.0)
            .raise()
            .modal_tx(true, move |s: &mut S, _tx| {
                let st = access(s);
                st.menu.set_open(&mut st.layers, false, false);
            });
        for s in p.elevation.popover {
            menu_col = menu_col.box_shadow(to_shadow(s));
        }

        let plain_item = |id: &str, label: &str, disabled: bool| {
            let mut item = row()
                .key(format!("{prefix}-add-{id}"))
                .role("menuitem")
                .label(label.to_owned())
                .focusable(!disabled)
                .items_center()
                .min_h(28.0)
                .px(8.0)
                .py(4.0)
                .radius(RADII.menu)
                .child(text(label.to_owned()).font(t.regular).color(p.text));
            if disabled {
                item = item.opacity(DISABLED_OPACITY).disabled(true);
            } else {
                item = item.on_press(move |s: &mut S| {
                    let st = access(s);
                    st.menu.set_open(&mut st.layers, false, false);
                });
            }
            item
        };

        menu_col = menu_col
            .child(plain_item("group", "Group", false))
            .child(plain_item("file", "File…", !can_add_files))
            .child(plain_item("image", "Image…", !can_add_files));

        if design_live {
            let item_label = if has_app {
                "Page from app…".to_owned()
            } else {
                "Page from app… No web app in this workspace".to_owned()
            };
            let mut page_content = col().child(text("Page from app…").font(t.regular).color(p.text));
            if !has_app {
                page_content = page_content.child(text("No web app in this workspace").font(t.small).color(p.text3));
            }
            let mut page_item = row()
                .key(format!("{prefix}-add-page-from-app"))
                .role("menuitem")
                .label(item_label)
                .focusable(has_app)
                .items_center()
                .min_h(28.0)
                .px(8.0)
                .py(4.0)
                .radius(RADII.menu)
                .child(page_content);
            if !has_app {
                page_item = page_item.opacity(DISABLED_OPACITY).disabled(true);
            } else {
                let trig = trigger_key.clone();
                let filter_key = format!("{picker_prefix}-filter");
                page_item = page_item.on_press(move |s: &mut S, tx: &mut Tx| {
                    let st = access(s);
                    st.menu.set_open(&mut st.layers, false, false);
                    let seq = st.picker.open(Some(&trig));
                    tx.focus(filter_key.clone(), false);
                    on_picker_action(s, RoutePickerAction::Load { seq, app_root: None }, tx);
                });
            }
            menu_col = menu_col.child(page_item);
        }

        root = root.child(popup_motion(menu_col, PopupMotion::Popover(Side::Bottom), m));
    }

    if let Some(picker_el) = app_route_picker(
        &picker_prefix,
        viewport,
        &state.picker,
        move |s| &mut access(s).picker,
        on_picker_action,
        m,
        p,
        t,
    ) {
        root = root.child(picker_el);
    }

    root
}
