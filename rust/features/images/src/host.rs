//! What the Images pages need from the app, and what they ask it to do.

use aiden_create_images::ipc_types::{
    CreateWorkflowRequest, GalleryRequest, GalleryResponse, GetRunRequest, GetRunResponse, GetWorkflowResponse,
    ImageActionRequest, ImageActionResponse, ImportImageRequest, ImportImageResponse, ListWorkflowsResponse,
    MutateWorkflowRequest, MutateWorkflowResponse, PrepareRunRequest, PrepareRunResponse, SaveWorkflowRequest,
    SaveWorkflowResponse, StartRunResponse,
};
use aiden_create_images::port::ImageModelOption;
use aiden_ui::layers::LayerStack;
use aiden_ui::{Motion, Pal, Type};
use rune::{DragItem, Pixels, Tx};

use crate::state::ImagesUi;

/// The palette, type and motion to draw with, and the window's size.
#[derive(Clone, Copy)]
pub struct Look {
    pub p: Pal,
    pub t: Type,
    pub m: Motion,
    pub viewport: (f32, f32),
}

/// The decoded picture behind a display URL.
#[derive(Clone, Default)]
pub enum Picture {
    /// Still being read or decoded.
    #[default]
    Loading,
    Ready(Pixels),
    /// It could not be read or decoded.
    Broken,
}

/// The home's two views (`ImagesHomeView`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HomeView {
    #[default]
    Workflows,
    /// `?view=images`.
    Images,
}

/// Where the Images pages are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImagesRoute {
    Home(HomeView),
    Workflow(String),
}

impl ImagesRoute {
    /// The route of `/images…`; anything else is not ours.
    pub fn parse(pathname: &str, search: &str) -> Option<Self> {
        let rest = pathname.strip_prefix("/images")?;
        match rest.strip_prefix('/') {
            Some(id) if !id.is_empty() => Some(Self::Workflow(id.to_owned())),
            None if !rest.is_empty() => None,
            _ => {
                let images = search.trim_start_matches('?').split('&').any(|pair| pair == "view=images");
                Some(Self::Home(if images { HomeView::Images } else { HomeView::Workflows }))
            }
        }
    }

    /// The route's path, with its search.
    pub fn href(&self) -> String {
        match self {
            Self::Home(HomeView::Workflows) => "/images".to_owned(),
            Self::Home(HomeView::Images) => "/images?view=images".to_owned(),
            Self::Workflow(id) => format!("/images/{id}"),
        }
    }
}

/// An `imageWorkflows` request.
#[derive(Clone, Debug, PartialEq)]
pub enum ImagesRequest {
    List,
    ListModels,
    Gallery(GalleryRequest),
    Create(CreateWorkflowRequest),
    Get { workflow_id: String },
    Save(SaveWorkflowRequest),
    Mutate(MutateWorkflowRequest),
    Import(ImportImageRequest),
    Prepare(PrepareRunRequest),
    Start { consent_id: String },
    GetRun(GetRunRequest),
    Cancel { run_id: String },
    Action(ImageActionRequest),
}

/// The answer to an [`ImagesRequest`]. A request that failed answers `Err` with its message.
#[derive(Clone, Debug, PartialEq)]
pub enum ImagesReply {
    List(ListWorkflowsResponse),
    Models(Vec<ImageModelOption>),
    Gallery(GalleryResponse),
    /// The new workflow's id.
    Created(String),
    Workflow(Box<GetWorkflowResponse>),
    Saved(SaveWorkflowResponse),
    Mutated(MutateWorkflowResponse),
    Imported(ImportImageResponse),
    Prepared(PrepareRunResponse),
    Started(StartRunResponse),
    Run(Box<GetRunResponse>),
    /// `cancelRun`'s `ok`.
    Cancelled(bool),
    Action(ImageActionResponse),
}

/// What the pages ask the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum ImagesEffect {
    /// Answer with [`ImagesUi::deliver`] under the same id.
    Send {
        id: u64,
        request: ImagesRequest,
    },
    /// Go to another Images page; `replace` leaves no step for Back.
    Open {
        route: ImagesRoute,
        replace: bool,
    },
    /// Settings → Image Generation.
    OpenSettings,
    /// One toast; `saved_id` offers to show what was saved in the file manager.
    Toast {
        error: bool,
        text: String,
        saved_id: Option<String>,
    },
    /// What the close guard should know about unsaved edits.
    Guard {
        dirty: bool,
        saving: bool,
        title: Option<String>,
    },
    /// [`ImagesUi::request_leave`] answered: the stopped navigation may go on.
    LeaveAllowed,
    /// The person stays: drop the stopped navigation.
    LeaveCancelled,
    Focus {
        key: String,
        ring: bool,
    },
}

/// The app around the Images pages.
pub trait ImagesHost: Sized + 'static {
    fn images(&self) -> &ImagesUi;
    /// The state with the app's layer stack, which its menus and dialogs join.
    fn images_parts(&mut self) -> (&mut ImagesUi, &mut LayerStack);
    fn images_look(&self) -> Look;
    /// Wall clock, in milliseconds.
    fn images_now(&self) -> i64;
    /// Local time's offset from UTC at `at`.
    fn images_utc_offset_ms(&self, at: i64) -> i64;
    /// The picture behind a display URL; asking for one starts loading it.
    fn images_picture(&self, url: &str) -> Picture;
    fn images_effect(&mut self, effect: ImagesEffect, tx: &mut Tx);
    /// The file a native drag of this image carries out of the window.
    fn images_drag_item(&self, _asset_id: &str) -> Option<DragItem> {
        None
    }
    /// The studio header's leading and trailing insets, clear of the window's own controls.
    fn images_header_insets(&self) -> (f32, f32) {
        (16.0, 16.0)
    }
    /// Seconds, for the running mark's loop.
    fn images_clock(&self) -> f64 {
        0.0
    }
}

/// What an event handler may use besides the state.
pub struct Ctx<'a> {
    pub layers: &'a mut LayerStack,
    pub now: i64,
    /// The event came from the keyboard.
    pub by_keys: bool,
}

/// Runs one change to the state, then everything it asked for.
pub fn act<H: ImagesHost, R>(h: &mut H, tx: &mut Tx, change: impl FnOnce(&mut ImagesUi, &mut Ctx<'_>) -> R) -> R {
    let now = h.images_now();
    let (ui, layers) = h.images_parts();
    let mut cx = Ctx { layers, now, by_keys: tx.by_keys() };
    let out = change(ui, &mut cx);
    ui.settle(&mut cx);
    let effects = ui.take_effects();
    for effect in effects {
        match effect {
            ImagesEffect::Focus { key, ring } => tx.focus(key, ring),
            other => h.images_effect(other, tx),
        }
    }
    out
}

/// A press handler that runs [`act`].
pub(crate) fn on<H: ImagesHost>(
    change: impl Fn(&mut ImagesUi, &mut Ctx<'_>) + 'static,
) -> impl Fn(&mut H, &mut Tx) + 'static {
    move |h: &mut H, tx: &mut Tx| act(h, tx, |ui, cx| change(ui, cx))
}
