//! The Images studio in the desktop window (`main/handlers/create-images/index.ts`, the renderer's
//! image routes, and `main/index.ts`' close and quit questions): the services over the studio
//! asset store and the image-generation runtime, and the pages of `aiden-feature-images`.
//!
//! Requests run on the tokio runtime; what they answer, and the dialogs and clipboard they need,
//! come back over a channel that [`poll`] drains on the UI thread.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::{OpenRequest, Opener};
use aiden_create_images::assets::ImageAssets;
use aiden_create_images::handlers::{
    CreateImagesFileActions, CreateImagesHandlerDependencies, CreateImagesHandlers, CreateImagesOwner,
    ImageWorkflowReply, ImageWorkflowRequest, read_picked_image,
};
use aiden_create_images::image_export::SAVE_FOLDER_SEGMENTS;
use aiden_create_images::ipc_types::{IMAGE_IMPORT_MAX_BYTES, ImageActionRequest};
use aiden_create_images::port_wiring::runtime_image_port;
use aiden_create_images::quit_confirm::image_run_quit_confirmation;
use aiden_create_images::run_types::{ImageMediaType, RunSnapshot};
use aiden_create_images::runtime::{CreateImagesRuntime, CreateImagesRuntimeOptions};
use aiden_feature_images::host::{
    Ctx, HomeView, ImagesEffect, ImagesHost, ImagesReply, ImagesRequest, ImagesRoute, Look, Picture, act,
};
use aiden_feature_images::state::ImagesUi;
use aiden_image_generation::runtime::ImageGenerationRuntime;
use aiden_image_generation::types::ImageGenerationActionResult;
use aiden_shell_core::close_guard_prompt::{
    CloseGuardAction, CloseGuardPrompt, CloseGuardSurface, close_guard_discard_prompt, close_guard_saving_prompt,
};
use aiden_shell_core::lifecycle_guard::{GuardPatch, LifecycleGuard};
use aiden_shell_core::route::{Route, StudioFeature};
use aiden_studio::{StudioAssetGrantOwner, StudioAssetRequest};
use aiden_ui::bg_drop;
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogLayer, DialogState, alert_dialog_small_description, dialog_footer,
};
use aiden_ui::image_budget::{
    BudgetTier, GALLERY_SINGLE_MAX_PT, GALLERY_THUMB_MAX_PT, ImageBucket, MAX_ENCODED_IMAGE_BYTES,
    cache_key_for_source, estimated_decoded_bytes, gallery_thumbnail_pt, safe_decode_limits, thumbnail_decode_limits,
};
use aiden_ui::layers::LayerStack;
use aiden_ui::toast::{ToastAction, ToastKind, ToastSpec};
use async_trait::async_trait;
use rune::{DragItem, El, FileDialogOptions, Tx};
use tokio::runtime::Handle;
use tokio::sync::oneshot;

use crate::app::{App, WakeSlot};
use crate::generation::OriginRedirect;
use crate::shell_wiring::SafeDocumentOwner;

const UNAVAILABLE: &str = "Images aren’t available.";
/// A toast action that shows what a save just wrote.
const SHOW_SAVED_ACTION_PREFIX: &str = "show-saved-images:";
/// The alert a close or quit asks with.
pub const CLOSE_DIALOG_KEY: &str = "images-close-dialog";
/// How long quitting waits for the canvas's last save.
const CANVAS_SAVE_WAIT: Duration = Duration::from_secs(1);
/// How long a close waits quietly for a save before it says why.
const SAVING_NOTICE_AFTER_MS: i64 = 2_000;
/// Pictures kept before the ones not drawn lately are let go.
const PICTURE_LIMIT: usize = 400;

/// What background work hands the window.
pub(crate) enum Event {
    Answer { id: u64, answer: Result<ImagesReply, String> },
    Settings { id: u64, result: Result<ImageGenerationActionResult, String> },
    RunChanged(RunSnapshot),
    Picture { url: String, bytes: Option<Vec<u8>> },
    Dialog { kind: Dialog, options: FileDialogOptions, reply: oneshot::Sender<Result<Option<PathBuf>, String>> },
    Copy(Copied),
}

#[derive(Clone, Copy)]
pub(crate) enum Dialog {
    Open,
    Save,
    Folder,
}

pub(crate) enum Copied {
    Png(rune::ClipboardImage),
    Decoded(rune::Image),
}

/// Sends [`Event`]s and wakes the window for them.
#[derive(Clone)]
pub(crate) struct Events {
    tx: Sender<Event>,
    wake: WakeSlot,
}

impl Events {
    pub(crate) fn send(&self, event: Event) {
        // Nobody listens once the window is gone.
        drop(self.tx.send(event));
        self.wake.wake();
    }
}

struct PictureSlot {
    state: PictureState,
    drawn_at: i64,
}

enum PictureState {
    Reading,
    Read(rune::Image),
    Broken,
}

/// A navigation that waits for the open workflow to be saved.
enum Leaving {
    To { route: Route, replace: bool },
    Step(i32),
}

/// What asked the window to close.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CloseRequest {
    Window,
    Quit,
    /// Settings → About → Reset and restart.
    Reset,
}

/// The stage a close is at.
enum Closing {
    /// Saving the last edit.
    Saving { request: CloseRequest, since: i64, noticed: bool },
    /// A Git operation is running: the window stays.
    GitBusy(CloseRequest),
    /// Unsaved edits: keep editing, or discard them.
    Discard(CloseRequest),
    /// Image requests are on the wire: how many the question named.
    Requests(CloseRequest, usize),
}

impl Closing {
    const fn request(&self) -> CloseRequest {
        match self {
            Self::Saving { request, .. }
            | Self::GitBusy(request)
            | Self::Discard(request)
            | Self::Requests(request, _) => *request,
        }
    }
}

#[derive(Default)]
struct Guard {
    dirty: bool,
    title: Option<String>,
}

/// The services behind the pages.
struct Services {
    handle: Handle,
    image_generation: ImageGenerationRuntime,
    /// Absent unless the studio is enabled.
    studio: Option<Studio>,
}

struct Studio {
    runtime: CreateImagesRuntime,
    handlers: Arc<CreateImagesHandlers>,
    /// The file the last drag prepared.
    dragged: Arc<Mutex<Option<PathBuf>>>,
}

/// The Images studio's window state.
pub struct DesktopImages {
    pub ui: ImagesUi,
    /// Tests only: where OpenRouter's image requests go instead. Set before [`App::start`].
    pub open_router_redirect: Option<OriginRedirect>,
    services: Option<Services>,
    owner: Arc<SafeDocumentOwner>,
    pictures: RefCell<HashMap<String, PictureSlot>>,
    /// Set at the end of `poll` so the first `images_picture` call of the next rendered frame
    /// resets `ImageBucket::CreateImages` protection without clearing visible tiles across polls.
    frame_boundary: Cell<bool>,
    /// Focus asked for outside an event.
    focus: Vec<(String, bool)>,
    leaving: Option<Leaving>,
    guard: Guard,
    closing: Option<Closing>,
    /// The person chose to lose unsaved edits.
    discarded: bool,
    tx: Sender<Event>,
    rx: Receiver<Event>,
}

impl DesktopImages {
    pub(crate) fn new(is_mac: bool, document_id: String) -> Self {
        let (tx, rx) = channel();
        Self {
            ui: ImagesUi::new(is_mac),
            open_router_redirect: None,
            services: None,
            owner: Arc::new(SafeDocumentOwner::new(DOCUMENT_ID, document_id)),
            pictures: RefCell::default(),
            frame_boundary: Cell::new(true),
            focus: Vec::new(),
            leaving: None,
            guard: Guard::default(),
            closing: None,
            discarded: false,
            tx,
            rx,
        }
    }

    pub(crate) fn events(&self, s: &App) -> Events {
        Events { tx: self.tx.clone(), wake: s.services.wake.clone() }
    }

    pub(crate) fn image_generation(&self) -> Option<(Handle, ImageGenerationRuntime)> {
        self.services.as_ref().map(|services| (services.handle.clone(), services.image_generation.clone()))
    }

    fn studio(&self) -> Option<(&Handle, &Studio)> {
        self.services.as_ref().and_then(|services| Some((&services.handle, services.studio.as_ref()?)))
    }

    /// The studio's services and the runtime they need, while the studio is on.
    pub(crate) fn services(&self) -> Result<(Handle, CreateImagesRuntime), String> {
        let (handle, studio) = self.studio().ok_or(UNAVAILABLE)?;
        Ok((handle.clone(), studio.runtime.clone()))
    }

    /// The `imageWorkflows` handlers with this document as the one that asks, while the studio is on.
    pub fn channels(&self) -> Option<(Handle, Arc<CreateImagesHandlers>, CreateImagesOwner)> {
        let (handle, studio) = self.studio()?;
        let owner = Arc::clone(&self.owner) as Arc<dyn StudioAssetGrantOwner>;
        Some((handle.clone(), Arc::clone(&studio.handlers), CreateImagesOwner::new(owner)))
    }

    /// Whether the open workflow has edits that are not saved.
    pub fn unsaved(&self) -> bool {
        self.guard.dirty
    }

    /// Image requests sent and not yet answered.
    pub fn in_flight_requests(&self) -> usize {
        self.studio().map_or(0, |(_, studio)| studio.runtime.in_flight_requests())
    }

    /// Image URLs given to this document stop working (`invalidate_document_owners`).
    pub(crate) fn invalidate_document(&self) {
        self.owner.invalidate();
    }
}

/// The window number image URLs are granted to; the transcript's document is another one.
const DOCUMENT_ID: u64 = 2;

/// This computer's local time minus UTC at `utc_ms`.
pub(crate) fn local_offset_ms(utc_ms: i64) -> i64 {
    let zone = aiden_schedule::tz::system_timezone();
    aiden_schedule::tz::utc_offset_secs(&zone, utc_ms.div_euclid(1_000)).map_or(0, |secs| i64::from(secs) * 1_000)
}

/// Dialogs, clipboard, file manager and drag.
struct Files {
    events: Events,
    opener: Arc<dyn Opener>,
    images: Arc<rune::ImageCache>,
    downloads: PathBuf,
    dragged: Arc<Mutex<Option<PathBuf>>>,
}

impl Files {
    async fn ask(&self, kind: Dialog, options: FileDialogOptions) -> Result<Option<PathBuf>, String> {
        let (reply, answer) = oneshot::channel();
        self.events.send(Event::Dialog { kind, options, reply });
        answer.await.unwrap_or(Ok(None))
    }
}

#[async_trait]
impl CreateImagesFileActions for Files {
    async fn pick_image(&self, _owner: &CreateImagesOwner) -> Result<Option<Vec<u8>>, String> {
        let options = FileDialogOptions { title: "Choose an image".to_owned(), ..FileDialogOptions::default() }
            .filter("Images", &["png", "jpg", "jpeg", "webp"]);
        let Some(path) = self.ask(Dialog::Open, options).await? else { return Ok(None) };
        let read = tokio::task::spawn_blocking(move || read_picked_image(&path, IMAGE_IMPORT_MAX_BYTES)).await;
        read.map_err(|error| error.to_string())?.map(Some).map_err(|error| error.to_string())
    }

    async fn choose_save_path(
        &self,
        _owner: &CreateImagesOwner,
        default_path: &Path,
        media_type: ImageMediaType,
    ) -> Result<Option<PathBuf>, String> {
        let (name, extensions): (_, &[&str]) = match media_type {
            ImageMediaType::Png => ("PNG", &["png"]),
            ImageMediaType::Jpeg => ("JPG", &["jpg", "jpeg"]),
            ImageMediaType::Webp => ("WEBP", &["webp"]),
        };
        let options = FileDialogOptions {
            title: "Save image".to_owned(),
            directory: default_path.parent().map(Path::to_path_buf),
            file_name: default_path.file_name().map(|name| name.to_string_lossy().into_owned()),
            ..FileDialogOptions::default()
        };
        self.ask(Dialog::Save, options.filter(name, extensions)).await
    }

    fn downloads_folder(&self) -> PathBuf {
        self.downloads.clone()
    }

    async fn choose_folder(&self, _owner: &CreateImagesOwner, default_path: &Path) -> Result<Option<PathBuf>, String> {
        let options = FileDialogOptions {
            title: "Save images to folder".to_owned(),
            directory: Some(default_path.to_path_buf()),
            ..FileDialogOptions::default()
        };
        self.ask(Dialog::Folder, options).await
    }

    async fn copy_image(&self, bytes: Vec<u8>) -> bool {
        let images = Arc::clone(&self.images);
        let decoded = tokio::task::spawn_blocking(move || {
            if let Some(png) = rune::ClipboardImage::from_png(bytes.clone()) {
                return Some(Copied::Png(png));
            }
            let image = images.load_with_limits(bytes, safe_decode_limits());
            image.wait().is_ok().then_some(Copied::Decoded(image))
        })
        .await;
        let Ok(Some(image)) = decoded else { return false };
        self.events.send(Event::Copy(image));
        true
    }

    fn show_item_in_folder(&self, file: &Path) {
        if let Err(error) = self.opener.open(OpenRequest::Reveal(file.to_path_buf())) {
            eprintln!("[create-images] Could not show a saved image: {error}");
        }
    }

    async fn open_folder(&self, folder: &Path) -> Result<(), String> {
        self.opener.open(OpenRequest::Path(folder.to_path_buf()))
    }

    fn start_drag(&self, _owner: &CreateImagesOwner, file: &Path) {
        *self.dragged.lock().unwrap_or_else(PoisonError::into_inner) = Some(file.to_path_buf());
    }
}

/// Builds the services on `handle`. Runs once the studio asset store is open.
pub(crate) fn start(s: &mut App, handle: Handle) {
    crate::shell_wiring::install_bg_drop_pool(handle.clone());
    let image_generation = crate::image_generation::runtime(s, s.create_images.open_router_redirect.clone());
    let studio = s.create_images_enabled().then(|| studio(s, &handle, &image_generation));
    s.create_images.services = Some(Services { handle, image_generation, studio });
}

fn studio(s: &App, handle: &Handle, image_generation: &ImageGenerationRuntime) -> Studio {
    let events = s.create_images.events(s);
    let root = s.paths.user_data.join("create-images");
    let save_root = SAVE_FOLDER_SEGMENTS.iter().fold(s.paths.home.join("Pictures"), |path, part| path.join(part));
    let assets: Arc<dyn ImageAssets> = Arc::new(s.services.design.studio_assets.clone());
    let (models, usage) = (image_generation.clone(), Arc::clone(&s.services.limits.usage));
    let port = move || {
        let usage = Arc::clone(&usage);
        runtime_image_port(models.clone(), Arc::new(move |record| usage.record(record)))
    };
    let notify = events.clone();
    let runtime = CreateImagesRuntime::new(CreateImagesRuntimeOptions {
        notify: Arc::new(move |snapshot| notify.send(Event::RunChanged(snapshot))),
        save_root: Some(Arc::new(move || save_root.clone())),
        zone: Arc::new(local_offset_ms),
        report_issue: Arc::new(|message, detail| eprintln!("[create-images] {message}: {detail}")),
        clock: Arc::clone(&s.env.clock),
        ..CreateImagesRuntimeOptions::new(move || root.clone(), assets, port)
    });
    let opening = runtime.clone();
    handle.spawn(async move {
        opening
            .initialize(true, Arc::new(|error| eprintln!("[create-images] Could not open: {}", error.message)))
            .await;
    });
    let dragged = Arc::<Mutex<Option<PathBuf>>>::default();
    let files = Files {
        events,
        opener: Arc::clone(&s.env.opener),
        images: Arc::clone(&s.shell_cores.image_cache),
        downloads: s.paths.home.join("Downloads"),
        dragged: Arc::clone(&dragged),
    };
    let handlers = Arc::new(CreateImagesHandlers::new(CreateImagesHandlerDependencies {
        enabled: true,
        services: Arc::new(runtime.clone()),
        grants: (*s.services.design.studio_grants).clone(),
        files: Arc::new(files),
    }));
    Studio { runtime, handlers, dragged }
}

fn workflow_request(request: ImagesRequest) -> ImageWorkflowRequest {
    use {ImageWorkflowRequest as W, ImagesRequest as R};
    match request {
        R::List => W::List,
        R::ListModels => W::ListModels,
        R::Gallery(request) => W::Gallery(request),
        R::Create(request) => W::Create(request),
        R::Get { workflow_id } => W::Get { workflow_id },
        R::Save(request) => W::SaveDocument(request),
        R::Mutate(request) => W::Mutate(request),
        R::Import(request) => W::Import(request),
        R::Prepare(request) => W::Prepare(request),
        R::Start { consent_id } => W::Start { consent_id },
        R::GetRun(request) => W::GetRun(request),
        R::Cancel { run_id } => W::Cancel { run_id },
        R::Action(request) => W::Action(request),
    }
}

fn pages_reply(reply: ImageWorkflowReply) -> Result<ImagesReply, String> {
    use {ImageWorkflowReply as W, ImagesReply as R};
    Ok(match reply {
        W::Workflows(reply) => R::List(reply),
        W::Created(document) => R::Created(document.id),
        W::Workflow(reply) => R::Workflow(reply),
        W::Saved(reply) => R::Saved(reply),
        W::Mutated(reply) => R::Mutated(reply),
        W::Models(reply) => R::Models(reply.models),
        W::Imported(reply) => R::Imported(reply),
        W::Prepared(reply) => R::Prepared(reply),
        W::Started(reply) => R::Started(reply),
        W::Cancelled(active) => R::Cancelled(active),
        W::Run(reply) => R::Run(reply),
        W::Gallery(reply) => R::Gallery(reply),
        W::Action(reply) => R::Action(reply),
        // The pages never ask for it.
        W::Runs(_) => return Err(UNAVAILABLE.to_owned()),
    })
}

fn send(s: &App, id: u64, request: ImagesRequest) {
    let events = s.create_images.events(s);
    let Some((handle, handlers, owner)) = s.create_images.channels() else {
        events.send(Event::Answer { id, answer: Err(UNAVAILABLE.to_owned()) });
        return;
    };
    handle.spawn(async move {
        let reply = handlers.handle(&owner, workflow_request(request)).await;
        let answer = reply.map_err(|error| error.0).and_then(pages_reply);
        events.send(Event::Answer { id, answer });
    });
}

/// Runs `future` to its end off the UI thread's own context (the window may be dropped inside one).
fn finish<T: Send + 'static>(handle: &Handle, future: impl Future<Output = T> + Send + 'static) -> Option<T> {
    let handle = handle.clone();
    std::thread::spawn(move || handle.block_on(future)).join().ok()
}

impl ImagesHost for App {
    fn images(&self) -> &ImagesUi {
        &self.create_images.ui
    }

    fn images_parts(&mut self) -> (&mut ImagesUi, &mut LayerStack) {
        (&mut self.create_images.ui, &mut self.shell.layers)
    }

    fn images_look(&self) -> Look {
        let (p, t, m) = crate::hosts::kit(self);
        Look { p, t, m, viewport: self.viewport() }
    }

    fn images_now(&self) -> i64 {
        self.now()
    }

    fn images_utc_offset_ms(&self, at: i64) -> i64 {
        local_offset_ms(at)
    }

    fn images_picture(&self, url: &str) -> Picture {
        let key = cache_key_for_source(url);
        if self.create_images.frame_boundary.replace(false) {
            self.shell_cores.image_budget.begin_bucket_frame(ImageBucket::CreateImages);
        }
        self.shell_cores.image_budget.protect_frame(ImageBucket::CreateImages, &key);
        let mut pictures = self.create_images.pictures.borrow_mut();
        let now = self.now();
        if let Some(slot) = pictures.get_mut(&key) {
            slot.drawn_at = now;
            return match &slot.state {
                PictureState::Reading => Picture::Loading,
                PictureState::Broken => Picture::Broken,
                PictureState::Read(image) => {
                    use aiden_feature_transcript::AttachmentImage;
                    match self.shell_cores.picture(image.clone()) {
                        AttachmentImage::Ready(image) => {
                            if let Some([w, h]) = image.size() {
                                self.shell_cores.image_budget.record(
                                    ImageBucket::CreateImages,
                                    &key,
                                    estimated_decoded_bytes(w, h),
                                    None,
                                );
                            }
                            Picture::Ready(image.pixels().clone())
                        }
                        AttachmentImage::Pending => Picture::Loading,
                        _ => Picture::Broken,
                    }
                }
            };
        }
        let Some((handle, _)) = self.create_images.studio() else { return Picture::Broken };
        let Some(read) = self.services.design.studio_protocol.handler() else { return Picture::Broken };
        let (events, asked) = (self.create_images.events(self), url.to_owned());
        handle.spawn_blocking(move || {
            let response = read(&StudioAssetRequest::get(asked.as_str()));
            let bytes =
                (response.status == 200 && !response.body.is_empty() && response.body.len() <= MAX_ENCODED_IMAGE_BYTES)
                    .then_some(response.body);
            events.send(Event::Picture { url: asked, bytes });
        });
        pictures.insert(key, PictureSlot { state: PictureState::Reading, drawn_at: now });
        Picture::Loading
    }

    fn images_effect(&mut self, effect: ImagesEffect, _tx: &mut Tx) {
        apply(self, effect);
    }

    fn images_drag_item(&self, asset_id: &str) -> Option<DragItem> {
        let (handle, handlers, owner) = self.create_images.channels()?;
        let asset_id = asset_id.to_owned();
        // The drag needs the file now: it is the auto-saved copy, written here only if it is gone.
        finish(&handle, async move {
            let request = ImageWorkflowRequest::Action(ImageActionRequest::Drag { asset_id });
            drop(handlers.handle(&owner, request).await);
        })?;
        let file = self.create_images.studio()?.1.dragged.lock().unwrap_or_else(PoisonError::into_inner).take()?;
        Some(DragItem::new().file(file))
    }

    fn images_header_insets(&self) -> (f32, f32) {
        let chrome = self.shell.window_chrome;
        let leading = self.shell.collapsed_header_inset().unwrap_or(16.0);
        (leading, 16.0 + aiden_shell::look::window_controls_inset(chrome, self.shell_cores.window.full_screen))
    }

    fn images_clock(&self) -> f64 {
        self.now() as f64 / 1_000.0
    }
}

/// Does what the pages asked, outside their own event.
fn apply(s: &mut App, effect: ImagesEffect) {
    match effect {
        ImagesEffect::Send { id, request } => send(s, id, request),
        ImagesEffect::Open { route, replace } => {
            let route = Route::Studio { feature: StudioFeature::CreateImages, pathname: route.href() };
            if replace { s.replace_route(route) } else { s.navigate(route) }
        }
        ImagesEffect::OpenSettings => s.navigate(Route::Settings { section: Some("imageGeneration".to_owned()) }),
        ImagesEffect::Toast { error, text, saved_id } => {
            let label = if s.create_images.ui.is_mac { "Show in Finder" } else { "Show in Folder" };
            let spec = ToastSpec {
                kind: if error { ToastKind::Error } else { ToastKind::Normal },
                title: text,
                action: saved_id
                    .map(|id| ToastAction { label: label.to_owned(), id: format!("{SHOW_SAVED_ACTION_PREFIX}{id}") }),
                ..ToastSpec::default()
            };
            let now = s.now() as f64;
            s.toasts.push(spec, crate::app::toast_height(false), now);
        }
        ImagesEffect::Guard { dirty, saving: _, title } => s.create_images.guard = Guard { dirty, title },
        ImagesEffect::LeaveAllowed => match s.create_images.leaving.take() {
            Some(Leaving::To { route, replace: true }) => s.replace_route_unguarded(route),
            Some(Leaving::To { route, replace: false }) => s.navigate_unguarded(route),
            Some(Leaving::Step(direction)) => s.traverse_guarded_history(direction),
            None => {}
        },
        ImagesEffect::LeaveCancelled => s.create_images.leaving = None,
        ImagesEffect::Focus { key, ring } => s.create_images.focus.push((key, ring)),
    }
}

/// [`act`] where no [`Tx`] is at hand; focus waits for the next [`poll`].
fn change(s: &mut App, change: impl FnOnce(&mut ImagesUi, &mut Ctx<'_>)) {
    let now = s.now();
    let (ui, layers) = s.images_parts();
    let mut cx = Ctx { layers, now, by_keys: false };
    change(ui, &mut cx);
    ui.settle(&mut cx);
    for effect in ui.take_effects() {
        apply(s, effect);
    }
}

fn hold(s: &mut App, leaving: Leaving) -> bool {
    if !s.create_images.ui.guards_leaving() {
        return false;
    }
    s.create_images.leaving = Some(leaving);
    change(s, |ui, _| ui.request_leave());
    true
}

/// Whether going to `route` waits for the open workflow's last edit; it goes on by itself once
/// the edit is saved or discarded.
pub(crate) fn holds_navigation(s: &mut App, route: &Route, replace: bool) -> bool {
    *s.route() != *route && hold(s, Leaving::To { route: route.clone(), replace })
}

/// The same for Back (`-1`) and Forward (`1`).
pub(crate) fn holds_step(s: &mut App, direction: i32) -> bool {
    hold(s, Leaving::Step(direction))
}

fn route_of(route: &Route) -> Option<ImagesRoute> {
    let Route::Studio { feature: StudioFeature::CreateImages, pathname } = route else { return None };
    let (path, search) = pathname.split_once('?').unwrap_or((pathname, ""));
    ImagesRoute::parse(path, search)
}

/// Shows the page the window's route names.
pub(crate) fn sync_route(s: &mut App) {
    let route = if s.create_images_enabled() { route_of(s.route()) } else { None };
    if route == s.create_images.ui.route() {
        return;
    }
    change(s, |ui, cx| ui.open(route.as_ref(), cx));
    if route.is_none() {
        let evicted: Vec<PictureSlot> = s.create_images.pictures.borrow_mut().drain().map(|(_, v)| v).collect();
        bg_drop::drop_if_nonempty_off_ui(evicted);
        s.shell_cores.image_budget.clear_bucket(ImageBucket::CreateImages);
        s.shell_cores.trim_images(BudgetTier::TabSwitch);
    }
}

/// The toast's "Show in Finder". Returns whether the action was one of these.
pub(crate) fn toast_action(s: &mut App, action: &str, tx: &mut Tx) -> bool {
    let Some(saved_id) = action.strip_prefix(SHOW_SAVED_ACTION_PREFIX) else { return false };
    act(s, tx, |ui, _| ui.reveal_saved(saved_id));
    true
}

fn open_dialog(
    kind: Dialog,
    options: FileDialogOptions,
    reply: oneshot::Sender<Result<Option<PathBuf>, String>>,
    tx: &mut Tx,
) {
    let answer = move |_: &mut App, result: rune::FileDialogResult, _: &mut Tx| {
        // The request may have been dropped meanwhile.
        drop(reply.send(result.map_err(|error| error.to_string())));
    };
    match kind {
        Dialog::Open => tx.open_file(options, answer),
        Dialog::Save => tx.save_file(options, answer),
        Dialog::Folder => tx.open_folder(options, answer),
    }
}

fn received(s: &mut App, event: Event, tx: &mut Tx) {
    match event {
        Event::Answer { id, answer } => act(s, tx, |ui, cx| ui.deliver(id, answer, cx)),
        Event::Settings { id, result } => aiden_feature_settings::image_generation::deliver(s, id, result, tx),
        Event::RunChanged(snapshot) => act(s, tx, |ui, cx| ui.run_changed(&snapshot, cx)),
        Event::Picture { url, bytes } => {
            let key = cache_key_for_source(&url);
            let route = s.create_images.ui.route();
            let state = bytes.filter(|b| b.len() <= MAX_ENCODED_IMAGE_BYTES).map_or(PictureState::Broken, |bytes| {
                let est = bytes.len();
                let image = match route {
                    Some(ImagesRoute::Home(HomeView::Workflows)) => s.shell_cores.image_cache.load_scaled_with_limits(
                        bytes,
                        gallery_thumbnail_pt(true, GALLERY_SINGLE_MAX_PT),
                        2.0,
                        thumbnail_decode_limits(),
                    ),
                    Some(ImagesRoute::Home(HomeView::Images)) => s.shell_cores.image_cache.load_scaled_with_limits(
                        bytes,
                        gallery_thumbnail_pt(false, GALLERY_THUMB_MAX_PT),
                        2.0,
                        thumbnail_decode_limits(),
                    ),
                    _ => s.shell_cores.image_cache.load_with_limits(bytes, safe_decode_limits()),
                };
                let bytes_est = image.size().map_or(est, |[w, h]| estimated_decoded_bytes(w, h));
                s.shell_cores.image_budget.record(ImageBucket::CreateImages, &key, bytes_est, None);
                PictureState::Read(image)
            });
            if let Some(slot) = s.create_images.pictures.borrow_mut().get_mut(&key) {
                let prev = std::mem::replace(&mut slot.state, state);
                bg_drop::drop_off_ui(prev);
            }
        }
        Event::Dialog { kind, options, reply } => open_dialog(kind, options, reply, tx),
        Event::Copy(Copied::Png(png)) => tx.copy_rich(rune::ClipboardContent::new("").with_image(png)),
        Event::Copy(Copied::Decoded(image)) => tx.copy_image(&image),
    }
}

fn trim_pictures(pictures: &mut HashMap<String, PictureSlot>, budget: &aiden_ui::image_budget::ImageBudget) {
    let mut evicted: Vec<PictureSlot> = Vec::new();
    let report = budget.enforce(BudgetTier::Active);
    for (bucket, key) in report.evicted {
        if bucket == ImageBucket::CreateImages
            && let Some(slot) = pictures.remove(&key)
        {
            evicted.push(slot);
        }
    }
    if pictures.len() > PICTURE_LIMIT {
        let mut drawn: Vec<i64> = pictures.values().map(|slot| slot.drawn_at).collect();
        drawn.sort_unstable_by(|a, b| b.cmp(a));
        if let Some(oldest) = drawn.get(PICTURE_LIMIT - 1).copied() {
            let drop_keys: Vec<String> =
                pictures.iter().filter(|(_, slot)| slot.drawn_at < oldest).map(|(k, _)| k.clone()).collect();
            for key in drop_keys {
                budget.remove(ImageBucket::CreateImages, &key);
                if let Some(slot) = pictures.remove(&key) {
                    evicted.push(slot);
                }
            }
        }
    }
    bg_drop::drop_if_nonempty_off_ui(evicted);
}

/// Lands what background work answered, saves an edit whose pause ended, and moves a close on.
pub(crate) fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let mut changed = crate::image_generation::poll(s);
    if s.create_images.owner.destroyed() {
        // A new document: the old one's image URLs and consents are gone with it.
        let id = s.env.ids.uuid();
        s.create_images.owner = Arc::new(SafeDocumentOwner::new(DOCUMENT_ID, id));
        let evicted: Vec<PictureSlot> = s.create_images.pictures.borrow_mut().drain().map(|(_, v)| v).collect();
        bg_drop::drop_if_nonempty_off_ui(evicted);
        s.shell_cores.image_budget.clear_bucket(ImageBucket::CreateImages);
        change(s, |ui, cx| ui.open(None, cx));
        changed = true;
    }
    sync_route(s);
    while let Ok(event) = s.create_images.rx.try_recv() {
        received(s, event, tx);
        changed = true;
    }
    for (key, ring) in std::mem::take(&mut s.create_images.focus) {
        tx.focus(key, ring);
        changed = true;
    }
    s.shell_cores.sync_composer_pins(&s.composer.attachments);
    trim_pictures(s.create_images.pictures.get_mut(), &s.shell_cores.image_budget);
    // Mark next view build as a fresh frame boundary so scrolled-off tiles unprotect on the next
    // render pass while currently visible tiles remain protected across consecutive polls.
    s.create_images.frame_boundary.set(true);
    changed |= poll_closing(s, tx);
    if let Some(due) = s.create_images.ui.next_due() {
        let now = s.now();
        if due <= now {
            act(s, tx, |_, _| {});
            changed = true;
        } else {
            tx.wake_after(Duration::from_millis(u64::try_from(due - now).unwrap_or_default()));
        }
    }
    changed
}

// -------------------------------------------------------------------------------------------------
// Closing and quitting.

/// What the window would lose now (`RendererLifecycleGuard`): the open file, the image workflow
/// and the design canvas, each answering for itself, and the shared Git flag.
fn lifecycle_guard(s: &App) -> LifecycleGuard {
    let mut guard = LifecycleGuard::default();
    let held = |dirty, saving| GuardPatch { dirty: Some(dirty), saving: Some(saving), ..GuardPatch::default() };
    let images = &s.create_images;
    let design = &s.design_pane.shell.sync;
    guard.set(
        CloseGuardSurface::Editor,
        GuardPatch { git_busy: Some(s.environment_ui.git_busy), ..held(!s.unsaved_files().is_empty(), false) },
    );
    guard.set(
        CloseGuardSurface::Images,
        GuardPatch { label: images.guard.title.clone(), ..held(images.guard.dirty, images.ui.saving()) },
    );
    guard.set(CloseGuardSurface::Design, held(design.design_dirty(), design.design_saving()));
    guard
}

/// Whether closing the window may go on now (`confirmProtectedAction`,
/// `confirmImageRequestsBeforeQuit`). When it may not, the person is asked, or the last edit is
/// still being saved, and the close goes on by itself afterwards.
pub(crate) fn may_close(s: &mut App, request: CloseRequest, tx: &mut Tx) -> bool {
    if let Some(closing) = &mut s.create_images.closing {
        // One question at a time; a quit outranks the window close it came after.
        if request == CloseRequest::Quit {
            match closing {
                Closing::Saving { request, .. }
                | Closing::GitBusy(request)
                | Closing::Discard(request)
                | Closing::Requests(request, _) => *request = CloseRequest::Quit,
            }
        }
        return false;
    }
    if lifecycle_guard(s).git_busy() {
        ask(s, Closing::GitBusy(request), tx);
        return false;
    }
    if s.create_images.guard.dirty {
        act(s, tx, |ui, _| ui.flush_before_quit());
    }
    if s.design_pane.shell.sync.design_dirty() {
        s.design_pane.shell.sync.flush_all_pending_saves();
    }
    if lifecycle_guard(s).saving() {
        let since = s.now();
        s.create_images.closing = Some(Closing::Saving { request, since, noticed: false });
        tx.wake_after(Duration::from_millis(SAVING_NOTICE_AFTER_MS.unsigned_abs()));
        return false;
    }
    after_saving(s, request, tx)
}

fn after_saving(s: &mut App, request: CloseRequest, tx: &mut Tx) -> bool {
    if lifecycle_guard(s).dirty() {
        ask(s, Closing::Discard(request), tx);
        return false;
    }
    after_edits(s, request, 0, tx)
}

/// The image requests still on the wire, beyond the `confirmed` ones the person already gave up.
fn after_edits(s: &mut App, request: CloseRequest, confirmed: usize, tx: &mut Tx) -> bool {
    let in_flight = s.create_images.in_flight_requests();
    let quits = request != CloseRequest::Window || !s.keeps_running_on_close();
    if quits && in_flight > confirmed {
        ask(s, Closing::Requests(request, in_flight), tx);
        return false;
    }
    true
}

fn ask(s: &mut App, closing: Closing, tx: &mut Tx) {
    s.create_images.closing = Some(closing);
    // The question needs a window to be answered in.
    s.show_closed_main_window();
    tx.focus_when_shown(format!("{CLOSE_DIALOG_KEY}-cancel"), tx.focus_visible());
}

fn poll_closing(s: &mut App, tx: &mut Tx) -> bool {
    let Some(Closing::Saving { request, since, noticed }) = &s.create_images.closing else { return false };
    let (request, since, noticed) = (*request, *since, *noticed);
    if !lifecycle_guard(s).saving() {
        s.create_images.closing = None;
        if after_saving(s, request, tx) {
            close(s, request, tx);
        }
        return true;
    }
    if !noticed && s.now() - since >= SAVING_NOTICE_AFTER_MS {
        ask(s, Closing::Saving { request, since, noticed: true }, tx);
        return true;
    }
    false
}

fn close(s: &mut App, request: CloseRequest, tx: &mut Tx) {
    match request {
        CloseRequest::Quit => crate::kernel_features::teardown::quit(s, tx),
        CloseRequest::Reset => crate::onboarding_reset::resume(s, tx),
        CloseRequest::Window => {
            // Aiden goes on without the window; a quit still needs to know what not to save.
            let drops = s.create_images.discarded && s.keeps_running_on_close();
            if s.finish_close_request(tx) == rune::CloseResponse::Close {
                if drops {
                    drop_discarded(s, tx);
                }
                tx.close_window();
            }
        }
    }
    if !s.services.quit.is_committed() {
        // Aiden goes on: what is edited from here on is saved, also when the system ends the app.
        s.create_images.discarded = false;
    }
}

/// The edits the person gave up go with the window that held them, as a page's do, so no later
/// quit asks about them and a new window opens what is saved.
fn drop_discarded(s: &mut App, tx: &mut Tx) {
    s.create_images.discarded = false;
    s.drop_file_edits();
    act(s, tx, |ui, _| ui.discard_unsaved());
    s.design_pane.discard_unsaved();
}

/// Whether a close or quit waits: for an answer, or for the last edit to be saved.
pub(crate) fn is_closing(s: &App) -> bool {
    s.create_images.closing.is_some()
}

fn stay(s: &mut App) {
    // What an earlier question let go is an ordinary edit again.
    s.create_images.discarded = false;
    #[cfg(unix)]
    crate::kernel_features::quit_signals::quit_called_off();
    crate::updates_ui::restart_called_off(s);
    if s.create_images.closing.take().is_some_and(|closing| closing.request() == CloseRequest::Reset) {
        crate::onboarding_reset::held(s);
    }
}

fn go_on(s: &mut App, tx: &mut Tx) {
    let Some(closing) = s.create_images.closing.take() else { return };
    let request = closing.request();
    let goes = match closing {
        Closing::Saving { .. } | Closing::GitBusy(_) => false,
        Closing::Discard(_) => {
            s.create_images.discarded = true;
            after_edits(s, request, 0, tx)
        }
        Closing::Requests(_, confirmed) => after_edits(s, request, confirmed, tx),
    };
    if goes {
        close(s, request, tx);
    } else if !is_closing(s) {
        stay(s);
    }
}

/// The menu's Quit, Cmd+Q and the system's quit: asks first when something would be lost.
pub(crate) fn quit(s: &mut App, tx: &mut Tx) {
    if may_close(s, CloseRequest::Quit, tx) {
        crate::kernel_features::teardown::quit(s, tx);
    }
}

fn close_prompt(s: &App) -> Option<CloseGuardPrompt> {
    let sources = lifecycle_guard(s).sources();
    match s.create_images.closing.as_ref()? {
        Closing::Saving { noticed: false, .. } => None,
        Closing::GitBusy(_) => Some(CloseGuardPrompt {
            title: "Git operation in progress",
            message: "Wait for the current Git operation to finish before closing Aiden.".to_owned(),
            detail: None,
            buttons: vec!["Keep Aiden Open"],
        }),
        Closing::Saving { .. } => Some(close_guard_saving_prompt(&sources, CloseGuardAction::Close)),
        Closing::Discard(_) => Some(close_guard_discard_prompt(&sources, &s.unsaved_files(), CloseGuardAction::Close)),
        Closing::Requests(_, in_flight) => {
            let prompt = image_run_quit_confirmation(*in_flight)?;
            Some(CloseGuardPrompt {
                title: prompt.title,
                message: prompt.message,
                detail: Some(prompt.detail.to_owned()),
                buttons: prompt.buttons.to_vec(),
            })
        }
    }
}

/// The open close or quit question.
pub(crate) fn close_dialog(s: &App) -> Option<El> {
    let prompt = close_prompt(s)?;
    let (p, t, m) = crate::hosts::kit(s);
    let mut state = DialogState::new();
    state.open = true;
    let confirm = prompt.buttons.get(1).copied();
    let footer = dialog_footer(
        DialogActions::<App> {
            key: CLOSE_DIALOG_KEY,
            cancel_label: prompt.buttons.first().copied(),
            confirm_label: confirm,
            confirm_hidden: confirm.is_none(),
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(|s: &mut App, _: &mut Tx| stay(s)),
            on_confirm: Box::new(go_on),
        },
        &state,
        &p,
        &t,
    );
    let description = match &prompt.detail {
        Some(detail) => format!("{} {detail}", prompt.message),
        None => prompt.message,
    };
    Some(alert_dialog_small_description(
        AlertFrame {
            key: CLOSE_DIALOG_KEY,
            title: prompt.title,
            description: Some(&description),
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &state,
        None,
        footer,
        |s: &mut App, _: &mut Tx| stay(s),
        &m,
        &p,
        &t,
    ))
}

/// Before the app goes: the last edit is saved. [`stop_runs`] follows.
pub(crate) fn save_before_quit(s: &mut App) {
    if s.create_images.guard.dirty && !s.create_images.discarded {
        let now = s.now();
        let (ui, layers) = s.images_parts();
        let mut cx = Ctx { layers, now, by_keys: false };
        ui.flush_before_quit();
        ui.settle(&mut cx);
        let effects = ui.take_effects();
        for effect in effects {
            let ImagesEffect::Send { request: request @ ImagesRequest::Save(_), .. } = effect else { continue };
            let Some((handle, handlers, owner)) = s.create_images.channels() else { break };
            let saved = finish(&handle, async move { handlers.handle(&owner, workflow_request(request)).await });
            if let Some(Err(error)) = saved {
                eprintln!("[create-images] The last edit could not be saved: {}", error.0);
            }
        }
    }
}

/// Before the app goes: the canvas's last edits are saved too, unless the person let them go. A
/// quit from the window saved them already ([`may_close`]); the system can end the app without it.
pub(crate) fn save_canvas_before_quit(s: &mut App) {
    if !s.create_images.discarded && !s.design_pane.save_before_quit(CANVAS_SAVE_WAIT) {
        eprintln!("aiden: the canvas's last edits were not saved while quitting");
    }
}

/// The runs end and their ledger closes, before the studio asset store does.
pub(crate) fn stop_runs(s: &mut App) -> Option<aiden_kernel::TeardownWork> {
    let owner = Arc::clone(&s.create_images.owner);
    let Some((handle, studio)) = s.create_images.studio() else {
        owner.invalidate();
        return None;
    };
    let (handle, runtime) = (handle.clone(), studio.runtime.clone());
    Some(Box::new(move || {
        handle.block_on(runtime.shutdown("app-quit"));
        owner.invalidate();
    }))
}
