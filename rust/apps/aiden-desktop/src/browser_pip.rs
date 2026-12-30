//! Browser Picture in Picture (`pictureInPicture` in `main/services/browser/service.ts`): a
//! second, always-on-top 480×320 window (minimum 240×160, title "Browser Picture in Picture")
//! that shows one tab's live page, fed at most 4 times a second.
//!
//! The service only records `tab.pictureInPicture`
//! ([`aiden_browser::engine::BrowserService::set_picture_in_picture`]); this module owns the
//! window, like `service.ts` owns its `BrowserWindow`:
//!
//! - **Window**: `rune::open_window` with `always_on_top`; its content is the tab's frames drawn
//!   `object-fit: contain` on `#111`, labelled "Live browser preview" (the TS `<img alt>`).
//!   Closing it with the window's close button turns `pictureInPicture` off
//!   (`pip.once("closed")`); closing the tab or turning the option off closes the window.
//! - **Feed**: [`PipFeed`] decides which frame to paint and when (newest frame wins, 250 ms
//!   apart, nothing while minimized). The CEF engine draws offscreen and keeps only the newest
//!   painted frame, so "the screencast" is the tab's painted frames and nothing has to be
//!   acknowledged: frames are pushed with `hold_ack = false` (as when a recording already
//!   acknowledged them).
//! - **Lease**: [`PipSchedulingLease`] holds the tab's background-throttling lease only while the
//!   window is shown and not minimized, so a tab the panel hides keeps painting for the preview.
//!   The engine renders offscreen, so a hidden tab needs no host window (`hostWhileActive` is a
//!   no-op, as on Linux), and a Rune window has no background throttling of its own.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::Clock as _;

use aiden_browser::engine::{BrowserService, EngineFrame};
use aiden_browser::pip_feed::{
    PIP_FRAME_INTERVAL_MS, PipFeed, PipFeedHost, PipSchedulingLease, PipSchedulingLeaseHost,
};
use rune::native_surface::{ByteFrame, ColorInfo, Format};
use rune::{El, NativeSurface, SurfaceFit, Tx, WindowHandle, WindowOptions, WindowSpec, el};

use crate::app::App;

/// `title: "Browser Picture in Picture"`.
pub const PIP_WINDOW_TITLE: &str = "Browser Picture in Picture";
/// `width: 480, height: 320`.
pub const PIP_WINDOW_SIZE: (f32, f32) = (480.0, 320.0);
/// `minWidth: 240, minHeight: 160`.
pub const PIP_WINDOW_MIN_SIZE: (f32, f32) = (240.0, 160.0);
/// The preview page's `background:#111`.
const PIP_BACKGROUND: &str = "#111";
/// The preview `<img alt="Live browser preview">`.
pub const PIP_PREVIEW_LABEL: &str = "Live browser preview";

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The window key for one tab's preview (`open_window` opens one window per key).
pub fn pip_window_key(tab_id: &str) -> String {
    format!("browser-pip-{tab_id}")
}

#[derive(Default)]
struct FeedClock {
    now_ms: i64,
    viewing: bool,
    next_timer: u64,
    /// The pending pump timer: (id, deadline in ms).
    timer: Option<(u64, i64)>,
    /// The frame `start_paint` asked for (its frame id as text), painted on the next step.
    paint: Option<String>,
}

/// [`PipFeedHost`] over the session's step clock: timers and paints run on the next step.
#[derive(Default)]
struct FeedHost(Mutex<FeedClock>);

impl PipFeedHost for FeedHost {
    fn start_paint(&self, frame: String) {
        lock(&self.0).paint = Some(frame);
    }

    fn ack(&self, _session_id: u64) {
        // The offscreen engine keeps only its newest painted frame; there is nothing to release.
    }

    fn viewing(&self) -> bool {
        lock(&self.0).viewing
    }

    fn now_ms(&self) -> i64 {
        lock(&self.0).now_ms
    }

    fn set_timer(&self, ms: i64) -> u64 {
        let mut clock = lock(&self.0);
        clock.next_timer += 1;
        let id = clock.next_timer;
        clock.timer = Some((id, clock.now_ms + ms));
        id
    }

    fn clear_timer(&self, timer_id: u64) {
        let mut clock = lock(&self.0);
        if clock.timer.is_some_and(|(id, _)| id == timer_id) {
            clock.timer = None;
        }
    }
}

/// [`PipSchedulingLeaseHost`]: the tab's background-throttling lease while the window is viewed.
struct LeaseHost {
    service: Arc<BrowserService>,
    tab_id: String,
    viewing: Arc<AtomicBool>,
    resume: Arc<AtomicBool>,
}

impl PipSchedulingLeaseHost for LeaseHost {
    fn is_viewing(&self) -> bool {
        self.viewing.load(Ordering::SeqCst)
    }

    fn acquire_tab(&self) -> Result<Box<dyn FnOnce() + Send>, String> {
        let release = self.service.acquire_background_lease(&self.tab_id, None).into_release();
        Ok(Box::new(move || release()))
    }

    fn acquire_host(&self) -> Result<Box<dyn FnOnce() + Send>, String> {
        // Offscreen tabs paint without a host window once throttling is lifted.
        Ok(Box::new(|| {}))
    }

    fn set_window_background_throttling(&self, _allowed: bool) {
        // A Rune window is not throttled in the background; nothing to change.
    }

    fn on_resume(&self) {
        self.resume.store(true, Ordering::SeqCst);
    }
}

/// One tab's preview: its feed, lease and the surface the window draws.
pub struct PipSession {
    workspace_id: String,
    tab_id: String,
    service: Arc<BrowserService>,
    surface: NativeSurface,
    clock: Arc<FeedHost>,
    feed: PipFeed<FeedHost>,
    lease: PipSchedulingLease<LeaseHost>,
    viewing: Arc<AtomicBool>,
    resume: Arc<AtomicBool>,
    /// The newest frame pushed into the feed (the feed collapses to it).
    pending: Option<EngineFrame>,
    pushed_frame_id: u64,
    painted_frame_id: u64,
    paints: u64,
    /// The preview's own monotonic clock (the window's poll has no app clock).
    clock_source: aiden_core::SystemClock,
    closed: bool,
    window: Option<WindowHandle>,
}

impl PipSession {
    /// Starts feeding `tab_id`'s preview; the window is shown, so the lease is taken now
    /// (`lease.sync()` right after the feed is set up).
    pub fn new(service: Arc<BrowserService>, workspace_id: &str, tab_id: &str) -> Self {
        let viewing = Arc::new(AtomicBool::new(true));
        let resume = Arc::new(AtomicBool::new(false));
        let clock = Arc::new(FeedHost::default());
        lock(&clock.0).viewing = true;
        let feed = PipFeed::new(Arc::clone(&clock), Some(PIP_FRAME_INTERVAL_MS));
        let mut lease = PipSchedulingLease::new(LeaseHost {
            service: Arc::clone(&service),
            tab_id: tab_id.to_owned(),
            viewing: Arc::clone(&viewing),
            resume: Arc::clone(&resume),
        });
        drop(lease.sync());
        Self {
            workspace_id: workspace_id.to_owned(),
            tab_id: tab_id.to_owned(),
            service,
            surface: NativeSurface::new(),
            clock,
            feed,
            lease,
            viewing,
            resume,
            pending: None,
            pushed_frame_id: 0,
            painted_frame_id: 0,
            paints: 0,
            clock_source: aiden_core::SystemClock::new(),
            closed: false,
            window: None,
        }
    }

    /// The tab this preview shows.
    pub fn tab_id(&self) -> &str {
        &self.tab_id
    }

    /// The window was closed or the preview ended.
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Whether the tab's background-throttling lease is held (the window is being viewed).
    pub fn lease_active(&self) -> bool {
        self.lease.is_active()
    }

    /// The engine frame id last drawn into the window, and how many paints ran.
    pub fn painted(&self) -> (u64, u64) {
        (self.painted_frame_id, self.paints)
    }

    /// The surface the window draws.
    pub fn surface(&self) -> &NativeSurface {
        &self.surface
    }

    /// One step of the preview at the session's own clock: see [`Self::step_at`].
    pub fn step(&mut self, viewing: bool) -> bool {
        let now = i64::try_from(self.clock_source.monotonic().as_millis()).unwrap_or(i64::MAX);
        self.step_at(viewing, now)
    }

    /// One step of the preview at `now_ms`: follow show/minimize, fire a due pump timer, push a
    /// newly painted engine frame and paint what the feed chose. Returns whether it painted.
    pub fn step_at(&mut self, viewing: bool, now_ms: i64) -> bool {
        if self.closed {
            return false;
        }
        {
            let mut clock = lock(&self.clock.0);
            clock.now_ms = now_ms;
            clock.viewing = viewing;
        }
        // `pip.on("show" | "restore" | "hide" | "minimize", syncViewing)`.
        if self.viewing.swap(viewing, Ordering::SeqCst) != viewing {
            drop(self.lease.sync());
        }
        if self.resume.swap(false, Ordering::SeqCst) {
            self.feed.resume();
        }
        // The feed names the frame it paints (TS `startPaint` carries the frame itself) and the
        // session keeps only the newest pushed frame: paint what the feed asked for before a newer
        // push replaces it. Pushing first made every paint whose step also received a frame miss
        // its key, so an engine painting at full rate (the release engine's 30 fps) left the
        // preview all but frozen.
        let mut painted = self.paint_requested();
        let due = lock(&self.clock.0).timer.is_some_and(|(_, at)| at <= now_ms);
        if due {
            self.feed.on_timer_fired();
            painted |= self.paint_requested();
        }
        if let Some(frame) = self.service.latest_frame_if_changed(&self.tab_id, Some(self.pushed_frame_id))
            && frame.frame_id > self.pushed_frame_id
            && frame.width > 0
            && frame.height > 0
        {
            let id = frame.frame_id;
            self.pushed_frame_id = id;
            self.pending = Some(frame);
            self.feed.push(Some(&id.to_string()), id, false);
            painted |= self.paint_requested();
        }
        painted
    }

    /// Paints the frame the feed asked for, if it asked. Returns whether it painted.
    fn paint_requested(&mut self) -> bool {
        let Some(key) = lock(&self.clock.0).paint.take() else { return false };
        let painted = self.paint(&key);
        // `.finally(() => { painting = false; pump(); })`: a failed paint retries with the next frame.
        self.feed.finish_paint();
        painted
    }

    fn paint(&mut self, key: &str) -> bool {
        let Some(frame) = self.pending.take() else { return false };
        if frame.frame_id.to_string() != key {
            return false;
        }
        let expected = (frame.width as usize) * (frame.height as usize) * 4;
        if frame.bgra.len() < expected {
            return false;
        }
        let bytes = ByteFrame {
            width: frame.width,
            height: frame.height,
            format: Format::Bgra,
            color: ColorInfo::default(),
            planes: [frame.bgra[..expected].to_vec(), Vec::new()],
        };
        if self.surface.push_bytes(bytes, frame.frame_id).is_err() {
            return false;
        }
        self.painted_frame_id = frame.frame_id;
        self.paints += 1;
        true
    }

    /// `endPictureInPicture`: stop feeding and give the tab's lease back. Idempotent.
    pub fn dispose(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.feed.dispose();
        self.lease.dispose();
        self.pending = None;
    }
}

/// The open previews by tab id.
#[derive(Default)]
pub struct BrowserPips {
    sessions: HashMap<String, Arc<Mutex<PipSession>>>,
}

impl BrowserPips {
    /// The preview of `tab_id`, if one is open.
    pub fn session(&self, tab_id: &str) -> Option<Arc<Mutex<PipSession>>> {
        self.sessions.get(tab_id).cloned()
    }

    /// Whether any preview is open.
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }
}

fn end(session: &Arc<Mutex<PipSession>>) {
    let window = {
        let mut s = lock(session);
        s.dispose();
        s.window.take()
    };
    if let Some(window) = window {
        window.close();
    }
}

/// `run({ action: "picture_in_picture", tabId, enabled })` (`pictureInPicture(tab, enabled)`):
/// ends any preview of the tab, records the option, and opens the window when `enabled`.
pub fn picture_in_picture(app: &mut App, tab_id: &str, enabled: bool) {
    let ws = app.active_browser_workspace_id();
    if let Some(previous) = app.browser_pips.sessions.remove(tab_id) {
        end(&previous);
    }
    match app.services.browser.set_picture_in_picture(&ws, tab_id, enabled) {
        Ok(result) => app.accept_browser_snapshot(result.state),
        Err(err) => {
            app.browser.ui.error = Some(err.to_string());
            return;
        }
    }
    if !enabled {
        return;
    }
    let session = Arc::new(Mutex::new(PipSession::new(Arc::clone(&app.services.browser), &ws, tab_id)));
    let window = rune::open_window(window_spec(tab_id, Arc::clone(&session)));
    lock(&session).window = Some(window);
    app.browser_pips.sessions.insert(tab_id.to_owned(), session);
}

/// The main window's side, every browser tick: a preview whose window closed turns the option
/// off; a preview whose tab is gone closes (`closeTab` destroys `tab.pip`). Until its window runs
/// (and in headless runs, which open no window) the main window steps the preview itself.
pub fn tick(app: &mut App) -> bool {
    if app.browser_pips.sessions.is_empty() {
        return false;
    }
    // The active workspace's tabs, with whether each still records `pictureInPicture`.
    let live: HashMap<String, bool> = app
        .services
        .browser
        .get_state(&app.active_browser_workspace_id())
        .tabs
        .into_iter()
        .map(|t| (t.id, t.picture_in_picture == Some(true)))
        .collect();
    let mut changed = false;
    let entries: Vec<(String, Arc<Mutex<PipSession>>)> =
        app.browser_pips.sessions.iter().map(|(k, v)| (k.clone(), Arc::clone(v))).collect();
    for (tab_id, session) in entries {
        let (closed, workspace_id) = {
            let s = lock(&session);
            (s.is_closed(), s.workspace_id.clone())
        };
        if closed {
            app.browser_pips.sessions.remove(&tab_id);
            if let Ok(result) = app.services.browser.set_picture_in_picture(&workspace_id, &tab_id, false) {
                app.accept_browser_snapshot(result.state);
            }
            changed = true;
            continue;
        }
        // A closed tab destroys its preview (`closeTab`); a crash turned the option off
        // ("a crash closes the preview": the frames die with the renderer).
        if workspace_id == app.active_browser_workspace_id() && live.get(&tab_id) != Some(&true) {
            app.browser_pips.sessions.remove(&tab_id);
            end(&session);
            changed = true;
            continue;
        }
        let mut s = lock(&session);
        if !s.window.as_ref().is_some_and(WindowHandle::is_ready) {
            changed |= s.step(true);
        }
    }
    changed
}

/// The preview window's state.
pub struct PipWindow {
    session: Arc<Mutex<PipSession>>,
}

fn pip_placeholder() -> PipWindow {
    unreachable!("PipWindow is always constructed through its init")
}

fn window_spec(tab_id: &str, session: Arc<Mutex<PipSession>>) -> WindowSpec<PipWindow> {
    let spec = rune::AppSpec {
        min_size: Some(PIP_WINDOW_MIN_SIZE),
        families: aiden_ui::typo::FONT_SLOTS,
        poll: Some(poll),
        ..rune::AppSpec::new(PIP_WINDOW_TITLE, PIP_WINDOW_SIZE, pip_placeholder, view)
    };
    let app = rune::App::new(spec)
        .font_smoothing(aiden_ui::platform::launch_font_smoothing())
        .init(move || PipWindow { session })
        .frame_latency(1)
        .prewarm_effects(rune::PrewarmEffects::NONE)
        .release_gpu_when_closed();
    let options = WindowOptions::default().always_on_top(true).min_size(PIP_WINDOW_MIN_SIZE);
    WindowSpec::from_app(pip_window_key(tab_id), app)
        .options(options)
        .on_close(on_close)
        .on_created(|handle| handle.set_always_on_top(true))
}

/// `pip.once("closed")`: the person closed the window.
fn on_close(w: &mut PipWindow, _tx: &mut Tx) {
    let mut s = lock(&w.session);
    s.window = None;
    s.dispose();
}

fn poll(w: &mut PipWindow, _dt: f64, tx: &mut Tx) -> bool {
    let mut s = lock(&w.session);
    if s.is_closed() {
        return false;
    }
    // Visible unless minimized (`pip.isVisible() && !pip.isMinimized()`).
    let viewing = s.window.as_ref().and_then(WindowHandle::placement).is_none_or(|p| !p.minimized);
    let painted = s.step(viewing);
    let interval = if viewing { 33 } else { PIP_FRAME_INTERVAL_MS as u64 };
    tx.wake_after(Duration::from_millis(interval));
    painted
}

fn view(w: &PipWindow, _cx: &mut rune::Cx<PipWindow>) -> El {
    let s = lock(&w.session);
    let background = rune_core::color::hex(PIP_BACKGROUND).unwrap_or_default();
    el().key("browser-pip").w_full().h_full().fill(background).child(
        el().key("browser-pip-preview")
            .w_full()
            .h_full()
            .role("img")
            .label(PIP_PREVIEW_LABEL)
            .native_surface(s.surface(), SurfaceFit::Fit),
    )
}
