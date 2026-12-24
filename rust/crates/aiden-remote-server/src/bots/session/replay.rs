//! Framing of one Bot session change, and the bounded journal a reconnecting client resumes from
//! with `Last-Event-ID: <epoch>:<seq>` (revision 74).
//!
//! A frame is rendered per audience, so the journal keeps the change itself, with the state and the
//! issues of its own `seq`, and renders it again for the device that comes back.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use aiden_json::{Object, Value, json};
use aiden_remote_proto::MAX_SAFE_INTEGER;

use super::{
    Audience, BotHandoffAudience, BotLiveProjector, MAX_PENDING_FRAMES, PROTOCOL_VERSION, Subscriber, Subscription,
    access_for_audience, approval_for_audience, bot_ux_entry_visible, handoff_for_audience, sse_frame,
    state_view_for_audience, without_memory_text, without_shared_image, without_submission_id,
};

/// `BOT_SESSION_REPLAY_MAX_FRAMES`: frames one Bot keeps for `Last-Event-ID` reconnects.
pub const BOT_SESSION_REPLAY_MAX_FRAMES: usize = 128;
/// `BOT_SESSION_REPLAY_MAX_BYTES`: bytes those frames may hold together.
pub const BOT_SESSION_REPLAY_MAX_BYTES: usize = 512 * 1024;

/// What a device without the opt-in for a card gets in place of it.
#[derive(Clone)]
pub(super) enum LegacyFrame {
    Entry(Value),
    Snapshot,
}

/// Kinds of change that some audiences read differently.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Entry,
    State,
    Approval,
    Activity,
    Handoff,
    AccessRequest,
    Issues,
    Plan,
    Other,
}

impl Kind {
    fn of(event_type: &str) -> Self {
        match event_type {
            "entry" => Self::Entry,
            "state" => Self::State,
            "approval" => Self::Approval,
            "activity" | "queued" => Self::Activity,
            "handoff" => Self::Handoff,
            "access_request" => Self::AccessRequest,
            "issues" => Self::Issues,
            "plan" => Self::Plan,
            _ => Self::Other,
        }
    }
}

/// One change at one `seq`, with everything its projections read captured when it happened: a later
/// change never leaks into a replayed frame.
struct SessionFrame {
    seq: u64,
    kind: Kind,
    id: String,
    data: Value,
    text: String,
    state: Value,
    legacy_issues: Vec<Value>,
    legacy: Option<LegacyFrame>,
}

impl SessionFrame {
    fn payload(&self, key: &str) -> Value {
        self.data.get("payload").and_then(|payload| payload.get(key)).cloned().unwrap_or(Value::Null)
    }

    /// This frame's `(epoch, seq)` under another type and payload.
    fn as_event(&self, event_type: &str, payload: Value) -> String {
        let mut data = self.data.clone();
        if let Some(obj) = data.as_object_mut() {
            obj.insert("type", event_type.into());
            obj.insert("payload", payload);
        }
        sse_frame(Some(&self.id), event_type, &data)
    }

    /// The state `audience` already holds, under this `seq`: clients refetch on any gap, so a frame
    /// they cannot parse must still arrive as its number.
    fn no_op(&self, audience: &Audience) -> String {
        self.as_event("state", state_view_for_audience(&self.state, BotHandoffAudience { handoffs: audience.handoffs }))
    }

    /// The card a device without its opt-in reads as a line, or as a whole new snapshot.
    fn legacy_view(&self, audience: &Audience, projector: &BotLiveProjector) -> String {
        match &self.legacy {
            Some(LegacyFrame::Snapshot) => projector.snapshot_frame(audience),
            Some(LegacyFrame::Entry(entry)) => self.as_event("entry", json!({ "entry": entry.clone() })),
            None => self.no_op(audience),
        }
    }

    /// `snapshotBarrier`: this audience was sent a snapshot here, which a replay cannot rebuild.
    fn needs_snapshot(&self, audience: &Audience) -> bool {
        matches!(self.legacy, Some(LegacyFrame::Snapshot))
            && match self.kind {
                Kind::AccessRequest => !audience.access_requests,
                Kind::Handoff => !audience.handoffs,
                _ => false,
            }
    }

    fn render(&self, audience: &Audience, projector: &BotLiveProjector) -> String {
        match self.kind {
            Kind::Entry => self.render_entry(audience),
            Kind::Activity if !audience.activity => self.no_op(audience),
            Kind::Plan if !audience.plans => self.no_op(audience),
            Kind::Issues if !audience.issues => self.no_op(audience),
            Kind::Issues if !audience.access_requests => {
                self.as_event("issues", json!({ "issues": self.legacy_issues.clone() }))
            }
            Kind::Approval => {
                let shown = approval_for_audience(
                    &self.payload("approval"),
                    audience.allowed,
                    audience.approval_cards,
                    audience.approval_plain_words,
                );
                self.as_event("approval", json!({ "approval": shown }))
            }
            Kind::AccessRequest if !audience.access_requests => self.legacy_view(audience, projector),
            Kind::AccessRequest => {
                let shown = access_for_audience(&self.payload("accessRequest"), audience.allowed);
                self.as_event("access_request", json!({ "accessRequest": shown }))
            }
            Kind::Handoff if !audience.handoffs => self.legacy_view(audience, projector),
            Kind::Handoff => {
                let shown = handoff_for_audience(&self.payload("handoff"), audience);
                self.as_event("handoff", json!({ "handoff": shown }))
            }
            Kind::State if !audience.handoffs => {
                let payload = self.data.get("payload").cloned().unwrap_or(Value::Null);
                self.as_event("state", state_view_for_audience(&payload, BotHandoffAudience { handoffs: false }))
            }
            _ => self.text.clone(),
        }
    }

    fn render_entry(&self, audience: &Audience) -> String {
        let entry = self.payload("entry");
        let kind = entry.get("type").and_then(Value::as_str);
        let hidden = match kind {
            Some("memory_update" | "routine_proposal") => !audience.cards,
            Some("peer") => !audience.peers,
            _ => false,
        };
        if hidden || !bot_ux_entry_visible(Some(&entry), audience) {
            return self.no_op(audience);
        }
        if kind == Some("shared_image") && !audience.images {
            return self.as_event("entry", json!({ "entry": without_shared_image(&entry) }));
        }
        if kind == Some("memory_update") && !audience.memory_text && entry.get("text").is_some() {
            return self.as_event("entry", json!({ "entry": without_memory_text(&entry) }));
        }
        if audience.activity {
            return self.text.clone();
        }
        // A bubble tagged with its submission id reaches other devices without the key.
        self.as_event("entry", json!({ "entry": without_submission_id(&entry) }))
    }
}

/// The replay journal of one projector, and the audience each device last opened it with.
pub(super) struct SessionReplay {
    frames: VecDeque<Arc<SessionFrame>>,
    bytes: usize,
    /// The lowest `seq` still held; an older cursor needs a snapshot.
    floor: u64,
    audiences: HashMap<String, Audience>,
}

impl Default for SessionReplay {
    fn default() -> Self {
        Self { frames: VecDeque::new(), bytes: 0, floor: 1, audiences: HashMap::new() }
    }
}

impl SessionReplay {
    /// Forget every frame; replay starts again at `floor`.
    pub(super) fn clear(&mut self, floor: u64) {
        self.frames.clear();
        self.bytes = 0;
        self.floor = floor;
    }

    pub(super) fn record_audience(&mut self, device_id: &str, audience: Audience) {
        self.audiences.insert(device_id.to_owned(), audience);
    }

    fn record(&mut self, frame: Arc<SessionFrame>) {
        self.bytes += frame.text.len();
        self.frames.push_back(frame);
        while self.frames.len() > BOT_SESSION_REPLAY_MAX_FRAMES || self.bytes > BOT_SESSION_REPLAY_MAX_BYTES {
            let Some(evicted) = self.frames.pop_front() else { break };
            self.bytes = self.bytes.saturating_sub(evicted.text.len());
            self.floor = self.floor.max(evicted.seq + 1);
        }
    }

    /// Every frame in `(after, head]`, when all of them are held and `audience` may replay them.
    fn since(&self, after: u64, head: u64, audience: &Audience) -> Option<Vec<Arc<SessionFrame>>> {
        let first = after + 1;
        if first < self.floor {
            return None;
        }
        let start = self.frames.iter().position(|frame| frame.seq == first)?;
        let frames: Vec<_> = self.frames.iter().skip(start).cloned().collect();
        let gapless = frames.iter().zip(first..).all(|(frame, seq)| frame.seq == seq);
        let whole = u64::try_from(frames.len()).is_ok_and(|held| held == head - after);
        (gapless && whole && !frames.iter().any(|frame| frame.needs_snapshot(audience))).then_some(frames)
    }
}

/// `parseBotSessionLastEventId`: strictly `<epoch>:<seq>`; anything else resumes nothing.
fn parse_last_event_id(value: &str) -> Option<(&str, u64)> {
    let (epoch, seq) = value.split_once(':')?;
    if epoch.is_empty() || seq.is_empty() || !seq.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let seq = seq.parse::<u64>().ok().filter(|seq| *seq <= MAX_SAFE_INTEGER)?;
    Some((epoch, seq))
}

impl BotLiveProjector {
    /// Number one change, keep it for reconnects and send it to every subscriber.
    pub(super) fn frame(&self, event_type: &str, payload: Value, legacy: Option<LegacyFrame>) {
        let kind = Kind::of(event_type);
        let frame = {
            let mut inner = self.lock();
            inner.seq += 1;
            let id = format!("{}:{}", inner.epoch, inner.seq);
            let mut data = Object::new();
            data.insert("protocolVersion", PROTOCOL_VERSION.into());
            data.insert("botId", self.deps.bot_id.as_str().into());
            data.insert("epoch", inner.epoch.as_str().into());
            data.insert("seq", Value::from(inner.seq as f64));
            data.insert("type", event_type.into());
            data.insert("payload", payload);
            let data = Value::Object(data);
            let frame = Arc::new(SessionFrame {
                seq: inner.seq,
                kind,
                text: sse_frame(Some(&id), event_type, &data),
                id,
                data,
                state: inner.state.clone(),
                legacy_issues: if kind == Kind::Issues { inner.legacy_issues.clone() } else { Vec::new() },
                legacy,
            });
            if !inner.closed {
                inner.replay.record(Arc::clone(&frame));
            }
            frame
        };
        self.broadcast(|audience| frame.render(audience, self));
    }

    /// Render a frame once per kind of audience and queue it for every subscriber.
    pub(super) fn broadcast(&self, render: impl Fn(&Audience) -> String) {
        let subscribers = self.lock().subscribers.clone();
        let mut rendered: Vec<(Audience, String)> = Vec::new();
        for subscriber in subscribers {
            let stalled = subscriber.frames.lock().unwrap_or_else(|e| e.into_inner()).len() >= MAX_PENDING_FRAMES;
            if stalled {
                // A stalled client is dropped; it reconnects and gets a fresh snapshot.
                subscriber.overflowed.store(true, Ordering::SeqCst);
            } else {
                let audience = &subscriber.audience;
                let text = match rendered.iter().find(|(seen, _)| seen == audience) {
                    Some((_, text)) => text.clone(),
                    None => {
                        let text = render(audience);
                        rendered.push((*audience, text.clone()));
                        text
                    }
                };
                subscriber.frames.lock().unwrap_or_else(|e| e.into_inner()).push_back(text);
            }
            subscriber.wake();
        }
    }

    /// Register a subscriber whose first frames bring it to the current `seq`: the ones it missed
    /// after `last_event_id`, or the whole session. `None` once closed.
    pub(super) fn open_subscriber(
        self: &Arc<Self>,
        device_id: &str,
        audience: Audience,
        last_event_id: Option<&str>,
    ) -> Option<(Arc<Subscriber>, Subscription)> {
        let _emit = self.emit();
        if self.is_closed() {
            return None;
        }
        let first =
            self.resume(device_id, &audience, last_event_id).unwrap_or_else(|| vec![self.snapshot_frame(&audience)]);
        let subscriber = Subscriber::new(audience);
        subscriber.frames.lock().unwrap_or_else(|e| e.into_inner()).extend(first);
        let subscription = self.subscribe(Arc::clone(&subscriber));
        Some((subscriber, subscription))
    }

    /// The frames `device_id` missed, when this epoch still holds all of them and the device reads
    /// the session with the same opt-ins as last time.
    fn resume(&self, device_id: &str, audience: &Audience, last_event_id: Option<&str>) -> Option<Vec<String>> {
        let (epoch, after) = parse_last_event_id(last_event_id?)?;
        let missed = {
            let inner = self.lock();
            if epoch != inner.epoch || after > inner.seq || inner.replay.audiences.get(device_id) != Some(audience) {
                return None;
            }
            if after == inner.seq { Vec::new() } else { inner.replay.since(after, inner.seq, audience)? }
        };
        if missed.is_empty() {
            return Some(vec![self.state_frame(audience)]);
        }
        Some(missed.iter().map(|frame| frame.render(audience, self)).collect())
    }

    /// `stateFrameAtCurrentSeq`: the light first frame of a client that missed nothing.
    fn state_frame(&self, audience: &Audience) -> String {
        let inner = self.lock();
        let data = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "botId": self.deps.bot_id.as_str(),
            "epoch": inner.epoch.as_str(),
            "seq": inner.seq as f64,
            "type": "state",
            "payload": state_view_for_audience(&inner.state, BotHandoffAudience { handoffs: audience.handoffs }),
        });
        sse_frame(Some(&format!("{}:{}", inner.epoch, inner.seq)), "state", &data)
    }
}
