//! A tab's DevTools window (`webContents.openDevTools({mode:'detach'})`), and leaving Chromium once
//! one was open.
//!
//! CEF 156 shows DevTools in a window of its own, whatever the window info asks for; an engine a
//! test starts keeps it off the screen (`mac_app::keep_windows_off_screen`). It is the only kind of
//! window this engine has that Chromium counts as a browser window (`popups.rs` has the other kind). So closing one, or the tab it
//! inspects, looked like the last window closing: Chromium began to exit and ended the renderer of
//! every tab without telling CEF. The pages stayed on screen, frozen, and no script answered again.
//!
//! `CefRunMessageLoop` holds the application open against that; `CefDoMessageLoopWork`, which drives
//! this engine, does not before CEF 156.0.27 (CEF issue 4353). The hold is taken with the first
//! DevTools window. From then on Chromium aborts if its last window or the hold goes away outside
//! its message loop, so both must be gone before `cef::shutdown`: see [`close_all`] and [`release`].

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use cef::rc::Rc as _;
use cef::{
    Browser, BrowserHost, BrowserSettings, Client, ImplBrowser, ImplBrowserHost, ImplClient, ImplLifeSpanHandler,
    ImplTask, LifeSpanHandler, RenderHandler, Task, WindowInfo, WrapClient, WrapLifeSpanHandler, WrapTask, wrap_client,
    wrap_life_span_handler, wrap_task,
};

use crate::engine::EngineManager;
use crate::handlers::{EventSink, TabRenderHandler, ViewRectState};

/// The app ends an engine that is still there 3 s after it was asked to quit. Closing the windows and
/// letting go of the hold gets half of that; `cef::shutdown` needs the rest.
const LEAVING_LIMIT: Duration = Duration::from_millis(1500);
/// What letting go of the hold gets at least, however long the cookies took.
const RELEASE_MINIMUM: Duration = Duration::from_millis(200);
/// How much longer cookies may take to reach the disk.
const COOKIE_GRACE: Duration = Duration::from_millis(1000);
/// Slices of work for what a close leaves behind in posted tasks.
const SETTLING_SLICES: usize = 20;

thread_local! {
    /// The DevTools windows Chromium has not destroyed yet. Only the engine's own thread uses CEF.
    static WINDOWS: RefCell<Vec<Browser>> = const { RefCell::new(Vec::new()) };
    static HELD: Cell<bool> = const { Cell::new(false) };
    static LEAVE_BY: Cell<Option<Instant>> = const { Cell::new(None) };
}

wrap_life_span_handler! {
    struct DevToolsLifeSpan;

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                WINDOWS.with_borrow_mut(|windows| windows.push(browser.clone()));
            }
        }

        fn on_before_close(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                let id = browser.identifier();
                WINDOWS.with_borrow_mut(|windows| windows.retain(|window| window.identifier() != id));
            }
        }
    }
}

// The render handler streams nothing.
wrap_client! {
    struct DevToolsClient {
        render: RenderHandler,
        life_span: LifeSpanHandler,
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> {
            Some(self.render.clone())
        }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(self.life_span.clone())
        }
    }
}

/// Opens the DevTools of the tab `host`.
pub fn open(host: &BrowserHost, tab_id: &str, sink: &EventSink) {
    if !HELD.replace(true) {
        // With the external pump this runs one short slice of work and returns, and the hold stays.
        cef::run_message_loop();
    }
    let render = TabRenderHandler::new(
        format!("{tab_id}#devtools"),
        Arc::new(Mutex::new(ViewRectState { width_pt: 800.0, height_pt: 600.0, scale: 1.0 })),
        Arc::new(Mutex::new(None)),
        Arc::default(),
        Arc::new(AtomicBool::new(false)),
        sink.clone(),
    );
    let mut client = DevToolsClient::new(render, DevToolsLifeSpan::new());
    let mut win_info = WindowInfo::default().set_as_windowless(Default::default());
    win_info.shared_texture_enabled = 0;
    win_info.external_begin_frame_enabled = 0;
    let settings = BrowserSettings { windowless_frame_rate: 1, ..Default::default() };
    host.show_dev_tools(Some(&win_info), Some(&mut client), Some(&settings), None);
}

/// How many DevTools windows Chromium still has. `has_dev_tools` says no as soon as one is asked to close.
pub fn windows() -> usize {
    WINDOWS.with_borrow(Vec::len)
}

/// Closes every DevTools window, every window a page opened and every tab in `hosts`, and gives
/// Chromium the time to finish with them and with the cookie stores `flushed` stands for.
pub fn close_all(hosts: &[BrowserHost], flushed: &[Arc<AtomicBool>]) {
    let leave_by = Instant::now() + LEAVING_LIMIT;
    LEAVE_BY.set(Some(leave_by));
    // By force: asked politely, DevTools first asks its own page, which may still be loading.
    for window in WINDOWS.with_borrow(Clone::clone) {
        if let Some(host) = window.host() {
            host.close_browser(1);
        }
    }
    crate::popups::close_all();
    for host in hosts {
        host.close_browser(1);
    }
    let mut slices = 0;
    loop {
        EngineManager::pump_once();
        slices += 1;
        let saved = flushed.iter().all(|done| done.load(Ordering::Acquire));
        let now = Instant::now();
        if (slices >= SETTLING_SLICES && windows() == 0 && crate::popups::count() == 0 && saved)
            || (now >= leave_by && (saved || now >= leave_by + COOKIE_GRACE))
        {
            break;
        }
    }
}

// Ends what `cef::run_message_loop` began, and says so.
wrap_task! {
    struct ReleaseHold {
        done: Sender<()>,
    }

    impl Task {
        fn execute(&self) {
            cef::quit_message_loop();
            self.done.send(()).ok();
        }
    }
}

/// Lets go of the hold, if DevTools was ever open. `false`: a window (of either kind) or the hold is
/// still there after the time for it, and `cef::shutdown` would abort. The release is a task because Chromium takes it
/// only inside its message loop, and it runs here because CEF ignores it once `cef::shutdown` began.
pub fn release() -> bool {
    if crate::popups::count() > 0 {
        return false;
    }
    if !HELD.get() {
        return true;
    }
    if windows() > 0 {
        return false;
    }
    let at_least = Instant::now() + RELEASE_MINIMUM;
    let leave_by = LEAVE_BY.get().map_or(at_least, |leave_by| leave_by.max(at_least));
    let (done, released) = mpsc::channel();
    cef::post_task(cef::ThreadId::UI, Some(&mut ReleaseHold::new(done)));
    while released.try_recv().is_err() {
        if Instant::now() >= leave_by {
            return false;
        }
        crate::cef_runtime::pump_chromium();
    }
    for _ in 0..SETTLING_SLICES {
        crate::cef_runtime::pump_chromium();
    }
    true
}
