//! Token sets per live app/component frame (`renderer/design/app-tokens.ts`, Phase 5a/5b).
//!
//! Combines `DESIGN.md`, root CSS variables (`tokens-read`), and an optional lazy frequency
//! `scan` per `(frame_id, page_key, scheme)`, caching sets and scans with LRU eviction and
//! supporting targeted `invalidate_design_system_reads(app_root)`.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_design_core::app_bridge_messages::{AppBridgeCommand, AppBridgeMessage};
use aiden_design_core::app_scan_messages::{AppScanReply, AppTokensReply};
use aiden_design_core::design_tokens::{AppCssVar, BuildTokenSetInput, ScanGroup, TokenSet, build_token_set};
use aiden_design_core::schema::{DesignColorScheme, DesignFrame, DesignFrameKind};

pub use crate::canvas_core::consistency_check::{DesignSystemReply, design_md_note, design_md_tokens_of};

use super::frame_probe::{FrameCommand, FrameEvent, FrameProbeRegistry, FrameReply, FrameRequestId, RequestResolution};

/// Timing bounds for live frame token reads (`APP_TOKENS_TIMING`).
pub struct AppTokensTiming;

impl AppTokensTiming {
    /// `tokens-read` timeout in ms (S228).
    pub const TOKENS_MS: u64 = 2000;
    /// `scan` timeout in ms (S223).
    pub const SCAN_MS: u64 = 3000;
    /// Re-read delay after an HMR event in ms.
    pub const HMR_DELAY_MS: u64 = 250;
}

/// Maximum entries retained in the token set and scan caches (`CACHE_MAX`).
const CACHE_MAX: usize = 64;

/// Active colour scheme for a token set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenScheme {
    /// Light mode.
    Light,
    /// Dark mode.
    Dark,
}

impl TokenScheme {
    /// Wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// Outbound `designCanvas:designSystem` request emitted by [`FrameTokenController`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameTokenDesignSystemRequest {
    /// Monotonic ticket identifying this `DESIGN.md` read.
    pub ticket: u64,
    /// Active chat id.
    pub chat_id: String,
    /// App root folder.
    pub app_root: String,
}

/// Ready token set snapshot for a live frame.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameTokenReady {
    /// Frame id.
    pub frame_id: String,
    /// Owning app root.
    pub app_root: String,
    /// Built token scales.
    pub set: TokenSet,
    /// Active colour scheme.
    pub scheme: TokenScheme,
    /// `DESIGN.md` reply used to build the set.
    pub design_md: DesignSystemReply,
    /// Root CSS variables, or `None` when `tokens-read` timed out.
    pub vars: Option<Vec<AppCssVar>>,
    /// Root font size in px (defaults to `16.0`).
    pub root_font_size: f64,
    /// Page load key the read came from.
    pub page_key: String,
}

/// Current state exposed by [`FrameTokenController`] (`FrameTokenState`).
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant, reason = "Ready holds the active frame's token set directly without boxing")]
pub enum FrameTokenState {
    /// Reading `DESIGN.md` / page tokens.
    Loading,
    /// Token set is ready for the active frame.
    Ready(FrameTokenReady),
    /// Frame is disabled, off-live, or not an app/component frame.
    Unavailable,
}

#[derive(Debug, Clone)]
struct LruMap<V> {
    cap: usize,
    seq: u64,
    entries: HashMap<String, (u64, V)>,
}

impl<V: Clone> LruMap<V> {
    fn new(cap: usize) -> Self {
        Self { cap, seq: 0, entries: HashMap::new() }
    }

    fn get(&self, key: &str) -> Option<&V> {
        self.entries.get(key).map(|(_, v)| v)
    }

    fn contains_key(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    fn remember(&mut self, key: String, value: V) {
        self.seq = self.seq.saturating_add(1);
        self.entries.insert(key, (self.seq, value));
        while self.entries.len() > self.cap {
            let oldest = self.entries.iter().min_by_key(|(_, (s, _))| *s).map(|(k, _)| k.clone());
            let Some(oldest) = oldest else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }

    fn remove(&mut self, key: &str) {
        self.entries.remove(key);
    }

    fn retain<F>(&mut self, mut f: F)
    where
        F: FnMut(&str, &V) -> bool,
    {
        self.entries.retain(|k, (_, v)| f(k, v));
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Opaque listener id for `DESIGN.md` invalidation hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DesignMdRefreshId(u64);

type RefreshCallback = Rc<dyn Fn()>;

/// Shared cache of ready token sets and frequency scans (`sets`, `scans`, `designMdListeners`).
pub struct FrameTokenCache {
    sets: LruMap<FrameTokenReady>,
    scans: LruMap<Vec<ScanGroup>>,
    next_listener: u64,
    listeners: BTreeMap<u64, (String, RefreshCallback)>,
    invalidated_roots: HashMap<String, u64>,
}

impl Default for FrameTokenCache {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameTokenCache {
    /// Creates an empty cache with `CACHE_MAX = 64`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            sets: LruMap::new(CACHE_MAX),
            scans: LruMap::new(CACHE_MAX),
            next_listener: 0,
            listeners: BTreeMap::new(),
            invalidated_roots: HashMap::new(),
        }
    }

    fn set_key(frame_id: &str, app_root: &str, page_key: &str, scheme: TokenScheme) -> String {
        format!("{frame_id}|{app_root}|{page_key}|{}", scheme.as_str())
    }

    fn scan_key(frame_id: &str, page_key: &str, scheme: TokenScheme) -> String {
        format!("{frame_id}|{page_key}|{}", scheme.as_str())
    }

    /// Reads a cached ready token set if present.
    #[must_use]
    pub fn get_set(
        &self,
        frame_id: &str,
        app_root: &str,
        page_key: &str,
        scheme: TokenScheme,
    ) -> Option<&FrameTokenReady> {
        self.sets.get(&Self::set_key(frame_id, app_root, page_key, scheme))
    }

    /// Stores a ready token set in the LRU cache.
    pub fn remember_set(&mut self, ready: FrameTokenReady) {
        let key = Self::set_key(&ready.frame_id, &ready.app_root, &ready.page_key, ready.scheme);
        self.sets.remember(key, ready);
    }

    /// Reads cached scan groups for `(frame_id, page_key, scheme)`.
    #[must_use]
    pub fn get_scan(&self, frame_id: &str, page_key: &str, scheme: TokenScheme) -> Option<&[ScanGroup]> {
        self.scans.get(&Self::scan_key(frame_id, page_key, scheme)).map(Vec::as_slice)
    }

    /// Whether a scan is already cached for `(frame_id, page_key, scheme)`.
    #[must_use]
    pub fn has_scan(&self, frame_id: &str, page_key: &str, scheme: TokenScheme) -> bool {
        self.scans.contains_key(&Self::scan_key(frame_id, page_key, scheme))
    }

    /// Stores scan groups in the LRU cache.
    pub fn remember_scan(&mut self, frame_id: &str, page_key: &str, scheme: TokenScheme, groups: Vec<ScanGroup>) {
        self.scans.remember(Self::scan_key(frame_id, page_key, scheme), groups);
    }

    /// Drops light and dark scan caches for `(frame_id, page_key)` after HMR.
    pub fn clear_page_scans(&mut self, frame_id: &str, page_key: &str) {
        self.scans.remove(&Self::scan_key(frame_id, page_key, TokenScheme::Light));
        self.scans.remove(&Self::scan_key(frame_id, page_key, TokenScheme::Dark));
    }

    /// Subscribes an active controller to invalidations for `app_root`.
    pub fn subscribe_design_md(
        &mut self,
        app_root: impl Into<String>,
        refresh: impl Fn() + 'static,
    ) -> DesignMdRefreshId {
        self.next_listener = self.next_listener.saturating_add(1);
        let id = self.next_listener;
        self.listeners.insert(id, (app_root.into(), Rc::new(refresh)));
        DesignMdRefreshId(id)
    }

    /// Unsubscribes a `DESIGN.md` invalidation listener.
    pub fn unsubscribe_design_md(&mut self, id: DesignMdRefreshId) {
        self.listeners.remove(&id.0);
    }

    /// Current invalidation epoch for `app_root`.
    #[must_use]
    pub fn invalidation_epoch(&self, app_root: &str) -> u64 {
        self.invalidated_roots.get(app_root).copied().unwrap_or(0)
    }

    /// 5b (S238, D1): drops every cached set for `app_root` (including `Error` replies) and
    /// notifies every active listener for `app_root` to re-ask `designSystem` and re-read.
    pub fn invalidate_design_system_reads(&mut self, app_root: &str) {
        self.sets.retain(|_, set| set.app_root != app_root);
        let epoch = self.invalidated_roots.entry(app_root.to_owned()).or_insert(0);
        *epoch = epoch.saturating_add(1);
        let to_notify: Vec<RefreshCallback> =
            self.listeners.values().filter(|(root, _)| root == app_root).map(|(_, cb)| Rc::clone(cb)).collect();
        for cb in to_notify {
            cb();
        }
    }

    /// Clears every cached token set and scan (`clearFrameTokenCache`).
    pub fn clear(&mut self) {
        self.sets.clear();
        self.scans.clear();
    }
}

static GLOBAL_TOKEN_REQ_SEQ: AtomicU64 = AtomicU64::new(0);

fn next_token_request_id(prefix: &str) -> String {
    let seq = GLOBAL_TOKEN_REQ_SEQ.fetch_add(1, Ordering::Relaxed).saturating_add(1);
    format!("{prefix}-{seq}")
}

/// Activation config for [`FrameTokenController`].
#[derive(Debug, Clone)]
pub struct FrameTokenConfig {
    /// Active chat id.
    pub chat_id: String,
    /// Target frame (must be `App` or `Component` with `app_root` to activate).
    pub frame: Option<DesignFrame>,
    /// Live design feature flag.
    pub enabled: bool,
    /// Whether the frame is currently in the live set.
    pub live: bool,
    /// Whether to perform one lazy frequency `scan` per `(page_key, scheme)` (S219).
    pub with_frequency: bool,
}

fn live_app_frame(frame: Option<&DesignFrame>) -> Option<(&str, &str, TokenScheme)> {
    let frame = frame?;
    if !matches!(frame.kind, DesignFrameKind::App | DesignFrameKind::Component) {
        return None;
    }
    let app_root = frame.app_root.as_deref()?;
    let scheme =
        if frame.color_scheme == Some(DesignColorScheme::Dark) { TokenScheme::Dark } else { TokenScheme::Light };
    Some((frame.id.as_str(), app_root, scheme))
}

struct InFlightRead {
    generation: u64,
    frame_id: String,
    app_root: String,
    page_key: String,
    scheme: TokenScheme,
    tokens_req: Option<FrameRequestId>,
    scan_req: Option<FrameRequestId>,
    tokens_done: Option<Option<AppTokensReply>>,
    scan_done: Option<Option<AppScanReply>>,
}

impl InFlightRead {
    fn abandon_pending(&self, probes: &mut FrameProbeRegistry) {
        if self.tokens_done.is_none()
            && let Some(req) = self.tokens_req
        {
            probes.abandon_request(req);
        }
        if self.scan_done.is_none()
            && let Some(req) = self.scan_req
        {
            probes.abandon_request(req);
        }
    }
}

/// State machine porting `useFrameTokenSet` from `renderer/design/app-tokens.ts`.
///
/// Emits async [`FrameTokenDesignSystemRequest`] tickets for `designCanvas:designSystem` and
/// resolves them via [`Self::resolve_design_system`], matching TS `.catch(() => ({ error: "unavailable" }))`.
pub struct FrameTokenController {
    config: FrameTokenConfig,
    available: bool,
    frame_id: Option<String>,
    app_root: Option<String>,
    scheme: TokenScheme,
    state: FrameTokenState,
    generation: u64,
    next_req_seq: u64,
    next_design_md_ticket: u64,
    pending_design_md_ticket: Option<u64>,
    design_md: Option<DesignSystemReply>,
    seen_invalidation_epoch: u64,
    in_flight: Option<InFlightRead>,
    hmr_deadline_ms: Option<u64>,
    now_ms: u64,
}

impl FrameTokenController {
    /// Mounts a new controller for `config`, checking the cache and emitting an async
    /// `DESIGN.md` request (plus starting live probe reads) when available.
    pub fn mount(
        config: FrameTokenConfig,
        probes: &mut FrameProbeRegistry,
        cache: &mut FrameTokenCache,
    ) -> (Self, Option<FrameTokenDesignSystemRequest>) {
        let mut controller = Self {
            config,
            available: false,
            frame_id: None,
            app_root: None,
            scheme: TokenScheme::Light,
            state: FrameTokenState::Unavailable,
            generation: 0,
            next_req_seq: 0,
            next_design_md_ticket: 0,
            pending_design_md_ticket: None,
            design_md: None,
            seen_invalidation_epoch: 0,
            in_flight: None,
            hmr_deadline_ms: None,
            now_ms: 0,
        };
        let req = controller.activate(probes, cache);
        (controller, req)
    }

    /// Current token state.
    #[must_use]
    pub fn state(&self) -> &FrameTokenState {
        if !self.available {
            return &FrameTokenState::Unavailable;
        }
        if let FrameTokenState::Ready(ref ready) = self.state
            && self.frame_id.as_deref() != Some(ready.frame_id.as_str())
        {
            return &FrameTokenState::Loading;
        }
        &self.state
    }

    fn request_design_md(&mut self, app_root: &str) -> FrameTokenDesignSystemRequest {
        self.next_design_md_ticket = self.next_design_md_ticket.saturating_add(1);
        let ticket = self.next_design_md_ticket;
        self.pending_design_md_ticket = Some(ticket);
        self.design_md = None;
        FrameTokenDesignSystemRequest { ticket, chat_id: self.config.chat_id.clone(), app_root: app_root.to_owned() }
    }

    fn activate(
        &mut self,
        probes: &mut FrameProbeRegistry,
        cache: &mut FrameTokenCache,
    ) -> Option<FrameTokenDesignSystemRequest> {
        if let Some(old) = self.in_flight.take() {
            old.abandon_pending(probes);
        }
        self.hmr_deadline_ms = None;
        self.pending_design_md_ticket = None;
        self.design_md = None;
        let parsed = live_app_frame(self.config.frame.as_ref());
        let Some((frame_id, app_root, start_scheme)) = parsed else {
            self.available = false;
            self.frame_id = None;
            self.app_root = None;
            self.state = FrameTokenState::Unavailable;
            return None;
        };
        if !self.config.enabled || !self.config.live {
            self.available = false;
            self.frame_id = Some(frame_id.to_owned());
            self.app_root = Some(app_root.to_owned());
            self.state = FrameTokenState::Unavailable;
            return None;
        }

        let frame_id = frame_id.to_owned();
        let app_root = app_root.to_owned();
        self.available = true;
        self.frame_id = Some(frame_id.clone());
        self.app_root = Some(app_root.clone());
        self.scheme = start_scheme;
        self.seen_invalidation_epoch = cache.invalidation_epoch(&app_root);

        let cached = probes
            .frame_probe(&frame_id)
            .and_then(|probe| cache.get_set(&frame_id, &app_root, &probe.page_key, self.scheme))
            .cloned();
        self.state = cached.map_or(FrameTokenState::Loading, FrameTokenState::Ready);

        // Ask DESIGN.md asynchronously once per activation (S228, S233).
        let req = self.request_design_md(&app_root);
        self.start_read(probes, cache);
        Some(req)
    }

    /// Resolves an async `designCanvas:designSystem` request emitted by [`Self::mount`] or
    /// [`Self::sync_invalidation`].
    ///
    /// Stale tickets are dropped; `Err(_)` is mapped to `DesignSystemReply::Error("unavailable")`
    /// matching TS `.catch(() => ({ error: "unavailable" }))`.
    pub fn resolve_design_system(
        &mut self,
        ticket: u64,
        outcome: Result<DesignSystemReply, String>,
        probes: &mut FrameProbeRegistry,
        cache: &mut FrameTokenCache,
    ) {
        if !self.available || self.pending_design_md_ticket != Some(ticket) {
            return;
        }
        self.pending_design_md_ticket = None;
        let reply = match outcome {
            Ok(reply) => reply,
            Err(_) => DesignSystemReply::Error("unavailable".to_owned()),
        };
        self.design_md = Some(reply);
        self.poll(probes, cache);
    }

    /// Checks whether `cache.invalidate_design_system_reads(app_root)` ran for this controller's root,
    /// and if so returns a new async `DESIGN.md` request and starts a fresh probe read (5b, D1).
    pub fn sync_invalidation(
        &mut self,
        probes: &mut FrameProbeRegistry,
        cache: &mut FrameTokenCache,
    ) -> Option<FrameTokenDesignSystemRequest> {
        if !self.available {
            return None;
        }
        let app_root = self.app_root.clone()?;
        let current_epoch = cache.invalidation_epoch(&app_root);
        if current_epoch == self.seen_invalidation_epoch {
            return None;
        }
        self.seen_invalidation_epoch = current_epoch;
        let req = self.request_design_md(&app_root);
        self.start_read(probes, cache);
        Some(req)
    }

    /// Handles a [`FrameEvent`] delivered to this controller's frame.
    pub fn on_frame_event(
        &mut self,
        frame_id: &str,
        event: &FrameEvent,
        probes: &mut FrameProbeRegistry,
        cache: &mut FrameTokenCache,
    ) {
        if !self.available || self.frame_id.as_deref() != Some(frame_id) {
            return;
        }
        match event {
            FrameEvent::Ready { .. } => {
                self.hmr_deadline_ms = None;
                self.start_read(probes, cache);
            }
            FrameEvent::Hmr => {
                self.hmr_deadline_ms = Some(self.now_ms.saturating_add(AppTokensTiming::HMR_DELAY_MS));
            }
            FrameEvent::Scheme { dark } => {
                self.scheme = if *dark { TokenScheme::Dark } else { TokenScheme::Light };
                if let (Some(fid), Some(root)) = (self.frame_id.as_deref(), self.app_root.as_deref())
                    && let Some(probe) = probes.frame_probe(fid)
                    && let Some(hit) = cache.get_set(fid, root, &probe.page_key, self.scheme)
                {
                    self.state = FrameTokenState::Ready(hit.clone());
                }
                self.start_read(probes, cache);
            }
            FrameEvent::Scroll { .. }
            | FrameEvent::Error { .. }
            | FrameEvent::EditStart { .. }
            | FrameEvent::EditEnd { .. } => {}
        }
    }

    /// Advances the HMR debounce clock by `delta_ms` and polls any pending probe replies.
    pub fn tick(&mut self, delta_ms: u64, probes: &mut FrameProbeRegistry, cache: &mut FrameTokenCache) {
        self.now_ms = self.now_ms.saturating_add(delta_ms);
        if let Some(deadline) = self.hmr_deadline_ms
            && deadline <= self.now_ms
        {
            self.hmr_deadline_ms = None;
            if let Some(fid) = self.frame_id.clone()
                && let Some(page_key) = probes.frame_probe(&fid).map(|p| p.page_key.clone())
            {
                cache.clear_page_scans(&fid, &page_key);
                self.start_read(probes, cache);
            }
        }
        self.poll(probes, cache);
    }

    /// Polls in-flight `tokens-read` / `scan` probe requests and finalizes the [`TokenSet`] once
    /// both `DESIGN.md` and the probe requests have settled.
    pub fn poll(&mut self, probes: &mut FrameProbeRegistry, cache: &mut FrameTokenCache) {
        let Some(mut flight) = self.in_flight.take() else {
            return;
        };
        if flight.generation != self.generation {
            flight.abandon_pending(probes);
            return;
        }
        if flight.tokens_done.is_none()
            && let Some(req_id) = flight.tokens_req
            && let RequestResolution::Resolved(reply) = probes.request_state(req_id)
        {
            let _ = probes.take_resolution(req_id);
            let parsed = match reply.map(|b| *b) {
                Some(FrameReply::App(AppBridgeMessage::Tokens(tokens))) => Some(tokens),
                _ => None,
            };
            flight.tokens_done = Some(parsed);
        }
        if flight.scan_done.is_none()
            && let Some(req_id) = flight.scan_req
            && let RequestResolution::Resolved(reply) = probes.request_state(req_id)
        {
            let _ = probes.take_resolution(req_id);
            let parsed = match reply.map(|b| *b) {
                Some(FrameReply::App(AppBridgeMessage::Scanned(scanned))) => Some(scanned),
                _ => None,
            };
            flight.scan_done = Some(parsed);
        }

        if flight.tokens_done.is_none() || flight.scan_done.is_none() || self.design_md.is_none() {
            self.in_flight = Some(flight);
            return;
        }

        // Drop if the page reloaded while the read was in flight (pageKey mismatch).
        let live_page_key = probes.frame_probe(&flight.frame_id).map(|p| p.page_key.as_str());
        if live_page_key != Some(flight.page_key.as_str()) {
            return;
        }

        let tokens_reply = flight.tokens_done.flatten();
        let scan_reply = flight.scan_done.flatten();
        if let Some(scanned) = scan_reply {
            cache.remember_scan(&flight.frame_id, &flight.page_key, flight.scheme, scanned.groups);
        }

        let design_md = self.design_md.clone().unwrap_or_else(|| DesignSystemReply::Error("unavailable".to_owned()));
        let vars = tokens_reply.as_ref().map(|t| t.vars.clone());
        let root_font_size = tokens_reply.as_ref().map_or(16.0, |t| t.root_font_size);
        let groups: Vec<ScanGroup> = if self.config.with_frequency {
            cache.get_scan(&flight.frame_id, &flight.page_key, flight.scheme).unwrap_or(&[]).to_vec()
        } else {
            Vec::new()
        };

        let set = build_token_set(BuildTokenSetInput {
            design_md: design_md_tokens_of(Some(&design_md)),
            css_vars: vars.as_deref().unwrap_or(&[]),
            groups: &groups,
            root_font_size: Some(root_font_size),
        });

        let ready = FrameTokenReady {
            frame_id: flight.frame_id,
            app_root: flight.app_root,
            set,
            scheme: flight.scheme,
            design_md,
            vars,
            root_font_size,
            page_key: flight.page_key,
        };
        cache.remember_set(ready.clone());
        self.state = FrameTokenState::Ready(ready);
    }

    fn alloc_req_id(&mut self, prefix: &str) -> String {
        self.next_req_seq = self.next_req_seq.saturating_add(1);
        next_token_request_id(prefix)
    }

    fn start_read(&mut self, probes: &mut FrameProbeRegistry, cache: &mut FrameTokenCache) {
        if let Some(old) = self.in_flight.take() {
            old.abandon_pending(probes);
        }
        let (Some(frame_id), Some(app_root)) = (self.frame_id.clone(), self.app_root.clone()) else {
            return;
        };
        let Some(page_key) = probes.frame_probe(&frame_id).map(|p| p.page_key.clone()) else {
            return;
        };
        self.generation = self.generation.saturating_add(1);
        let generation = self.generation;
        let scheme = self.scheme;

        let req_id = self.alloc_req_id("tokens");
        let tokens_token = probes.request_from_frame(
            &frame_id,
            FrameCommand::App(AppBridgeCommand::TokensRead { request_id: req_id }),
            AppTokensTiming::TOKENS_MS,
        );

        let wants_scan = self.config.with_frequency && !cache.has_scan(&frame_id, &page_key, scheme);
        let (scan_req, scan_done) = if wants_scan {
            let req_id = self.alloc_req_id("scan");
            let token = probes.request_from_frame(
                &frame_id,
                FrameCommand::App(AppBridgeCommand::Scan { request_id: req_id }),
                AppTokensTiming::SCAN_MS,
            );
            (Some(token), None)
        } else {
            (None, Some(None))
        };

        self.in_flight = Some(InFlightRead {
            generation,
            frame_id,
            app_root,
            page_key,
            scheme,
            tokens_req: Some(tokens_token),
            scan_req,
            tokens_done: None,
            scan_done,
        });
        self.poll(probes, cache);
    }

    /// Abandons any pending probe request tokens owned by this controller (e.g. on unmount).
    pub fn unmount(&mut self, probes: &mut FrameProbeRegistry) {
        if let Some(old) = self.in_flight.take() {
            old.abandon_pending(probes);
        }
        self.pending_design_md_ticket = None;
        self.hmr_deadline_ms = None;
        self.available = false;
    }
}
