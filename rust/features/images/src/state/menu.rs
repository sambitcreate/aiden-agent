//! The one menu, or the one filter's options, open at a time.

use aiden_ui::components::overlay::{MenuEntry, MenuItem, MenuKey, MenuNav, MenuState};
use rune::Key;

use super::ImagesUi;
use crate::core::library::{FacetOption, LibrarySort};
use crate::core::viewer::reveal_label;
use crate::host::Ctx;

/// Which of All Images' filters a listbox sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterKind {
    Workflow,
    Model,
    Sort,
}

impl FilterKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Workflow => "Workflow",
            Self::Model => "Model",
            Self::Sort => "Sort",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuKind {
    /// A workflow card's More actions.
    Card { workflow_id: String },
    /// A library thumbnail's right-click menu.
    Tile { asset_id: String },
    /// An Output thumbnail's right-click menu.
    Thumb { asset_id: String },
    /// A Generate node's model picker.
    Model { node_id: String },
    /// One of All Images' filters.
    Filter(FilterKind),
}

/// The open menu's key; its rows are `{MENU_KEY}-{id}`.
pub const MENU_KEY: &str = "images-menu";

/// The open menu.
#[derive(Debug)]
pub struct OpenMenu {
    pub kind: MenuKind,
    /// What it opened from, which takes focus back.
    pub trigger: String,
    /// Where a right-click opened it, in window points.
    pub at: Option<(f32, f32)>,
    pub state: MenuState,
}

/// A filter's options as (value, label), the chosen value, and the trigger's text.
pub struct FilterOptions {
    pub options: Vec<(String, String)>,
    pub value: String,
}

impl FilterOptions {
    /// The chosen option's label.
    pub fn text(&self) -> &str {
        self.options.iter().find(|(value, _)| *value == self.value).map_or("", |(_, label)| label.as_str())
    }
}

/// Facet keys are workflow ids, `:deleted` or `provider::model`, so this never collides.
const ALL: &str = "*";

fn facet(all: &str, total: usize, facets: Vec<FacetOption>, chosen: Option<&str>) -> FilterOptions {
    let mut options = vec![(ALL.to_owned(), format!("{all} ({total})"))];
    options.extend(facets.into_iter().map(|facet| (facet.key, format!("{} ({})", facet.label, facet.count))));
    // A choice whose images are all gone stays selectable, so the trigger still names it.
    if let Some(chosen) = chosen
        && !options.iter().any(|(value, _)| value == chosen)
    {
        options.push((chosen.to_owned(), "No longer available (0)".to_owned()));
    }
    FilterOptions { options, value: chosen.unwrap_or(ALL).to_owned() }
}

impl ImagesUi {
    /// A filter's options, with counts that follow the other filter and the search.
    pub fn filter_options(&self, kind: FilterKind) -> Option<FilterOptions> {
        let home = self.home.as_ref()?;
        let filters = &home.library.filters;
        let facets = || crate::core::library::library_facets(&home.gallery.items, filters, &home.models);
        Some(match kind {
            FilterKind::Workflow => {
                let facets = facets();
                facet("All Workflows", facets.workflow_total, facets.workflows, filters.workflow.as_deref())
            }
            FilterKind::Model => {
                let facets = facets();
                facet("All Models", facets.model_total, facets.models, filters.model.as_deref())
            }
            FilterKind::Sort => FilterOptions {
                options: vec![
                    ("newest".to_owned(), "Newest First".to_owned()),
                    ("oldest".to_owned(), "Oldest First".to_owned()),
                ],
                value: if filters.sort == LibrarySort::Oldest { "oldest" } else { "newest" }.to_owned(),
            },
        })
    }

    /// The open menu's rows. A filter's are its options, as radio rows.
    pub fn menu_entries(&self) -> Vec<MenuEntry> {
        let Some(open) = &self.menu else { return Vec::new() };
        let item = |id: &str, label: &str| MenuEntry::Item(MenuItem::new(id, label));
        let image =
            || vec![item("save", "Save…"), item("copy", "Copy Image"), item("reveal", reveal_label(self.is_mac))];
        match &open.kind {
            MenuKind::Card { .. } => {
                vec![item("rename", "Rename…"), item("duplicate", "Duplicate"), item("delete", "Delete…")]
            }
            MenuKind::Thumb { .. } => image(),
            MenuKind::Tile { asset_id } => {
                let available = self.library_item(asset_id).is_some_and(|item| self.can_open_workflow(item));
                let mut rows = image();
                rows.push(MenuEntry::Separator);
                rows.push(MenuEntry::Item(MenuItem::new("open-workflow", "Open Workflow").disabled(!available)));
                rows
            }
            MenuKind::Model { node_id } => self.model_entries(node_id),
            MenuKind::Filter(kind) => self.filter_options(*kind).map_or_else(Vec::new, |filter| {
                let value = filter.value;
                filter
                    .options
                    .into_iter()
                    .map(|(id, label)| MenuEntry::Radio { checked: id == value, item: MenuItem::new(&id, &label) })
                    .collect()
            }),
        }
    }

    /// The configured models under their providers, in the order they are listed.
    fn model_entries(&self, node_id: &str) -> Vec<MenuEntry> {
        let Some(editor) = &self.editor else { return Vec::new() };
        let chosen = editor.node_model(node_id);
        let mut providers: Vec<&str> = Vec::new();
        for option in &editor.models {
            if !providers.contains(&option.provider_label.as_str()) {
                providers.push(&option.provider_label);
            }
        }
        let mut rows = Vec::new();
        for provider in providers {
            rows.push(MenuEntry::Label(provider.to_owned()));
            for (index, option) in editor.models.iter().enumerate().filter(|(_, o)| o.provider_label == provider) {
                let mut item = MenuItem::new(&index.to_string(), &option.label);
                item.icon = crate::views::marks::option_logo(option).map(|logo| &logo.icon);
                let checked = chosen.is_some_and(|model| model.provider == option.provider && model.id == option.model);
                rows.push(MenuEntry::Radio { item, checked });
            }
        }
        rows
    }

    pub fn open_menu(&mut self, kind: MenuKind, trigger: &str, at: Option<(f32, f32)>, cx: &mut Ctx<'_>) {
        self.close_menu(false, cx);
        self.menu = Some(OpenMenu { kind: kind.clone(), trigger: trigger.to_owned(), at, state: MenuState::new() });
        let entries = self.menu_entries();
        // A listbox opens on its chosen option; a menu opened from the keyboard on its first row.
        let chosen = entries.iter().position(|entry| matches!(entry, MenuEntry::Radio { checked: true, .. }));
        let first = entries.iter().position(MenuEntry::navigable);
        if let Some(open) = &mut self.menu {
            open.state.set_open(cx.layers, true, false);
            open.state.highlighted = match kind {
                MenuKind::Filter(_) => chosen.or(first),
                _ if cx.by_keys => first,
                _ => None,
            };
        }
        self.focus_menu();
    }

    /// Focus follows the highlighted row, or rests on the menu itself.
    fn focus_menu(&mut self) {
        let Some(open) = &self.menu else { return };
        let entries = self.menu_entries();
        let item = match open.state.highlighted.and_then(|row| entries.get(row)) {
            Some(MenuEntry::Item(item) | MenuEntry::Radio { item, .. }) => Some(item),
            _ => None,
        };
        let key = item.map_or_else(|| MENU_KEY.to_owned(), |item| format!("{MENU_KEY}-{}", item.id));
        self.out.focus(key, true);
    }

    /// Closes the menu; `refocus` gives its trigger focus back.
    pub fn close_menu(&mut self, refocus: bool, cx: &mut Ctx<'_>) {
        let Some(mut open) = self.menu.take() else { return };
        open.state.set_open(cx.layers, false, false);
        if refocus {
            self.out.focus(open.trigger, cx.by_keys);
        }
    }

    pub fn menu_highlight(&mut self, row: Option<usize>) {
        if let Some(open) = &mut self.menu {
            open.state.hover(row);
        }
    }

    /// A key inside the open menu.
    pub fn menu_key(&mut self, key: &Key, cx: &mut Ctx<'_>) -> bool {
        let entries = self.menu_entries();
        let rows = MenuNav::of(&entries);
        let Some(open) = &mut self.menu else { return false };
        match open.state.key(cx.layers, key, &rows, cx.now as f64) {
            MenuKey::Ignored => false,
            MenuKey::Moved => {
                self.focus_menu();
                true
            }
            MenuKey::Kept => true,
            MenuKey::Closed => {
                self.close_menu(true, cx);
                true
            }
            MenuKey::Activate(index) => {
                let id = match &entries[index] {
                    MenuEntry::Item(item) | MenuEntry::Radio { item, .. } => item.id.clone(),
                    _ => return true,
                };
                self.menu_select(&id, cx);
                true
            }
        }
    }

    pub fn menu_select(&mut self, id: &str, cx: &mut Ctx<'_>) {
        let Some(kind) = self.menu.as_ref().map(|open| open.kind.clone()) else { return };
        self.close_menu(true, cx);
        match kind {
            MenuKind::Card { workflow_id } => self.card_action(&workflow_id, id, cx),
            MenuKind::Tile { asset_id } | MenuKind::Thumb { asset_id } => match id {
                "save" => self.save_as(&asset_id),
                "copy" => self.copy(&asset_id),
                "reveal" => self.reveal(&asset_id),
                _ => self.open_item_workflow(&asset_id),
            },
            MenuKind::Model { node_id } => self.pick_model(&node_id, id, cx),
            MenuKind::Filter(kind) => self.set_filter(kind, (id != ALL).then(|| id.to_owned())),
        }
    }
}
