//! Behind the Images home: the All Images library's search, filters, sort and day sections, Save
//! All's cap, its grid's arrow keys, and each workflow card's newest image
//! (`renderer/images/library-core.ts`).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use aiden_create_images::ipc_types::{GalleryItem, SAVE_ALL_MAX_IMAGES};
use aiden_create_images::port::ImageModelOption;
use aiden_shared::js::locale_compare;

use super::gallery::GalleryEntry;
use super::viewer::model_names;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LibrarySort {
    #[default]
    Newest,
    Oldest,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LibraryFilters {
    pub query: String,
    /// A workflow facet key (see [`workflow_facet_key`]), or `None` for every workflow.
    pub workflow: Option<String>,
    /// A model facet key (see [`model_facet_key`]), or `None` for every model.
    pub model: Option<String>,
    pub sort: LibrarySort,
}

/// Images of workflows that no longer exist share one facet. Workflow ids never contain a colon.
pub const DELETED_WORKFLOWS_FACET: &str = ":deleted";

pub fn workflow_facet_key(item: &GalleryItem) -> &str {
    if item.workflow_title.is_none() { DELETED_WORKFLOWS_FACET } else { &item.workflow_id }
}

pub fn model_facet_key(item: &GalleryItem) -> String {
    format!("{}::{}", item.provider, item.model)
}

/// What a search looks through, joined by newlines so a term never matches across two fields.
fn search_text(item: &GalleryItem, models: &[ImageModelOption]) -> String {
    let (label, _) = model_names(&item.provider, &item.model, models);
    [item.prompt.as_deref(), Some(&item.model), label, item.workflow_title.as_deref(), item.node_title.as_deref()]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Facet {
    Workflow,
    Model,
}

struct Matcher<'a> {
    terms: Vec<String>,
    workflow: Option<&'a str>,
    model: Option<&'a str>,
    models: &'a [ImageModelOption],
}

impl<'a> Matcher<'a> {
    fn new(filters: &'a LibraryFilters, models: &'a [ImageModelOption], skip: Option<Facet>) -> Self {
        Self {
            terms: filters.query.to_lowercase().split_whitespace().map(str::to_owned).collect(),
            workflow: filters.workflow.as_deref().filter(|_| skip != Some(Facet::Workflow)),
            model: filters.model.as_deref().filter(|_| skip != Some(Facet::Model)),
            models,
        }
    }

    fn matches(&self, item: &GalleryItem) -> bool {
        if self.workflow.is_some_and(|key| key != workflow_facet_key(item))
            || self.model.is_some_and(|key| key != model_facet_key(item))
        {
            return false;
        }
        if self.terms.is_empty() {
            return true;
        }
        let text = search_text(item, self.models);
        self.terms.iter().all(|term| text.contains(term))
    }
}

/// The images the library shows: every search term found in the item's prompt, model, workflow title
/// or node title, within the chosen workflow and model, newest or oldest first. Images that finished
/// at the same moment keep the gallery's order.
pub fn filter_library<'a>(
    items: &'a [GalleryItem],
    filters: &LibraryFilters,
    models: &[ImageModelOption],
) -> Vec<&'a GalleryItem> {
    let matcher = Matcher::new(filters, models, None);
    let mut matched: Vec<&GalleryItem> = items.iter().filter(|item| matcher.matches(item)).collect();
    matched.sort_by(|a, b| match filters.sort {
        LibrarySort::Newest => b.created_at.cmp(&a.created_at),
        LibrarySort::Oldest => a.created_at.cmp(&b.created_at),
    });
    matched
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FacetOption {
    pub key: String,
    pub label: String,
    pub count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LibraryFacets {
    pub workflows: Vec<FacetOption>,
    pub models: Vec<FacetOption>,
    /// What "All" would show for each.
    pub workflow_total: usize,
    pub model_total: usize,
}

fn tally(
    items: &[GalleryItem],
    matcher: &Matcher<'_>,
    describe: impl Fn(&GalleryItem) -> (String, String),
) -> (Vec<FacetOption>, usize) {
    let mut options: Vec<FacetOption> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();
    let mut total = 0;
    for item in items.iter().filter(|item| matcher.matches(item)) {
        total += 1;
        let (key, label) = describe(item);
        if let Some(option) = positions.get(&key).and_then(|at| options.get_mut(*at)) {
            option.count += 1;
        } else {
            positions.insert(key.clone(), options.len());
            options.push(FacetOption { key, label, count: 1 });
        }
    }
    options.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| locale_compare(&a.label, &b.label)));
    (options, total)
}

/// The workflow and model choices with how many images each would show. Each facet counts within the
/// search and the other facet, so picking a workflow narrows the model counts and the reverse.
pub fn library_facets(items: &[GalleryItem], filters: &LibraryFilters, models: &[ImageModelOption]) -> LibraryFacets {
    let (workflows, workflow_total) = tally(items, &Matcher::new(filters, models, Some(Facet::Workflow)), |item| {
        let label = item.workflow_title.clone().unwrap_or_else(|| "Deleted workflows".to_owned());
        (workflow_facet_key(item).to_owned(), label)
    });
    let (model_options, model_total) = tally(items, &Matcher::new(filters, models, Some(Facet::Model)), |item| {
        let (label, _) = model_names(&item.provider, &item.model, models);
        (model_facet_key(item), label.unwrap_or("Unknown model").to_owned())
    });
    LibraryFacets { workflows, models: model_options, workflow_total, model_total }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LibraryDaySection<'a> {
    pub key: i64,
    pub label: String,
    /// The day's images, each with its position in the filtered list (the viewer's index).
    pub entries: Vec<GalleryEntry<'a>>,
}

/// Sections a sorted list by local calendar day: "Today", "Yesterday", then the date.
/// `offset_ms` is local time minus UTC at an instant.
pub fn section_by_day<'a>(
    items: &[&'a GalleryItem],
    now: i64,
    offset_ms: impl Fn(i64) -> i64,
    format_date: impl Fn(i64) -> String,
) -> Vec<LibraryDaySection<'a>> {
    const DAY: i64 = 86_400_000;
    let local_day = |timestamp: i64| (timestamp + offset_ms(timestamp)).div_euclid(DAY);
    let today = local_day(now);
    let mut sections: Vec<LibraryDaySection<'a>> = Vec::new();
    for (index, item) in items.iter().copied().enumerate() {
        let key = local_day(item.created_at);
        let entry = GalleryEntry { item, index };
        match sections.last_mut() {
            Some(section) if section.key == key => section.entries.push(entry),
            _ => {
                let label = match today - key {
                    0 => "Today".to_owned(),
                    1 => "Yesterday".to_owned(),
                    _ => format_date(item.created_at),
                };
                sections.push(LibraryDaySection { key, label, entries: vec![entry] });
            }
        }
    }
    sections
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveAllSelection {
    pub asset_ids: Vec<String>,
    pub total: usize,
    pub capped: bool,
}

/// What Save All sends for a set: at most [`SAVE_ALL_MAX_IMAGES`], in the order shown.
pub fn save_all_selection(items: &[&GalleryItem]) -> SaveAllSelection {
    SaveAllSelection {
        asset_ids: items.iter().take(SAVE_ALL_MAX_IMAGES).map(|item| item.asset_id.clone()).collect(),
        total: items.len(),
        capped: items.len() > SAVE_ALL_MAX_IMAGES,
    }
}

/// The accessible name of a library tile: its place, its workflow and the start of its prompt.
pub fn tile_label(item: &GalleryItem, index: usize, count: usize) -> String {
    let prompt = item.prompt.as_deref().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
    let short =
        if prompt.encode_utf16().count() > 80 { format!("{}…", super::utf16_prefix(&prompt, 79)) } else { prompt };
    let workflow = item.workflow_title.as_deref().unwrap_or("Deleted workflow");
    let separator = if short.is_empty() { "" } else { ": " };
    format!("Image {} of {count}, {workflow}{separator}{short}", index + 1)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileRect {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridKey {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
}

/// The tile an arrow key moves to in a grid laid out in reading order across day sections. Left and
/// right step through the list; up and down go to the nearest row above or below (crossing into the
/// next section) and the tile there closest in column. Stops at the edges.
pub fn grid_move(rects: &[TileRect], from: usize, key: GridKey) -> Option<usize> {
    let last = rects.len().checked_sub(1)?;
    let current = from.min(last);
    let origin = rects[current];
    let down = match key {
        GridKey::Home => return Some(0),
        GridKey::End => return Some(last),
        GridKey::Left => return Some(current.saturating_sub(1)),
        GridKey::Right => return Some((current + 1).min(last)),
        GridKey::Down => true,
        GridKey::Up => false,
    };
    let centre_x = origin.left + origin.width / 2.0;
    let centre_y = origin.top + origin.height / 2.0;
    // The nearest row in that direction: the closest tile top past this tile's centre.
    let tops = rects
        .iter()
        .filter(|rect| if down { rect.top > centre_y } else { rect.top + rect.height < centre_y })
        .map(|rect| rect.top);
    let row_top = if down { tops.min_by(f64::total_cmp) } else { tops.max_by(f64::total_cmp) };
    let Some(row_top) = row_top else { return Some(current) };
    let distance = |rect: &TileRect| (rect.left + rect.width / 2.0 - centre_x).abs();
    rects
        .iter()
        .enumerate()
        .filter(|(_, rect)| (rect.top - row_top).abs() <= 1.0)
        .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))
        .map(|(index, _)| index)
        .or(Some(current))
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowImageSummary<'a> {
    pub latest: &'a GalleryItem,
    pub count: usize,
}

/// Each workflow's newest image and how many images the gallery lists for it.
pub fn summarize_workflow_images<'a>(
    items: impl IntoIterator<Item = &'a GalleryItem>,
) -> BTreeMap<&'a str, WorkflowImageSummary<'a>> {
    let mut summaries: BTreeMap<&str, WorkflowImageSummary<'_>> = BTreeMap::new();
    for item in items {
        summaries
            .entry(&item.workflow_id)
            .and_modify(|summary| {
                summary.count += 1;
                if item.created_at > summary.latest.created_at {
                    summary.latest = item;
                }
            })
            .or_insert(WorkflowImageSummary { latest: item, count: 1 });
    }
    summaries
}

/// Whether the library's Open Workflow can go to an image's workflow. `live` is the workflows that
/// exist now, or `None` while they are loading.
pub fn workflow_available(item: &GalleryItem, live: Option<&BTreeSet<String>>) -> bool {
    item.workflow_title.is_some() && live.is_none_or(|ids| ids.contains(&item.workflow_id))
}
