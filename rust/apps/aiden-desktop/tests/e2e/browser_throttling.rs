//! port-of: tests/e2e/browser-throttling.spec.ts
//!
//! The TS spec runs `tests/e2e/browser-throttling-native.ts` in a bare Electron process against
//! `BrowserService`. This port drives the desktop app's `BrowserService` and its agent command
//! path (`DesktopBrowserToolPort`) against the bundled CEF engine and a loopback page served by the
//! test. A tab the panel does not show is hidden from Chromium (`WasHidden`, as Electron hides a
//! detached view); capture, automation and recording hold `BrowserBackgroundThrottling` leases.
//! `service.background_throttling(tab)` is `wc.getBackgroundThrottling()`; `tab_scheduling(tab)`
//! reads what the engine applied, with the page's own `document.visibilityState`.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_browser::engine::UserAction;
use aiden_browser::tools::{BrowserAbortSignal, BrowserToolPort};
use aiden_desktop::browser_pip::PipSession;
use aiden_desktop::browser_tool_port::DesktopBrowserToolPort;
use aiden_e2e::{AppHarness, Options};

mod low_memory;
mod residency;

fn bundled_browser_engine() -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(
        path.is_file(),
        "the real browser engine is missing at {}: run `cargo xtask build-browser-engine --release`",
        path.display()
    );
    path
}

/// A local page; the spec's `about:blank` with `Local scheduling fixture` written into it.
fn spawn_page_server() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            drop(stream.set_nonblocking(false));
            let mut buf = [0u8; 2048];
            drop(stream.read(&mut buf));
            let body = "<!doctype html><title>Scheduling fixture</title>\
                <body style='margin:0;background:rgb(30, 90, 160)'>Local scheduling fixture</body>";
            drop(stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            ));
        }
    });
    port
}

struct Fixture {
    app: AppHarness,
    ws: String,
    port: Arc<DesktopBrowserToolPort>,
    runtime: tokio::runtime::Runtime,
}

impl Fixture {
    fn service(&self) -> Arc<aiden_browser::engine::BrowserService> {
        Arc::clone(&self.app.h.state().services.browser)
    }

    /// `native.create(workspace, url, undefined, false)`: a tab the panel does not show.
    fn create_hidden(&self, url: &str) -> String {
        self.service()
            .create_tab(UserAction::explicit(), &self.ws, Some(url), None, None, false)
            .expect("open the loopback page")
            .tab_id
            .expect("tab id")
    }

    fn present(&self, tab_id: &str, visible: bool) {
        self.service().present_tab(&self.ws, tab_id, visible, None, None);
    }

    /// `wc.getBackgroundThrottling()`.
    fn policy(&self, tab_id: &str) -> bool {
        self.service().background_throttling(tab_id)
    }

    /// What the engine applied (an RPC, so it also waits for earlier scheduling changes).
    fn engine_scheduling(&self, tab_id: &str) -> aiden_browser::engine::EngineScheduling {
        self.service().tab_scheduling(tab_id).expect("engine scheduling")
    }

    /// `browser.command("throttle", { action: "evaluate", tabId, expression }, { signal })`.
    fn command(
        &self,
        tab_id: &str,
        expression: &str,
        signal: &BrowserAbortSignal,
    ) -> Result<serde_json::Value, String> {
        let command = serde_json::json!({ "action": "evaluate", "tabId": tab_id, "expression": expression });
        self.runtime
            .block_on(self.port.command(command, signal, "throttling-call"))
            .map(|result| result.value.unwrap_or(serde_json::Value::Null))
    }
}

fn lock(session: &Arc<Mutex<PipSession>>) -> std::sync::MutexGuard<'_, PipSession> {
    session.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `paintsOver(ms)`: steps the preview as its window's poll does (viewed, or minimized) for `ms`
/// of real time and counts what it painted.
fn paints_over(session: &Arc<Mutex<PipSession>>, viewing: bool, ms: u64) -> u64 {
    let before = lock(session).painted().1;
    let watch = aiden_e2e::Stopwatch::start();
    while !watch.passed(Duration::from_millis(ms)) {
        lock(session).step(viewing);
        aiden_e2e::pause(Duration::from_millis(16));
    }
    lock(session).painted().1 - before
}

fn launch() -> Fixture {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"));
    app.finish_lm_studio_onboarding();
    let engine =
        Arc::new(aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    let ws = app.h.state().active_browser_workspace_id();
    let service = Arc::clone(&app.h.state().services.browser);
    service.set_agent_access(&ws, aiden_browser::types::BrowserAgentAccessOverride::Allow);
    let port = Arc::new(DesktopBrowserToolPort::new(service, None, ws.clone(), "throttling-chat".to_owned()));
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
    Fixture { app, ws, port, runtime }
}

/// ts: hidden browser scheduling is owned by active automation and capture
#[cfg(target_os = "macos")]
#[test]
fn hidden_browser_scheduling_is_owned_by_active_automation_and_capture() {
    let server = spawn_page_server();
    let url = format!("http://127.0.0.1:{server}/");
    let mut f = launch();
    let service = f.service();

    let tab = f.create_hidden(&url);
    let idle_policy = f.policy(&tab);
    assert!(idle_policy, "an ordinary hidden guest must use normal scheduling");
    let idle = f.engine_scheduling(&tab);
    assert!(idle.hidden, "the engine hides a tab the panel does not show: {idle:?}");
    assert_eq!(idle.visibility_state.as_deref(), Some("hidden"));

    f.present(&tab, true);
    assert_eq!(f.engine_scheduling(&tab).visibility_state.as_deref(), Some("visible"));
    let screenshot = service.capture_screenshot(&tab).expect("capture the shown tab");
    f.present(&tab, false);
    assert!(!screenshot.data.is_empty());
    assert!(f.policy(&tab), "capture must restore the idle policy");
    let hidden_screenshot = service.capture_screenshot(&tab).expect("capture the hidden tab");
    assert!(!hidden_screenshot.data.is_empty());
    assert!(f.policy(&tab));
    assert!(f.engine_scheduling(&tab).hidden, "the capture's lease ends with the capture");

    let live = BrowserAbortSignal::new();
    let value = f
        .command(&tab, "new Promise(resolve => setTimeout(() => resolve('timer'), 10))", &live)
        .expect("hidden automation runs");
    assert_eq!(value, serde_json::json!("timer"), "hidden automation must receive timer callbacks");
    assert!(f.policy(&tab));
    let failed = f.command(&tab, "throw new Error('fixture failure')", &live).expect_err("the page throws");
    assert!(failed.contains("fixture failure"), "{failed}");
    assert!(f.policy(&tab), "failed action must restore scheduling");

    let abort = BrowserAbortSignal::new();
    let pending = {
        let (port, abort, tab) = (Arc::clone(&f.port), abort.clone(), tab.clone());
        f.runtime.spawn(async move {
            let command =
                serde_json::json!({ "action": "evaluate", "tabId": tab, "expression": "new Promise(() => {})" });
            port.command(command, &abort, "pending-call").await
        })
    };
    // Observe actual acquisition, rather than guessing the queue's start time.
    while f.policy(&tab) {
        std::thread::yield_now();
    }
    abort.abort("fixture cancelled");
    let cancelled = f.runtime.block_on(pending).expect("join").expect_err("cancelled");
    assert!(cancelled.contains("fixture cancelled"), "{cancelled}");
    assert!(f.policy(&tab));

    service.set_recording(&f.ws, &tab, true, 0).expect("start recording");
    assert!(!f.policy(&tab), "recording owns scheduling beyond start");
    assert!(!f.engine_scheduling(&tab).hidden, "a recorded hidden tab keeps painting");
    let (_, video) = service.set_recording(&f.ws, &tab, false, 0).expect("stop recording");
    assert!(video.expect("video").size_bytes > 16);
    assert!(f.policy(&tab), "recording stop releases its owner");

    // A sibling the panel shows owns no lease: during and after a recording its policy stays.
    f.present(&tab, true);
    let sibling = f.create_hidden(&url);
    f.present(&sibling, true);
    let policies = || [f.policy(&sibling), f.policy(&tab)];
    assert_eq!(policies(), [true, true]);
    service.set_recording(&f.ws, &tab, true, 0).expect("start recording beside a sibling");
    let during_recording_policies = policies();
    assert_eq!(during_recording_policies, [true, false]);
    let minimized_timer = f
        .command(&tab, "new Promise(resolve => setTimeout(() => resolve('minimized timer'), 10))", &live)
        .expect("timer during recording");
    assert_eq!(minimized_timer, serde_json::json!("minimized timer"));
    let concurrent_abort = BrowserAbortSignal::new();
    let concurrent = {
        let (port, abort, tab) = (Arc::clone(&f.port), concurrent_abort.clone(), tab.clone());
        f.runtime.spawn(async move {
            let command =
                serde_json::json!({ "action": "evaluate", "tabId": tab, "expression": "new Promise(() => {})" });
            port.command(command, &abort, "concurrent-call").await
        })
    };
    aiden_e2e::pause(std::time::Duration::from_millis(200));
    concurrent_abort.abort("cancel attached action");
    let concurrent = f.runtime.block_on(concurrent).expect("join").expect_err("cancelled");
    assert!(concurrent.contains("cancel attached action"), "{concurrent}");
    assert!(!f.policy(&tab), "recording survives another owner's cancellation");
    let (_, minimized_video) = service.set_recording(&f.ws, &tab, false, 0).expect("stop recording");
    assert!(minimized_video.expect("video").size_bytes > 16);
    let after_recording_policies = policies();
    assert_eq!(after_recording_policies, [true, true]);
    service.close_tab(&f.ws, &sibling).expect("close the sibling");

    let extra: Vec<String> = (0..2).map(|_| f.create_hidden(&url)).collect();
    let idle_policies: Vec<bool> = [&tab].into_iter().chain(&extra).map(|t| f.policy(t)).collect();
    assert_eq!(idle_policies, vec![true, true, true]);
    for t in &extra {
        service.close_tab(&f.ws, t).expect("close an extra tab");
    }

    // Exercise the production five-minute expiry without a five-minute sleep: the limit reads
    // the service's clock, so a fake clock stands in for the `stopTimer` while the recorder,
    // engine and encoder stay real.
    assert_eq!(service.recording_limit(), Duration::from_secs(300), "active recording has a five-minute capture limit");
    let clock = Arc::new(aiden_core::FakeClock::new(0));
    service.set_recording_clock(clock.clone());
    service.set_recording(&f.ws, &tab, true, 10).expect("start the expiring recording");
    assert_eq!(service.next_recording_deadline(), Some(Duration::from_secs(300)));
    assert!(!f.policy(&tab));
    clock.advance(299_999);
    assert!(!service.expire_recordings(), "nothing stops before the limit");
    clock.advance(1);
    // The desktop's browser poll applies engine updates, which runs the due stop timers.
    drop(service.apply_engine_page_updates(&f.ws));
    let recording = |f: &Fixture| f.service().get_state(&f.ws).tabs.iter().any(|t| t.id == tab && t.recording);
    assert!(!recording(&f), "the limit stops the recording on its own");
    assert!(f.policy(&tab), "automatic stop releases the window's last exception");
    let (_, auto_stopped) = service.set_recording(&f.ws, &tab, false, 0).expect("the saved video");
    assert!(auto_stopped.expect("video").size_bytes > 0, "the next stop returns the video the limit saved");
    let again = service.set_recording(&f.ws, &tab, false, 0).expect_err("an automatic stop is returned once");
    assert!(again.to_string().contains("not recording"), "{again}");
    assert!(f.policy(&tab));
    service.set_recording_clock(Arc::new(aiden_core::SystemClock::new()));

    // The agent cancelled the recording before the recorder started: nothing records, nothing
    // holds the tab.
    let cancelled_start = BrowserAbortSignal::new();
    cancelled_start.abort("cancel recorder startup");
    let refused = service
        .set_recording_with_signal(&f.ws, &tab, true, Some(10), Some(&cancelled_start))
        .expect_err("a cancelled start records nothing");
    assert!(refused.to_string().contains("cancel recorder startup"), "{refused}");
    assert!(!recording(&f));
    assert!(f.policy(&tab), "a cancelled start owns no scheduling");
    assert_eq!(service.next_recording_deadline(), None);

    // Picture in Picture of a hidden tab paints from the engine's painted frames (no capture):
    // paused while the preview itself is minimized, kept through a recording, released on close.
    // Headless runs open no window, so the test steps the preview as its window's poll would.
    f.present(&tab, false);
    service
        .engine()
        .interact(
            &tab,
            "evaluate",
            serde_json::json!({ "expression": "globalThis.fixtureTicks = 0; (function tick() { document.body.textContent = 'Frame ' + globalThis.fixtureTicks++; requestAnimationFrame(tick); })(); 0" }),
        )
        .expect("animate the hidden page");
    let pip_tab = tab.clone();
    f.app.h.update(move |s, _| aiden_desktop::browser_pip::picture_in_picture(s, &pip_tab, true));
    let pip = f.app.h.state().browser_pips.session(&tab).expect("Picture in Picture opens its window");
    let painted_while_backgrounded = paints_over(&pip, true, 1_500);
    assert!(painted_while_backgrounded >= 2, "the preview keeps painting a hidden tab ({painted_while_backgrounded})");
    assert!(
        painted_while_backgrounded <= 8,
        "the preview paints at most 4 frames a second ({painted_while_backgrounded})"
    );
    assert!(!f.policy(&tab), "the open preview keeps the page rendering");
    paints_over(&pip, false, 300);
    assert!(f.policy(&tab), "minimized preview releases the hidden tab");
    assert!(f.engine_scheduling(&tab).hidden, "minimized preview lets the hidden tab throttle");
    let painted_while_minimized = paints_over(&pip, false, 1_000);
    assert_eq!(painted_while_minimized, 0, "a minimized preview paints nothing");
    service.set_recording(&f.ws, &tab, true, 10).expect("record beside the preview");
    let painted_while_recording = paints_over(&pip, true, 1_000);
    paints_over(&pip, false, 300);
    assert!(!f.policy(&tab), "minimized preview keeps recording throttling active");
    assert!(!f.engine_scheduling(&tab).hidden, "minimized preview keeps the recorded tab painting");
    let (_, pip_video) = service.set_recording(&f.ws, &tab, false, 0).expect("stop the recording");
    assert!(pip_video.expect("video").size_bytes > 16, "a recording beside the preview still produces video");
    assert!(f.policy(&tab), "stopping recording while preview is minimized restores throttling");
    let painted_after_recording = paints_over(&pip, true, 1_000);
    assert!(
        painted_while_recording >= 1 && painted_after_recording >= 1,
        "the preview keeps painting through a recording ({painted_while_recording}, {painted_after_recording})"
    );
    let pip_tab = tab.clone();
    f.app.h.update(move |s, _| aiden_desktop::browser_pip::picture_in_picture(s, &pip_tab, false));
    assert!(f.policy(&tab), "closing the preview releases the page");
    assert!(lock(&pip).is_closed());
    assert!(f.app.h.state().browser_pips.session(&tab).is_none());

    // A crash ends the preview: its frames die with the renderer.
    let pip_tab = tab.clone();
    f.app.h.update(move |s, _| aiden_desktop::browser_pip::picture_in_picture(s, &pip_tab, true));
    let crashed_pip = f.app.h.state().browser_pips.session(&tab).expect("Picture in Picture reopens");
    paints_over(&crashed_pip, true, 100);
    assert!(!f.policy(&tab));

    // Crash an actual recording: production cleanup must retire both owners.
    service.set_recording(&f.ws, &tab, true, 0).expect("start recording before the crash");
    let release = service.acquire_background_lease(&tab, None);
    service.engine().interact(&tab, "cdp", serde_json::json!({ "method": "Page.crash" })).expect("crash the renderer");
    let ws = f.ws.clone();
    let crashed_tab = tab.clone();
    let crashed = move |a: &AppHarness| {
        let browser = &a.h.state().services.browser;
        drop(browser.apply_engine_page_updates(&ws));
        browser.get_state(&ws).tabs.iter().any(|t| t.id == crashed_tab && t.crashed)
    };
    assert!(f.app.try_wait_until(10_000, &crashed), "the renderer crash reaches the service");
    let state = service.get_state(&f.ws);
    assert_eq!(
        state.tabs.iter().find(|t| t.id == tab).expect("tab").picture_in_picture,
        Some(false),
        "a crash closes the preview"
    );
    let pip_gone = tab.clone();
    f.app.wait_until("the crashed tab's preview window closes", move |a| {
        a.h.state().browser_pips.session(&pip_gone).is_none()
    });
    assert!(lock(&crashed_pip).is_closed());
    assert!(f.policy(&tab), "crash resets scheduling");
    let state = service.get_state(&f.ws);
    assert!(!state.tabs.iter().find(|t| t.id == tab).expect("tab").recording, "crash ends the unusable recording");
    release.release();
    assert!(f.policy(&tab));
    service.close_tab(&f.ws, &tab).expect("close the tab");
    assert!(service.tab_scheduling(&tab).is_err(), "the closed tab is gone from the engine");

    assert!(idle_policy);
    assert_eq!(value, serde_json::json!("timer"));
}
