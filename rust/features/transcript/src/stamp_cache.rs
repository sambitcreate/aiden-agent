//! What lets the transcript list skip work that a frame doesn't change: the row plan, cached
//! while its inputs hold, with a `virtual_rows_version` that changes only when an existing row's
//! key does; and each settled row's memo stamp, so a historical row reuses its subtree while a
//! reply streams below it or the composer takes typing.
//!
//! ## The stamp audit
//!
//! A settled row reuses its subtree only while every input its build reads is unchanged. Its
//! build ([`crate::list`]'s `settled_row` and everything under it) reads:
//!
//! - **Host:** `markdown_theme` (palette, type, syntax colors, reduced motion),
//!   `reduced_motion`, `window_hidden`, `image_actions_offered`, `activity_file_actions`, `body_replacement_slot`
//!   (covered hover cards), `fork_summary_slot` / `fork_summary_fingerprint`,
//!   `attachment_image` (decode state), `svg_drawer` (only for an open code preview),
//!   `transcript_image*` (only for a Markdown image),
//!   `browser_recording_view` and `html_*` (only for recordings and HTML visuals), and `now_ms`
//!   (only while Read Aloud is busy, and in handlers).
//! - **Snapshot:** the message itself, `chat_id`, `can_fork`, `can_fork_with_summary` (with
//!   the fork-summary rows of every message), `unforkable_first_prompt`, `fork_busy_reason`,
//!   `work_details`, `retain_latest_work_details` (with the row's place against the latest
//!   exchange), `lead_chat_label`, `read_aloud`, `failure_actions`, and the streaming visual
//!   ids and subagent runs (only for messages with visuals or subagents).
//! - **Formulas** still being typeset when the row was built ([`aiden_markdown::math::version`]).
//! - **View state:** `copied`, `hover`, `unfolded`, `code_previews`, `grabbed_chip_open`,
//!   `grabbed_chip_details_open`, `open_quote`, `expanded_image`, `image_context_menu`,
//!   `fork_context_menu` (this row's anchor), `file_menu` (when it is this row's), `selected_quote` (whether it is this row's), `fork_summary_open` / `fork_summary_busy`, `images`, `far`,
//!   `sticky_top`, Find (open, query, current match, this row's first match) and this row's
//!   `reasoning`, `activity_choice`, `command_outputs`, `sticky_sections` and `sticky_lives` entries (keyed
//!   `{row}-…`, as [`crate::list::sync`] forgets them).
//!
//! Every one of those is in the stamp, except where the row draws from something a stamp
//! cannot see or whose build has a side effect a reused subtree would skip. Those rows build
//! every frame, as all rows did before ([`settled_row_stamp`] returns `None`):
//!
//! - an image attachment still decoding (the host is asked again each frame, and its answer
//!   changes with no state change);
//! - a Markdown image (`![…](…)`) or an open code preview (an SVG drawing), loaded the same way;
//! - native (local or remote-chat) or HTML visuals, which hide while the live reply draws the
//!   same one, connector calls in a chat with apps, the host's message cards (`message_cards`),
//!   subagent cards (which register themselves as they draw), browser recordings (host-drawn
//!   cards), a provider failure callout, Read Aloud controls (animated
//!   from the clock), and a fork-summary card from a host without a fingerprint.

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::ops::Bound;
use std::rc::Rc;

use aiden_markdown::MarkdownTheme;
use aiden_protocol::{AgentStep, Attachment, AttachmentKind, ChatMessage, ChatRole, GenerationTimeline};

use crate::host::{AttachmentImage, TranscriptHost, TranscriptSnapshot};
use crate::list::{RowPlan, RowSlot};
use crate::ui::TranscriptUi;
use rune::El;

/// Feeds formatted or serialized text straight into a hasher, without building a string.
struct HashWriter<'a>(&'a mut DefaultHasher);

impl std::fmt::Write for HashWriter<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.write(s.as_bytes());
        Ok(())
    }
}

impl std::io::Write for HashWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Ends a streamed field, so neighbouring fields never run together (no UTF-8 text holds it).
const FIELD_END: u8 = 0xff;

/// Hashes `value`'s `Debug` form (for view state without a `Hash` impl).
pub(crate) fn hash_debug(value: &impl std::fmt::Debug, h: &mut DefaultHasher) {
    use std::fmt::Write as _;
    write!(HashWriter(h), "{value:?}").is_ok().hash(h);
    FIELD_END.hash(h);
}

/// Hashes a value's JSON form; `false` when it cannot be serialized (the row then builds).
macro_rules! hash_serde {
    ($value:expr, $h:expr) => {{
        let written = serde_json::to_writer(HashWriter($h), $value).is_ok();
        FIELD_END.hash($h);
        written
    }};
}

/// Bytes of a payload hashed at each end. An attachment's payload is fixed for its id (and its
/// `sha256` when the store recorded one), so its length and ends tell an edit apart without
/// hashing megabytes of image data every frame.
const PAYLOAD_SAMPLE: usize = 64;

fn hash_payload(payload: Option<&str>, h: &mut DefaultHasher) {
    match payload {
        None => 0u8.hash(h),
        Some(p) => {
            1u8.hash(h);
            let bytes = p.as_bytes();
            bytes.len().hash(h);
            if bytes.len() <= PAYLOAD_SAMPLE * 2 {
                bytes.hash(h);
            } else {
                bytes[..PAYLOAD_SAMPLE].hash(h);
                bytes[bytes.len() - PAYLOAD_SAMPLE..].hash(h);
            }
        }
    }
}

/// An attachment's fields and, for an image, what the host draws for it. `false` while the
/// image still decodes: the host's answer changes when it finishes, with no state change.
fn hash_attachment(host: &dyn TranscriptHost, a: &Attachment, h: &mut DefaultHasher) -> bool {
    a.id.hash(h);
    a.name.hash(h);
    a.mime_type.hash(h);
    a.kind.hash(h);
    a.size.to_bits().hash(h);
    a.sha256.hash(h);
    a.width.map(f64::to_bits).hash(h);
    a.height.map(f64::to_bits).hash(h);
    a.url.hash(h);
    hash_payload(a.data.as_deref(), h);
    hash_payload(a.text.as_ref().map(|t| t.as_str()), h);
    if !hash_serde!(&a.extra, h) {
        return false;
    }
    if a.kind == AttachmentKind::Image {
        match host.attachment_image(a) {
            AttachmentImage::Pending => return false,
            AttachmentImage::Ready(image) => {
                1u8.hash(h);
                image.id().hash(h);
            }
            AttachmentImage::Failed => 2u8.hash(h),
        }
    }
    true
}

fn has_recording(timeline: Option<&GenerationTimeline>) -> bool {
    timeline.is_some_and(|tl| {
        tl.steps
            .iter()
            .any(|s| matches!(s, AgentStep::Tool(t) if aiden_transcript_core::timeline::recording(t).is_some()))
    })
}

fn has_connector_call(timeline: Option<&GenerationTimeline>) -> bool {
    timeline.is_some_and(|tl| tl.steps.iter().any(|s| matches!(s, AgentStep::Tool(t) if t.tool_name.contains("__"))))
}

/// Everything a saved message contributes to its row. `false` when the row must build.
fn hash_message(host: &dyn TranscriptHost, m: &ChatMessage, h: &mut DefaultHasher) -> bool {
    m.id.hash(h);
    let role: u8 = match m.role {
        ChatRole::User => 0,
        ChatRole::Assistant => 1,
        ChatRole::System => 2,
    };
    role.hash(h);
    m.content.hash(h);
    m.created_at.to_bits().hash(h);
    m.model.hash(h);
    m.reasoning.hash(h);
    if !(hash_serde!(&m.skill, h)
        && hash_serde!(&m.hook_blocked, h)
        && hash_serde!(&m.timeline, h)
        && hash_serde!(&m.turn_stats, h)
        && hash_serde!(&m.extra, h))
    {
        return false;
    }
    let attachments = m.attachments.as_deref().unwrap_or_default();
    attachments.len().hash(h);
    attachments.iter().all(|a| hash_attachment(host, a, h))
}

/// Hashes `map`'s entries keyed `{prefix}…` (a row's own disclosure state).
fn hash_prefixed<V>(
    map: &BTreeMap<String, V>,
    prefix: &str,
    h: &mut DefaultHasher,
    mut each: impl FnMut(&V, &mut DefaultHasher),
) {
    let mut n = 0usize;
    for (k, v) in map.range::<str, _>((Bound::Included(prefix), Bound::Unbounded)) {
        if !k.starts_with(prefix) {
            break;
        }
        k.hash(h);
        each(v, h);
        n += 1;
    }
    n.hash(h);
}

/// The view state every settled row may read, hashed once per view build.
fn hash_shared_ui(ui: &TranscriptUi, h: &mut DefaultHasher) {
    ui.copied.as_ref().map(|(k, _)| k).hash(h);
    ui.turn_checkpoints.hash(h);
    hash_debug(&ui.hover, h);
    ui.unfolded.hash(h);
    ui.code_previews.hash(h);
    ui.grabbed_chip_open.hash(h);
    ui.grabbed_chip_details_open.hash(h);
    ui.open_quote.as_ref().map(|open| &open.card_key).hash(h);
    ui.expanded_image.as_ref().map(|e| (&e.chat_id, &e.attachment_id, &e.name)).hash(h);
    ui.mermaid_lightbox.as_ref().map(|m| (&m.doc_key, m.block)).hash(h);
    ui.image_context_menu
        .as_ref()
        .map(|c| (&c.anchor_key, c.x.to_bits(), c.y.to_bits(), c.highlighted, &c.image.attachment_id))
        .hash(h);
    ui.fork_summary_open.hash(h);
    ui.fork_summary_busy.hash(h);
    for ((scope, src), entry) in &ui.images {
        scope.hash(h);
        src.hash(h);
        (entry.consent.loading, entry.consent.loaded, &entry.consent.error).hash(h);
        entry.image.as_ref().map(|i| (i.id(), i.is_ready(), i.error().is_some())).hash(h);
    }
    ui.far.hash(h);
    ui.sticky_top.get().to_bits().hash(h);
    ui.find.open.hash(h);
    if ui.find.open {
        ui.find.query.text.hash(h);
        ui.find.current.hash(h);
    }
}

/// The view state shared by all rows that can change which text a settled row holds. A row's own
/// disclosures are in its stamp; what only moves or paints it (hover, the current match) is not
/// here, so a scan for matches keeps its counts over it.
fn hash_find_shared_ui(ui: &TranscriptUi, h: &mut DefaultHasher) {
    ui.unfolded.hash(h);
    ui.copied.as_ref().map(|(k, _)| k).hash(h);
    for ((scope, src), entry) in &ui.images {
        scope.hash(h);
        src.hash(h);
        (entry.consent.loading, entry.consent.loaded, &entry.consent.error).hash(h);
        entry.image.as_ref().map(|i| (i.is_ready(), i.error().is_some())).hash(h);
    }
    ui.fork_summary_open.hash(h);
    ui.fork_summary_busy.hash(h);
    ui.code_previews.hash(h);
}

/// `TimelineRowCtx`: what every settled row's stamp shares, computed once per view build.
pub(crate) struct TimelineRowCtx {
    shared: u64,
    /// The stamps are for counting matches: a row's place among them is left out.
    for_find: bool,
    /// `Some(first_user_index)` when the chat offers fork-with-summary (O(1) equivalent of
    /// `forkSummaryRows`, without allocating a per-message `HashSet<String>` every pass).
    summary_first_user: Option<Option<usize>>,
    /// The host fingerprints its fork-summary cards (it is in `shared`).
    fork_summary_fingerprinted: bool,
}

impl TimelineRowCtx {
    pub(crate) fn new(host: &dyn TranscriptHost, theme: &MarkdownTheme) -> Self {
        Self::build(host, theme, false)
    }

    /// For the Find scan: a stamp that holds while a row's text does.
    pub(crate) fn for_find(host: &dyn TranscriptHost, theme: &MarkdownTheme) -> Self {
        Self::build(host, theme, true)
    }

    fn build(host: &dyn TranscriptHost, theme: &MarkdownTheme, for_find: bool) -> Self {
        let snap = host.transcript();
        let ui = host.transcript_ui();
        let mut h = DefaultHasher::new();
        hash_debug(theme, &mut h);
        host.reduced_motion().hash(&mut h);
        host.window_hidden().hash(&mut h);
        host.image_actions_offered().hash(&mut h);
        host.activity_file_actions().hash(&mut h);
        host.body_replacement_slot().is_some().hash(&mut h);
        let fork_summary_fp = host.fork_summary_fingerprint();
        fork_summary_fp.hash(&mut h);
        snap.chat_id.hash(&mut h);
        snap.can_fork.hash(&mut h);
        snap.can_fork_with_summary.hash(&mut h);
        snap.turn_checkpoints.hash(&mut h);
        snap.unforkable_first_prompt.hash(&mut h);
        snap.fork_busy_reason.hash(&mut h);
        hash_debug(&snap.work_details, &mut h);
        snap.retain_latest_work_details.hash(&mut h);
        snap.lead_chat_label.hash(&mut h);
        snap.subagents_enabled.hash(&mut h);
        if for_find {
            hash_find_shared_ui(ui, &mut h);
        } else {
            hash_shared_ui(ui, &mut h);
        }
        Self {
            shared: h.finish(),
            for_find,
            summary_first_user: snap
                .can_fork_with_summary
                .then(|| snap.messages.iter().position(|m| m.role == ChatRole::User)),
            fork_summary_fingerprinted: fork_summary_fp.is_some(),
        }
    }

    pub(crate) fn summary_first_user(&self) -> Option<Option<usize>> {
        self.summary_first_user
    }
}

/// The memo stamp of the settled row `key` drawing `messages[index]`: it changes whenever
/// anything the row's build reads does. `None` when the row must build every frame (see the
/// module docs).
pub(crate) fn settled_row_stamp(
    host: &dyn TranscriptHost,
    ctx: &TimelineRowCtx,
    plan: &RowPlan,
    index: usize,
    key: &str,
) -> Option<u64> {
    let snap = host.transcript();
    let ui = host.transcript_ui();
    let message = snap.messages.get(index)?;
    let prefix = format!("{key}-");
    let static_row = message.provider_failure.is_none()
        && !["uiVisuals", "visuals", "htmlArtifacts", "subagents", "appPanels", "appProposals"]
            .iter()
            .any(|k| message.extra.contains_key(*k))
        && !snap.read_aloud.as_ref().is_some_and(|ra| ra.message_id == message.id)
        && !message.content.contains("![")
        && !has_recording(message.timeline.as_ref())
        && !(ui.mcp_apps.has_apps(&snap.chat_id) && has_connector_call(message.timeline.as_ref()))
        && !ui.code_previews.iter().any(|(doc, _)| doc.starts_with(&prefix))
        && (ctx.fork_summary_fingerprinted || host.fork_summary_slot(&message.id).is_none());
    if !static_row {
        return None;
    }
    let mut h = DefaultHasher::new();
    ctx.shared.hash(&mut h);
    key.hash(&mut h);
    // Formulas show their source until they are typeset off this thread.
    aiden_markdown::math::version(key).hash(&mut h);
    if !hash_message(host, message, &mut h) {
        return None;
    }
    (snap.retain_latest_work_details && index >= plan.latest_exchange_start).hash(&mut h);
    let offer = crate::list::fork_offer(snap, index, message, ctx.summary_first_user());
    offer.as_ref().map(|o| (&o.message_id, o.position, &o.busy_reason, o.can_summarize)).hash(&mut h);
    hash_prefixed(&ui.reasoning, &prefix, &mut h, hash_debug);
    hash_prefixed(&ui.activity_choice, &prefix, &mut h, |c, h| c.hash(h));
    hash_prefixed(&ui.command_outputs, &prefix, &mut h, |p, h| (p.id(), p.revision).hash(h));
    hash_prefixed(&ui.sticky_sections, &prefix, &mut h, hash_debug);
    hash_prefixed(&ui.sticky_lives.borrow(), &prefix, &mut h, |_, _| {});
    if ctx.for_find {
        return Some(h.finish());
    }
    ui.find.open.then(|| ui.find.row_start(key)).hash(&mut h);
    ui.selected_quote.as_ref().is_some_and(|selected| selected.row_key == key).hash(&mut h);
    Some(&ui.file_menu).filter(|m| m.open.as_deref().is_some_and(|row| row.starts_with(&prefix))).hash(&mut h);
    let anchor = format!("{key}-fork-menu-anchor");
    ui.fork_context_menu
        .as_ref()
        .filter(|c| c.anchor_key == anchor)
        .map(|c| (c.x.to_bits(), c.y.to_bits()))
        .hash(&mut h);
    Some(h.finish())
}

/// The plan's inputs, kept to compare exactly (no hash can collide into a stale plan).
struct PlanInputs {
    chat_id: String,
    messages: Vec<(String, u8)>,
    handoff: Option<String>,
    visible: bool,
    live_run: Option<(String, Option<String>)>,
    handed_off: BTreeMap<String, String>,
    live_key: Option<(String, String)>,
    settled_reply_keys: BTreeSet<String>,
}

fn role_tag(role: &ChatRole) -> u8 {
    match role {
        ChatRole::User => 0,
        ChatRole::Assistant => 1,
        ChatRole::System => 2,
    }
}

impl PlanInputs {
    fn of(snap: &TranscriptSnapshot, visible: bool, ui: &TranscriptUi) -> Self {
        Self {
            chat_id: snap.chat_id.clone(),
            messages: snap.messages.iter().map(|m| (m.id.clone(), role_tag(&m.role))).collect(),
            handoff: snap.persisted_handoff_message_id.clone(),
            visible,
            live_run: ui.live_run.clone(),
            handed_off: ui.handed_off.clone(),
            live_key: ui.live_key.clone(),
            settled_reply_keys: ui.settled_reply_keys.clone(),
        }
    }

    fn holds(&self, snap: &TranscriptSnapshot, visible: bool, ui: &TranscriptUi) -> bool {
        self.visible == visible
            && self.chat_id == snap.chat_id
            && self.handoff == snap.persisted_handoff_message_id
            && self.live_run == ui.live_run
            && self.live_key == ui.live_key
            && self.messages.len() == snap.messages.len()
            && self.messages.iter().zip(&snap.messages).all(|((id, role), m)| *role == role_tag(&m.role) && *id == m.id)
            && self.handed_off == ui.handed_off
            && self.settled_reply_keys == ui.settled_reply_keys
    }
}

struct PlanEntry {
    inputs: PlanInputs,
    plan: Rc<RowPlan>,
    version: u64,
}

/// Recent chats' row plans kept for warm A <-> B switching.
const KEPT_PLANS: usize = 4;

thread_local! {
    static PLAN_CACHE: RefCell<VecDeque<PlanEntry>> = const { RefCell::new(VecDeque::new()) };
    static PLAN_HOOK_REGISTERED: Cell<bool> = const { Cell::new(false) };
    /// The last `virtual_rows_version` handed out; a new one never repeats an old one.
    static PLAN_EPOCH: Cell<u64> = const { Cell::new(0) };
}

/// The rest hook: an idle window keeps no plan (the next frame plans again).
fn rest_plan_cache() {
    PLAN_CACHE.with_borrow_mut(VecDeque::clear);
}

/// Whether `new`'s keys start with all of `old`'s, in order (rows only appended).
fn extends(old: &[RowSlot], new: &[RowSlot]) -> bool {
    new.len() >= old.len() && old.iter().zip(new).all(|(a, b)| a.key() == b.key())
}

/// [`crate::list::plan_rows_with_timeline`], reused while its inputs hold, and the list's
/// `virtual_rows_version`.
///
/// The version is an epoch: it stays while each new plan of the same chat only appends rows to
/// the last one (so `virtual_rows_append_only` reads just the new keys) and moves on when any
/// existing row's key changes (a reorder, a removal, a key handed over) or another chat opens. Every plan given one
/// epoch extends every earlier plan given it, so a list that saw a version saw a prefix of the
/// keys that version now stands for, as `virtual_rows_version` requires.
pub(crate) fn plan_rows_cached(
    snap: &TranscriptSnapshot,
    timeline: Option<&GenerationTimeline>,
    ui: &TranscriptUi,
) -> (Rc<RowPlan>, u64) {
    let visible = crate::list::live_visible_with_timeline(snap, timeline);
    let hit = PLAN_CACHE.with_borrow_mut(|c| {
        let pos = c.iter().position(|e| e.inputs.holds(snap, visible, ui))?;
        let entry = c.remove(pos)?;
        let out = (entry.plan.clone(), entry.version);
        c.push_front(entry);
        Some(out)
    });
    if let Some(hit) = hit {
        return hit;
    }
    let plan = Rc::new(crate::list::plan_rows_with_timeline(snap, timeline, ui));
    let version = PLAN_CACHE.with_borrow_mut(|c| {
        let prev = c.iter().position(|e| e.inputs.chat_id == snap.chat_id).and_then(|pos| c.remove(pos));
        let kept = prev.as_ref().filter(|e| extends(&e.plan.rows, &plan.rows)).map(|e| e.version);
        let version = kept.unwrap_or_else(|| {
            let next = PLAN_EPOCH.get().wrapping_add(1);
            PLAN_EPOCH.set(next);
            next
        });
        c.push_front(PlanEntry { inputs: PlanInputs::of(snap, visible, ui), plan: plan.clone(), version });
        c.truncate(KEPT_PLANS);
        if !PLAN_HOOK_REGISTERED.replace(true) {
            rune::register_thread_rest_hook(rest_plan_cache);
        }
        version
    });
    (plan, version)
}

// ---- Find fingerprint helpers (used by `list::find_fingerprint`) ----

pub(crate) fn hash_el_text(el: El, hasher: &mut DefaultHasher) {
    let cell = std::cell::RefCell::new(hasher);
    let _ = el.highlight_texts(move |s| {
        s.hash(&mut **cell.borrow_mut());
        Vec::new()
    });
}

/// Directly hashes a JSON value without serializing it to formatted UTF-8 text.
fn hash_json_value(value: &aiden_protocol::Value, hasher: &mut DefaultHasher) {
    match value {
        aiden_protocol::Value::Null => 0u8.hash(hasher),
        aiden_protocol::Value::Bool(b) => {
            1u8.hash(hasher);
            b.hash(hasher);
        }
        aiden_protocol::Value::Number(n) => {
            2u8.hash(hasher);
            n.to_bits().hash(hasher);
        }
        aiden_protocol::Value::String(s) => {
            3u8.hash(hasher);
            s.hash(hasher);
        }
        aiden_protocol::Value::Array(items) => {
            4u8.hash(hasher);
            items.len().hash(hasher);
            for item in items {
                hash_json_value(item, hasher);
            }
        }
        aiden_protocol::Value::Object(map) => {
            5u8.hash(hasher);
            map.len().hash(hasher);
            for (k, v) in map {
                k.hash(hasher);
                hash_json_value(v, hasher);
            }
        }
    }
}

pub(crate) fn hash_json(value: Option<&aiden_protocol::Value>, hasher: &mut DefaultHasher) {
    match value {
        Some(v) => {
            1u8.hash(hasher);
            hash_json_value(v, hasher);
        }
        None => 0u8.hash(hasher),
    }
}

/// An attachment's name and, for one that draws inline, whether its image decoded: a failed
/// decode turns the picture into a file card whose name Find counts.
pub(crate) fn hash_attachments(host: &dyn TranscriptHost, attachments: &[Attachment], hasher: &mut DefaultHasher) {
    attachments.len().hash(hasher);
    for a in attachments {
        a.id.hash(hasher);
        a.name.hash(hasher);
        if crate::attachments::shows_inline(a) {
            let state: u8 = match host.attachment_image(a) {
                AttachmentImage::Pending => 0,
                AttachmentImage::Ready(_) => 1,
                AttachmentImage::Failed => 2,
            };
            state.hash(hasher);
        }
    }
}

pub(crate) fn hash_timeline(tl: &GenerationTimeline, hasher: &mut DefaultHasher) {
    std::mem::discriminant(&tl.status).hash(hasher);
    tl.claim_check.is_some().hash(hasher);
    tl.steps.len().hash(hasher);
    for step in &tl.steps {
        match step {
            AgentStep::Tool(t) => {
                0u8.hash(hasher);
                t.id.hash(hasher);
                t.tool_name.hash(hasher);
                t.label.hash(hasher);
                t.target.hash(hasher);
                std::mem::discriminant(&t.status).hash(hasher);
                t.finished_at.is_some().hash(hasher);
                if let Some(lc) = &t.line_changes {
                    lc.additions.to_bits().hash(hasher);
                    lc.deletions.to_bits().hash(hasher);
                }
                t.detail.hash(hasher);
                hash_json(t.extra.get("producedFile"), hasher);
                hash_json(t.extra.get("questionnaire"), hasher);
            }
            AgentStep::Thinking(t) => {
                1u8.hash(hasher);
                t.id.hash(hasher);
                t.finished_at.is_some().hash(hasher);
                t.reasoning_start_offset.map(f64::to_bits).hash(hasher);
                t.reasoning_end_offset.map(f64::to_bits).hash(hasher);
                t.duration_ms.map(f64::to_bits).hash(hasher);
            }
        }
    }
}

pub(crate) fn hash_find_ui_state(ui: &TranscriptUi, hasher: &mut DefaultHasher) {
    for (k, r) in &ui.reasoning {
        k.hash(hasher);
        std::mem::discriminant(&r.phase).hash(hasher);
    }
    ui.activity_choice.hash(hasher);
    for (k, p) in &ui.command_outputs {
        (k, p.id(), p.revision).hash(hasher);
    }
    for (k, r) in &ui.reveal {
        k.hash(hasher);
        r.gate.text.len().hash(hasher);
    }
    hash_find_shared_ui(ui, hasher);
}

/// Sentinel fingerprint when the find query is blank (matches are always empty).
const EMPTY_FIND_FINGERPRINT: u64 = 0x454d_5054_595f_4650;

/// Cheap content fingerprint of everything that affects Find-in-chat matches, so [`crate::list::sync_with_tx`]
/// rescans only when the transcript or query actually changed (mirroring React's `MutationObserver`).
pub(crate) fn find_fingerprint<H: TranscriptHost + 'static>(
    host: &H,
    snap: &TranscriptSnapshot,
    live_tl: Option<&GenerationTimeline>,
    plan: &RowPlan,
) -> (u64, bool) {
    let ui = host.transcript_ui();
    if ui.find.query.text.trim().is_empty() {
        return (EMPTY_FIND_FINGERPRINT, false);
    }
    let mut h = DefaultHasher::new();
    ui.find.query.text.hash(&mut h);
    if let Some(rev) = host.transcript_find_revision() {
        1u8.hash(&mut h);
        rev.hash(&mut h);
        snap.chat_id.hash(&mut h);
        if let Some(fp) = host.fork_summary_fingerprint() {
            1u8.hash(&mut h);
            fp.hash(&mut h);
        } else {
            0u8.hash(&mut h);
        }
        hash_find_ui_state(ui, &mut h);
        if plan.rows.is_empty() {
            if let Some(empty_fp) = host.empty_state_fingerprint() {
                2u8.hash(&mut h);
                empty_fp.hash(&mut h);
            } else if let Some(empty) = host.empty_state_slot() {
                1u8.hash(&mut h);
                hash_el_text(empty, &mut h);
            }
        }
        return (h.finish(), false);
    }
    2u8.hash(&mut h);
    snap.chat_id.hash(&mut h);
    std::mem::discriminant(&snap.work_details).hash(&mut h);
    snap.retain_latest_work_details.hash(&mut h);
    snap.can_fork.hash(&mut h);
    snap.can_fork_with_summary.hash(&mut h);
    snap.turn_checkpoints.hash(&mut h);
    snap.fork_busy_reason.hash(&mut h);
    snap.lead_chat_label.hash(&mut h);
    snap.stream_complete.hash(&mut h);
    snap.persisted_handoff_message_id.hash(&mut h);
    snap.streaming_text.hash(&mut h);
    snap.streaming_reasoning.hash(&mut h);
    hash_attachments(host, &snap.streaming_artifacts, &mut h);
    snap.error.hash(&mut h);
    if let Some(int) = &snap.interrupted {
        1u8.hash(&mut h);
        int.busy.hash(&mut h);
        int.approval_summaries.hash(&mut h);
    } else {
        0u8.hash(&mut h);
    }
    if let Some(act) = &snap.agent_activity {
        1u8.hash(&mut h);
        std::mem::discriminant(&act.phase).hash(&mut h);
        act.label.hash(&mut h);
        act.can_retry_now.hash(&mut h);
    } else {
        0u8.hash(&mut h);
    }
    if let Some(fa) = &snap.failure_actions {
        1u8.hash(&mut h);
        fa.message_id.hash(&mut h);
        fa.busy.hash(&mut h);
        fa.switch_model.hash(&mut h);
    } else {
        0u8.hash(&mut h);
    }
    let fork_summary_fp = host.fork_summary_fingerprint();
    if let Some(fp) = fork_summary_fp {
        1u8.hash(&mut h);
        fp.hash(&mut h);
    } else {
        0u8.hash(&mut h);
    }
    snap.messages.len().hash(&mut h);
    for m in &snap.messages {
        m.id.hash(&mut h);
        role_tag(&m.role).hash(&mut h);
        m.content.hash(&mut h);
        m.reasoning.hash(&mut h);
        m.model.hash(&mut h);
        hash_json(m.turn_stats.as_ref(), &mut h);
        hash_json(m.provider_failure.as_ref(), &mut h);
        hash_json(m.skill.as_ref(), &mut h);
        m.hook_blocked.as_ref().map(|b| b.reason.as_str()).hash(&mut h);
        hash_attachments(host, m.attachments.as_deref().unwrap_or_default(), &mut h);
        for key in ["visualSnapshots", "uiVisuals", "htmlArtifacts", "turnCheckpoint"] {
            hash_json(m.extra.get(key), &mut h);
        }
        if let Some(tl) = &m.timeline {
            1u8.hash(&mut h);
            hash_timeline(tl, &mut h);
        } else {
            0u8.hash(&mut h);
        }
        m.extra.get("inputSource").and_then(|v| v.as_str()).hash(&mut h);
        m.extra.get("fromLeadChat").and_then(|v| v.as_bool()).hash(&mut h);
        if fork_summary_fp.is_none()
            && let Some(card) = host.fork_summary_slot(&m.id)
        {
            1u8.hash(&mut h);
            hash_el_text(card, &mut h);
        }
    }
    if let Some(tl) = live_tl {
        1u8.hash(&mut h);
        hash_timeline(tl, &mut h);
    } else {
        0u8.hash(&mut h);
    }
    hash_find_ui_state(ui, &mut h);
    if plan.rows.is_empty() {
        if let Some(empty_fp) = host.empty_state_fingerprint() {
            2u8.hash(&mut h);
            empty_fp.hash(&mut h);
        } else if let Some(empty) = host.empty_state_slot() {
            1u8.hash(&mut h);
            hash_el_text(empty, &mut h);
        }
    }
    (h.finish(), true)
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "tests fail loudly")]
mod tests {
    use aiden_rune_test::Harness;
    use serde_json::json;

    use super::*;
    use crate::fakes::{FakeHost, solid_image};

    /// A prompt, its reply (with reasoning and a drawn image), a long prompt that folds, and a
    /// second reply. The host fingerprints fork summaries, so `fork_summary_slot` is asked once
    /// per settled-row build and nowhere else: [`builds`] counts them.
    fn conversation() -> FakeHost {
        let long = (0..30).map(|i| format!("Line {i} of the pasted log")).collect::<Vec<_>>().join("\n");
        let mut host = FakeHost::new(
            "memo-chat",
            FakeHost::messages(json!([
                {"id": "u1", "role": "user", "content": "Plan the release notes", "createdAt": 1},
                {
                    "id": "a1", "role": "assistant", "content": "Release notes drafted for review.",
                    "reasoning": "Weighing what the release changed.", "createdAt": 2,
                    "attachments": [{
                        "id": "img-1", "name": "chart.png", "mimeType": "image/png", "kind": "image",
                        "size": 12, "data": "iVBORw0KGgo="
                    }]
                },
                {"id": "u2", "role": "user", "content": long, "createdAt": 3},
                {"id": "a2", "role": "assistant", "content": "A second reply about the build.", "createdAt": 4},
            ])),
        );
        host.reduced = true;
        host.fork_summary_fp = Some(1);
        host.images.insert("img-1".to_owned(), Some(solid_image(8, 8)));
        host
    }

    fn mount(mut host: FakeHost) -> Harness<FakeHost> {
        crate::sync(&mut host);
        let mut h = Harness::mount(host, |s, cx| crate::view(s, cx), (900.0, 2400.0), false);
        h.settle();
        h
    }

    fn builds(h: &Harness<FakeHost>) -> usize {
        h.state().fork_summary_calls.get()
    }

    /// A frame with no state change: every settled row is reused.
    fn idle_frame(h: &mut Harness<FakeHost>) {
        h.update(|_, _| {});
    }

    fn marks(h: &Harness<FakeHost>) -> Vec<String> {
        h.elements().into_iter().filter(|e| e.role == "mark").filter_map(|e| e.text).collect()
    }

    #[test]
    fn settled_rows_are_reused_while_a_reply_streams_below_them() {
        let mut h = mount(conversation());
        idle_frame(&mut h);
        let settled = builds(&h);
        idle_frame(&mut h);
        assert_eq!(builds(&h), settled, "an idle frame builds no settled row");
        for i in 1..=6 {
            h.update(|s, _| {
                s.snapshot.streaming_text = Some("streamed word ".repeat(i));
                crate::sync(s);
            });
        }
        assert_eq!(builds(&h), settled, "streamed tokens build no settled row");
        let texts: Vec<String> = h.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t.contains("streamed word")), "the live reply draws: {texts:?}");
        assert!(texts.iter().any(|t| t.contains("Release notes drafted")), "the settled reply stays: {texts:?}");
    }

    #[test]
    fn copy_feedback_reaches_a_reused_settled_row_at_once() {
        let mut h = mount(conversation());
        idle_frame(&mut h);
        let status = |h: &Harness<FakeHost>| h.by_key("reply:u1-actions-copy-status").and_then(|n| n.info.label);
        assert_eq!(status(&h).as_deref().unwrap_or(""), "");
        let before = builds(&h);
        assert!(h.click("reply:u1-actions-copy"), "the copy button is on screen");
        assert_eq!(status(&h).as_deref(), Some(crate::strings::COPIED_ANNOUNCEMENT));
        assert!(builds(&h) > before, "the copied row built again");
        h.update(|s, _| s.ui.copied = None);
        assert_eq!(status(&h).as_deref().unwrap_or(""), "", "the check reverts when the copy expires");
    }

    #[test]
    fn unfolding_a_long_prompt_and_opening_reasoning_update_reused_rows() {
        let mut h = mount(conversation());
        idle_frame(&mut h);
        let expanded = |h: &Harness<FakeHost>, key: &str| h.by_key(key).and_then(|n| n.info.expanded);
        assert_eq!(expanded(&h, "message:u2-fold"), Some(false));
        assert!(h.click("message:u2-fold"));
        assert_eq!(expanded(&h, "message:u2-fold"), Some(true), "the prompt unfolds at once");

        assert_eq!(expanded(&h, "reply:u1-reasoning-header"), Some(false));
        assert!(h.click("reply:u1-reasoning-header"));
        h.settle();
        assert_eq!(expanded(&h, "reply:u1-reasoning-header"), Some(true), "the reasoning opens at once");
        let texts: Vec<String> = h.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t.contains("Weighing what the release changed")), "{texts:?}");
        // Only the disclosure's own state changes (as a keyboard toggle or a sync would).
        h.update(|s, _| s.ui.toggle_reasoning("reply:u1-reasoning", false, 0.0));
        assert_eq!(expanded(&h, "reply:u1-reasoning-header"), Some(false), "the reasoning closes at once");
    }

    #[test]
    fn hovering_a_reused_row_attaches_its_tooltip() {
        let mut h = mount(conversation());
        idle_frame(&mut h);
        let help = |h: &Harness<FakeHost>| h.by_key("reply:u2-actions-copy").and_then(|n| n.info.help);
        assert_eq!(help(&h), None, "no tooltip before the pointer arrives");
        assert!(h.hover("reply:u2-actions-copy"));
        assert!(help(&h).is_some(), "the tooltip attaches on hover");
    }

    #[test]
    fn find_paints_and_clears_matches_in_reused_rows() {
        let mut h = mount(conversation());
        idle_frame(&mut h);
        assert!(marks(&h).is_empty());
        h.update(|s, tx| s.ui.find.open(tx));
        h.focus(crate::chat_find_bar::CHAT_FIND_INPUT_KEY);
        h.type_text("release");
        h.settle();
        // `findChatMatches` (`renderer/lib/chat-find.ts:58`) walks every message's text.
        assert_eq!(marks(&h), ["release", "Release"], "the prompt's match and the reply's are painted");
        h.type_text(" notes");
        h.settle();
        assert_eq!(marks(&h), ["release notes", "Release notes"], "a longer query repaints the row");
        h.update(|s, tx| s.ui.find.close(tx));
        h.settle();
        assert!(marks(&h).is_empty(), "closing Find clears every row's paint");
    }

    #[test]
    fn find_marks_the_matches_of_a_reply_drawn_before_find_opened() {
        let mut h = mount(conversation());
        idle_frame(&mut h);
        h.update(|s, tx| s.ui.find.open(tx));
        h.focus(crate::chat_find_bar::CHAT_FIND_INPUT_KEY);
        h.type_text("about the build");
        h.settle();
        assert_eq!(marks(&h), ["about the build"], "the kit's kept paragraph is marked too");
    }

    #[test]
    fn an_image_that_finishes_decoding_draws_without_any_other_change() {
        let mut host = conversation();
        host.images.clear();
        let mut h = mount(host);
        idle_frame(&mut h);
        // Only a decoded picture opens a preview; the placeholder reserves its box.
        let image = |h: &Harness<FakeHost>| h.by_key("reply:u1-attachment-img-1-preview").is_some();
        assert!(h.by_key("reply:u1-attachment-img-1").is_some(), "the placeholder holds the image's place");
        assert!(!image(&h), "still decoding: no picture yet");
        h.update(|s, _| {
            s.images.insert("img-1".to_owned(), Some(solid_image(8, 8)));
        });
        assert!(image(&h), "the decoded image draws at once");
        let settled = builds(&h);
        idle_frame(&mut h);
        assert_eq!(builds(&h), settled, "once drawn, the row is reused");
        h.update(|s, _| {
            s.images.insert("img-1".to_owned(), None);
        });
        assert!(!image(&h), "a failed decode swaps the picture for a file card");
    }

    #[test]
    fn a_settled_remote_visual_hides_while_the_live_reply_draws_the_same_one() {
        let mut host = conversation();
        host.snapshot.messages = FakeHost::messages(json!([
            {"id": "u1", "role": "user", "content": "Chart the builds", "createdAt": 1},
            {
                "id": "a1", "role": "assistant", "content": "Here is the chart.", "createdAt": 2,
                "visuals": [{"id": "v1", "kind": "ui", "title": "Builds", "fallbackText": "Builds: 12"}]
            },
            {"id": "u2", "role": "user", "content": "Update it", "createdAt": 3},
        ]));
        let live = crate::visuals::parse_message_ui_visuals(&host.snapshot.messages[1]);
        assert_eq!(live.len(), 1, "the remote mapper's shape parses");
        let mut h = mount(host);
        idle_frame(&mut h);
        let settled = |h: &Harness<FakeHost>| {
            let row = h.by_key("reply:u1").expect("the settled reply is mounted").info.rect;
            h.elements()
                .into_iter()
                .filter(|e| e.text.as_deref() == Some("Builds: 12"))
                .filter(|e| e.rect[1] >= row[1] && e.rect[1] < row[1] + row[3])
                .count()
        };
        assert_eq!(settled(&h), 1, "the saved visual draws in its row");
        h.update(|s, _| {
            s.snapshot.streaming_text = Some("Updating it".to_owned());
            s.snapshot.streaming_ui_visuals = live;
            crate::sync(s);
        });
        // Past the exit motion, which paints the leaving copy a little longer.
        h.settle();
        assert_eq!(settled(&h), 0, "the live reply's copy replaces it");
        h.update(|s, _| {
            s.snapshot.streaming_text = None;
            s.snapshot.streaming_ui_visuals.clear();
            crate::sync(s);
        });
        assert_eq!(settled(&h), 1, "it returns when the live copy goes");
    }

    #[test]
    fn a_toolbar_height_change_moves_a_reused_rows_stuck_header_in_the_same_commit() {
        let mut host = conversation();
        host.snapshot.messages = FakeHost::messages(json!([
            {"id": "u1", "role": "user", "content": "Plan the release notes", "createdAt": 1},
            {
                "id": "a1", "role": "assistant", "content": "Drafted.", "createdAt": 2,
                "reasoning": (0..120).map(|i| format!("Thought {i}")).collect::<Vec<_>>().join("\n\n")
            },
        ]));
        host.insets.toolbar_height = 40.0;
        crate::sync(&mut host);
        host.ui.toggle_reasoning("reply:u1-reasoning", false, 0.0);
        let mut h = Harness::mount(host, |s, cx| crate::view(s, cx), (900.0, 500.0), false);
        h.settle();
        assert!(h.wheel(crate::list::TRANSCRIPT_KEY, -600.0));
        h.settle();
        let header = |h: &Harness<FakeHost>| h.by_key("reply:u1-reasoning-header").map(|n| n.info.rect[1]);
        assert_eq!(header(&h), Some(40.0), "the header sticks under the toolbar");
        h.update(|s, _| s.insets.toolbar_height = 90.0);
        assert_eq!(header(&h), Some(90.0), "it follows the toolbar in the commit that changed it");
        let settled = builds(&h);
        idle_frame(&mut h);
        assert_eq!(builds(&h), settled, "no late rebuild a frame after");
    }

    fn snapshot(chat: &str, ids: &[(&str, &str)]) -> TranscriptSnapshot {
        let messages: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(i, (id, role))| json!({"id": id, "role": role, "content": id, "createdAt": i + 1}))
            .collect();
        TranscriptSnapshot {
            chat_id: chat.to_owned(),
            messages: FakeHost::messages(serde_json::Value::Array(messages)),
            ..TranscriptSnapshot::default()
        }
    }

    #[test]
    fn the_plan_version_holds_across_appends_and_moves_when_a_key_changes() {
        let ui = TranscriptUi::default();
        let two = snapshot("plan-a", &[("p1", "user"), ("r1", "assistant")]);
        let (plan, v1) = plan_rows_cached(&two, None, &ui);
        let (again, v1_again) = plan_rows_cached(&two, None, &ui);
        assert!(Rc::ptr_eq(&plan, &again), "unchanged inputs reuse the plan");
        assert_eq!(v1, v1_again);
        assert_eq!(*plan, crate::list::plan_rows_with_timeline(&two, None, &ui), "the cached plan is the plan");

        let three = snapshot("plan-a", &[("p1", "user"), ("r1", "assistant"), ("p2", "user")]);
        let (grown, v2) = plan_rows_cached(&three, None, &ui);
        assert_eq!(grown.rows.len(), 3);
        assert_eq!(v2, v1, "an appended row keeps the version (append-only)");

        let mut streaming = three.clone();
        streaming.streaming_text = Some("tok".to_owned());
        let (live, v3) = plan_rows_cached(&streaming, None, &ui);
        assert!(matches!(live.rows.last(), Some(RowSlot::Live { .. })));
        assert_eq!(v3, v1, "the live reply appearing is an append");

        let edited = snapshot("plan-a", &[("p1", "user"), ("r1b", "assistant"), ("p2", "user")]);
        let (_, v4) = plan_rows_cached(&edited, None, &ui);
        assert_ne!(v4, v1, "a replaced row's key moves the version");

        let shorter = snapshot("plan-a", &[("p1", "user")]);
        let (_, v5) = plan_rows_cached(&shorter, None, &ui);
        assert_ne!(v5, v4, "a removed row moves the version");

        let other = snapshot("plan-b", &[("p1", "user")]);
        let (other_plan, v6) = plan_rows_cached(&other, None, &ui);
        assert_ne!(v6, v5, "another chat moves the version");
        assert_eq!(*other_plan, crate::list::plan_rows_with_timeline(&other, None, &ui));

        let mut handed = TranscriptUi::default();
        handed.handed_off.insert("p1".to_owned(), "message:p1~1".to_owned());
        let (rekeyed, v7) = plan_rows_cached(&other, None, &handed);
        assert_eq!(rekeyed.rows[0].key(), "message:p1~1", "view state the plan reads is part of its inputs");
        assert_ne!(v7, v6, "a key handed over in place moves the version");

        rest_plan_cache();
        let (_, v8) = plan_rows_cached(&other, None, &handed);
        assert_ne!(v8, v7, "after rest the next plan starts a new version");
    }
}
