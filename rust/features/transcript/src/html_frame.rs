//! `HtmlArtifactFrame`'s state (`renderer/components/html-artifact-frame.tsx`): the preview each
//! presented HTML visual loads, its measured height, the guest bridge (`ready`, `resize`,
//! `prompt`, `escape`), the theme it is sent, the follow-up confirmation Aiden draws under it and
//! the keyboard-focus ring a Tab into the guest shows.
//!
//! The view (`crate::visuals::html_visual_view`) draws from this state; [`sync`] mounts and
//! unmounts frames as visuals come and go, the way React mounts the component. Messages from a
//! guest page reach [`receive_guest_message`]; the guest page itself is the host's
//! ([`crate::host::TranscriptActions::html_guest_surface`]).

use std::collections::BTreeMap;

use aiden_genui_core::bridge::{
    GENERATIVE_UI_THEME_MESSAGE, GuestBridgeMessage, GuestPromptDecision, GuestPromptInput, admit_guest_prompt,
    clamp_inline_visual_height, parse_guest_bridge_message,
};
use serde_json::{Value, json};

use crate::host::{HtmlArtifactPreview, HtmlVisualItem, TranscriptHost};

/// `INITIAL_VISUAL_HEIGHT`: a frame's height before its guest reports one.
pub const INITIAL_VISUAL_HEIGHT: f32 = 160.0;
/// `TAB_FOCUS_WINDOW_MS`: a Tab this recent explains focus arriving in a guest.
pub const TAB_FOCUS_WINDOW_MS: f64 = 500.0;
/// `PREVIEW_REUSE_MS`: preview tokens live 30 minutes in main; refetch a little before that.
pub const PREVIEW_REUSE_MS: f64 = 25.0 * 60.0 * 1000.0;
/// `MAX_CACHED_PREVIEWS`.
pub const MAX_CACHED_PREVIEWS: usize = 64;
/// How long a frame waits for its guest's first height before offscreen containment.
pub const SETTLE_WAIT_MS: f64 = 2_000.0;
/// `VISUAL_HEIGHT_SETTLE_MS`: a visual that stops resizing for this long has settled and keeps its height.
pub const VISUAL_HEIGHT_SETTLE_MS: f64 = 1_000.0;
/// `"Could not load this visualization."`: a preview failure with no message of its own.
pub const PREVIEW_FAILED: &str = "Could not load this visualization.";
/// `"This visualization is no longer available."`: main has no preview for the visual.
pub const PREVIEW_GONE: &str = "This visualization is no longer available.";

/// `CachedPreview`.
#[derive(Clone, Debug, PartialEq)]
pub struct CachedPreview {
    pub id: String,
    pub src: String,
    pub height: Option<f32>,
    pub fetched_at: f64,
}

/// `HtmlArtifactFrameError`: `kind` is `"preview"` or `"export"`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameError {
    pub kind: String,
    pub message: String,
}

/// One mounted `HtmlArtifactFrame`.
#[derive(Clone, Debug, PartialEq)]
pub struct HtmlFrameState {
    pub chat_id: String,
    pub artifact_id: String,
    pub title: String,
    pub src: Option<String>,
    /// When `src` was first set (host ms), for the settle wait.
    pub src_at: Option<f64>,
    pub height: f32,
    pub settled_artifact_id: Option<String>,
    pub error: Option<FrameError>,
    /// The preview this frame asked main for (artifact id), while the reply is outstanding.
    pub pending_artifact_id: Option<String>,
    /// The frame's guest window exists (`iframe.contentWindow`): a guest page is attached.
    pub guest_attached: bool,
    pub guest_focused: bool,
    pub pending_follow_up: Option<String>,
    pub last_follow_up_at: Option<f64>,
    /// True when initial height came from this session's cache or draft (beats a stored height).
    pub seeded_height: bool,
    /// True once the guest itself reported a height in this session (beats a stored height).
    pub measured: bool,
    /// Last height known to be stored in main for this frame.
    pub persisted_height: Option<u32>,
    /// Latest measured height awaiting persistence (first settled write or unmount).
    pub pending_height: Option<u32>,
    /// Host ms when the first settled height write is due (`VISUAL_HEIGHT_SETTLE_MS`).
    pub persist_due_at: Option<f64>,
    /// True after the first settled height write has fired; subsequent updates wait for unmount.
    pub settled_write_done: bool,
}

impl HtmlFrameState {
    /// `offscreenContain`: settled, not expanded, with a preview.
    pub fn offscreen_contain(&self, expanded: bool) -> bool {
        !expanded && self.src.is_some() && self.settled_artifact_id.as_deref() == Some(self.artifact_id.as_str())
    }
}

/// Where a `message` event came from (`event.source`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuestMessageSource {
    /// The guest page of the frame showing `media_id`.
    Guest { media_id: String },
    /// Aiden's own window (a spoof from the parent document).
    Window,
    /// No source (`null`).
    None,
}

/// Every frame's state plus the module-level caches of `html-artifact-frame.tsx`.
#[derive(Clone, Debug, Default)]
pub struct HtmlFrames {
    /// `previewCache`, least recently used first.
    cache: Vec<(String, CachedPreview)>,
    /// `draftHeights`, oldest first.
    draft_heights: Vec<(String, f32)>,
    /// Mounted frames by `media_id`.
    pub frames: BTreeMap<String, HtmlFrameState>,
    /// The last Tab keydown (host ms).
    last_tab_at: Option<f64>,
    /// The theme last sent to guests, to notice a change (`subscribeGenerativeUiTheme`).
    last_theme: Option<Value>,
}

fn cache_key(chat_id: &str, media_id: &str) -> String {
    format!("{chat_id}\u{0}{media_id}")
}

impl HtmlFrames {
    fn store_preview(&mut self, key: String, preview: CachedPreview) {
        self.cache.retain(|(k, _)| *k != key);
        self.cache.push((key, preview));
        if self.cache.len() > MAX_CACHED_PREVIEWS {
            self.cache.remove(0);
        }
    }

    /// `cachedPreview(chatId, artifact)`: a fresh preview of this version, touched as most recent.
    pub fn cached_preview(
        &mut self,
        chat_id: &str,
        artifact_id: &str,
        media_id: &str,
        now: f64,
    ) -> Option<CachedPreview> {
        let key = cache_key(chat_id, media_id);
        let index = self.cache.iter().position(|(k, _)| *k == key)?;
        if now - self.cache[index].1.fetched_at > PREVIEW_REUSE_MS {
            self.cache.remove(index);
            return None;
        }
        if self.cache[index].1.id != artifact_id {
            return None;
        }
        let entry = self.cache.remove(index);
        let cached = entry.1.clone();
        self.cache.push(entry);
        Some(cached)
    }

    /// `primeInlineVisualPreview(chatId, artifact, src)`.
    pub fn prime_inline_visual_preview(
        &mut self,
        chat_id: &str,
        artifact_id: &str,
        media_id: &str,
        src: &str,
        now: f64,
    ) {
        let key = cache_key(chat_id, media_id);
        let height = self.cache.iter().find(|(k, _)| *k == key).and_then(|(_, c)| c.height);
        self.store_preview(
            key,
            CachedPreview { id: artifact_id.to_owned(), src: src.to_owned(), height, fetched_at: now },
        );
    }

    /// `rememberDraftHeight(toolCallId, height)`.
    pub fn remember_draft_height(&mut self, tool_call_id: &str, height: f32) {
        self.draft_heights.retain(|(k, _)| k != tool_call_id);
        self.draft_heights.push((tool_call_id.to_owned(), height));
        if self.draft_heights.len() > 64 {
            self.draft_heights.remove(0);
        }
    }

    /// `takeDraftHeight`: one use only, since call-N ids repeat across turns and chats.
    pub fn take_draft_height(&mut self, tool_call_id: &str) -> Option<f32> {
        let index = self.draft_heights.iter().position(|(k, _)| k == tool_call_id)?;
        Some(self.draft_heights.remove(index).1)
    }

    /// The draft's own retraction: its height must not seed an unrelated later call.
    pub fn forget_draft_height(&mut self, tool_call_id: &str) {
        self.draft_heights.retain(|(k, _)| k != tool_call_id);
    }

    /// `noteTab`: a keydown in Aiden's window (capture phase).
    pub fn note_keydown(&mut self, key: &str, now: f64) {
        if key == "Tab" {
            self.last_tab_at = Some(now);
        }
    }

    /// `noteFocusEntry`: Aiden's window blurred while the frame showing `media_id` held focus.
    pub fn guest_focus_entered(&mut self, media_id: &str, now: f64) {
        let recent_tab = self.last_tab_at.is_some_and(|at| now - at <= TAB_FOCUS_WINDOW_MS);
        if recent_tab && let Some(frame) = self.frames.get_mut(media_id) {
            frame.guest_focused = true;
        }
    }

    /// `noteFocusReturn`: Aiden's window took focus back.
    pub fn window_focus_returned(&mut self) {
        for frame in self.frames.values_mut() {
            frame.guest_focused = false;
        }
    }

    /// `noteParentFocus`: focus moved to something in Aiden's window other than `media_id`'s frame.
    pub fn parent_focus_moved(&mut self, except_media_id: Option<&str>) {
        for (media, frame) in &mut self.frames {
            if Some(media.as_str()) != except_media_id {
                frame.guest_focused = false;
            }
        }
    }

    fn record_height(&mut self, media_id: &str, height: f32, expanded: bool, now: f64) {
        let Some(frame) = self.frames.get_mut(media_id) else { return };
        frame.measured = true;
        frame.height = height;
        frame.settled_artifact_id = Some(frame.artifact_id.clone());
        let key = cache_key(&frame.chat_id, media_id);
        let artifact_id = frame.artifact_id.clone();
        if let Some((_, cached)) = self.cache.iter_mut().find(|(k, _)| *k == key)
            && cached.id == artifact_id
        {
            cached.height = Some(height);
        }
        if expanded {
            return;
        }
        frame.pending_height = Some(height.round() as u32);
        // After the first settled write, the latest height waits for the unmount.
        if !frame.settled_write_done {
            frame.persist_due_at = Some(now + VISUAL_HEIGHT_SETTLE_MS);
        }
    }
}

/// `readGenerativeUiTheme()` as the theme message's body: `{ type, colorScheme, vars }`.
pub fn theme_message(host: &dyn TranscriptHost) -> Value {
    let theme = host.generative_ui_theme();
    let vars: serde_json::Map<String, Value> =
        theme.vars.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect();
    json!({ "type": GENERATIVE_UI_THEME_MESSAGE, "colorScheme": theme.color_scheme, "vars": vars })
}

/// `<iframe title sandbox="allow-scripts" src referrerPolicy="no-referrer">`: the guest page a
/// frame asks its host to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlGuestFrame {
    /// The frame's media id, or `draft:<toolCallId>` for a streaming draft.
    pub owner: String,
    pub src: String,
    pub title: String,
    /// Always [`aiden_genui_core::generative_ui::GENERATIVE_UI_IFRAME_SANDBOX`] (`allow-scripts`).
    pub sandbox: &'static str,
}

/// A visual on screen with its `render_artifact` placement call, if any.
#[derive(Clone, Debug)]
pub struct MountedVisual {
    pub item: HtmlVisualItem,
    pub placement_call_id: Option<String>,
}

/// The presented HTML visuals the transcript shows for its chat, saved and live.
pub fn visuals_on_screen(host: &dyn TranscriptHost) -> Vec<MountedVisual> {
    let snap = host.transcript();
    let mut out: Vec<MountedVisual> = Vec::new();
    for message in &snap.messages {
        let (items, placements, _) = crate::visuals::parse_message_html_visuals(message);
        for item in items {
            let placement_call_id = placements.get(&item.media_id).cloned();
            out.push(MountedVisual { item, placement_call_id });
        }
    }
    for item in &snap.streaming_html_artifacts {
        let placement_call_id = snap.streaming_html_placements.get(&item.media_id).cloned();
        out.retain(|v| v.item.media_id != item.media_id);
        out.push(MountedVisual { item: item.clone(), placement_call_id });
    }
    out
}

/// React's mount/update/unmount of every `HtmlArtifactFrame`, the preview fetch effect, the settle
/// timer and the theme subscription. Returns the next host time it needs to run again.
pub fn sync(host: &mut dyn TranscriptHost) -> Option<f64> {
    let now = host.now_ms();
    let chat_id = host.transcript().chat_id.clone();
    let visuals = visuals_on_screen(host);
    let mut unmount_writes: Vec<(String, String, u32)> = Vec::new();
    {
        let frames = &mut host.transcript_ui_mut().html_frames;
        frames.frames.retain(|media, frame| {
            let keep = frame.chat_id == chat_id && visuals.iter().any(|v| &v.item.media_id == media);
            if !keep
                && let Some(next) = frame.pending_height.take()
                && frame.persisted_height != Some(next)
            {
                unmount_writes.push((frame.chat_id.clone(), media.clone(), next));
            }
            keep
        });
    }
    for (write_chat_id, media_id, height) in unmount_writes {
        host.remember_html_artifact_height(&write_chat_id, &media_id, height);
    }
    let mut fetch: Vec<(String, String)> = Vec::new();
    for visual in &visuals {
        let media = visual.item.media_id.clone();
        let artifact_id = visual.item.id.clone();
        let frames = &mut host.transcript_ui_mut().html_frames;
        if !frames.frames.contains_key(&media) {
            let cached = frames.cached_preview(&chat_id, &artifact_id, &media, now);
            let seeded = cached
                .as_ref()
                .and_then(|c| c.height)
                .or_else(|| visual.placement_call_id.as_deref().and_then(|call| frames.take_draft_height(call)));
            let height = seeded.unwrap_or(INITIAL_VISUAL_HEIGHT);
            let settled = cached.as_ref().and_then(|c| c.height).map(|_| artifact_id.clone());
            frames.frames.insert(
                media.clone(),
                HtmlFrameState {
                    chat_id: chat_id.clone(),
                    artifact_id: String::new(),
                    title: visual.item.title.clone(),
                    src: cached.as_ref().map(|c| c.src.clone()),
                    src_at: cached.as_ref().map(|_| now),
                    height,
                    settled_artifact_id: settled,
                    error: None,
                    pending_artifact_id: None,
                    guest_attached: false,
                    guest_focused: false,
                    pending_follow_up: None,
                    last_follow_up_at: None,
                    seeded_height: seeded.is_some(),
                    measured: false,
                    persisted_height: None,
                    pending_height: None,
                    persist_due_at: None,
                    settled_write_done: false,
                },
            );
        }
        let Some(frame) = frames.frames.get(&media) else { continue };
        if frame.artifact_id == artifact_id {
            continue;
        }
        // The `[artifact.id, artifact.mediaId, chatId]` effect: a new version (or a new mount).
        let cached = frames.cached_preview(&chat_id, &artifact_id, &media, now);
        let Some(frame) = frames.frames.get_mut(&media) else { continue };
        frame.artifact_id = artifact_id.clone();
        frame.title = visual.item.title.clone();
        frame.settled_write_done = false;
        frame.persist_due_at = None;
        match cached {
            Some(cached) => {
                frame.error = None;
                if frame.src.as_deref() != Some(cached.src.as_str()) {
                    frame.src = Some(cached.src);
                    frame.src_at = Some(now);
                }
                frame.pending_artifact_id = None;
            }
            None => {
                frame.pending_artifact_id = Some(artifact_id.clone());
                fetch.push((media, artifact_id));
            }
        }
    }
    let theme = theme_message(host);
    for (media, artifact_id) in fetch {
        let theme_snapshot = json!({ "colorScheme": theme["colorScheme"], "vars": theme["vars"] });
        let result = match host.html_visual_unavailable() {
            Some(reason) => Some(Err(reason)),
            None => host.html_artifact_preview(&chat_id, &media, &theme_snapshot),
        };
        if let Some(result) = result {
            deliver_preview(host, &chat_id, &media, &artifact_id, result);
        }
    }
    // The settle wait (offscreen containment) and the settled-height write timer.
    let mut next: Option<f64> = None;
    let mut settled_writes: Vec<(String, String, u32)> = Vec::new();
    {
        let frames = &mut host.transcript_ui_mut().html_frames;
        let mut settle_now = Vec::new();
        for (media, frame) in &mut frames.frames {
            if let Some(due) = frame.persist_due_at {
                if due <= now {
                    frame.persist_due_at = None;
                    if let Some(height) = frame.pending_height.take() {
                        frame.settled_write_done = true;
                        if frame.persisted_height != Some(height) {
                            frame.persisted_height = Some(height);
                            settled_writes.push((frame.chat_id.clone(), media.clone(), height));
                        }
                    }
                } else {
                    next = Some(next.map_or(due, |n: f64| n.min(due)));
                }
            }
            if frame.src.is_none() || frame.settled_artifact_id.as_deref() == Some(frame.artifact_id.as_str()) {
                continue;
            }
            let due = frame.src_at.unwrap_or(now) + SETTLE_WAIT_MS;
            if due <= now {
                settle_now.push(media.clone());
            } else {
                next = Some(next.map_or(due, |n: f64| n.min(due)));
            }
        }
        for media in settle_now {
            if let Some(frame) = frames.frames.get_mut(&media) {
                frame.settled_artifact_id = Some(frame.artifact_id.clone());
            }
        }
    }
    for (write_chat_id, media_id, height) in settled_writes {
        host.remember_html_artifact_height(&write_chat_id, &media_id, height);
    }
    // `subscribeGenerativeUiTheme`: a changed theme reaches every mounted guest without a reload.
    let changed = host.transcript_ui().html_frames.last_theme.as_ref() != Some(&theme);
    if changed {
        let had_theme = host.transcript_ui().html_frames.last_theme.is_some();
        host.transcript_ui_mut().html_frames.last_theme = Some(theme.clone());
        if had_theme {
            let guests: Vec<String> = host
                .transcript_ui()
                .html_frames
                .frames
                .iter()
                .filter(|(_, f)| f.guest_attached && f.src.is_some())
                .map(|(m, _)| m.clone())
                .collect();
            for media in guests {
                host.post_to_html_guest(&media, theme.clone());
            }
        }
    }
    next
}

/// The preview reply for `media_id`'s version `artifact_id` (`chatsApi.htmlArtifactSrcdoc`): ignored
/// when the frame unmounted or moved on to another version (`cancelled`).
pub fn deliver_preview(
    host: &mut dyn TranscriptHost,
    chat_id: &str,
    media_id: &str,
    artifact_id: &str,
    result: Result<Option<HtmlArtifactPreview>, String>,
) {
    let now = host.now_ms();
    let frames = &mut host.transcript_ui_mut().html_frames;
    let Some(frame) = frames.frames.get_mut(media_id) else { return };
    if frame.chat_id != chat_id || frame.pending_artifact_id.as_deref() != Some(artifact_id) {
        return;
    }
    frame.pending_artifact_id = None;
    match result {
        Ok(Some(preview)) if !preview.src.is_empty() => {
            // Open at the height it last settled at, unless the guest (or a streaming draft)
            // has already measured it in this session.
            let stored = preview
                .height
                .filter(|_| !frame.seeded_height && !frame.measured)
                .map(|h| clamp_inline_visual_height(h as f64) as f32);
            if let Some(raw_height) = preview.height {
                frame.persisted_height = Some(raw_height.round() as u32);
            }
            if let Some(height) = stored {
                frame.height = height;
                frame.settled_artifact_id = Some(artifact_id.to_owned());
            }
            frame.error = None;
            if frame.src.as_deref() != Some(preview.src.as_str()) {
                frame.src = Some(preview.src.clone());
                frame.src_at = Some(now);
            }
            frames.store_preview(
                cache_key(chat_id, media_id),
                CachedPreview { id: artifact_id.to_owned(), src: preview.src, height: stored, fetched_at: now },
            );
        }
        Ok(_) => frame.error = Some(FrameError { kind: "preview".to_owned(), message: PREVIEW_GONE.to_owned() }),
        Err(message) => {
            let message = if message.is_empty() { PREVIEW_FAILED.to_owned() } else { message };
            frame.error = Some(FrameError { kind: "preview".to_owned(), message });
        }
    }
}

/// The frame showing `media_id` gained (`true`) or lost its guest window.
pub fn set_guest_attached(host: &mut dyn TranscriptHost, media_id: &str, attached: bool) {
    if let Some(frame) = host.transcript_ui_mut().html_frames.frames.get_mut(media_id) {
        frame.guest_attached = attached;
    }
}

/// The guest page finished loading (`load`): it is sent the current theme.
pub fn guest_loaded(host: &mut dyn TranscriptHost, media_id: &str) {
    let attached = host.transcript_ui().html_frames.frames.get(media_id).is_some_and(|f| f.guest_attached);
    if attached {
        let theme = theme_message(host);
        host.post_to_html_guest(media_id, theme);
    }
}

/// `receiveMessage`: a `message` event in Aiden's window. Only the frame whose own guest sent it
/// acts on it; a detached frame (no guest window) never matches a sourceless message.
pub fn receive_guest_message(host: &mut dyn TranscriptHost, source: &GuestMessageSource, data: &Value) {
    let GuestMessageSource::Guest { media_id } = source else { return };
    let media_id = media_id.clone();
    let attached = host.transcript_ui().html_frames.frames.get(&media_id).is_some_and(|f| f.guest_attached);
    if !attached {
        return;
    }
    let Ok(data) = serde_json::from_value::<aiden_protocol::Value>(data.clone()) else { return };
    let Some(message) = parse_guest_bridge_message(&data) else { return };
    match message {
        GuestBridgeMessage::Escape => {
            let ui = host.transcript_ui_mut();
            if ui.visual_expanded_html.as_ref().is_some_and(|(m, _)| *m == media_id) {
                ui.visual_expanded_html = None;
            }
        }
        // A streaming draft never fires load until it completes; the bridge announces itself
        // so the guest is themed from its first paint.
        GuestBridgeMessage::Ready => {
            let theme = theme_message(host);
            host.post_to_html_guest(&media_id, theme);
        }
        GuestBridgeMessage::Resize { height } => {
            let now = host.now_ms();
            let height = clamp_inline_visual_height(height) as f32;
            let ui = host.transcript_ui_mut();
            let expanded = ui.visual_expanded_html.as_ref().is_some_and(|(m, _)| *m == media_id);
            ui.html_frames.record_height(&media_id, height, expanded, now);
        }
        GuestBridgeMessage::Prompt { text } => {
            let now = host.now_ms();
            let Some(frame) = host.transcript_ui_mut().html_frames.frames.get_mut(&media_id) else { return };
            let decision =
                admit_guest_prompt(&GuestPromptInput { text: &text, now, last_accepted_at: frame.last_follow_up_at });
            if let GuestPromptDecision::Confirm { text } = decision {
                frame.last_follow_up_at = Some(now);
                frame.pending_follow_up = Some(text);
            }
        }
    }
}

/// The follow-up chip's Send / Add to draft: the only way a visual's text is sent.
pub fn confirm_follow_up(host: &mut dyn TranscriptHost, media_id: &str, tx: &mut rune::Tx) {
    let Some(text) =
        host.transcript_ui_mut().html_frames.frames.get_mut(media_id).and_then(|f| f.pending_follow_up.take())
    else {
        return;
    };
    host.send_html_visual_prompt(&text, media_id, tx);
}

/// The follow-up chip's Dismiss.
pub fn dismiss_follow_up(host: &mut dyn TranscriptHost, media_id: &str) {
    if let Some(frame) = host.transcript_ui_mut().html_frames.frames.get_mut(media_id) {
        frame.pending_follow_up = None;
    }
}
