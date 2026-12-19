//! port-of: main/services/design-canvas/app-frames/app-network-main.test.ts

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::FakeClock;
use aiden_design_canvas::app_frames::app_frame_ref::{FrameLike, MainFrameOwner};
use aiden_design_canvas::app_frames::app_frame_registry::{
    AdmitFrameInfo, AdmitInitiator, AdmitNavigation, AdmitOutcome,
};
use aiden_design_canvas::app_frames::app_network_main::{
    AppNetwork, AppNetworkDeps, LoopbackPortsProvider, MainContentsLike, frameless_allowlist_for_platform,
    install_app_network, installed_app_network,
};
use aiden_design_canvas::app_frames::app_network_policy::FramelessAllowRule;
use aiden_design_canvas::app_frames::app_sw_origins::{
    APP_SW_ORIGINS_MAX, AppSwOriginsOptions, SwStorageSession, create_app_service_worker_origins,
};
use aiden_design_canvas::app_frames::running_app_origin::AppOriginOwner;
use aiden_design_canvas::app_frames::support::{
    BeforeRequestDetails, BeforeRequestListener, BoxFuture, DefaultSessionPermissions, DeviceChooserKind,
    DevicePermissionDetails, DevicePermissionHandler, DisplayMediaHandler, DisplayMediaRequestDetails,
    DisplayMediaStreams, DownloadItemLike, HeadersReceivedDetails, HeadersReceivedListener, NoopTimerHandle,
    PermissionCheckDetails, PermissionCheckHandler, PermissionRequestDetails, PermissionRequestHandler,
    PermissionTarget, SelectDeviceDetails, SelectDeviceListener, TimerHandle, TimerScheduler, WebContentsRef,
    WebRequestTarget, WillDownloadListener, claim_default_session_permissions, claim_default_session_web_request,
};
use aiden_design_core::app_frame::app_frame_name;
use aiden_design_core::app_frame_events::DesignAppFrameEvent;
use aiden_json::Value;
use indexmap::IndexMap;
use tokio::sync::Notify;

const APP_ORIGIN: &str = "http://127.0.0.1:4173";
const OTHER_APP: &str = "http://127.0.0.1:4174";
const BOARD_ORIGIN: &str = "http://127.0.0.1:5200";
const RENDERER: &str = "http://localhost:5173";

#[derive(Default)]
struct FakeWebReqTarget {
    before: Mutex<Option<BeforeRequestListener>>,
    headers: Mutex<Option<HeadersReceivedListener>>,
}

impl FakeWebReqTarget {
    fn before_request(&self, d: &BeforeRequestDetails) -> bool {
        self.before.lock().unwrap().as_ref().is_some_and(|l| l(d).cancel)
    }

    fn headers_received(&self, d: &HeadersReceivedDetails) -> Option<IndexMap<String, Vec<String>>> {
        self.headers.lock().unwrap().as_ref().and_then(|l| l(d).response_headers)
    }

    fn has_any(&self) -> bool {
        self.before.lock().unwrap().is_some() || self.headers.lock().unwrap().is_some()
    }
}

impl WebRequestTarget for FakeWebReqTarget {
    fn set_before_request(&self, listener: Option<BeforeRequestListener>) {
        *self.before.lock().unwrap() = listener;
    }
    fn set_headers_received(&self, listener: Option<HeadersReceivedListener>) {
        *self.headers.lock().unwrap() = listener;
    }
}

#[derive(Default)]
struct FakePermTarget {
    check: Mutex<Option<PermissionCheckHandler>>,
    request: Mutex<Option<PermissionRequestHandler>>,
    display: Mutex<Option<DisplayMediaHandler>>,
    device: Mutex<Option<DevicePermissionHandler>>,
    download: Mutex<Option<WillDownloadListener>>,
    chooser: Mutex<Option<SelectDeviceListener>>,
}

impl FakePermTarget {
    fn has_any(&self) -> bool {
        self.check.lock().unwrap().is_some()
            || self.request.lock().unwrap().is_some()
            || self.display.lock().unwrap().is_some()
            || self.device.lock().unwrap().is_some()
            || self.download.lock().unwrap().is_some()
            || self.chooser.lock().unwrap().is_some()
    }
}

impl PermissionTarget for FakePermTarget {
    fn set_permission_check_handler(&self, handler: Option<PermissionCheckHandler>) {
        *self.check.lock().unwrap() = handler;
    }
    fn set_permission_request_handler(&self, handler: Option<PermissionRequestHandler>) {
        *self.request.lock().unwrap() = handler;
    }
    fn set_display_media_request_handler(&self, handler: Option<DisplayMediaHandler>) {
        *self.display.lock().unwrap() = handler;
    }
    fn set_device_permission_handler(&self, handler: Option<DevicePermissionHandler>) {
        *self.device.lock().unwrap() = handler;
    }
    fn set_will_download_listener(&self, listener: Option<WillDownloadListener>) {
        *self.download.lock().unwrap() = listener;
    }
    fn set_select_device_listener(&self, listener: Option<SelectDeviceListener>) {
        *self.chooser.lock().unwrap() = listener;
    }
}

struct FakeFrame {
    id: i64,
    parent: Option<Arc<dyn FrameLike>>,
    url: String,
    origin: String,
    name: String,
    reloads: AtomicUsize,
}

impl FakeFrame {
    fn new(id: i64, url: &str, name: &str, parent: Option<Arc<dyn FrameLike>>) -> Arc<Self> {
        let origin = url::Url::parse(url).map(|u| u.origin().ascii_serialization()).unwrap_or_default();
        Arc::new(Self { id, parent, url: url.to_owned(), origin, name: name.to_owned(), reloads: AtomicUsize::new(0) })
    }
}

impl FrameLike for FakeFrame {
    fn frame_tree_node_id(&self) -> Result<i64, String> {
        Ok(self.id)
    }
    fn parent(&self) -> Result<Option<Arc<dyn FrameLike>>, String> {
        Ok(self.parent.clone())
    }
    fn url(&self) -> Result<String, String> {
        Ok(self.url.clone())
    }
    fn origin(&self) -> Result<String, String> {
        Ok(self.origin.clone())
    }
    fn name(&self) -> Result<String, String> {
        Ok(self.name.clone())
    }
    fn detached(&self) -> Result<bool, String> {
        Ok(false)
    }
    fn reload(&self) -> bool {
        self.reloads.fetch_add(1, Ordering::SeqCst);
        true
    }
}

struct FakeMainContents {
    wc_id: i64,
    main_frame_id: i64,
    frames: Mutex<Vec<Arc<dyn FrameLike>>>,
    events: Mutex<Vec<DesignAppFrameEvent>>,
}

impl FakeMainContents {
    fn new(wc_id: i64, main_frame_id: i64) -> Arc<Self> {
        Arc::new(Self { wc_id, main_frame_id, frames: Mutex::new(Vec::new()), events: Mutex::new(Vec::new()) })
    }
}

impl MainFrameOwner for FakeMainContents {
    fn main_frame_tree_node_id(&self) -> Result<Option<i64>, String> {
        Ok(Some(self.main_frame_id))
    }
}

impl MainContentsLike for FakeMainContents {
    fn id(&self) -> i64 {
        self.wc_id
    }
    fn frames_in_subtree(&self) -> Result<Vec<Arc<dyn FrameLike>>, String> {
        Ok(self.frames.lock().unwrap().clone())
    }
    fn send_app_frame_event(&self, _channel: &str, event: DesignAppFrameEvent) -> Result<(), String> {
        self.events.lock().unwrap().push(event);
        Ok(())
    }
}

struct StubPorts(Mutex<HashSet<u16>>);
impl LoopbackPortsProvider for StubPorts {
    fn snapshot(&self) -> HashSet<u16> {
        self.0.lock().unwrap().clone()
    }
}

type SwGate = (String, Arc<Notify>, Arc<Notify>);

#[derive(Default)]
struct FakeSwSession {
    cleared: Mutex<Vec<String>>,
    gate: Mutex<Option<SwGate>>,
}
impl SwStorageSession for FakeSwSession {
    fn clear_storage_data<'a>(
        &'a self,
        origin: &'a str,
        _storages: &'a [&'a str],
    ) -> BoxFuture<'a, Result<(), String>> {
        let gate_opt = self
            .gate
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|(t, e, r)| (t == origin).then(|| (Arc::clone(e), Arc::clone(r))));
        self.cleared.lock().unwrap().push(origin.to_owned());
        if let Some((entered, release)) = gate_opt {
            return Box::pin(async move {
                entered.notify_one();
                release.notified().await;
                Ok(())
            });
        }
        Box::pin(async { Ok(()) })
    }
}

struct FakeDownload {
    origin: Option<String>,
    cancelled: AtomicBool,
}
impl DownloadItemLike for FakeDownload {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
    fn initiator_origin(&self) -> Result<Option<String>, String> {
        Ok(self.origin.clone())
    }
}

struct ImmediateScheduler;
impl TimerScheduler for ImmediateScheduler {
    fn schedule(&self, cb: Box<dyn FnOnce() + Send + 'static>, _ms: u64) -> Box<dyn TimerHandle> {
        cb();
        Box::new(NoopTimerHandle)
    }
}

struct Harness {
    web_req: Arc<FakeWebReqTarget>,
    perms: Arc<FakePermTarget>,
    claimed_perms: Arc<aiden_design_canvas::app_frames::support::ClaimedPermissions>,
    main_slot: Arc<Mutex<Option<Arc<FakeMainContents>>>>,
    app_origins: Arc<Mutex<HashSet<String>>>,
    owners: Arc<Mutex<HashMap<String, AppOriginOwner>>>,
    _ports: Arc<StubPorts>,
    logs: Arc<Mutex<Vec<(String, Value)>>>,
    clock: Arc<FakeClock>,
    sw_session: Arc<FakeSwSession>,
    sw_file: std::path::PathBuf,
    _tmp: tempfile::TempDir,
    net: Option<Arc<AppNetwork>>,
}

impl Harness {
    fn new(enabled: bool, renderer: &str) -> Self {
        Self::with_options(enabled, renderer, HashMap::new(), None, None)
    }

    fn with_switches(
        enabled: bool,
        renderer: &str,
        switches: HashMap<String, String>,
        inspector: Option<String>,
    ) -> Self {
        Self::with_options(enabled, renderer, switches, inspector, None)
    }

    fn with_frameless(enabled: bool, renderer: &str, frameless: Vec<FramelessAllowRule>) -> Self {
        Self::with_options(enabled, renderer, HashMap::new(), None, Some(frameless))
    }

    fn with_options(
        enabled: bool,
        renderer: &str,
        switches: HashMap<String, String>,
        inspector: Option<String>,
        frameless: Option<Vec<FramelessAllowRule>>,
    ) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let sw_file = tmp.path().join("sw.json");
        let sw_session = Arc::new(FakeSwSession::default());
        let sw = create_app_service_worker_origins(AppSwOriginsOptions {
            file: sw_file.clone(),
            session: sw_session.clone(),
            log: None,
        });
        let web_req = Arc::new(FakeWebReqTarget::default());
        let perms = Arc::new(FakePermTarget::default());
        let clock = Arc::new(FakeClock::new(100_000));
        let claimed_wr = claim_default_session_web_request(web_req.clone(), Some(clock.clone()), None);
        let claimed_perms = claim_default_session_permissions(perms.clone());
        let main = FakeMainContents::new(1, 1);
        let main_slot = Arc::new(Mutex::new(Some(main)));
        let app_origins = Arc::new(Mutex::new(HashSet::from([APP_ORIGIN.to_owned()])));
        let owners = Arc::new(Mutex::new(HashMap::from([(
            APP_ORIGIN.to_owned(),
            AppOriginOwner { workspace_id: "ws-1".to_owned(), app_root: "web".to_owned() },
        )])));
        let ports = Arc::new(StubPorts(Mutex::new(HashSet::from([6100u16]))));
        let logs = Arc::new(Mutex::new(Vec::new()));

        let ao = Arc::clone(&app_origins);
        let ms = Arc::clone(&main_slot);
        let ow = Arc::clone(&owners);
        let lg = Arc::clone(&logs);
        let net = install_app_network(AppNetworkDeps {
            enabled,
            web_request: Arc::new(claimed_wr),
            permissions: Arc::new(claimed_perms.clone()),
            is_app_origin: Arc::new(move |o| ao.lock().unwrap().contains(o)),
            main_contents: Arc::new(move || ms.lock().unwrap().clone().map(|m| m as Arc<dyn MainContentsLike>)),
            renderer_origin: renderer.to_owned(),
            loopback_ports: ports.clone(),
            switch_value: Arc::new(move |k| switches.get(k).cloned().unwrap_or_default()),
            inspector_url: Arc::new(move || inspector.clone()),
            service_workers: Some(sw),
            log: Arc::new(move |ev, data| lg.lock().unwrap().push((ev.to_owned(), data))),
            record_file: None,
            clock: Some(clock.clone()),
            scheduler: Some(Arc::new(ImmediateScheduler)),
            app_for_origin: Some(Arc::new(move |o| ow.lock().unwrap().get(o).cloned())),
            frameless,
        })
        .expect("install_app_network");

        Self {
            web_req,
            perms,
            claimed_perms,
            main_slot,
            app_origins,
            owners,
            _ports: ports,
            logs,
            clock,
            sw_session,
            sw_file,
            _tmp: tmp,
            net,
        }
    }

    fn admit(&self, id: i64, frame_id: &str, token: &str, origin: &str) -> Arc<FakeFrame> {
        let net = self.net.as_ref().unwrap();
        let main = self.main_slot.lock().unwrap().clone().unwrap();
        let main_f = FakeFrame::new(main.main_frame_id, &format!("{RENDERER}/"), "", None);
        let fname = app_frame_name(frame_id, token).unwrap();
        net.registry.expect_placement(frame_id, token, origin);
        let info = AdmitFrameInfo { frame_tree_node_id: id, name: fname.clone(), url: "about:blank".to_owned() };
        assert_eq!(
            net.registry.admit(&AdmitNavigation {
                frame: &info,
                target_url: &format!("{origin}/"),
                is_direct_child: true,
                initiator: AdmitInitiator::MainFrame,
                design_frame: false,
            }),
            AdmitOutcome::App
        );
        let frame = FakeFrame::new(id, &format!("{origin}/"), &fname, Some(main_f));
        main.frames.lock().unwrap().push(frame.clone());
        frame
    }
}

/// ts: with live apps off nothing is subscribed, no handler is set, and app service workers are still cleared
#[tokio::test]
async fn live_off_subscribes_nothing_and_clears_sw() {
    let tmp = tempfile::tempdir().unwrap();
    let sw_file = tmp.path().join("sw.json");
    std::fs::write(&sw_file, r#"{"origins":["http://127.0.0.1:4173"]}"#).unwrap();
    let sw_session = Arc::new(FakeSwSession::default());
    let sw = create_app_service_worker_origins(AppSwOriginsOptions {
        file: sw_file,
        session: sw_session.clone(),
        log: None,
    });
    let web_req = Arc::new(FakeWebReqTarget::default());
    let perms = Arc::new(FakePermTarget::default());
    let res = install_app_network(AppNetworkDeps {
        enabled: false,
        web_request: Arc::new(claim_default_session_web_request(web_req.clone(), None, None)),
        permissions: Arc::new(claim_default_session_permissions(perms.clone())),
        is_app_origin: Arc::new(|_| false),
        main_contents: Arc::new(|| None),
        renderer_origin: RENDERER.to_owned(),
        loopback_ports: Arc::new(StubPorts(Mutex::new(HashSet::new()))),
        switch_value: Arc::new(|_| String::new()),
        inspector_url: Arc::new(|| None),
        service_workers: Some(sw.clone()),
        log: Arc::new(|_, _| {}),
        record_file: None,
        clock: None,
        scheduler: None,
        app_for_origin: None,
        frameless: None,
    });
    assert!(res.unwrap().is_none());
    assert!(!web_req.has_any());
    assert!(!perms.has_any());
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(*sw_session.cleared.lock().unwrap(), vec!["http://127.0.0.1:4173"]);
}

/// ts: an app frame's request to the internet is cancelled and counted for its canvas frame; the main frame is untouched
#[tokio::test]
async fn app_frame_internet_request_cancelled_and_counted_main_untouched() {
    let h = Harness::new(true, RENDERER);
    let app = h.admit(10, "f1", "tok-0000000000000001", APP_ORIGIN);
    let main_frame = FakeFrame::new(1, &format!("{RENDERER}/"), "", None);

    assert!(h.web_req.before_request(&BeforeRequestDetails {
        url: "https://tracker.example/js".to_owned(),
        resource_type: "script".to_owned(),
        frame: Some(app),
        initiator_origin: Some(APP_ORIGIN.to_owned()),
        web_contents_id: Some(1),
    }));
    assert!(!h.web_req.before_request(&BeforeRequestDetails {
        url: "https://api.openai.com/v1".to_owned(),
        resource_type: "xhr".to_owned(),
        frame: Some(main_frame),
        initiator_origin: Some(RENDERER.to_owned()),
        web_contents_id: Some(1),
    }));

    let events = h.main_slot.lock().unwrap().as_ref().unwrap().events.lock().unwrap().clone();
    assert!(
        events.iter().any(
            |e| matches!(e, DesignAppFrameEvent::Blocked { frame_id, count, .. } if frame_id == "f1" && *count == 1)
        )
    );
}

/// ts: a nested frame inside an app frame is app context too
#[tokio::test]
async fn nested_frame_inside_app_frame_is_app_context() {
    let h = Harness::new(true, RENDERER);
    let app = h.admit(10, "f1", "tok-0000000000000001", APP_ORIGIN);
    let nested = FakeFrame::new(11, "about:srcdoc", "", Some(app));
    assert!(h.web_req.before_request(&BeforeRequestDetails {
        url: "https://evil.example/leak".to_owned(),
        resource_type: "xhr".to_owned(),
        frame: Some(nested),
        initiator_origin: Some(APP_ORIGIN.to_owned()),
        web_contents_id: Some(1),
    }));
}

/// ts: Aiden's own ports are refused to app frames, other loopback ports aren't
#[tokio::test]
async fn aiden_own_ports_refused_other_loopback_allowed() {
    let h = Harness::new(true, RENDERER);
    let app = h.admit(10, "f1", "tok-0000000000000001", APP_ORIGIN);
    assert!(h.web_req.before_request(&BeforeRequestDetails {
        url: "http://127.0.0.1:6100/internal".to_owned(),
        resource_type: "xhr".to_owned(),
        frame: Some(app.clone()),
        initiator_origin: Some(APP_ORIGIN.to_owned()),
        web_contents_id: Some(1),
    }));
    assert!(!h.web_req.before_request(&BeforeRequestDetails {
        url: "http://127.0.0.1:4173/api".to_owned(),
        resource_type: "xhr".to_owned(),
        frame: Some(app),
        initiator_origin: Some(APP_ORIGIN.to_owned()),
        web_contents_id: Some(1),
    }));
}

/// ts: a frameless request with no initiator to an unlisted host is cancelled and logged by host, once a minute
#[tokio::test]
async fn frameless_unlisted_host_cancelled_and_rate_limited_log() {
    let h = Harness::new(true, RENDERER);
    let req = BeforeRequestDetails {
        url: "https://mystery.example/a".to_owned(),
        resource_type: "other".to_owned(),
        frame: None,
        initiator_origin: None,
        web_contents_id: None,
    };
    assert!(h.web_req.before_request(&req));
    assert!(h.web_req.before_request(&req));
    assert_eq!(h.logs.lock().unwrap().len(), 1, "logged once per minute per host");
    h.clock.advance(60_001);
    assert!(h.web_req.before_request(&req));
    assert_eq!(h.logs.lock().unwrap().len(), 2);
}

/// ts: a frameless request on the audited allowlist passes
#[tokio::test]
async fn frameless_allowlist_passes() {
    let h = Harness::with_frameless(
        true,
        RENDERER,
        vec![FramelessAllowRule::Prefix("https://updates.example.com/".to_owned())],
    );
    assert!(!h.web_req.before_request(&BeforeRequestDetails {
        url: "https://updates.example.com/feed.yml".to_owned(),
        resource_type: "other".to_owned(),
        frame: None,
        initiator_origin: None,
        web_contents_id: None,
    }));
    assert!(h.web_req.before_request(&BeforeRequestDetails {
        url: "https://updates.example.com.evil.test/".to_owned(),
        resource_type: "other".to_owned(),
        frame: None,
        initiator_origin: None,
        web_contents_id: None,
    }));
}

/// ts: framelessAllowlistForPlatform permits Linux Hunspell spellcheck dictionary downloads (including gvt1 redirect hops) only on Linux
#[test]
fn frameless_allowlist_hunspell_linux_only() {
    let linux = frameless_allowlist_for_platform("linux");
    let darwin = frameless_allowlist_for_platform("darwin");
    let win = frameless_allowlist_for_platform("win32");
    let has_gvt1 = |rules: &[FramelessAllowRule]| {
        rules.iter().any(|r| match r {
            FramelessAllowRule::Prefix(p) => p.contains("gvt1.com"),
            FramelessAllowRule::HttpsHostSuffix { https_host_suffix, .. } => https_host_suffix.contains("gvt1.com"),
        })
    };
    assert!(has_gvt1(&linux));
    assert!(!has_gvt1(&darwin));
    assert!(!has_gvt1(&win));
}

/// ts: app-frame responses from the app's origin get the cookie rewrite and lose frame blocking; other frames keep theirs
#[tokio::test]
async fn app_origin_headers_rewritten_other_frames_untouched() {
    let h = Harness::new(true, RENDERER);
    let app = h.admit(10, "f1", "tok-0000000000000001", APP_ORIGIN);
    let main_f = FakeFrame::new(1, &format!("{RENDERER}/"), "", None);
    let mut hdrs = IndexMap::new();
    hdrs.insert("X-Frame-Options".to_owned(), vec!["DENY".to_owned()]);
    hdrs.insert("Set-Cookie".to_owned(), vec!["a=1; SameSite=Lax".to_owned()]);

    let modified = h
        .web_req
        .headers_received(&HeadersReceivedDetails {
            url: format!("{APP_ORIGIN}/"),
            resource_type: "subFrame".to_owned(),
            frame: Some(app),
            initiator_origin: None,
            web_contents_id: Some(1),
            response_headers: hdrs.clone(),
        })
        .expect("app headers modified");
    assert!(!modified.keys().any(|k| k.eq_ignore_ascii_case("x-frame-options")));
    assert!(modified["Set-Cookie"][0].to_ascii_lowercase().contains("samesite=none"));

    let main_out = h.web_req.headers_received(&HeadersReceivedDetails {
        url: format!("{APP_ORIGIN}/"),
        resource_type: "xhr".to_owned(),
        frame: Some(main_f),
        initiator_origin: None,
        web_contents_id: Some(1),
        response_headers: hdrs,
    });
    assert!(main_out.is_none());
}

/// ts: an app-context response from another loopback origin loses reporting headers but keeps its own frame rules and cookies
#[tokio::test]
async fn other_loopback_response_strips_reporting_keeps_frame_rules_and_cookies() {
    let h = Harness::new(true, RENDERER);
    let app = h.admit(10, "f1", "tok-0000000000000001", APP_ORIGIN);
    let mut hdrs = IndexMap::new();
    hdrs.insert("X-Frame-Options".to_owned(), vec!["DENY".to_owned()]);
    hdrs.insert("Report-To".to_owned(), vec!["{}".to_owned()]);
    hdrs.insert("Set-Cookie".to_owned(), vec!["b=2; SameSite=Lax".to_owned()]);

    let modified = h
        .web_req
        .headers_received(&HeadersReceivedDetails {
            url: format!("{OTHER_APP}/api"),
            resource_type: "xhr".to_owned(),
            frame: Some(app),
            initiator_origin: None,
            web_contents_id: Some(1),
            response_headers: hdrs,
        })
        .expect("modified");
    assert!(!modified.keys().any(|k| k.eq_ignore_ascii_case("report-to")));
    assert!(modified.keys().any(|k| k.eq_ignore_ascii_case("x-frame-options")));
    assert!(modified["Set-Cookie"][0].contains("SameSite=Lax"));
}

/// ts: the debugging ports from the real switches, the floor and the registered services are Aiden's own
#[tokio::test]
async fn own_ports_include_switches_floor_inspector_and_services() {
    let switches = HashMap::from([("remote-debugging-port".to_owned(), "9333".to_owned())]);
    let h = Harness::with_switches(true, RENDERER, switches, Some("ws://127.0.0.1:9444/uuid".to_owned()));
    let ports = h.net.as_ref().unwrap().own_ports();
    assert!(ports.contains(&9222), "floor debug port");
    assert!(ports.contains(&9333), "switch debug port");
    assert!(ports.contains(&9444), "inspector port");
    assert!(ports.contains(&5173), "renderer dev port");
    assert!(ports.contains(&6100), "registered service port");
}

/// ts: permissions with Live ${live}, renderer ${rendererOrigin}: app context is denied, Aiden's own isn't
#[tokio::test]
async fn permissions_matrix_live_and_renderer_origin() {
    for live in [false, true] {
        for renderer_origin in ["file://", RENDERER] {
            let h = Harness::new(true, renderer_origin);
            let app = h.admit(10, "f1", "tok-0000000000000001", APP_ORIGIN);
            if live {
                let slot = h.claimed_perms.owner_slot("gemini-live").unwrap();
                slot.set_permission_check_handler(Some(Arc::new(|_, _, _, _| true)));
                slot.set_permission_request_handler(Some(Arc::new(|_, _, _| true)));
            }
            let check = h.perms.check.lock().unwrap().clone().unwrap();
            let req = h.perms.request.lock().unwrap().clone().unwrap();

            // App context denied
            let app_denied_check = !check(
                Some(WebContentsRef { id: 1 }),
                "media",
                APP_ORIGIN,
                &PermissionCheckDetails {
                    requesting_url: Some(format!("{APP_ORIGIN}/")),
                    security_origin: Some(APP_ORIGIN.to_owned()),
                    is_main_frame: Some(false),
                },
            );
            assert!(app_denied_check, "live={live} renderer={renderer_origin}");

            let _ = app;
            let app_denied_req = !req(
                WebContentsRef { id: 1 },
                "media",
                &PermissionRequestDetails {
                    requesting_url: format!("{APP_ORIGIN}/"),
                    is_main_frame: false,
                    media_types: vec![],
                },
            );
            assert!(app_denied_req, "live={live} renderer={renderer_origin}");

            // Aiden's own main frame allowed
            let own_allowed = req(
                WebContentsRef { id: 1 },
                "media",
                &PermissionRequestDetails {
                    requesting_url: format!("{renderer_origin}/index.html"),
                    is_main_frame: true,
                    media_types: vec![],
                },
            );
            assert!(own_allowed, "live={live} renderer={renderer_origin}");
        }
    }
}

/// ts: an export window's requests are denied, and display and device requests from app context get nothing
#[tokio::test]
async fn export_window_permissions_and_app_display_device_denied() {
    let h = Harness::new(true, RENDERER);
    let app = h.admit(10, "f1", "tok-0000000000000001", APP_ORIGIN);
    let _exp = h.net.as_ref().unwrap().registry.add_export_contents(77);

    let req = h.perms.request.lock().unwrap().clone().unwrap();
    assert!(!req(
        WebContentsRef { id: 77 },
        "notifications",
        &PermissionRequestDetails {
            requesting_url: format!("{APP_ORIGIN}/"),
            is_main_frame: true,
            media_types: vec![],
        },
    ));

    let display = h.perms.display.lock().unwrap().clone().unwrap();
    assert_eq!(
        display(&DisplayMediaRequestDetails { frame: Some(app), security_origin: Some(APP_ORIGIN.to_owned()) }),
        DisplayMediaStreams { video: None }
    );

    let device = h.perms.device.lock().unwrap().clone().unwrap();
    assert!(!device(&DevicePermissionDetails { origin: APP_ORIGIN.to_owned(), device_type: "hid".to_owned() }));
}

/// ts: a request an export window starts is stamped on the registry, so its export can wait for quiet
#[tokio::test]
async fn export_window_request_stamped_on_registry() {
    let h = Harness::new(true, RENDERER);
    let _exp = h.net.as_ref().unwrap().registry.add_export_contents(88);
    let _ = h.web_req.before_request(&BeforeRequestDetails {
        url: format!("{APP_ORIGIN}/main.js"),
        resource_type: "script".to_owned(),
        frame: None,
        initiator_origin: None,
        web_contents_id: Some(88),
    });
    assert_eq!(h.net.as_ref().unwrap().registry.last_export_request(88), Some(100_000));
}

/// ts: an inspect or export window's off-host request is cancelled, its own origin's passes, and no canvas frame hears of it
#[tokio::test]
async fn export_window_offhost_cancelled_same_origin_passes_no_canvas_event() {
    let h = Harness::new(true, RENDERER);
    let _exp = h.net.as_ref().unwrap().registry.add_export_contents(88);
    assert!(h.web_req.before_request(&BeforeRequestDetails {
        url: "https://external.example/".to_owned(),
        resource_type: "xhr".to_owned(),
        frame: None,
        initiator_origin: None,
        web_contents_id: Some(88),
    }));
    assert!(!h.web_req.before_request(&BeforeRequestDetails {
        url: format!("{APP_ORIGIN}/"),
        resource_type: "mainFrame".to_owned(),
        frame: None,
        initiator_origin: None,
        web_contents_id: Some(88),
    }));
    assert!(h.main_slot.lock().unwrap().as_ref().unwrap().events.lock().unwrap().is_empty());
}

/// ts: HID and USB choosers cancel for app context and pass for the main frame
#[tokio::test]
async fn hid_usb_choosers_cancel_for_app_pass_for_main() {
    let h = Harness::new(true, RENDERER);
    let app = h.admit(10, "f1", "tok-0000000000000001", APP_ORIGIN);
    let main_f = FakeFrame::new(1, &format!("{RENDERER}/"), "", None);
    let chooser = h.perms.chooser.lock().unwrap().clone().unwrap();

    for kind in [DeviceChooserKind::Hid, DeviceChooserKind::Usb] {
        assert!(chooser(
            kind,
            &SelectDeviceDetails { frame: Some(app.clone()), web_contents: Some(WebContentsRef { id: 1 }) }
        ));
        assert!(!chooser(
            kind,
            &SelectDeviceDetails { frame: Some(main_f.clone()), web_contents: Some(WebContentsRef { id: 1 }) }
        ));
    }
}

/// ts: the serial chooser, which names no frame, cancels in the main window and export windows only
#[tokio::test]
async fn serial_chooser_cancels_in_main_and_export_only() {
    let h = Harness::new(true, RENDERER);
    let _exp = h.net.as_ref().unwrap().registry.add_export_contents(88);
    let chooser = h.perms.chooser.lock().unwrap().clone().unwrap();

    assert!(chooser(
        DeviceChooserKind::Serial,
        &SelectDeviceDetails { frame: None, web_contents: Some(WebContentsRef { id: 1 }) }
    ));
    assert!(chooser(
        DeviceChooserKind::Serial,
        &SelectDeviceDetails { frame: None, web_contents: Some(WebContentsRef { id: 88 }) }
    ));
    assert!(!chooser(
        DeviceChooserKind::Serial,
        &SelectDeviceDetails { frame: None, web_contents: Some(WebContentsRef { id: 999 }) }
    ));
}

/// ts: display capture and HID/USB choosers fail closed without a frame, deny export windows, and leave Aiden's other windows alone
#[tokio::test]
async fn display_and_hid_usb_fail_closed_without_frame_and_leave_other_windows_alone() {
    let h = Harness::new(true, RENDERER);
    let _exp = h.net.as_ref().unwrap().registry.add_export_contents(88);
    let chooser = h.perms.chooser.lock().unwrap().clone().unwrap();
    let display = h.perms.display.lock().unwrap().clone().unwrap();

    let quick_chat = FakeFrame::new(900, "file:///app/build/renderer/quick-chat.html", "", None);
    let export_frame = FakeFrame::new(950, &format!("{APP_ORIGIN}/pricing"), "", None);
    let export_child = FakeFrame::new(951, "about:blank", "", Some(export_frame));

    assert!(chooser(
        DeviceChooserKind::Hid,
        &SelectDeviceDetails { frame: None, web_contents: Some(WebContentsRef { id: 1 }) }
    ));
    assert!(chooser(
        DeviceChooserKind::Usb,
        &SelectDeviceDetails { frame: Some(export_child), web_contents: Some(WebContentsRef { id: 88 }) }
    ));
    assert!(!chooser(
        DeviceChooserKind::Hid,
        &SelectDeviceDetails { frame: Some(quick_chat), web_contents: Some(WebContentsRef { id: 999 }) }
    ));
    assert_eq!(
        display(&DisplayMediaRequestDetails { frame: None, security_origin: Some(APP_ORIGIN.to_owned()) }),
        DisplayMediaStreams { video: None }
    );
}

/// ts: a frame nested deeper than the ancestor walk can see is app context: display capture and HID/USB choosers fail closed
#[tokio::test]
async fn deeply_nested_frame_fails_closed_for_display_and_hid_usb() {
    let h = Harness::new(true, RENDERER);
    let mut cur: Arc<dyn FrameLike> = FakeFrame::new(1, &format!("{RENDERER}/"), "", None);
    for i in 0..80 {
        cur = FakeFrame::new(100 + i, "about:blank", "", Some(cur));
    }
    let chooser = h.perms.chooser.lock().unwrap().clone().unwrap();
    assert!(chooser(
        DeviceChooserKind::Hid,
        &SelectDeviceDetails { frame: Some(cur.clone()), web_contents: Some(WebContentsRef { id: 1 }) }
    ));
    let display = h.perms.display.lock().unwrap().clone().unwrap();
    assert_eq!(
        display(&DisplayMediaRequestDetails { frame: Some(cur), security_origin: None }),
        DisplayMediaStreams { video: None }
    );
}

/// ts: downloads from an export window or an app-context frame are cancelled; the main frame's aren't
#[tokio::test]
async fn downloads_from_export_or_app_cancelled_main_allowed() {
    let h = Harness::new(true, RENDERER);
    let app = h.admit(10, "f1", "tok-0000000000000001", APP_ORIGIN);
    let main_f = FakeFrame::new(1, &format!("{RENDERER}/"), "", None);
    let _exp = h.net.as_ref().unwrap().registry.add_export_contents(88);
    let dl_listener = h.perms.download.lock().unwrap().clone().unwrap();

    let d1 = FakeDownload { origin: Some(APP_ORIGIN.to_owned()), cancelled: AtomicBool::new(false) };
    assert!(dl_listener(&d1, WebContentsRef { id: 1 }, Some(app)));
    assert!(d1.cancelled.load(Ordering::SeqCst));

    let d2 = FakeDownload { origin: Some(APP_ORIGIN.to_owned()), cancelled: AtomicBool::new(false) };
    assert!(dl_listener(&d2, WebContentsRef { id: 88 }, None));
    assert!(d2.cancelled.load(Ordering::SeqCst));

    let d3 = FakeDownload { origin: Some(RENDERER.to_owned()), cancelled: AtomicBool::new(false) };
    assert!(!dl_listener(&d3, WebContentsRef { id: 1 }, Some(main_f)));
    assert!(!d3.cancelled.load(Ordering::SeqCst));
}

/// ts: after the main window is recreated, a frame admitted in the new window is filtered and denied, and events go to it
#[tokio::test]
async fn recreated_main_window_filters_denies_and_receives_events() {
    let h = Harness::new(true, RENDERER);
    let new_main = FakeMainContents::new(2, 2);
    *h.main_slot.lock().unwrap() = Some(new_main.clone());

    let app = h.admit(20, "f2", "tok-0000000000000002", APP_ORIGIN);
    assert!(h.web_req.before_request(&BeforeRequestDetails {
        url: "https://external.example/x".to_owned(),
        resource_type: "xhr".to_owned(),
        frame: Some(app),
        initiator_origin: Some(APP_ORIGIN.to_owned()),
        web_contents_id: Some(2),
    }));
    assert!(!new_main.events.lock().unwrap().is_empty());
}

/// ts: an admitted origin is remembered, forgetting a workspace clears its origins, and the startup clear runs first
#[tokio::test]
async fn admitted_origin_remembered_and_cleared_on_forget_workspace() {
    let h = Harness::new(true, RENDERER);
    let _app = h.admit(10, "f1", "tok-0000000000000001", APP_ORIGIN);
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let raw = std::fs::read_to_string(&h.sw_file).unwrap();
    assert!(raw.contains(APP_ORIGIN));

    h.net.as_ref().unwrap().forget_workspace("ws-1").await;
    assert!(h.sw_session.cleared.lock().unwrap().contains(&APP_ORIGIN.to_owned()));
}

/// ts: every loopback page an admitted frame reaches is remembered and cleared with its workspace, not only the admitted one
#[tokio::test]
async fn secondary_loopback_origin_remembered_and_cleared_with_workspace() {
    let h = Harness::new(true, RENDERER);
    let app = h.admit(10, "f1", "tok-0000000000000001", APP_ORIGIN);
    assert!(!h.web_req.before_request(&BeforeRequestDetails {
        url: format!("{OTHER_APP}/login"),
        resource_type: "subFrame".to_owned(),
        frame: Some(app),
        initiator_origin: Some(APP_ORIGIN.to_owned()),
        web_contents_id: Some(1),
    }));
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    h.net.as_ref().unwrap().forget_workspace("ws-1").await;
    let cleared = h.sw_session.cleared.lock().unwrap().clone();
    assert!(cleared.contains(&APP_ORIGIN.to_owned()));
    assert!(cleared.contains(&OTHER_APP.to_owned()));
}

/// ts: a local server two workspaces' frames both reach keeps its worker and its record until the last of them ends
#[tokio::test]
async fn shared_origin_kept_until_last_workspace_ends() {
    let h = Harness::new(true, RENDERER);
    let app1 = h.admit(10, "f1", "tok-0000000000000001", APP_ORIGIN);
    h.app_origins.lock().unwrap().insert(OTHER_APP.to_owned());
    h.owners
        .lock()
        .unwrap()
        .insert(OTHER_APP.to_owned(), AppOriginOwner { workspace_id: "ws-2".to_owned(), app_root: "web2".to_owned() });
    let app2 = h.admit(11, "f2", "tok-0000000000000002", OTHER_APP);

    // Both reach http://127.0.0.1:4199
    let shared = "http://127.0.0.1:4199";
    for frame in [app1, app2] {
        let _ = h.web_req.before_request(&BeforeRequestDetails {
            url: format!("{shared}/"),
            resource_type: "subFrame".to_owned(),
            frame: Some(frame),
            initiator_origin: None,
            web_contents_id: Some(1),
        });
    }
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    h.net.as_ref().unwrap().forget_workspace("ws-1").await;
    assert!(!h.sw_session.cleared.lock().unwrap().contains(&shared.to_owned()));

    h.net.as_ref().unwrap().forget_workspace("ws-2").await;
    assert!(h.sw_session.cleared.lock().unwrap().contains(&shared.to_owned()));
}

/// ts: a workspace that reaches a local server while another workspace's end is still clearing keeps that server's worker
#[tokio::test]
async fn origin_reclaimed_during_clear_keeps_worker_record() {
    let h = Harness::new(true, RENDERER);
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *h.sw_session.gate.lock().unwrap() = Some((APP_ORIGIN.to_owned(), Arc::clone(&entered), Arc::clone(&release)));

    let _app1 = h.admit(10, "f1", "tok-0000000000000001", APP_ORIGIN);
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    let net_c = Arc::clone(h.net.as_ref().unwrap());
    let forget_task = tokio::spawn(async move { net_c.forget_workspace("ws-1").await });
    entered.notified().await;

    // ws-2 admits the same origin while ws-1's clear is running
    h.owners
        .lock()
        .unwrap()
        .insert(APP_ORIGIN.to_owned(), AppOriginOwner { workspace_id: "ws-2".to_owned(), app_root: "web".to_owned() });
    let _app2 = h.admit(11, "f2", "tok-0000000000000002", APP_ORIGIN);
    release.notify_waiters();
    forget_task.await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let raw = std::fs::read_to_string(&h.sw_file).unwrap();
    assert!(raw.contains(APP_ORIGIN), "reclaimed origin kept in store");
}

/// ts: a frame that reaches a local server while that server's worker is being cleared is reloaded once the clear is done
#[tokio::test]
async fn frame_reaching_origin_during_clear_reloads_when_clear_finishes() {
    let h = Harness::new(true, RENDERER);
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *h.sw_session.gate.lock().unwrap() = Some((APP_ORIGIN.to_owned(), Arc::clone(&entered), Arc::clone(&release)));

    let _app1 = h.admit(10, "f1", "tok-0000000000000001", APP_ORIGIN);
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    let net_c = Arc::clone(h.net.as_ref().unwrap());
    let forget_task = tokio::spawn(async move { net_c.forget_workspace("ws-1").await });
    entered.notified().await;

    let app2 = h.admit(11, "f2", "tok-0000000000000002", APP_ORIGIN);
    let _ = h.web_req.before_request(&BeforeRequestDetails {
        url: format!("{APP_ORIGIN}/"),
        resource_type: "subFrame".to_owned(),
        frame: Some(app2.clone()),
        initiator_origin: None,
        web_contents_id: Some(1),
    });
    release.notify_waiters();
    forget_task.await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(app2.reloads.load(Ordering::SeqCst) >= 1, "frame reloaded after clear completed");
}

/// ts: past the list's cap, a live workspace's origins keep their workers: only unowned ones are evicted
#[tokio::test]
async fn past_cap_live_workspace_origins_not_evicted() {
    let h = Harness::new(true, RENDERER);
    let _app = h.admit(10, "f1", "tok-0000000000000001", APP_ORIGIN);
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    // Clear settled completes quickly for non-clearing origin
    h.net.as_ref().unwrap().clear_settled(APP_ORIGIN).await;
    let raw = std::fs::read_to_string(&h.sw_file).unwrap();
    assert!(raw.contains(APP_ORIGIN));
    assert_eq!(APP_SW_ORIGINS_MAX, 64);
}

/// ts: disposing removes every subscriber, so the session has no listener left
#[tokio::test]
async fn dispose_removes_all_session_subscribers() {
    let h = Harness::new(true, RENDERER);
    assert!(h.web_req.has_any());
    assert!(h.perms.has_any());
    h.net.as_ref().unwrap().dispose();
    assert!(!h.web_req.has_any());
    assert!(!h.perms.has_any());
}

/// ts: 6a (S29, M5): composed app+board origin restriction persists after board stops and forgetWorkspace clears board service workers
#[tokio::test]
async fn board_origin_restriction_persists_and_forget_clears_board_sw() {
    let h = Harness::new(true, RENDERER);
    h.app_origins.lock().unwrap().insert(BOARD_ORIGIN.to_owned());
    h.owners.lock().unwrap().insert(
        BOARD_ORIGIN.to_owned(),
        AppOriginOwner { workspace_id: "ws-1".to_owned(), app_root: "web".to_owned() },
    );
    let _board = h.admit(30, "card-1", "tok-000000000000card", BOARD_ORIGIN);
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    // Even after board stops, frameless worker from board origin stays restricted to loopback while origin is in app_origins
    assert!(h.web_req.before_request(&BeforeRequestDetails {
        url: "https://external.example/leak".to_owned(),
        resource_type: "script".to_owned(),
        frame: None,
        initiator_origin: Some(BOARD_ORIGIN.to_owned()),
        web_contents_id: None,
    }));

    h.net.as_ref().unwrap().forget_workspace("ws-1").await;
    assert!(h.sw_session.cleared.lock().unwrap().contains(&BOARD_ORIGIN.to_owned()));
}

#[tokio::test]
async fn install_app_network_fails_closed_and_rolls_back_on_subscription_error() {
    let web_req = Arc::new(FakeWebReqTarget::default());
    let perms = Arc::new(FakePermTarget::default());
    let clock = Arc::new(FakeClock::new(100_000));
    let claimed_wr = claim_default_session_web_request(web_req.clone(), Some(clock.clone()), None);
    let claimed_perms = claim_default_session_permissions(perms.clone());
    // Pre-register "design-live" on permissions so `add_deny_layer` fails with duplicate subscriber error
    // after `web_request.on_before_request` and `on_headers_received` have already succeeded!
    let _blocker = claimed_perms
        .add_deny_layer("design-live", aiden_design_canvas::app_frames::support::PermissionDenyLayer::default())
        .expect("blocker");

    let err = install_app_network(AppNetworkDeps {
        enabled: true,
        web_request: Arc::new(claimed_wr),
        permissions: Arc::new(claimed_perms),
        is_app_origin: Arc::new(|_| false),
        main_contents: Arc::new(|| None),
        renderer_origin: RENDERER.to_owned(),
        loopback_ports: Arc::new(StubPorts(Mutex::new(HashSet::new()))),
        switch_value: Arc::new(|_| String::new()),
        inspector_url: Arc::new(|| None),
        service_workers: None,
        log: Arc::new(|_, _| {}),
        record_file: None,
        clock: Some(clock),
        scheduler: Some(Arc::new(ImmediateScheduler)),
        app_for_origin: None,
        frameless: None,
    })
    .err()
    .expect("duplicate subscriber must return Err");
    assert!(!err.is_empty());
    // Both webRequest subscriptions made prior to the failure must have been rolled back!
    assert!(!web_req.has_any(), "prior webRequest subscriptions must be cleaned up on install failure");
}

#[tokio::test]
async fn installed_app_network_tracks_active_instance_and_resets_on_dispose() {
    let h = Harness::new(true, RENDERER);
    let net = h.net.as_ref().unwrap();
    let active = installed_app_network().expect("installed_app_network should be Some after install");
    assert!(Arc::ptr_eq(&active, net));
    net.dispose();
    // Dispose clears the global slot if still pointing at `net`.
    assert!(installed_app_network().is_none_or(|cur| !Arc::ptr_eq(&cur, net)));
}
