//! Desktop Bot Bubbles wiring (`aiden-feature-bot-bubbles` + `aiden-bot-handlers::bot_bubbles`).
//!
//! Owns the desktop `BotBubbleService` (`<userData>/bot-bubbles.json`), one transparent Rune
//! overlay per display that holds a head (only the heads, their menu and the open chat take the
//! pointer; every other click reaches what lies beneath), the overlay access guard
//! (`overlay_access`), the shrink/grow transition controller (`overlay_transition` + `CoverWaits`),
//! and the `BotBubbleServicePort` & `BotBubbleWindowPort` IPC adapters.
//!
//! The Aiden window and the overlays run the same [`BotBubbleHeadsState`]. What it asks for goes
//! through [`DesktopBotBubbles::run_commands`]; work that needs the app is queued as an
//! [`OverlayMainAction`], and what became of it comes back as a [`HeadResult`].

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use aiden_bot_handlers::bot_bubbles::{
    BotBubbleCreateOptions, BotBubbleOverlayInfo, BotBubblePlacement as HandlerPlacement, BotBubbleRect,
    BotBubbleSender, BotBubbleServicePort, BotBubbleSide as HandlerSide, BotBubbleWindowPort, CloseBubbleFn,
};
use aiden_bot_handlers::ipc::IpcResult;
use aiden_bots::bot_store::BotStore;
use aiden_config::PortableConfigStores;
use aiden_core::Platform;
use aiden_feature_bot_bubbles::core::{BotBubbleAppSettings, BotBubblePlatform, BubbleOptions};
use aiden_feature_bot_bubbles::head_layout::{BubbleArea, HeadPosition};
use aiden_feature_bot_bubbles::heads::{
    BotBubbleHeadCommand, BotBubbleHeadsState, BotBubbleUiAction, BubbleHeadsHost, bot_bubble_heads_view_with,
};
use aiden_feature_bot_bubbles::overlay_access::{
    BotBubbleOverlayAccess, OverlayAccessError, OverlayIpcHandler, assert_bot_bubble_overlay_bot_access,
    guard_bot_bubble_overlay_handlers,
};
use aiden_feature_bot_bubbles::overlay_transition::{
    OverlayInfoState, OverlayTransition, OverlayTransitionState, TransitionEvent, bot_bubble_transition_view,
    bubbles_for_overlay,
};
use aiden_feature_bot_bubbles::service::{BotBubbleService, BotBubbleServiceDeps};
use aiden_feature_bot_bubbles::shared::{
    BotBubbleHost, BotBubbleOverlayInfo as SharedOverlayInfo, BotBubblePlacement, BotBubbleRect as SharedRect,
    BotBubbleSide, BotBubbleState, BotBubbleTransitionKind,
};
use aiden_feature_bot_bubbles::window_core::{CoverWaits, OverlayDisplay, displays_needing_overlay};
use aiden_json::Value;
use aiden_ui::{Motion, Pal, Type};
use async_trait::async_trait;
use rune::{
    Availability, El, KeyPolicy, OverlayHandle, OverlayInput, OverlayOptions, OverlayPlacement, OverlaySpec,
    PointerButton, PointerEvent, Tx, el,
};

use super::bubble_feed::{self, HeadBoard};
use crate::app::{App, UiSender};
use crate::hosts::kit;

/// Fallback display work area when no displays are reported (headless / tests).
const DEFAULT_OVERLAY_WORK_AREA: SharedRect = SharedRect { x: 0.0, y: 0.0, width: 1440.0, height: 900.0 };
const DEFAULT_PRIMARY_DISPLAY_ID: i64 = 1;

/// Key for one display's Bot Bubbles overlay.
pub fn overlay_window_key(display_id: i64) -> String {
    format!("bot-bubbles-overlay-{display_id}")
}

/// Whether the process is running in unit tests, e2e harness, or without an active Rune display
/// event loop. When `true`, the overlay controller still runs its full state machine, window spec
/// construction, `OverlayInfoState` assignment, and `DesktopOverlayAccess` enforcement without
/// spawning real host OS windows.
pub fn is_e2e_headless() -> bool {
    cfg!(test) || rune::displays().is_empty()
}

/// Environment-aware check for headless/e2e mode using the app's captured [`aiden_core::EnvSnapshot`].
pub fn is_e2e_headless_env(env: &aiden_core::EnvSnapshot) -> bool {
    is_e2e_headless() || env.get("AIDEN_E2E_KEEP_AWAKE_LOG").is_some() || env.get("AIDEN_HEADLESS").is_some()
}

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn platform_to_bubble_platform(platform: Platform) -> BotBubblePlatform {
    match platform {
        Platform::MacOs => BotBubblePlatform::Darwin,
        Platform::Linux => BotBubblePlatform::Linux,
        Platform::Other => BotBubblePlatform::Win32,
    }
}

struct DesktopBubbleDeps {
    file_path: PathBuf,
    platform: BotBubblePlatform,
    stores: Arc<PortableConfigStores>,
    bot_store: Arc<BotStore>,
    ui: UiSender,
}

impl BotBubbleServiceDeps for DesktopBubbleDeps {
    fn file_path(&self) -> &Path {
        &self.file_path
    }

    fn platform(&self) -> BotBubblePlatform {
        self.platform
    }

    fn read_settings(&self) -> Result<BotBubbleAppSettings, String> {
        let raw = self.stores.settings.load().map_err(|e| e.to_string())?;
        let settings = raw.get("settings").unwrap_or(&raw);
        let bot_bubbles_enabled = settings.get("botBubblesEnabled").and_then(Value::as_bool);
        let bot_bubbles_float_over_apps = settings.get("botBubblesFloatOverApps").and_then(Value::as_bool);
        Ok(BotBubbleAppSettings { bot_bubbles_enabled, bot_bubbles_float_over_apps })
    }

    fn bot_exists(&self, bot_id: &str) -> Result<bool, String> {
        self.bot_store.get(bot_id).map(|b| b.is_some()).map_err(|e| e.to_string())
    }

    fn list_bot_ids(&self) -> Result<Vec<String>, String> {
        self.bot_store.list().map(|bots| bots.into_iter().map(|b| b.id).collect()).map_err(|e| e.to_string())
    }

    fn broadcast(&self, _state: &BotBubbleState) {
        self.ui.wake();
    }
}

type ApprovalLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Snapshot of an open (or headless-tracked) per-display Bot Bubbles overlay window.
#[derive(Clone, Debug, PartialEq)]
pub struct OverlayWindowSnapshot {
    pub display_id: i64,
    pub primary: bool,
    pub bounds: SharedRect,
    pub sender: BotBubbleSender,
    pub overlay_info: OverlayInfoState,
    pub window_key: String,
    pub interactive: bool,
    pub dragging: bool,
    pub native_window_open: bool,
}

struct OverlayWindowEntry {
    display_id: i64,
    primary: bool,
    bounds: SharedRect,
    sender: BotBubbleSender,
    overlay_info: OverlayInfoState,
    window_key: String,
    interactive: bool,
    dragging: bool,
    handle: Option<OverlayHandle<BotBubbleOverlayWindow>>,
}

impl OverlayWindowEntry {
    fn snapshot(&self) -> OverlayWindowSnapshot {
        OverlayWindowSnapshot {
            display_id: self.display_id,
            primary: self.primary,
            bounds: self.bounds,
            sender: self.sender,
            overlay_info: self.overlay_info,
            window_key: self.window_key.clone(),
            interactive: self.interactive,
            dragging: self.dragging,
            native_window_open: self.handle.is_some(),
        }
    }
}

#[derive(Default)]
struct OverlayWindowController {
    windows: BTreeMap<i64, OverlayWindowEntry>,
}

impl OverlayWindowController {
    fn overlay_info(&self, display_id: i64) -> Option<OverlayInfoState> {
        self.windows.get(&display_id).map(|e| e.overlay_info)
    }

    fn close_all(&mut self) {
        let entries: Vec<OverlayWindowEntry> = std::mem::take(&mut self.windows).into_values().collect();
        for entry in entries {
            if let Some(handle) = entry.handle {
                handle.close();
            }
        }
    }
}

/// Action initiated from a secondary Bot Bubbles overlay window and queued for the main [`App`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OverlayMainAction {
    /// Open the Bot's chat in the Aiden window, which comes to the front.
    OpenBotRoute(String),
    StopBot(String),
    Send {
        bot_id: String,
        text: String,
        request_id: String,
        follow_up: bool,
    },
    Approve {
        wait_id: String,
        decision: String,
    },
    MarkViewed {
        bot_id: String,
        reply_at: Option<i64>,
    },
    /// Follow a conversation again after it failed to load.
    Reload(String),
    SyncBubbles,
}

/// What became of something a head asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeadResult {
    Sent { bot_id: String, result: Result<(), String> },
}

/// The newest results, numbered so that each host takes every one once.
#[derive(Default)]
struct HeadResults {
    next: u64,
    kept: VecDeque<(u64, HeadResult)>,
}

/// Results no host has asked for in this long belong to a chat that is gone.
const KEPT_RESULTS: usize = 64;

/// Desktop implementation of [`BotBubbleOverlayAccess`] backed by [`BotBubbleService`], live
/// [`OverlayWindowController`] display metadata, and [`bubbles_for_overlay`].
pub struct DesktopOverlayAccess {
    service: Arc<BotBubbleService>,
    overlays: Arc<Mutex<OverlayWindowController>>,
    primary_display_id: Arc<AtomicU64>,
    approval_bot: Mutex<Option<ApprovalLookup>>,
}

impl DesktopOverlayAccess {
    fn new(
        service: Arc<BotBubbleService>,
        overlays: Arc<Mutex<OverlayWindowController>>,
        primary_display_id: Arc<AtomicU64>,
    ) -> Self {
        Self { service, overlays, primary_display_id, approval_bot: Mutex::new(None) }
    }

    pub fn set_approval_lookup(&self, lookup: Option<ApprovalLookup>) {
        *locked(&self.approval_bot) = lookup;
    }
}

impl BotBubbleOverlayAccess<BotBubbleSender> for DesktopOverlayAccess {
    fn is_overlay_event(&self, event: &BotBubbleSender) -> bool {
        matches!(event, BotBubbleSender::Overlay { .. } | BotBubbleSender::Untrusted)
    }

    fn is_trusted_overlay_event(&self, event: &BotBubbleSender) -> bool {
        matches!(event, BotBubbleSender::Overlay { .. })
    }

    fn bubbled_bot_ids(&self, event: &BotBubbleSender) -> HashSet<String> {
        let primary_id = self.primary_display_id.load(Ordering::Relaxed) as i64;
        let info = match *event {
            BotBubbleSender::Overlay { display_id } => {
                locked(&self.overlays).overlay_info(display_id).unwrap_or(OverlayInfoState::Ready(SharedOverlayInfo {
                    display_id,
                    width: DEFAULT_OVERLAY_WORK_AREA.width,
                    height: DEFAULT_OVERLAY_WORK_AREA.height,
                    primary: Some(display_id == primary_id),
                }))
            }
            BotBubbleSender::MainWindow => OverlayInfoState::Failed,
            BotBubbleSender::Untrusted => return HashSet::new(),
        };
        let state = self.service.current();
        bubbles_for_overlay(&state.bubbles, &info).into_iter().map(|b| b.bot_id).collect()
    }

    fn approval_bot_id(&self, wait_id: &str) -> Option<String> {
        let lookup = locked(&self.approval_bot).clone()?;
        lookup(wait_id)
    }
}

fn default_overlay_info() -> OverlayInfoState {
    OverlayInfoState::Ready(SharedOverlayInfo {
        display_id: DEFAULT_PRIMARY_DISPLAY_ID,
        width: DEFAULT_OVERLAY_WORK_AREA.width,
        height: DEFAULT_OVERLAY_WORK_AREA.height,
        primary: Some(true),
    })
}

fn default_overlay_displays() -> (Vec<OverlayDisplay>, i64) {
    (
        vec![OverlayDisplay { id: DEFAULT_PRIMARY_DISPLAY_ID, work_area: DEFAULT_OVERLAY_WORK_AREA }],
        DEFAULT_PRIMARY_DISPLAY_ID,
    )
}

fn resolve_runtime_displays() -> (Vec<OverlayDisplay>, i64) {
    let raw = rune::displays();
    if raw.is_empty() {
        return default_overlay_displays();
    }
    let mut displays = Vec::with_capacity(raw.len());
    let mut primary_id = DEFAULT_PRIMARY_DISPLAY_ID;
    for (idx, display) in raw.iter().enumerate() {
        let id = i64::try_from(idx + 1).unwrap_or(DEFAULT_PRIMARY_DISPLAY_ID);
        let scale = if display.scale.is_finite() && display.scale > 0.0 { display.scale } else { 1.0 };
        let ((x, y), (w, h)) = display.work_area();
        let work_area = SharedRect {
            x: (f64::from(x) / scale).round(),
            y: (f64::from(y) / scale).round(),
            width: (f64::from(w) / scale).round().max(1.0),
            height: (f64::from(h) / scale).round().max(1.0),
        };
        if display.primary {
            primary_id = id;
        }
        displays.push(OverlayDisplay { id, work_area });
    }
    (displays, primary_id)
}

fn map_rect(rect: BotBubbleRect) -> SharedRect {
    SharedRect { x: rect.x, y: rect.y, width: rect.width, height: rect.height }
}

type BubbleLook = (Pal, Type, Motion);

/// Desktop Bot Bubbles service + secondary Rune overlay window controller.
pub struct DesktopBotBubbles {
    pub service: Arc<BotBubbleService>,
    pub cover_waits: Arc<CoverWaits>,
    overlay_access: Arc<DesktopOverlayAccess>,
    overlays: Arc<Mutex<OverlayWindowController>>,
    primary_display_id: Arc<AtomicU64>,
    displays_override: Mutex<Option<(Vec<OverlayDisplay>, i64)>>,
    headless: AtomicBool,
    overlay_info: Mutex<OverlayInfoState>,
    active_transition: Mutex<Option<OverlayTransitionState>>,
    next_transition_key: AtomicU64,
    pending_actions: Mutex<VecDeque<OverlayMainAction>>,
    look: Mutex<Option<(BubbleLook, bool)>>,
    board: Mutex<Arc<HeadBoard>>,
    results: Mutex<HeadResults>,
    /// The app the overlays belong to, once its event loop exists.
    app: OnceLock<rune::AppHandle<App>>,
    ui: UiSender,
    interactive: Mutex<bool>,
    dragging: Mutex<bool>,
}

impl DesktopBotBubbles {
    pub fn new(
        user_data: &Path,
        platform: Platform,
        stores: Arc<PortableConfigStores>,
        bot_store: Arc<BotStore>,
        ui: UiSender,
    ) -> Arc<Self> {
        let deps = Arc::new(DesktopBubbleDeps {
            file_path: user_data.join("bot-bubbles.json"),
            platform: platform_to_bubble_platform(platform),
            stores,
            bot_store,
            ui: ui.clone(),
        });
        let service = Arc::new(BotBubbleService::new(deps));
        let overlays = Arc::new(Mutex::new(OverlayWindowController::default()));
        let primary_display_id = Arc::new(AtomicU64::new(DEFAULT_PRIMARY_DISPLAY_ID as u64));
        let overlay_access = Arc::new(DesktopOverlayAccess::new(
            Arc::clone(&service),
            Arc::clone(&overlays),
            Arc::clone(&primary_display_id),
        ));
        Arc::new(Self {
            service,
            cover_waits: Arc::new(CoverWaits::new()),
            overlay_access,
            overlays,
            primary_display_id,
            displays_override: Mutex::new(None),
            headless: AtomicBool::new(is_e2e_headless()),
            overlay_info: Mutex::new(default_overlay_info()),
            active_transition: Mutex::new(None),
            next_transition_key: AtomicU64::new(1),
            pending_actions: Mutex::new(VecDeque::new()),
            look: Mutex::new(None),
            board: Mutex::default(),
            results: Mutex::default(),
            app: OnceLock::new(),
            ui,
            interactive: Mutex::new(false),
            dragging: Mutex::new(false),
        })
    }

    pub fn current_state(&self) -> BotBubbleState {
        self.service.current()
    }

    /// Bubbles were turned on or off, or may now (not) float over other apps.
    pub fn settings_changed(&self, settings: &aiden_json::Value) {
        let flag = |key: &str| settings.get(key).and_then(aiden_json::Value::as_bool);
        self.service.sync_settings(BotBubbleAppSettings {
            bot_bubbles_enabled: flag("botBubblesEnabled"),
            bot_bubbles_float_over_apps: flag("botBubblesFloatOverApps"),
        });
    }

    /// Who a waiting approval belongs to: an overlay may answer only for the Bots it shows.
    pub fn set_approval_lookup(&self, lookup: ApprovalLookup) {
        self.overlay_access.set_approval_lookup(Some(lookup));
    }

    /// Overlays can open once the app's event loop is known.
    pub fn attach_app(&self, app: rune::AppHandle<App>) {
        drop(self.app.set(app));
    }

    /// What the heads draw now.
    pub fn board(&self) -> Arc<HeadBoard> {
        Arc::clone(&locked(&self.board))
    }

    /// Replaces what the heads draw. Returns whether it differs.
    pub(super) fn set_board(&self, mut next: HeadBoard) -> bool {
        {
            let mut board = locked(&self.board);
            let faces_same = board.faces.len() == next.faces.len()
                && next.faces.iter().all(|(id, face)| board.faces.get(id).is_some_and(|was| was.avatar == face.avatar));
            // A changed photo shows in `data` as a new revision.
            if board.data == next.data
                && board.seen_reply_at == next.seen_reply_at
                && board.seen_since == next.seen_since
                && faces_same
            {
                return false;
            }
            next.revision = board.revision + 1;
            *board = Arc::new(next);
        }
        self.refresh_overlays();
        true
    }

    /// Tells the heads what became of something they asked for.
    pub fn report(&self, result: HeadResult) {
        {
            let mut results = locked(&self.results);
            let number = results.next;
            results.next += 1;
            results.kept.push_back((number, result));
            if results.kept.len() > KEPT_RESULTS {
                results.kept.pop_front();
            }
        }
        self.refresh_overlays();
        self.ui.wake();
    }

    /// Hands `heads` the results since its last look. Returns whether there were any.
    fn take_results(&self, heads: &mut BotBubbleHeadsState, seen: &mut u64) -> bool {
        let results = locked(&self.results);
        let mut any = false;
        let from = *seen;
        for (number, result) in results.kept.iter().filter(|(number, _)| *number >= from) {
            any = true;
            *seen = number + 1;
            match result {
                HeadResult::Sent { bot_id, result: Ok(()) } => heads.on_send_settled(bot_id),
                HeadResult::Sent { bot_id, result: Err(error) } => heads.on_send_failed(bot_id, error),
            }
        }
        any
    }

    /// Draws the open overlays again from the current state.
    fn refresh_overlays(&self) {
        let handles: Vec<_> =
            locked(&self.overlays).windows.values().filter_map(|entry| entry.handle.clone()).collect();
        for handle in handles {
            handle.update(|window, _| {
                window.sync_from_service();
            });
        }
    }

    /// Whether the heads are drawn over other apps now. Where they can't be (tests, a desktop
    /// without overlays), the Aiden window draws them.
    pub fn drawn_over_apps(&self) -> bool {
        if self.service.current().host != BotBubbleHost::Overlay {
            return false;
        }
        let overlays = locked(&self.overlays);
        !overlays.windows.is_empty()
            && overlays.windows.values().all(|entry| {
                entry.handle.as_ref().is_some_and(|handle| handle.availability() != Availability::Unavailable)
            })
    }

    /// Runs what the heads on `sender` asked for. Anything needing the app waits for its next turn.
    fn run_commands(self: &Arc<Self>, sender: BotBubbleSender, heads: &mut BotBubbleHeadsState) -> bool {
        let commands = heads.take_commands();
        let ran = !commands.is_empty();
        let holds = |state: &BotBubbleState, id: &str| state.bubbles.iter().any(|bubble| bubble.bot_id == id);
        for command in commands {
            match command {
                BotBubbleHeadCommand::InteractiveChanged(on) => self.window_port().set_interactive(sender, on),
                BotBubbleHeadCommand::DraggingChanged(on) => self.window_port().set_dragging(sender, on),
                BotBubbleHeadCommand::Open { bot_id, if_open } => {
                    self.service.open(bot_id.as_deref(), if_open.as_deref());
                    self.enqueue_main_action(OverlayMainAction::SyncBubbles);
                }
                BotBubbleHeadCommand::Close { bot_id } => {
                    if holds(&self.service.close(&bot_id), &bot_id) {
                        heads.on_close_failed(&bot_id);
                    }
                    self.enqueue_main_action(OverlayMainAction::SyncBubbles);
                }
                BotBubbleHeadCommand::Move { bot_id, placement } => {
                    if !holds(&self.service.move_bubble(&bot_id, placement), &bot_id) {
                        heads.on_move_failed(&bot_id, &placement);
                    }
                    self.enqueue_main_action(OverlayMainAction::SyncBubbles);
                }
                BotBubbleHeadCommand::BringBack { bot_id } => {
                    self.service.close(&bot_id);
                    self.enqueue_main_action(OverlayMainAction::OpenBotRoute(bot_id));
                }
                BotBubbleHeadCommand::Send { bot_id, text, request_id, follow_up } => {
                    self.enqueue_main_action(OverlayMainAction::Send { bot_id, text, request_id, follow_up });
                }
                BotBubbleHeadCommand::Stop { bot_id } => {
                    self.enqueue_main_action(OverlayMainAction::StopBot(bot_id));
                }
                BotBubbleHeadCommand::ReloadLive { bot_id } => {
                    self.enqueue_main_action(OverlayMainAction::Reload(bot_id));
                }
                BotBubbleHeadCommand::Approve { wait_id, decision } => {
                    self.enqueue_main_action(OverlayMainAction::Approve { wait_id, decision });
                }
                BotBubbleHeadCommand::MarkViewed { bot_id, reply_at } => {
                    self.enqueue_main_action(OverlayMainAction::MarkViewed { bot_id, reply_at });
                }
                // The app follows the conversations of the heads in the list itself.
                BotBubbleHeadCommand::SubscribeLive { .. } | BotBubbleHeadCommand::UnsubscribeLive { .. } => {}
            }
        }
        ran
    }

    /// Force headless/e2e mode on or off (note: `is_e2e_headless()` still guards real OS window creation).
    pub fn set_headless(&self, headless: bool) {
        self.headless.store(headless, Ordering::SeqCst);
    }

    /// Whether real OS overlay windows must not be spawned (tests, e2e harness, or no Rune display loop).
    pub fn is_headless(&self) -> bool {
        self.headless.load(Ordering::SeqCst) || is_e2e_headless()
    }

    /// Override the display list for deterministic multi-display overlay testing.
    pub fn set_displays_override(&self, displays: Option<(Vec<OverlayDisplay>, i64)>) {
        if let Some((_, primary_id)) = &displays {
            self.primary_display_id.store((*primary_id).max(1) as u64, Ordering::Relaxed);
        }
        *locked(&self.displays_override) = displays;
    }

    fn resolve_displays(&self) -> (Vec<OverlayDisplay>, i64) {
        if let Some(override_displays) = locked(&self.displays_override).clone() {
            return override_displays;
        }
        resolve_runtime_displays()
    }

    /// Update the look and `appearance.pointerCursors` mirrored into secondary overlay windows.
    pub fn set_look(&self, look: BubbleLook, pointer_cursors: bool) {
        *locked(&self.look) = Some((look, pointer_cursors));
    }

    /// Read the look for rendering overlay views, falling back to the default theme if unset.
    pub fn look(&self) -> BubbleLook {
        let fallback = || aiden_feature_settings::Look::fallback(false);
        locked(&self.look).map_or_else(|| (fallback().p, fallback().t, fallback().m), |(look, _)| look)
    }

    /// Overlay access policy enforced for bubble overlay IPC events.
    pub fn overlay_access(&self) -> Arc<dyn BotBubbleOverlayAccess<BotBubbleSender>> {
        Arc::clone(&self.overlay_access) as Arc<dyn BotBubbleOverlayAccess<BotBubbleSender>>
    }

    /// Verify that `sender` may invoke `channel` with `args` under the overlay access guard.
    pub fn assert_overlay_access(
        &self,
        sender: &BotBubbleSender,
        channel: &str,
        args: &[serde_json::Value],
    ) -> Result<(), OverlayAccessError> {
        assert_bot_bubble_overlay_bot_access(self.overlay_access.as_ref(), sender, channel, args)
    }

    /// Wrap an IPC handler registrar with [`guard_bot_bubble_overlay_handlers`].
    pub fn guard_overlay_handlers<F>(&self, register: F) -> impl FnMut(&str, OverlayIpcHandler<BotBubbleSender>)
    where
        F: FnMut(&str, OverlayIpcHandler<BotBubbleSender>),
    {
        guard_bot_bubble_overlay_handlers(register, self.overlay_access())
    }

    /// Invoke a single channel handler through [`guard_bot_bubble_overlay_handlers`], enforcing
    /// untrusted-sender rejection, forbidden-channel rejection, `bots:list` filtering, and
    /// per-overlay Bot scoping.
    pub fn invoke_overlay_ipc(
        &self,
        sender: &BotBubbleSender,
        channel: &str,
        args: &[serde_json::Value],
        handler: OverlayIpcHandler<BotBubbleSender>,
    ) -> Result<serde_json::Value, OverlayAccessError> {
        let mut guarded: Option<OverlayIpcHandler<BotBubbleSender>> = None;
        {
            let mut register = self.guard_overlay_handlers(|_ch, wrapped| {
                guarded = Some(wrapped);
            });
            register(channel, handler);
        }
        let Some(wrapped) = guarded else {
            return Err(OverlayAccessError("A bubble can't do that.".to_owned()));
        };
        wrapped(sender, args)
    }

    pub fn set_overlay_info(&self, info: OverlayInfoState) {
        *locked(&self.overlay_info) = info;
        self.ui.wake();
    }

    pub fn overlay_info_state(&self) -> OverlayInfoState {
        *locked(&self.overlay_info)
    }

    /// Displays that currently have an open overlay window managed by this controller.
    pub fn open_overlay_displays(&self) -> Vec<i64> {
        locked(&self.overlays).windows.keys().copied().collect()
    }

    /// Snapshot of the overlay window for `display_id`, if currently open.
    pub fn overlay_window_record(&self, display_id: i64) -> Option<OverlayWindowSnapshot> {
        locked(&self.overlays).windows.get(&display_id).map(OverlayWindowEntry::snapshot)
    }

    /// Reconcile the overlays with the current [`BotBubbleState`] and any active shrink/grow
    /// transition:
    /// - Opens a transparent overlay for each display that holds bubbled Bots (or an active
    ///   transition).
    /// - Closes and removes overlay windows whose displays no longer have bubbles or transitions.
    /// - In headless / test / e2e mode, executes the full spec construction and controller state
    ///   machine without opening an overlay, so tests never put anything on the host's screen.
    pub fn sync_overlays(self: &Arc<Self>) -> bool {
        let has_transition = self.active_transition().is_some();
        let (displays, primary_id) = self.resolve_displays();
        // Heads on a display that went away move to the primary one, and stay there.
        let mut state = self.service.current();
        let live: HashSet<i64> = displays.iter().map(|display| display.id).collect();
        let stranded = |id: i64| !live.contains(&id);
        if state.bubbles.iter().any(|bubble| bubble.placement.display_id.is_some_and(stranded)) {
            state = self.service.displays_changed(&live, primary_id);
        }
        self.primary_display_id.store(primary_id.max(1) as u64, Ordering::Relaxed);

        let mut needed = displays_needing_overlay(&state.bubbles, state.host, &displays, primary_id);
        if has_transition && state.host == BotBubbleHost::Overlay && needed.is_empty() {
            needed.insert(primary_id);
        }

        let headless = self.is_headless();
        let mut changed = false;
        let mut to_close: Vec<OverlayHandle<BotBubbleOverlayWindow>> = Vec::new();
        let mut new_primary_info: Option<OverlayInfoState> = None;

        {
            let mut ctrl = locked(&self.overlays);

            // Close overlays for displays that no longer need one.
            let stale_ids: Vec<i64> = ctrl.windows.keys().copied().filter(|id| !needed.contains(id)).collect();
            for id in stale_ids {
                if let Some(entry) = ctrl.windows.remove(&id) {
                    if let Some(handle) = entry.handle {
                        to_close.push(handle);
                    }
                    changed = true;
                }
            }

            // Open or refresh overlays for needed displays.
            let mut sorted_needed: Vec<i64> = needed.into_iter().collect();
            sorted_needed.sort_unstable();
            for display_id in sorted_needed {
                let display = displays
                    .iter()
                    .find(|d| d.id == display_id)
                    .copied()
                    .unwrap_or(OverlayDisplay { id: display_id, work_area: DEFAULT_OVERLAY_WORK_AREA });
                let primary = display_id == primary_id;
                let overlay_info = OverlayInfoState::Ready(SharedOverlayInfo {
                    display_id,
                    width: display.work_area.width,
                    height: display.work_area.height,
                    primary: Some(primary),
                });
                if primary || new_primary_info.is_none() {
                    new_primary_info = Some(overlay_info);
                }

                if let Some(existing) = ctrl.windows.get_mut(&display_id) {
                    if existing.bounds != display.work_area || existing.primary != primary {
                        existing.bounds = display.work_area;
                        existing.primary = primary;
                        existing.overlay_info = overlay_info;
                        if let Some(handle) = &existing.handle {
                            handle.set_placement(Some(overlay_placement(display.work_area)));
                            let bounds = display.work_area;
                            handle.update(move |window, _| window.set_bounds(bounds, primary));
                        }
                        changed = true;
                    }
                    continue;
                }

                let app = if headless { None } else { self.app.get() };
                let handle = app.map(|app| {
                    let (bubbles, bounds) = (Arc::clone(self), display.work_area);
                    let handle = app.overlay(move || {
                        (overlay_spec(bounds), BotBubbleOverlayWindow::new(bubbles, display_id, bounds, primary))
                    });
                    handle.show();
                    handle
                });
                ctrl.windows.insert(
                    display_id,
                    OverlayWindowEntry {
                        display_id,
                        primary,
                        bounds: display.work_area,
                        sender: BotBubbleSender::Overlay { display_id },
                        overlay_info,
                        window_key: overlay_window_key(display_id),
                        interactive: *locked(&self.interactive),
                        dragging: *locked(&self.dragging),
                        handle,
                    },
                );
                changed = true;
            }
        }

        for handle in to_close {
            handle.close();
        }
        if let Some(info) = new_primary_info {
            *locked(&self.overlay_info) = info;
        }
        if changed {
            self.ui.wake();
        }
        changed
    }

    /// Close all open secondary overlay windows and clear active transition state (called on app shutdown).
    pub fn close_all_overlays(&self) {
        *locked(&self.active_transition) = None;
        locked(&self.overlays).close_all();
    }

    fn enqueue_main_action(&self, action: OverlayMainAction) {
        locked(&self.pending_actions).push_back(action);
        self.ui.wake();
    }

    /// Drain actions queued by secondary overlay windows for the main [`App`].
    pub fn drain_main_actions(&self) -> Vec<OverlayMainAction> {
        locked(&self.pending_actions).drain(..).collect()
    }

    pub fn active_transition(&self) -> Option<OverlayTransitionState> {
        locked(&self.active_transition).clone()
    }

    #[expect(clippy::too_many_arguments, reason = "one argument per field of the transition message")]
    /// Start a shrink or grow overlay transition and drain any immediate lifecycle events.
    pub fn start_transition(
        self: &Arc<Self>,
        bot_id: &str,
        kind: BotBubbleTransitionKind,
        rect: SharedRect,
        image: Option<String>,
        cover: Option<u64>,
        head: Option<HeadPosition>,
        reduce_motion: bool,
    ) -> u64 {
        let key = self.next_transition_key.fetch_add(1, Ordering::Relaxed);
        let transition = OverlayTransition { bot_id: bot_id.to_owned(), kind, rect, image, cover, key, head };
        let mut state = OverlayTransitionState::new(transition, head, reduce_motion);
        let events = state.take_events();
        let finished = events.contains(&TransitionEvent::Done);
        self.handle_transition_events(cover, &events);
        *locked(&self.active_transition) = if finished { None } else { Some(state) };
        let _ = self.sync_overlays();
        self.ui.wake();
        key
    }

    /// Mark the active transition's captured picture as decoded and advance its lifecycle.
    pub fn mark_transition_decoded(&self) {
        let mut guard = locked(&self.active_transition);
        let Some(state) = guard.as_mut() else { return };
        let cover = state.transition.cover;
        state.mark_decoded();
        let events = state.take_events();
        let finished = events.contains(&TransitionEvent::Done);
        if finished {
            *guard = None;
        }
        drop(guard);
        self.handle_transition_events(cover, &events);
        self.ui.wake();
    }

    /// Advance the active shrink/grow transition by `dt_ms` milliseconds.
    pub fn tick_transition(self: &Arc<Self>, dt_ms: u64) {
        let mut guard = locked(&self.active_transition);
        let Some(state) = guard.as_mut() else { return };
        let cover = state.transition.cover;
        state.tick(dt_ms);
        let events = state.take_events();
        let finished = events.contains(&TransitionEvent::Done);
        if finished {
            *guard = None;
        }
        drop(guard);
        self.handle_transition_events(cover, &events);
        if finished {
            let _ = self.sync_overlays();
        }
        if !events.is_empty() {
            self.ui.wake();
        }
    }

    fn handle_transition_events(&self, cover: Option<u64>, events: &[TransitionEvent]) {
        if events.contains(&TransitionEvent::Shown)
            && let Some(cover_id) = cover
        {
            let display_id = match self.overlay_info_state() {
                OverlayInfoState::Ready(info) => u64::try_from(info.display_id).unwrap_or(1),
                OverlayInfoState::Loading | OverlayInfoState::Failed => 1,
            };
            self.cover_waits.settle(cover_id, display_id);
        }
    }

    pub fn service_port(self: &Arc<Self>) -> Arc<dyn BotBubbleServicePort> {
        Arc::new(DesktopBubbleServicePort { bubbles: Arc::clone(self) })
    }

    pub fn window_port(self: &Arc<Self>) -> Arc<dyn BotBubbleWindowPort> {
        Arc::new(DesktopBubbleWindowPort { bubbles: Arc::clone(self) })
    }
}

fn map_side(side: HandlerSide) -> BotBubbleSide {
    match side {
        HandlerSide::Left => BotBubbleSide::Left,
        HandlerSide::Right => BotBubbleSide::Right,
    }
}

pub(crate) fn state_to_value(state: &BotBubbleState) -> IpcResult<Value> {
    let text = serde_json::to_string(state).map_err(|e| e.to_string())?;
    aiden_json::parse(&text).map_err(|e| e.to_string())
}

struct DesktopBubbleServicePort {
    bubbles: Arc<DesktopBotBubbles>,
}

#[async_trait]
impl BotBubbleServicePort for DesktopBubbleServicePort {
    async fn state(&self) -> IpcResult<Value> {
        let state = self.bubbles.service.state();
        state_to_value(&state)
    }

    async fn bubble(&self, bot_id: &str, options: BotBubbleCreateOptions) -> IpcResult<Value> {
        let opts = BubbleOptions { side: options.side.map(map_side), display_id: options.display_id };
        let state = self.bubbles.service.bubble(bot_id, opts).map_err(|e| e.to_string())?;
        let _ = self.bubbles.sync_overlays();
        state_to_value(&state)
    }

    async fn close(&self, bot_id: &str) -> IpcResult<Value> {
        let state = self.bubbles.service.close(bot_id);
        let _ = self.bubbles.sync_overlays();
        state_to_value(&state)
    }

    async fn open(&self, bot_id: Option<&str>, if_open: Option<&str>) -> IpcResult<Value> {
        let state = self.bubbles.service.open(bot_id, if_open);
        let _ = self.bubbles.sync_overlays();
        state_to_value(&state)
    }

    async fn move_bubble(&self, bot_id: &str, placement: HandlerPlacement) -> IpcResult<Value> {
        let placement =
            BotBubblePlacement { side: map_side(placement.side), y: placement.y, display_id: placement.display_id };
        let state = self.bubbles.service.move_bubble(bot_id, placement);
        let _ = self.bubbles.sync_overlays();
        state_to_value(&state)
    }

    async fn forget_recent(&self, bot_id: &str) -> IpcResult<Value> {
        let state = self.bubbles.service.forget_recent(bot_id);
        state_to_value(&state)
    }
}

struct DesktopBubbleWindowPort {
    bubbles: Arc<DesktopBotBubbles>,
}

#[async_trait]
impl BotBubbleWindowPort for DesktopBubbleWindowPort {
    async fn capture(&self, _sender: BotBubbleSender, _rect: BotBubbleRect) -> IpcResult<Option<String>> {
        Ok(None)
    }

    async fn cover_chat(
        &self,
        sender: BotBubbleSender,
        bot_id: &str,
        rect: BotBubbleRect,
        image: &str,
    ) -> IpcResult<bool> {
        self.bubbles
            .assert_overlay_access(&sender, "bots:bubbles:open", &[serde_json::json!({ "botId": bot_id })])
            .map_err(|e| e.to_string())?;
        let cover_id = self.bubbles.next_transition_key.fetch_add(1, Ordering::Relaxed);
        self.bubbles.start_transition(
            bot_id,
            BotBubbleTransitionKind::Shrink,
            map_rect(rect),
            Some(image.to_owned()),
            Some(cover_id),
            None,
            false,
        );
        Ok(true)
    }

    fn transition_shown(&self, sender: BotBubbleSender, cover: i64) {
        if self.bubbles.assert_overlay_access(&sender, "bots:bubbles:transitionShown", &[]).is_err() {
            return;
        }
        if let Ok(cover_id) = u64::try_from(cover) {
            let display_id = u64::try_from(self.display_id_for(sender).unwrap_or(1)).unwrap_or(1);
            self.bubbles.cover_waits.settle(cover_id, display_id);
        }
    }

    fn play_shrink(&self, sender: BotBubbleSender, bot_id: &str, rect: BotBubbleRect, image: Option<&str>) {
        if self
            .bubbles
            .assert_overlay_access(&sender, "bots:bubbles:close", &[serde_json::json!({ "botId": bot_id })])
            .is_err()
        {
            return;
        }
        self.bubbles.start_transition(
            bot_id,
            BotBubbleTransitionKind::Shrink,
            map_rect(rect),
            image.map(str::to_owned),
            None,
            None,
            false,
        );
    }

    async fn bring_back(&self, _bot_id: &str, close: CloseBubbleFn) -> IpcResult<Value> {
        let res = close().await;
        let _ = self.bubbles.sync_overlays();
        res
    }

    fn display_id_for(&self, sender: BotBubbleSender) -> Option<i64> {
        match sender {
            BotBubbleSender::Overlay { display_id } => Some(display_id),
            BotBubbleSender::MainWindow => Some(self.bubbles.primary_display_id.load(Ordering::Relaxed) as i64),
            BotBubbleSender::Untrusted => None,
        }
    }

    fn set_interactive(&self, sender: BotBubbleSender, interactive: bool) {
        if self.bubbles.assert_overlay_access(&sender, "bots:bubbles:setInteractive", &[]).is_ok() {
            *locked(&self.bubbles.interactive) = interactive;
            if let BotBubbleSender::Overlay { display_id } = sender
                && let Some(entry) = locked(&self.bubbles.overlays).windows.get_mut(&display_id)
            {
                entry.interactive = interactive;
            }
        }
    }

    fn set_dragging(&self, sender: BotBubbleSender, dragging: bool) {
        if self.bubbles.assert_overlay_access(&sender, "bots:bubbles:setDragging", &[]).is_ok() {
            *locked(&self.bubbles.dragging) = dragging;
            if let BotBubbleSender::Overlay { display_id } = sender
                && let Some(entry) = locked(&self.bubbles.overlays).windows.get_mut(&display_id)
            {
                entry.dragging = dragging;
            }
        }
    }

    fn overlay_info(&self, sender: BotBubbleSender) -> BotBubbleOverlayInfo {
        let display_id = self.display_id_for(sender).unwrap_or(DEFAULT_PRIMARY_DISPLAY_ID);
        if let Some(OverlayInfoState::Ready(info)) = locked(&self.bubbles.overlays).overlay_info(display_id) {
            return BotBubbleOverlayInfo {
                display_id: info.display_id,
                width: info.width.round() as i64,
                height: info.height.round() as i64,
                primary: info.primary,
            };
        }
        let primary_id = self.bubbles.primary_display_id.load(Ordering::Relaxed) as i64;
        BotBubbleOverlayInfo {
            display_id,
            width: DEFAULT_OVERLAY_WORK_AREA.width as i64,
            height: DEFAULT_OVERLAY_WORK_AREA.height as i64,
            primary: Some(display_id == primary_id),
        }
    }
}

/// State owned by one secondary Bot Bubbles Rune overlay window (`rune::open_window`).
pub struct BotBubbleOverlayWindow {
    bubbles: Arc<DesktopBotBubbles>,
    display_id: i64,
    primary: bool,
    bounds: SharedRect,
    sender: BotBubbleSender,
    overlay_info: OverlayInfoState,
    pub heads: BotBubbleHeadsState,
    board_seen: u64,
    results_seen: u64,
}

impl BotBubbleOverlayWindow {
    /// Construct a display-scoped overlay window state bound to `bubbles`.
    pub fn new(bubbles: Arc<DesktopBotBubbles>, display_id: i64, bounds: SharedRect, primary: bool) -> Self {
        let sender = BotBubbleSender::Overlay { display_id };
        let overlay_info = OverlayInfoState::Ready(SharedOverlayInfo {
            display_id,
            width: bounds.width,
            height: bounds.height,
            primary: Some(primary),
        });
        let mut heads = BotBubbleHeadsState::new(
            Vec::new(),
            None,
            BubbleArea { width: bounds.width, height: bounds.height },
            BotBubbleHost::Overlay,
        );
        sync_heads_state_for_overlay(&mut heads, &bubbles.current_state(), &overlay_info);
        let results_seen = locked(&bubbles.results).next;
        let mut window =
            Self { bubbles, display_id, primary, bounds, sender, overlay_info, heads, board_seen: 0, results_seen };
        window.sync_from_service();
        window
    }

    /// The display's free area changed.
    fn set_bounds(&mut self, bounds: SharedRect, primary: bool) {
        self.bounds = bounds;
        self.primary = primary;
        self.overlay_info = OverlayInfoState::Ready(SharedOverlayInfo {
            display_id: self.display_id,
            width: bounds.width,
            height: bounds.height,
            primary: Some(primary),
        });
        self.heads.set_area(BubbleArea { width: bounds.width, height: bounds.height });
        self.sync_from_service();
    }

    pub fn display_id(&self) -> i64 {
        self.display_id
    }

    pub fn is_primary(&self) -> bool {
        self.primary
    }

    pub fn bounds(&self) -> SharedRect {
        self.bounds
    }

    pub fn sender(&self) -> BotBubbleSender {
        self.sender
    }

    pub fn overlay_info(&self) -> OverlayInfoState {
        self.overlay_info
    }

    /// Refresh this overlay window's heads from [`DesktopBotBubbles`], filtered to this display.
    pub fn sync_from_service(&mut self) -> bool {
        let prev_bubbles = self.heads.bubbles.clone();
        let prev_open = self.heads.open_bot_id.clone();
        let prev_host = self.heads.host;
        sync_heads_state_for_overlay(&mut self.heads, &self.bubbles.current_state(), &self.overlay_info);
        let fed = feed_heads(&mut self.heads, &self.bubbles.board(), &mut self.board_seen);
        let bubbles = Arc::clone(&self.bubbles);
        let settled = bubbles.take_results(&mut self.heads, &mut self.results_seen);
        bubbles.run_commands(self.sender, &mut self.heads);
        fed || settled
            || self.heads.bubbles != prev_bubbles
            || self.heads.open_bot_id != prev_open
            || self.heads.host != prev_host
    }

    /// Clicks beside the heads reach other apps, so losing the keys is how the chat learns of one.
    fn on_focus(&mut self, focused: bool) {
        if !focused {
            self.heads.on_window_blur();
            self.sync_from_service();
        }
    }

    /// Invoke an IPC channel from this overlay window, enforced by [`DesktopOverlayAccess`].
    pub fn invoke_ipc(
        &self,
        channel: &str,
        args: &[serde_json::Value],
        handler: OverlayIpcHandler<BotBubbleSender>,
    ) -> Result<serde_json::Value, OverlayAccessError> {
        self.bubbles.invoke_overlay_ipc(&self.sender, channel, args, handler)
    }

    /// Dispatch a UI action originating from this overlay window after verifying it through
    /// [`DesktopOverlayAccess`]. Actions targeting Bots not drawn on this overlay are refused.
    pub fn dispatch_action(&mut self, action: BotBubbleUiAction) -> Result<(), OverlayAccessError> {
        let (channel, args) = overlay_action_ipc(&action);
        self.bubbles.assert_overlay_access(&self.sender, channel, &args)?;
        self.heads.apply(action);
        let bubbles = Arc::clone(&self.bubbles);
        bubbles.run_commands(self.sender, &mut self.heads);
        let _ = bubbles.sync_overlays();
        self.sync_from_service();
        Ok(())
    }

    /// Render BOTH [`bot_bubble_heads_view_with`] AND [`bot_bubble_transition_view`] driven by
    /// `DesktopBotBubbles`'s live state and active transition.
    pub fn render(&self) -> El {
        let (p, t, m) = self.bubbles.look();
        let transition = self.bubbles.active_transition();
        let transition_el = transition.as_ref().and_then(|tr| bot_bubble_transition_view(tr, &p, &m));
        let heads_el = if self.heads.bubbles.is_empty() {
            None
        } else {
            let board = self.bubbles.board();
            let face = |face: aiden_feature_bot_bubbles::heads::BubbleFace<'_>| bubble_feed::draw_face(&board, face);
            let host = BubbleHeadsHost {
                composer: Some(|window: &mut BotBubbleOverlayWindow| window.heads.composer_edit_mut()),
                face: Some(&face),
                ..BubbleHeadsHost::new(handle_overlay_window_action)
            };
            Some(bot_bubble_heads_view_with::<BotBubbleOverlayWindow>(&self.heads, &host, &p, &t, &m))
        };
        let key = format!("bot-bubbles-overlay-window-{}", self.display_id);
        match (heads_el, transition_el) {
            (Some(heads), Some(tr)) => el().key(key).w_full().h_full().child(tr).child(heads),
            (Some(heads), None) => el().key(key).w_full().h_full().child(heads),
            (None, Some(tr)) => el().key(key).w_full().h_full().child(tr),
            (None, None) => el().key(key).w_full().h_full(),
        }
    }
}

fn overlay_action_ipc(action: &BotBubbleUiAction) -> (&'static str, Vec<serde_json::Value>) {
    match action {
        BotBubbleUiAction::ClickHead(bot_id) | BotBubbleUiAction::MenuOpenChat(bot_id) => {
            ("bots:bubbles:open", vec![serde_json::json!({ "botId": bot_id })])
        }
        BotBubbleUiAction::ShrinkChat => {
            ("bots:bubbles:open", vec![serde_json::json!({ "botId": serde_json::Value::Null })])
        }
        BotBubbleUiAction::OpenInAiden(bot_id) => {
            ("bots:bubbles:bringBack", vec![serde_json::json!({ "botId": bot_id })])
        }
        BotBubbleUiAction::CloseBubble(bot_id) => ("bots:bubbles:close", vec![serde_json::json!({ "botId": bot_id })]),
        BotBubbleUiAction::StopBot(bot_id) => ("bots:stop", vec![serde_json::json!(bot_id)]),
        BotBubbleUiAction::SendMiniChat(bot_id) => ("bots:send", vec![serde_json::json!({ "botId": bot_id })]),
        BotBubbleUiAction::ReloadChat(bot_id) => ("bots:sessionState", vec![serde_json::json!(bot_id)]),
        BotBubbleUiAction::AllowApproval(wait_id) | BotBubbleUiAction::DenyApproval(wait_id) => {
            ("bots:approve", vec![serde_json::json!({ "waitId": wait_id })])
        }
        BotBubbleUiAction::HeadKey(bot_id, _)
        | BotBubbleUiAction::HoverHead(bot_id, _)
        | BotBubbleUiAction::DragHead { bot_id, .. }
        | BotBubbleUiAction::OpenMenu(bot_id) => ("bots:bubbles:move", vec![serde_json::json!({ "botId": bot_id })]),
        BotBubbleUiAction::DismissMenu | BotBubbleUiAction::MenuHighlight(_) => {
            ("bots:bubbles:setInteractive", Vec::new())
        }
    }
}

fn handle_overlay_window_action(win: &mut BotBubbleOverlayWindow, action: BotBubbleUiAction) {
    drop(win.dispatch_action(action));
}

fn overlay_placement(bounds: SharedRect) -> OverlayPlacement {
    OverlayPlacement::Rect {
        x: bounds.x as f32,
        y: bounds.y as f32,
        width: bounds.width.max(1.0) as f32,
        height: bounds.height.max(1.0) as f32,
    }
}

/// The overlay over one display. It covers the whole free area so a head can go anywhere, but only
/// what the heads mark as theirs takes the pointer, and it takes the keys only when asked.
pub fn overlay_spec(bounds: SharedRect) -> OverlaySpec<BotBubbleOverlayWindow> {
    let size = (bounds.width.max(1.0) as f32, bounds.height.max(1.0) as f32);
    let opts = OverlayOptions {
        placement: Some(overlay_placement(bounds)),
        input: OverlayInput::Regions,
        keys: KeyPolicy::OnDemand,
        ..OverlayOptions::default()
    };
    let spec = OverlaySpec::new("Bot Bubbles", size, overlay_window_view)
        .options(opts)
        .frame_latency(1)
        .font_smoothing(aiden_ui::platform::launch_font_smoothing());
    spec.release_gpu_after(Duration::from_secs(30)).poll(overlay_window_poll).on_focus(|w, f, _| w.on_focus(f))
}

/// The longest wait between two looks at a running timer (a peek's delay, a chat leaving).
const HEAD_TICK: Duration = Duration::from_millis(50);

/// Runs the heads' timers and moves the keyboard focus where they asked. Returns whether anything
/// changed, and whether a chat's message box now wants the keys.
fn drive_heads(heads: &mut BotBubbleHeadsState, dt: f64, tx: &mut Tx) -> (bool, bool) {
    let timed = heads.has_timers();
    if timed {
        heads.tick((dt * 1000.0).round().clamp(0.0, 1_000.0) as u64);
        tx.wake_after(HEAD_TICK);
    }
    let focus = heads.take_focus_request();
    let composer = focus.as_deref().is_some_and(|key| key.starts_with("bot-bubble-composer-"));
    let moved = focus.is_some();
    if let Some(key) = focus {
        tx.focus_when_shown(key, false);
    }
    (timed || moved, composer)
}

fn overlay_window_poll(w: &mut BotBubbleOverlayWindow, dt: f64, tx: &mut Tx) -> bool {
    let mut dirty = w.sync_from_service();
    let (driven, wants_keys) = drive_heads(&mut w.heads, dt, tx);
    dirty |= driven;
    if wants_keys {
        let handle = locked(&w.bubbles.overlays).windows.get(&w.display_id).and_then(|entry| entry.handle.clone());
        if let Some(handle) = handle {
            handle.request_keys();
        }
    }
    if w.bubbles.active_transition().is_some() {
        let dt_ms = (dt * 1000.0).round().max(1.0) as u64;
        w.bubbles.tick_transition(dt_ms);
        if w.bubbles.active_transition().is_some() {
            tx.wake_after(Duration::from_millis(16));
        }
        dirty = true;
    }
    dirty
}

/// The view of a [`BotBubbleOverlayWindow`]: its bubble heads and any shrink or grow transition.
pub fn overlay_window_view(w: &BotBubbleOverlayWindow, cx: &mut rune::Cx<BotBubbleOverlayWindow>) -> El {
    crate::view::use_pointer_cursors(cx, locked(&w.bubbles.look).is_some_and(|(_, hand)| hand));
    w.render()
}

/// The app's poll: keeps the heads level, runs their timers and moves the focus they asked for.
pub(crate) fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let mut changed = bubble_feed::sync(s, Some(tx));
    changed |= sync_app_overlay(s);
    let now = s.now();
    let last = std::mem::replace(&mut s.bots_ui.heads_ticked_at, now);
    if draws_heads(s) {
        let dt_ms = (now - last).clamp(0, 1_000) as u64;
        let dt = dt_ms as f64 / 1_000.0;
        changed |= drive_heads(&mut s.bots_ui.bubble_heads, dt, tx).0;
        if s.services.bots.bubbles.active_transition().is_some() {
            s.services.bots.bubbles.tick_transition(dt_ms.max(1));
            if s.services.bots.bubbles.active_transition().is_some() {
                tx.wake_after(std::time::Duration::from_millis(16));
            }
            changed = true;
        }
    }
    changed
}

/// Validates a layout rect for a bubble shrink transition: finite coordinates and positive size.
fn valid_shrink_rect(rect: [f32; 4]) -> Option<SharedRect> {
    let [x, y, width, height] = rect;
    if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some(SharedRect { x: f64::from(x), y: f64::from(y), width: f64::from(width), height: f64::from(height) })
}

/// Bubbles a Bot and starts the shrink transition from its chat pane into the Bot's head.
///
/// When `explicit_rect` is `Some([0, 0, 0, 0])` (the sidebar's sentinel that this Bot's chat is
/// currently open) or when bubbling from the open chat header, the last laid-out chat pane rect is
/// used, falling back to the window bounds. Rune has no offscreen window-region capture API, so the
/// sheet animates as a themed surface card (`image: None`) rather than a pixel capture.
pub(crate) fn bubble_bot_with_shrink(app: &mut App, bot_id: &str, explicit_rect: Option<[f32; 4]>) {
    let opened =
        app.services.bots.bubbles.service.bubble(bot_id, aiden_feature_bot_bubbles::core::BubbleOptions::default());
    let state = match opened {
        Ok(state) => state,
        Err(error) => {
            app.toast_error_now(&error.to_string(), None);
            app.bots_ui.sync_bubbles(&app.services.bots.bubbles.current_state());
            return;
        }
    };
    app.bots_ui.sync_bubbles(&state);
    // Only animate shrink when the main window draws the heads (`!drawn_over_apps()`): Rune does
    // not expose the main window's screen origin relative to an overlay display's work-area, so
    // overlay-hosted bubbles open directly rather than animating from/to mismatched coordinates.
    if state.host == BotBubbleHost::Off || app.services.bots.bubbles.drawn_over_apps() {
        return;
    }
    let chat_open = app.bots_ui.active_bot_id.as_deref() == Some(bot_id)
        && matches!(
            super::ui::parse_bots_route(&app.route().path()),
            Some(super::ui::DesktopBotsRoute::Bot { bot_id: ref open_id }) if open_id == bot_id
        );
    let source = explicit_rect.and_then(valid_shrink_rect).or_else(|| {
        if chat_open || explicit_rect.is_some() {
            app.bots_ui.last_chat_rect.get().and_then(valid_shrink_rect).or_else(|| {
                let (w, h) = app.viewport();
                valid_shrink_rect([0.0, 0.0, w, h])
            })
        } else {
            None
        }
    });
    if let Some(rect) = source {
        let (vw, vh) = app.viewport();
        let area = BubbleArea { width: f64::from(vw.max(1.0)), height: f64::from(vh.max(1.0)) };
        let inputs: Vec<aiden_feature_bot_bubbles::head_layout::StackInput> = state
            .bubbles
            .iter()
            .map(|item| aiden_feature_bot_bubbles::head_layout::StackInput {
                id: item.bot_id.clone(),
                side: item.placement.side,
                y: aiden_feature_bot_bubbles::head_layout::share_to_y(item.placement.y, area),
            })
            .collect();
        let head = aiden_feature_bot_bubbles::head_layout::stack_heads(&inputs, area).remove(bot_id);
        let _ = app.services.bots.bubbles.start_transition(
            bot_id,
            BotBubbleTransitionKind::Shrink,
            rect,
            None,
            None,
            head,
            app.applied.reduce_motion,
        );
    }
}

/// Whether the Aiden window draws the heads itself.
fn draws_heads(s: &App) -> bool {
    let bubbles = &s.services.bots.bubbles;
    bubbles.service.current().host != BotBubbleHost::Off && !bubbles.drawn_over_apps()
}

/// Mirrors the look and headless flag into [`DesktopBotBubbles`], does what the heads asked of the
/// app, and brings the overlays and the window's own heads level with the saved bubbles.
pub fn sync_app_overlay(s: &mut App) -> bool {
    if is_e2e_headless_env(&s.env.env_snapshot) {
        s.services.bots.bubbles.set_headless(true);
    }
    let bubbles = Arc::clone(&s.services.bots.bubbles);
    bubbles.set_look(kit(s), s.appearance.pointer_cursors);
    let gone = |id: &str| !s.bots_ui.cached_bots.iter().any(|bot| bot.id == id);
    if bubbles.current_state().bubbles.iter().any(|bubble| gone(&bubble.bot_id))
        && let Err(error) = bubbles.service.bots_changed(None)
    {
        eprintln!("[bots] The bubbled Bots could not be checked: {error}");
    }
    let mut changed = run_main_actions(s);
    changed |= bubbles.sync_overlays();
    changed |= sync_window_heads(s);
    // Opening a chat marks its replies seen at once.
    changed | run_main_actions(s)
}

fn run_main_actions(s: &mut App) -> bool {
    let bubbles = Arc::clone(&s.services.bots.bubbles);
    let mut changed = false;
    for action in bubbles.drain_main_actions() {
        changed = true;
        match action {
            OverlayMainAction::OpenBotRoute(bot_id) => {
                s.open_bot_route(&bot_id);
                crate::dock_badge::open_main_window();
            }
            OverlayMainAction::StopBot(bot_id) => s.services.bots.stop_bot_async(&bot_id),
            OverlayMainAction::Send { bot_id, text, request_id, follow_up } => {
                s.services.bots.send_from_head_async(&bot_id, text, request_id, follow_up);
            }
            OverlayMainAction::Approve { wait_id, decision } => {
                s.services.bots.runtime.approvals.decide(&wait_id, &decision, None, None);
            }
            OverlayMainAction::MarkViewed { bot_id, reply_at } => s.bots_ui.mark_bot_viewed(&bot_id, reply_at),
            OverlayMainAction::Reload(bot_id) => s.bots_ui.feeds.reload(&bot_id),
            OverlayMainAction::SyncBubbles => {}
        }
    }
    if changed {
        bubbles.refresh_overlays();
    }
    changed
}

/// Brings the Aiden window's own heads level.
fn sync_window_heads(s: &mut App) -> bool {
    let bubbles = Arc::clone(&s.services.bots.bubbles);
    let state = bubbles.current_state();
    let drawn = draws_heads(s);
    let (width, height) = s.viewport();
    let area = BubbleArea { width: f64::from(width), height: f64::from(height) };
    let ui = &mut s.bots_ui;
    let heads = &mut ui.bubble_heads;
    let before = (heads.bubbles.clone(), heads.open_bot_id.clone());
    if heads.area != area {
        heads.set_area(area);
    }
    sync_heads_state(heads, &state);
    let fed = feed_heads(heads, &bubbles.board(), &mut ui.heads_board_seen);
    let settled = bubbles.take_results(heads, &mut ui.heads_results_seen);
    if drawn {
        bubbles.run_commands(BotBubbleSender::MainWindow, heads);
    } else {
        // The overlays' heads ask for the same things themselves.
        heads.take_commands();
        heads.take_focus_request();
    }
    drawn && (fed || settled || before != (heads.bubbles.clone(), heads.open_bot_id.clone()))
}

/// Gives the heads what is known about their Bots. Returns whether it was new.
fn feed_heads(heads: &mut BotBubbleHeadsState, board: &HeadBoard, seen: &mut u64) -> bool {
    let missing =
        heads.bubbles.iter().any(|b| !heads.bots.contains_key(&b.bot_id) && board.data.contains_key(&b.bot_id));
    if *seen == board.revision && !missing {
        return false;
    }
    *seen = board.revision;
    heads.seen_since = board.seen_since;
    for (bot_id, at) in &board.seen_reply_at {
        let known = heads.seen_reply_at.get(bot_id).copied().unwrap_or(i64::MIN);
        heads.set_seen_up_to(bot_id, known.max(*at));
    }
    let shown: Vec<String> = heads.bubbles.iter().map(|bubble| bubble.bot_id.clone()).collect();
    for bot_id in shown {
        if let Some(data) = board.data.get(&bot_id) {
            heads.set_bot_data(&bot_id, data.clone());
        }
    }
    true
}

/// Renders the Aiden window's own Bot Bubble heads and any active shrink/grow transition.
pub fn bubble_heads_overlay(s: &App) -> Option<rune::El> {
    if !draws_heads(s) {
        return None;
    }
    let state = &s.bots_ui.bubble_heads;
    let transition = s.services.bots.bubbles.active_transition();
    if state.bubbles.is_empty() && transition.is_none() {
        return None;
    }
    let (p, t, m) = kit(s);
    let transition_el = transition.as_ref().and_then(|tr| bot_bubble_transition_view(tr, &p, &m));
    let heads_el = (!state.bubbles.is_empty()).then(|| {
        let board = s.services.bots.bubbles.board();
        let face = |face: aiden_feature_bot_bubbles::heads::BubbleFace<'_>| bubble_feed::draw_face(&board, face);
        let host = BubbleHeadsHost {
            composer: Some(|app: &mut App| app.bots_ui.bubble_heads.composer_edit_mut()),
            face: Some(&face),
            ..BubbleHeadsHost::new(handle_bubble_head_action)
        };
        bot_bubble_heads_view_with::<App>(state, &host, &p, &t, &m).on_any_press(
            |app: &mut App, _: PointerButton, at: PointerEvent, _: &mut Tx| {
                let heads = &mut app.bots_ui.bubble_heads;
                let surface = heads.surface_at(f64::from(at.window_x), f64::from(at.window_y));
                heads.on_document_pointer_down(surface);
                sync_app_overlay(app);
            },
        )
    });
    match (heads_el, transition_el) {
        (Some(heads), Some(tr)) => {
            Some(rune::el().key("bot-bubbles-overlay-layer").w_full().h_full().child(tr).child(heads))
        }
        (Some(heads), None) => Some(heads),
        (None, Some(tr)) => Some(tr),
        (None, None) => None,
    }
}

fn handle_bubble_head_action(app: &mut App, action: BotBubbleUiAction) {
    app.bots_ui.bubble_heads.apply(action);
    sync_app_overlay(app);
}

/// Sync the UI heads state from the service's current [`BotBubbleState`], filtered for the active
/// overlay display via [`bubbles_for_overlay`].
pub fn sync_heads_state(heads: &mut BotBubbleHeadsState, state: &BotBubbleState) {
    sync_heads_state_for_overlay(heads, state, &default_overlay_info());
}

/// Sync the UI heads state for a specific [`OverlayInfoState`] display.
pub fn sync_heads_state_for_overlay(
    heads: &mut BotBubbleHeadsState,
    state: &BotBubbleState,
    overlay_info: &OverlayInfoState,
) {
    let bubbles = match state.host {
        // The Aiden window shows every head, whichever display it was on.
        BotBubbleHost::Window => state.bubbles.clone(),
        BotBubbleHost::Overlay => bubbles_for_overlay(&state.bubbles, overlay_info),
        BotBubbleHost::Off => Vec::new(),
    };
    let open = state.open_bot_id.clone().filter(|id| bubbles.iter().any(|bubble| bubble.bot_id == *id));
    if heads.host != state.host || heads.bubbles != bubbles {
        heads.host = state.host;
        heads.update_bubbles(bubbles);
    }
    heads.set_open_bot_id(open);
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_feature_bot_bubbles::head_layout::BubbleArea;
    use aiden_feature_bot_bubbles::shared::{BotBubble, BotBubbleHost};
    use aiden_rune_test::Harness;
    use std::collections::HashMap;

    fn test_env() -> crate::app::LaunchEnv {
        crate::app::LaunchEnv {
            platform: Platform::MacOs,
            env_snapshot: aiden_core::EnvSnapshot::empty(),
            clock: Arc::new(aiden_core::SystemClock::new()),
            ids: Arc::new(aiden_core::SequentialIds::new(1, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 800.0),
            version: "0.5.0-test".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::default()),
            redirect: None,
            transcript_image_allow_address: None,
        }
    }

    fn test_app() -> (tempfile::TempDir, crate::app::App) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = crate::launch::test_profile(dir.path());
        crate::launch::bootstrap(&paths).expect("bootstrap");
        let app = crate::app::App::new(paths, test_env());
        (dir, app)
    }

    fn test_bubbles() -> (tempfile::TempDir, Arc<DesktopBotBubbles>) {
        let (dir, app) = test_app();
        let bubbles = Arc::clone(&app.services.bots.bubbles);
        (dir, bubbles)
    }

    fn create_test_bot(app: &crate::app::App, name: &str) -> String {
        app.services
            .bots
            .runtime
            .bot_store
            .create(&aiden_bots::types::BotCreateInput {
                name: name.to_owned(),
                description: None,
                instructions: "Helpful bot".to_owned(),
                avatar: aiden_bots::types::BotAvatarAppearance::default(),
            })
            .expect("create bot")
            .id
    }

    #[test]
    fn an_overlay_covers_its_display_but_takes_only_its_own_clicks_and_keys() {
        let overlay = overlay_spec(SharedRect { x: 1440.0, y: 25.0, width: 1920.0, height: 1055.0 });
        assert_eq!(
            overlay.options.placement,
            Some(OverlayPlacement::Rect { x: 1440.0, y: 25.0, width: 1920.0, height: 1055.0 })
        );
        assert_eq!(overlay.options.input, OverlayInput::Regions, "clicks beside a head must reach other apps");
        assert_eq!(overlay.options.keys, KeyPolicy::OnDemand, "a head must never take another app's typing");
    }

    /// An overlay window over display 1 that shows one Bot, with its chat open.
    fn overlay_with_open_chat(app: &mut App) -> (String, BotBubbleOverlayWindow) {
        let bot_id = create_test_bot(app, "Alpha");
        let bubbles = Arc::clone(&app.services.bots.bubbles);
        bubbles.service.bubble(&bot_id, BubbleOptions::default()).expect("bubble");
        app.sync();
        let _ = poll_heads(app);
        let mut overlay = BotBubbleOverlayWindow::new(bubbles, 1, DEFAULT_OVERLAY_WORK_AREA, true);
        if overlay.heads.open_bot_id.is_none() {
            overlay.dispatch_action(BotBubbleUiAction::ClickHead(bot_id.clone())).expect("open the chat");
        }
        assert_eq!(overlay.heads.open_bot_id.as_deref(), Some(bot_id.as_str()));
        (bot_id, overlay)
    }

    fn poll_heads(app: &mut App) -> bool {
        bubble_feed::sync(app, None) | sync_app_overlay(app)
    }

    #[test]
    fn a_head_shows_its_bot_and_gets_back_a_message_that_could_not_be_sent() {
        let (_dir, mut app) = test_app();
        let (bot_id, mut overlay) = overlay_with_open_chat(&mut app);
        assert_eq!(overlay.heads.bots[&bot_id].name.as_deref(), Some("Alpha"));
        let bubbles = Arc::clone(&app.services.bots.bubbles);
        bubbles.drain_main_actions();

        overlay.heads.set_draft(&bot_id, "Hello there".to_owned());
        overlay.dispatch_action(BotBubbleUiAction::SendMiniChat(bot_id.clone())).expect("send");
        let asked = bubbles.drain_main_actions();
        assert!(
            asked.iter().any(|action| matches!(
                action,
                OverlayMainAction::Send { bot_id: to, text, .. } if *to == bot_id && text == "Hello there"
            )),
            "{asked:?}"
        );
        assert_eq!(overlay.heads.draft(&bot_id), "");

        bubbles.report(HeadResult::Sent { bot_id: bot_id.clone(), result: Err("No model is connected.".to_owned()) });
        overlay.sync_from_service();
        assert_eq!(overlay.heads.draft(&bot_id), "Hello there", "the words come back");
    }

    #[test]
    fn a_dragged_head_is_saved_where_it_was_dropped_and_returns_after_a_restart() {
        use aiden_feature_bot_bubbles::heads::HeadDragPhase;
        let (dir, mut app) = test_app();
        let bot_id = create_test_bot(&app, "Alpha");
        let bubbles = Arc::clone(&app.services.bots.bubbles);
        bubbles.service.bubble(&bot_id, BubbleOptions::default()).expect("bubble");
        app.sync();
        poll_heads(&mut app);
        let mut overlay = BotBubbleOverlayWindow::new(Arc::clone(&bubbles), 1, DEFAULT_OVERLAY_WORK_AREA, true);
        if overlay.heads.open_bot_id.is_some() {
            overlay.dispatch_action(BotBubbleUiAction::ShrinkChat).expect("tuck the chat away");
        }
        let from = overlay.heads.position_of(&bot_id).expect("head");
        let side = overlay.heads.side_of(&bot_id);
        let to_x = if side == BotBubbleSide::Right { 60.0 } else { DEFAULT_OVERLAY_WORK_AREA.width - 60.0 };
        let mut drag = |phase, x: f64, y: f64, t_ms: f64| {
            overlay
                .dispatch_action(BotBubbleUiAction::DragHead { bot_id: bot_id.clone(), phase, x, y, t_ms })
                .expect("drag");
        };
        drag(HeadDragPhase::Down, from.x + 10.0, from.y + 10.0, 0.0);
        for step in 1..=10 {
            let part = f64::from(step) / 10.0;
            drag(HeadDragPhase::Move, from.x + (to_x - from.x) * part, from.y + 200.0 * part, 40.0 * f64::from(step));
        }
        drag(HeadDragPhase::Up, to_x, from.y + 200.0, 900.0);
        let saved = bubbles.current_state().bubbles[0].placement;
        assert_ne!(saved.side, side, "the head went to the other side");

        drop((overlay, bubbles, app));
        let env = test_env();
        let again = crate::app::App::new(crate::launch::test_profile(dir.path()), env);
        let restored = again.services.bots.bubbles.current_state();
        assert_eq!(restored.bubbles.len(), 1, "the head comes back with Aiden");
        assert_eq!(restored.bubbles[0].placement, saved);
    }

    #[test]
    fn turning_bubbles_off_in_settings_takes_the_heads_away_at_once() {
        use aiden_feature_settings::SettingsHost as _;
        let (_dir, mut app) = test_app();
        let (_bot, _overlay) = overlay_with_open_chat(&mut app);
        let bubbles = Arc::clone(&app.services.bots.bubbles);
        assert_eq!(bubbles.open_overlay_displays(), vec![1]);
        app.save_settings(&aiden_json::json!({ "botBubblesEnabled": false })).expect("save");
        poll_heads(&mut app);
        assert_eq!(bubbles.current_state().host, BotBubbleHost::Off);
        assert!(bubbles.open_overlay_displays().is_empty());
        app.save_settings(&aiden_json::json!({ "botBubblesEnabled": true })).expect("save");
        poll_heads(&mut app);
        assert_eq!(bubbles.open_overlay_displays(), vec![1], "the saved head is back");
    }

    #[test]
    fn a_deleted_bot_takes_its_head_along() {
        let (_dir, mut app) = test_app();
        let (bot_id, _overlay) = overlay_with_open_chat(&mut app);
        app.services.bots.runtime.bot_store.delete(&bot_id).expect("delete");
        app.sync();
        poll_heads(&mut app);
        assert!(app.services.bots.bubbles.current_state().bubbles.is_empty());
    }

    #[test]
    fn overlay_window_lifecycle_opens_per_display_and_closes_when_empty_or_shutdown() {
        let (_dir, mut app) = test_app();
        let bot_a = create_test_bot(&app, "Alpha");
        let bot_b = create_test_bot(&app, "Beta");
        let bubbles = Arc::clone(&app.services.bots.bubbles);

        let displays = vec![
            OverlayDisplay { id: 1, work_area: SharedRect { x: 0.0, y: 25.0, width: 1440.0, height: 875.0 } },
            OverlayDisplay { id: 2, work_area: SharedRect { x: 1440.0, y: 0.0, width: 1920.0, height: 1080.0 } },
        ];
        bubbles.set_displays_override(Some((displays, 1)));
        assert!(bubbles.is_headless(), "unit tests must stay headless and never spawn OS windows");
        assert!(bubbles.open_overlay_displays().is_empty());

        // Bubble Bot A on primary display 1 via service_port: opens display 1 overlay.
        let rt = tokio::runtime::Builder::new_current_thread().build().expect("rt");
        let port = bubbles.service_port();
        rt.block_on(port.bubble(&bot_a, BotBubbleCreateOptions { side: None, display_id: None })).expect("bubble A");
        assert_eq!(bubbles.open_overlay_displays(), vec![1]);
        let rec1 = bubbles.overlay_window_record(1).expect("display 1 overlay record");
        assert_eq!(rec1.sender, BotBubbleSender::Overlay { display_id: 1 });
        assert_eq!(rec1.window_key, "bot-bubbles-overlay-1");
        assert!(rec1.primary);
        assert_eq!(rec1.bounds.width, 1440.0);
        assert!(!rec1.native_window_open, "headless mode must not spawn a real host OS window");

        // Bubble Bot B on secondary display 2: opens display 2 overlay too.
        rt.block_on(port.bubble(&bot_b, BotBubbleCreateOptions { side: None, display_id: Some(2) })).expect("bubble B");
        assert_eq!(bubbles.open_overlay_displays(), vec![1, 2]);
        let rec2 = bubbles.overlay_window_record(2).expect("display 2 overlay record");
        assert_eq!(rec2.sender, BotBubbleSender::Overlay { display_id: 2 });
        assert!(!rec2.primary);
        assert_eq!(rec2.bounds.width, 1920.0);

        // Closing Bot B closes display 2's overlay while display 1 remains open.
        rt.block_on(port.close(&bot_b)).expect("close B");
        assert_eq!(bubbles.open_overlay_displays(), vec![1]);
        assert!(bubbles.overlay_window_record(2).is_none());

        // Closing the last Bot closes display 1's overlay.
        rt.block_on(port.close(&bot_a)).expect("close A");
        assert!(bubbles.open_overlay_displays().is_empty());

        // Re-bubble and verify App sync + close_all_overlays on shutdown cleans up.
        rt.block_on(port.bubble(&bot_a, BotBubbleCreateOptions { side: None, display_id: None })).expect("re-bubble A");
        let _ = sync_app_overlay(&mut app);
        assert_eq!(bubbles.open_overlay_displays(), vec![1]);
        bubbles.close_all_overlays();
        assert!(bubbles.open_overlay_displays().is_empty());
    }

    #[test]
    fn overlay_window_enforces_access_on_ui_actions_and_ipc() {
        let (_dir, mut app) = test_app();
        let bot_primary = create_test_bot(&app, "PrimaryBot");
        let bot_secondary = create_test_bot(&app, "SecondaryBot");
        let bot_unbubbled = create_test_bot(&app, "PrivateBot");
        let bubbles = Arc::clone(&app.services.bots.bubbles);

        let displays = vec![
            OverlayDisplay { id: 1, work_area: DEFAULT_OVERLAY_WORK_AREA },
            OverlayDisplay { id: 2, work_area: SharedRect { x: 1440.0, y: 0.0, width: 1280.0, height: 800.0 } },
        ];
        bubbles.set_displays_override(Some((displays, 1)));

        let rt = tokio::runtime::Builder::new_current_thread().build().expect("rt");
        let port = bubbles.service_port();
        rt.block_on(port.bubble(&bot_primary, BotBubbleCreateOptions { side: None, display_id: Some(1) }))
            .expect("bubble primary");
        rt.block_on(port.bubble(&bot_secondary, BotBubbleCreateOptions { side: None, display_id: Some(2) }))
            .expect("bubble secondary");

        let mut overlay1 = BotBubbleOverlayWindow::new(Arc::clone(&bubbles), 1, DEFAULT_OVERLAY_WORK_AREA, true);
        assert_eq!(overlay1.heads.bubbles.len(), 1);
        assert_eq!(overlay1.heads.bubbles[0].bot_id, bot_primary);

        // Allowed: overlay 1 can act on its own bubbled Bot.
        overlay1
            .dispatch_action(BotBubbleUiAction::ClickHead(bot_primary.clone()))
            .expect("overlay 1 can click its own head");
        assert_eq!(overlay1.heads.open_bot_id.as_deref(), Some(bot_primary.as_str()));

        overlay1
            .dispatch_action(BotBubbleUiAction::OpenInAiden(bot_primary.clone()))
            .expect("overlay 1 can open its own bot in Aiden");
        let _ = sync_app_overlay(&mut app);
        assert!(overlay1.heads.bubbles.is_empty(), "the chat moved back into Aiden");
        assert!(app.route().path().starts_with(&format!("/bots/{bot_primary}")), "{}", app.route().path());
        rt.block_on(port.bubble(&bot_primary, BotBubbleCreateOptions { side: None, display_id: Some(1) }))
            .expect("bubble primary again");

        // Denied: overlay 1 cannot act on a non-bubbled Bot or a Bot bubbled only on display 2.
        let err = overlay1
            .dispatch_action(BotBubbleUiAction::StopBot(bot_unbubbled.clone()))
            .expect_err("non-bubbled bot must be denied");
        assert!(err.0.contains("own Bots"));

        let err = overlay1
            .dispatch_action(BotBubbleUiAction::CloseBubble(bot_secondary.clone()))
            .expect_err("other display's bot must be denied");
        assert!(err.0.contains("own Bots"));

        // Guarded IPC from overlay 1: allows its own Bot, denies forbidden channels, filters bots:list.
        let allowed = overlay1
            .invoke_ipc(
                "bots:get",
                &[serde_json::json!(bot_primary)],
                Arc::new(|_, _| Ok(serde_json::json!({"ok": true}))),
            )
            .expect("overlay 1 allowed bots:get for own bot");
        assert_eq!(allowed, serde_json::json!({"ok": true}));

        let denied_bot = overlay1
            .invoke_ipc(
                "bots:get",
                &[serde_json::json!(bot_secondary)],
                Arc::new(|_, _| Ok(serde_json::json!({"ok": true}))),
            )
            .expect_err("overlay 1 denied bots:get for display 2 bot");
        assert!(denied_bot.0.contains("own Bots"));

        let denied_channel = overlay1
            .invoke_ipc(
                "bots:delete",
                &[serde_json::json!(bot_primary)],
                Arc::new(|_, _| Ok(serde_json::json!({"deleted": true}))),
            )
            .expect_err("forbidden channel must be denied from overlay");
        assert!(denied_channel.0.contains("can't do that"));

        let filtered = overlay1
            .invoke_ipc(
                "bots:list",
                &[],
                Arc::new({
                    let p = bot_primary.clone();
                    let s = bot_secondary.clone();
                    let u = bot_unbubbled.clone();
                    move |_, _| Ok(serde_json::json!([{ "id": p }, { "id": s }, { "id": u }]))
                }),
            )
            .expect("bots:list succeeds and filters");
        assert_eq!(filtered, serde_json::json!([{ "id": bot_primary }]));
    }

    #[test]
    fn overlay_window_view_renders_heads_and_live_transition_and_settles_cover_wait() {
        let (_dir, app) = test_app();
        let bot_id = create_test_bot(&app, "TransitionBot");
        let bubbles = Arc::clone(&app.services.bots.bubbles);

        let rt = tokio::runtime::Builder::new_current_thread().build().expect("rt");
        let port = bubbles.service_port();
        rt.block_on(port.bubble(&bot_id, BotBubbleCreateOptions { side: None, display_id: Some(1) }))
            .expect("bubble bot");

        // Register a CoverWaits entry for display 1 and start a shrink transition with an image.
        let cover_wait = bubbles.cover_waits.start(1, 5_000);
        assert!(!cover_wait.is_settled());

        let key = bubbles.start_transition(
            &bot_id,
            BotBubbleTransitionKind::Shrink,
            SharedRect { x: 100.0, y: 80.0, width: 420.0, height: 600.0 },
            Some("data:image/png;base64,AAAA".to_owned()),
            Some(cover_wait.cover),
            Some(HeadPosition { x: 1380.0, y: 200.0 }),
            false,
        );
        assert!(!cover_wait.is_settled(), "cover wait stays pending until image decode emits Shown");

        // Decoding the picture emits TransitionEvent::Shown and settles CoverWaits.
        bubbles.mark_transition_decoded();
        assert!(cover_wait.is_settled(), "CoverWaits must settle when transitionShown fires");

        // Mount the REAL overlay window view closure (overlay_window_view) and verify BOTH
        // bubble heads AND the active bot_bubble_transition_view are rendered inside it.
        let overlay = BotBubbleOverlayWindow::new(Arc::clone(&bubbles), 1, DEFAULT_OVERLAY_WORK_AREA, true);
        let h = Harness::mount(overlay, overlay_window_view, (1440.0, 900.0), true);
        assert!(h.by_key("bot-bubbles-overlay-window-1").is_some(), "overlay window root mounted");
        assert!(
            h.by_key(&format!("bot-bubble-transition-shrink-{key}")).is_some(),
            "overlay window renders bot_bubble_transition_view"
        );
        assert!(
            h.by_key(&format!("bot-bubble-head-{bot_id}")).is_some(),
            "overlay window renders bot_bubble_heads_view_with"
        );

        // Ticking past the animation duration finishes and clears the active transition.
        bubbles.tick_transition(400);
        assert!(bubbles.active_transition().is_none());
    }

    #[test]
    fn overlay_access_enforces_display_scoping_and_filters_bots_list() {
        let (_dir, bubbles) = test_bubbles();
        let bots = bubbles.service.current();
        assert!(bots.bubbles.is_empty());

        // Untrusted overlay sender is refused on scoped channels.
        let err = bubbles
            .assert_overlay_access(&BotBubbleSender::Untrusted, "bots:get", &[serde_json::json!("bot-1")])
            .expect_err("untrusted sender refused");
        assert!(err.0.contains("Invalid Bot bubble sender"));

        // Trusted overlay sender cannot access a Bot it does not draw.
        let err = bubbles
            .assert_overlay_access(
                &BotBubbleSender::Overlay { display_id: 1 },
                "bots:get",
                &[serde_json::json!("bot-other")],
            )
            .expect_err("unbubbled bot refused");
        assert!(err.0.contains("own Bots"));

        // guard_overlay_handlers filters bots:list for overlays to only their display's heads.
        let mut registered: HashMap<String, OverlayIpcHandler<BotBubbleSender>> = HashMap::new();
        {
            let mut reg = bubbles.guard_overlay_handlers(|channel, handler| {
                registered.insert(channel.to_owned(), handler);
            });
            reg(
                "bots:list",
                Arc::new(|_ev, _args| {
                    Ok(serde_json::json!([
                        { "id": "bot-1" },
                        { "id": "bot-2" }
                    ]))
                }),
            );
        }
        let list_handler = registered.get("bots:list").expect("bots:list registered");
        let overlay_list =
            list_handler(&BotBubbleSender::Overlay { display_id: 1 }, &[]).expect("overlay list filtered");
        assert_eq!(overlay_list, serde_json::json!([]));
        let main_list = list_handler(&BotBubbleSender::MainWindow, &[]).expect("main window sees all");
        assert_eq!(main_list.as_array().map(Vec::len), Some(2));
    }

    #[test]
    fn overlay_transition_filters_heads_by_display_and_renders_shrink_sheet() {
        let (_dir, bubbles) = test_bubbles();
        let mut heads = BotBubbleHeadsState::new(
            Vec::new(),
            None,
            BubbleArea { width: 1280.0, height: 800.0 },
            BotBubbleHost::Overlay,
        );
        let state = BotBubbleState {
            bubbles: vec![
                BotBubble {
                    bot_id: "bot-primary".to_owned(),
                    placement: BotBubblePlacement { side: BotBubbleSide::Right, y: 0.2, display_id: None },
                },
                BotBubble {
                    bot_id: "bot-secondary".to_owned(),
                    placement: BotBubblePlacement { side: BotBubbleSide::Right, y: 0.4, display_id: Some(2) },
                },
            ],
            open_bot_id: Some("bot-primary".to_owned()),
            host: BotBubbleHost::Overlay,
            ..BotBubbleState::empty()
        };
        sync_heads_state_for_overlay(
            &mut heads,
            &state,
            &OverlayInfoState::Ready(SharedOverlayInfo {
                display_id: 1,
                width: 1440.0,
                height: 900.0,
                primary: Some(true),
            }),
        );
        assert_eq!(heads.bubbles.len(), 1);
        assert_eq!(heads.bubbles[0].bot_id, "bot-primary");

        // Start a shrink transition and verify bot_bubble_transition_view renders it.
        let key = bubbles.start_transition(
            "bot-primary",
            BotBubbleTransitionKind::Shrink,
            SharedRect { x: 100.0, y: 80.0, width: 420.0, height: 600.0 },
            Some("data:image/png;base64,AAAA".to_owned()),
            Some(42),
            Some(HeadPosition { x: 1380.0, y: 200.0 }),
            false,
        );
        bubbles.mark_transition_decoded();
        let active = bubbles.active_transition().expect("active transition");
        let h = Harness::mount(
            active,
            |tr, _| {
                let pal = aiden_ui::Pal::fallback(aiden_theme::Scheme::Dark);
                let motion = aiden_ui::Motion::new(false);
                bot_bubble_transition_view(tr, &pal, &motion).expect("transition view")
            },
            (1440.0, 900.0),
            true,
        );
        assert!(h.by_key(&format!("bot-bubble-transition-shrink-{key}")).is_some());

        // Ticking past the animation duration clears the active transition.
        bubbles.tick_transition(400);
        assert!(bubbles.active_transition().is_none());
    }
}
