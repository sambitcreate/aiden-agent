//! Port of `main/services/create-images/gallery-core.ts`: assembles the gallery (one workflow's
//! history, or the library of every workflow) from the run ledger. Pure: lookups are passed in.

use std::collections::HashSet;

use crate::ipc_types::{GALLERY_MAX_ITEMS, GalleryItem};
use crate::run_ledger::GeneratedAttempt;
use crate::run_types::OutputRef;

/// `GalleryImage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GalleryImage<'a> {
    /// The attempt that made it.
    pub attempt: &'a GeneratedAttempt,
    /// The image.
    pub image: &'a OutputRef,
    /// Position among the images the request returned.
    pub index: usize,
}

/// `selectGalleryImages`: the images to list, newest first by when their request finished (ties keep
/// the ledger's order). Each asset appears once, at its newest occurrence; images no longer in the
/// asset store are left out, since they cannot be shown.
///
/// Assets are content-addressed, so byte-identical images collapse: if two runs returned exactly the
/// same bytes, only the newer run's group lists the image. That is deliberate. The library, the
/// viewer and actions all name an image by asset id, and a provider returning byte-identical output
/// for two requests is vanishingly rare.
pub fn select_gallery_images<'a>(
    attempts: &'a [GeneratedAttempt],
    exists: impl Fn(&str) -> bool,
    limit: usize,
) -> Vec<GalleryImage<'a>> {
    let mut ordered: Vec<&GeneratedAttempt> = attempts.iter().collect();
    ordered.sort_by_key(|attempt| std::cmp::Reverse(attempt.finished_at));
    let mut seen = HashSet::new();
    ordered
        .into_iter()
        .flat_map(|attempt| {
            attempt.output.iter().enumerate().map(move |(index, image)| GalleryImage { attempt, image, index })
        })
        .filter(|found| {
            !seen.contains(found.image.asset_id.as_str())
                && exists(&found.image.asset_id)
                && seen.insert(found.image.asset_id.as_str())
        })
        .take(limit.min(GALLERY_MAX_ITEMS))
        .collect()
}

/// `GalleryLookups`.
pub struct GalleryLookups<'a> {
    /// A workflow's current title.
    pub workflow_title: &'a dyn Fn(&str) -> Option<String>,
    /// A Generate node's current title, by workflow and node.
    pub node_title: &'a dyn Fn(&str, &str) -> Option<String>,
    /// Assets with an auto-saved copy on disk.
    pub saved: &'a HashSet<String>,
    /// A document-bound thumbnail URL; an image without one is left out.
    pub thumb_url: &'a dyn Fn(&str) -> Option<String>,
}

/// `toGalleryItems`.
pub fn to_gallery_items(images: &[GalleryImage<'_>], lookups: &GalleryLookups<'_>) -> Vec<GalleryItem> {
    images
        .iter()
        .filter_map(|GalleryImage { attempt, image, index }| {
            Some(GalleryItem {
                thumb_url: (lookups.thumb_url)(&image.asset_id)?,
                asset_id: image.asset_id.clone(),
                width: image.width,
                height: image.height,
                media_type: image.media_type,
                run_id: attempt.run_id.clone(),
                run_state: attempt.run_state,
                workflow_id: attempt.workflow_id.clone(),
                workflow_title: (lookups.workflow_title)(&attempt.workflow_id),
                node_id: attempt.node_id.clone(),
                node_title: (lookups.node_title)(&attempt.workflow_id, &attempt.node_id),
                variant: attempt.variant,
                index: *index,
                provider: attempt.provider.clone(),
                model: attempt.model.clone(),
                prompt: attempt.prompt.clone(),
                created_at: attempt.finished_at,
                saved: lookups.saved.contains(&image.asset_id),
            })
        })
        .collect()
}
