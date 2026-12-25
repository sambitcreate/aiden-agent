//! Electron-free visual snapshot core (`main/services/visual-snapshot-core.ts`).

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_core::{Clock as _, SystemClock};
use aiden_shared::attachment_contract::MAX_INLINE_IMAGE_BYTES;
use base64::Engine as _;
use sha2::{Digest as _, Sha256};

use crate::aiden_ui::types::{AidenUiExprV1, AidenUiNodeV1, AidenUiPropValueV1, ChatUiVisualV1};
use crate::visual_snapshots::{VISUAL_SNAPSHOT_ID_PREFIX, without_visual_snapshots};

/// `VISUAL_SNAPSHOT_TIMEOUT_MS`.
pub const VISUAL_SNAPSHOT_TIMEOUT_MS: u64 = 6000;
/// `VISUAL_PREVIEW_TIMEOUT_MS`: a preview may take a little longer while the model waits on it.
pub const VISUAL_PREVIEW_TIMEOUT_MS: u64 = 8000;
/// How long the browser that draws one HTML visual may take to start. The Electron app draws in a
/// browser that is already up, so there a visual's own limit is all it needs; here that limit runs
/// once the browser is up ([`CancelSignal::browser_up`]).
pub const VISUAL_BROWSER_START_MS: u64 = 15_000;
/// `VISUAL_PREVIEW_DEADLINE_MS`: at most one snapshot already drawing runs ahead, then the preview.
pub const VISUAL_PREVIEW_DEADLINE_MS: u64 =
    2 * VISUAL_BROWSER_START_MS + VISUAL_SNAPSHOT_TIMEOUT_MS + VISUAL_PREVIEW_TIMEOUT_MS;

/// Minimal attachment shape for visual snapshot selection and output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotAttachment {
    /// Attachment id.
    pub id: String,
    /// File name.
    pub name: String,
    /// MIME type.
    pub mime_type: String,
    /// `"image"` or `"text"`.
    pub kind: String,
    /// Byte length.
    pub size: u64,
    /// Optional base64 data.
    pub data: Option<String>,
}

/// Visual queued for snapshot capture.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant, reason = "bounded queue item enum")]
pub enum SnapshotVisual {
    /// HTML artifact visual.
    Html {
        /// Media id.
        visual_id: String,
        /// Display title.
        title: String,
        /// Optional `"wide"` layout.
        layout: Option<String>,
    },
    /// Native `render_ui` visual.
    Ui {
        /// Visual id.
        visual_id: String,
        /// Display title.
        title: String,
        /// Optional `"wide"` layout.
        layout: Option<String>,
        /// Visual definition.
        visual: ChatUiVisualV1,
        /// Eligible message image attachments.
        attachments: Vec<SnapshotAttachment>,
    },
}

impl SnapshotVisual {
    /// Visual id.
    pub fn visual_id(&self) -> &str {
        match self {
            Self::Html { visual_id, .. } | Self::Ui { visual_id, .. } => visual_id,
        }
    }

    /// Visual title.
    pub fn title(&self) -> &str {
        match self {
            Self::Html { title, .. } | Self::Ui { title, .. } => title,
        }
    }
}

/// One snapshot capture job.
#[derive(Debug, Clone)]
pub struct VisualSnapshotJob {
    /// Chat id.
    pub chat_id: String,
    /// Assistant message id.
    pub message_id: String,
    /// Visuals to capture in order.
    pub visuals: Vec<SnapshotVisual>,
}

/// Captured image bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedImage {
    /// PNG or JPEG bytes.
    pub bytes: Vec<u8>,
    /// `"image/png"` or `"image/jpeg"`.
    pub mime_type: &'static str,
}

/// What a capture is for: a stored snapshot, or a preview the model asked for (`VisualCaptureContext`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualCaptureContext {
    /// Chat id owning the visual.
    pub chat_id: String,
    /// True for `preview_visual`: drawn at 1x and reporting the guest's script errors.
    pub preview: bool,
}

/// Captured preview image with measured height and any guest page errors (`CapturedImage` for previews).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedPreviewImage {
    /// PNG or JPEG bytes.
    pub bytes: Vec<u8>,
    /// `"image/png"` or `"image/jpeg"`.
    pub mime_type: &'static str,
    /// The visual's measured content height in CSS pixels, clamped as the chat clamps it.
    pub height: Option<u32>,
    /// Errors the visual's own page reported while it drew (previews only).
    pub errors: Vec<String>,
}

impl From<CapturedImage> for CapturedPreviewImage {
    fn from(image: CapturedImage) -> Self {
        Self { bytes: image.bytes, mime_type: image.mime_type, height: None, errors: Vec::new() }
    }
}

/// One visual drawn now for the model to check (`VisualPreviewJob`).
#[derive(Debug, Clone)]
pub struct VisualPreviewJob {
    /// Chat id.
    pub chat_id: String,
    /// Visual to capture.
    pub visual: SnapshotVisual,
}

/// Outcome of a `preview_visual` capture (`VisualPreviewOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VisualPreviewOutcome {
    /// Preview captured successfully.
    Captured {
        /// Captured image bytes, measured height, and any script errors.
        image: CapturedPreviewImage,
    },
    /// Visual did not settle (or queue stayed busy) within the timeout.
    Timeout {
        /// Timeout duration in ms.
        timeout_ms: u64,
        /// True when the capture window stayed busy past the deadline before this preview started.
        queued: bool,
    },
    /// Capture failed with a message.
    Failed {
        /// Bounded error message.
        message: String,
    },
    /// No capture window here, or the chat/app went away first.
    Unavailable,
    /// Cancelled by the tool call's abort signal.
    Cancelled,
}

/// Captured snapshot ready to store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedSnapshot {
    /// Visual id.
    pub visual_id: String,
    /// Visual title.
    pub title: String,
    /// Image bytes.
    pub bytes: Vec<u8>,
    /// `"image/png"` or `"image/jpeg"`.
    pub mime_type: &'static str,
}

/// Cancellation signal for snapshot waits and captures.
#[derive(Debug, Clone, Default)]
pub struct CancelSignal {
    inner: Arc<(Mutex<bool>, Condvar)>,
    browser_starting: Arc<AtomicBool>,
}

impl CancelSignal {
    /// Create an un-aborted signal.
    pub fn new() -> Self {
        Self::default()
    }

    /// Signal cancellation.
    pub fn abort(&self) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut aborted) = lock.lock() {
            *aborted = true;
            cvar.notify_all();
        }
    }

    /// Whether aborted.
    pub fn is_aborted(&self) -> bool {
        self.inner.0.lock().is_ok_and(|g| *g)
    }

    /// The capture starts a browser of its own; the visual's time limit waits for [`Self::browser_up`].
    pub fn browser_starting(&self) {
        self.browser_starting.store(true, Ordering::SeqCst);
    }

    /// The browser is up and draws the visual now.
    pub fn browser_up(&self) {
        self.browser_starting.store(false, Ordering::SeqCst);
    }

    /// Wait up to `duration` or until aborted. Returns `Err("Snapshot cancelled.")` on abort.
    pub fn sleep(&self, duration: Duration) -> Result<(), String> {
        let (lock, cvar) = &*self.inner;
        let Ok(mut aborted) = lock.lock() else {
            return Err("Snapshot cancelled.".to_owned());
        };
        if *aborted {
            return Err("Snapshot cancelled.".to_owned());
        }
        while !*aborted {
            let Ok((guard, wait_res)) = cvar.wait_timeout(aborted, duration) else {
                return Err("Snapshot cancelled.".to_owned());
            };
            aborted = guard;
            if !*aborted && wait_res.timed_out() {
                return Ok(());
            }
        }
        Err("Snapshot cancelled.".to_owned())
    }
}

/// `abortableSleep`.
pub fn abortable_sleep(ms: u64, signal: &CancelSignal) -> Result<(), String> {
    signal.sleep(Duration::from_millis(ms))
}

fn literal_image_references(tree: &AidenUiNodeV1) -> Option<HashSet<String>> {
    let mut ids = HashSet::new();
    let mut pending = vec![tree];
    while let Some(node) = pending.pop() {
        if node.t == "Image"
            && let Some(props) = &node.p
            && let Some(val) = props.get("attachment")
        {
            match val {
                AidenUiPropValueV1::Expr(AidenUiExprV1::Lit { v: serde_json::Value::String(s) }) => {
                    ids.insert(s.clone());
                }
                _ => return None,
            }
        }
        if let Some(children) = &node.c {
            for child in children {
                pending.push(child);
            }
        }
    }
    Some(ids)
}

fn is_snapshot_image_mime(mime: &str) -> bool {
    matches!(mime, "image/png" | "image/jpeg" | "image/gif" | "image/webp")
}

/// `visualSnapshotImages`.
pub fn visual_snapshot_images(
    visual: &ChatUiVisualV1,
    attachments: Option<&[SnapshotAttachment]>,
) -> Vec<SnapshotAttachment> {
    let Some(attachments) = attachments else {
        return Vec::new();
    };
    let referenced = literal_image_references(&visual.tree);
    let mut images = Vec::new();
    let mut bytes = 0u64;
    for attachment in without_visual_snapshots(attachments, |a| a.id.as_str()) {
        if attachment.kind != "image" || attachment.data.is_none() || !is_snapshot_image_mime(&attachment.mime_type) {
            continue;
        }
        if let Some(refs) = &referenced
            && !refs.contains(&attachment.id)
        {
            continue;
        }
        if bytes.saturating_add(attachment.size) > MAX_INLINE_IMAGE_BYTES {
            continue;
        }
        bytes = bytes.saturating_add(attachment.size);
        images.push(attachment);
    }
    images
}

/// `visualSnapshotAttachmentId`.
pub fn visual_snapshot_attachment_id(chat_id: &str, message_id: &str, visual_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(chat_id.as_bytes());
    hasher.update([0u8]);
    hasher.update(message_id.as_bytes());
    hasher.update([0u8]);
    hasher.update(visual_id.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        hex.push_str(&format!("{b:02x}"));
    }
    format!("{VISUAL_SNAPSHOT_ID_PREFIX}{hex}")
}

/// `snapshotAttachment`.
pub fn snapshot_attachment(chat_id: &str, message_id: &str, snapshot: &CapturedSnapshot) -> SnapshotAttachment {
    let safe: String = snapshot
        .title
        .chars()
        .filter(|&c| (c as u32) >= 32 && !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect();
    let mut collapsed = String::with_capacity(safe.len());
    let mut in_space = false;
    for ch in safe.chars() {
        if ch.is_whitespace() {
            if !in_space {
                collapsed.push(' ');
            }
            in_space = true;
        } else {
            collapsed.push(ch);
            in_space = false;
        }
    }
    let trimmed = collapsed.trim();
    let base: String = if trimmed.is_empty() { "Visual".to_owned() } else { trimmed.chars().take(100).collect() };
    let ext = if snapshot.mime_type == "image/png" { "png" } else { "jpg" };
    SnapshotAttachment {
        id: visual_snapshot_attachment_id(chat_id, message_id, &snapshot.visual_id),
        name: format!("{base}.{ext}"),
        mime_type: snapshot.mime_type.to_owned(),
        kind: "image".to_owned(),
        size: snapshot.bytes.len() as u64,
        data: Some(base64::engine::general_purpose::STANDARD.encode(&snapshot.bytes)),
    }
}

type CaptureFn = Arc<dyn Fn(&SnapshotVisual, &CancelSignal, &VisualSnapshotJob) -> Option<CapturedImage> + Send + Sync>;
type PreviewCaptureFn = Arc<
    dyn Fn(&SnapshotVisual, &CancelSignal, &VisualCaptureContext) -> Result<Option<CapturedPreviewImage>, String>
        + Send
        + Sync,
>;
type StoreFn = Arc<dyn Fn(&str, &str, Vec<CapturedSnapshot>) + Send + Sync>;

/// Why a capture was ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RanOut {
    BrowserStart(Duration),
    Drawing(Duration),
}

/// Ends one capture that takes too long, or whose caller gave up.
struct Watchdog {
    done: Arc<(Mutex<bool>, Condvar)>,
    ran_out: Arc<Mutex<Option<RanOut>>>,
}

/// The limits of one capture.
#[derive(Clone, Copy)]
struct Limits {
    browser_start: Duration,
    drawing: Duration,
    /// Start and drawing together.
    whole: Duration,
}

impl Watchdog {
    fn start(signal: CancelSignal, outer: Option<CancelSignal>, limits: Limits) -> Self {
        let watchdog = Self { done: Arc::default(), ran_out: Arc::default() };
        let (done, ran_out) = (Arc::clone(&watchdog.done), Arc::clone(&watchdog.ran_out));
        std::thread::spawn(move || {
            let clock = SystemClock::new();
            let mut drawing_since = Duration::ZERO;
            let (lock, changed) = &*done;
            while let Ok(finished) = lock.lock() {
                if *finished {
                    return;
                }
                if outer.as_ref().is_some_and(CancelSignal::is_aborted) {
                    signal.abort();
                    return;
                }
                let now = clock.monotonic();
                let starting = signal.browser_starting.load(Ordering::SeqCst);
                if starting {
                    drawing_since = now;
                }
                let over = if starting && now >= limits.browser_start {
                    Some(RanOut::BrowserStart(limits.browser_start))
                } else if now.saturating_sub(drawing_since) >= limits.drawing {
                    Some(RanOut::Drawing(limits.drawing))
                } else if now >= limits.whole {
                    Some(RanOut::Drawing(limits.whole))
                } else {
                    None
                };
                if over.is_some() {
                    if let Ok(mut ran_out) = ran_out.lock() {
                        *ran_out = over;
                    }
                    signal.abort();
                    return;
                }
                drop(changed.wait_timeout(finished, Duration::from_millis(25)));
            }
        });
        watchdog
    }

    /// The capture returned; the limit it ran into, if any.
    fn finish(self) -> Option<RanOut> {
        if let Ok(mut done) = self.done.0.lock() {
            *done = true;
            self.done.1.notify_all();
        }
        self.ran_out.lock().ok().and_then(|ran_out| *ran_out)
    }
}

struct PreviewEntry {
    job: VisualPreviewJob,
    outer_signal: Option<CancelSignal>,
    /// On the queue's own clock.
    deadline: Duration,
    tx: std::sync::mpsc::Sender<VisualPreviewOutcome>,
}

struct QueueState {
    previews: VecDeque<PreviewEntry>,
    pending: VecDeque<VisualSnapshotJob>,
    cancelled_chats: HashSet<String>,
    disposed: bool,
    active: bool,
    current_chat: Option<String>,
    current_signal: Option<CancelSignal>,
}

/// Serial visual snapshot queue with per-visual timeout, preview priority, and per-chat cancellation
/// (`createVisualSnapshotQueue`).
pub struct VisualSnapshotQueue {
    state: Arc<(Mutex<QueueState>, Condvar)>,
    capture: CaptureFn,
    preview_capture: Option<PreviewCaptureFn>,
    store: StoreFn,
    timeout: Duration,
    preview_timeout: Duration,
    preview_deadline: Duration,
    browser_start: Duration,
    clock: Arc<SystemClock>,
}

impl VisualSnapshotQueue {
    /// Create a new snapshot queue.
    pub fn new<C, S>(capture: C, store: S, timeout_ms: u64) -> Self
    where
        C: Fn(&SnapshotVisual, &CancelSignal, &VisualSnapshotJob) -> Option<CapturedImage> + Send + Sync + 'static,
        S: Fn(&str, &str, Vec<CapturedSnapshot>) + Send + Sync + 'static,
    {
        Self {
            state: Arc::new((
                Mutex::new(QueueState {
                    previews: VecDeque::new(),
                    pending: VecDeque::new(),
                    cancelled_chats: HashSet::new(),
                    disposed: false,
                    active: false,
                    current_chat: None,
                    current_signal: None,
                }),
                Condvar::new(),
            )),
            capture: Arc::new(capture),
            preview_capture: None,
            store: Arc::new(store),
            timeout: Duration::from_millis(timeout_ms),
            preview_timeout: Duration::from_millis(VISUAL_PREVIEW_TIMEOUT_MS),
            preview_deadline: Duration::from_millis(VISUAL_PREVIEW_DEADLINE_MS),
            browser_start: Duration::from_millis(VISUAL_BROWSER_START_MS),
            clock: Arc::new(SystemClock::new()),
        }
    }

    /// Create a snapshot queue with an explicit preview capture callback and preview timeouts.
    pub fn new_with_preview<C, P, S>(
        capture: C,
        preview_capture: P,
        store: S,
        timeout_ms: u64,
        preview_timeout_ms: u64,
        preview_deadline_ms: u64,
    ) -> Self
    where
        C: Fn(&SnapshotVisual, &CancelSignal, &VisualSnapshotJob) -> Option<CapturedImage> + Send + Sync + 'static,
        P: Fn(&SnapshotVisual, &CancelSignal, &VisualCaptureContext) -> Result<Option<CapturedPreviewImage>, String>
            + Send
            + Sync
            + 'static,
        S: Fn(&str, &str, Vec<CapturedSnapshot>) + Send + Sync + 'static,
    {
        let mut queue = Self::new(capture, store, timeout_ms);
        queue.preview_capture = Some(Arc::new(preview_capture));
        queue.preview_timeout = Duration::from_millis(preview_timeout_ms);
        queue.preview_deadline = Duration::from_millis(preview_deadline_ms);
        queue
    }

    /// Another limit than [`VISUAL_BROWSER_START_MS`].
    #[must_use]
    pub fn with_browser_start(mut self, limit: Duration) -> Self {
        self.browser_start = limit;
        self
    }

    /// Draw one visual now for `preview_visual`. Runs before the next background snapshot capture,
    /// shares the serial worker one capture at a time, and returns `Timeout { queued: true }` once
    /// its overall deadline passes while waiting.
    pub fn preview(&self, job: VisualPreviewJob, signal: Option<&CancelSignal>) -> VisualPreviewOutcome {
        if signal.is_some_and(CancelSignal::is_aborted) {
            return VisualPreviewOutcome::Cancelled;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let deadline = self.clock.monotonic() + self.preview_deadline;
        let should_spawn = {
            let Ok(mut st) = self.state.0.lock() else { return VisualPreviewOutcome::Unavailable };
            if st.disposed || st.cancelled_chats.contains(&job.chat_id) {
                return VisualPreviewOutcome::Unavailable;
            }
            st.previews.push_back(PreviewEntry { job, outer_signal: signal.cloned(), deadline, tx });
            if st.active {
                false
            } else {
                st.active = true;
                true
            }
        };
        if should_spawn {
            self.spawn_drain();
        }
        loop {
            if signal.is_some_and(CancelSignal::is_aborted) {
                return VisualPreviewOutcome::Cancelled;
            }
            let remaining = deadline.saturating_sub(self.clock.monotonic());
            if remaining.is_zero() {
                return VisualPreviewOutcome::Timeout {
                    timeout_ms: self.preview_deadline.as_millis() as u64,
                    queued: true,
                };
            }
            match rx.recv_timeout(remaining.min(Duration::from_millis(25))) {
                Ok(outcome) => return outcome,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return VisualPreviewOutcome::Unavailable,
            }
        }
    }

    /// Enqueue a snapshot job.
    pub fn enqueue(&self, job: VisualSnapshotJob) {
        if job.visuals.is_empty() {
            return;
        }
        let should_spawn = {
            let Ok(mut st) = self.state.0.lock() else { return };
            if st.disposed {
                return;
            }
            st.cancelled_chats.remove(&job.chat_id);
            st.pending.push_back(job);
            if st.active {
                false
            } else {
                st.active = true;
                true
            }
        };
        if should_spawn {
            self.spawn_drain();
        }
    }

    /// Cancel all queued and in-flight captures for `chat_id`.
    pub fn cancel_chat(&self, chat_id: &str) {
        if let Ok(mut st) = self.state.0.lock() {
            st.cancelled_chats.insert(chat_id.to_owned());
            let mut kept_previews = VecDeque::with_capacity(st.previews.len());
            while let Some(entry) = st.previews.pop_front() {
                if entry.job.chat_id == chat_id {
                    drop(entry.tx.send(VisualPreviewOutcome::Unavailable));
                } else {
                    kept_previews.push_back(entry);
                }
            }
            st.previews = kept_previews;
            st.pending.retain(|j| j.chat_id != chat_id);
            if st.current_chat.as_deref() == Some(chat_id)
                && let Some(sig) = &st.current_signal
            {
                sig.abort();
            }
        }
    }

    /// Dispose the queue and cancel any in-flight capture.
    pub fn dispose(&self) {
        if let Ok(mut st) = self.state.0.lock() {
            st.disposed = true;
            while let Some(entry) = st.previews.pop_front() {
                drop(entry.tx.send(VisualPreviewOutcome::Unavailable));
            }
            st.pending.clear();
            if let Some(sig) = &st.current_signal {
                sig.abort();
            }
        }
    }

    /// Block until all queued and in-flight jobs finish.
    pub fn idle(&self) {
        let (lock, cvar) = &*self.state;
        let Ok(mut st) = lock.lock() else { return };
        while st.active {
            let Ok(guard) = cvar.wait(st) else { return };
            st = guard;
        }
    }

    fn spawn_drain(&self) {
        let state = Arc::clone(&self.state);
        let capture = Arc::clone(&self.capture);
        let preview_capture = self.preview_capture.clone();
        let store = Arc::clone(&self.store);
        let timeout = self.timeout;
        let preview_timeout = self.preview_timeout;
        let preview_deadline = self.preview_deadline;
        let browser_start = self.browser_start;
        let clock = Arc::clone(&self.clock);
        std::thread::spawn(move || {
            let run_waiting_previews = || {
                loop {
                    let entry = {
                        let Ok(mut st) = state.0.lock() else { return };
                        if st.disposed {
                            return;
                        }
                        st.previews.pop_front()
                    };
                    let Some(entry) = entry else { return };
                    if entry.outer_signal.as_ref().is_some_and(CancelSignal::is_aborted) {
                        drop(entry.tx.send(VisualPreviewOutcome::Cancelled));
                        continue;
                    }
                    if state.0.lock().is_ok_and(|st| st.disposed || st.cancelled_chats.contains(&entry.job.chat_id)) {
                        drop(entry.tx.send(VisualPreviewOutcome::Unavailable));
                        continue;
                    }
                    let remaining = entry.deadline.saturating_sub(clock.monotonic());
                    if remaining.is_zero() {
                        drop(entry.tx.send(VisualPreviewOutcome::Timeout {
                            timeout_ms: preview_deadline.as_millis() as u64,
                            queued: true,
                        }));
                        continue;
                    }
                    let limits = Limits { browser_start, drawing: preview_timeout, whole: remaining };
                    let signal = CancelSignal::new();
                    if let Ok(mut st) = state.0.lock() {
                        st.current_chat = Some(entry.job.chat_id.clone());
                        st.current_signal = Some(signal.clone());
                        // Ended since the check above: nothing else would tell this capture.
                        if st.disposed || st.cancelled_chats.contains(&entry.job.chat_id) {
                            signal.abort();
                        }
                    }
                    let watchdog = Watchdog::start(signal.clone(), entry.outer_signal.clone(), limits);
                    let ctx = VisualCaptureContext { chat_id: entry.job.chat_id.clone(), preview: true };
                    let result = if let Some(ref pc) = preview_capture {
                        pc(&entry.job.visual, &signal, &ctx)
                    } else {
                        let dummy_job = VisualSnapshotJob {
                            chat_id: entry.job.chat_id.clone(),
                            message_id: String::new(),
                            visuals: Vec::new(),
                        };
                        Ok(capture(&entry.job.visual, &signal, &dummy_job).map(CapturedPreviewImage::from))
                    };
                    let ran_out = watchdog.finish();
                    if let Ok(mut st) = state.0.lock() {
                        st.current_chat = None;
                        st.current_signal = None;
                    }
                    let outcome = if let Some(RanOut::BrowserStart(limit)) = ran_out {
                        let message = format!("The browser that draws it did not start within {} s.", limit.as_secs());
                        VisualPreviewOutcome::Failed { message }
                    } else if let Some(RanOut::Drawing(limit)) = ran_out {
                        VisualPreviewOutcome::Timeout { timeout_ms: limit.as_millis() as u64, queued: false }
                    } else if entry.outer_signal.as_ref().is_some_and(CancelSignal::is_aborted) {
                        VisualPreviewOutcome::Cancelled
                    } else if signal.is_aborted() {
                        VisualPreviewOutcome::Unavailable
                    } else {
                        match result {
                            Ok(Some(image)) => VisualPreviewOutcome::Captured { image },
                            Ok(None) => VisualPreviewOutcome::Failed {
                                message: "The visual drew nothing to capture.".to_owned(),
                            },
                            Err(err) => {
                                let msg: String = err.chars().take(300).collect();
                                VisualPreviewOutcome::Failed {
                                    message: if msg.is_empty() { "The capture failed.".to_owned() } else { msg },
                                }
                            }
                        }
                    };
                    drop(entry.tx.send(outcome));
                }
            };

            loop {
                run_waiting_previews();
                let job = {
                    let Ok(mut st) = state.0.lock() else { break };
                    if st.disposed {
                        st.active = false;
                        state.1.notify_all();
                        break;
                    }
                    if !st.previews.is_empty() {
                        continue;
                    }
                    match st.pending.pop_front() {
                        Some(j) => j,
                        None => {
                            st.active = false;
                            st.cancelled_chats.clear();
                            state.1.notify_all();
                            break;
                        }
                    }
                };
                if state.0.lock().is_ok_and(|st| st.cancelled_chats.contains(&job.chat_id)) {
                    continue;
                }
                let mut captured = Vec::new();
                for visual in &job.visuals {
                    run_waiting_previews();
                    if state.0.lock().is_ok_and(|st| st.disposed || st.cancelled_chats.contains(&job.chat_id)) {
                        break;
                    }
                    let signal = CancelSignal::new();
                    if let Ok(mut st) = state.0.lock() {
                        st.current_chat = Some(job.chat_id.clone());
                        st.current_signal = Some(signal.clone());
                        if st.disposed || st.cancelled_chats.contains(&job.chat_id) {
                            signal.abort();
                        }
                    }
                    let limits = Limits { browser_start, drawing: timeout, whole: Duration::MAX };
                    let watchdog = Watchdog::start(signal.clone(), None, limits);
                    let result = capture(visual, &signal, &job);
                    watchdog.finish();
                    if let Ok(mut st) = state.0.lock() {
                        st.current_chat = None;
                        st.current_signal = None;
                    }
                    if !signal.is_aborted()
                        && let Some(img) = result
                    {
                        captured.push(CapturedSnapshot {
                            visual_id: visual.visual_id().to_owned(),
                            title: visual.title().to_owned(),
                            bytes: img.bytes,
                            mime_type: img.mime_type,
                        });
                    }
                }
                let skip_store =
                    state.0.lock().is_ok_and(|st| st.disposed || st.cancelled_chats.contains(&job.chat_id));
                if !skip_store && !captured.is_empty() {
                    store(&job.chat_id, &job.message_id, captured);
                }
            }
        });
    }
}
