//! Electron-free visual snapshot core (`main/services/visual-snapshot-core.ts`).

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_shared::attachment_contract::MAX_INLINE_IMAGE_BYTES;
use base64::Engine as _;
use sha2::{Digest as _, Sha256};

use crate::aiden_ui::types::{AidenUiExprV1, AidenUiNodeV1, AidenUiPropValueV1, ChatUiVisualV1};
use crate::visual_snapshots::{VISUAL_SNAPSHOT_ID_PREFIX, without_visual_snapshots};

/// `VISUAL_SNAPSHOT_TIMEOUT_MS`.
pub const VISUAL_SNAPSHOT_TIMEOUT_MS: u64 = 6000;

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
type StoreFn = Arc<dyn Fn(&str, &str, Vec<CapturedSnapshot>) + Send + Sync>;

struct QueueState {
    pending: VecDeque<VisualSnapshotJob>,
    cancelled_chats: HashSet<String>,
    disposed: bool,
    active: bool,
    current_chat: Option<String>,
    current_signal: Option<CancelSignal>,
}

/// Serial visual snapshot queue with per-visual timeout and per-chat cancellation
/// (`createVisualSnapshotQueue`).
pub struct VisualSnapshotQueue {
    state: Arc<(Mutex<QueueState>, Condvar)>,
    capture: CaptureFn,
    store: StoreFn,
    timeout: Duration,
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
            store: Arc::new(store),
            timeout: Duration::from_millis(timeout_ms),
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
        let store = Arc::clone(&self.store);
        let timeout = self.timeout;
        std::thread::spawn(move || {
            loop {
                let job = {
                    let Ok(mut st) = state.0.lock() else { break };
                    if st.disposed {
                        st.active = false;
                        state.1.notify_all();
                        break;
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
                    if state.0.lock().is_ok_and(|st| st.disposed || st.cancelled_chats.contains(&job.chat_id)) {
                        break;
                    }
                    let signal = CancelSignal::new();
                    if let Ok(mut st) = state.0.lock() {
                        st.current_chat = Some(job.chat_id.clone());
                        st.current_signal = Some(signal.clone());
                    }
                    // Watchdog timer thread to enforce per-visual timeout.
                    let done = Arc::new((Mutex::new(false), Condvar::new()));
                    let timer_signal = signal.clone();
                    let timer_done = Arc::clone(&done);
                    std::thread::spawn(move || {
                        let (l, c) = &*timer_done;
                        if let Ok(g) = l.lock() {
                            let res = c.wait_timeout_while(g, timeout, |finished| !*finished);
                            if let Ok((guard, _)) = res
                                && !*guard
                            {
                                timer_signal.abort();
                            }
                        }
                    });
                    let result = capture(visual, &signal, &job);
                    if let Ok(mut d) = done.0.lock() {
                        *d = true;
                        done.1.notify_all();
                    }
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
