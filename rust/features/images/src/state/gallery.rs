//! One workflow's generated images, or every workflow's (`use-gallery.ts`).

use std::collections::BTreeSet;

use aiden_create_images::ipc_types::{GalleryItem, GalleryRequest, GalleryResponse};
use aiden_create_images::run_types::RunSnapshot;

use super::{Outbox, Pending};
use crate::core::gallery::gallery_refresh_key;
use crate::host::ImagesRequest;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GalleryStatus {
    #[default]
    Loading,
    Ready,
    Error,
}

/// The gallery, re-read whenever a run ends. The last good list stays while a re-read is in flight
/// or fails.
#[derive(Debug, Default)]
pub struct Gallery {
    pub status: GalleryStatus,
    pub items: Vec<GalleryItem>,
    pub save_folder_label: String,
    workflow_id: Option<String>,
    /// The newest read; an older one that answers later is ignored.
    reading: Option<u64>,
    seen: BTreeSet<String>,
}

impl Gallery {
    pub(crate) fn open(workflow_id: Option<String>, out: &mut Outbox) -> Self {
        let mut gallery = Self { workflow_id, ..Self::default() };
        gallery.refresh(out);
        gallery
    }

    pub(crate) fn refresh(&mut self, out: &mut Outbox) {
        let request = GalleryRequest { workflow_id: self.workflow_id.clone() };
        self.reading = Some(out.send(Pending::Gallery, ImagesRequest::Gallery(request)));
    }

    pub(crate) fn deliver(&mut self, id: u64, answer: Result<GalleryResponse, String>) {
        if self.reading != Some(id) {
            return;
        }
        self.reading = None;
        match answer {
            Ok(gallery) => {
                self.status = GalleryStatus::Ready;
                self.items = gallery.items;
                self.save_folder_label = gallery.save_folder_label;
            }
            Err(_) if self.status == GalleryStatus::Ready => {}
            Err(_) => self.status = GalleryStatus::Error,
        }
    }

    pub(crate) fn run_changed(&mut self, snapshot: &RunSnapshot, out: &mut Outbox) {
        if let Some(key) = gallery_refresh_key(snapshot, self.workflow_id.as_deref())
            && self.seen.insert(key)
        {
            self.refresh(out);
        }
    }
}
