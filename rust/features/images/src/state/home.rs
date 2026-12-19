//! The Images home: the workflows and All Images (`images-home.tsx`, `image-library.tsx`).

use std::collections::{BTreeMap, BTreeSet};

use aiden_create_images::ipc_types::{
    CreateWorkflowRequest, DeleteWorkflowFailure, GalleryItem, MutateWorkflowRequest, MutateWorkflowResponse,
};
use aiden_create_images::port::ImageModelOption;
use aiden_create_images::schema::{IMAGE_WORKFLOW_LIMITS, WorkflowSummary};
use aiden_create_images::templates::ImageWorkflowTemplate;
use aiden_ui::components::overlay::DialogState;
use aiden_ui::layers::LayerStack;
use rune::TextEdit;

use super::gallery::Gallery;
use super::menu::FilterKind;
use super::viewer::ViewerSource;
use super::{ImagesUi, Outbox, Pending, SOMETHING_WENT_WRONG};
use crate::core::library::{
    GridKey, LibraryDaySection, LibraryFilters, LibrarySort, filter_library, workflow_available,
};
use crate::core::utf16_prefix;
use crate::host::{Ctx, HomeView, ImagesEffect, ImagesReply, ImagesRequest, ImagesRoute};

/// Tiles shown before Show more.
pub const LIBRARY_PAGE_SIZE: usize = 80;
/// The grid's smallest tile and its gap.
pub const LIBRARY_TILE_MIN: f32 = 132.0;
pub const LIBRARY_TILE_GAP: f32 = 6.0;

/// What a home request was for.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum HomeReply {
    Listed,
    Models,
    Created,
    Mutated(Change),
    /// The list re-read after a change that answered this.
    Changed(Change, MutateWorkflowResponse),
}

/// A change to the workflow list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Rename,
    Duplicate,
    Delete,
}

impl Change {
    const fn failed(self) -> &'static str {
        match self {
            Self::Rename => "That workflow could not be renamed.",
            Self::Duplicate => "That workflow could not be duplicated.",
            Self::Delete => "That workflow could not be deleted.",
        }
    }
}

const fn refused(reason: DeleteWorkflowFailure) -> &'static str {
    match reason {
        DeleteWorkflowFailure::Busy => "Stop the run first, then delete this workflow.",
        DeleteWorkflowFailure::NotFound => "This workflow no longer exists.",
    }
}

/// The workflow being renamed and its new name.
#[derive(Debug)]
pub struct Renaming {
    pub workflow: WorkflowSummary,
    pub title: TextEdit,
}

/// All Images' search, filters and place.
#[derive(Debug, Default)]
pub struct Library {
    /// The search box; `filters.query` follows it.
    pub search: TextEdit,
    pub filters: LibraryFilters,
    /// The grid's one tab stop.
    pub focus_index: usize,
    /// How many tiles show, while the list stays the one it was asked for.
    pages: Option<(String, usize)>,
    /// The grid's width, for moving by rows.
    pub grid_width: f32,
}

impl Library {
    fn changed(&mut self) {
        self.focus_index = 0;
    }

    /// The number of tiles to show of `count`, from a list with this signature.
    pub fn visible_count(&self, count: usize, signature: &str) -> usize {
        let limit = match &self.pages {
            Some((of, limit)) if of == signature => *limit,
            _ => LIBRARY_PAGE_SIZE,
        };
        limit.max(self.focus_index + 1).min(count)
    }

    pub fn show_more(&mut self, count: usize, signature: &str) {
        let shown = self.visible_count(count, signature).max(LIBRARY_PAGE_SIZE);
        self.pages = Some((signature.to_owned(), shown + LIBRARY_PAGE_SIZE));
    }

    /// The columns the grid lays out at its width.
    pub fn columns(&self) -> usize {
        (((self.grid_width + LIBRARY_TILE_GAP) / (LIBRARY_TILE_MIN + LIBRARY_TILE_GAP)).floor() as usize).max(1)
    }
}

/// What makes a list the same one: paging starts over when it changes.
pub fn list_signature(sections: &[LibraryDaySection<'_>], count: usize) -> String {
    let id = |entry: Option<&crate::core::gallery::GalleryEntry<'_>>| {
        entry.map_or("", |e| e.item.asset_id.as_str()).to_owned()
    };
    let first = id(sections.first().and_then(|section| section.entries.first()));
    let last = id(sections.last().and_then(|section| section.entries.last()));
    let shape: Vec<String> = sections.iter().map(|s| format!("{}:{}", s.key, s.entries.len())).collect();
    format!("{count}|{first}|{last}|{}", shape.join(","))
}

/// The tile a key moves to across day sections of these sizes, when `visible` tiles show.
pub fn move_across_sections(
    sizes: &[usize],
    visible: usize,
    from: usize,
    key: GridKey,
    columns: usize,
) -> Option<usize> {
    let last = visible.checked_sub(1)?;
    let current = from.min(last);
    let mut starts = Vec::with_capacity(sizes.len());
    let mut total = 0;
    for size in sizes {
        starts.push(total);
        total += size;
    }
    let section = starts.iter().rposition(|start| *start <= current)?;
    let (start, size) = (starts[section], sizes[section]);
    let (row, col) = ((current - start) / columns, (current - start) % columns);
    Some(match key {
        GridKey::Home => 0,
        GridKey::End => last,
        GridKey::Left => current.saturating_sub(1),
        GridKey::Right => (current + 1).min(last),
        GridKey::Down if (row + 1) * columns < size => start + ((row + 1) * columns + col).min(size - 1),
        GridKey::Down => match sizes.get(section + 1) {
            Some(next) if *next > 0 => starts[section + 1] + col.min(next - 1),
            _ => current,
        },
        GridKey::Up if row > 0 => start + (row - 1) * columns + col,
        GridKey::Up => match section.checked_sub(1) {
            Some(above) if sizes[above] > 0 => {
                let bottom = (sizes[above] - 1) / columns * columns;
                starts[above] + (bottom + col).min(sizes[above] - 1)
            }
            _ => current,
        },
    })
}

#[derive(Debug)]
pub struct Home {
    pub(crate) epoch: u64,
    pub view: HomeView,
    /// `None` until the first read.
    pub workflows: Option<Vec<WorkflowSummary>>,
    image_counts: BTreeMap<String, usize>,
    pub error: Option<String>,
    /// Display names only: without them, models show by id.
    pub models: Vec<ImageModelOption>,
    pub gallery: Gallery,
    pub library: Library,
    pub renaming: Option<Renaming>,
    pub rename_dialog: DialogState,
    pub deleting: Option<WorkflowSummary>,
    pub delete_dialog: DialogState,
}

impl Home {
    pub(crate) fn open(view: HomeView, out: &mut Outbox) -> Self {
        let epoch = out.next();
        out.send(Pending::Home(epoch, HomeReply::Listed), ImagesRequest::List);
        out.send(Pending::Home(epoch, HomeReply::Models), ImagesRequest::ListModels);
        Self {
            epoch,
            view,
            workflows: None,
            image_counts: BTreeMap::new(),
            error: None,
            models: Vec::new(),
            gallery: Gallery::open(None, out),
            library: Library::default(),
            renaming: None,
            rename_dialog: DialogState::new(),
            deleting: None,
            delete_dialog: DialogState::new(),
        }
    }

    /// The other view; All Images starts with no filters each time.
    pub(crate) fn show(&mut self, view: HomeView) {
        self.view = view;
        self.library = Library::default();
    }

    pub(crate) fn close(&mut self, layers: &mut LayerStack) {
        self.rename_dialog.close(layers);
        self.delete_dialog.close(layers);
    }

    /// The workflows that exist now, or `None` while they are loading.
    pub fn live_workflow_ids(&self) -> Option<BTreeSet<String>> {
        self.workflows.as_ref().map(|workflows| workflows.iter().map(|workflow| workflow.id.clone()).collect())
    }

    /// How many images deleting a workflow deletes.
    pub fn image_count(&self, workflow_id: &str) -> usize {
        self.image_counts.get(workflow_id).copied().unwrap_or(0)
    }

    /// What the filters show, in order.
    pub fn shown(&self) -> Vec<&GalleryItem> {
        filter_library(&self.gallery.items, &self.library.filters, &self.models)
    }

    pub(crate) fn deliver(
        &mut self,
        what: HomeReply,
        answer: Result<ImagesReply, String>,
        out: &mut Outbox,
        cx: &mut Ctx<'_>,
    ) {
        match (what, answer) {
            (HomeReply::Models, Ok(ImagesReply::Models(models))) => self.models = models,
            (HomeReply::Models, _) => {}
            (HomeReply::Created, Ok(ImagesReply::Created(id))) => {
                out.effect(ImagesEffect::Open { route: ImagesRoute::Workflow(id), replace: false });
            }
            (HomeReply::Mutated(change), answer) => {
                let result = match answer {
                    Ok(ImagesReply::Mutated(result)) => result,
                    _ => MutateWorkflowResponse::default(),
                };
                // Refresh first: a successful reload clears the error, so a refusal lands after it.
                out.send(Pending::Home(self.epoch, HomeReply::Changed(change, result)), ImagesRequest::List);
            }
            (HomeReply::Changed(change, result), answer) => {
                self.listed(answer);
                if result.ok {
                    // Library items carry workflow titles.
                    if change != Change::Duplicate {
                        self.gallery.refresh(out);
                    }
                } else {
                    self.error = Some(result.reason.map_or(change.failed(), refused).to_owned());
                }
                match change {
                    Change::Rename => self.close_rename(cx.layers),
                    Change::Delete => self.close_delete(cx.layers),
                    Change::Duplicate => {}
                }
            }
            (HomeReply::Listed, answer) => self.listed(answer),
            (HomeReply::Created, Err(message)) => self.error = Some(message),
            (HomeReply::Created, Ok(_)) => self.error = Some(SOMETHING_WENT_WRONG.to_owned()),
        }
    }

    fn listed(&mut self, answer: Result<ImagesReply, String>) {
        match answer {
            Ok(ImagesReply::List(listed)) => {
                self.workflows = Some(listed.workflows);
                self.image_counts = listed.image_counts;
                self.error = None;
            }
            Ok(_) => self.error = Some(SOMETHING_WENT_WRONG.to_owned()),
            Err(message) => self.error = Some(message),
        }
    }

    fn close_rename(&mut self, layers: &mut LayerStack) {
        self.renaming = None;
        self.rename_dialog.busy = false;
        self.rename_dialog.close(layers);
    }

    fn close_delete(&mut self, layers: &mut LayerStack) {
        self.deleting = None;
        self.delete_dialog.busy = false;
        self.delete_dialog.close(layers);
    }
}

/// The key of a workflow card's More actions button.
pub fn card_menu_key(workflow_id: &str) -> String {
    format!("images-card-menu-{workflow_id}")
}

/// The key of a library thumbnail.
pub fn tile_key(asset_id: &str) -> String {
    format!("images-tile-{asset_id}")
}

impl ImagesUi {
    pub fn open_workflow(&mut self, workflow_id: &str) {
        let route = ImagesRoute::Workflow(workflow_id.to_owned());
        self.out.effect(ImagesEffect::Open { route, replace: false });
    }

    /// Replaces the route, so Back leaves Images instead of stepping through views, and Back from a
    /// workflow returns to this view.
    pub fn change_view(&mut self, view: HomeView) {
        if self.home.as_ref().is_some_and(|home| home.view != view) {
            self.out.effect(ImagesEffect::Open { route: ImagesRoute::Home(view), replace: true });
        }
    }

    pub fn create_workflow(&mut self, template: ImageWorkflowTemplate) {
        let Some(home) = &self.home else { return };
        let request = ImagesRequest::Create(CreateWorkflowRequest { template, title: None });
        self.out.send(Pending::Home(home.epoch, HomeReply::Created), request);
    }

    fn mutate(&mut self, change: Change, request: MutateWorkflowRequest) {
        let Some(home) = &self.home else { return };
        self.out.send(Pending::Home(home.epoch, HomeReply::Mutated(change)), ImagesRequest::Mutate(request));
    }

    pub(super) fn card_action(&mut self, workflow_id: &str, action: &str, cx: &mut Ctx<'_>) {
        let Some(home) = &mut self.home else { return };
        let listed = home.workflows.iter().flatten().find(|workflow| workflow.id == workflow_id);
        let Some(workflow) = listed.cloned() else { return };
        let opener = card_menu_key(workflow_id);
        match action {
            "rename" => {
                let title = TextEdit::new(workflow.title.clone());
                home.renaming = Some(Renaming { workflow, title });
                home.rename_dialog.open(cx.layers, Some(&opener));
                self.out.focus(RENAME_INPUT_KEY, true);
            }
            "delete" => {
                home.deleting = Some(workflow);
                home.delete_dialog.open(cx.layers, Some(&opener));
            }
            _ => self.mutate(Change::Duplicate, MutateWorkflowRequest::Duplicate { workflow_id: workflow.id }),
        }
    }

    /// Keeps the new name inside what a title may hold.
    pub fn rename_edited(&mut self) {
        if let Some(renaming) = self.home.as_mut().and_then(|home| home.renaming.as_mut()) {
            let bounded = utf16_prefix(&renaming.title.text, IMAGE_WORKFLOW_LIMITS.max_title_length).to_owned();
            if bounded.len() < renaming.title.text.len() {
                renaming.title.replace_text(bounded);
            }
        }
    }

    pub fn confirm_rename(&mut self) {
        let Some(home) = self.home.as_mut().filter(|home| !home.rename_dialog.busy) else { return };
        let Some(renaming) = &home.renaming else { return };
        let title = renaming.title.text.trim().to_owned();
        if title.is_empty() {
            return;
        }
        let workflow_id = renaming.workflow.id.clone();
        home.rename_dialog.busy = true;
        self.mutate(Change::Rename, MutateWorkflowRequest::Rename { workflow_id, title });
    }

    pub fn cancel_rename(&mut self, cx: &mut Ctx<'_>) {
        if let Some(home) = &mut self.home {
            home.close_rename(cx.layers);
        }
    }

    pub fn confirm_delete(&mut self) {
        let Some(home) = self.home.as_mut().filter(|home| !home.delete_dialog.busy) else { return };
        let Some(workflow_id) = home.deleting.as_ref().map(|workflow| workflow.id.clone()) else { return };
        home.delete_dialog.busy = true;
        self.mutate(Change::Delete, MutateWorkflowRequest::Delete { workflow_id });
    }

    pub fn cancel_delete(&mut self, cx: &mut Ctx<'_>) {
        if let Some(home) = &mut self.home {
            home.close_delete(cx.layers);
        }
    }

    /// The search box changed.
    pub fn search_edited(&mut self) {
        if let Some(home) = &mut self.home
            && home.library.filters.query != home.library.search.text
        {
            home.library.filters.query = home.library.search.text.clone();
            home.library.changed();
        }
    }

    /// Escape in the search box; false when there is nothing to clear.
    pub fn clear_search(&mut self) -> bool {
        let Some(home) = self.home.as_mut().filter(|home| !home.library.search.text.is_empty()) else { return false };
        home.library.search.replace_text("");
        self.search_edited();
        true
    }

    pub(super) fn set_filter(&mut self, kind: FilterKind, value: Option<String>) {
        let Some(home) = &mut self.home else { return };
        let filters = &mut home.library.filters;
        match kind {
            FilterKind::Workflow => filters.workflow = value,
            FilterKind::Model => filters.model = value,
            FilterKind::Sort => {
                filters.sort =
                    if value.as_deref() == Some("oldest") { LibrarySort::Oldest } else { LibrarySort::Newest };
            }
        }
        home.library.changed();
    }

    /// Clears the search and the filters, and keeps the sort.
    pub fn clear_filters(&mut self) {
        if let Some(home) = &mut self.home {
            let sort = home.library.filters.sort;
            home.library.filters = LibraryFilters { sort, ..LibraryFilters::default() };
            home.library.search.replace_text("");
            home.library.changed();
        }
    }

    pub fn library_item(&self, asset_id: &str) -> Option<&GalleryItem> {
        self.home.as_ref()?.gallery.items.iter().find(|item| item.asset_id == asset_id)
    }

    pub fn can_open_workflow(&self, item: &GalleryItem) -> bool {
        self.home.as_ref().is_some_and(|home| workflow_available(item, home.live_workflow_ids().as_ref()))
    }

    pub(super) fn open_item_workflow(&mut self, asset_id: &str) {
        let Some(item) = self.library_item(asset_id).filter(|item| self.can_open_workflow(item)) else { return };
        let workflow_id = item.workflow_id.clone();
        self.open_workflow(&workflow_id);
    }

    /// Moves the grid's tab stop, and focus with it.
    pub fn move_tile(&mut self, sizes: &[usize], visible: usize, from: usize, key: GridKey) {
        let Some(home) = &mut self.home else { return };
        let Some(next) = move_across_sections(sizes, visible, from, key, home.library.columns()) else { return };
        home.library.focus_index = next;
        if let Some(item) = home.shown().get(next) {
            let key = tile_key(&item.asset_id);
            self.out.focus(key, true);
        }
    }

    pub fn library_measured(&mut self, width: f32) {
        if let Some(home) = &mut self.home {
            home.library.grid_width = width;
        }
    }

    /// A thumbnail took focus.
    pub fn tile_focused(&mut self, index: usize) {
        if let Some(home) = &mut self.home {
            home.library.focus_index = index;
        }
    }

    pub fn show_more(&mut self, count: usize, signature: &str) {
        if let Some(home) = &mut self.home {
            home.library.show_more(count, signature);
        }
    }

    pub fn save_shown(&mut self) {
        let Some(home) = &self.home else { return };
        let selection = crate::core::library::save_all_selection(&home.shown());
        self.save_all(selection.asset_ids);
    }

    pub fn view_library(&mut self, asset_id: &str, cx: &mut Ctx<'_>) {
        self.view_image(ViewerSource::Library, asset_id, Some(&tile_key(asset_id)), cx);
    }
}

/// The rename dialog's field.
pub const RENAME_INPUT_KEY: &str = "images-rename-input";
