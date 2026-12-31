//! `ComponentCardPicker` and `component_card_placer` (`renderer/design/component-card-picker.tsx`).
//!
//! Renders untrusted `meta.title`, `export_name`, `file`, and `setup_file` strictly as plain Rune
//! text (never HTML) and keeps the multi-app `Select` mounted while switching apps so keyboard
//! focus never drops out of the dialog.

use std::rc::Rc;

use aiden_design_canvas::app_server_b::app_tool::{
    DesignComponentCardEntry, DesignComponentDiscovery, DesignComponentFileEntry,
};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::overlay::{
    DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem, MenuKey, MenuNav, MenuState,
    dialog, menu,
};
use aiden_ui::focus_return::{ClosingFocus, return_closing_focus};
use aiden_ui::layers::LayerStack;
use aiden_ui::pal::Tone;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, row, text};

use aiden_shared::text_match::{MatchRange, rank_matches};

use super::{match_text_el, styled_input_with_key};

/// The rows shown at most before asking the person to refine the filter (`COMPONENT_CARD_PICKER_ROWS`).
pub const COMPONENT_CARD_PICKER_ROWS: usize = 200;

/// One app option shown in the multi-app selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentCardApp {
    pub app_root: String,
    pub label: String,
}

/// Errors returned by `ComponentCardSource::load`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentCardsLoadError {
    Unavailable,
    NoApp,
}

/// Answer returned by loading component cards for a workspace or app root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComponentCardsLoadAnswer {
    Loaded { apps: Vec<ComponentCardApp>, discovery: DesignComponentDiscovery },
    Error(ComponentCardsLoadError),
}

/// Errors returned by `ComponentCardSource::place`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentCardsPlaceError {
    Unavailable,
    NoApp,
    BadComponent,
    NotFound,
    Full,
    Unsaved,
}

/// Human-readable error message for a place failure.
#[must_use]
pub fn place_error_message(error: ComponentCardsPlaceError) -> &'static str {
    match error {
        ComponentCardsPlaceError::Unavailable => "Component cards can't be added right now.",
        ComponentCardsPlaceError::NoApp => "That app doesn't support live component cards.",
        ComponentCardsPlaceError::BadComponent => "That file isn't a valid component card file.",
        ComponentCardsPlaceError::NotFound => "That component card file or export wasn't found.",
        ComponentCardsPlaceError::Full => "This page is full. Remove a frame or use another page.",
        ComponentCardsPlaceError::Unsaved => {
            "The canvas couldn't be saved, so the component cards weren't added. Try again in a moment."
        }
    }
}

/// Answer returned by placing component cards onto a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComponentCardsPlaceAnswer {
    Placed { placed: Vec<String>, already: Vec<String>, page_id: String, truncated: bool },
    Error(ComponentCardsPlaceError),
}

/// Request from the picker to place one export or all exports of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentCardPlaceRequest {
    pub app_root: String,
    pub component_file: String,
    pub export_name: Option<String>,
}

/// Viewport dimensions passed to the placer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacerViewSize {
    pub w: f64,
    pub h: f64,
}

/// Enriched request sent to the backend placer (`evenIfRemoved: true`).
#[derive(Debug, Clone, PartialEq)]
pub struct ComponentCardPlacerRequest {
    pub app_root: String,
    pub component_file: String,
    pub export_name: Option<String>,
    pub page_id: String,
    pub view_size: Option<PlacerViewSize>,
    pub even_if_removed: bool,
}

/// Flushes any pending canvas save first, then asks the backend to place the chosen card(s)
/// with `even_if_removed = true` (M7, S410). Returns `Error(Unsaved)` without calling `place`
/// when `flush` fails.
pub fn component_card_placer(
    request: ComponentCardPlaceRequest,
    flush: impl FnOnce() -> bool,
    page_id: impl FnOnce() -> String,
    view_size: impl FnOnce() -> Option<PlacerViewSize>,
    place: impl FnOnce(ComponentCardPlacerRequest) -> ComponentCardsPlaceAnswer,
) -> ComponentCardsPlaceAnswer {
    if !flush() {
        return ComponentCardsPlaceAnswer::Error(ComponentCardsPlaceError::Unsaved);
    }
    place(ComponentCardPlacerRequest {
        app_root: request.app_root,
        component_file: request.component_file,
        export_name: request.export_name,
        page_id: page_id(),
        view_size: view_size(),
        even_if_removed: true,
    })
}

/// One selectable row in the component card picker listbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerRow {
    FileAll { key: String, file: String, title: String, count: usize, detail: String, keywords: Vec<String> },
    Card { key: String, file: String, export_name: String, title: String, detail: String, keywords: Vec<String> },
}

impl PickerRow {
    #[must_use]
    pub fn key(&self) -> &str {
        match self {
            PickerRow::FileAll { key, .. } | PickerRow::Card { key, .. } => key,
        }
    }

    #[must_use]
    pub fn file(&self) -> &str {
        match self {
            PickerRow::FileAll { file, .. } | PickerRow::Card { file, .. } => file,
        }
    }

    #[must_use]
    pub fn title(&self) -> &str {
        match self {
            PickerRow::FileAll { title, .. } | PickerRow::Card { title, .. } => title,
        }
    }

    #[must_use]
    pub fn detail(&self) -> &str {
        match self {
            PickerRow::FileAll { detail, .. } | PickerRow::Card { detail, .. } => detail,
        }
    }

    #[must_use]
    pub fn keywords(&self) -> &[String] {
        match self {
            PickerRow::FileAll { keywords, .. } | PickerRow::Card { keywords, .. } => keywords,
        }
    }

    #[must_use]
    pub fn is_file_all(&self) -> bool {
        matches!(self, PickerRow::FileAll { .. })
    }
}

/// One ranked picker row with highlight ranges in its title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankedPickerRow {
    pub row: PickerRow,
    pub ranges: Vec<MatchRange>,
}

/// Output of [`rank_component_picker_rows`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankedComponentPickerRows {
    pub rows: Vec<RankedPickerRow>,
    pub unreadable: Vec<DesignComponentFileEntry>,
    pub hidden: usize,
}

fn card_display_title(card: &DesignComponentCardEntry) -> String {
    if let Some(custom) = card.title.as_deref().map(str::trim)
        && !custom.is_empty()
    {
        return custom.to_owned();
    }
    card.export_name.clone()
}

fn build_rows(files: &[DesignComponentFileEntry], filtered: bool) -> (Vec<PickerRow>, Vec<DesignComponentFileEntry>) {
    let mut selectable = Vec::new();
    let mut unreadable = Vec::new();
    for entry in files {
        if entry.problem.as_deref() == Some("unreadable") {
            unreadable.push(entry.clone());
            continue;
        }
        if entry.cards.is_empty() {
            continue;
        }
        let count = entry.cards.len();
        let mut keywords = Vec::with_capacity(2 + count * 2);
        keywords.push(entry.title.clone());
        keywords.push(entry.file.clone());
        for c in &entry.cards {
            keywords.push(c.export_name.clone());
            if let Some(t) = &c.title {
                keywords.push(t.clone());
            }
        }
        let noun = if count == 1 { "card" } else { "cards" };
        selectable.push(PickerRow::FileAll {
            key: format!("all:{}", entry.file),
            file: entry.file.clone(),
            title: format!("Add all {count} {noun} · {}", entry.title),
            count,
            detail: entry.file.clone(),
            keywords,
        });
        for card in &entry.cards {
            let display_title = card_display_title(card);
            // UI n7: omit repeating the file path on export rows when unfiltered directly under Add all.
            let detail = if filtered {
                if display_title == card.export_name {
                    entry.file.clone()
                } else {
                    format!("{} · {}", card.export_name, entry.file)
                }
            } else if display_title == card.export_name {
                String::new()
            } else {
                card.export_name.clone()
            };
            let mut card_keywords = vec![card.export_name.clone(), entry.title.clone(), entry.file.clone()];
            if let Some(t) = &card.title {
                card_keywords.push(t.clone());
            }
            selectable.push(PickerRow::Card {
                key: format!("card:{}:{}", entry.file, card.export_name),
                file: entry.file.clone(),
                export_name: card.export_name.clone(),
                title: display_title,
                detail,
                keywords: card_keywords,
            });
        }
    }
    (selectable, unreadable)
}

/// Rank selectable rows and filter unreadable files for `query`.
#[must_use]
pub fn rank_component_picker_rows(files: &[DesignComponentFileEntry], query: &str) -> RankedComponentPickerRows {
    let needle = query.trim();
    let (selectable, unreadable) = build_rows(files, !needle.is_empty());
    let ranked = rank_matches(&selectable, needle, |row| (row.title().to_owned(), row.keywords().to_vec()));
    let hidden = ranked.len().saturating_sub(COMPONENT_CARD_PICKER_ROWS);
    let rows = ranked
        .into_iter()
        .take(COMPONENT_CARD_PICKER_ROWS)
        .map(|(item, ranges)| RankedPickerRow { row: item.clone(), ranges })
        .collect();
    let filtered_unreadable = if needle.is_empty() {
        unreadable
    } else {
        let lower = needle.to_lowercase();
        unreadable
            .into_iter()
            .filter(|entry| entry.file.to_lowercase().contains(&lower) || entry.title.to_lowercase().contains(&lower))
            .collect()
    };
    RankedComponentPickerRows { rows, unreadable: filtered_unreadable, hidden }
}

/// Key of the ComponentCardPicker dialog.
pub const PICKER_DIALOG_KEY: &str = "component-card-picker-dialog";
/// Key of the multi-app selector trigger (`role="combobox"`, `label="App"`).
pub const PICKER_APP_SELECT_KEY: &str = "component-card-picker-app";
/// Key of the filter input (`role="combobox"`, `label="Filter component cards"`).
pub const PICKER_FILTER_KEY: &str = "component-card-picker-filter";
/// Key of the listbox (`role="listbox"`, `label="Component cards"`).
pub const PICKER_LISTBOX_KEY: &str = "component-card-picker-listbox";
/// Key of the confirm Add button.
pub const PICKER_CONFIRM_KEY: &str = "component-card-picker-confirm";
/// Key of the Cancel button.
pub const PICKER_CANCEL_KEY: &str = "component-card-picker-cancel";
/// Key of the empty-state Ask Aiden button.
pub const PICKER_ASK_AIDEN_KEY: &str = "component-card-picker-ask-aiden";

/// Key of the app select's list.
const PICKER_APP_LIST_KEY: &str = "component-card-picker-app-options";

/// Key of option `at` in the picker listbox.
#[must_use]
pub fn picker_option_key(at: usize) -> String {
    format!("{PICKER_LISTBOX_KEY}-option-{at}")
}

/// Key of app select option for `app_root`.
#[must_use]
pub fn picker_app_option_key(app_root: &str) -> String {
    format!("{PICKER_APP_LIST_KEY}-{app_root}")
}

/// Key of an unreadable file warning row.
#[must_use]
pub fn picker_unreadable_key(file: &str) -> String {
    format!("component-card-unreadable-{file}")
}

/// State owned by the host for [`component_card_picker_view`].
#[derive(Debug, Clone)]
pub struct ComponentCardPickerState {
    pub open: bool,
    pub dialog: DialogState,
    pub answer: Option<ComponentCardsLoadAnswer>,
    pub loading: bool,
    pub requested_app_root: Option<String>,
    app_select: MenuState,
    layers: LayerStack,
    pub filter: TextEdit,
    pub filter_focused: bool,
    /// The filter takes the focus the first time it stands in an opened picker (`autoFocus`).
    filter_takes_focus: bool,
    pub active: usize,
    pub problem: Option<String>,
    pub busy: bool,
    pub placed_on_close: bool,
    pub can_ask_aiden: bool,
    load_seq: u64,
}

impl Default for ComponentCardPickerState {
    fn default() -> Self {
        Self {
            open: false,
            dialog: DialogState::new(),
            answer: None,
            loading: false,
            requested_app_root: None,
            app_select: MenuState::new(),
            layers: LayerStack::new(),
            filter: TextEdit::default(),
            filter_focused: false,
            filter_takes_focus: false,
            active: 0,
            problem: None,
            busy: false,
            placed_on_close: false,
            can_ask_aiden: false,
            load_seq: 0,
        }
    }
}

impl ComponentCardPickerState {
    /// Open the picker and start an initial load (returns the load sequence number).
    pub fn open_and_begin_load(&mut self, opener: Option<&str>) -> u64 {
        self.open = true;
        self.dialog.open = true;
        self.dialog.opener = opener.map(str::to_owned);
        self.placed_on_close = false;
        self.filter_takes_focus = true;
        self.filter = TextEdit::default();
        self.app_select.set_open(&mut self.layers, false, false);
        self.requested_app_root = None;
        self.begin_load(None, false)
    }

    /// Begin loading discovery for `app_root`. When `keep_apps` is true (UI m3), the previous
    /// app list remains mounted so the `App` Select never unmounts or drops focus.
    pub fn begin_load(&mut self, app_root: Option<String>, keep_apps: bool) -> u64 {
        self.load_seq = self.load_seq.saturating_add(1);
        self.loading = true;
        self.requested_app_root = app_root;
        if !keep_apps {
            self.answer = None;
        }
        self.problem = None;
        self.load_seq
    }

    /// Finish an async load if its sequence number is still current.
    pub fn finish_load(&mut self, seq: u64, answer: ComponentCardsLoadAnswer) {
        if seq != self.load_seq {
            return;
        }
        self.answer = Some(answer);
        self.loading = false;
        self.active = 0;
    }

    /// Switch to another app root in the multi-app selector (resets filter & keeps Select mounted).
    pub fn switch_app(&mut self, app_root: String) -> u64 {
        self.filter = TextEdit::default();
        self.active = 0;
        self.app_select.set_open(&mut self.layers, false, false);
        self.begin_load(Some(app_root), true)
    }

    /// Close the dialog and invalidate any in-flight load.
    pub fn close(&mut self) {
        self.open = false;
        self.dialog.open = false;
        self.app_select.set_open(&mut self.layers, false, false);
        self.load_seq = self.load_seq.saturating_add(1);
    }

    /// The loaded `(apps, discovery)` when `answer` is `Loaded`.
    #[must_use]
    pub fn loaded(&self) -> Option<(&[ComponentCardApp], &DesignComponentDiscovery)> {
        match self.answer.as_ref()? {
            ComponentCardsLoadAnswer::Loaded { apps, discovery } => Some((apps, discovery)),
            ComponentCardsLoadAnswer::Error(_) => None,
        }
    }

    /// Discovery currently displayed (suppressed while `loading` is true).
    #[must_use]
    pub fn active_discovery(&self) -> Option<&DesignComponentDiscovery> {
        if self.loading {
            return None;
        }
        self.loaded().map(|(_, discovery)| discovery)
    }

    /// Current ranked rows for the active `Ok` discovery.
    #[must_use]
    pub fn ranked(&self) -> RankedComponentPickerRows {
        let Some(DesignComponentDiscovery::Ok { files, .. }) = self.active_discovery() else {
            return RankedComponentPickerRows { rows: Vec::new(), unreadable: Vec::new(), hidden: 0 };
        };
        rank_component_picker_rows(files, &self.filter.text)
    }

    /// Active row index clamped into the current ranked list.
    #[must_use]
    pub fn active_index(&self, row_count: usize) -> usize {
        if row_count == 0 { 0 } else { self.active.min(row_count - 1) }
    }

    /// Build the place request for the currently highlighted row (or `explicit`).
    #[must_use]
    pub fn build_place_request(&self, explicit: Option<&PickerRow>) -> Option<ComponentCardPlaceRequest> {
        if self.busy {
            return None;
        }
        let Some(DesignComponentDiscovery::Ok { app_root, .. }) = self.active_discovery() else {
            return None;
        };
        let ranked = self.ranked();
        let chosen = match explicit {
            Some(row) => row,
            None => {
                let idx = self.active_index(ranked.rows.len());
                &ranked.rows.get(idx)?.row
            }
        };
        Some(ComponentCardPlaceRequest {
            app_root: app_root.clone(),
            component_file: chosen.file().to_owned(),
            export_name: match chosen {
                PickerRow::FileAll { .. } => None,
                PickerRow::Card { export_name, .. } => Some(export_name.clone()),
            },
        })
    }

    /// Apply the result of a `place` call. Returns `true` if the picker closed cleanly.
    pub fn apply_place_answer(&mut self, answer: ComponentCardsPlaceAnswer) -> bool {
        self.busy = false;
        match answer {
            ComponentCardsPlaceAnswer::Placed { .. } => {
                self.placed_on_close = true;
                self.problem = None;
                self.close();
                true
            }
            ComponentCardsPlaceAnswer::Error(err) => {
                self.problem = Some(place_error_message(err).to_owned());
                false
            }
        }
    }

    /// Label on the primary confirm button (`"Add N cards"` for `FileAll`, else `"Add"`).
    #[must_use]
    pub fn confirm_label(&self) -> String {
        let ranked = self.ranked();
        let idx = self.active_index(ranked.rows.len());
        match ranked.rows.get(idx).map(|r| &r.row) {
            Some(PickerRow::FileAll { count, .. }) => {
                let noun = if *count == 1 { "card" } else { "cards" };
                format!("Add {count} {noun}")
            }
            _ => "Add".to_owned(),
        }
    }

    /// Currently selected app root for the multi-app Select trigger.
    #[must_use]
    pub fn selected_app_root(&self) -> String {
        if let Some(req) = &self.requested_app_root {
            return req.clone();
        }
        if let Some((apps, discovery)) = self.loaded() {
            let from_discovery = match discovery {
                DesignComponentDiscovery::Ok { app_root, .. } => Some(app_root.as_str()),
                DesignComponentDiscovery::NotReact { app_root, .. }
                | DesignComponentDiscovery::NotSupported { app_root, .. }
                | DesignComponentDiscovery::Unavailable { app_root, .. } => app_root.as_deref(),
            };
            if let Some(root) = from_discovery {
                return root.to_owned();
            }
            if let Some(first) = apps.first() {
                return first.app_root.clone();
            }
        }
        ".".to_owned()
    }
}

/// Shared callback types for [`ComponentCardPickerHooks`].
pub type PickerCloseFn<S> = Rc<dyn Fn(&mut S, &mut Tx)>;
pub type PickerPlaceFn<S> = Rc<dyn Fn(&mut S, ComponentCardPlaceRequest, &mut Tx)>;
pub type PickerAppFn<S> = Rc<dyn Fn(&mut S, String, &mut Tx)>;

/// Host callbacks required to render [`component_card_picker_view`].
pub struct ComponentCardPickerHooks<S> {
    pub state: Rc<dyn Fn(&S) -> &ComponentCardPickerState>,
    pub state_mut: Rc<dyn Fn(&mut S) -> &mut ComponentCardPickerState>,
    pub on_close: PickerCloseFn<S>,
    pub on_place: PickerPlaceFn<S>,
    pub on_switch_app: PickerAppFn<S>,
    pub on_ask_aiden: PickerAppFn<S>,
}

/// Build the Rune `El` for `ComponentCardPicker`. Returns an empty element when closed.
pub fn component_card_picker_view<S: 'static>(
    host: &S,
    hooks: ComponentCardPickerHooks<S>,
    viewport: (f32, f32),
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let st = (hooks.state)(host);
    if !st.open {
        return el();
    }

    let state_mut = hooks.state_mut;
    let on_close = hooks.on_close;
    let on_place = hooks.on_place;
    let on_switch_app = hooks.on_switch_app;
    let on_ask_aiden = hooks.on_ask_aiden;

    let ranked = st.ranked();
    let row_count = ranked.rows.len();
    let active_idx = st.active_index(row_count);
    let current = ranked.rows.get(active_idx).map(|r| r.row.clone());
    let confirm_label = st.confirm_label();

    let mut body = col().w_full().gap(12.0);

    // Multi-app Select stays mounted during app-switch reload (UI m3).
    if let Some((apps, _)) = st.loaded()
        && apps.len() >= 2
    {
        let selected_root = st.selected_app_root();
        let selected_label = apps
            .iter()
            .find(|a| a.app_root == selected_root)
            .map_or_else(|| selected_root.clone(), |a| a.label.clone());
        let selected_idx = apps.iter().position(|a| a.app_root == selected_root).unwrap_or(0);
        let open = {
            let state_mut = Rc::clone(&state_mut);
            move |s: &mut S, open: bool| {
                let st = state_mut(s);
                st.app_select.set_open(&mut st.layers, open, open);
                if open {
                    st.app_select.highlighted = Some(selected_idx);
                }
            }
        };
        let (toggle, by_key) = (open.clone(), open.clone());
        let is_open = st.app_select.open;
        let selected_option = picker_app_option_key(&selected_root);
        let trigger = select_trigger::<S>(
            PICKER_APP_SELECT_KEY,
            "App",
            &selected_label,
            is_open,
            (SelectSize::Default, false),
            move |s: &mut S| toggle(s, !is_open),
            p,
            t,
        )
        .on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            let space = matches!(&ev.key, Key::Text(typed) if typed == " ");
            let opens = space || matches!(ev.key, Key::Enter | Key::Down | Key::Up);
            if opens {
                by_key(s, true);
                tx.focus(selected_option.clone(), true);
            }
            opens
        })
        .w_full();
        body = body.child(trigger);
        if is_open {
            let entries: Vec<MenuEntry> = apps
                .iter()
                .map(|app| MenuEntry::Option {
                    item: MenuItem::new(&app.app_root, &app.label),
                    checked: app.app_root == selected_root,
                })
                .collect();
            let roots: Vec<String> = apps.iter().map(|app| app.app_root.clone()).collect();
            let sm_hover = Rc::clone(&state_mut);
            let sm_key = Rc::clone(&state_mut);
            let (switch, switch_key) = (Rc::clone(&on_switch_app), Rc::clone(&on_switch_app));
            let list = menu(
                PICKER_APP_LIST_KEY,
                PICKER_APP_SELECT_KEY,
                &entries,
                st.app_select.highlighted,
                MenuHandlers {
                    select: Rc::new(move |s: &mut S, root: &str, tx: &mut Tx| {
                        switch(s, root.to_owned(), tx);
                        tx.focus(PICKER_APP_SELECT_KEY, tx.focus_visible());
                    }),
                    highlight: Rc::new(move |s: &mut S, at| sm_hover(s).app_select.hover(at)),
                    dismiss: Box::new(move |s: &mut S, _| open(s, false)),
                },
                m,
                p,
                t,
            )
            .on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
                let st = sm_key(s);
                let did = st.app_select.key(&mut st.layers, &ev.key, &MenuNav::of(&entries), tx.clock() * 1000.0);
                match did {
                    MenuKey::Moved => {
                        if let Some(root) = st.app_select.highlighted.and_then(|at| roots.get(at)) {
                            tx.focus(picker_app_option_key(root), true);
                        }
                    }
                    MenuKey::Activate(at) => {
                        if let Some(root) = roots.get(at) {
                            switch_key(s, root.clone(), tx);
                        }
                        tx.focus(PICKER_APP_SELECT_KEY, true);
                    }
                    MenuKey::Closed => {
                        return_closing_focus(Some(PICKER_APP_SELECT_KEY), &ClosingFocus::default(), true, tx);
                    }
                    MenuKey::Kept | MenuKey::Ignored => {}
                }
                did != MenuKey::Ignored
            });
            body = body.child(list);
        }
    }

    let ok_discovery = match st.active_discovery() {
        Some(DesignComponentDiscovery::Ok { app_root, setup_file, setup_error, files, truncated, .. }) => {
            Some((app_root.clone(), setup_file.clone(), setup_error.clone(), files.clone(), *truncated))
        }
        _ => None,
    };

    if let Some((_, _, _, ref files, _)) = ok_discovery
        && !files.is_empty()
    {
        let (sm_edit, sm_mount) = (Rc::clone(&state_mut), Rc::clone(&state_mut));
        let sm_focus = Rc::clone(&state_mut);
        let sm_key = Rc::clone(&state_mut);
        let pl_key = Rc::clone(&on_place);
        let filter_el = styled_input_with_key::<S>(
            PICKER_FILTER_KEY,
            "Filter component cards",
            Some("combobox"),
            &st.filter,
            "Filter component cards or files",
            st.filter_focused,
            false,
            move |s: &mut S| &mut sm_edit(s).filter,
            move |s: &mut S, on: bool, _tx: &mut Tx| {
                sm_focus(s).filter_focused = on;
            },
            move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
                let p_state = sm_key(s);
                let count = p_state.ranked().rows.len();
                match ev.key {
                    Key::Down => {
                        if count > 0 {
                            let cur = p_state.active_index(count);
                            p_state.active = (cur + 1) % count;
                        }
                        true
                    }
                    Key::Up => {
                        if count > 0 {
                            let cur = p_state.active_index(count);
                            p_state.active = (cur + count - 1) % count;
                        }
                        true
                    }
                    Key::Enter => {
                        if let Some(req) = p_state.build_place_request(None) {
                            pl_key(s, req, tx);
                        }
                        true
                    }
                    _ => false,
                }
            },
            p,
            t,
        )
        .on_mount(move |s: &mut S, tx: &mut Tx| {
            if std::mem::take(&mut sm_mount(s).filter_takes_focus) {
                tx.focus(PICKER_FILTER_KEY, true);
            }
        })
        .w_full();
        body = body.child(filter_el);
    }

    if st.loading || st.answer.is_none() {
        body = body.child(
            text("Reading component cards…")
                .key("component-card-picker-status")
                .role("status")
                .font(t.small)
                .color(p.text2),
        );
    } else if let Some(ComponentCardsLoadAnswer::Error(err)) = &st.answer {
        let msg = match err {
            ComponentCardsLoadError::NoApp => "No Vite or Next.js React app in this workspace",
            ComponentCardsLoadError::Unavailable => place_error_message(ComponentCardsPlaceError::Unavailable),
        };
        body = body
            .child(text(msg).key("component-card-picker-status").role("status").font(t.small).color(p.text2).wrap());
    } else if let Some(
        DesignComponentDiscovery::NotReact { message, .. }
        | DesignComponentDiscovery::NotSupported { message, .. }
        | DesignComponentDiscovery::Unavailable { message, .. },
    ) = st.active_discovery()
    {
        body = body.child(
            text(message.clone())
                .key("component-card-picker-status")
                .role("status")
                .font(t.small)
                .color(p.text2)
                .wrap(),
        );
    } else if let Some((app_root, setup_file, setup_error, files, truncated)) = ok_discovery {
        if files.is_empty() {
            let mut empty_card = col()
                .key("component-card-picker-empty")
                .w_full()
                .gap(10.0)
                .px(12.0)
                .py(12.0)
                .radius(RADII.control)
                .fill(p.control)
                .child(text("No *.canvas.tsx files found in this app yet.").font(t.small).color(p.text2).wrap());
            if st.can_ask_aiden {
                let ask_root = app_root.clone();
                let ask_fn = Rc::clone(&on_ask_aiden);
                let close_fn = Rc::clone(&on_close);
                let ask_btn = Button::<S>::new(PICKER_ASK_AIDEN_KEY, "Ask Aiden to create cards")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        ask_fn(s, ask_root.clone(), tx);
                        close_fn(s, tx);
                    })
                    .build(p, t);
                empty_card = empty_card.child(row().child(ask_btn));
            }
            body = body.child(empty_card);
        } else {
            if !ranked.rows.is_empty() {
                let mut listbox = col()
                    .key(PICKER_LISTBOX_KEY)
                    .role("listbox")
                    .label("Component cards")
                    .w_full()
                    .max_h((viewport.1 * 0.48).min(320.0))
                    .scroll(ScrollSpec::default());
                for (at, entry) in ranked.rows.iter().enumerate() {
                    let selected = at == active_idx;
                    let title_font = if entry.row.is_file_all() { t.strong } else { t.regular };
                    let sm_opt = Rc::clone(&state_mut);
                    let (sm_add, place, chosen) = (Rc::clone(&state_mut), Rc::clone(&on_place), entry.row.clone());
                    let mut opt = col()
                        .key(picker_option_key(at))
                        .role("option")
                        .label(entry.row.title().to_owned())
                        .focus_selected(selected)
                        .w_full()
                        .min_h(36.0)
                        .px(10.0)
                        .py(6.0)
                        .gap(2.0)
                        .radius(RADII.menu)
                        .fill(if selected { p.control } else { aiden_ui::pal::CLEAR })
                        .hover_fill(p.list_hover)
                        .on_press(move |s: &mut S| {
                            sm_opt(s).active = at;
                        })
                        .on_double_press(move |s: &mut S, tx: &mut Tx| {
                            if let Some(request) = sm_add(s).build_place_request(Some(&chosen)) {
                                place(s, request, tx);
                            }
                        })
                        .child(match_text_el(entry.row.title(), &entry.ranges, title_font, p));
                    if !entry.row.detail().is_empty() {
                        opt = opt.child(
                            text(entry.row.detail().to_owned())
                                .font(t.small.mono())
                                .color(p.text2)
                                .truncate()
                                .min_w(0.0),
                        );
                    }
                    listbox = listbox.child(opt);
                }
                body = body.child(listbox);
            } else if ranked.unreadable.is_empty() {
                body = body.child(
                    text("No matching component cards.")
                        .key("component-card-picker-no-match")
                        .role("status")
                        .font(t.small)
                        .color(p.text2)
                        .px(10.0)
                        .py(12.0),
                );
            }

            if !ranked.unreadable.is_empty() {
                let warn = p.status(Tone::Warning);
                let mut unreadable_list = col().w_full().gap(4.0);
                for entry in &ranked.unreadable {
                    let row_el = col()
                        .key(picker_unreadable_key(&entry.file))
                        .w_full()
                        .gap(2.0)
                        .px(10.0)
                        .py(6.0)
                        .radius(RADII.menu)
                        .fill(warn.surface)
                        .child(text(entry.file.clone()).font(t.small.mono()).color(p.text).truncate().min_w(0.0))
                        .child(
                            text("Couldn't read exports in this file. Check for a syntax error.")
                                .font(t.small)
                                .color(p.text2)
                                .wrap(),
                        );
                    unreadable_list = unreadable_list.child(row_el);
                }
                body = body.child(unreadable_list);
            }

            if ranked.hidden > 0 {
                body =
                    body.child(text(format!("{} more: refine the filter", ranked.hidden)).font(t.small).color(p.text2));
            }
            if truncated {
                body = body.child(
                    text("Not every file is listed: refine your canvas files or ask Aiden.")
                        .font(t.small)
                        .color(p.text2)
                        .wrap(),
                );
            }
            if let Some(setup) = setup_file {
                body = body.child(
                    text(format!("Setup wrapper: {setup}"))
                        .key("component-card-picker-setup")
                        .font(t.small)
                        .color(p.text3)
                        .truncate()
                        .min_w(0.0),
                );
            }
            if setup_error.as_deref() == Some("board-setup-duplicate-react") {
                body = body.child(
                    text("Skipped workspace-root .aiden/canvas/setup.* because it resolves a different React copy than this app.")
                        .role("note")
                        .font(t.small)
                        .color(p.status(Tone::Warning).ink)
                        .wrap(),
                );
            }
        }
    }

    if let Some(problem) = &st.problem {
        body = body.child(
            text(problem.clone())
                .key("component-card-picker-problem")
                .role("alert")
                .font(t.small)
                .color(p.status(Tone::Red).ink)
                .wrap(),
        );
    }

    let close_cancel = Rc::clone(&on_close);
    let cancel_btn = Button::<S>::new(PICKER_CANCEL_KEY, "Cancel")
        .variant(Variant::Filled)
        .size(Size::Medium)
        .disabled(st.busy)
        .on_press(move |s: &mut S, tx: &mut Tx| close_cancel(s, tx))
        .build(p, t);

    let confirm_disabled = current.is_none() || st.busy;
    let sm_confirm = Rc::clone(&state_mut);
    let pl_confirm = Rc::clone(&on_place);
    let confirm_btn = Button::<S>::new(PICKER_CONFIRM_KEY, confirm_label)
        .variant(Variant::Accent)
        .size(Size::Medium)
        .disabled(confirm_disabled)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            let req = sm_confirm(s).build_place_request(None);
            if let Some(req) = req {
                pl_confirm(s, req, tx);
            }
        })
        .build(p, t);

    let footer = row().gap(8.0).child(cancel_btn).child(confirm_btn);

    let close_dismiss = Rc::clone(&on_close);
    dialog(
        DialogFrame {
            key: PICKER_DIALOG_KEY,
            title: "Add component cards",
            description: None,
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &st.dialog,
        body,
        Some(footer),
        move |s: &mut S, tx: &mut Tx| close_dismiss(s, tx),
        m,
        p,
        t,
    )
}
