//! `main/services/media-limit.ts`: classifies a provider's rejection of inline media and keeps the
//! limits learned from it.
//!
//! Explicit per-request image caps and payload byte caps belong to the route
//! (provider, model and base URL) and are shared by every chat. A cap halved from the count that
//! was sent is only a guess, so it stays with its chat and route. Route limits outlive a restart
//! when a [`MediaLimitPersistence`] is attached.
//!
//! A learned cap leaves 25% headroom between the trigger and what a cut keeps, so later turns can
//! append without cutting each time. A token or context overflow is never treated as media: it
//! belongs to compaction.

use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};

use aiden_core::{Clock, SystemClock};
use aiden_pi_ai::{AssistantMessage, Model, StopReason};
use indexmap::IndexMap;
use regex::Regex;

use super::{InlineMediaMeasurement, MediaLimitsResolver, SCREENSHOT_TRIM_LIMITS, ScreenshotTrimLimits};

/// Media-trimming retries in one run of failures before compaction or the failure itself.
pub const MAX_MEDIA_RECOVERY_RETRIES: u32 = 3;

/// Whether an image cap covers the whole request or each message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCapScope {
    /// The request's total.
    Request,
    /// Each message; never a request total.
    Message,
}

/// `MediaRejection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaRejection {
    /// Too many images.
    ImageCount {
        /// The cap the provider named, when it is usable.
        max_images: Option<usize>,
        /// What the cap covers.
        scope: MediaCapScope,
    },
    /// The request body was too large (HTTP 413).
    PayloadTooLarge,
}

const IMAGE_NOUN: &str = r"(?:images?|image\s+blocks?|visual\s+inputs?|pictures?|media\s+items?)";

struct Patterns {
    non_media: Vec<Regex>,
    context_overflow: Vec<Regex>,
    inclusive: Vec<Regex>,
    exclusive: Vec<Regex>,
    generic_count: Vec<Regex>,
    payload: Vec<Regex>,
    per_message: Vec<Regex>,
}

fn compile(sources: &[&str]) -> Vec<Regex> {
    let compiled: Vec<Regex> =
        sources.iter().filter_map(|s| Regex::new(&format!("(?i){}", s.replace("IMG", IMAGE_NOUN))).ok()).collect();
    debug_assert_eq!(compiled.len(), sources.len(), "every media pattern compiles");
    compiled
}

static PATTERNS: LazyLock<Patterns> = LazyLock::new(|| Patterns {
    non_media: compile(&[
        r"\brate limit\b",
        r"\btoo many requests\b",
        r"^(?:[\w -]+ API error \(429\):|429(?:\s|:|$))",
    ]),
    // Context and token overflows belong to compaction, never to image trimming.
    context_overflow: compile(&[
        r"\bprompt (?:is )?too long\b",
        r"\bprompt exceeds max length\b",
        r"\bexceeds (?:the )?context window\b",
        r"\bexceeds (?:the )?(?:model'?s )?maximum context length\b",
        r"\binput token count.*exceeds\b",
        r"\bmaximum prompt length is \d+\b",
        r"\breduce the length of the messages\b",
        r"\bmaximum context length is \d+ tokens\b",
        r"\bexceeds (?:the )?maximum allowed input length\b",
        r"\bexceeds the available context size\b",
        r"\bgreater than the context length\b",
        r"\bcontext window exceeds limit\b",
        r"\bexceeded model token limit\b",
        r"\btoo large for model with \d+ maximum context length\b",
        r"\bmodel_context_window_exceeded\b",
        r"\bcontext[_ ]length[_ ]exceeded\b",
        r"\btoo many (?:input )?tokens\b",
        r"\btoken limit exceeded\b",
        r"\bprompt has [\d,]+ tokens?\b",
    ]),
    inclusive: compile(&[
        r"\bat\s+most\s+(\d+)\s+IMG\b",
        r"\b(?:maximum|max)(?:imum)?\s+(?:of\s+)?(\d+)\s+IMG\b",
        r"\b(?:exceed(?:s|ed)?|over|more\s+than)\s+(?:the\s+)?(?:maximum|max)(?:\s+allowed)?\s+(?:number\s+of\s+)?IMG(?:\s*(?:of|:|is|=|\())?\s*(\d+)\b",
        r"\b(?:limit|cap)\s+(?:of|is|:)\s*(\d+)\s+IMG\b",
        r"\bIMG(?:\s+(?:per\s+request|limit|count))?\s*(?:must\s+be|cannot\s+exceed|can't\s+exceed|<=|≤|is\s+limited\s+to|limited\s+to|capped\s+at)\s*(?:at\s+most\s+)?(\d+)\b",
        r"\b(?:up\s+to|no\s+more\s+than|not\s+more\s+than)\s+(\d+)\s+IMG\b",
        r"\b(?:supports?|allows?|accepts?)\s+(?:up\s+to|at\s+most|a\s+maximum\s+of)\s+(\d+)\s+IMG\b",
        r"\b(?:maximum|max)\s+(?:number\s+of\s+)?IMG(?:\s+per\s+request)?\s*(?:is|:|=)\s*(\d+)\b",
        r"\b(?:received|sent|found|got)\s+\d+\s+IMG[^\n]{0,80}?(?:max(?:imum)?|limit|allowed)\s*(?:is|:|=|of)?\s*(\d+)\b",
        r"\btoo\s+many\s+IMG[^\n]{0,80}?(?:max(?:imum)?|limit|at\s+most|up\s+to)\s*(?:is|:|=|of)?\s*(\d+)\b",
    ]),
    // "fewer than N images" allows N - 1.
    exclusive: compile(&[r"\b(?:fewer|less)\s+than\s+(\d+)\s+IMG\b"]),
    generic_count: compile(&[
        r"\btoo\s+many\s+IMG\b",
        r"\b(?:image|images|image_url|image\s+blocks?)\s+(?:count|limit)\s+(?:exceeded|reached)\b",
        r"\bexceed(?:s|ed)?\s+(?:the\s+)?(?:max(?:imum)?\s+)?(?:number\s+of\s+)?IMG\b",
        r"\bnumber\s+of\s+IMG\s+(?:exceeds?|is\s+greater\s+than|cannot\s+exceed|can't\s+exceed)\b",
    ]),
    payload: compile(&[
        r"^(?:[\w -]+ API error \(413\):|413(?:\s|:|$))",
        r"\b(?:status(?:\s+code)?|http(?:\s+status)?|error)\s*[:(]?\s*413\b",
        r"\brequest_too_large\b",
        r"\bpayload\s+too\s+large\b",
        r"\brequest\s+entity\s+too\s+large\b",
        r"\bcontent\s+too\s+large\b",
        r"\brequest\s+body\s+too\s+large\b",
        r"\bdecoded\s+body\s+exceeds\s+\d+\s+bytes\b",
        r"\brequest\s+size\s+exceeds\b",
        r"\bmaximum\s+request\s+size\b",
    ]),
    per_message: compile(&[r"\bper\s+(?:message|each\s+message|user\s+message)\b"]),
});

fn any(patterns: &[Regex], text: &str) -> bool {
    patterns.iter().any(|pattern| pattern.is_match(text))
}

/// JavaScript's largest exact integer; a larger cap is not a cap.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// The first usable cap `patterns` find, and whether any pattern named a number at all.
fn named_cap(patterns: &[Regex], text: &str, exclusive: bool) -> (Option<usize>, bool) {
    let mut named = false;
    for pattern in patterns {
        let Some(digits) = pattern.captures(text).and_then(|found| found.get(1)) else { continue };
        named = true;
        let bound = digits.as_str().parse::<u64>().ok().filter(|n| *n <= MAX_SAFE_INTEGER);
        let cap = bound.map(|n| if exclusive { n.saturating_sub(1) } else { n }).filter(|n| *n >= 1);
        if let Some(cap) = cap.and_then(|n| usize::try_from(n).ok()) {
            return (Some(cap), true);
        }
    }
    (None, named)
}

/// `classifyMediaRejection`: whether a failed reply is the provider refusing the request's images
/// (too many, or a request body too large). Rate limits and token overflows are neither.
pub fn classify_media_rejection(message: &AssistantMessage) -> Option<MediaRejection> {
    if message.stop_reason != StopReason::Error {
        return None;
    }
    media_rejection(message.error_message.as_deref()?)
}

/// [`classify_media_rejection`] of the error's text.
pub(super) fn media_rejection(error: &str) -> Option<MediaRejection> {
    let text = error.trim();
    let patterns = &*PATTERNS;
    if text.is_empty() || any(&patterns.non_media, text) || any(&patterns.context_overflow, text) {
        return None;
    }
    let scope = if any(&patterns.per_message, text) { MediaCapScope::Message } else { MediaCapScope::Request };
    let (inclusive, named) = named_cap(&patterns.inclusive, text, false);
    let (cap, named) = match inclusive {
        Some(cap) => (Some(cap), named),
        None => {
            let (cap, named_exclusive) = named_cap(&patterns.exclusive, text, true);
            (cap, named || named_exclusive)
        }
    };
    // A cap of zero is not trusted as a lasting limit: it counts as a rejection without a cap.
    if named {
        return Some(MediaRejection::ImageCount { max_images: cap, scope });
    }
    if any(&patterns.generic_count, text) {
        return Some(MediaRejection::ImageCount { max_images: None, scope: MediaCapScope::Request });
    }
    any(&patterns.payload, text).then_some(MediaRejection::PayloadTooLarge)
}

/// `MediaRouteKey`: where a limit applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaRoute {
    /// Provider id.
    pub provider: String,
    /// Model id.
    pub model: String,
    /// Endpoint base URL; empty when the provider has none.
    pub base_url: String,
}

impl MediaRoute {
    /// `mediaRouteForModel(model)`.
    pub fn for_model(model: &Model) -> Self {
        Self { provider: model.provider.clone(), model: model.id.clone(), base_url: model.base_url.clone() }
    }

    /// The route's identity: the base URL without trailing slashes.
    pub(super) fn key(&self) -> String {
        format!("{}\0{}\0{}", self.provider, self.model, self.base_url.trim().trim_end_matches('/'))
    }
}

/// `learnedKeepImages`: what a cut keeps under a learned count cap.
pub fn learned_keep_images(max_images: usize) -> usize {
    if max_images == 0 { 0 } else { (max_images.saturating_mul(3) / 4).max(1) }
}

/// `learnedKeepBytes`: what a cut keeps under a learned byte cap.
pub fn learned_keep_bytes(max_bytes: usize) -> usize {
    max_bytes / 4 * 3 + max_bytes % 4 * 3 / 4
}

/// One route's learned limits, as kept in memory and on disk.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteMediaBound {
    /// The route.
    pub route: MediaRoute,
    /// Learned image cap.
    pub max_images: Option<usize>,
    /// Learned byte cap.
    pub max_bytes: Option<usize>,
    /// A 413 on a request with one image proved that image must go when it alone is too large.
    pub allow_drop_all_bytes: bool,
    /// Epoch ms of the last change.
    pub updated_at: f64,
}

/// `MediaLimitPersistence`: where learned route limits live between launches.
pub trait MediaLimitPersistence: Send + Sync {
    /// The saved route limits. An error reads as none.
    fn load(&self) -> Result<Vec<RouteMediaBound>, String>;
    /// Replaces the saved route limits.
    fn save(&self, routes: &[RouteMediaBound]) -> Result<(), String>;
}

const MAX_ROUTE_ENTRIES: usize = 256;
const MAX_SESSION_ROUTE_ENTRIES: usize = 512;

/// Moves `key` to the newest place and drops the oldest entries past `max`.
fn touch<V>(map: &mut IndexMap<String, V>, key: String, value: V, max: usize) {
    map.shift_remove(&key);
    map.insert(key, value);
    while map.len() > max {
        map.shift_remove_index(0);
    }
}

#[derive(Default, Clone)]
struct Bounds {
    routes: IndexMap<String, RouteMediaBound>,
    /// `(session, route)` to its halved image cap.
    sessions: IndexMap<String, usize>,
}

fn session_key(session_id: &str, route_id: &str) -> String {
    format!("{session_id}\0{route_id}")
}

impl Bounds {
    fn limits_for(&self, session_id: &str, route_id: &str, base: ScreenshotTrimLimits) -> ScreenshotTrimLimits {
        let route = self.routes.get(route_id);
        let session = self.sessions.get(&session_key(session_id, route_id)).copied();
        let count = route.and_then(|r| r.max_images).into_iter().chain(session).min().filter(|n| *n < base.max_images);
        let bytes = route.and_then(|r| r.max_bytes).filter(|n| *n < base.max_bytes);
        let mut limits = base;
        if let Some(count) = count {
            limits.max_images = count;
            limits.keep_images = learned_keep_images(count).min(count);
        }
        if let Some(bytes) = bytes {
            limits.max_bytes = bytes;
            limits.keep_bytes = learned_keep_bytes(bytes);
            limits.allow_drop_all = route.is_some_and(|r| r.allow_drop_all_bytes);
        }
        limits
    }

    /// Tightens the limit `rejection` is about. Returns whether a route limit changed.
    fn record(
        &mut self,
        session_id: &str,
        route: &MediaRoute,
        rejection: MediaRejection,
        sent: InlineMediaMeasurement,
        base: ScreenshotTrimLimits,
        now: f64,
    ) -> bool {
        let route_id = route.key();
        let existing = self.routes.get(&route_id).cloned();
        let bound = existing.clone().unwrap_or(RouteMediaBound {
            route: route.clone(),
            max_images: None,
            max_bytes: None,
            allow_drop_all_bytes: false,
            updated_at: now,
        });
        match rejection {
            MediaRejection::ImageCount { max_images: Some(cap), scope: MediaCapScope::Request }
                if sent.image_count > cap =>
            {
                // The same cap again means the learned limit still let a refused request through.
                let next = if bound.max_images == Some(cap) { (cap - 1).max(1) } else { cap };
                if bound.max_images == Some(next) {
                    return false;
                }
                let bound = RouteMediaBound { max_images: Some(next), updated_at: now, ..bound };
                touch(&mut self.routes, route_id, bound, MAX_ROUTE_ENTRIES);
                true
            }
            MediaRejection::ImageCount { .. } => {
                if sent.image_count > 1 {
                    let key = session_key(session_id, &route_id);
                    let halved = (sent.image_count / 2).max(1);
                    let next = match self.sessions.get(&key).copied() {
                        Some(cap) if halved >= cap => (cap - 1).max(1),
                        _ => halved,
                    };
                    if self.sessions.get(&key) != Some(&next) {
                        touch(&mut self.sessions, key, next, MAX_SESSION_ROUTE_ENTRIES);
                    }
                }
                false
            }
            MediaRejection::PayloadTooLarge => {
                if sent.image_count == 0 {
                    return false;
                }
                let current = self.limits_for(session_id, &route_id, base);
                let halved = (current.max_bytes.min(sent.total_bytes.max(1)) / 2).max(1);
                let next = match bound.max_bytes {
                    Some(cap) if halved >= cap => learned_keep_bytes(cap).max(1),
                    _ => halved,
                };
                if bound.max_bytes == Some(next) {
                    return false;
                }
                let bound = RouteMediaBound {
                    max_bytes: Some(next),
                    allow_drop_all_bytes: bound.allow_drop_all_bytes || sent.image_count <= 1,
                    updated_at: now,
                    ..bound
                };
                touch(&mut self.routes, route_id, bound, MAX_ROUTE_ENTRIES);
                true
            }
        }
    }
}

#[derive(Default)]
struct Saver {
    persistence: Option<Arc<dyn MediaLimitPersistence>>,
    dirty: bool,
    running: bool,
}

struct Inner {
    bounds: Mutex<Bounds>,
    saver: Mutex<Saver>,
    idle: Condvar,
    clock: Arc<dyn Clock>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Inner {
    /// Saves until nothing changed since the last save. One writer runs at a time.
    fn save_all(&self) {
        loop {
            let persistence = {
                let mut saver = lock(&self.saver);
                match saver.persistence.clone().filter(|_| saver.dirty) {
                    Some(persistence) => {
                        saver.dirty = false;
                        persistence
                    }
                    None => {
                        saver.running = false;
                        self.idle.notify_all();
                        return;
                    }
                }
            };
            let routes: Vec<RouteMediaBound> = lock(&self.bounds).routes.values().cloned().collect();
            // A limit that cannot be saved is learned again after a restart.
            drop(persistence.save(&routes));
        }
    }
}

/// `MediaLimitStore`. Clones share one store.
#[derive(Clone)]
pub struct MediaLimitStore(Arc<Inner>);

impl Default for MediaLimitStore {
    fn default() -> Self {
        Self::new(Arc::new(SystemClock::new()))
    }
}

impl MediaLimitStore {
    /// An empty store.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self(Arc::new(Inner { bounds: Mutex::default(), saver: Mutex::default(), idle: Condvar::new(), clock }))
    }

    /// `attachPersistence`: reads the saved route limits, and saves later ones there. Limits
    /// learned since a saved one was written win over it. Call it before any generation starts.
    pub fn attach_persistence(&self, persistence: Arc<dyn MediaLimitPersistence>) {
        let saved = persistence.load().unwrap_or_default();
        lock(&self.0.saver).persistence = Some(persistence);
        let mut bounds = lock(&self.0.bounds);
        for mut row in saved {
            row.max_images = row.max_images.filter(|n| *n >= 1);
            row.max_bytes = row.max_bytes.filter(|n| *n >= 1);
            if row.max_images.is_none() && row.max_bytes.is_none() {
                continue;
            }
            if !row.updated_at.is_finite() {
                row.updated_at = 0.0;
            }
            let key = row.route.key();
            if bounds.routes.get(&key).is_none_or(|local| local.updated_at < row.updated_at) {
                touch(&mut bounds.routes, key, row, MAX_ROUTE_ENTRIES);
            }
        }
    }

    /// Waits for every scheduled save.
    pub fn flush(&self) {
        let mut saver = lock(&self.0.saver);
        while saver.running {
            saver = self.0.idle.wait(saver).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn schedule_save(&self) {
        {
            let mut saver = lock(&self.0.saver);
            if saver.persistence.is_none() {
                return;
            }
            saver.dirty = true;
            if saver.running {
                return;
            }
            saver.running = true;
        }
        let inner = Arc::clone(&self.0);
        let spawned = std::thread::Builder::new().name("media-limits".to_owned()).spawn(move || inner.save_all());
        if spawned.is_err() {
            self.0.save_all();
        }
    }

    /// `limitsFor(sessionId, route)`: the limits a request on `route` is trimmed to.
    pub fn limits_for(&self, session_id: &str, route: &MediaRoute) -> ScreenshotTrimLimits {
        lock(&self.0.bounds).limits_for(session_id, &route.key(), SCREENSHOT_TRIM_LIMITS)
    }

    /// A resolver that reads [`limits_for`](Self::limits_for) each time a request is projected.
    pub fn resolver(&self, session_id: &str, model: &Model) -> MediaLimitsResolver {
        let (store, session_id, route) = (self.clone(), session_id.to_owned(), MediaRoute::for_model(model));
        Arc::new(move || store.limits_for(&session_id, &route))
    }

    /// `recordRejection`: tightens the limits after a classified rejection and returns them.
    pub fn record_rejection(
        &self,
        session_id: &str,
        route: &MediaRoute,
        rejection: MediaRejection,
        sent: InlineMediaMeasurement,
    ) -> ScreenshotTrimLimits {
        self.record_rejection_if(session_id, route, rejection, sent, |_| true)
            .unwrap_or_else(|| self.limits_for(session_id, route))
    }

    /// [`record_rejection`](Self::record_rejection), kept only when `accept` agrees with the new
    /// limits (`snapshot` / `restore` around a tentative update). Other chats never see a
    /// tentative limit.
    pub fn record_rejection_if(
        &self,
        session_id: &str,
        route: &MediaRoute,
        rejection: MediaRejection,
        sent: InlineMediaMeasurement,
        accept: impl FnOnce(ScreenshotTrimLimits) -> bool,
    ) -> Option<ScreenshotTrimLimits> {
        let now = self.0.clock.now_ms() as f64;
        let (limits, route_changed) = {
            let mut bounds = lock(&self.0.bounds);
            let mut next = bounds.clone();
            let route_changed = next.record(session_id, route, rejection, sent, SCREENSHOT_TRIM_LIMITS, now);
            let limits = next.limits_for(session_id, &route.key(), SCREENSHOT_TRIM_LIMITS);
            if !accept(limits) {
                return None;
            }
            *bounds = next;
            (limits, route_changed)
        };
        if route_changed {
            self.schedule_save();
        }
        Some(limits)
    }

    /// `restoreRouteBytes`: drops the route's byte cap after a request without images still came
    /// back too large, so the images were not the cause.
    pub fn restore_route_bytes(&self, route: &MediaRoute) {
        let key = route.key();
        {
            let mut bounds = lock(&self.0.bounds);
            let Some(bound) = bounds.routes.get_mut(&key) else { return };
            if bound.max_bytes.is_none() && !bound.allow_drop_all_bytes {
                return;
            }
            bound.max_bytes = None;
            bound.allow_drop_all_bytes = false;
            bound.updated_at = self.0.clock.now_ms() as f64;
            if bound.max_images.is_none() {
                bounds.routes.shift_remove(&key);
            }
        }
        self.schedule_save();
    }

    /// `clearSession`: forgets the caps guessed for one chat. Route limits stay.
    pub fn clear_session(&self, session_id: &str) {
        let prefix = format!("{session_id}\0");
        lock(&self.0.bounds).sessions.retain(|key, _| !key.starts_with(&prefix));
    }
}

/// `defaultMediaLimitStore`: the process-wide store shared by every chat.
pub fn default_media_limit_store() -> &'static MediaLimitStore {
    static STORE: LazyLock<MediaLimitStore> = LazyLock::new(MediaLimitStore::default);
    &STORE
}
