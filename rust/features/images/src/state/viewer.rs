//! The full-window image viewer (`viewer/image-viewer.tsx`, `viewer-stage.tsx`).

use std::collections::BTreeMap;

use aiden_create_images::ipc_types::{GalleryItem, ImageActionRequest, ImageActionResponse};
use aiden_create_images::port::ImageModelOption;
use aiden_ui::components::overlay::DialogState;
use aiden_ui::layers::LayerStack;

use super::{ImagesUi, Pending};
use crate::core::viewer::{Point, Size, can_zoom, clamp_pan, filmstrip_window, fit_scale, step_index, zoom_anchor_pan};
use crate::host::{Ctx, ImagesRequest};

/// Thumbnails the filmstrip shows around the viewed image.
pub const FILMSTRIP_SIZE: usize = 11;

/// What the viewer steps through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewerSource {
    /// What All Images' filters show.
    Library,
    /// One node's images.
    Node(String),
    /// The workflow's whole history.
    History,
}

#[derive(Debug, Default)]
pub struct Viewer {
    pub dialog: DialogState,
    /// The set and the viewed image; `None` while closed.
    pub viewing: Option<(ViewerSource, String)>,
    /// The image the state below belongs to.
    shown: Option<String>,
    /// Full-size display URLs by asset.
    originals: BTreeMap<String, String>,
    /// At 100% rather than fit.
    pub actual: bool,
    pub pan: Point,
    pub stage: Size,
    /// The pan when the drag in progress began.
    pan_start: Option<Point>,
    pub prompt_expanded: bool,
    /// A filmstrip thumbnail has focus, so focus follows the viewed image.
    pub strip_focused: bool,
}

/// The full-size URL a `view` answered with.
pub(super) fn original_url(response: ImageActionResponse) -> Option<String> {
    match response {
        ImageActionResponse::Done { url, .. } => url,
        ImageActionResponse::Refused { .. } => None,
    }
}

/// The key of a filmstrip thumbnail.
pub fn strip_key(asset_id: &str) -> String {
    format!("images-strip-{asset_id}")
}

const fn natural(item: &GalleryItem) -> Size {
    Size { width: item.width as f64, height: item.height as f64 }
}

impl Viewer {
    pub(crate) fn close(&mut self, layers: &mut LayerStack) {
        self.viewing = None;
        self.shown = None;
        self.strip_focused = false;
        self.dialog.close(layers);
    }

    pub(super) fn original(&mut self, asset_id: String, url: Option<String>) {
        if let Some(url) = url {
            self.originals.insert(asset_id, url);
        }
    }

    pub fn original_for(&self, asset_id: &str) -> Option<&str> {
        self.originals.get(asset_id).map(String::as_str)
    }

    pub fn zoomable(&self, item: &GalleryItem) -> bool {
        can_zoom(natural(item), self.stage)
    }

    /// The viewed image's drawn size.
    pub fn drawn(&self, item: &GalleryItem) -> Size {
        let scale = if self.actual { 1.0 } else { fit_scale(natural(item), self.stage) };
        Size { width: f64::from(item.width) * scale, height: f64::from(item.height) * scale }
    }

    /// Fit or 100%; the clicked spot, measured from the stage's centre, stays under the pointer.
    pub fn toggle_zoom(&mut self, item: &GalleryItem, at: Point) {
        if self.actual {
            self.actual = false;
            self.pan = Point { x: 0.0, y: 0.0 };
        } else if self.zoomable(item) {
            self.actual = true;
            self.pan = zoom_anchor_pan(at, natural(item), self.stage);
        }
    }

    pub fn pan_begin(&mut self) {
        self.pan_start = self.actual.then_some(self.pan);
    }

    pub fn pan_by(&mut self, item: &GalleryItem, dx: f64, dy: f64) {
        if let Some(start) = self.pan_start {
            self.pan = clamp_pan(Point { x: start.x + dx, y: start.y + dy }, natural(item), self.stage);
        }
    }

    pub fn pan_end(&mut self) {
        self.pan_start = None;
    }

    /// The stage was laid out; a smaller one can shrink the overhang, so the pan stays inside it.
    pub fn stage_measured(&mut self, stage: Size, item: Option<&GalleryItem>) {
        self.stage = stage;
        if let Some(item) = item.filter(|_| self.actual) {
            self.pan = clamp_pan(self.pan, natural(item), stage);
        }
    }
}

impl ImagesUi {
    /// The set being viewed and the viewed image's place in it; `None` while the viewer is closed.
    pub fn viewer_items(&self) -> Option<(Vec<GalleryItem>, usize)> {
        let (source, asset_id) = self.viewer.viewing.as_ref()?;
        let items: Vec<GalleryItem> = match source {
            ViewerSource::Library => self.home.as_ref()?.shown().into_iter().cloned().collect(),
            ViewerSource::History => self.editor.as_ref()?.gallery.items.clone(),
            ViewerSource::Node(node_id) => self.editor.as_ref()?.node_viewer_items(node_id),
        };
        let index = items.iter().position(|item| item.asset_id == *asset_id)?;
        Some((items, index))
    }

    /// The models that name what made an image, and where images are saved.
    pub fn viewer_context(&self) -> (&[ImageModelOption], &str) {
        match (&self.home, &self.editor) {
            (_, Some(editor)) => (&editor.models, &editor.gallery.save_folder_label),
            (Some(home), None) => (&home.models, &home.gallery.save_folder_label),
            (None, None) => (&[], ""),
        }
    }

    pub(crate) fn view_image(&mut self, source: ViewerSource, asset_id: &str, opener: Option<&str>, cx: &mut Ctx<'_>) {
        self.viewer.viewing = Some((source, asset_id.to_owned()));
        self.viewer.dialog.open(cx.layers, opener);
    }

    /// Views the image at `index` of the same set.
    pub fn view_index(&mut self, index: usize) {
        let Some((items, current)) = self.viewer_items() else { return };
        let Some(item) = items.get(index).filter(|_| index != current) else { return };
        if let Some((_, asset_id)) = &mut self.viewer.viewing {
            asset_id.clone_from(&item.asset_id);
        }
        // A jump can slide the filmstrip past the focused thumbnail, so focus goes with the image.
        if self.viewer.strip_focused && filmstrip_window(index, items.len(), FILMSTRIP_SIZE).contains(&index) {
            self.out.focus(strip_key(&item.asset_id), true);
        }
    }

    /// Steps back or on, stopping at either end.
    pub fn view_step(&mut self, delta: isize) {
        if let Some((items, index)) = self.viewer_items() {
            self.view_index(step_index(index, delta, items.len()));
        }
    }

    pub fn view_last(&mut self) {
        if let Some((items, _)) = self.viewer_items() {
            self.view_index(items.len() - 1);
        }
    }

    /// Closes the viewer. All Images' tab stop, and focus, go to the image it last showed, found by
    /// asset id: a new run's images can have moved it meanwhile.
    pub fn close_viewer(&mut self, cx: &mut Ctx<'_>) {
        let closed = self.viewer.viewing.take();
        self.viewer.close(cx.layers);
        if let Some((ViewerSource::Library, asset_id)) = closed
            && let Some(home) = &mut self.home
        {
            let at = home.shown().iter().position(|item| item.asset_id == asset_id);
            if let Some(at) = at {
                home.library.focus_index = at;
                self.out.focus(super::home::tile_key(&asset_id), cx.by_keys);
            }
        }
    }

    /// All Images' Open Workflow in the viewer.
    pub fn open_viewed_workflow(&mut self, cx: &mut Ctx<'_>) {
        let Some((items, index)) = self.viewer_items() else { return };
        let item = &items[index];
        if self.can_open_workflow(item) {
            self.viewer.close(cx.layers);
            self.open_workflow(&item.workflow_id);
        }
    }

    pub fn pan_viewer(&mut self, dx: f64, dy: f64) {
        if let Some((items, index)) = self.viewer_items() {
            self.viewer.pan_by(&items[index], dx, dy);
        }
    }

    pub fn stage_measured(&mut self, stage: Size) {
        let viewed = self.viewer_items();
        self.viewer.stage_measured(stage, viewed.as_ref().map(|(items, index)| &items[*index]));
    }

    pub fn toggle_viewer_zoom(&mut self, at: Point) {
        if let Some((items, index)) = self.viewer_items() {
            self.viewer.toggle_zoom(&items[index], at);
        }
    }

    pub(super) fn settle_viewer(&mut self, cx: &mut Ctx<'_>) {
        let Some((_, asset_id)) = self.viewer.viewing.clone() else { return };
        // The viewed image left the list: close, so it does not reopen if the image comes back.
        if self.viewer_items().is_none() {
            self.viewer.close(cx.layers);
            return;
        }
        if self.viewer.shown.as_ref() == Some(&asset_id) {
            return;
        }
        // Each image opens at fit; the stage stays mounted, so its measured size is kept.
        self.viewer.actual = false;
        self.viewer.pan = Point { x: 0.0, y: 0.0 };
        self.viewer.pan_start = None;
        self.viewer.prompt_expanded = false;
        self.viewer.shown = Some(asset_id.clone());
        if !self.viewer.originals.contains_key(&asset_id) {
            let request = ImagesRequest::Action(ImageActionRequest::View { asset_id: asset_id.clone() });
            self.out.send(Pending::Original(asset_id), request);
        }
    }
}
