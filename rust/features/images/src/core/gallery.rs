//! Behind the gallery, the History tab and the Output node's viewer: grouping by run, relative
//! times, when to re-read, and matching node outputs to gallery items
//! (`renderer/images/gallery-core.ts`).

use std::collections::BTreeMap;

use aiden_create_images::ipc_types::GalleryItem;
use aiden_create_images::run_types::{AttemptSnapshot, OutputRef, RunSnapshot, RunState};

/// One image and its position in the list the viewer steps through.
#[derive(Debug, Clone, PartialEq)]
pub struct GalleryEntry<'a> {
    pub item: &'a GalleryItem,
    pub index: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GalleryRunGroup<'a> {
    pub run_id: &'a str,
    pub run_state: RunState,
    /// When the run's newest image finished.
    pub created_at: i64,
    /// The run's images, each with its position in the whole gallery.
    pub entries: Vec<GalleryEntry<'a>>,
}

/// Groups a newest-first gallery by run, keeping that order for runs and for images.
pub fn group_gallery_by_run(items: &[GalleryItem]) -> Vec<GalleryRunGroup<'_>> {
    let mut groups: Vec<GalleryRunGroup<'_>> = Vec::new();
    let mut positions: BTreeMap<&str, usize> = BTreeMap::new();
    for (index, item) in items.iter().enumerate() {
        let entry = GalleryEntry { item, index };
        if let Some(group) = positions.get(item.run_id.as_str()).and_then(|at| groups.get_mut(*at)) {
            group.entries.push(entry);
            group.created_at = group.created_at.max(item.created_at);
        } else {
            positions.insert(&item.run_id, groups.len());
            groups.push(GalleryRunGroup {
                run_id: &item.run_id,
                run_state: item.run_state,
                created_at: item.created_at,
                entries: vec![entry],
            });
        }
    }
    groups
}

/// Where the viewed image sits in the viewer's list, or `None` when it has left the list: the viewer
/// then closes rather than showing some other image.
pub fn viewer_position<'a>(asset_ids: impl IntoIterator<Item = &'a str>, asset_id: Option<&str>) -> Option<usize> {
    let asset_id = asset_id.filter(|id| !id.is_empty())?;
    asset_ids.into_iter().position(|id| id == asset_id)
}

pub fn run_state_label(state: RunState) -> &'static str {
    match state {
        RunState::Running => "Running",
        RunState::Succeeded => "Finished",
        RunState::Partial => "Finished with errors",
        RunState::Failed => "Failed",
        RunState::Cancelled => "Stopped",
        RunState::Interrupted => "Interrupted",
    }
}

pub fn image_count_label(count: usize) -> String {
    format!("{count} image{}", if count == 1 { "" } else { "s" })
}

/// A count with thousands separators.
pub fn grouped(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// "Just now", "5 min ago", "3 h ago", "Yesterday", then the date.
pub fn relative_time(timestamp: i64, now: i64, format_date: impl FnOnce(i64) -> String) -> String {
    let elapsed = (now - timestamp).max(0);
    match elapsed {
        _ if elapsed < MINUTE => "Just now".to_owned(),
        _ if elapsed < HOUR => format!("{} min ago", elapsed / MINUTE),
        _ if elapsed < DAY => format!("{} h ago", elapsed / HOUR),
        _ if elapsed < 2 * DAY => "Yesterday".to_owned(),
        _ => format_date(timestamp),
    }
}

/// A key for a run-changed notification that should re-read the gallery: a run of this workflow
/// (any workflow when none is given) that has ended. One run and end state give one key, however
/// many times its final snapshot is broadcast.
pub fn gallery_refresh_key(snapshot: &RunSnapshot, workflow_id: Option<&str>) -> Option<String> {
    let run = &snapshot.run;
    if workflow_id.is_some_and(|id| id != run.workflow_id) || run.state == RunState::Running {
        return None;
    }
    Some(format!("{}:{:?}", run.run_id, run.state))
}

/// What an Output node's images are looked up in.
#[derive(Debug, Clone, Copy)]
pub struct OutputContext<'a> {
    pub gallery: &'a [GalleryItem],
    pub workflow_id: &'a str,
    pub node_id: &'a str,
    pub asset_urls: &'a BTreeMap<String, String>,
    pub attempts: &'a [AttemptSnapshot],
    pub run_id: Option<&'a str>,
    pub run_state: Option<RunState>,
}

/// The viewer's items for an Output node's images: the gallery's record of each image, or, for one
/// the gallery has not listed yet (a run still going), what the run's attempt says.
pub fn viewer_items_for_outputs(images: &[OutputRef], context: &OutputContext<'_>) -> Vec<GalleryItem> {
    images
        .iter()
        .enumerate()
        .map(|(index, image)| {
            if let Some(listed) = context.gallery.iter().find(|item| item.asset_id == image.asset_id) {
                return listed.clone();
            }
            let attempt = context
                .attempts
                .iter()
                .find(|attempt| attempt.output.iter().any(|output| output.asset_id == image.asset_id));
            GalleryItem {
                asset_id: image.asset_id.clone(),
                width: image.width,
                height: image.height,
                media_type: image.media_type,
                run_id: context.run_id.unwrap_or_default().to_owned(),
                run_state: context.run_state.unwrap_or(RunState::Running),
                workflow_id: context.workflow_id.to_owned(),
                workflow_title: None,
                node_id: context.node_id.to_owned(),
                node_title: None,
                variant: attempt.map_or(0, |attempt| attempt.variant),
                index,
                provider: attempt.and_then(|attempt| attempt.provider.clone()).unwrap_or_default(),
                model: attempt.and_then(|attempt| attempt.model.clone()).unwrap_or_default(),
                prompt: attempt.and_then(|attempt| attempt.prompt.clone()).filter(|prompt| !prompt.is_empty()),
                created_at: attempt.and_then(|attempt| attempt.finished_at).unwrap_or(0),
                saved: false,
                thumb_url: context.asset_urls.get(&image.asset_id).cloned().unwrap_or_default(),
            }
        })
        .collect()
}
