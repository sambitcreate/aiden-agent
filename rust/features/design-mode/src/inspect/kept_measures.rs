//! Kept measurements layer, error-card feedback tracker, and post-reload/HMR locator
//! (`renderer/design/kept-measures.tsx`, `renderer/design/app-frame-feedback.ts`).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use aiden_core::{utf16_len, utf16_prefix};
use aiden_design_core::app_bridge_messages::{AppBridgeCommand, AppBridgeMessage};
use aiden_design_core::app_frame_errors::DesignAppFrameError;
use aiden_design_core::bridge_messages::{BridgeLocateItem, DesignBridgeCommand, DesignBridgeMessage};
use aiden_design_core::comments::DesignLocateResult;
use aiden_design_core::measures::{
    DesignMeasure, DesignMeasureEnd, apply_measure_locate, can_keep_measures, measure_locate_items, remove_measure,
    unfound_measure_ends,
};
use aiden_design_core::schema::{DesignCanvas, DesignFrame};

use crate::frame_helpers::frame_probe::{
    FrameCommand, FrameEvent, FrameProbeKind, FrameProbeRegistry, FrameReply, ProbeRegistrationId,
};

use super::SharedProbes;
use super::geometry::{FrameScroll, KeptLabel, MeasureSegment, kept_marks};

/// Below this zoom labels can't be read and frames stop being live (`KEPT_MEASURES_MIN_ZOOM`).
pub const KEPT_MEASURES_MIN_ZOOM: f64 = 0.25;
/// Timeout for a `locate` request (`LOCATE_TIMEOUT_MS`).
pub const LOCATE_TIMEOUT_MS: f64 = 2000.0;
/// Delay after a hot update before re-locating (`HMR_SETTLE_MS`).
pub const HMR_SETTLE_MS: f64 = 250.0;
/// Delay before retrying unfound ends after HMR (`HMR_RETRY_MS`).
pub const HMR_RETRY_MS: f64 = 500.0;

const END_NAME_CHARS: usize = 32;

/// How people read a measurement end in the popover (`endName` in `kept-measures.tsx`): `h1 "Pricing"`.
pub fn format_end_name(end: &DesignMeasureEnd) -> String {
    let text = end.text.trim();
    if text.is_empty() {
        return end.tag.clone();
    }
    if utf16_len(text) > END_NAME_CHARS {
        let prefix = utf16_prefix(text, END_NAME_CHARS - 1).trim_end();
        format!("{} \"{prefix}…\"", end.tag)
    } else {
        format!("{} \"{text}\"", end.tag)
    }
}

/// Tracks which app frames are currently showing their error card (`app-frame-feedback.ts`).
#[derive(Debug, Clone, Default)]
pub struct FrameErrorCards {
    showing: BTreeMap<String, DesignAppFrameError>,
}

impl FrameErrorCards {
    /// Create empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a page error on `frame_id`, showing its error card (`notePageError`).
    pub fn note_page_error(&mut self, frame_id: impl Into<String>, error: DesignAppFrameError) {
        self.showing.insert(frame_id.into(), error);
    }

    /// Hide the error card on `frame_id` (`hideFrameError`).
    pub fn hide(&mut self, frame_id: &str) {
        self.showing.remove(frame_id);
    }

    /// True if `frame_id` currently shows its error card.
    pub fn is_showing(&self, frame_id: &str) -> bool {
        self.showing.contains_key(frame_id)
    }

    /// Reset all error cards.
    pub fn reset(&mut self) {
        self.showing.clear();
    }
}

/// One drawn kept measurement ready to render in the Rune view.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawnKeptMeasure {
    /// Frame id owning this measurement.
    pub frame_id: String,
    /// Composite key `"{frame_id}:{measure_id}"`.
    pub key: String,
    /// Measurement data.
    pub measure: DesignMeasure,
    /// Clipped dimension lines in canvas units.
    pub lines: Vec<MeasureSegment>,
    /// Labels in canvas units (index 0 is the interactive button).
    pub labels: Vec<KeptLabel>,
}

/// A removed measurement record (`(frame_id, measure_id)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedMeasure {
    /// Owning frame id.
    pub frame_id: String,
    /// Removed measurement id.
    pub measure_id: String,
}

/// State of the `KeptMeasures` layer (`kept-measures.tsx`).
#[derive(Clone)]
pub struct KeptMeasuresState {
    /// Current canvas document.
    pub doc: DesignCanvas,
    /// Active page id.
    pub page_id: String,
    /// Current viewport zoom (default `1.0`).
    pub zoom: f64,
    /// Currently entered frame id, if any.
    pub entered: Option<String>,
    /// Frames whose kept measurements step aside (e.g. frame being measured with `⌥`).
    pub hidden_for: BTreeSet<String>,
    /// True when the canvas is hidden behind the stacked Chat pane.
    pub hidden: bool,
    /// True while presenting.
    pub presenting: bool,
    /// Open popover key `"{frame_id}:{measure_id}"`, if any.
    pub open_key: Option<String>,
    /// Frames currently showing an error card.
    pub error_cards: FrameErrorCards,
    /// The same, from the canvas's own feedback store.
    pub error_frames: BTreeSet<String>,
    /// Shared canonical live frame probe registry and scroll offsets.
    pub probes: SharedProbes,
    /// Recorded removals (`onRemove`).
    pub removed: Vec<RemovedMeasure>,
    /// Count of `onClosed` callbacks fired (focus returned to canvas).
    pub closed_count: u32,
}

impl KeptMeasuresState {
    /// Create a new kept-measures layer state for `doc` on `page_id` with a fresh probe registry.
    pub fn new(doc: DesignCanvas, page_id: impl Into<String>) -> Self {
        Self::with_probes(doc, page_id, Rc::new(RefCell::new(FrameProbeRegistry::new())))
    }

    /// Create a new kept-measures layer state sharing the canvas's canonical [`FrameProbeRegistry`].
    pub fn with_probes(doc: DesignCanvas, page_id: impl Into<String>, probes: SharedProbes) -> Self {
        Self {
            doc,
            page_id: page_id.into(),
            zoom: 1.0,
            entered: None,
            hidden_for: BTreeSet::new(),
            hidden: false,
            presenting: false,
            open_key: None,
            error_cards: FrameErrorCards::new(),
            error_frames: BTreeSet::new(),
            probes,
            removed: Vec::new(),
            closed_count: 0,
        }
    }

    /// Compute the list of kept measurements currently drawn on screen, applying visibility,
    /// zoom, error-card, entered, hidden_for, and clipping rules.
    pub fn drawn(&self) -> Vec<DrawnKeptMeasure> {
        if self.presenting || self.hidden || self.zoom < KEPT_MEASURES_MIN_ZOOM {
            return Vec::new();
        }
        let mut out = Vec::new();
        for frame in &self.doc.frames {
            if frame.page_id != self.page_id
                || !can_keep_measures(frame.kind)
                || frame.hidden == Some(true)
                || self.entered.as_deref() == Some(frame.id.as_str())
                || self.hidden_for.contains(&frame.id)
                || self.error_cards.is_showing(&frame.id)
                || self.error_frames.contains(&frame.id)
            {
                continue;
            }
            let Some(measures) = frame.measures.as_deref() else {
                continue;
            };
            if measures.is_empty() {
                continue;
            }
            let scroll: FrameScroll = self.probes.borrow().frame_scroll(&frame.id);
            for measure in measures {
                let marks = kept_marks(frame, measure, scroll);
                if marks.labels.is_empty() {
                    continue;
                }
                out.push(DrawnKeptMeasure {
                    frame_id: frame.id.clone(),
                    key: format!("{}:{}", frame.id, measure.id),
                    measure: measure.clone(),
                    lines: marks.lines,
                    labels: marks.labels,
                });
            }
        }
        out
    }

    /// Synchronize `open_key`: if the open measurement stopped being drawn for any reason,
    /// close the popover permanently so it never reopens by itself when the measurement returns.
    pub fn sync_open_popover(&mut self) {
        let Some(open) = &self.open_key else {
            return;
        };
        let still_shown = self.drawn().iter().any(|d| d.key == *open);
        if !still_shown {
            self.open_key = None;
        }
    }

    /// Open or close the popover for `key`.
    pub fn set_open_key(&mut self, key: Option<String>) {
        self.open_key = key;
        self.sync_open_popover();
    }

    /// Remove `measure_id` from `frame_id`, close popover, record removal, and increment `closed_count`.
    pub fn remove_measure(&mut self, frame_id: &str, measure_id: &str) {
        self.open_key = None;
        self.doc = remove_measure(&self.doc, frame_id, measure_id);
        self.removed.push(RemovedMeasure { frame_id: frame_id.to_owned(), measure_id: measure_id.to_owned() });
        self.closed_count += 1;
    }

    /// Update `hidden` and close popover if hidden.
    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
        self.sync_open_popover();
    }

    /// Update `presenting` and close popover if presenting.
    pub fn set_presenting(&mut self, presenting: bool) {
        self.presenting = presenting;
        self.sync_open_popover();
    }

    /// Update `entered` and close popover if its frame became entered.
    pub fn set_entered(&mut self, entered: Option<String>) {
        self.entered = entered;
        self.sync_open_popover();
    }

    /// Update `hidden_for` and close popover if its frame became hidden_for.
    pub fn set_hidden_for(&mut self, hidden_for: BTreeSet<String>) {
        self.hidden_for = hidden_for;
        self.sync_open_popover();
    }

    /// Update `doc` and close popover if its measurement disappeared.
    pub fn set_doc(&mut self, doc: DesignCanvas) {
        self.doc = doc;
        self.sync_open_popover();
    }

    /// Switch `page_id` and sync popover.
    pub fn set_page_id(&mut self, page_id: impl Into<String>) {
        self.page_id = page_id.into();
        self.sync_open_popover();
    }

    /// Deliver a frame event (`scroll`, `ready`, etc.) to the shared probe registry.
    pub fn deliver_event(&mut self, frame_id: &str, event: &FrameEvent) {
        if let FrameEvent::Ready { page_key } = event {
            self.probes.borrow_mut().set_probe_page_key(frame_id, page_key.clone());
        }
        self.probes.borrow_mut().deliver_frame_event(frame_id, event.clone());
        self.sync_open_popover();
    }

    /// Unregister a frame probe (drops its scroll state!).
    pub fn unregister_probe(&mut self, frame_id: &str, reg_id: ProbeRegistrationId) {
        self.probes.borrow_mut().unregister_frame_probe(frame_id, reg_id);
        self.sync_open_popover();
    }
}

/// Recorded document mutation from [`KeptMeasureLocator`].
#[derive(Debug, Clone, PartialEq)]
pub struct LocatorChange {
    /// Updated document.
    pub doc: DesignCanvas,
    /// `record` undo option (always `false` for locator updates).
    pub record: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct ScheduledLocate {
    due_ms: f64,
    frame_id: String,
    keep_unfound: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct InFlightLocate {
    frame_id: String,
    keep_unfound: bool,
}

/// One page's answer to a locate, for the host to apply to its own document.
#[derive(Debug, Clone)]
pub struct LocatedAnchors {
    /// The frame whose page answered.
    pub frame_id: String,
    /// Where each end is now.
    pub results: HashMap<String, DesignLocateResult>,
    /// Leave ends that weren't found as they are: one more look follows.
    pub keep_unfound: bool,
}

struct SettledLocate {
    request_id: String,
    reply: Option<FrameReply>,
}

/// Re-locates kept measurements on live frames after `ready` and `hmr` (`useKeptMeasureLocator`).
pub struct KeptMeasureLocator {
    /// Current canvas document.
    pub doc: DesignCanvas,
    /// Live frame ids.
    pub live: BTreeSet<String>,
    /// Enabled flag.
    pub enabled: bool,
    /// Shared canonical probe registry.
    pub probes: SharedProbes,
    /// Logical host clock in ms.
    pub now_ms: f64,
    /// Recorded changes applied to `doc` (each with `record = false`).
    pub changes: Vec<LocatorChange>,
    /// The answers behind `changes`, for a host that owns the document.
    pub located: Vec<LocatedAnchors>,

    next_req_seq: u64,
    scheduled: Vec<ScheduledLocate>,
    in_flight: BTreeMap<String, InFlightLocate>,
    settled_queue: Rc<RefCell<Vec<SettledLocate>>>,
}

impl KeptMeasureLocator {
    /// Create a new locator (synchronously active immediately at mount, matching `useLayoutEffect`).
    pub fn new(doc: DesignCanvas, live: BTreeSet<String>, enabled: bool) -> Self {
        Self::with_probes(doc, live, enabled, Rc::new(RefCell::new(FrameProbeRegistry::new())))
    }

    /// Create a new locator sharing the canvas's canonical [`FrameProbeRegistry`].
    pub fn with_probes(doc: DesignCanvas, live: BTreeSet<String>, enabled: bool, probes: SharedProbes) -> Self {
        Self {
            doc,
            live,
            enabled,
            probes,
            now_ms: 0.0,
            changes: Vec::new(),
            located: Vec::new(),
            next_req_seq: 0,
            scheduled: Vec::new(),
            in_flight: BTreeMap::new(),
            settled_queue: Rc::new(RefCell::new(Vec::new())),
        }
    }

    fn frame(&self, frame_id: &str) -> Option<&DesignFrame> {
        self.doc.frames.iter().find(|f| f.id == frame_id)
    }

    /// Drain any locate replies settled through the shared probe registry.
    pub fn poll(&mut self) {
        self.drain_settled();
    }

    /// Deliver a frame event (`ready` locates immediately; `hmr` schedules at +250 ms).
    pub fn deliver_event(&mut self, frame_id: &str, event: &FrameEvent) {
        if let FrameEvent::Ready { page_key } = event {
            self.probes.borrow_mut().set_probe_page_key(frame_id, page_key.clone());
        }
        self.probes.borrow_mut().deliver_frame_event(frame_id, event.clone());
        self.drain_settled();
        self.note_event(frame_id, event);
    }

    /// The same for an event the shared probe registry already delivered.
    pub fn note_event(&mut self, frame_id: &str, event: &FrameEvent) {
        if !self.enabled {
            return;
        }
        match event {
            FrameEvent::Ready { .. } => {
                self.post_locate(frame_id, false);
            }
            FrameEvent::Hmr => {
                self.scheduled.push(ScheduledLocate {
                    due_ms: self.now_ms + HMR_SETTLE_MS,
                    frame_id: frame_id.to_owned(),
                    keep_unfound: true,
                });
            }
            _ => {}
        }
    }

    /// Deliver a frame reply (`anchors`) from `(frame_id, page_key)`.
    /// Replies for an older `page_key` are dropped by [`FrameProbeRegistry::deliver_frame_reply`].
    pub fn deliver_reply(&mut self, frame_id: &str, page_key: &str, reply: FrameReply) {
        self.probes.borrow_mut().deliver_frame_reply(frame_id, page_key, reply);
        self.drain_settled();
    }

    /// Advance the logical clock by `ms`, firing any due HMR settle/retry timers and request timeouts.
    pub fn advance_ms(&mut self, ms: f64) {
        let delta = ms.max(0.0).round() as u64;
        self.probes.borrow_mut().tick(delta);
        self.advance_timers(ms);
    }

    /// Milliseconds until the next scheduled look, if one waits.
    pub fn next_due_ms(&self) -> Option<f64> {
        self.scheduled.iter().map(|s| (s.due_ms - self.now_ms).max(0.0)).reduce(f64::min)
    }

    /// [`Self::advance_ms`] for a host that ticks the shared probe registry itself.
    pub fn advance_timers(&mut self, ms: f64) {
        self.now_ms += ms;
        self.drain_settled();
        if !self.enabled {
            return;
        }
        let mut due = Vec::new();
        let mut remaining = Vec::new();
        for item in self.scheduled.drain(..) {
            if item.due_ms <= self.now_ms {
                due.push(item);
            } else {
                remaining.push(item);
            }
        }
        self.scheduled = remaining;
        for item in due {
            self.post_locate(&item.frame_id, item.keep_unfound);
        }
    }

    fn post_locate(&mut self, frame_id: &str, keep_unfound: bool) {
        let Some(frame) = self.frame(frame_id) else {
            return;
        };
        if !can_keep_measures(frame.kind) || !self.live.contains(frame_id) {
            return;
        }
        let kind = {
            let probes = self.probes.borrow();
            let Some(probe) = probes.frame_probe(frame_id) else {
                return;
            };
            probe.kind
        };
        let items: Vec<BridgeLocateItem> = measure_locate_items(frame)
            .into_iter()
            .map(|item| BridgeLocateItem {
                comment_id: item.comment_id,
                selector: item.selector,
                text: item.text,
                tag: item.tag,
            })
            .collect();
        if items.is_empty() {
            return;
        }
        self.next_req_seq = self.next_req_seq.saturating_add(1);
        let request_id = format!("locate-{}", self.next_req_seq);
        let command = match kind {
            FrameProbeKind::App => {
                FrameCommand::App(AppBridgeCommand::Locate { request_id: request_id.clone(), items })
            }
            FrameProbeKind::File => {
                FrameCommand::Design(DesignBridgeCommand::Locate { request_id: request_id.clone(), items })
            }
        };
        self.in_flight.insert(request_id.clone(), InFlightLocate { frame_id: frame_id.to_owned(), keep_unfound });
        let queue = Rc::clone(&self.settled_queue);
        let req_id_cb = request_id;
        let _ = self.probes.borrow_mut().request_from_frame_with_callback(
            frame_id,
            command,
            LOCATE_TIMEOUT_MS as u64,
            Some(Box::new(move |reply| {
                queue.borrow_mut().push(SettledLocate { request_id: req_id_cb, reply });
            })),
        );
        self.drain_settled();
    }

    fn drain_settled(&mut self) {
        let settled: Vec<SettledLocate> = self.settled_queue.borrow_mut().drain(..).collect();
        for item in settled {
            let Some(meta) = self.in_flight.remove(&item.request_id) else {
                continue;
            };
            let results: HashMap<String, DesignLocateResult> = match item.reply {
                Some(FrameReply::App(AppBridgeMessage::Anchors { results, .. }))
                | Some(FrameReply::Design(DesignBridgeMessage::Anchors { results, .. })) => {
                    results.into_iter().collect()
                }
                _ => continue,
            };
            self.located.push(LocatedAnchors {
                frame_id: meta.frame_id.clone(),
                results: results.clone(),
                keep_unfound: meta.keep_unfound,
            });
            if let Some(idx) = self.doc.frames.iter().position(|f| f.id == meta.frame_id) {
                if let Some(updated_measures) = apply_measure_locate(&self.doc.frames[idx], &results, meta.keep_unfound)
                {
                    let mut next = self.doc.clone();
                    next.frames[idx].measures = Some(updated_measures);
                    self.doc = next.clone();
                    self.changes.push(LocatorChange { doc: next, record: false });
                }
                if meta.keep_unfound {
                    let unfound = unfound_measure_ends(&self.doc.frames[idx], &results);
                    if unfound > 0 {
                        self.scheduled.push(ScheduledLocate {
                            due_ms: self.now_ms + HMR_RETRY_MS,
                            frame_id: meta.frame_id,
                            keep_unfound: false,
                        });
                    }
                }
            }
        }
    }
}
