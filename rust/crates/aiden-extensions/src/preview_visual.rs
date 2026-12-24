//! `preview_visual`: the model's one look at a visual it drew in this reply
//! (`main/services/preview-visual-tool.ts`).
//!
//! Read-only: it draws the stored visual again off screen, as phones see it, and returns the
//! picture (to a model that reads images), its measured height, and any errors its page logged.
//! Nothing is attached to the chat, and nothing is sent anywhere else.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_genui_core::aiden_ui::ChatUiVisualV1;
use aiden_genui_core::bridge::{MAX_INLINE_VISUAL_HEIGHT, MIN_INLINE_VISUAL_HEIGHT};
use aiden_genui_core::generative_ui::{MAX_HTML_ARTIFACT_TITLE_CHARS, PREVIEW_VISUAL_TOOL_NAME};
use aiden_genui_core::snapshot_core::{SnapshotVisual, VisualPreviewOutcome};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::{Content, ImageContent, TextContent};
use aiden_tools::seam::ReplayPolicy;
use async_trait::async_trait;
use base64::Engine as _;
use tokio::sync::Notify;

/// A version whose previews failed this often (timeout, failure, no window) is not tried again
/// (`MAX_FAILED_PREVIEWS_PER_VERSION`).
pub const MAX_FAILED_PREVIEWS_PER_VERSION: usize = 2;

/// One-line catalog summary for `load_tools`.
pub const PREVIEW_VISUAL_ON_DEMAND_SUMMARY: &str =
    "Look at a visual you drew in this reply: its picture, height and errors; check a complex one once.";

/// Layout width of a drawn visual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawnVisualLayout {
    /// Standard column width (`720px`).
    Column,
    /// Wide layout (`1024px`).
    Wide,
}

impl DrawnVisualLayout {
    const fn width(self) -> u32 {
        match self {
            Self::Column => 720,
            Self::Wide => 1024,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Column => "column",
            Self::Wide => "wide",
        }
    }
}

/// A visual drawn in this reply, as the latest call with its title left it (`DrawnVisual`).
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant, reason = "bounded per-reply visual enum")]
pub enum DrawnVisual {
    /// HTML artifact drawn by `render_artifact`.
    Html {
        /// Display title.
        title: String,
        /// Media id.
        visual_id: String,
        /// Column or wide layout.
        layout: DrawnVisualLayout,
    },
    /// Native visual drawn by `render_ui`.
    Ui {
        /// Display title.
        title: String,
        /// Visual id.
        visual_id: String,
        /// Column or wide layout.
        layout: DrawnVisualLayout,
        /// Compiled visual definition.
        visual: ChatUiVisualV1,
    },
}

impl DrawnVisual {
    /// Display title.
    pub fn title(&self) -> &str {
        match self {
            Self::Html { title, .. } | Self::Ui { title, .. } => title,
        }
    }

    /// Layout.
    pub const fn layout(&self) -> DrawnVisualLayout {
        match self {
            Self::Html { layout, .. } | Self::Ui { layout, .. } => *layout,
        }
    }

    /// True if this is an HTML (`render_artifact`) visual.
    pub const fn is_html(&self) -> bool {
        matches!(self, Self::Html { .. })
    }

    /// Convert into a `SnapshotVisual` for offscreen capture.
    pub fn to_snapshot_visual(&self) -> SnapshotVisual {
        let layout = (self.layout() == DrawnVisualLayout::Wide).then(|| "wide".to_owned());
        match self {
            Self::Html { title, visual_id, .. } => {
                SnapshotVisual::Html { visual_id: visual_id.clone(), title: title.clone(), layout }
            }
            Self::Ui { title, visual_id, visual, .. } => SnapshotVisual::Ui {
                visual_id: visual_id.clone(),
                title: title.clone(),
                layout,
                visual: visual.clone(),
                attachments: Vec::new(),
            },
        }
    }
}

/// One recorded visual and its monotonic version in this reply.
#[derive(Debug, Clone)]
pub struct DrawnVisualRecord {
    /// The visual definition.
    pub drawn: DrawnVisual,
    /// Monotonic version counter incremented on every draw.
    pub version: u64,
}

struct DrawnState {
    by_title: Vec<(String, DrawnVisualRecord)>,
    versions: u64,
    in_flight: usize,
}

/// What the reply has drawn so far, by title (`createDrawnVisuals`).
///
/// A later draw with a title replaces the earlier one (as the chat replaces it in place), and each
/// draw counts as a new version so a preview is taken once per version.
#[derive(Clone)]
pub struct DrawnVisuals {
    state: Arc<Mutex<DrawnState>>,
    notify: Arc<Notify>,
}

impl Default for DrawnVisuals {
    fn default() -> Self {
        Self::new()
    }
}

impl DrawnVisuals {
    /// Create an empty registry for one reply.
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(DrawnState { by_title: Vec::new(), versions: 0, in_flight: 0 })),
            notify: Arc::new(Notify::new()),
        }
    }

    /// Record a presented visual, bumping its version and moving its title to the end.
    pub fn record(&self, drawn: DrawnVisual) {
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let title = drawn.title().to_owned();
        st.by_title.retain(|(existing, _)| existing != &title);
        st.versions += 1;
        let version = st.versions;
        st.by_title.push((title, DrawnVisualRecord { drawn, version }));
    }

    /// Look up the latest version of `title`.
    pub fn find(&self, title: &str) -> Option<DrawnVisualRecord> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_title
            .iter()
            .find(|(k, _)| k == title)
            .map(|(_, v)| v.clone())
    }

    /// All titles drawn so far, in insertion/replacement order.
    pub fn titles(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_title
            .iter()
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// Guard an in-flight drawing call so a parallel `preview_visual` waits for it to finish.
    pub fn begin_draw(&self) -> DrawGuard {
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        st.in_flight += 1;
        DrawGuard { state: Arc::clone(&self.state), notify: Arc::clone(&self.notify) }
    }

    /// Wait until no drawing call is running. Yields once first so sibling calls in a parallel
    /// tool batch have a chance to register their draw before we inspect `in_flight`.
    pub async fn settled(&self) {
        tokio::task::yield_now().await;
        loop {
            let notified = self.notify.notified();
            {
                let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if st.in_flight == 0 {
                    return;
                }
            }
            notified.await;
        }
    }
}

/// RAII guard for one in-flight draw call.
pub struct DrawGuard {
    state: Arc<Mutex<DrawnState>>,
    notify: Arc<Notify>,
}

impl Drop for DrawGuard {
    fn drop(&mut self) {
        let notify = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.in_flight = st.in_flight.saturating_sub(1);
            st.in_flight == 0
        };
        if notify {
            self.notify.notify_waiters();
        }
    }
}

/// Async capture callback for `preview_visual`.
pub type PreviewCaptureFuture = Pin<Box<dyn Future<Output = VisualPreviewOutcome> + Send>>;
/// Capture function signature for `preview_visual`.
pub type PreviewCaptureFn = Arc<dyn Fn(SnapshotVisual, CancelSignal) -> PreviewCaptureFuture + Send + Sync>;

/// Options for [`create_preview_visual_tool`].
pub struct PreviewVisualToolOptions {
    /// Visuals drawn in this reply.
    pub drawn: DrawnVisuals,
    /// Off-screen capture callback; when `None`, the tool is still declared and says previews are
    /// unavailable in this session.
    pub capture: Option<PreviewCaptureFn>,
    /// True when the active model reads images; otherwise only text measurements are returned.
    pub supports_images: bool,
}

#[derive(Debug, Clone, Copy)]
struct AttemptRecord {
    version: u64,
    failures: usize,
    looked: bool,
}

struct PreviewVisualTool {
    drawn: DrawnVisuals,
    capture: Option<PreviewCaptureFn>,
    supports_images: bool,
    parameters: Value,
    attempts: Mutex<HashMap<String, AttemptRecord>>,
    in_flight: Mutex<HashSet<String>>,
}

struct InFlightGuard<'a> {
    set: &'a Mutex<HashSet<String>>,
    key: String,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.set.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&self.key);
    }
}

fn height_notes(height: u32) -> Vec<String> {
    if height >= MAX_INLINE_VISUAL_HEIGHT {
        return vec![format!(
            "Its content reaches the {MAX_INLINE_VISUAL_HEIGHT}px limit, so the chat cuts it off there and the person scrolls inside it; make it shorter if the rest matters."
        )];
    }
    if height <= MIN_INLINE_VISUAL_HEIGHT {
        return vec![format!(
            "It is only {MIN_INLINE_VISUAL_HEIGHT}px tall, the least a visual takes; check that it is not empty or collapsed."
        )];
    }
    Vec::new()
}

fn json_quote(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
}

/// Create the `preview_visual` tool (`createPreviewVisualTool`).
pub fn create_preview_visual_tool(options: PreviewVisualToolOptions) -> Arc<dyn AgentTool> {
    let parameters = json!({
        "type": "object",
        "properties": {
            "title": {
                "type": "string",
                "description": "The title of the visual, exactly as you drew it in this reply.",
                "minLength": 1,
                "maxLength": MAX_HTML_ARTIFACT_TITLE_CHARS
            }
        },
        "required": ["title"]
    });
    Arc::new(PreviewVisualTool {
        drawn: options.drawn,
        capture: options.capture,
        supports_images: options.supports_images,
        parameters,
        attempts: Mutex::new(HashMap::new()),
        in_flight: Mutex::new(HashSet::new()),
    })
}

#[async_trait]
impl AgentTool for PreviewVisualTool {
    fn name(&self) -> &str {
        PREVIEW_VISUAL_TOOL_NAME
    }

    fn label(&self) -> &str {
        "Preview Visual"
    }

    fn description(&self) -> &str {
        "Look at a visual you drew in this reply with render_ui or render_artifact: returns a picture of it as drawn (light theme, at its layout's width), its measured height and any errors its page logged. Use it once for a complex visual (custom layout, canvas, many parts) to catch clipping, overlap or an empty chart, then fix it with one redraw under the same title. Do not preview the same version twice or loop on small details."
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    fn replay(&self) -> Option<ReplayPolicy> {
        Some(ReplayPolicy::Never)
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let Some(title) = arguments.get("title").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            return Err(ToolFailure("preview_visual needs the title of a visual drawn in this reply.".to_owned()));
        };
        // A drawing call still running in this step shows here once it lands.
        self.drawn.settled().await;
        if signal.is_cancelled() {
            return Err(ToolFailure("The preview was cancelled.".to_owned()));
        }
        let Some(found) = self.drawn.find(title) else {
            let titles = self.drawn.titles();
            let suffix = if titles.is_empty() {
                "None has been drawn yet.".to_owned()
            } else {
                let joined = titles.iter().map(|t| json_quote(t)).collect::<Vec<_>>().join(", ");
                format!("Drawn so far: {joined}.")
            };
            return Err(ToolFailure(format!(
                "No visual titled {} was drawn in this reply. preview_visual sees only visuals drawn in this reply, after their render_ui or render_artifact call returned. {suffix}",
                json_quote(title)
            )));
        };
        let drawn = found.drawn;
        let version = found.version;
        let name = json_quote(drawn.title());
        {
            let attempts = self.attempts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(tried) = attempts.get(drawn.title()).filter(|t| t.version == version) {
                if tried.looked {
                    return Ok(AgentToolResult::text(format!(
                        "You already previewed this version of {name}. Redraw it with the same title first if you want to check a change; otherwise continue your reply."
                    )));
                }
                if tried.failures >= MAX_FAILED_PREVIEWS_PER_VERSION {
                    return Ok(AgentToolResult::text(format!(
                        "Aiden already tried to preview this version of {name} {MAX_FAILED_PREVIEWS_PER_VERSION} times without a picture. The person still sees it; continue your reply without a preview."
                    )));
                }
            }
        }
        let flight_key = format!("{}\u{0}{version}", drawn.title());
        {
            let mut in_flight = self.in_flight.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !in_flight.insert(flight_key.clone()) {
                return Ok(AgentToolResult::text(format!(
                    "A preview of {name} is already running for this version. Wait for its result instead of calling preview_visual twice in parallel."
                )));
            }
        }
        let _flight_guard = InFlightGuard { set: &self.in_flight, key: flight_key };
        let Some(capture) = self.capture.as_ref() else {
            return Ok(AgentToolResult::text(format!(
                "Aiden cannot draw previews in this session. The person still sees {name}; continue without a preview."
            )));
        };
        let outcome = capture(drawn.to_snapshot_visual(), signal).await;
        if matches!(outcome, VisualPreviewOutcome::Cancelled) {
            return Err(ToolFailure("The preview was cancelled.".to_owned()));
        }
        // A look, or a failed try, counts against this version.
        let image = match outcome {
            VisualPreviewOutcome::Captured { image } => {
                let mut attempts = self.attempts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let entry = attempts.entry(drawn.title().to_owned()).or_insert(AttemptRecord {
                    version,
                    failures: 0,
                    looked: false,
                });
                if entry.version != version {
                    *entry = AttemptRecord { version, failures: 0, looked: false };
                }
                entry.looked = true;
                image
            }
            other => {
                let failures = {
                    let mut attempts = self.attempts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    let entry = attempts.entry(drawn.title().to_owned()).or_insert(AttemptRecord {
                        version,
                        failures: 0,
                        looked: false,
                    });
                    if entry.version != version {
                        *entry = AttemptRecord { version, failures: 0, looked: false };
                    }
                    entry.failures += 1;
                    entry.failures
                };
                let another = if failures < MAX_FAILED_PREVIEWS_PER_VERSION {
                    "continue without a preview"
                } else {
                    "continue your reply without a preview; this version will not be previewed again"
                };
                let msg = match other {
                    VisualPreviewOutcome::Unavailable => {
                        format!("Aiden cannot draw previews right now. The person still sees {name}; {another}.")
                    }
                    VisualPreviewOutcome::Timeout { timeout_ms, queued } => {
                        let secs = (timeout_ms as f64 / 1000.0).round() as u64;
                        if queued {
                            format!(
                                "Aiden's capture window stayed busy for {secs} s, so {name} was not previewed. The person still sees it; {another}."
                            )
                        } else {
                            format!(
                                "Aiden could not capture {name} within {secs} s: it did not settle (its height kept changing, or a script kept it busy). The person still sees it. If it animates or grows on load, make it settle; otherwise {another}."
                            )
                        }
                    }
                    VisualPreviewOutcome::Failed { message } => {
                        format!("Aiden could not capture {name}: {message} The person still sees it; {another}.")
                    }
                    VisualPreviewOutcome::Captured { .. } | VisualPreviewOutcome::Cancelled => unreachable!(),
                };
                return Ok(AgentToolResult::text(msg));
            }
        };

        let width = drawn.layout().width();
        let kind_label = if drawn.is_html() { "render_artifact" } else { "render_ui" };
        let height_suffix = match image.height.filter(|&h| h > 0) {
            Some(h) => format!(": {h}px tall."),
            None => ".".to_owned(),
        };
        let mut lines = vec![format!(
            "Preview of {name} ({kind_label}, {} layout), drawn {width}px wide in the light theme{height_suffix} In the chat its width follows the window, so it can be somewhat narrower or wider.",
            drawn.layout().label()
        )];
        if let Some(h) = image.height.filter(|&h| h > 0) {
            lines.extend(height_notes(h));
        }
        if drawn.is_html() {
            if image.errors.is_empty() {
                lines.push("Its page logged no errors while drawing.".to_owned());
            } else {
                let bulleted = image.errors.iter().map(|e| format!("- {e}")).collect::<Vec<_>>().join("\n");
                lines.push(format!("Errors its page logged while drawing:\n{bulleted}"));
            }
        }
        lines.push(if self.supports_images {
            "The picture follows. If something is clipped, overlapping, empty or unreadable, fix it with one redraw under the same title (it replaces the visual in place); otherwise continue your reply. Do not preview it again unless you redraw it.".to_owned()
        } else {
            "This model cannot view images, so only the measurements come back. Fix what they point to with one redraw under the same title, or continue your reply.".to_owned()
        });

        let mut content = vec![Content::Text(TextContent { text: lines.join("\n"), text_signature: None })];
        if self.supports_images {
            content.push(Content::Image(ImageContent {
                data: base64::engine::general_purpose::STANDARD.encode(&image.bytes),
                mime_type: image.mime_type.to_owned(),
            }));
        }
        Ok(AgentToolResult { content, details: Some(Value::Null), ..AgentToolResult::default() })
    }
}
