//! Wiring of the Tier-3 pure cores (`aiden_shell_core::{lifecycle, window_controls,
//! app_navigation, readiness, history, drafts}`, `aiden_composer_core::type_focus`,
//! `core::native_ipc`, and `core::transcript_images`) into [`App`].

mod window_asks;
pub(crate) use window_asks::WritesApart;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Value, json};
use aiden_shell_core::app_navigation::{
    AidenAppNavigation, NavigationError, NavigationOwner, NavigationResult, OpenOutcome,
};
use aiden_shell_core::drafts::{ChatDraftGitMode, ChatDraftHost, ChatDrafts, CreateDraftOptions, DraftError};
use aiden_shell_core::history::{Blocker, BlockerId, GuardedHistory, HistoryAction, TraversalId, TraversalOutcome};
use aiden_shell_core::lifecycle::{
    CloseEffect, CloseEvent, CloseFlow, CloseKind, LifecycleCheck, should_quit_after_all_windows_close,
};
use aiden_shell_core::readiness::RendererReadinessGate;
use aiden_shell_core::route::Route;
use aiden_shell_core::storage::{KeyValueStorage, MemoryStorage};
use aiden_shell_core::window_controls::{
    ControlledWindow, WINDOW_STATE_NOTIFICATION_CHANNEL, WindowControlsTracker, handle_window_control,
};
use aiden_ui::bg_drop;
use aiden_ui::image_budget::{
    BudgetTier, ImageBucket, ImageBudget, MAX_ENCODED_IMAGE_BYTES, cache_key_for_source, estimated_decoded_bytes,
    safe_decode_limits,
};

use crate::app::{App, AppEvent, LaunchEnv, UiEvent, WakeSlot};
use crate::core::native_ipc::{BroadcastReceiver, BroadcastReceivers};
use crate::core::transcript_images::{AbortSignal, DocumentOwner, TranscriptImageHandler, Unsubscribe};

/// Channels broadcast over `native_ipc` in the v0.1 desktop app.
pub const SETTINGS_CHANGED_CHANNEL: &str = "settings:changed";
pub const APPEARANCE_CHANGED_CHANNEL: &str = "settings:appearance-changed";

/// Current window state observed/applied by `window_controls`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowStateSnapshot {
    pub maximized: bool,
    pub full_screen: bool,
    pub minimized: bool,
    pub minimize_calls: u32,
    pub destroyed: bool,
}

#[derive(Debug, Default)]
struct BroadcastState {
    destroyed: bool,
    received: Vec<(String, Value)>,
}

/// In-process broadcast receiver for `core::native_ipc::BroadcastReceivers`.
#[derive(Clone, Default)]
pub struct AppBroadcastReceiver(Arc<Mutex<BroadcastState>>);

impl AppBroadcastReceiver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mark_destroyed(&self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).destroyed = true;
    }

    pub fn received(&self) -> Vec<(String, Value)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).received.clone()
    }
}

impl BroadcastReceiver for AppBroadcastReceiver {
    fn is_destroyed(&self) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).destroyed
    }

    fn send(&self, channel: &str, payload: &Value) -> Result<(), String> {
        let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.destroyed {
            return Err("Render frame was disposed".to_owned());
        }
        guard.received.push((channel.to_owned(), payload.clone()));
        Ok(())
    }
}

type DestroyListenerList = Vec<(u64, Box<dyn Fn() + Send + Sync>)>;

/// Shared listener registry so `Unsubscribe` is `'static` with zero unsafe code.
struct ListenerRegistry {
    destroyed: AtomicBool,
    next_listener: AtomicU64,
    listeners: Mutex<DestroyListenerList>,
}

impl ListenerRegistry {
    fn new() -> Self {
        Self { destroyed: AtomicBool::new(false), next_listener: AtomicU64::new(1), listeners: Mutex::new(Vec::new()) }
    }
}

/// Safe, `'static` `DocumentOwner` backed by an `Arc<ListenerRegistry>`.
pub struct SafeDocumentOwner {
    id: u64,
    document_id: String,
    registry: Arc<ListenerRegistry>,
}

impl SafeDocumentOwner {
    pub fn new(id: u64, document_id: String) -> Self {
        Self { id, document_id, registry: Arc::new(ListenerRegistry::new()) }
    }

    pub fn invalidate(&self) {
        self.registry.destroyed.store(true, Ordering::SeqCst);
        let listeners = std::mem::take(&mut *self.registry.listeners.lock().unwrap_or_else(PoisonError::into_inner));
        for (_, listener) in listeners {
            listener();
        }
    }
}

impl SafeDocumentOwner {
    /// Whether the document has gone.
    pub(crate) fn destroyed(&self) -> bool {
        self.registry.destroyed.load(Ordering::SeqCst)
    }

    /// Adds a listener, or calls it at once when the document has gone. The result removes it.
    fn listen(&self, listener: Box<dyn Fn() + Send + Sync>) -> impl FnOnce() + Send + Sync + use<> {
        let id = if self.destroyed() {
            listener();
            None
        } else {
            let id = self.registry.next_listener.fetch_add(1, Ordering::SeqCst);
            self.registry.listeners.lock().unwrap_or_else(PoisonError::into_inner).push((id, listener));
            Some(id)
        };
        let registry = Arc::clone(&self.registry);
        move || {
            registry.listeners.lock().unwrap_or_else(PoisonError::into_inner).retain(|(kept, _)| Some(*kept) != id);
        }
    }
}

impl aiden_studio::StudioAssetGrantOwner for SafeDocumentOwner {
    fn id(&self) -> u64 {
        self.id
    }

    fn document_id(&self) -> &str {
        &self.document_id
    }

    fn is_destroyed(&self) -> bool {
        self.destroyed()
    }

    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> aiden_studio::InvalidationUnsubscribe {
        Box::new(self.listen(listener))
    }
}

impl DocumentOwner for SafeDocumentOwner {
    fn id(&self) -> u64 {
        self.id
    }

    fn document_id(&self) -> String {
        self.document_id.clone()
    }

    fn is_destroyed(&self) -> bool {
        self.registry.destroyed.load(Ordering::SeqCst)
    }

    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> Unsubscribe {
        Box::new(self.listen(listener))
    }
}

/// Draft host adapter connecting `aiden_shell_core::drafts::ChatDrafts` to the desktop composer drafts.
struct AppDraftHost {
    texts: Rc<RefCell<HashMap<String, String>>>,
}

impl ChatDraftHost for AppDraftHost {
    fn discard_composer_draft(&self, id: &str) {
        self.texts.borrow_mut().remove(id);
    }

    fn composer_draft_text(&self, id: &str) -> String {
        self.texts.borrow().get(id).cloned().unwrap_or_default()
    }

    fn clear_design_element_chips(&self, _id: &str) {}
}

/// A step that needs the window's own [`rune::Tx`].
pub(crate) type AfterWindowTask = Box<dyn FnOnce(&mut App, &mut rune::Tx)>;

/// Every wired shell/composer/transcript core owned by [`App`].
pub struct ShellCores {
    pub lifecycle_check: LifecycleCheck,
    pub lifecycle_errors: Rc<RefCell<Vec<String>>>,
    pub close_flow: CloseFlow,
    pub window: WindowStateSnapshot,
    /// The Linux tray icon while Aiden Remote runs with no window.
    pub background_tray: crate::core::background_tray::BackgroundTray,
    pub window_controls: WindowControlsTracker,
    /// The native window's maximized state as last observed by `poll` (Electron's
    /// `maximize`/`unmaximize` events): the drawn controls follow `app:window-state`
    /// (`window.maximized`), which only a native change re-reads.
    pub native_maximized_seen: bool,
    /// The native window's full-screen state as last observed by `poll`.
    pub native_full_screen_seen: bool,
    /// Window changes a chat asked for, for the next event to carry out.
    pub(crate) window_asks: Vec<aiden_shell::window_controls::WindowAction>,
    /// What a window task left for the window itself, such as text for the clipboard.
    pub(crate) after_window_task: Vec<AfterWindowTask>,
    /// A window task opened a new chat: its message box takes focus.
    pub(crate) focus_composer_asked: bool,
    pub app_navigation: AidenAppNavigation,
    pub readiness: RendererReadinessGate,
    pub guarded_history: GuardedHistory,
    pending_traversals: HashMap<TraversalId, isize>,
    pub drafts: ChatDrafts,
    draft_texts: Rc<RefCell<HashMap<String, String>>>,
    pub draft_storage: Rc<MemoryStorage>,
    pub broadcasts: BroadcastReceivers<String, AppBroadcastReceiver>,
    pub main_receiver: AppBroadcastReceiver,
    pub transcript_images: Arc<TranscriptImageHandler>,
    pub document_owner: Arc<SafeDocumentOwner>,
    pub document_id_num: u64,
    pub document_id: String,
    pub image_cache: Arc<rune::ImageCache>,
    pub image_budget: Arc<ImageBudget>,
    /// Last synced composer image-attachment pin keys (skips redundant per-poll budget locks).
    composer_pin_keys: RefCell<Vec<String>>,
    /// Last synced live device framebuffer size (skips redundant per-poll budget locks).
    device_frame_size: std::cell::Cell<Option<(u32, u32)>>,
    /// Pictures last drawn as pending, so the window redraws once they are decoded.
    pub decoding: Rc<RefCell<Vec<rune::Image>>>,
    pub svg_previews: Rc<RefCell<HashMap<String, rune::Image>>>,
}

impl Drop for ShellCores {
    fn drop(&mut self) {
        self.document_owner.invalidate();
        self.main_receiver.mark_destroyed();
    }
}

impl ShellCores {
    /// How a picture draws now. One still being decoded is drawn again when it is ready.
    pub fn picture(&self, image: rune::Image) -> aiden_feature_transcript::AttachmentImage {
        use aiden_feature_transcript::AttachmentImage;
        if !image.is_ready() {
            self.decoding.borrow_mut().push(image);
            AttachmentImage::Pending
        } else if image.error().is_some() {
            AttachmentImage::Failed
        } else {
            AttachmentImage::Ready(image)
        }
    }

    /// Whether a picture drawn as pending has been decoded since.
    pub fn take_decoded(&self) -> bool {
        let mut decoding = self.decoding.borrow_mut();
        let ready = decoding.iter().any(rune::Image::is_ready);
        if ready {
            // The redraw asks again for any that still isn't.
            let old = std::mem::take(&mut *decoding);
            bg_drop::drop_if_nonempty_off_ui(old);
        }
        ready
    }

    /// Pins every unsubmitted composer image attachment key in the shared [`ImageBudget`] so
    /// tab-switch and rest trims never evict staged composer attachments. Skips locking when the
    /// staged image attachment set has not changed since the last poll.
    pub fn sync_composer_pins(&self, attachments: &[aiden_protocol::Attachment]) {
        let mut prev = self.composer_pin_keys.borrow_mut();
        let any_image = attachments.iter().any(|a| a.kind == aiden_protocol::AttachmentKind::Image);
        if !any_image && prev.is_empty() {
            return;
        }
        let next: Vec<String> = attachments
            .iter()
            .filter_map(|a| {
                if a.kind != aiden_protocol::AttachmentKind::Image {
                    return None;
                }
                a.url
                    .as_deref()
                    .or(a.sha256.as_deref())
                    .or(a.data.as_deref())
                    .map(cache_key_for_source)
                    .or_else(|| Some(a.id.clone()))
            })
            .collect();
        if *prev == next {
            return;
        }
        self.image_budget.set_composer_attachments(&next);
        *prev = next;
    }

    /// Accounts the live device viewer's active framebuffer in the shared [`ImageBudget`] in a
    /// single lock acquisition, skipping redundant per-poll locks while `frame_size` is unchanged.
    pub(crate) fn sync_device_frame_budget(&self, frame_size: Option<(u32, u32)>) {
        const DEVICE_FRAME_KEY: &str = "device-live-frame";
        if self.device_frame_size.get() == frame_size {
            return;
        }
        self.device_frame_size.set(frame_size);
        if let Some((w, h)) = frame_size {
            self.image_budget.record_and_protect(
                ImageBucket::Devices,
                DEVICE_FRAME_KEY,
                estimated_decoded_bytes(w, h),
                None,
            );
        } else {
            self.image_budget.remove(ImageBucket::Devices, DEVICE_FRAME_KEY);
        }
    }

    /// Trims budgeted decoded images to `tier`'s ceiling and drops any evicted SVG preview mirrors
    /// off the UI thread.
    pub fn trim_images(&self, tier: BudgetTier) {
        let report = self.image_budget.enforce(tier);
        if report.evicted.is_empty() {
            return;
        }
        let mut previews = self.svg_previews.borrow_mut();
        let mut evicted_images = Vec::new();
        for (bucket, key) in report.evicted {
            if bucket == ImageBucket::Shell
                && let Some(img) = previews.remove(&key)
            {
                evicted_images.push(img);
            }
        }
        bg_drop::drop_if_nonempty_off_ui(evicted_images);
    }

    /// Initializes all wired pure cores for a window launch.
    pub fn new(env: &LaunchEnv, wake: WakeSlot) -> Self {
        let lifecycle_errors = Rc::new(RefCell::new(Vec::new()));
        let recorded = Rc::clone(&lifecycle_errors);
        let lifecycle_check = LifecycleCheck::new(move |err| recorded.borrow_mut().push(err));
        let draft_texts = Rc::new(RefCell::new(HashMap::new()));
        let draft_storage = Rc::new(MemoryStorage::new());
        let storage: Rc<dyn KeyValueStorage> = Rc::clone(&draft_storage) as Rc<dyn KeyValueStorage>;
        let drafts = ChatDrafts::new(
            Box::new(AppDraftHost { texts: Rc::clone(&draft_texts) }),
            Some(storage),
            Arc::clone(&env.clock),
            Arc::clone(&env.ids),
            aiden_subagents::safe_text::is_safe_subagent_identifier,
        );
        let mut broadcasts = BroadcastReceivers::new();
        let main_receiver = AppBroadcastReceiver::new();
        broadcasts.register("main".to_owned(), main_receiver.clone(), None);
        let document_id = env.ids.uuid();
        let document_owner = Arc::new(SafeDocumentOwner::new(1, document_id.clone()));
        let image_cache = Arc::new(rune::ImageCache::new(Arc::new(move || wake.wake())));
        let image_budget = Arc::new(ImageBudget::new(Arc::clone(&env.clock)));
        Self {
            background_tray: crate::core::background_tray::BackgroundTray::new(env.platform),
            lifecycle_check,
            lifecycle_errors,
            close_flow: CloseFlow::new(),
            window: WindowStateSnapshot::default(),
            window_controls: WindowControlsTracker::new(),
            native_maximized_seen: false,
            native_full_screen_seen: false,
            window_asks: Vec::new(),
            after_window_task: Vec::new(),
            focus_composer_asked: false,
            app_navigation: AidenAppNavigation::new(),
            readiness: RendererReadinessGate::new(),
            guarded_history: GuardedHistory::new("/"),
            pending_traversals: HashMap::new(),
            drafts,
            draft_texts,
            draft_storage,
            broadcasts,
            main_receiver,
            transcript_images: Arc::new(TranscriptImageHandler::new()),
            document_owner,
            document_id_num: 1,
            document_id,
            image_cache,
            image_budget,
            composer_pin_keys: RefCell::new(Vec::new()),
            device_frame_size: std::cell::Cell::new(None),
            decoding: Rc::default(),
            svg_previews: Rc::new(RefCell::new(HashMap::new())),
        }
    }
}

#[derive(Default)]
struct WindowActions {
    minimize: bool,
    toggle_maximized: bool,
    close: bool,
}

struct AppWindowAdapter {
    document_id: u64,
    state: WindowStateSnapshot,
    actions: WindowActions,
}

impl ControlledWindow for AppWindowAdapter {
    fn document_id(&self) -> u64 {
        self.document_id
    }

    fn is_destroyed(&self) -> bool {
        self.state.destroyed
    }

    fn is_maximized(&self) -> bool {
        self.state.maximized
    }

    fn is_full_screen(&self) -> bool {
        self.state.full_screen
    }

    fn minimize(&mut self) {
        self.state.minimized = true;
        self.state.minimize_calls = self.state.minimize_calls.saturating_add(1);
        self.actions.minimize = true;
    }

    fn maximize(&mut self) {
        self.state.maximized = true;
        self.actions.toggle_maximized = true;
    }

    fn unmaximize(&mut self) {
        self.state.maximized = false;
        self.actions.toggle_maximized = true;
    }

    fn close(&mut self) {
        self.actions.close = true;
    }
}

struct ReadOnlyWindow {
    document_id: u64,
    state: WindowStateSnapshot,
}

impl ControlledWindow for ReadOnlyWindow {
    fn document_id(&self) -> u64 {
        self.document_id
    }

    fn is_destroyed(&self) -> bool {
        self.state.destroyed
    }

    fn is_maximized(&self) -> bool {
        self.state.maximized
    }

    fn is_full_screen(&self) -> bool {
        self.state.full_screen
    }

    fn minimize(&mut self) {}
    fn maximize(&mut self) {}
    fn unmaximize(&mut self) {}
    fn close(&mut self) {}
}

impl App {
    /// Whether closing the last window keeps the app running (macOS) rather than quitting (Linux).
    pub fn keeps_running_on_close(&self) -> bool {
        !should_quit_after_all_windows_close(self.env.platform, self.services.remote.keeps_application_alive())
    }

    /// Routes window close requests through `aiden_shell_core::lifecycle` (`CloseFlow`,
    /// `LifecycleCheck`, `should_quit_after_all_windows_close`).
    pub fn handle_close_request(&mut self, tx: &mut rune::Tx) -> rune::CloseResponse {
        // Only an open window asks to close, so a closed one has been opened again.
        self.window_reopened();
        // NOTE V7-2: unsaved Images edits and image requests on the wire ask first.
        if !crate::create_images::may_close(self, crate::create_images::CloseRequest::Window, tx) {
            return rune::CloseResponse::Defer;
        }
        self.finish_close_request(tx)
    }

    /// The close itself, once nothing holds it.
    pub(crate) fn finish_close_request(&mut self, tx: &mut rune::Tx) -> rune::CloseResponse {
        let kind = if self.keeps_running_on_close() { CloseKind::Window } else { CloseKind::Quit };
        if self.shell_cores.window.destroyed
            || (kind == CloseKind::Quit && !crate::kernel_features::teardown::commit_quit(self))
            || !self.shell_cores.lifecycle_check.try_begin()
        {
            return rune::CloseResponse::Defer;
        }
        let clock = Arc::clone(&self.env.clock);
        let effects = self.shell_cores.close_flow.step(CloseEvent::Request(kind), &[], &*clock);
        let mut response = rune::CloseResponse::Defer;
        for effect in effects {
            match effect {
                CloseEffect::SaveState => {
                    self.invalidate_document_owners();
                    self.shell_cores.readiness.dispose();
                    self.ready = self.shell_cores.readiness.is_ready();
                    for done in self.shell_cores.close_flow.step(CloseEvent::StateSaved, &[], &*clock) {
                        match done {
                            CloseEffect::DestroyWindow => {
                                self.shell_cores.window.destroyed = true;
                                response = rune::CloseResponse::Close;
                            }
                            CloseEffect::Quit => {
                                self.shell_cores.window.destroyed = true;
                                tx.quit();
                                response = rune::CloseResponse::Close;
                            }
                            _ => {}
                        }
                    }
                }
                CloseEffect::DestroyWindow => {
                    self.shell_cores.window.destroyed = true;
                    response = rune::CloseResponse::Close;
                }
                CloseEffect::Quit => {
                    self.shell_cores.window.destroyed = true;
                    tx.quit();
                    response = rune::CloseResponse::Close;
                }
                CloseEffect::Ask { .. } | CloseEffect::Cancelled | CloseEffect::Ignored => {}
            }
        }
        self.shell_cores.lifecycle_check.release();
        if response == rune::CloseResponse::Close && kind == CloseKind::Window {
            self.terminal.set_window_active(false);
            self.report_goal_view();
            self.show_background_tray();
        }
        response
    }

    /// `linuxBackgroundTray.show()` after the last window closed (`shouldShowLinuxBackgroundTray`):
    /// Quick Chat, the dictation pill and the Bot heads are auxiliary windows.
    fn show_background_tray(&mut self) {
        use aiden_shell_core::linux_background_tray::{LinuxBackgroundTrayInput, should_show_linux_background_tray};
        if should_show_linux_background_tray(&LinuxBackgroundTrayInput {
            platform: self.env.platform,
            background_service_running: self.services.remote.keeps_application_alive(),
            shutting_down: self.update_quit_requested || self.services.quit.is_committed(),
            remaining_windows_auxiliary: Vec::new(),
        }) {
            self.shell_cores.background_tray.show();
        }
    }

    /// `showMainWindow`: opens or raises Aiden's window.
    pub fn show_main_window(&mut self) {
        self.window_reopened();
        self.navigation.main_window.bring_forward();
    }

    /// Opens Aiden's window again if it is closed.
    pub(crate) fn show_closed_main_window(&mut self) {
        if self.shell_cores.window.destroyed {
            self.show_main_window();
        }
    }

    /// A closed window is back (the Dock, the tray icon, a link or another launch): it is a new
    /// document (`createMainWindow`), can be closed again, and the tray icon goes.
    pub fn window_reopened(&mut self) {
        if !self.shell_cores.window.destroyed {
            return;
        }
        self.shell_cores.window.destroyed = false;
        self.terminal.set_window_active(true);
        self.shell_cores.close_flow = CloseFlow::new();
        self.renew_document();
        self.shell_cores.background_tray.hide();
    }

    fn renew_document(&mut self) {
        self.shell_cores.document_id = self.env.ids.uuid();
        self.services.provider_services.sign_in.set_document_id(&self.shell_cores.document_id);
        self.shell_cores.document_owner =
            Arc::new(SafeDocumentOwner::new(self.shell_cores.document_id_num, self.shell_cores.document_id.clone()));
    }

    /// Invalidates in-flight document-owned requests (`app_navigation`, `transcript_images`, provider sign-in).
    pub fn invalidate_document_owners(&mut self) {
        self.shell_cores.app_navigation.invalidate(self.shell_cores.document_id_num, &self.shell_cores.document_id);
        self.shell_cores.document_owner.invalidate();
        self.create_images.invalidate_document();
        crate::providers::sign_in::invalidate_owner(self, None);
    }

    /// Handles an `app:window:*` control command via `aiden_shell_core::window_controls`.
    pub fn window_control(
        &mut self,
        channel: &str,
        sender_id: u64,
        argument: Option<&Value>,
        tx: &mut rune::Tx,
    ) -> Option<Value> {
        let mut adapter = AppWindowAdapter {
            document_id: self.shell_cores.document_id_num,
            state: self.shell_cores.window,
            actions: WindowActions::default(),
        };
        let mut popup_at = None;
        let reply = handle_window_control(channel, sender_id, Some(&mut adapter), argument, |_window, point| {
            popup_at = Some((point.x as f32, point.y as f32));
            true
        })?;
        self.shell_cores.window = adapter.state;
        if adapter.actions.minimize {
            tx.minimize();
        }
        if adapter.actions.toggle_maximized {
            tx.toggle_maximized();
            let event = if self.shell_cores.window.maximized { "maximize" } else { "unmaximize" };
            self.emit_window_controls_state(event);
        }
        if adapter.actions.close && self.handle_close_request(tx) == rune::CloseResponse::Close {
            tx.close_window();
        }
        if let Some(point) = popup_at {
            crate::menu::open_popup(self, point, tx);
        }
        Some(reply)
    }

    /// Tracks native window maximize/resize events and broadcasts `app:window-state` on changes.
    pub fn sync_window_controls(&mut self, event: &str, tx: &rune::Tx) {
        self.shell_cores.window.maximized = tx.window_maximized();
        self.emit_window_controls_state(event);
    }

    /// Whether the desktop menu bar is visible: not when Aiden draws its own Linux title bar, nor
    /// in a tiling window manager, where the main menu button stands in for it.
    pub fn menu_bar_visible(&self) -> bool {
        !self.shell.has_window_menu_button()
    }

    /// Applies an observed `app:window-state` update (`maximized`, `fullScreen`).
    pub fn set_window_state(&mut self, maximized: bool, full_screen: bool) {
        self.shell_cores.window.maximized = maximized;
        self.shell_cores.window.full_screen = full_screen;
        self.shell.window_full_screen = full_screen;
        self.emit_window_controls_state(if full_screen {
            "enter-full-screen"
        } else if maximized {
            "maximize"
        } else {
            "unmaximize"
        });
    }

    /// Dispatches a click on Aiden's own Linux window controls through `window_controls`.
    pub fn run_window_control_action(&mut self, action: aiden_shell::window_controls::WindowAction, tx: &mut rune::Tx) {
        use aiden_shell::window_controls::WindowAction;
        use aiden_shell_core::window_controls::{
            WINDOW_CLOSE_CHANNEL, WINDOW_MINIMIZE_CHANNEL, WINDOW_TOGGLE_MAXIMIZE_CHANNEL,
        };
        let channel = match action {
            WindowAction::Minimize => WINDOW_MINIMIZE_CHANNEL,
            WindowAction::ToggleMaximize => WINDOW_TOGGLE_MAXIMIZE_CHANNEL,
            WindowAction::Close => WINDOW_CLOSE_CHANNEL,
        };
        let doc_id = self.shell_cores.document_id_num;
        let _ = self.window_control(channel, doc_id, None, tx);
        self.shell.window_full_screen = self.shell_cores.window.full_screen;
    }

    fn emit_window_controls_state(&mut self, event: &str) {
        let window = ReadOnlyWindow { document_id: self.shell_cores.document_id_num, state: self.shell_cores.window };
        if let Some(next) = self.shell_cores.window_controls.on_event(event, &window) {
            let payload = json!({ "maximized": next.maximized, "fullScreen": next.full_screen });
            self.broadcast_notification(WINDOW_STATE_NOTIFICATION_CHANNEL, &payload);
        }
    }

    /// Current document owner for `AidenAppNavigation`.
    pub fn navigation_owner(&self) -> NavigationOwner {
        NavigationOwner {
            id: self.shell_cores.document_id_num,
            document_id: self.shell_cores.document_id.clone(),
            remote: false,
            destroyed: self.shell_cores.window.destroyed,
        }
    }

    /// Opens an in-app destination through `aiden_shell_core::app_navigation::AidenAppNavigation`.
    pub fn request_app_navigation(&mut self, destination: &str) -> Result<NavigationResult, NavigationError> {
        let owner = self.navigation_owner();
        let outcome =
            self.shell_cores.app_navigation.open(destination, Some(&owner), false, &*self.env.clock, &*self.env.ids)?;
        match outcome {
            OpenOutcome::Done(result) => Ok(result),
            OpenOutcome::Pending(request) => {
                let status = if self.modal_open() || self.held_by_open_work() {
                    "blocked"
                } else {
                    self.navigate(Route::parse(&request.path));
                    "opened"
                };
                Ok(self.shell_cores.app_navigation.acknowledge(Some(&request.request_id), status, &owner).unwrap_or(
                    NavigationResult {
                        status: aiden_shell_core::app_navigation::NavigationStatus::Unavailable,
                        destination: aiden_shell_core::app_navigation::AidenDestination::Appearance,
                    },
                ))
            }
        }
    }

    /// Reloads profile/app state across a readiness reset (the Rune analogue of renderer reload).
    pub fn reload_state(&mut self) {
        self.shell_cores.readiness.reset();
        self.ready = self.shell_cores.readiness.is_ready();
        self.invalidate_document_owners();
        self.renew_document();
        self.transcript_ui.images.clear();
        self.reload_settings();
        self.reload_providers();
        self.reload_workspaces();
        self.reload_chats();
        if self.open_chat_id().is_some() {
            self.reload_transcript();
        }
        self.sync();
        self.shell_cores.readiness.mark_ready();
        self.ready = self.shell_cores.readiness.is_ready();
    }

    /// Ensures `GuardedHistory` mirrors `self.history`/`self.history_index` if a scene mutated them directly.
    pub(crate) fn sync_guarded_history_to_vec(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let target_path = self.route().path();
        if self.shell_cores.guarded_history.location().pathname == target_path
            && self.shell_cores.guarded_history.can_go_back() == (self.history_index > 0)
            && self.shell_cores.guarded_history.can_go_forward() == (self.history_index + 1 < self.history.len())
        {
            return;
        }
        let mut gh = GuardedHistory::new(&self.history[0].path());
        for r in self.history.iter().skip(1) {
            gh.push(&r.path());
        }
        let back_steps = self.history.len().saturating_sub(1).saturating_sub(self.history_index);
        for _ in 0..back_steps {
            let _ = gh.traverse(-1, HistoryAction::Back, true);
        }
        self.shell_cores.guarded_history = gh;
        self.shell_cores.pending_traversals.clear();
    }

    /// Pushes a route onto both `self.history` and `GuardedHistory`, carrying any active
    /// `aidenBotList` request across Bots routes (`carryBotListRequest` in `bot-routes.ts`).
    pub(crate) fn push_route_to_history(&mut self, route: Route) {
        let carry = self.bot_list_requested() && crate::bots::ui::parse_bots_route(&route.path()).is_some();
        self.push_route_to_history_with_bot_list(route, carry);
    }

    /// Pushes a route onto both `self.history` and `GuardedHistory` with an explicit `aidenBotList`
    /// flag for the new history entry.
    pub(crate) fn push_route_to_history_with_bot_list(&mut self, route: Route, bot_list: bool) {
        self.sync_guarded_history_to_vec();
        self.shell_cores.guarded_history.push(&route.path());
        self.history.truncate(self.history_index + 1);
        self.bot_list_history.resize(self.history.len(), false);
        self.history.push(route);
        self.bot_list_history.push(bot_list);
        self.history_index = self.history.len() - 1;
    }

    /// Shows the chat a draft became. The web's draft already sits at its chat's own address, so the
    /// first send is no navigation: the draft's entry becomes the chat's, with no step for Back.
    pub(crate) fn enter_promoted_chat(&mut self, chat_id: &str) {
        let route = Route::Chat { chat_id: chat_id.to_owned() };
        if matches!(self.route(), Route::Home) {
            self.sync_guarded_history_to_vec();
            self.replace_route_in_history(route);
        } else {
            self.push_route_to_history(route);
        }
    }

    /// Replaces the current route in both `self.history` and `GuardedHistory`, carrying any
    /// `aidenBotList` flag while staying on a Bots route.
    pub(crate) fn replace_route_in_history(&mut self, route: Route) {
        let carry = self.bot_list_requested() && crate::bots::ui::parse_bots_route(&route.path()).is_some();
        self.shell_cores.guarded_history.replace(&route.path());
        self.history[self.history_index] = route;
        self.bot_list_history.resize(self.history.len(), false);
        self.bot_list_history[self.history_index] = carry;
    }

    /// Traverses back/forward through `GuardedHistory`.
    pub(crate) fn traverse_guarded_history(&mut self, direction: i32) {
        self.sync_guarded_history_to_vec();
        let next = self.history_index as i64 + i64::from(direction);
        if next < 0 || next as usize >= self.history.len() {
            return;
        }
        let outcome = match direction {
            -1 => self.shell_cores.guarded_history.back(),
            1 => self.shell_cores.guarded_history.forward(),
            d => self.shell_cores.guarded_history.traverse(
                d as isize,
                if d < 0 { HistoryAction::Back } else { HistoryAction::Forward },
                false,
            ),
        };
        match outcome {
            TraversalOutcome::Traversed => {
                self.history_index = next as usize;
                self.after_navigation();
            }
            TraversalOutcome::Pending(id) => {
                self.shell_cores.pending_traversals.insert(id, direction as isize);
            }
            TraversalOutcome::Blocked | TraversalOutcome::Superseded => {
                // `environmentWorkBlockedReason` (history-nav.tsx).
                self.held_by_open_work();
            }
        }
    }

    /// Registers a navigation leave blocker on `GuardedHistory`.
    pub fn add_navigation_blocker(&mut self, blocker: Blocker) -> BlockerId {
        self.sync_guarded_history_to_vec();
        self.shell_cores.guarded_history.block(blocker)
    }

    /// Releases a navigation leave blocker.
    pub fn remove_navigation_blocker(&mut self, id: BlockerId) {
        self.shell_cores.guarded_history.release(id);
    }

    /// Answers a pending `GuardedHistory` traversal blocker.
    pub fn decide_navigation(&mut self, id: TraversalId, block: bool) -> TraversalOutcome {
        let delta = self.shell_cores.pending_traversals.remove(&id).unwrap_or(0);
        let outcome = self.shell_cores.guarded_history.decide(id, block);
        if outcome == TraversalOutcome::Traversed {
            let next = self.history_index as isize + delta;
            if next >= 0 && (next as usize) < self.history.len() {
                self.history_index = next as usize;
                self.after_navigation();
            }
        }
        outcome
    }

    /// Ensures the current draft exists in `aiden_shell_core::drafts::ChatDrafts` for its workspace.
    pub fn sync_current_draft(&mut self, workspace_id: Option<&str>) {
        let id = self.draft_id.clone();
        let ws = workspace_id
            .map(str::to_owned)
            .or_else(|| self.composer_snap.active_workspace_id.clone())
            .unwrap_or_default();
        self.shell_cores.draft_texts.borrow_mut().insert(id.clone(), self.composer.edit.text.clone());
        // A draft the store refuses (an empty id, a sent draft) keeps its previous record: the
        // composer still works, only the remembered git mode is not updated.
        let _refused = if self.shell_cores.drafts.get(&id).is_some() {
            self.shell_cores.drafts.update(&id, Some(&ws), None).err()
        } else {
            self.shell_cores.drafts.create(&ws, CreateDraftOptions { id: Some(id), ..Default::default() }).err()
        };
    }

    /// Sets the git mode (`checkout` or `worktree`) of the active draft, remembering it per workspace.
    pub fn set_draft_git_mode(&mut self, mode: ChatDraftGitMode) -> Result<(), DraftError> {
        self.sync_current_draft(None);
        let id = self.draft_id.clone();
        self.shell_cores.drafts.set_git_mode(&id, mode)
    }

    /// The remembered git mode for draft `id`.
    pub fn draft_git_mode(&self, id: &str) -> ChatDraftGitMode {
        self.shell_cores.drafts.get(id).map_or(ChatDraftGitMode::Checkout, |d| d.git_mode)
    }

    /// Whether draft `id` becomes a Temporary chat, as Quick Chat handed it over.
    pub fn draft_is_temporary(&self, id: &str) -> bool {
        self.shell_cores.drafts.get(id).is_some_and(|draft| draft.chat.ephemeral)
    }

    /// Marks draft `id` committed/sent in `ChatDrafts` when its first message starts a chat.
    pub(crate) fn commit_draft_send(&mut self, id: &str) {
        if self.shell_cores.drafts.begin_send(id).is_ok() {
            self.shell_cores.drafts.finish_send(id, true);
        }
        // Its row goes with it: the sidebar has no chat that takes a Temporary one's place.
        self.draft_workspaces.remove(id);
    }

    /// Registers an additional `BroadcastReceiver` (e.g. an auxiliary window or test observer).
    pub fn register_broadcast_receiver(
        &mut self,
        key: String,
        receiver: AppBroadcastReceiver,
        channels: Option<BTreeSet<String>>,
    ) {
        self.shell_cores.broadcasts.register(key, receiver, channels);
    }

    /// Delivers a notification through `core::native_ipc::BroadcastReceivers`.
    pub fn broadcast_notification(&mut self, channel: &str, payload: &Value) {
        self.shell_cores.broadcasts.deliver(channel, payload, |_| {});
    }

    /// All notifications delivered to the main window receiver.
    pub fn received_broadcasts(&self) -> Vec<(String, Value)> {
        self.shell_cores.main_receiver.received()
    }

    /// Loads an external transcript Markdown image after the reader clicked "Load image",
    /// enforcing per-document/total limits, decompression-bomb caps, shared pixel budgets, and
    /// abort-on-invalidation via `core::transcript_images`.
    pub fn load_transcript_image(&mut self, src: &str) {
        let src = src.to_owned();
        let handler = Arc::clone(&self.shell_cores.transcript_images);
        let owner = Arc::clone(&self.shell_cores.document_owner);
        let ui = self.services.ui.clone();
        let cache = Arc::clone(&self.shell_cores.image_cache);
        let budget = Arc::clone(&self.shell_cores.image_budget);
        let allow_address = self.env.transcript_image_allow_address.clone();
        let spawn = move || {
            let result = load_image_blocking(&handler, &*owner, &src, &cache, &budget, allow_address);
            ui.send(UiEvent::App(AppEvent::TranscriptImageLoaded { src, result }));
        };
        if let Some(bg) = &self.services.background {
            install_bg_drop_pool(bg.runtime.handle().clone());
            bg.runtime.spawn_blocking(spawn);
        } else {
            std::thread::spawn(spawn);
        }
    }
}

/// Installs the desktop's existing Tokio blocking pool as [`aiden_ui::bg_drop`]'s dispatcher so
/// evicted image buffers, diffs, and transcripts free off the UI thread with zero extra idle threads.
pub(crate) fn install_bg_drop_pool(handle: tokio::runtime::Handle) {
    let _installed = bg_drop::install_dispatcher(Arc::new(move |item| {
        drop(handle.spawn_blocking(move || drop(item)));
    }));
}

/// Accounts the live device viewer's active framebuffer in the shared [`ImageBudget`] and protects
/// it from eviction while visible (delegating to [`ShellCores::sync_device_frame_budget`]).
pub(crate) fn sync_device_frame_budget(cores: &ShellCores, frame_size: Option<(u32, u32)>) {
    cores.sync_device_frame_budget(frame_size);
}

fn load_image_blocking(
    handler: &TranscriptImageHandler,
    owner: &dyn DocumentOwner,
    src: &str,
    cache: &rune::ImageCache,
    budget: &ImageBudget,
    allow_address: Option<aiden_web::transport::AllowAddress>,
) -> Result<rune::Image, Option<String>> {
    let bytes = handler
        .load(owner, |signal: AbortSignal| {
            let cancel_signal = signal.clone();
            let options = aiden_web::transport::WebFetchOptions {
                cancel: Some(Arc::new(move || {
                    cancel_signal.aborted().then(|| "The image's window is no longer active.".to_owned())
                })),
                allow_address,
                ..Default::default()
            };
            let (_, bytes) =
                aiden_web::image::fetch_transcript_image_bytes(src, &options).map_err(|e| e.to_string())?;
            if bytes.len() > MAX_ENCODED_IMAGE_BYTES {
                return Err("Image exceeds the maximum allowed payload size.".to_owned());
            }
            Ok(bytes)
        })
        .map_err(Some)?;
    let image = cache.load_with_limits(bytes, safe_decode_limits());
    let [w, h] = image.wait().map_err(|e| Some(e.0.clone()))?;
    // Rune 4742921 `ImageCache` holds `Weak<State>` internally (decoded pixels free as soon as all
    // strong `rune::Image` handles drop), so accounting records `handle: None` here while strong
    // mirror caches (`svg_previews`, `create_images.pictures`) drop evicted handles off-UI.
    budget.record(ImageBucket::Shell, src, estimated_decoded_bytes(w, h), None);
    let _ = budget.enforce(BudgetTier::Active);
    Ok(image)
}

/// Routes unhandled printable typing into the composer via [`crate::type_to_compose::handle_key`].
pub fn handle_type_focus(s: &mut App, ev: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    crate::type_to_compose::handle_key(s, ev, tx)
}
