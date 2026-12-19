//! Design subscribers on the default session's webRequest and permissions dispatchers
//! (`main/services/design-canvas/app-frames/app-network-main.ts`).

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, RwLock};

use aiden_core::{Clock, SystemClock};
use aiden_design_core::app_frame_events::{DESIGN_APP_FRAME_CHANNEL, DesignAppFrameEvent};
use aiden_json::Value;
use url::Url;

use crate::app_frames::app_frame_ref::{FrameLike, MainFrameOwner, app_frame_ref, main_frame_id_of};
use crate::app_frames::app_frame_registry::{AppFrameRegistry, AppFrameRegistryOptions};
use crate::app_frames::app_network_policy::{
    AppCancelCache, AppContextKind, AppDecisionContext, AppFrameRef, AppPolicyContext, AppRequest, AppResponseKind,
    AppVerdict, FramelessAllowRule, app_response_headers, decide_app_request, is_loopback_http_origin,
    url_origin_non_opaque,
};
use crate::app_frames::app_sw_origins::{AppServiceWorkerOrigins, KeepOriginFn};
use crate::app_frames::running_app_origin::AppOriginOwner;
use crate::app_frames::support::{
    DefaultSessionPermissions, DefaultSessionWebRequest, DeviceChooserKind, PermissionDenyLayer, TimerScheduler,
    Unsubscribe,
};

const SUBSCRIBER: &str = "design-live";
const FLOOR_PORTS: [u16; 2] = [9222, 9229];
const LOG_EVERY_MS: i64 = 60_000;
const MAX_FRAME_WALK: usize = 64;

/// Platform-specific audited frameless allowlist (D4).
pub fn frameless_allowlist_for_platform(platform: &str) -> Vec<FramelessAllowRule> {
    if platform == "linux" {
        return vec![
            FramelessAllowRule::HttpsHostSuffix {
                https_host_suffix: ".gvt1.com".to_owned(),
                path_prefix: "/edgedl/chrome/dict/".to_owned(),
            },
            FramelessAllowRule::Prefix("https://dl.google.com/edgedl/chrome/dict/".to_owned()),
        ];
    }
    Vec::new()
}

/// Default frameless allowlist for the current build target OS.
pub fn app_frameless_allowlist() -> Vec<FramelessAllowRule> {
    frameless_allowlist_for_platform(if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "windows") {
        "win32"
    } else {
        "other"
    })
}

/// Main window's WebContents view required by [`install_app_network`].
pub trait MainContentsLike: MainFrameOwner + Send + Sync {
    /// WebContents id.
    fn id(&self) -> i64;
    /// Frames currently in the main frame's subtree (for pruning and reloading).
    fn frames_in_subtree(&self) -> Result<Vec<Arc<dyn FrameLike>>, String>;
    /// Send a channel IPC event to the renderer.
    fn send_app_frame_event(&self, channel: &str, event: DesignAppFrameEvent) -> Result<(), String>;
    /// Whether the WebContents has been destroyed.
    fn is_destroyed(&self) -> bool {
        false
    }
}

/// Live registry of Aiden's own loopback service ports.
pub trait LoopbackPortsProvider: Send + Sync {
    /// Current snapshot of Aiden's registered loopback ports.
    fn snapshot(&self) -> HashSet<u16>;
    /// Optional monotonic version counter to avoid recomputing the port set.
    fn version(&self) -> Option<u64> {
        None
    }
}

/// Structured logger callback `(event, fields)`.
pub type AppNetworkLogFn = Arc<dyn Fn(&str, Value) + Send + Sync>;
/// Owner lookup for an origin `(origin) -> Option<AppOriginOwner>`.
pub type AppForOriginFn = Arc<dyn Fn(&str) -> Option<AppOriginOwner> + Send + Sync>;
type PortCacheSlot = Arc<Mutex<Option<(String, HashSet<u16>)>>>;
type RememberPageFn = Arc<dyn Fn(String, Option<String>, Option<i64>) + Send + Sync>;

/// Dependencies for [`install_app_network`].
pub struct AppNetworkDeps {
    /// Whether live app frames are enabled (`AIDEN_DESIGN_LIVE`).
    pub enabled: bool,
    /// Default-session `webRequest` dispatcher.
    pub web_request: Arc<dyn DefaultSessionWebRequest>,
    /// Default-session permissions dispatcher.
    pub permissions: Arc<dyn DefaultSessionPermissions>,
    /// Whether `origin` is a running or session-restricted app/board origin.
    pub is_app_origin: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// Live getter for the current main window's WebContents (never captured permanently).
    pub main_contents: Arc<dyn Fn() -> Option<Arc<dyn MainContentsLike>> + Send + Sync>,
    /// Renderer's own origin (`"file://"` or dev origin).
    pub renderer_origin: String,
    /// Aiden's own loopback service ports.
    pub loopback_ports: Arc<dyn LoopbackPortsProvider>,
    /// Command-line switch getter (`remote-debugging-port`).
    pub switch_value: Arc<dyn Fn(&str) -> String + Send + Sync>,
    /// Node/V8 inspector URL getter.
    pub inspector_url: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    /// Optional device-local service worker origins store (S76).
    pub service_workers: Option<Arc<dyn AppServiceWorkerOrigins>>,
    /// Structured logger.
    pub log: AppNetworkLogFn,
    /// Optional JSONL recorder file (non-packaged test builds only).
    pub record_file: Option<PathBuf>,
    /// Clock seam.
    pub clock: Option<Arc<dyn Clock>>,
    /// Timer scheduler seam for blocked-event coalescing.
    pub scheduler: Option<Arc<dyn TimerScheduler>>,
    /// Owner lookup so forgetting a workspace clears only its origins (S76).
    pub app_for_origin: Option<AppForOriginFn>,
    /// Optional frameless allowlist override.
    pub frameless: Option<Vec<FramelessAllowRule>>,
}

static INSTALLED_APP_NETWORK: LazyLock<RwLock<Option<Arc<AppNetwork>>>> = LazyLock::new(|| RwLock::new(None));

/// The currently installed [`AppNetwork`], or `None` when live apps are disabled, before install, or after dispose.
pub fn installed_app_network() -> Option<Arc<AppNetwork>> {
    match INSTALLED_APP_NETWORK.read() {
        Ok(g) => g.clone(),
        Err(p) => p.into_inner().clone(),
    }
}

/// Active network/permissions installation handle returned by [`install_app_network`].
pub struct AppNetwork {
    /// Admitted frame registry.
    pub registry: AppFrameRegistry,
    own_ports_fn: Arc<dyn Fn() -> HashSet<u16> + Send + Sync>,
    workspace_origins: Arc<Mutex<HashMap<String, HashSet<String>>>>,
    service_workers: Option<Arc<dyn AppServiceWorkerOrigins>>,
    removals: Mutex<Vec<Unsubscribe>>,
}

impl AppNetwork {
    /// Aiden's own loopback ports (debug floor, switches, inspector, renderer, live services).
    pub fn own_ports(&self) -> HashSet<u16> {
        (self.own_ports_fn)()
    }

    /// Clear service workers of origins admitted for `workspace_id` that no other live workspace owns (S76).
    pub async fn forget_workspace(&self, workspace_id: &str) {
        let ending: Vec<String> = {
            let mut map = match self.workspace_origins.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let removed = map.remove(workspace_id).unwrap_or_default();
            removed.into_iter().filter(|origin| !map.values().any(|set| set.contains(origin))).collect()
        };
        if ending.is_empty() {
            return;
        }
        let Some(ref sw) = self.service_workers else {
            return;
        };
        let ws_origins = Arc::clone(&self.workspace_origins);
        let owned: KeepOriginFn = Arc::new(move |origin: &str| {
            let map = match ws_origins.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            map.values().any(|set| set.contains(origin))
        });
        drop(sw.clear(Some(ending), Some(owned)).await);
    }

    /// Resolve once no service-worker clear of `origin` is queued or running (S76).
    pub async fn clear_settled(&self, origin: &str) {
        if let Some(ref sw) = self.service_workers
            && let Some(fut) = sw.when_cleared(origin)
        {
            let _ = fut.await;
        }
    }

    /// Remove every subscriber installed on the default session.
    pub fn dispose(&self) {
        let removals: Vec<Unsubscribe> = {
            let mut guard = match self.removals.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            std::mem::take(&mut *guard)
        };
        for remove in removals {
            remove();
        }
        let mut slot = match INSTALLED_APP_NETWORK.write() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if slot.as_ref().is_some_and(|cur| std::ptr::eq(Arc::as_ptr(cur), self)) {
            *slot = None;
        }
    }
}

struct RollbackRemovals(Vec<Unsubscribe>);

impl RollbackRemovals {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn push(&mut self, unsub: Unsubscribe) {
        self.0.push(unsub);
    }

    fn take(mut self) -> Vec<Unsubscribe> {
        std::mem::take(&mut self.0)
    }
}

impl Drop for RollbackRemovals {
    fn drop(&mut self) {
        for remove in self.0.drain(..) {
            remove();
        }
    }
}

fn parse_port(value: &str) -> Option<u16> {
    if value.is_empty() {
        return None;
    }
    let port: u16 = value.parse().ok()?;
    (port > 0).then_some(port)
}

fn inspector_port(url: Option<&str>) -> Option<u16> {
    let parsed = Url::parse(url?).ok()?;
    parsed.port().filter(|&p| p > 0)
}

fn append_record(record_file: Option<&PathBuf>, line: &Value) {
    let Some(path) = record_file else {
        return;
    };
    if let Ok(text) = serde_json::to_string(line)
        && let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path)
    {
        drop(writeln!(file, "{text}"));
    }
}

struct LivePolicyContext {
    registry: AppFrameRegistry,
    is_app_origin: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    renderer_origin: String,
    own_ports: Arc<dyn Fn() -> HashSet<u16> + Send + Sync>,
    frameless: Vec<FramelessAllowRule>,
    cache: AppCancelCache,
}

impl AppPolicyContext for LivePolicyContext {
    fn app_context(
        &self,
        frame: Option<&dyn AppFrameRef>,
        in_main_window: bool,
    ) -> Result<Option<AppContextKind>, String> {
        Ok(self.registry.app_context(frame, in_main_window))
    }

    fn is_app_origin(&self, origin: &str) -> bool {
        (self.is_app_origin)(origin)
    }

    fn is_export_contents(&self, web_contents_id: i64) -> bool {
        self.registry.is_export_contents(web_contents_id)
    }

    fn renderer_origin(&self) -> &str {
        &self.renderer_origin
    }

    fn own_ports(&self) -> HashSet<u16> {
        (self.own_ports)()
    }

    fn frameless(&self) -> &[FramelessAllowRule] {
        &self.frameless
    }

    fn cache(&self) -> Option<&AppCancelCache> {
        Some(&self.cache)
    }
}

/// Install the design-live subscribers on the default session dispatchers (D3–D8, S76).
///
/// With `deps.enabled == false`, clears remembered app service workers and returns `Ok(None)`
/// without subscribing anything. If any subscriber registration fails, rolls back every
/// previously registered subscriber and returns `Err`.
pub fn install_app_network(deps: AppNetworkDeps) -> Result<Option<Arc<AppNetwork>>, String> {
    // S76: startup clear runs flag on or off, queued before any admission's `remember`.
    if let Some(ref sw) = deps.service_workers {
        let fut = sw.clear(None, None);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                drop(fut.await);
            });
        }
    }
    if !deps.enabled {
        return Ok(None);
    }

    let clock = deps.clock.unwrap_or_else(|| Arc::new(SystemClock::new()));
    let record_file = deps.record_file;

    // ---- Aiden's own ports (D5) ----
    let mut fixed_ports: HashSet<u16> = FLOOR_PORTS.into_iter().collect();
    if let Some(port) = parse_port(&(deps.switch_value)("remote-debugging-port")) {
        fixed_ports.insert(port);
    }
    if let Some(port) = inspector_port((deps.inspector_url)().as_deref()) {
        fixed_ports.insert(port);
    }
    if let Ok(renderer) = Url::parse(&deps.renderer_origin)
        && renderer.scheme() == "http"
        && let Some(port) = renderer.port()
        && port > 0
    {
        fixed_ports.insert(port);
    }

    let port_cache: PortCacheSlot = Arc::new(Mutex::new(None));
    let loopback_ports = Arc::clone(&deps.loopback_ports);
    let record_for_ports = record_file.clone();
    let own_ports_fn: Arc<dyn Fn() -> HashSet<u16> + Send + Sync> = Arc::new(move || {
        let live = loopback_ports.snapshot();
        let key = match loopback_ports.version() {
            Some(v) => v.to_string(),
            None => {
                let mut sorted: Vec<u16> = live.iter().copied().collect();
                sorted.sort_unstable();
                sorted.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")
            }
        };
        let mut cache = match port_cache.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if let Some((cached_key, cached_ports)) = cache.as_ref()
            && cached_key == &key
        {
            return cached_ports.clone();
        }
        let mut ports = fixed_ports.clone();
        ports.extend(live);
        let port_list: Vec<u16> = ports.iter().copied().collect();
        append_record(record_for_ports.as_ref(), &aiden_json::json!({ "event": "own-ports", "ports": port_list }));
        *cache = Some((key, ports.clone()));
        ports
    });

    // ---- Registry ----
    let main_for_live = Arc::clone(&deps.main_contents);
    let registry = AppFrameRegistry::new(AppFrameRegistryOptions {
        live_ids: Arc::new(move || {
            let contents = (main_for_live)()?;
            let frames = contents.frames_in_subtree().ok()?;
            Some(frames.iter().filter_map(|f| f.frame_tree_node_id().ok()).collect())
        }),
        renderer_origin: Some(deps.renderer_origin.clone()),
        cap: None,
        clock: Some(Arc::clone(&clock)),
        scheduler: deps.scheduler,
    });

    let workspace_origins: Arc<Mutex<HashMap<String, HashSet<String>>>> = Arc::new(Mutex::new(HashMap::new()));
    let mut removals = RollbackRemovals::new();

    // Forward registry events to current main window.
    let main_for_events = Arc::clone(&deps.main_contents);
    removals.push(registry.on_event(Arc::new(move |event| {
        if let Some(contents) = (main_for_events)()
            && !contents.is_destroyed()
        {
            drop(contents.send_app_frame_event(DESIGN_APP_FRAME_CHANNEL, event));
        }
    })));

    // Reload a registered app frame still in the main window.
    let registry_for_reload = registry.clone();
    let main_for_reload = Arc::clone(&deps.main_contents);
    let reload_frame: Arc<dyn Fn(i64) + Send + Sync> = Arc::new(move |frame_tree_node_id| {
        if !registry_for_reload.is_app_frame(frame_tree_node_id) {
            return;
        }
        let Some(contents) = (main_for_reload)() else {
            return;
        };
        if contents.is_destroyed() {
            return;
        }
        if let Ok(frames) = contents.frames_in_subtree()
            && let Some(entry) = frames.into_iter().find(|f| f.frame_tree_node_id().ok() == Some(frame_tree_node_id))
        {
            let _ = entry.reload();
        }
    });

    // Remember a page's origin for S76 service-worker tracking.
    let ws_origins_for_remember = Arc::clone(&workspace_origins);
    let app_for_origin = deps.app_for_origin.clone();
    let sw_for_remember = deps.service_workers.clone();
    let reload_for_remember = Arc::clone(&reload_frame);
    let remember_page: RememberPageFn = Arc::new(move |origin, via, reload| {
        if let Some(via_origin) = via
            && let Some(ref lookup) = app_for_origin
            && let Some(owner) = lookup(&via_origin)
        {
            let mut map = match ws_origins_for_remember.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            map.entry(owner.workspace_id).or_default().insert(origin.clone());
        }
        if let Some(ref sw) = sw_for_remember {
            if let Some(clearing) = sw.when_cleared(&origin)
                && let Some(frame_id) = reload
                && let Ok(handle) = tokio::runtime::Handle::try_current()
            {
                let reloader = Arc::clone(&reload_for_remember);
                handle.spawn(async move {
                    if clearing.await {
                        reloader(frame_id);
                    }
                });
            }
            let ws_owned = Arc::clone(&ws_origins_for_remember);
            let owned: KeepOriginFn = Arc::new(move |o: &str| {
                let map = match ws_owned.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                map.values().any(|set| set.contains(o))
            });
            let fut = sw.remember(origin, Some(owned));
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    drop(fut.await);
                });
            }
        }
    });

    let remember_on_admit = Arc::clone(&remember_page);
    removals.push(registry.on_admit(Arc::new(move |origin, frame_tree_node_id| {
        remember_on_admit(origin.clone(), Some(origin), Some(frame_tree_node_id));
    })));

    let policy = Arc::new(LivePolicyContext {
        registry: registry.clone(),
        is_app_origin: Arc::clone(&deps.is_app_origin),
        renderer_origin: deps.renderer_origin.clone(),
        own_ports: Arc::clone(&own_ports_fn),
        frameless: deps.frameless.unwrap_or_else(app_frameless_allowlist),
        cache: AppCancelCache::new(Arc::clone(&clock), 1000, 4096),
    });

    let frameless_logged: Arc<Mutex<HashMap<String, i64>>> = Arc::new(Mutex::new(HashMap::new()));
    let clock_for_log = Arc::clone(&clock);
    let log_fn = Arc::clone(&deps.log);
    let log_frameless: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |host| {
        let at = clock_for_log.now_ms();
        let should_log = {
            let mut map = match frameless_logged.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let skip = map.get(host).is_some_and(|last| at - *last < LOG_EVERY_MS);
            if !skip {
                map.insert(host.to_owned(), at);
            }
            !skip
        };
        if should_log {
            log_fn("design-live frameless-cancel", aiden_json::json!({ "host": host }));
        }
    });

    // ---- webRequest.onBeforeRequest ----
    {
        let main_contents = Arc::clone(&deps.main_contents);
        let reg = registry.clone();
        let pol = Arc::clone(&policy);
        let rec = record_file.clone();
        let renderer_origin = deps.renderer_origin.clone();
        let is_app_origin = Arc::clone(&deps.is_app_origin);
        let rem_page = Arc::clone(&remember_page);
        let log_fl = Arc::clone(&log_frameless);
        let unsub = deps.web_request.on_before_request(
            SUBSCRIBER,
            Arc::new(move |details| {
                if let Some(wc_id) = details.web_contents_id {
                    reg.note_export_request(wc_id);
                }
                let contents = (main_contents)();
                let in_main_window = contents.as_ref().is_some_and(|c| details.web_contents_id == Some(c.id()));
                let main_id = if in_main_window {
                    main_frame_id_of(contents.as_deref().map(|c| c as &dyn MainFrameOwner))
                } else {
                    None
                };
                let frame_ref: Option<Arc<dyn AppFrameRef>> =
                    details.frame.as_ref().map(|f| app_frame_ref(Arc::clone(f), main_id) as Arc<dyn AppFrameRef>);
                let decision = decide_app_request(
                    &AppRequest {
                        url: details.url.clone(),
                        frame: frame_ref.clone(),
                        initiator_origin: details.initiator_origin.clone(),
                        web_contents_id: details.web_contents_id,
                        in_main_window,
                    },
                    pol.as_ref(),
                );
                if let Some(ctx) = decision.context {
                    let scheme = Url::parse(&details.url)
                        .map(|u| u.scheme().to_owned())
                        .unwrap_or_else(|_| "unknown".to_owned());
                    let fid = frame_ref.as_deref().and_then(|f| f.frame_tree_node_id().ok());
                    append_record(
                        rec.as_ref(),
                        &aiden_json::json!({
                            "event": "request",
                            "resourceType": details.resource_type,
                            "frameTreeNodeId": fid,
                            "initiatorOrigin": details.initiator_origin,
                            "context": ctx.as_str(),
                            "scheme": scheme,
                            "target": decision.target,
                            "verdict": decision.verdict.as_str(),
                        }),
                    );
                }
                if decision.verdict != AppVerdict::Cancel {
                    let is_page = details.resource_type == "mainFrame" || details.resource_type == "subFrame";
                    let page_origin = if is_page
                        && decision.context.is_some_and(|c| {
                            !matches!(c, AppDecisionContext::FramelessApp | AppDecisionContext::FramelessUnknown)
                        }) {
                        url_origin_non_opaque(&details.url)
                    } else {
                        None
                    };
                    if let Some(origin) = page_origin
                        && origin != renderer_origin
                        && is_loopback_http_origin(&origin)
                    {
                        let via = reg
                            .admitted_origin(frame_ref.as_deref())
                            .or_else(|| is_app_origin(&origin).then(|| origin.clone()));
                        let reload = reg.registered_ancestor(frame_ref.as_deref());
                        rem_page(origin, via, reload);
                    }
                    return Ok(false);
                }
                if decision.context == Some(AppDecisionContext::Registered) {
                    reg.report_blocked(frame_ref.as_deref(), &decision.target);
                }
                if decision.context == Some(AppDecisionContext::FramelessUnknown) {
                    log_fl(&decision.target);
                }
                Ok(true)
            }),
        )?;
        removals.push(unsub);
    }

    // ---- webRequest.onHeadersReceived ----
    {
        let main_contents = Arc::clone(&deps.main_contents);
        let reg = registry.clone();
        let renderer_origin = deps.renderer_origin.clone();
        let is_app_origin = Arc::clone(&deps.is_app_origin);
        let unsub = deps.web_request.on_headers_received(
            SUBSCRIBER,
            Arc::new(move |details, headers| {
                let contents = (main_contents)();
                let in_main_window = contents.as_ref().is_some_and(|c| details.web_contents_id == Some(c.id()));
                let main_id = if in_main_window {
                    main_frame_id_of(contents.as_deref().map(|c| c as &dyn MainFrameOwner))
                } else {
                    None
                };
                let frame_ref: Option<Arc<dyn AppFrameRef>> =
                    details.frame.as_ref().map(|f| app_frame_ref(Arc::clone(f), main_id) as Arc<dyn AppFrameRef>);
                let is_export = details.web_contents_id.is_some_and(|id| reg.is_export_contents(id));
                let mut in_app_ctx = is_export || reg.app_context(frame_ref.as_deref(), in_main_window).is_some();
                if !in_app_ctx
                    && frame_ref.is_none()
                    && let Some(ref initiator) = details.initiator_origin
                {
                    in_app_ctx = initiator != &renderer_origin
                        && (initiator == "null" || is_app_origin(initiator) || is_loopback_http_origin(initiator));
                }
                if !in_app_ctx {
                    return Ok(None);
                }
                let origin = url_origin_non_opaque(&details.url);
                let rewritten = app_response_headers(
                    headers,
                    AppResponseKind {
                        app_origin: origin.as_deref().is_some_and(|o| is_app_origin(o)),
                        resource_type: &details.resource_type,
                        export_main_frame: is_export && details.resource_type == "mainFrame",
                    },
                );
                Ok(Some(rewritten))
            }),
        )?;
        removals.push(unsub);
    }

    // ---- Permissions, downloads and choosers (D8) ----
    let renderer_origin_perm = deps.renderer_origin.clone();
    let own_url = Arc::new(move |url: Option<&str>| -> bool {
        let Some(url) = url else {
            return false;
        };
        if url.is_empty() {
            return false;
        }
        let lower = url.to_ascii_lowercase();
        let target = lower.strip_prefix("blob:").unwrap_or(&lower);
        let ro_lower = renderer_origin_perm.to_ascii_lowercase();
        target.starts_with("aiden-design:")
            || target.starts_with("aiden-genui:")
            || if ro_lower == "file://" {
                target.starts_with("file://")
            } else {
                target == ro_lower || target.starts_with(&format!("{ro_lower}/"))
            }
    });

    let renderer_origin_lb = deps.renderer_origin.clone();
    let loopback_not_renderer = Arc::new(move |origin: Option<&str>| -> bool {
        origin.is_some_and(|o| o != renderer_origin_lb && is_loopback_http_origin(o))
    });

    let main_for_perm = Arc::clone(&deps.main_contents);
    let is_main_contents = Arc::new(move |id: Option<i64>| -> bool {
        let (Some(id), Some(main)) = (id, (main_for_perm)()) else {
            return false;
        };
        id == main.id()
    });

    let is_app_for_perm = Arc::clone(&deps.is_app_origin);
    let app_origin_of = Arc::new(move |url: Option<&str>| -> bool {
        url.and_then(url_origin_non_opaque).is_some_and(|o| is_app_for_perm(&o))
    });

    let reg_for_fctx = registry.clone();
    let main_for_fctx = Arc::clone(&deps.main_contents);
    let is_main_for_fctx = Arc::clone(&is_main_contents);
    let frame_in_app_context = Arc::new(move |wc_id: Option<i64>, frame: Option<Arc<dyn FrameLike>>| -> bool {
        let Some(frame) = frame else {
            return false;
        };
        let in_main = is_main_for_fctx(wc_id);
        let main_id = if in_main {
            let main = (main_for_fctx)();
            main_frame_id_of(main.as_deref().map(|c| c as &dyn MainFrameOwner))
        } else {
            None
        };
        let fref = app_frame_ref(frame, main_id);
        reg_for_fctx.app_context(Some(fref.as_ref()), in_main).is_some()
    });

    let reg_for_fapp = registry.clone();
    let main_for_fapp = Arc::clone(&deps.main_contents);
    let app_orig_for_fapp = Arc::clone(&app_origin_of);
    let lb_for_fapp = Arc::clone(&loopback_not_renderer);
    let frame_is_app = Arc::new(move |frame: Arc<dyn FrameLike>| -> bool {
        let Ok(detached) = frame.detached() else {
            return true;
        };
        if detached {
            return true;
        }
        let mut top = Arc::clone(&frame);
        let mut current: Option<Arc<dyn FrameLike>> = Some(Arc::clone(&frame));
        for _ in 0..MAX_FRAME_WALK {
            let Some(node) = current else {
                break;
            };
            let Ok(url) = node.url() else {
                return true;
            };
            if app_orig_for_fapp(Some(&url)) || lb_for_fapp(url_origin_non_opaque(&url).as_deref()) {
                return true;
            }
            top = Arc::clone(&node);
            match node.parent() {
                Ok(next) => current = next,
                Err(_) => return true,
            }
        }
        if current.is_some() {
            return true;
        }
        let main = (main_for_fapp)();
        let Some(main_id) = main_frame_id_of(main.as_deref().map(|c| c as &dyn MainFrameOwner)) else {
            return false;
        };
        let Ok(top_id) = top.frame_tree_node_id() else {
            return true;
        };
        if top_id != main_id {
            return false;
        }
        let fref = app_frame_ref(frame, Some(main_id));
        reg_for_fapp.app_context(Some(fref.as_ref()), true).is_some()
    });

    // Add deny layer.
    {
        let reg1 = registry.clone();
        let is_main1 = Arc::clone(&is_main_contents);
        let own1 = Arc::clone(&own_url);
        let app_orig1 = Arc::clone(&app_origin_of);
        let lb1 = Arc::clone(&loopback_not_renderer);
        let is_app1 = Arc::clone(&deps.is_app_origin);

        let reg2 = registry.clone();
        let is_main2 = Arc::clone(&is_main_contents);
        let own2 = Arc::clone(&own_url);
        let app_orig2 = Arc::clone(&app_origin_of);

        let is_app3 = Arc::clone(&deps.is_app_origin);
        let lb3 = Arc::clone(&loopback_not_renderer);
        let own3 = Arc::clone(&own_url);
        let frame_app3 = Arc::clone(&frame_is_app);

        let is_app4 = Arc::clone(&deps.is_app_origin);
        let lb4 = Arc::clone(&loopback_not_renderer);

        let layer = PermissionDenyLayer {
            deny_check: Some(Arc::new(move |contents, _permission, requesting_origin, details| {
                if let Some(c) = contents {
                    if reg1.is_export_contents(c.id) {
                        return Ok(true);
                    }
                    if is_main1(Some(c.id))
                        && details.is_main_frame == Some(false)
                        && !own1(details.requesting_url.as_deref())
                    {
                        return Ok(true);
                    }
                }
                if app_orig1(details.requesting_url.as_deref()) || app_orig1(Some(requesting_origin)) {
                    return Ok(true);
                }
                if contents.is_none() {
                    let security = details.security_origin.as_deref().and_then(url_origin_non_opaque);
                    let req_url_orig = details.requesting_url.as_deref().and_then(url_origin_non_opaque);
                    let req_orig = url_origin_non_opaque(requesting_origin);
                    if lb1(security.as_deref()) || lb1(req_url_orig.as_deref()) || lb1(req_orig.as_deref()) {
                        return Ok(true);
                    }
                    if security.as_deref().is_some_and(|s| is_app1(s)) {
                        return Ok(true);
                    }
                }
                Ok(false)
            })),
            deny_request: Some(Arc::new(move |contents, _permission, details| {
                if reg2.is_export_contents(contents.id) {
                    return Ok(true);
                }
                if is_main2(Some(contents.id)) && !details.is_main_frame && !own2(Some(&details.requesting_url)) {
                    return Ok(true);
                }
                Ok(app_orig2(Some(&details.requesting_url)))
            })),
            deny_display: Some(Arc::new(move |request| {
                let security = request.security_origin.as_deref();
                let security_origin = security.and_then(url_origin_non_opaque);
                if security_origin.as_deref().is_some_and(|s| is_app3(s)) || lb3(security_origin.as_deref()) {
                    return Ok(true);
                }
                let Some(ref frame) = request.frame else {
                    return Ok(!own3(security));
                };
                Ok(frame_app3(Arc::clone(frame)))
            })),
            deny_device: Some(Arc::new(move |details| {
                let origin = url_origin_non_opaque(&details.origin);
                Ok(origin.as_deref().is_some_and(|o| is_app4(o)) || lb4(origin.as_deref()))
            })),
        };
        let unsub = deps.permissions.add_deny_layer(SUBSCRIBER, layer)?;
        removals.push(unsub);
    }

    // onWillDownload.
    {
        let reg = registry.clone();
        let is_app = Arc::clone(&deps.is_app_origin);
        let lb = Arc::clone(&loopback_not_renderer);
        let fctx = Arc::clone(&frame_in_app_context);
        let unsub = deps.permissions.on_will_download(
            SUBSCRIBER,
            Arc::new(move |item, contents, frame| {
                if reg.is_export_contents(contents.id) {
                    return Ok(true);
                }
                if frame.is_none() {
                    let initiator = match item.initiator_origin() {
                        Ok(raw) => raw.as_deref().and_then(url_origin_non_opaque),
                        Err(_) => return Ok(true),
                    };
                    return Ok(initiator.as_deref().is_some_and(|o| is_app(o)) || lb(initiator.as_deref()));
                }
                Ok(fctx(Some(contents.id), frame))
            }),
        )?;
        removals.push(unsub);
    }

    // onSelectDevice.
    {
        let reg = registry.clone();
        let is_main = Arc::clone(&is_main_contents);
        let fapp = Arc::clone(&frame_is_app);
        let unsub = deps.permissions.on_select_device(
            SUBSCRIBER,
            Arc::new(move |kind, details| {
                if kind == DeviceChooserKind::Serial {
                    let Some(contents) = details.web_contents else {
                        return Ok(true);
                    };
                    return Ok(is_main(Some(contents.id)) || reg.is_export_contents(contents.id));
                }
                let Some(ref frame) = details.frame else {
                    return Ok(true);
                };
                Ok(fapp(Arc::clone(frame)))
            }),
        )?;
        removals.push(unsub);
    }

    let initial_ports: Vec<u16> = (own_ports_fn)().into_iter().collect();
    append_record(record_file.as_ref(), &aiden_json::json!({ "event": "install", "ports": initial_ports }));
    let rec_admit = record_file;
    removals.push(registry.on_admit(Arc::new(move |origin, _| {
        append_record(rec_admit.as_ref(), &aiden_json::json!({ "event": "admitted", "origin": origin }));
    })));

    let network = Arc::new(AppNetwork {
        registry,
        own_ports_fn,
        workspace_origins,
        service_workers: deps.service_workers,
        removals: Mutex::new(removals.take()),
    });
    {
        let mut slot = match INSTALLED_APP_NETWORK.write() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        *slot = Some(Arc::clone(&network));
    }
    Ok(Some(network))
}
