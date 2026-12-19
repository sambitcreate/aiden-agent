//! Canvas line to each live frame's page (`renderer/design/frame-probe.ts`, Phase 4a/4b/5a).
//!
//! A frame node registers a probe while its page is on screen and forwards the page's
//! parsed replies and events. Requests resolve with the matching reply from the same
//! `page_key`, or `None` on missing probe, page reload, unregistration, or timeout.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use aiden_design_core::app_bridge_messages::{AppBridgeCommand, AppBridgeMessage};
use aiden_design_core::app_frame_errors::DesignAppFrameError;
use aiden_design_core::bridge_messages::{DesignBridgeCommand, DesignBridgeMessage};
use aiden_design_core::comments::DesignPageElement;
use aiden_design_core::inspect_values::{InspectCommand, InspectReply};
use aiden_design_core::schema::DesignRect;
use aiden_design_core::text_edit::DesignTextChange;

pub use crate::canvas_core::comment_geometry::FrameScroll;

/// Kind of live frame registered as a probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameProbeKind {
    /// Live dev-server app frame or component card.
    App,
    /// Workspace HTML file frame.
    File,
}

/// Screen-space rectangle returned by a probe's `screen_rect`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenRect {
    /// Left coordinate in screen px.
    pub x: f64,
    /// Top coordinate in screen px.
    pub y: f64,
    /// Width in screen px.
    pub width: f64,
    /// Height in screen px.
    pub height: f64,
}

/// Inline text-edit start payload carried on [`FrameEvent::EditStart`].
#[derive(Debug, Clone, PartialEq)]
pub struct FrameEditStart {
    /// Request id.
    pub request_id: String,
    /// Edited element without `source_path`.
    pub element: DesignPageElement,
}

/// Inline text-edit end payload carried on [`FrameEvent::EditEnd`].
#[derive(Debug, Clone, PartialEq)]
pub struct FrameEditEnd {
    /// Request id.
    pub request_id: String,
    /// Whether editing was cancelled.
    pub cancelled: bool,
    /// Whether only plain text nodes changed.
    pub plain: bool,
    /// Changed text nodes.
    pub changes: Vec<DesignTextChange>,
    /// Optional full new text when not plain.
    pub text: Option<String>,
    /// Edited element without `source_path`.
    pub element: Option<DesignPageElement>,
}

/// Events delivered from a live frame's page to canvas listeners.
#[derive(Debug, Clone, PartialEq)]
pub enum FrameEvent {
    /// Page loaded with a new `page_key`.
    Ready {
        /// Page load identifier.
        page_key: String,
    },
    /// Hot module replacement update observed.
    Hmr,
    /// Document scroll coordinates.
    Scroll {
        /// Scroll X in CSS px.
        x: f64,
        /// Scroll Y in CSS px.
        y: f64,
    },
    /// Error now shown by the frame (Phase 4b).
    Error {
        /// Structured error payload.
        error: DesignAppFrameError,
    },
    /// Inline text editing started (Phase 4b).
    EditStart {
        /// Page load key the edit came from.
        page_key: String,
        /// Parsed start message.
        message: FrameEditStart,
    },
    /// Inline text editing ended (Phase 4b).
    EditEnd {
        /// Page load key the edit came from.
        page_key: String,
        /// Parsed end message.
        message: FrameEditEnd,
    },
    /// Frame was just told its colour scheme (Phase 5a).
    Scheme {
        /// Whether dark mode is active.
        dark: bool,
    },
}

/// Command sent through a registered [`FrameProbe`].
#[derive(Debug, Clone, PartialEq)]
pub enum FrameCommand {
    /// Inspector command.
    Inspect(InspectCommand),
    /// v1 design page bridge command.
    Design(DesignBridgeCommand),
    /// v2 live app bridge command.
    App(AppBridgeCommand),
}

impl FrameCommand {
    /// Extracts the `request_id` if this command expects a keyed reply.
    #[must_use]
    pub fn request_id(&self) -> Option<&str> {
        match self {
            Self::Inspect(cmd) => match cmd {
                InspectCommand::InspectAt { request_id, .. }
                | InspectCommand::InspectRoot { request_id }
                | InspectCommand::InspectStep { request_id, .. }
                | InspectCommand::MeasureAt { request_id, .. } => Some(request_id.as_str()),
                InspectCommand::InspectClear => None,
            },
            Self::Design(cmd) => match cmd {
                DesignBridgeCommand::PickAt { request_id, .. } | DesignBridgeCommand::Locate { request_id, .. } => {
                    Some(request_id.as_str())
                }
                DesignBridgeCommand::Inspect(inspect) => match inspect {
                    InspectCommand::InspectAt { request_id, .. }
                    | InspectCommand::InspectRoot { request_id }
                    | InspectCommand::InspectStep { request_id, .. }
                    | InspectCommand::MeasureAt { request_id, .. } => Some(request_id.as_str()),
                    InspectCommand::InspectClear => None,
                },
                DesignBridgeCommand::HoverAt { .. }
                | DesignBridgeCommand::HoverClear { .. }
                | DesignBridgeCommand::Highlight { .. }
                | DesignBridgeCommand::HighlightClear { .. }
                | DesignBridgeCommand::SetTweaks { .. }
                | DesignBridgeCommand::TweakAction { .. }
                | DesignBridgeCommand::EditEnable { .. }
                | DesignBridgeCommand::EditCommand { .. }
                | DesignBridgeCommand::EditFinish { .. } => None,
            },
            Self::App(cmd) => match cmd {
                AppBridgeCommand::SourceAt { request_id, .. }
                | AppBridgeCommand::PickAt { request_id, .. }
                | AppBridgeCommand::Locate { request_id, .. }
                | AppBridgeCommand::ExpectUpdate { request_id, .. }
                | AppBridgeCommand::EditBegin { request_id, .. }
                | AppBridgeCommand::TokensRead { request_id }
                | AppBridgeCommand::Scan { request_id } => Some(request_id.as_str()),
                AppBridgeCommand::Inspect(inspect) => match inspect {
                    InspectCommand::InspectAt { request_id, .. }
                    | InspectCommand::InspectRoot { request_id }
                    | InspectCommand::InspectStep { request_id, .. }
                    | InspectCommand::MeasureAt { request_id, .. } => Some(request_id.as_str()),
                    InspectCommand::InspectClear => None,
                },
                AppBridgeCommand::SetScheme { .. }
                | AppBridgeCommand::HoverAt { .. }
                | AppBridgeCommand::HoverClear { .. }
                | AppBridgeCommand::Highlight { .. }
                | AppBridgeCommand::HighlightClear { .. }
                | AppBridgeCommand::EditFinish { .. } => None,
            },
        }
    }
}

/// Reply delivered from a frame's page listener.
#[derive(Debug, Clone, PartialEq)]
pub enum FrameReply {
    /// Inspector reply.
    Inspect(InspectReply),
    /// v1 design bridge message.
    Design(DesignBridgeMessage),
    /// v2 app bridge message.
    App(AppBridgeMessage),
}

impl FrameReply {
    /// Extracts the echoed `request_id` if present.
    #[must_use]
    pub fn request_id(&self) -> Option<&str> {
        match self {
            Self::Inspect(reply) => match reply {
                InspectReply::Inspected { request_id, .. } | InspectReply::Measured { request_id, .. } => {
                    Some(request_id.as_str())
                }
            },
            Self::Design(msg) => match msg {
                DesignBridgeMessage::Picked { request_id, .. } | DesignBridgeMessage::Anchors { request_id, .. } => {
                    Some(request_id.as_str())
                }
                DesignBridgeMessage::Inspect(InspectReply::Inspected { request_id, .. })
                | DesignBridgeMessage::Inspect(InspectReply::Measured { request_id, .. }) => Some(request_id.as_str()),
                DesignBridgeMessage::Ready { .. }
                | DesignBridgeMessage::Resize { .. }
                | DesignBridgeMessage::Scroll { .. }
                | DesignBridgeMessage::EditStart { .. }
                | DesignBridgeMessage::EditEnd { .. } => None,
            },
            Self::App(msg) => match msg {
                AppBridgeMessage::Source { request_id, .. }
                | AppBridgeMessage::Picked { request_id, .. }
                | AppBridgeMessage::Anchors { request_id, .. }
                | AppBridgeMessage::Settled { request_id, .. }
                | AppBridgeMessage::EditStart { request_id, .. }
                | AppBridgeMessage::EditEnd { request_id, .. } => Some(request_id.as_str()),
                AppBridgeMessage::Tokens(reply) => Some(reply.request_id.as_str()),
                AppBridgeMessage::Scanned(reply) => Some(reply.request_id.as_str()),
                AppBridgeMessage::Inspect(InspectReply::Inspected { request_id, .. })
                | AppBridgeMessage::Inspect(InspectReply::Measured { request_id, .. }) => Some(request_id.as_str()),
                AppBridgeMessage::Ready
                | AppBridgeMessage::Route { .. }
                | AppBridgeMessage::Error { .. }
                | AppBridgeMessage::Hmr
                | AppBridgeMessage::Escape
                | AppBridgeMessage::Breakpoints { .. }
                | AppBridgeMessage::Scroll { .. } => None,
            },
        }
    }
}

/// Callback invoked when a command is posted to a registered frame probe.
pub type ProbePostFn = Rc<dyn Fn(FrameCommand)>;
/// Callback mapping a screen coordinate to the page's viewport CSS px.
pub type ProbePagePointFn = Rc<dyn Fn(f64, f64) -> Option<[f64; 2]>>;
/// Callback mapping a page document rect to screen coordinates.
pub type ProbeScreenRectFn = Rc<dyn Fn(DesignRect) -> Option<ScreenRect>>;

/// Live probe descriptor registered by a mounted frame node.
#[derive(Clone)]
pub struct FrameProbe {
    /// Canvas frame id.
    pub frame_id: String,
    /// App vs file frame.
    pub kind: FrameProbeKind,
    /// Current page load identifier; replies from other loads are dropped.
    pub page_key: String,
    /// Posts a command to the guest window.
    pub post: ProbePostFn,
    /// Screen point to page viewport CSS px.
    pub page_point: ProbePagePointFn,
    /// Page document rect to screen rect.
    pub screen_rect: ProbeScreenRectFn,
}

impl FrameProbe {
    /// Creates a probe with default no-op geometry mappers.
    #[must_use]
    pub fn new(
        frame_id: impl Into<String>,
        kind: FrameProbeKind,
        page_key: impl Into<String>,
        post: impl Fn(FrameCommand) + 'static,
    ) -> Self {
        Self {
            frame_id: frame_id.into(),
            kind,
            page_key: page_key.into(),
            post: Rc::new(post),
            page_point: Rc::new(|_, _| None),
            screen_rect: Rc::new(|_| None),
        }
    }

    /// Sets the `page_point` coordinate mapper.
    #[must_use]
    pub fn with_page_point(mut self, f: impl Fn(f64, f64) -> Option<[f64; 2]> + 'static) -> Self {
        self.page_point = Rc::new(f);
        self
    }

    /// Sets the `screen_rect` coordinate mapper.
    #[must_use]
    pub fn with_screen_rect(mut self, f: impl Fn(DesignRect) -> Option<ScreenRect> + 'static) -> Self {
        self.screen_rect = Rc::new(f);
        self
    }

    /// True when `other` represents the same probe instance (matching JS `previous === probe`).
    #[must_use]
    pub fn same_probe(&self, other: &Self) -> bool {
        self.frame_id == other.frame_id
            && self.kind == other.kind
            && self.page_key == other.page_key
            && Rc::ptr_eq(&self.post, &other.post)
            && Rc::ptr_eq(&self.page_point, &other.page_point)
            && Rc::ptr_eq(&self.screen_rect, &other.screen_rect)
    }
}

/// Opaque token identifying one registered probe instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProbeRegistrationId(u64);

/// Opaque token identifying a frame event or gone listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProbeListenerId(u64);

/// Opaque token identifying an in-flight request returned by [`FrameProbeRegistry::request_from_frame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrameRequestId(u64);

/// Current state of a request sent via [`FrameProbeRegistry::request_from_frame`].
#[derive(Debug, Clone, PartialEq)]
pub enum RequestResolution {
    /// Still awaiting a reply or timeout.
    Pending,
    /// Resolved with either the matching reply or `None` (stale, gone, timed out, or no probe).
    Resolved(Option<Box<FrameReply>>),
}

type FrameEventListener = Rc<dyn Fn(&FrameEvent)>;
type AnyFrameEventListener = Rc<dyn Fn(&str, &FrameEvent)>;
type ProbeGoneListener = Rc<dyn Fn()>;
type RequestSettleCallback = Box<dyn FnOnce(Option<FrameReply>)>;

struct RegisteredProbe {
    id: ProbeRegistrationId,
    probe: FrameProbe,
}

struct PendingRequest {
    token: FrameRequestId,
    frame_id: String,
    page_key: String,
    deadline_ms: u64,
    on_settle: Option<RequestSettleCallback>,
}

/// Deterministic registry of live frame probes, pending bridge requests, and frame events.
#[derive(Default)]
pub struct FrameProbeRegistry {
    now_ms: u64,
    next_id: u64,
    probes: HashMap<String, RegisteredProbe>,
    scrolls: HashMap<String, FrameScroll>,
    listeners: HashMap<String, BTreeMap<u64, FrameEventListener>>,
    every_frame: BTreeMap<u64, AnyFrameEventListener>,
    gone_listeners: HashMap<String, BTreeMap<u64, ProbeGoneListener>>,
    pending: HashMap<String, PendingRequest>,
    resolutions: HashMap<u64, Option<FrameReply>>,
}

impl FrameProbeRegistry {
    /// Creates an empty registry at timestamp `0`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Current deterministic clock in milliseconds.
    #[must_use]
    pub fn now_ms(&self) -> u64 {
        self.now_ms
    }

    fn alloc_id(&mut self) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        self.next_id
    }

    fn settle_request(&mut self, request: PendingRequest, reply: Option<FrameReply>) {
        if let Some(cb) = request.on_settle {
            cb(reply);
        } else {
            self.resolutions.insert(request.token.0, reply);
        }
    }

    fn settle_frame<F>(&mut self, frame_id: &str, keep: F)
    where
        F: Fn(&PendingRequest) -> bool,
    {
        let drop_keys: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, req)| req.frame_id == frame_id && !keep(req))
            .map(|(k, _)| k.clone())
            .collect();
        for key in drop_keys {
            if let Some(req) = self.pending.remove(&key) {
                self.settle_request(req, None);
            }
        }
    }

    /// Registers a live probe for `probe.frame_id`, returning its registration token.
    /// Replacing a different probe settles any pending requests for that frame with `None`;
    /// re-registering the same probe leaves pending requests intact (matching TS `previous !== probe`).
    pub fn register_frame_probe(&mut self, probe: FrameProbe) -> ProbeRegistrationId {
        if let Some(existing) = self.probes.get(&probe.frame_id) {
            if existing.probe.same_probe(&probe) {
                return existing.id;
            }
            self.settle_frame(&probe.frame_id, |_| false);
        }
        let id = ProbeRegistrationId(self.alloc_id());
        self.probes.insert(probe.frame_id.clone(), RegisteredProbe { id, probe });
        id
    }

    /// Updates the registered probe's `page_key` (e.g. after a page navigation/reload).
    pub fn set_probe_page_key(&mut self, frame_id: &str, page_key: impl Into<String>) {
        if let Some(entry) = self.probes.get_mut(frame_id) {
            entry.probe.page_key = page_key.into();
        }
    }

    /// Unregisters a probe if `reg_id` is still the active probe for `frame_id`.
    /// Removes scroll state, settles pending requests with `None`, and notifies `on_frame_probe_gone` listeners.
    pub fn unregister_frame_probe(&mut self, frame_id: &str, reg_id: ProbeRegistrationId) {
        let is_current = self.probes.get(frame_id).is_some_and(|entry| entry.id == reg_id);
        if !is_current {
            return;
        }
        self.probes.remove(frame_id);
        self.scrolls.remove(frame_id);
        self.settle_frame(frame_id, |_| false);
        let callbacks: Vec<ProbeGoneListener> =
            self.gone_listeners.get(frame_id).map(|map| map.values().cloned().collect()).unwrap_or_default();
        for listener in callbacks {
            listener();
        }
    }

    /// Registers a listener called when `frame_id`'s probe is unregistered.
    pub fn on_frame_probe_gone(
        &mut self,
        frame_id: impl Into<String>,
        listener: impl Fn() + 'static,
    ) -> ProbeListenerId {
        let id = self.alloc_id();
        self.gone_listeners.entry(frame_id.into()).or_default().insert(id, Rc::new(listener));
        ProbeListenerId(id)
    }

    /// Removes a listener registered with [`Self::on_frame_probe_gone`].
    pub fn off_frame_probe_gone(&mut self, frame_id: &str, id: ProbeListenerId) {
        if let Some(map) = self.gone_listeners.get_mut(frame_id) {
            map.remove(&id.0);
            if map.is_empty() {
                self.gone_listeners.remove(frame_id);
            }
        }
    }

    /// Returns the currently registered probe for `frame_id`, if any.
    #[must_use]
    pub fn frame_probe(&self, frame_id: &str) -> Option<&FrameProbe> {
        self.probes.get(frame_id).map(|entry| &entry.probe)
    }

    /// Returns the latest scroll reported by `frame_id`, or `{0, 0}` until one arrives.
    #[must_use]
    pub fn frame_scroll(&self, frame_id: &str) -> FrameScroll {
        self.scrolls.get(frame_id).copied().unwrap_or_default()
    }

    /// Delivers a parsed event from `frame_id`'s page.
    pub fn deliver_frame_event(&mut self, frame_id: &str, event: FrameEvent) {
        match &event {
            FrameEvent::Scroll { x, y } => {
                self.scrolls.insert(frame_id.to_owned(), FrameScroll { x: *x, y: *y });
            }
            FrameEvent::Ready { page_key } => {
                // A new page starts at the top, and the old page's answers aren't coming.
                self.scrolls.remove(frame_id);
                let expected = page_key.clone();
                self.settle_frame(frame_id, |req| req.page_key == expected);
            }
            FrameEvent::Hmr
            | FrameEvent::Error { .. }
            | FrameEvent::EditStart { .. }
            | FrameEvent::EditEnd { .. }
            | FrameEvent::Scheme { .. } => {}
        }

        let per_frame: Vec<FrameEventListener> =
            self.listeners.get(frame_id).map(|map| map.values().cloned().collect()).unwrap_or_default();
        for listener in per_frame {
            listener(&event);
        }
        let all: Vec<AnyFrameEventListener> = self.every_frame.values().cloned().collect();
        for listener in all {
            listener(frame_id, &event);
        }
    }

    /// Subscribes to events across every frame.
    pub fn on_any_frame_event(&mut self, listener: impl Fn(&str, &FrameEvent) + 'static) -> ProbeListenerId {
        let id = self.alloc_id();
        self.every_frame.insert(id, Rc::new(listener));
        ProbeListenerId(id)
    }

    /// Unsubscribes a global event listener.
    pub fn off_any_frame_event(&mut self, id: ProbeListenerId) {
        self.every_frame.remove(&id.0);
    }

    /// Subscribes to events for a single `frame_id`.
    pub fn on_frame_event(
        &mut self,
        frame_id: impl Into<String>,
        listener: impl Fn(&FrameEvent) + 'static,
    ) -> ProbeListenerId {
        let id = self.alloc_id();
        self.listeners.entry(frame_id.into()).or_default().insert(id, Rc::new(listener));
        ProbeListenerId(id)
    }

    /// Unsubscribes a per-frame event listener.
    pub fn off_frame_event(&mut self, frame_id: &str, id: ProbeListenerId) {
        if let Some(map) = self.listeners.get_mut(frame_id) {
            map.remove(&id.0);
            if map.is_empty() {
                self.listeners.remove(frame_id);
            }
        }
    }

    /// Delivers a parsed reply from `frame_id` at `page_key`.
    /// Only settles the matching pending request from the same frame; replies from a different
    /// `page_key` settle the request with `None`.
    pub fn deliver_frame_reply(&mut self, frame_id: &str, page_key: &str, reply: FrameReply) {
        let Some(request_id) = reply.request_id().map(str::to_owned) else {
            return;
        };
        let matches_frame = self.pending.get(&request_id).is_some_and(|req| req.frame_id == frame_id);
        if !matches_frame {
            return;
        }
        if let Some(req) = self.pending.remove(&request_id) {
            let outcome = if req.page_key == page_key { Some(reply) } else { None };
            self.settle_request(req, outcome);
        }
    }

    /// Posts `command` to `frame_id`'s probe and tracks its pending reply up to `timeout_ms`.
    /// If no probe is registered (or the command has no `request_id`), resolves immediately to `None`.
    pub fn request_from_frame(&mut self, frame_id: &str, command: FrameCommand, timeout_ms: u64) -> FrameRequestId {
        self.request_from_frame_with_callback(frame_id, command, timeout_ms, None)
    }

    /// Posts `command` to `frame_id`'s probe with an optional completion callback.
    ///
    /// When `on_settle` is `Some`, the reply is delivered directly to the callback and is not
    /// retained in the polling resolution map. When `command`'s `request_id` is already pending,
    /// the earlier pending request is settled with `None` before inserting the new one.
    pub fn request_from_frame_with_callback(
        &mut self,
        frame_id: &str,
        command: FrameCommand,
        timeout_ms: u64,
        on_settle: Option<RequestSettleCallback>,
    ) -> FrameRequestId {
        let token = FrameRequestId(self.alloc_id());
        let Some(request_id) = command.request_id().map(str::to_owned) else {
            if let Some(cb) = on_settle {
                cb(None);
            } else {
                self.resolutions.insert(token.0, None);
            }
            return token;
        };
        let Some(entry) = self.probes.get(frame_id) else {
            if let Some(cb) = on_settle {
                cb(None);
            } else {
                self.resolutions.insert(token.0, None);
            }
            return token;
        };
        let page_key = entry.probe.page_key.clone();
        let post = Rc::clone(&entry.probe.post);
        let deadline_ms = self.now_ms.saturating_add(timeout_ms);
        if let Some(previous) = self.pending.remove(&request_id) {
            self.settle_request(previous, None);
        }
        self.pending.insert(
            request_id,
            PendingRequest { token, frame_id: frame_id.to_owned(), page_key, deadline_ms, on_settle },
        );
        post(command);
        token
    }

    /// Advances the deterministic timer by `delta_ms` and times out any expired pending requests.
    pub fn tick(&mut self, delta_ms: u64) {
        self.now_ms = self.now_ms.saturating_add(delta_ms);
        let expired: Vec<String> =
            self.pending.iter().filter(|(_, req)| req.deadline_ms <= self.now_ms).map(|(k, _)| k.clone()).collect();
        for key in expired {
            if let Some(req) = self.pending.remove(&key) {
                self.settle_request(req, None);
            }
        }
    }

    /// Milliseconds until the first unanswered request times out, if one waits.
    #[must_use]
    pub fn next_timeout_ms(&self) -> Option<u64> {
        self.pending.values().map(|req| req.deadline_ms.saturating_sub(self.now_ms)).min()
    }

    /// Reads the resolution of a request token without consuming it.
    #[must_use]
    pub fn request_state(&self, token: FrameRequestId) -> RequestResolution {
        match self.resolutions.get(&token.0) {
            Some(reply) => RequestResolution::Resolved(reply.clone().map(Box::new)),
            None => RequestResolution::Pending,
        }
    }

    /// Consumes and returns a resolved request's reply, or `None` if still pending.
    pub fn take_resolution(&mut self, token: FrameRequestId) -> Option<Option<FrameReply>> {
        self.resolutions.remove(&token.0)
    }

    /// Drops an abandoned request token (whether still pending or already resolved) so
    /// unconsumed resolutions never accumulate in memory.
    pub fn abandon_request(&mut self, token: FrameRequestId) {
        self.resolutions.remove(&token.0);
        self.pending.retain(|_, req| req.token != token);
    }

    /// Number of unconsumed resolutions currently retained for polling callers.
    #[must_use]
    pub fn resolution_count(&self) -> usize {
        self.resolutions.len()
    }
}
