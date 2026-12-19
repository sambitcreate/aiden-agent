//! `BrowserEngine` trait, real CEF sidecar process protocol (`SidecarBrowserEngine`),
//! and headless `BrowserService` state manager.
//!
//! Privacy & launch rule (AGENTS.md + plan §10): the CEF sidecar is NEVER started during app
//! startup, listing, or onboarding. Starting it requires an explicit [`UserAction`] token
//! constructed only in user-click / explicit tool-use paths. When the CEF sidecar binary is
//! unavailable (e.g. offline Mac build without CEF SDK), production paths return
//! [`BrowserEngineError::SidecarUnavailable`] and NEVER fabricate page content.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use serde::{Deserialize, Serialize};

pub use crate::bot_boundary::{
    BROWSER_BELONGS_TO_BOT, BROWSER_BOT_GRAB_REFUSED, BROWSER_BOUNDARY_ACTION_REFUSED,
    BROWSER_BOUNDARY_REFUSED_ACTIONS, BROWSER_HELD_FIELDS_UNAVAILABLE_TITLE, BROWSER_HELD_TAB_TITLE,
    BROWSER_PORT_BELONGS_TO_BOT, BrowserFieldProbe, BrowserProbeTarget, HELD_FIELDS_UNOBSERVED,
};
use crate::chat_presentation::{
    ActivationPrevious, ActivationTarget, BrowserPresentationIntent, RestoreSelectionCheck, ReusableTabCandidate,
    TabActivationParams, advance_browser_presentation_intent, can_admit_restore_selection, find_reusable_browser_tab,
    plan_browser_tab_activation, prune_remembered_browser_tab,
};
use crate::core_helpers::same_browser_page;
use crate::credential_boundary::{
    BROWSER_HELD_TAB_REFUSED, BROWSER_IMAGE_MASKED_NOTE, BROWSER_SENSITIVE_FIELD_SOURCE, BoundaryViewport,
    CredentialBoundaryPort, MaskedSnapshotImage, RawBitmap, assert_boundary_selector, boundary_refusal_of,
    browser_boundary_locator_expression, browser_boundary_name_source,
};
use crate::policies::{BrowserPermissionKind, can_grant_browser_permission, normalize_sign_in_origin};
use crate::types::{
    BrowserAgentAccessOverride, BrowserAppearance, BrowserBounds, BrowserCommandResult, BrowserDefaults,
    BrowserHeldForPerson, BrowserHistoryEntry, BrowserHoldReason, BrowserImage, BrowserProfile, BrowserProfileKind,
    BrowserRecording, BrowserServer, BrowserSnapshot, BrowserState, BrowserTab, BrowserViewport, MAX_BROWSER_TABS,
    resolve_browser_agent_access,
};

/// Proof that a browser engine launch was triggered by an explicit user or agent-tool action,
/// never by startup, listing, or onboarding (`docs/plans/rust-rune-port/integrations.md` §3.1).
#[must_use]
#[derive(Debug, Clone, Copy)]
pub struct UserAction {
    _private: (),
}

impl UserAction {
    /// Construct a token inside an explicit click/command/tool handler.
    pub fn explicit() -> Self {
        Self { _private: () }
    }
}

/// Why Record refuses: the engine captures frames but cannot encode a video yet.
pub const BROWSER_RECORDING_UNAVAILABLE: &str = "Browser recording isn't available in this version of Aiden yet.";

/// Errors returned by [`BrowserEngine`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BrowserEngineError {
    /// CEF sidecar binary is not installed or unavailable on this host.
    #[error("The Aiden browser engine (CEF sidecar) is not installed on this computer: {0}")]
    SidecarUnavailable(String),
    /// Sidecar process crashed or closed its pipe unexpectedly.
    #[error("The browser engine process exited unexpectedly: {0}")]
    ProcessCrashed(String),
    /// Operation timed out (e.g. runaway visual or unresponsive page).
    #[error("Browser engine request timed out after {0} ms")]
    Timeout(u64),
    /// Sidecar returned an application/navigation error.
    #[error("{0}")]
    CommandFailed(String),
    /// Transport / serialization error.
    #[error("Browser sidecar protocol error: {0}")]
    Protocol(String),
}

/// Wire request sent over newline-delimited JSON to the CEF sidecar's stdin.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarRequest {
    /// Monotonic request id.
    pub id: u64,
    /// Protocol method name (`create_page`, `navigate`, `snapshot`, `capture_html_snapshot`, etc.).
    pub method: String,
    /// Method parameters.
    pub params: serde_json::Value,
}

/// Wire response read over newline-delimited JSON from the CEF sidecar's stdout.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarResponse {
    /// Matching request id.
    pub id: u64,
    /// Success result JSON, when `error` is `None`.
    #[serde(default)]
    pub result: Option<serde_json::Value>,
    /// Error message, when failed.
    #[serde(default)]
    pub error: Option<String>,
}

/// Metadata returned when a page navigates or loads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnginePageInfo {
    /// Final committed URL.
    pub url: String,
    /// Document title.
    pub title: String,
    /// Back history available.
    #[serde(default)]
    pub can_go_back: bool,
    /// Forward history available.
    #[serde(default)]
    pub can_go_forward: bool,
}

/// Offline HTML visual snapshot capture request (for `visual_snapshots.rs`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HtmlSnapshotRequest {
    /// Self-contained offline guest HTML document (`wrapGenerativeUiHtml` with libraries inlined).
    pub guest_html: String,
    /// Column width in CSS pixels (720 standard, 1024 wide).
    pub column_width: u32,
    /// Outer canvas padding in CSS pixels (16).
    pub padding: u32,
    /// Maximum capture duration before abandoning the runaway guest (6,000 ms).
    pub timeout_ms: u64,
}

/// An encoded browser recording handed back by the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineRecording {
    /// Container type.
    pub mime_type: crate::recordings::BrowserRecordingMimeType,
    /// The video bytes.
    pub bytes: Vec<u8>,
    /// How long the recording ran.
    pub duration_ms: u64,
}

/// Captured PNG bytes for an HTML visual snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlSnapshotOutput {
    /// PNG bytes.
    pub png: Vec<u8>,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
}

/// Latest rendered software BGRA frame delivered by the CEF sidecar for a browser tab.
#[derive(Debug, Clone)]
pub struct EngineFrame {
    /// Pixel width.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
    /// Monotonic frame sequence number.
    pub frame_id: u64,
    /// Raw BGRA8 pixel buffer (`width * height * 4` bytes).
    pub bgra: Vec<u8>,
}

/// Latest `tab_update` push event the CEF sidecar sent for one tab (title, URL, loading and
/// history after an asynchronous navigation finished).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnginePageUpdate {
    /// Committed URL, title and history flags.
    pub info: EnginePageInfo,
    /// The page is still loading.
    pub loading: bool,
    /// Load error text, if the main frame failed.
    pub error: Option<String>,
    /// The renderer process crashed.
    pub crashed: bool,
    /// Monotonic sequence number of this update.
    pub seq: u64,
    /// Main-frame navigations started in the engine (`navigationSequence`), a reload included.
    pub navigation_sequence: u64,
    /// Main-frame documents committed in the engine (`committedNavigation`).
    pub committed_navigation: u64,
    /// NOTE O-browser10: `render-process-gone` events so far for this tab. Each new one is a crash
    /// the service counts (`tab.crashTimes`), even while the page still shows the previous crash.
    pub crashes: u64,
}

/// NOTE O-browser14: one ordered main-frame navigation notification of a tab (engine `nav` push
/// event): the webContents and webRequest events `service.ts` observes (`did-start-navigation`,
/// `onBeforeRequest`, `onHeadersReceived`, `onErrorOccurred`, `did-navigate`, `did-fail-load`,
/// `did-stop-loading`, `render-process-gone`, a new main-frame renderer), each with the guest's
/// own state when it was delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineNavEvent {
    /// `start`, `request`, `response`, `request_error`, `commit`, `fail`, `stop`, `gone`,
    /// `renderer`.
    pub kind: String,
    /// The URL (`start`, `request`, `commit`).
    pub url: Option<String>,
    /// The page started this navigation itself (`will-navigate`), not the engine's `loadURL`.
    pub renderer: bool,
    /// The main-frame request (`details.id`).
    pub request_id: Option<u64>,
    /// The response status (`response`).
    pub status: Option<i64>,
    /// `wc.isCrashed()`.
    pub crashed: bool,
    /// `wc.isLoadingMainFrame()`.
    pub loading: bool,
    /// `wc.getOSProcessId() > 0`.
    pub live: bool,
    /// The error text (`fail`).
    pub description: Option<String>,
    /// The error code (`fail`).
    pub code: Option<i64>,
    /// NOTE Gate-rest2: `isSameDocument` (`start`): a fragment or `pushState` navigation.
    pub same_document: bool,
    /// NOTE Gate-rest2: Chromium's error name (`fail`, `errorDescription`), e.g. `ERR_ABORTED`.
    pub name: Option<String>,
}

impl EngineNavEvent {
    /// Parse a `nav` push event's params.
    pub fn from_params(params: &serde_json::Value) -> Option<(String, Self)> {
        let tab_id = params.get("tabId")?.as_str()?.to_owned();
        let text = |k: &str| params.get(k).and_then(serde_json::Value::as_str).map(str::to_owned);
        let flag = |k: &str| params.get(k).and_then(serde_json::Value::as_bool).unwrap_or(false);
        Some((
            tab_id,
            Self {
                kind: text("kind")?,
                url: text("url"),
                renderer: flag("renderer"),
                request_id: params.get("id").and_then(serde_json::Value::as_u64),
                status: params.get("status").and_then(serde_json::Value::as_i64),
                crashed: flag("crashed"),
                loading: flag("loading"),
                live: params.get("live").and_then(serde_json::Value::as_bool).unwrap_or(true),
                description: text("description"),
                code: params.get("code").and_then(serde_json::Value::as_i64),
                same_document: flag("sameDocument"),
                name: text("name"),
            },
        ))
    }
}

/// Find-in-page match summary emitted by the CEF sidecar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EngineFindState {
    /// Total matches on the page.
    pub count: u32,
    /// 1-based active match ordinal.
    pub active: u32,
}

/// Abstraction over the out-of-process CEF sidecar engine (`SidecarBrowserEngine` in production;
/// deterministic or subprocess fake engines in tests).
/// A page a tab asked to open (`window.open`, a `target=_blank` link): engine push event
/// `popup { tabId, url }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnginePopup {
    /// The source tab.
    pub tab_id: String,
    /// The requested URL.
    pub url: String,
}

/// Where [`BrowserService::open_engine_popups`] sent a popup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserPopupOutcome {
    /// Opened as a new Aiden tab in the source tab's workspace.
    Tab {
        /// Workspace id.
        workspace_id: String,
        /// The new tab.
        tab_id: String,
    },
    /// The person prefers the system browser: the host opens `url` there.
    External(String),
}

pub trait BrowserEngine: Send + Sync {
    /// Whether the engine process is currently running.
    fn is_running(&self) -> bool;

    /// Whether the engine can start on explicit use, without starting it. The default reports
    /// available; [`SidecarBrowserEngine`] reports [`BrowserEngineError::SidecarUnavailable`] when
    /// no sidecar binary is installed.
    fn availability(&self) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// Create a page for `(workspace_id, tab_id, profile_id)` and optionally navigate to `url`.
    fn create_page(
        &self,
        _action: UserAction,
        workspace_id: &str,
        tab_id: &str,
        profile_id: &str,
        url: Option<&str>,
    ) -> Result<EnginePageInfo, BrowserEngineError>;

    /// Navigate an existing page to `url`.
    fn navigate(&self, tab_id: &str, url: &str) -> Result<EnginePageInfo, BrowserEngineError>;

    /// NOTE O-browser14: navigate and, with `wait`, answer once the page loaded (or `timeout_ms`
    /// passed); without it answer once the load started (`readiness: "none"`). The default waits
    /// as [`Self::navigate`] does.
    fn navigate_with(
        &self,
        tab_id: &str,
        url: &str,
        _wait: bool,
        _timeout_ms: Option<u64>,
    ) -> Result<EnginePageInfo, BrowserEngineError> {
        self.navigate(tab_id, url)
    }

    /// NOTE O-browser14: whether this engine reports ordered [`EngineNavEvent`]s. Then the
    /// service observes navigations and crashes from them, as `service.ts` does from the guest's
    /// events; otherwise it reads [`Self::latest_page_update`] alone.
    fn reports_navigation_events(&self) -> bool {
        false
    }

    /// NOTE O-browser14: the [`EngineNavEvent`]s `tab_id` reported since the last call, in order.
    fn take_navigation_events(&self, _tab_id: &str) -> Vec<EngineNavEvent> {
        Vec::new()
    }

    /// Reload an existing page.
    fn reload(&self, tab_id: &str, ignore_cache: bool) -> Result<EnginePageInfo, BrowserEngineError>;

    /// NOTE O-browser14: reload and, unless `wait`, answer once the reload started. The default
    /// waits as [`Self::reload`] does.
    fn reload_with(&self, tab_id: &str, ignore_cache: bool, _wait: bool) -> Result<EnginePageInfo, BrowserEngineError> {
        self.reload(tab_id, ignore_cache)
    }

    /// Navigate back.
    fn go_back(&self, tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError>;

    /// Navigate forward.
    fn go_forward(&self, tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError>;

    /// Close a page.
    fn close_page(&self, tab_id: &str) -> Result<(), BrowserEngineError>;

    /// Update viewport / zoom / appearance / muted state on the engine page.
    fn set_page_state(
        &self,
        _tab_id: &str,
        _viewport: Option<&BrowserViewport>,
        _zoom: Option<f64>,
        _appearance: Option<BrowserAppearance>,
        _muted: Option<bool>,
    ) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// Capture a structured snapshot (page text, actionable elements, optional screenshot).
    fn snapshot(
        &self,
        tab_id: &str,
        tab: &BrowserTab,
        include_image: bool,
    ) -> Result<BrowserSnapshot, BrowserEngineError>;

    /// Execute an interaction (`click`, `type`, `press`, `scroll`, `evaluate`, `wait_for`).
    fn interact(
        &self,
        tab_id: &str,
        action: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, BrowserEngineError>;

    /// Render an offline HTML visual guest document to PNG, abandoning it after `timeout_ms`.
    fn capture_html_snapshot(&self, _request: &HtmlSnapshotRequest) -> Result<HtmlSnapshotOutput, BrowserEngineError> {
        Err(BrowserEngineError::SidecarUnavailable(
            "CEF sidecar binary is not bundled in this offline build".to_owned(),
        ))
    }

    /// Stop an active load on `tab_id`.
    fn stop_load(&self, _tab_id: &str) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// Start recording `tab_id` at `fps` (`record_start`): the engine encodes the page's frames
    /// into a video until [`BrowserEngine::stop_recording`].
    fn start_recording(&self, _tab_id: &str, _fps: u32) -> Result<(), BrowserEngineError> {
        Err(BrowserEngineError::CommandFailed(BROWSER_RECORDING_UNAVAILABLE.to_owned()))
    }

    /// Stop recording `tab_id` (`record_stop`) and hand back the encoded video. A recording the
    /// five-minute limit already stopped is returned here once.
    fn stop_recording(&self, _tab_id: &str) -> Result<EngineRecording, BrowserEngineError> {
        Err(BrowserEngineError::CommandFailed(BROWSER_RECORDING_UNAVAILABLE.to_owned()))
    }

    /// Resize the offscreen CEF viewport of `tab_id`.
    fn resize(&self, _tab_id: &str, _width: f32, _height: f32, _scale: f32) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// Forward a pointer/mouse event (`move`, `down`, `up`, `leave`) to `tab_id`.
    #[allow(clippy::too_many_arguments)]
    fn send_mouse(
        &self,
        _tab_id: &str,
        _kind: &str,
        _x: f32,
        _y: f32,
        _button: &str,
        _modifiers: u32,
        _click_count: i32,
    ) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// Forward a scroll wheel event to `tab_id`.
    fn send_wheel(
        &self,
        _tab_id: &str,
        _x: f32,
        _y: f32,
        _delta_x: i32,
        _delta_y: i32,
        _modifiers: u32,
    ) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// Forward a keyboard event (`down`, `up`, `char`) to `tab_id`.
    fn send_key(
        &self,
        _tab_id: &str,
        _kind: &str,
        _key: &str,
        _text: Option<&str>,
        _modifiers: u32,
    ) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// Run Find-in-Page on `tab_id`.
    fn find(
        &self,
        _tab_id: &str,
        _text: &str,
        _forward: bool,
        _match_case: bool,
        _find_next: bool,
    ) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// Stop Find-in-Page on `tab_id`.
    fn stop_find(&self, _tab_id: &str, _clear_selection: bool) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// Capture a PNG screenshot of `tab_id`.
    fn screenshot(&self, _tab_id: &str) -> Result<BrowserImage, BrowserEngineError> {
        Err(BrowserEngineError::SidecarUnavailable("screenshot unsupported by this engine".to_owned()))
    }

    /// Latest rendered BGRA frame for `tab_id`, if any.
    /// The tab's newest frame only when its `frame_id` differs from `last_frame_id`, so a caller
    /// polling every tick copies the pixel buffer only for a frame it has not drawn yet.
    fn latest_frame_if_changed(&self, tab_id: &str, last_frame_id: Option<u64>) -> Option<EngineFrame> {
        self.latest_frame(tab_id).filter(|frame| Some(frame.frame_id) != last_frame_id)
    }

    /// Which engine process the tabs live in: a new value after the engine process restarted,
    /// so a caller holding tab ids from an older process knows they are gone. The default never
    /// changes (an engine without a separate process).
    fn process_generation(&self) -> u64 {
        0
    }

    fn latest_frame(&self, _tab_id: &str) -> Option<EngineFrame> {
        None
    }

    /// Latest Find-in-Page match state for `tab_id`, if any.
    fn find_state(&self, _tab_id: &str) -> Option<EngineFindState> {
        None
    }

    /// Latest `tab_update` the engine pushed for `tab_id`, if any.
    fn latest_page_update(&self, _tab_id: &str) -> Option<EnginePageUpdate> {
        None
    }

    /// NOTE O-browser13: the page's favicon URL (`page-favicon-updated`), if it named one.
    fn page_favicon(&self, _tab_id: &str) -> Option<String> {
        None
    }

    /// NOTE O-browser13: the favicon at `url` as PNG bytes, downloaded through `tab_id`'s own
    /// request context (the tab strip's `<img src={tab.favicon}>`). An error is the `<img>`'s
    /// onError: the strip keeps its globe.
    fn favicon_image(&self, _tab_id: &str, _url: &str) -> Result<Vec<u8>, BrowserEngineError> {
        Err(BrowserEngineError::SidecarUnavailable("This browser engine has no favicons.".to_owned()))
    }

    /// List cookies via the sidecar.
    fn cookies_list(&self, _url: Option<&str>) -> Result<serde_json::Value, BrowserEngineError> {
        Ok(serde_json::json!([]))
    }

    /// Set a cookie via the sidecar.
    fn cookies_set(&self, _cookie: serde_json::Value) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// Delete cookies via the sidecar.
    fn cookies_delete(&self, _url: Option<&str>, _name: Option<&str>) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// NOTE O-browser5a2: Import browser cookies (`importBrowserCookies`' `cookies.set` loop):
    /// set `cookies` (`aiden_browser::import::imported_cookie_wire`) in `profile_id` and return how
    /// many the profile accepted. Starts the engine: only the explicit Import action calls it.
    fn import_cookies(&self, _profile_id: &str, _cookies: Vec<serde_json::Value>) -> Result<usize, BrowserEngineError> {
        Err(BrowserEngineError::SidecarUnavailable("This browser engine cannot import cookies.".to_owned()))
    }

    /// Pages the engine was asked to open from a page (`window.open`, `target=_blank`) since the
    /// last call. The engine never opens an OS window for them; the service decides.
    fn take_popups(&self) -> Vec<EnginePopup> {
        Vec::new()
    }

    /// Erase a deleted profile's storage and cache (`session.clearStorageData()` +
    /// `session.clearCache()` in `profile_delete`). An error keeps the profile.
    fn clear_profile_data(&self, _profile_id: &str) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// Shut down the sidecar process cleanly (e.g. on app exit).
    fn shutdown(&self) {}

    /// Tell the engine whether the panel shows a tab (`visible`) and whether its scheduling may
    /// be throttled while hidden (`webContents.setBackgroundThrottling`). `None` keeps a value.
    /// Never starts the engine.
    fn set_tab_scheduling(
        &self,
        _tab_id: &str,
        _visible: Option<bool>,
        _background_throttling: Option<bool>,
    ) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// The tab's scheduling as the engine applies it (`webContents.getBackgroundThrottling()`).
    fn tab_scheduling(&self, _tab_id: &str) -> Result<EngineScheduling, BrowserEngineError> {
        Err(BrowserEngineError::CommandFailed("This browser engine does not report scheduling.".to_owned()))
    }

    /// One part of `BrowserPrivateSession.clear()` for a private profile's session:
    /// `clearStorageData`, `clearCache` or `clearAuthCache`. Never starts the engine.
    fn clear_private_session(&self, _profile_id: &str, _part: PrivateSessionPart) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// Replace the engine's file-preview grant table: every tab request loses the preview header
    /// and cookies, and a granted same-origin preview request gets its token
    /// (`onBeforeSendHeaders` in `service.ts`). Never starts the engine.
    fn set_preview_grants(&self, _grants: &[crate::files::PreviewGrant]) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// Open `tab_id` as an offline page at `url` (`width`x`height` CSS px): every navigation
    /// other than `data:`/`about:` is cancelled and no network request leaves the tab. Used for
    /// live inline HTML visual guests ([`crate::guest_page`]); starts the engine.
    fn create_offline_page(
        &self,
        _tab_id: &str,
        _url: &str,
        _width: f32,
        _height: f32,
    ) -> Result<(), BrowserEngineError> {
        Err(BrowserEngineError::SidecarUnavailable("This browser engine cannot draw guest pages.".to_owned()))
    }

    /// Open one live design canvas frame ([`crate::design_page`]); starts the engine. Returns once
    /// the page is loading; everything it asks and reports goes to the design page handler.
    fn create_design_page(&self, _page: &crate::design_page::DesignPage) -> Result<(), BrowserEngineError> {
        Err(BrowserEngineError::SidecarUnavailable("This browser engine cannot draw design pages.".to_owned()))
    }

    /// Who answers and hears the design pages' events. It runs on the engine's reader thread, so
    /// it must not wait for the engine.
    fn set_design_page_handler(&self, _handler: Option<crate::design_page::DesignPageHandler>) {}

    /// Send a design page one answer or post, without waiting for a reply.
    fn design_page_message(&self, _message: &crate::design_page::DesignPageMessage) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// The guest events an offline guest page relayed since the last call
    /// ([`crate::guest_page::GuestPageEvent`]).
    fn take_guest_events(&self, _tab_id: &str) -> Vec<crate::guest_page::GuestPageEvent> {
        Vec::new()
    }

    /// `webContents.openDevTools({mode:'detach'})` for `tab_id`. The engine opens the DevTools
    /// front-end windowless, so no OS window appears.
    fn open_dev_tools(&self, _tab_id: &str) -> Result<(), BrowserEngineError> {
        Err(BrowserEngineError::SidecarUnavailable("This browser engine cannot open DevTools.".to_owned()))
    }

    /// `webContents.closeDevTools()` for `tab_id`.
    fn close_dev_tools(&self, _tab_id: &str) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// `webContents.isDevToolsOpened()` for `tab_id`.
    fn dev_tools_open(&self, _tab_id: &str) -> Result<bool, BrowserEngineError> {
        Ok(false)
    }

    /// Open `tab_id` at `entry` with every other network request aborted and recorded (Playwright's
    /// `page.route('**/*')` fulfilling one entry URL), running `init_script` at the start of every
    /// document (`page.addInitScript`). `data:`, `about:` and `blob:` loads are not network.
    fn create_routed_page(
        &self,
        _tab_id: &str,
        _entry: &str,
        _width: f32,
        _height: f32,
        _init_script: Option<&str>,
    ) -> Result<(), BrowserEngineError> {
        Err(BrowserEngineError::SidecarUnavailable("This browser engine cannot route page requests.".to_owned()))
    }

    /// The requests a [`BrowserEngine::create_routed_page`] tab aborted, in order.
    fn routed_requests(&self, _tab_id: &str) -> Result<Vec<String>, BrowserEngineError> {
        Ok(Vec::new())
    }
}

/// A part of a private session [`BrowserEngine::clear_private_session`] clears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivateSessionPart {
    /// `session.clearStorageData()`: cookies, local storage, IndexedDB, service workers.
    Storage,
    /// `session.clearCache()`: the HTTP cache.
    Cache,
    /// `session.clearAuthCache()`: HTTP Basic/NTLM credentials.
    Auth,
}

impl PrivateSessionPart {
    fn wire(self) -> &'static str {
        match self {
            Self::Storage => "storage",
            Self::Cache => "cache",
            Self::Auth => "auth",
        }
    }
}

/// A tab's scheduling as the engine applies it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineScheduling {
    /// The panel shows the tab.
    pub visible: bool,
    /// `webContents.getBackgroundThrottling()`.
    pub background_throttling: bool,
    /// Chromium sees the page as hidden (`WasHidden`).
    pub hidden: bool,
    /// The page's `document.visibilityState`, when reported.
    #[serde(default)]
    pub visibility_state: Option<String>,
}

type PendingWaiters = Arc<Mutex<HashMap<u64, std::sync::mpsc::Sender<Result<serde_json::Value, BrowserEngineError>>>>>;

struct SidecarProcess {
    child: Child,
    stdin: ChildStdin,
    waiters: PendingWaiters,
}

/// Real out-of-process CEF sidecar engine client speaking newline-delimited JSON (`aiden-ndjson-v1`)
/// over stdio with an asynchronous reader thread that demultiplexes RPC replies and push events
/// (`frame`, `tab_update`, `find_result`, `download`).
///
/// Never spawns until [`UserAction`] triggers [`BrowserEngine::create_page`] or
/// [`BrowserEngine::capture_html_snapshot`].
pub struct SidecarBrowserEngine {
    popups: Arc<Mutex<Vec<EnginePopup>>>,
    guest_events: Arc<Mutex<HashMap<String, Vec<crate::guest_page::GuestPageEvent>>>>,
    /// Answers and hears the design pages ([`BrowserEngine::set_design_page_handler`]).
    design_handler: Arc<Mutex<Option<crate::design_page::DesignPageHandler>>>,
    /// NOTE O-browser14: each tab's unread `nav` events, in order.
    nav_events: Arc<Mutex<HashMap<String, Vec<EngineNavEvent>>>>,
    binary_path: Option<PathBuf>,
    next_id: AtomicU64,
    process: Mutex<Option<SidecarProcess>>,
    frames: Arc<Mutex<HashMap<String, EngineFrame>>>,
    find_states: Arc<Mutex<HashMap<String, EngineFindState>>>,
    page_updates: Arc<Mutex<HashMap<String, EnginePageUpdate>>>,
    /// NOTE O-browser13: each tab's favicon URL (`page-favicon-updated`).
    favicons: Arc<Mutex<HashMap<String, String>>>,
    profile_dir: Option<PathBuf>,
    ephemeral: bool,
    /// Extra switches for the sidecar process ([`SidecarBrowserEngine::with_engine_args`]).
    engine_args: Vec<String>,
    /// The last `preview_grants_set` payload: kept while the engine is stopped and sent before
    /// the page that starts it, so a preview's first subresources already carry their token.
    preview_grants: Mutex<Option<serde_json::Value>>,
    /// How long one request waits for the engine's reply ([`RPC_TIMEOUT`] unless a test shortens it).
    rpc_timeout: Duration,
    /// Bumped each time a new engine process is spawned ([`BrowserEngine::process_generation`]).
    generation: AtomicU64,
    /// Whether the engine may encrypt its profile with the macOS Keychain's Safe Storage key
    /// ([`SidecarBrowserEngine::with_os_keychain`]); otherwise it is told to use the mock key.
    os_keychain: bool,
}

/// How long one engine request waits for its reply.
const RPC_TIMEOUT: Duration = Duration::from_secs(30);

impl std::fmt::Debug for SidecarBrowserEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SidecarBrowserEngine").field("binary_path", &self.binary_path).finish_non_exhaustive()
    }
}

impl SidecarBrowserEngine {
    /// Discover a bundled or configured CEF sidecar binary without launching it.
    pub fn discover(explicit_path: Option<PathBuf>) -> Self {
        // CEF finds its framework beside the engine's own `current_exe`, which is the spawn path
        // as given: a relative path (a dev `./target/debug/aiden-desktop`) must become absolute.
        let binary_path = explicit_path
            .filter(|p| p.is_file())
            .or_else(find_bundled_sidecar)
            .map(|p| std::fs::canonicalize(&p).unwrap_or(p));
        Self {
            binary_path,
            next_id: AtomicU64::new(1),
            process: Mutex::new(None),
            frames: Arc::new(Mutex::new(HashMap::new())),
            find_states: Arc::new(Mutex::new(HashMap::new())),
            page_updates: Arc::new(Mutex::new(HashMap::new())),
            favicons: Arc::new(Mutex::new(HashMap::new())),
            popups: Arc::new(Mutex::new(Vec::new())),
            guest_events: Arc::new(Mutex::new(HashMap::new())),
            design_handler: Arc::default(),
            nav_events: Arc::new(Mutex::new(HashMap::new())),
            profile_dir: None,
            ephemeral: false,
            engine_args: Vec::new(),
            preview_grants: Mutex::new(None),
            rpc_timeout: RPC_TIMEOUT,
            generation: AtomicU64::new(0),
            os_keychain: false,
        }
    }

    /// Construct with an explicit sidecar binary path (used by production packaging and tests).
    pub fn with_binary(path: PathBuf) -> Self {
        Self {
            binary_path: Some(std::fs::canonicalize(&path).unwrap_or(path)),
            next_id: AtomicU64::new(1),
            process: Mutex::new(None),
            frames: Arc::new(Mutex::new(HashMap::new())),
            find_states: Arc::new(Mutex::new(HashMap::new())),
            page_updates: Arc::new(Mutex::new(HashMap::new())),
            favicons: Arc::new(Mutex::new(HashMap::new())),
            popups: Arc::new(Mutex::new(Vec::new())),
            guest_events: Arc::new(Mutex::new(HashMap::new())),
            design_handler: Arc::default(),
            nav_events: Arc::new(Mutex::new(HashMap::new())),
            profile_dir: None,
            ephemeral: false,
            engine_args: Vec::new(),
            preview_grants: Mutex::new(None),
            rpc_timeout: RPC_TIMEOUT,
            generation: AtomicU64::new(0),
            os_keychain: false,
        }
    }

    /// Drop any discovered binary so the engine reports unavailable and never spawns. The e2e
    /// harness uses this (via `AIDEN_BROWSER_ENGINE_DISCOVERY=off`) so a test only gets the real
    /// engine when it injects one explicitly against loopback pages.
    #[must_use]
    pub fn without_binary(mut self) -> Self {
        self.binary_path = None;
        self
    }

    /// Keep the engine's persistent CEF profile (cookies, cache, sign-ins) in `dir`, passed to the
    /// sidecar as `AIDEN_BROWSER_PROFILE`. The desktop app uses `<userData>/browser/engine-profile`.
    #[must_use]
    pub fn with_profile_dir(mut self, dir: PathBuf) -> Self {
        self.profile_dir = Some(dir);
        self
    }

    /// Run the sidecar with `--ephemeral`: a throwaway profile deleted on exit (tests, scratch).
    #[must_use]
    pub fn ephemeral(mut self) -> Self {
        self.ephemeral = true;
        self
    }

    /// NOTE O-browser9: extra Chromium switches for the sidecar process (tests: a loopback
    /// `--host-resolver-rules` map). The desktop app never passes any.
    #[must_use]
    pub fn with_engine_args(mut self, args: Vec<String>) -> Self {
        self.engine_args = args;
        self
    }

    /// NOTE O-browser14: start the sidecar with its test-only control surface (`--test-hooks`):
    /// [`Self::test_hook`] can then hold and re-deliver a tab's engine events and DevTools replies.
    /// The desktop app never calls this, and the engine refuses every `test_*` method without it.
    #[must_use]
    pub fn with_test_hooks(mut self) -> Self {
        self.engine_args.push("--test-hooks".to_owned());
        self
    }

    /// NOTE O-browser14: call one `test_*` method of an engine started [`Self::with_test_hooks`].
    pub fn test_hook(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value, BrowserEngineError> {
        if !method.starts_with("test_") {
            return Err(BrowserEngineError::CommandFailed(format!("{method} is not a test hook")));
        }
        self.rpc(method, params)
    }

    /// The resolved binary path, if present on disk.
    pub fn binary_path(&self) -> Option<&Path> {
        self.binary_path.as_deref()
    }

    /// Let the engine encrypt its lasting profile with the macOS Keychain's Safe Storage key, as
    /// Electron's session does. Only the desktop app's own engine does this; every other engine
    /// (each one a test starts) is told to use Chromium's mock key, so tests never touch the
    /// real Keychain.
    #[must_use]
    pub fn with_os_keychain(mut self) -> Self {
        self.os_keychain = true;
        self
    }

    /// How long each request waits for the engine's reply (default 30 s). Tests shorten it.
    #[must_use]
    pub fn with_rpc_timeout(mut self, timeout: Duration) -> Self {
        self.rpc_timeout = timeout;
        self
    }

    /// Requests still waiting for the running engine's reply.
    pub fn pending_replies(&self) -> usize {
        self.process
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|proc| proc.waiters.lock().unwrap_or_else(|e| e.into_inner()).len()))
            .unwrap_or(0)
    }

    fn ensure_process<'a>(
        &self,
        guard: &'a mut Option<SidecarProcess>,
    ) -> Result<&'a mut SidecarProcess, BrowserEngineError> {
        if let Some(proc) = guard.as_mut()
            && let Ok(Some(status)) = proc.child.try_wait()
        {
            *guard = None;
            return Err(BrowserEngineError::ProcessCrashed(format!("exited with {status}")));
        }
        if guard.is_none() {
            let Some(bin) = &self.binary_path else {
                return Err(BrowserEngineError::SidecarUnavailable(
                    "Aiden Browser Engine (CEF) is not present beside the executable".to_owned(),
                ));
            };
            if !bin.is_file() {
                return Err(BrowserEngineError::SidecarUnavailable(format!(
                    "sidecar binary not found at {}",
                    bin.display()
                )));
            }
            let mut cmd = Command::new(bin);
            cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
            if let Some(dir) = &self.profile_dir {
                cmd.env("AIDEN_BROWSER_PROFILE", dir);
            }
            if self.ephemeral {
                cmd.arg("--ephemeral");
            }
            if !self.os_keychain {
                cmd.env("AIDEN_BROWSER_MOCK_KEYCHAIN", "1");
            }
            cmd.args(&self.engine_args);
            let mut child = aiden_core::spawn_lock::spawn(&mut cmd)
                .map_err(|e| BrowserEngineError::SidecarUnavailable(e.to_string()))?;
            let stdin =
                child.stdin.take().ok_or_else(|| BrowserEngineError::Protocol("missing sidecar stdin".to_owned()))?;
            let stdout =
                child.stdout.take().ok_or_else(|| BrowserEngineError::Protocol("missing sidecar stdout".to_owned()))?;
            let waiters: PendingWaiters = Arc::new(Mutex::new(HashMap::new()));
            let waiters_bg = Arc::clone(&waiters);
            let frames_bg = Arc::clone(&self.frames);
            let find_bg = Arc::clone(&self.find_states);
            let pages_bg = Arc::clone(&self.page_updates);
            let favicons_bg = Arc::clone(&self.favicons);
            let popups_bg = Arc::clone(&self.popups);
            let guests_bg = Arc::clone(&self.guest_events);
            let navs_bg = Arc::clone(&self.nav_events);
            let design_bg = Arc::clone(&self.design_handler);
            let mut page_seq: u64 = 0;
            // NOTE O-browser10: the sidecar reports `crashed`; each false -> true flip is one
            // `render-process-gone`.
            let mut crash_counts: HashMap<String, (bool, u64)> = HashMap::new();
            std::thread::Builder::new()
                .name("aiden-browser-sidecar-reader".to_owned())
                .spawn(move || {
                    let mut reader = BufReader::new(stdout);
                    let mut line = String::new();
                    loop {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                let trimmed = line.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
                                    continue;
                                };
                                if let Some(id) = val.get("id").and_then(serde_json::Value::as_u64) {
                                    let res = if let Some(err) = val.get("error").and_then(serde_json::Value::as_str) {
                                        Err(BrowserEngineError::CommandFailed(err.to_owned()))
                                    } else {
                                        Ok(val.get("result").cloned().unwrap_or(serde_json::Value::Null))
                                    };
                                    if let Some(tx) = waiters_bg.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                                        drop(tx.send(res));
                                    }
                                    continue;
                                }
                                if let Some(event) = val.get("event").and_then(serde_json::Value::as_str) {
                                    let val = val.get("params").cloned().unwrap_or(serde_json::Value::Null);
                                    match event {
                                        "frame" => {
                                            if let (Some(tab_id), Some(w), Some(h), Some(b64)) = (
                                                val.get("tabId").and_then(serde_json::Value::as_str),
                                                val.get("width").and_then(serde_json::Value::as_u64),
                                                val.get("height").and_then(serde_json::Value::as_u64),
                                                val.get("bgraBase64").and_then(serde_json::Value::as_str),
                                            ) && let Ok(bgra) = base64::engine::general_purpose::STANDARD.decode(b64)
                                            {
                                                let frame_id =
                                                    val.get("frameId").and_then(serde_json::Value::as_u64).unwrap_or(1);
                                                frames_bg.lock().unwrap_or_else(|e| e.into_inner()).insert(
                                                    tab_id.to_owned(),
                                                    EngineFrame { width: w as u32, height: h as u32, frame_id, bgra },
                                                );
                                            }
                                        }
                                        "tab_update" => {
                                            if let Some(tab_id) = val.get("tabId").and_then(serde_json::Value::as_str) {
                                                page_seq += 1;
                                                let text = |k: &str| {
                                                    val.get(k).and_then(serde_json::Value::as_str).map(str::to_owned)
                                                };
                                                let flag = |k: &str| {
                                                    val.get(k).and_then(serde_json::Value::as_bool).unwrap_or(false)
                                                };
                                                let crashed = flag("crashed");
                                                let entry = crash_counts.entry(tab_id.to_owned()).or_default();
                                                if crashed && !entry.0 {
                                                    entry.1 += 1;
                                                }
                                                entry.0 = crashed;
                                                let crashes = entry.1;
                                                let update = EnginePageUpdate {
                                                    info: EnginePageInfo {
                                                        url: text("url").unwrap_or_default(),
                                                        title: text("title").unwrap_or_default(),
                                                        can_go_back: flag("canGoBack"),
                                                        can_go_forward: flag("canGoForward"),
                                                    },
                                                    loading: flag("loading"),
                                                    error: text("error").filter(|e| !e.is_empty()),
                                                    crashed,
                                                    crashes,
                                                    seq: page_seq,
                                                    navigation_sequence: val
                                                        .get("navigationSequence")
                                                        .and_then(serde_json::Value::as_u64)
                                                        .unwrap_or(0),
                                                    committed_navigation: val
                                                        .get("committedNavigation")
                                                        .and_then(serde_json::Value::as_u64)
                                                        .unwrap_or(0),
                                                };
                                                pages_bg
                                                    .lock()
                                                    .unwrap_or_else(|e| e.into_inner())
                                                    .insert(tab_id.to_owned(), update);
                                                if let Some(favicon) = text("favicon") {
                                                    favicons_bg
                                                        .lock()
                                                        .unwrap_or_else(|e| e.into_inner())
                                                        .insert(tab_id.to_owned(), favicon);
                                                }
                                            }
                                        }
                                        "guest_message" => {
                                            if let (Some(tab_id), Some(event)) = (
                                                val.get("tabId").and_then(serde_json::Value::as_str),
                                                val.get("record")
                                                    .and_then(crate::guest_page::GuestPageEvent::from_relay),
                                            ) {
                                                let mut guests = guests_bg.lock().unwrap_or_else(|e| e.into_inner());
                                                let queue = guests.entry(tab_id.to_owned()).or_default();
                                                // A guest that floods its parent keeps only its newest events.
                                                if queue.len() >= 256 {
                                                    queue.remove(0);
                                                }
                                                queue.push(event);
                                            }
                                        }
                                        design if design.starts_with("design_") => {
                                            let handler = design_bg.lock().unwrap_or_else(|e| e.into_inner()).clone();
                                            if let Some(handler) = handler
                                                && let Some(event) =
                                                    crate::design_page::DesignPageEvent::parse(design, &val)
                                            {
                                                handler(event);
                                            }
                                        }
                                        // NOTE O-browser14: ordered navigation notifications.
                                        "nav" => {
                                            if let Some((tab_id, event)) = EngineNavEvent::from_params(&val) {
                                                let mut navs = navs_bg.lock().unwrap_or_else(|e| e.into_inner());
                                                let queue = navs.entry(tab_id).or_default();
                                                if queue.len() >= 1024 {
                                                    queue.remove(0);
                                                }
                                                queue.push(event);
                                            }
                                        }
                                        "popup" => {
                                            if let (Some(tab_id), Some(url)) = (
                                                val.get("tabId").and_then(serde_json::Value::as_str),
                                                val.get("url").and_then(serde_json::Value::as_str),
                                            ) {
                                                popups_bg.lock().unwrap_or_else(|e| e.into_inner()).push(EnginePopup {
                                                    tab_id: tab_id.to_owned(),
                                                    url: url.to_owned(),
                                                });
                                            }
                                        }
                                        "find_result" => {
                                            if let Some(tab_id) = val.get("tabId").and_then(serde_json::Value::as_str) {
                                                let count =
                                                    val.get("count").and_then(serde_json::Value::as_u64).unwrap_or(0)
                                                        as u32;
                                                let active = val
                                                    .get("activeMatch")
                                                    .and_then(serde_json::Value::as_u64)
                                                    .unwrap_or(0)
                                                    as u32;
                                                find_bg
                                                    .lock()
                                                    .unwrap_or_else(|e| e.into_inner())
                                                    .insert(tab_id.to_owned(), EngineFindState { count, active });
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                    let mut pending = waiters_bg.lock().unwrap_or_else(|e| e.into_inner());
                    for (_, tx) in pending.drain() {
                        drop(
                            tx.send(Err(BrowserEngineError::ProcessCrashed("EOF reading sidecar response".to_owned()))),
                        );
                    }
                })
                .map_err(|e| BrowserEngineError::Protocol(e.to_string()))?;
            *guard = Some(SidecarProcess { child, stdin, waiters });
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
        guard.as_mut().ok_or_else(|| BrowserEngineError::Protocol("sidecar state unavailable".to_owned()))
    }

    /// Send a request whose reply nobody waits for, in order with every other request, to a
    /// running engine only. A lease release is synchronous in TS (`setBackgroundThrottling`), so
    /// it must not wait behind a page action the engine is still running.
    fn notify(&self, method: &str, params: serde_json::Value) -> Result<(), BrowserEngineError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut guard =
            self.process.lock().map_err(|_| BrowserEngineError::Protocol("sidecar lock poisoned".to_owned()))?;
        let Some(proc) = guard.as_mut() else { return Ok(()) };
        let req = SidecarRequest { id, method: method.to_owned(), params };
        let line = serde_json::to_string(&req).map_err(|e| BrowserEngineError::Protocol(e.to_string()))?;
        writeln!(proc.stdin, "{line}")
            .and_then(|()| proc.stdin.flush())
            .map_err(|err| BrowserEngineError::ProcessCrashed(err.to_string()))
    }

    fn rpc(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value, BrowserEngineError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = std::sync::mpsc::channel();
        let waiters = {
            let mut guard =
                self.process.lock().map_err(|_| BrowserEngineError::Protocol("sidecar lock poisoned".to_owned()))?;
            let proc = self.ensure_process(&mut guard)?;
            proc.waiters.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
            let req = SidecarRequest { id, method: method.to_owned(), params };
            let line = serde_json::to_string(&req).map_err(|e| BrowserEngineError::Protocol(e.to_string()))?;
            if let Err(err) = writeln!(proc.stdin, "{line}").and_then(|()| proc.stdin.flush()) {
                proc.waiters.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                drop(proc.child.kill());
                drop(proc.child.wait());
                *guard = None;
                return Err(BrowserEngineError::ProcessCrashed(err.to_string()));
            }
            Arc::clone(&proc.waiters)
        };
        match rx.recv_timeout(self.rpc_timeout) {
            Ok(Ok(val)) => Ok(val),
            Ok(Err(BrowserEngineError::ProcessCrashed(msg))) => {
                self.shutdown();
                Err(BrowserEngineError::ProcessCrashed(msg))
            }
            Ok(Err(other)) => Err(other),
            Err(_) => {
                // Nobody waits any more: a late reply is dropped and the waiter does not linger.
                waiters.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                Err(BrowserEngineError::Timeout(u64::try_from(self.rpc_timeout.as_millis()).unwrap_or(u64::MAX)))
            }
        }
    }
}

impl Drop for SidecarBrowserEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Keys the engine maps by name (`keys.rs` `named_key`), never as typed text.
fn is_named_key(key: &str) -> bool {
    matches!(
        key,
        "Enter"
            | "Backspace"
            | "Delete"
            | "Tab"
            | "Escape"
            | "ArrowLeft"
            | "ArrowRight"
            | "ArrowDown"
            | "ArrowUp"
            | "Home"
            | "End"
            | "PageUp"
            | "PageDown"
    ) || (key.len() >= 2 && key.len() <= 3 && key.starts_with('F') && key[1..].parse::<u8>().is_ok())
}

fn find_bundled_sidecar() -> Option<PathBuf> {
    #[allow(
        clippy::disallowed_methods,
        reason = "a developer override of the bundled engine path, read once on discovery"
    )]
    let env_path = std::env::var("AIDEN_BROWSER_ENGINE");
    if let Ok(env_path) = env_path {
        let p = PathBuf::from(env_path);
        if p.is_file() {
            return Some(p);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    // 1. Packaged macOS app bundle next to the executable or in Contents/Frameworks/.
    let bundled = [
        dir.join("Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine"),
        dir.join("../Frameworks/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine"),
    ];
    // 2. Dev workspace target/ layout, where `cargo xtask build-browser-engine` leaves
    // `target/Aiden Browser Engine.app`. Binaries run from `target/debug/`, `target/debug/deps/`,
    // or (integration tests with cargo's build-dir layout) `target/debug/build/<pkg>/<hash>/out/`.
    let dev = dir.ancestors().take(7).map(|a| a.join("Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine"));
    if let Some(found) = bundled.into_iter().chain(dev).find(|p| p.is_file()) {
        return Some(found);
    }
    // 3. A bare engine binary beside the executable. On macOS CEF loads its framework from the
    // engine's app bundle, so the plain cargo output in `target/debug` can never start there.
    if cfg!(target_os = "macos") {
        return None;
    }
    ["aiden-browser-engine", "aiden-browser-sidecar", "aiden-cef-sidecar"]
        .into_iter()
        .map(|n| dir.join(n))
        .find(|p| p.is_file())
}

impl BrowserEngine for SidecarBrowserEngine {
    fn is_running(&self) -> bool {
        self.process.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    fn availability(&self) -> Result<(), BrowserEngineError> {
        match &self.binary_path {
            Some(bin) if bin.is_file() => Ok(()),
            Some(bin) => {
                Err(BrowserEngineError::SidecarUnavailable(format!("sidecar binary not found at {}", bin.display())))
            }
            None => Err(BrowserEngineError::SidecarUnavailable(
                "aiden-browser-sidecar (CEF) is not present beside the executable".to_owned(),
            )),
        }
    }

    fn create_page(
        &self,
        _action: UserAction,
        workspace_id: &str,
        tab_id: &str,
        profile_id: &str,
        url: Option<&str>,
    ) -> Result<EnginePageInfo, BrowserEngineError> {
        // The page that starts the engine: hand it the preview grants set while it was stopped.
        if !self.is_running() {
            let pending = self.preview_grants.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(params) = pending {
                let _ = self.rpc("preview_grants_set", params)?;
            }
        }
        // `session.fromPartition(browserPartition(profile.id, profile.kind === "incognito"))`.
        let partition = crate::core_helpers::browser_partition(profile_id, profile_id == "incognito");
        // NOTE O-browser12: `session.setUserAgent(browserGuestUserAgent(session.getUserAgent()))` and
        // `applyBrowserGuestIdentityHeaders`: the engine reports its Chromium major (`hello`).
        let chromium_major =
            self.rpc("hello", serde_json::json!({}))?.get("chromiumMajor").and_then(serde_json::Value::as_u64);
        let guest_identity = chromium_major.map(|major| guest_identity(major, node_platform()));
        let result = self.rpc(
            "create_page",
            serde_json::json!({
                "workspaceId": workspace_id,
                "tabId": tab_id,
                "profileId": profile_id,
                "partition": partition,
                "url": url,
                // NOTE O-browser9: `applyBrowserGuestIdentityHeaders` gives `https://accounts.google.com`
                // a current Firefox `User-Agent` and no client hints; the engine applies it.
                "signInUserAgent": crate::core_helpers::browser_google_sign_in_user_agent(
                    node_platform(),
                    aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()),
                ),
                "guestIdentity": guest_identity,
            }),
        )?;
        serde_json::from_value(result).map_err(|e| BrowserEngineError::Protocol(e.to_string()))
    }

    fn navigate(&self, tab_id: &str, url: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        let result = self.rpc("navigate", serde_json::json!({ "tabId": tab_id, "url": url }))?;
        serde_json::from_value(result).map_err(|e| BrowserEngineError::Protocol(e.to_string()))
    }

    fn navigate_with(
        &self,
        tab_id: &str,
        url: &str,
        wait: bool,
        timeout_ms: Option<u64>,
    ) -> Result<EnginePageInfo, BrowserEngineError> {
        let mut params = serde_json::json!({ "tabId": tab_id, "url": url, "wait": wait });
        if let Some(ms) = timeout_ms {
            params["timeoutMs"] = serde_json::json!(ms);
        }
        let result = self.rpc("navigate", params)?;
        serde_json::from_value(result).map_err(|e| BrowserEngineError::Protocol(e.to_string()))
    }

    fn reports_navigation_events(&self) -> bool {
        true
    }

    fn reload_with(&self, tab_id: &str, ignore_cache: bool, wait: bool) -> Result<EnginePageInfo, BrowserEngineError> {
        let result =
            self.rpc("reload", serde_json::json!({ "tabId": tab_id, "ignoreCache": ignore_cache, "wait": wait }))?;
        serde_json::from_value(result).map_err(|e| BrowserEngineError::Protocol(e.to_string()))
    }

    fn take_navigation_events(&self, tab_id: &str) -> Vec<EngineNavEvent> {
        self.nav_events.lock().unwrap_or_else(|e| e.into_inner()).remove(tab_id).unwrap_or_default()
    }

    fn reload(&self, tab_id: &str, ignore_cache: bool) -> Result<EnginePageInfo, BrowserEngineError> {
        let result = self.rpc("reload", serde_json::json!({ "tabId": tab_id, "ignoreCache": ignore_cache }))?;
        serde_json::from_value(result).map_err(|e| BrowserEngineError::Protocol(e.to_string()))
    }

    fn go_back(&self, tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        let result = self.rpc("go_back", serde_json::json!({ "tabId": tab_id }))?;
        serde_json::from_value(result).map_err(|e| BrowserEngineError::Protocol(e.to_string()))
    }

    fn go_forward(&self, tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        let result = self.rpc("go_forward", serde_json::json!({ "tabId": tab_id }))?;
        serde_json::from_value(result).map_err(|e| BrowserEngineError::Protocol(e.to_string()))
    }

    fn close_page(&self, tab_id: &str) -> Result<(), BrowserEngineError> {
        self.frames.lock().unwrap_or_else(|e| e.into_inner()).remove(tab_id);
        self.find_states.lock().unwrap_or_else(|e| e.into_inner()).remove(tab_id);
        self.page_updates.lock().unwrap_or_else(|e| e.into_inner()).remove(tab_id);
        self.favicons.lock().unwrap_or_else(|e| e.into_inner()).remove(tab_id);
        self.guest_events.lock().unwrap_or_else(|e| e.into_inner()).remove(tab_id);
        if !self.is_running() {
            return Ok(());
        }
        let _ = self.rpc("close_page", serde_json::json!({ "tabId": tab_id }))?;
        Ok(())
    }

    fn set_page_state(
        &self,
        tab_id: &str,
        viewport: Option<&BrowserViewport>,
        zoom: Option<f64>,
        appearance: Option<BrowserAppearance>,
        muted: Option<bool>,
    ) -> Result<(), BrowserEngineError> {
        if !self.is_running() {
            return Ok(());
        }
        let _ = self.rpc(
            "set_page_state",
            serde_json::json!({
                "tabId": tab_id,
                "viewport": viewport,
                "zoom": zoom,
                "appearance": appearance,
                "muted": muted,
            }),
        )?;
        Ok(())
    }

    fn snapshot(
        &self,
        tab_id: &str,
        tab: &BrowserTab,
        include_image: bool,
    ) -> Result<BrowserSnapshot, BrowserEngineError> {
        let result = self.rpc("snapshot", serde_json::json!({ "tabId": tab_id, "includeImage": include_image }))?;
        let text = result.get("text").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        let elements = result.get("elements").cloned().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        let image: Option<BrowserImage> = result.get("image").cloned().and_then(|v| serde_json::from_value(v).ok());
        let diagnostics =
            result.get("diagnostics").cloned().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        // `fillMeasurements.store`: a fill viewport carries the page's measured
        // `innerWidth`/`innerHeight`, so element bounds map onto the captured image.
        let mut tab = tab.clone();
        if tab.viewport.mode == crate::types::BrowserViewportMode::Fill
            && let Some(size) = result.get("viewport").and_then(crate::core_helpers::browser_measured_viewport)
        {
            tab.viewport.width = size.width;
            tab.viewport.height = size.height;
        }
        Ok(BrowserSnapshot {
            tab,
            text,
            elements,
            image,
            image_note: None,
            diagnostics,
            accessibility_tree: result.get("accessibilityTree").cloned(),
            console_entries: result.get("consoleEntries").and_then(|v| v.as_array().cloned()),
            network_entries: result.get("networkEntries").and_then(|v| v.as_array().cloned()),
            action_timeline: result.get("actionTimeline").and_then(|v| v.as_array().cloned()),
        })
    }

    fn interact(
        &self,
        tab_id: &str,
        action: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, BrowserEngineError> {
        self.rpc("interact", serde_json::json!({ "tabId": tab_id, "action": action, "params": params }))
    }

    fn capture_html_snapshot(&self, request: &HtmlSnapshotRequest) -> Result<HtmlSnapshotOutput, BrowserEngineError> {
        use base64::Engine as _;
        let Some(bin) = &self.binary_path else {
            return Err(BrowserEngineError::SidecarUnavailable(
                "aiden-browser-sidecar (CEF) is not present beside the executable".to_owned(),
            ));
        };
        // Each HTML snapshot runs in an isolated one-shot worker so a runaway infinite-loop guest
        // can be killed cleanly at `timeout_ms` without harming subsequent snapshots.
        let mut cmd = Command::new(bin);
        cmd.arg("--html-snapshot").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        if let Some(dir) = &self.profile_dir {
            cmd.env("AIDEN_BROWSER_PROFILE", dir);
        }
        let mut child = aiden_core::spawn_lock::spawn(&mut cmd)
            .map_err(|e| BrowserEngineError::SidecarUnavailable(e.to_string()))?;
        let payload = serde_json::to_string(request).map_err(|e| BrowserEngineError::Protocol(e.to_string()))?;
        if let Some(mut stdin) = child.stdin.take() {
            drop(writeln!(stdin, "{payload}"));
        }
        let stdout =
            child.stdout.take().ok_or_else(|| BrowserEngineError::Protocol("missing snapshot stdout".to_owned()))?;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let res = reader.read_line(&mut line).map(|_| line);
            drop(tx.send(res));
        });
        let timeout = Duration::from_millis(request.timeout_ms.max(1));
        match rx.recv_timeout(timeout) {
            Ok(Ok(line)) if !line.trim().is_empty() => {
                drop(child.wait());
                let val: serde_json::Value =
                    serde_json::from_str(line.trim()).map_err(|e| BrowserEngineError::Protocol(e.to_string()))?;
                if let Some(err) = val.get("error").and_then(|v| v.as_str()) {
                    return Err(BrowserEngineError::CommandFailed(err.to_owned()));
                }
                let data = val
                    .get("pngBase64")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| BrowserEngineError::Protocol("missing pngBase64".to_owned()))?;
                let png = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|e| BrowserEngineError::Protocol(e.to_string()))?;
                let width = val.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let height = val.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                Ok(HtmlSnapshotOutput { png, width, height })
            }
            Ok(Ok(_)) => {
                drop(child.kill());
                drop(child.wait());
                Err(BrowserEngineError::ProcessCrashed("empty snapshot response".to_owned()))
            }
            Ok(Err(err)) => {
                drop(child.kill());
                drop(child.wait());
                Err(BrowserEngineError::ProcessCrashed(err.to_string()))
            }
            Err(_) => {
                drop(child.kill());
                drop(child.wait());
                Err(BrowserEngineError::Timeout(request.timeout_ms))
            }
        }
    }

    fn stop_load(&self, tab_id: &str) -> Result<(), BrowserEngineError> {
        if !self.is_running() {
            return Ok(());
        }
        let _ = self.rpc("stop", serde_json::json!({ "tabId": tab_id }))?;
        Ok(())
    }

    fn start_recording(&self, tab_id: &str, fps: u32) -> Result<(), BrowserEngineError> {
        self.rpc("record_start", serde_json::json!({ "tabId": tab_id, "fps": fps })).map(drop)
    }

    fn stop_recording(&self, tab_id: &str) -> Result<EngineRecording, BrowserEngineError> {
        use base64::Engine as _;
        let result = self.rpc("record_stop", serde_json::json!({ "tabId": tab_id }))?;
        let mime_type = match result.get("mimeType").and_then(serde_json::Value::as_str) {
            Some("video/mp4") => crate::recordings::BrowserRecordingMimeType::Mp4,
            Some("video/webm") => crate::recordings::BrowserRecordingMimeType::Webm,
            _ => return Err(BrowserEngineError::CommandFailed("Recording output is invalid or too large.".to_owned())),
        };
        let bytes = result
            .get("data")
            .and_then(serde_json::Value::as_str)
            .and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok())
            .ok_or_else(|| BrowserEngineError::CommandFailed("Recording output is invalid or too large.".to_owned()))?;
        let duration_ms = result.get("durationMs").and_then(serde_json::Value::as_u64).unwrap_or(0);
        Ok(EngineRecording { mime_type, bytes, duration_ms })
    }

    fn resize(&self, tab_id: &str, width: f32, height: f32, scale: f32) -> Result<(), BrowserEngineError> {
        if !self.is_running() {
            return Ok(());
        }
        let _ = self
            .rpc("resize", serde_json::json!({ "tabId": tab_id, "width": width, "height": height, "scale": scale }))?;
        Ok(())
    }

    fn send_mouse(
        &self,
        tab_id: &str,
        kind: &str,
        x: f32,
        y: f32,
        button: &str,
        modifiers: u32,
        click_count: i32,
    ) -> Result<(), BrowserEngineError> {
        if !self.is_running() {
            return Ok(());
        }
        let _ = self.rpc(
            "input_mouse",
            serde_json::json!({
                "tabId": tab_id,
                "kind": if kind == "leave" { "move" } else { kind },
                "leave": kind == "leave",
                "x": x,
                "y": y,
                "button": button,
                "mods": modifiers,
                "clicks": click_count,
            }),
        )?;
        Ok(())
    }

    fn send_wheel(
        &self,
        tab_id: &str,
        x: f32,
        y: f32,
        delta_x: i32,
        delta_y: i32,
        modifiers: u32,
    ) -> Result<(), BrowserEngineError> {
        if !self.is_running() {
            return Ok(());
        }
        let _ = self.rpc(
            "input_wheel",
            serde_json::json!({
                "tabId": tab_id,
                "x": x,
                "y": y,
                "dx": delta_x,
                "dy": delta_y,
                "mods": modifiers,
            }),
        )?;
        Ok(())
    }

    fn send_key(
        &self,
        tab_id: &str,
        kind: &str,
        key: &str,
        text: Option<&str>,
        modifiers: u32,
    ) -> Result<(), BrowserEngineError> {
        if !self.is_running() {
            return Ok(());
        }
        // Named keys (`Enter`, `ArrowLeft`, …) travel as `named`; printable keys as `text`.
        let named = is_named_key(key);
        let text = if named { None } else { text.or(Some(key)) };
        let _ = self.rpc(
            "input_key",
            serde_json::json!({
                "tabId": tab_id,
                "down": kind != "up",
                "text": text,
                "named": named.then_some(key),
                "mods": modifiers,
            }),
        )?;
        Ok(())
    }

    fn find(
        &self,
        tab_id: &str,
        text: &str,
        forward: bool,
        match_case: bool,
        find_next: bool,
    ) -> Result<(), BrowserEngineError> {
        if !self.is_running() {
            return Ok(());
        }
        let _ = self.rpc(
            "find",
            serde_json::json!({
                "tabId": tab_id,
                "query": text,
                "forward": forward,
                "matchCase": match_case,
                "findNext": find_next,
            }),
        )?;
        Ok(())
    }

    fn stop_find(&self, tab_id: &str, clear_selection: bool) -> Result<(), BrowserEngineError> {
        if !self.is_running() {
            return Ok(());
        }
        let _ = self.rpc("stop_find", serde_json::json!({ "tabId": tab_id, "clearSelection": clear_selection }))?;
        Ok(())
    }

    fn screenshot(&self, tab_id: &str) -> Result<BrowserImage, BrowserEngineError> {
        let res = self.rpc("screenshot", serde_json::json!({ "tabId": tab_id }))?;
        let data = res
            .get("pngBase64")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| BrowserEngineError::Protocol("missing pngBase64 in screenshot".to_owned()))?
            .to_owned();
        let width = res.get("width").and_then(serde_json::Value::as_u64).unwrap_or(0) as u32;
        let height = res.get("height").and_then(serde_json::Value::as_u64).unwrap_or(0) as u32;
        Ok(BrowserImage { data, mime_type: "image/png".to_owned(), width, height })
    }

    fn latest_frame_if_changed(&self, tab_id: &str, last_frame_id: Option<u64>) -> Option<EngineFrame> {
        let frames = self.frames.lock().unwrap_or_else(|e| e.into_inner());
        frames.get(tab_id).filter(|frame| Some(frame.frame_id) != last_frame_id).cloned()
    }

    fn process_generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    fn latest_frame(&self, tab_id: &str) -> Option<EngineFrame> {
        self.frames.lock().ok()?.get(tab_id).cloned()
    }

    fn find_state(&self, tab_id: &str) -> Option<EngineFindState> {
        self.find_states.lock().ok()?.get(tab_id).copied()
    }

    fn take_popups(&self) -> Vec<EnginePopup> {
        std::mem::take(&mut *self.popups.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn latest_page_update(&self, tab_id: &str) -> Option<EnginePageUpdate> {
        self.page_updates.lock().ok()?.get(tab_id).cloned()
    }

    fn page_favicon(&self, tab_id: &str) -> Option<String> {
        self.favicons.lock().ok()?.get(tab_id).cloned()
    }

    fn favicon_image(&self, tab_id: &str, url: &str) -> Result<Vec<u8>, BrowserEngineError> {
        use base64::Engine as _;
        let value = self.interact(tab_id, "favicon_image", serde_json::json!({ "url": url }))?;
        value
            .get("data")
            .and_then(serde_json::Value::as_str)
            .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
            .ok_or_else(|| BrowserEngineError::CommandFailed("The favicon did not load.".to_owned()))
    }

    fn cookies_list(&self, url: Option<&str>) -> Result<serde_json::Value, BrowserEngineError> {
        if !self.is_running() {
            return Ok(serde_json::json!([]));
        }
        self.rpc("cookies_list", serde_json::json!({ "url": url }))
    }

    fn cookies_set(&self, cookie: serde_json::Value) -> Result<(), BrowserEngineError> {
        if !self.is_running() {
            return Ok(());
        }
        let _ = self.rpc("cookies_set", cookie)?;
        Ok(())
    }

    fn import_cookies(&self, profile_id: &str, cookies: Vec<serde_json::Value>) -> Result<usize, BrowserEngineError> {
        let reply = self.rpc("cookies_set", serde_json::json!({ "profileId": profile_id, "cookies": cookies }))?;
        Ok(reply.get("imported").and_then(serde_json::Value::as_u64).unwrap_or(0) as usize)
    }

    fn cookies_delete(&self, url: Option<&str>, name: Option<&str>) -> Result<(), BrowserEngineError> {
        if !self.is_running() {
            return Ok(());
        }
        let _ = self.rpc("cookie_delete", serde_json::json!({ "url": url, "name": name }))?;
        Ok(())
    }

    fn shutdown(&self) {
        if let Ok(mut guard) = self.process.lock()
            && let Some(mut proc) = guard.take()
        {
            // Ask for a clean exit first: the engine closes its tabs, flushes the cookie stores of
            // its on-disk partitions and shuts CEF down. A stuck or crashed engine is killed.
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let request = SidecarRequest { id, method: "shutdown".to_owned(), params: serde_json::json!({}) };
            if let Ok(line) = serde_json::to_string(&request)
                && writeln!(proc.stdin, "{line}").and_then(|()| proc.stdin.flush()).is_ok()
            {
                use aiden_core::Clock as _;
                let clock = aiden_core::SystemClock::new();
                while clock.monotonic() < Duration::from_secs(3) {
                    if matches!(proc.child.try_wait(), Ok(Some(_))) {
                        return;
                    }
                    std::thread::park_timeout(Duration::from_millis(20));
                }
            }
            drop(proc.child.kill());
            drop(proc.child.wait());
        }
    }

    fn set_tab_scheduling(
        &self,
        tab_id: &str,
        visible: Option<bool>,
        background_throttling: Option<bool>,
    ) -> Result<(), BrowserEngineError> {
        self.notify(
            "set_scheduling",
            serde_json::json!({ "tabId": tab_id, "visible": visible, "backgroundThrottling": background_throttling }),
        )
    }

    fn tab_scheduling(&self, tab_id: &str) -> Result<EngineScheduling, BrowserEngineError> {
        if !self.is_running() {
            return Err(BrowserEngineError::CommandFailed(format!("Browser tab {tab_id} not found.")));
        }
        let result = self.rpc("scheduling", serde_json::json!({ "tabId": tab_id }))?;
        serde_json::from_value(result).map_err(|e| BrowserEngineError::Protocol(e.to_string()))
    }

    fn set_preview_grants(&self, grants: &[crate::files::PreviewGrant]) -> Result<(), BrowserEngineError> {
        let grants: Vec<serde_json::Value> = grants
            .iter()
            .map(|g| {
                serde_json::json!({
                    "workspaceId": g.workspace_id,
                    "origin": g.origin,
                    "token": g.token,
                    "routes": g.routes,
                })
            })
            .collect();
        let params = serde_json::json!({ "grants": grants });
        *self.preview_grants.lock().unwrap_or_else(|e| e.into_inner()) = Some(params.clone());
        if !self.is_running() {
            return Ok(());
        }
        let _ = self.rpc("preview_grants_set", params)?;
        Ok(())
    }

    fn create_offline_page(&self, tab_id: &str, url: &str, width: f32, height: f32) -> Result<(), BrowserEngineError> {
        self.guest_events.lock().unwrap_or_else(|e| e.into_inner()).remove(tab_id);
        let _ = self.rpc(
            "create_page",
            serde_json::json!({
                "workspaceId": "",
                "tabId": tab_id,
                "profileId": crate::guest_page::GUEST_PAGE_PROFILE,
                "url": url,
                "offlineOnly": true,
                "width": width,
                "height": height,
            }),
        )?;
        Ok(())
    }

    fn create_design_page(&self, page: &crate::design_page::DesignPage) -> Result<(), BrowserEngineError> {
        self.rpc("create_design_page", page.params()).map(drop)
    }

    fn set_design_page_handler(&self, handler: Option<crate::design_page::DesignPageHandler>) {
        *self.design_handler.lock().unwrap_or_else(|e| e.into_inner()) = handler;
    }

    fn design_page_message(&self, message: &crate::design_page::DesignPageMessage) -> Result<(), BrowserEngineError> {
        let (method, params) = message.wire();
        self.notify(method, params)
    }

    fn take_guest_events(&self, tab_id: &str) -> Vec<crate::guest_page::GuestPageEvent> {
        self.guest_events.lock().unwrap_or_else(|e| e.into_inner()).remove(tab_id).unwrap_or_default()
    }

    fn create_routed_page(
        &self,
        tab_id: &str,
        entry: &str,
        width: f32,
        height: f32,
        init_script: Option<&str>,
    ) -> Result<(), BrowserEngineError> {
        let mut params = serde_json::json!({
            "workspaceId": "",
            "tabId": tab_id,
            "profileId": crate::guest_page::GUEST_PAGE_PROFILE,
            "url": entry,
            "routeOnly": entry,
            "width": width,
            "height": height,
        });
        if let Some(script) = init_script {
            params["initScript"] = serde_json::Value::from(script);
        }
        let _ = self.rpc("create_page", params)?;
        Ok(())
    }

    fn routed_requests(&self, tab_id: &str) -> Result<Vec<String>, BrowserEngineError> {
        let reply = self.rpc("route_blocked", serde_json::json!({ "tabId": tab_id }))?;
        Ok(reply
            .get("urls")
            .and_then(serde_json::Value::as_array)
            .map(|urls| urls.iter().filter_map(|u| u.as_str().map(str::to_owned)).collect())
            .unwrap_or_default())
    }

    fn open_dev_tools(&self, tab_id: &str) -> Result<(), BrowserEngineError> {
        let _ = self.rpc("devtools_open", serde_json::json!({ "tabId": tab_id }))?;
        Ok(())
    }

    fn close_dev_tools(&self, tab_id: &str) -> Result<(), BrowserEngineError> {
        if !self.is_running() {
            return Ok(());
        }
        let _ = self.rpc("devtools_close", serde_json::json!({ "tabId": tab_id }))?;
        Ok(())
    }

    fn dev_tools_open(&self, tab_id: &str) -> Result<bool, BrowserEngineError> {
        if !self.is_running() {
            return Ok(false);
        }
        let reply = self.rpc("devtools_state", serde_json::json!({ "tabId": tab_id }))?;
        Ok(reply.get("open").and_then(serde_json::Value::as_bool).unwrap_or(false))
    }

    fn clear_private_session(&self, profile_id: &str, part: PrivateSessionPart) -> Result<(), BrowserEngineError> {
        // A stopped engine kept nothing: private sessions live in memory only.
        if !self.is_running() {
            return Ok(());
        }
        let _ =
            self.rpc("private_session_clear", serde_json::json!({ "profileId": profile_id, "part": part.wire() }))?;
        Ok(())
    }
}

/// A history step on an existing tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserHistoryStep {
    /// `action: "back"`.
    Back,
    /// `action: "forward"`.
    Forward,
    /// `action: "reload"` (`ignoreCache` for a hard reload).
    Reload {
        /// Bypass the cache.
        ignore_cache: bool,
    },
}

/// Workspace-scoped browser state machine (`main/services/browser/core.ts` + `chat-presentation.ts`),
/// coordinating tabs, profiles, chat selection, revisions, and delegating real page operations to
/// [`BrowserEngine`].
/// `stopTimer`'s delay: a recording stops on its own after five minutes.
pub const BROWSER_RECORDING_LIMIT: std::time::Duration = std::time::Duration::from_secs(5 * 60);

pub struct BrowserService {
    engine: Mutex<Arc<dyn BrowserEngine>>,
    inner: Mutex<BrowserServiceInner>,
    /// `<userData>/browser/state.json` (`BrowserService.storagePath`); `None` keeps preferences in memory.
    storage: Option<PathBuf>,
    /// Per tab: `tab.queue` (`BrowserActionQueue`), serializing page actions with human-input preemption.
    action_queues: Mutex<HashMap<String, Arc<crate::core_helpers::BrowserActionQueue>>>,
    /// Per tab: `tab.backgroundThrottling` (`BrowserBackgroundThrottling` over the engine tab).
    throttling: Mutex<HashMap<String, Arc<crate::scheduling::TabBackgroundThrottling>>>,
    /// Per tab: the throttling owner a running recording keeps until it stops (`tab.recording.release`).
    recording_leases: Mutex<HashMap<String, Arc<dyn Fn() + Send + Sync>>>,
    /// NOTE Gate-rest2: `stopTimer` (`setTimeout(..., 5 * 60_000)`): each recording's workspace and
    /// the moment its capture limit stops it.
    /// Per recording tab: its workspace and the monotonic time (`recording_clock`) it stops at.
    recording_deadlines: Mutex<HashMap<String, (String, std::time::Duration)>>,
    /// `tab.autoStopped`: the video an automatic stop saved, returned once by the next stop.
    auto_stopped: Mutex<HashMap<String, Result<BrowserRecording, String>>>,
    /// The capture limit (`automaticStopDelayMs`, five minutes); injectable.
    recording_limit: Mutex<std::time::Duration>,
    /// The clock the recording limit reads (the `stopTimer`'s clock).
    recording_clock: Mutex<Arc<dyn aiden_core::Clock>>,
    /// `privateSession`: the one reused in-memory session of the `incognito` profile.
    private_session:
        std::sync::OnceLock<crate::private_session::BrowserPrivateSession<crate::scheduling::EnginePrivateSession>>,
    /// Drives `privateSession.clear()` (closing a tab is synchronous).
    private_runtime: std::sync::OnceLock<crate::scheduling::PrivateRuntime>,
    /// NOTE O-browser12: `tab.fillMeasurements` per tab: a later viewport pass or a float
    /// transition supersedes a measurement still in flight.
    fill_measurements: Mutex<HashMap<String, crate::core_helpers::BrowserFillMeasurements>>,
    /// `{ type: "show" }` events not yet delivered to the window.
    show_events: Mutex<Vec<BrowserShowEvent>>,
    /// Bumped on every persisted change (profiles, defaults, access): the window's cue to pull
    /// state again, as TS `emitAll()` broadcasts `{ type: "state" }` to every workspace.
    state_epoch: std::sync::atomic::AtomicU64,
    /// `browserFileService`: local preview leases follow the tabs that show them
    /// (`reserveUrl` while navigating, `commitConsumer` on commit, `releaseConsumer` on close).
    files: std::sync::OnceLock<Arc<crate::files::BrowserFileService>>,
    /// The grant table generation last sent to the engine (0 = never).
    preview_grants_seen: std::sync::atomic::AtomicU64,
    /// NOTE O-browser13: `agentFileAcquisitions`: each agent `open_file` still acquiring its
    /// preview, by workspace, so revoked access or a closed workspace aborts it.
    file_acquisitions: Mutex<HashMap<String, Vec<(u64, crate::tools::BrowserAbortSignal)>>>,
    next_file_acquisition: std::sync::atomic::AtomicU64,
    /// NOTE O-browser8: `tab.crashTimes` / `tab.crashTimer` / `tab.pendingNavigationUrl`.
    crash_recovery: crate::crash_recovery::CrashRecovery,
    /// NOTE O-browser14: `navigationSupersededCrash`, `pendingNavigationRequest`,
    /// `navigationSequence`, `navigationCommand`, `committedNavigation` per tab.
    navigation: crate::navigation_events::NavigationTracker,
    /// NOTE O-browser14: `tab.previewNavigation`: the preview reservation of each tab's pending
    /// navigation, released when it stops (`finishPreviewNavigation`).
    preview_navigations: Mutex<HashMap<String, crate::files::BrowserFileReservation>>,
    /// NOTE O-browser14 (test seam): a navigate command deadline of exactly this many
    /// milliseconds waits for [`CommandDeadlineHold::expire`] instead of the clock (TS holds the
    /// `setTimeout(…, 12345)` callback and calls it by hand).
    deadline_hold: Mutex<Option<(u64, Arc<CommandDeadlineHold>)>>,
    /// NOTE Gate-rest2: `loadBrowserUrl(wc, url)` of each tab's navigate command in flight: the
    /// tab's engine navigation events drive it, and it decides the command's load reply.
    load_waiters: Mutex<HashMap<String, Arc<Mutex<crate::navigation_load::BrowserLoadTracker>>>>,
    /// Per-tab Bot credential-boundary state: remembered sensitive fields and held-tab coverage.
    /// Kept apart from the public tab state so credential memory never serializes into state events.
    bot_tabs: Mutex<HashMap<String, crate::bot_boundary::BotTabState>>,
}

/// NOTE O-browser14 (test seam): a held navigate command deadline
/// ([`BrowserService::hold_command_deadline`]).
#[derive(Debug, Default)]
pub struct CommandDeadlineHold {
    armed: std::sync::atomic::AtomicBool,
    expired: std::sync::atomic::AtomicBool,
    notify: tokio::sync::Notify,
}

impl CommandDeadlineHold {
    /// Whether a command's deadline is waiting on this hold (`expire` would throw otherwise).
    pub fn armed(&self) -> bool {
        self.armed.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Fire the held deadline: the command times out now.
    pub fn expire(&self) {
        self.expired.store(true, std::sync::atomic::Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    async fn wait(&self) {
        self.armed.store(true, std::sync::atomic::Ordering::SeqCst);
        loop {
            let notified = self.notify.notified();
            if self.expired.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }
}

/// NOTE O-browser14: a navigate command's `context.source`, `input.readiness`,
/// `input.timeoutMs` and abort signal ([`BrowserService::navigate_command`]).
#[derive(Clone)]
pub struct NavigateOptions {
    /// Who asked: a person's command interrupts the tab's page actions first.
    pub source: crate::core_helpers::BrowserActionSource,
    /// Whether to wait for the page's own load.
    pub readiness: NavigateReadiness,
    /// The load deadline (default 15 s).
    pub timeout_ms: Option<u64>,
    /// The call's abort signal.
    pub signal: Option<crate::tools::BrowserAbortSignal>,
}

impl NavigateOptions {
    /// A person's command that waits for the load within the default deadline.
    pub fn user() -> Self {
        Self {
            source: crate::core_helpers::BrowserActionSource::User,
            readiness: NavigateReadiness::Load,
            timeout_ms: None,
            signal: None,
        }
    }
}

/// NOTE O-browser14: how a navigate command waits (`input.readiness`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavigateReadiness {
    /// `readiness: "none"`: answer once the load started.
    None,
    /// The default: wait for the page's own load, within the deadline.
    Load,
}

/// A browser `{ type: "show", workspaceId, tabId, presentationChatId }` event: bring the
/// Environment browser forward for this page (in `presentation_chat_id`'s chat only, when set).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserShowEvent {
    /// Workspace of the page.
    pub workspace_id: String,
    /// The page to show.
    pub tab_id: String,
    /// The chat this show belongs to (`resolveBrowserShowChatId`), or `None` for any chat.
    pub presentation_chat_id: Option<String>,
}

struct BrowserServiceInner {
    defaults: BrowserDefaults,
    profiles: Vec<BrowserProfile>,
    workspaces: BTreeMap<String, WorkspaceBrowser>,
    next_tab_seq: u64,
    next_profile_seq: u64,
}

struct WorkspaceBrowser {
    revision: u64,
    tabs: Vec<BrowserTab>,
    active_tab_id: Option<String>,
    selected_tab_by_chat: BTreeMap<String, String>,
    agent_access_override: BrowserAgentAccessOverride,
    history: Vec<BrowserHistoryEntry>,
    servers: Vec<BrowserServer>,
    foreground_intent: Option<BrowserPresentationIntent>,
    last_presentation_intent: u64,
    /// Sequence of the last engine `tab_update` folded into each tab.
    applied_page_seq: BTreeMap<String, u64>,
    /// Per tab: the page identity a browser approval pins (`documentRevision`).
    document_revisions: BTreeMap<String, DocumentRevision>,
}

/// `${navigationSequence}:${committedNavigation}` for one tab: the engine's own counters plus the
/// navigations this service started (counted at start, before the engine reports them).
#[derive(Debug, Clone, Copy, Default)]
struct DocumentRevision {
    engine_started: u64,
    engine_committed: u64,
    local_started: u64,
    /// NOTE O-browser10: the engine's `crashes` already counted.
    crashes_seen: u64,
}

impl DocumentRevision {
    fn render(self) -> String {
        format!("{}:{}", self.engine_started + self.local_started, self.engine_committed)
    }
}

impl Default for WorkspaceBrowser {
    fn default() -> Self {
        Self {
            revision: 0,
            tabs: Vec::new(),
            active_tab_id: None,
            selected_tab_by_chat: BTreeMap::new(),
            agent_access_override: BrowserAgentAccessOverride::Inherit,
            history: Vec::new(),
            servers: Vec::new(),
            foreground_intent: None,
            last_presentation_intent: 0,
            applied_page_seq: BTreeMap::new(),
            document_revisions: BTreeMap::new(),
        }
    }
}

impl ReusableTabCandidate for BrowserTab {
    fn tab_url(&self) -> &str {
        &self.url
    }

    fn tab_presentation_chat_id(&self) -> Option<&str> {
        self.presentation_chat_id.as_deref()
    }
}

impl std::fmt::Debug for BrowserService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserService").field("engine_running", &self.engine().is_running()).finish_non_exhaustive()
    }
}

impl BrowserService {
    /// Create a browser service backed by `engine`. Does NOT start the engine.
    pub fn new(engine: Arc<dyn BrowserEngine>) -> Self {
        let profiles = vec![
            BrowserProfile {
                id: "default".to_owned(),
                name: "Default".to_owned(),
                kind: BrowserProfileKind::Persistent,
            },
            BrowserProfile {
                id: "incognito".to_owned(),
                name: "Incognito".to_owned(),
                kind: BrowserProfileKind::Incognito,
            },
        ];
        Self {
            engine: Mutex::new(engine),
            inner: Mutex::new(BrowserServiceInner {
                defaults: BrowserDefaults::default(),
                profiles,
                workspaces: BTreeMap::new(),
                next_tab_seq: 1,
                next_profile_seq: 1,
            }),
            storage: None,
            action_queues: Mutex::new(HashMap::new()),
            show_events: Mutex::new(Vec::new()),
            state_epoch: std::sync::atomic::AtomicU64::new(0),
            files: std::sync::OnceLock::new(),
            preview_grants_seen: std::sync::atomic::AtomicU64::new(0),
            file_acquisitions: Mutex::new(HashMap::new()),
            next_file_acquisition: std::sync::atomic::AtomicU64::new(1),
            crash_recovery: crate::crash_recovery::CrashRecovery::default(),
            navigation: crate::navigation_events::NavigationTracker::default(),
            preview_navigations: Mutex::new(HashMap::new()),
            deadline_hold: Mutex::new(None),
            load_waiters: Mutex::new(HashMap::new()),
            bot_tabs: Mutex::new(HashMap::new()),
            throttling: Mutex::new(HashMap::new()),
            recording_leases: Mutex::new(HashMap::new()),
            recording_deadlines: Mutex::new(HashMap::new()),
            auto_stopped: Mutex::new(HashMap::new()),
            recording_limit: Mutex::new(BROWSER_RECORDING_LIMIT),
            recording_clock: Mutex::new(Arc::new(aiden_core::SystemClock::new())),
            private_session: std::sync::OnceLock::new(),
            private_runtime: std::sync::OnceLock::new(),
            fill_measurements: Mutex::new(HashMap::new()),
        }
    }

    /// `tab.backgroundThrottling` (created with the tab; on first use for a tab this service did
    /// not open).
    fn tab_throttling(&self, tab_id: &str) -> Arc<crate::scheduling::TabBackgroundThrottling> {
        let engine = self.engine();
        Arc::clone(crate::scheduling::lock(&self.throttling).entry(tab_id.to_owned()).or_insert_with(|| {
            Arc::new(crate::background_throttling::BrowserBackgroundThrottling::new(
                crate::scheduling::EngineThrottlingTarget::new(engine, tab_id),
            ))
        }))
    }

    /// `tab.backgroundThrottling.acquire(signal)`: the tab keeps full scheduling while hidden
    /// until the lease is released, dropped, or `signal` aborts. Capture, automation and
    /// recording hold one.
    pub fn acquire_background_lease(
        &self,
        tab_id: &str,
        signal: Option<&crate::tools::BrowserAbortSignal>,
    ) -> crate::scheduling::BrowserBackgroundLease {
        crate::scheduling::BrowserBackgroundLease::acquire(&self.tab_throttling(tab_id), signal)
    }

    /// `tab.backgroundThrottling.reset()`, and `webContents` teardown on close.
    fn retire_tab_scheduling(&self, tab_id: &str, destroyed: bool) {
        if let Some(release) = crate::scheduling::lock(&self.recording_leases).remove(tab_id) {
            release();
        }
        crate::scheduling::lock(&self.recording_deadlines).remove(tab_id);
        if destroyed {
            crate::scheduling::lock(&self.auto_stopped).remove(tab_id);
        }
        let throttling = if destroyed {
            crate::scheduling::lock(&self.throttling).remove(tab_id)
        } else {
            crate::scheduling::lock(&self.throttling).get(tab_id).cloned()
        };
        if let Some(throttling) = throttling {
            if destroyed {
                throttling.target().destroy();
            }
            throttling.reset();
        }
    }

    /// `webContents.getBackgroundThrottling()`: whether a hidden tab may be throttled now (no
    /// lease holds it). A tab this service does not know reads as throttled.
    pub fn background_throttling(&self, tab_id: &str) -> bool {
        crate::scheduling::lock(&self.throttling).get(tab_id).is_none_or(|t| t.target().background_throttling())
    }

    /// The tab's scheduling as the engine applies it (`webContents.getBackgroundThrottling()`).
    pub fn tab_scheduling(&self, tab_id: &str) -> Result<EngineScheduling, BrowserEngineError> {
        self.engine().tab_scheduling(tab_id)
    }

    /// Tell a running engine which tabs the panel shows; a hidden tab is throttled unless a lease
    /// holds it. Never starts the engine.
    fn sync_engine_visibility(&self, changes: Vec<(String, bool)>) {
        let engine = self.engine();
        if changes.is_empty() || !engine.is_running() {
            return;
        }
        for (tab_id, visible) in changes {
            drop(engine.set_tab_scheduling(&tab_id, Some(visible), None));
        }
    }

    fn private_runtime(&self) -> Option<&crate::scheduling::PrivateRuntime> {
        if let Some(runtime) = self.private_runtime.get() {
            return Some(runtime);
        }
        let runtime = crate::scheduling::PrivateRuntime::new().ok()?;
        Some(self.private_runtime.get_or_init(|| runtime))
    }

    fn private_session(
        &self,
    ) -> &crate::private_session::BrowserPrivateSession<crate::scheduling::EnginePrivateSession> {
        let engine = self.engine();
        self.private_session.get_or_init(move || {
            crate::private_session::BrowserPrivateSession::new(move || {
                Arc::new(crate::scheduling::EnginePrivateSession::new(Arc::clone(&engine), "incognito"))
            })
        })
    }

    /// `this.emit(workspaceId, { type: "show", ... })`, unless the page floats.
    pub fn emit_show(&self, workspace_id: &str, tab_id: &str, presentation_chat_id: Option<String>) {
        let floating = self.get_state(workspace_id).tabs.iter().any(|t| t.id == tab_id && t.floating);
        if floating {
            return;
        }
        self.show_events.lock().unwrap_or_else(|e| e.into_inner()).push(BrowserShowEvent {
            workspace_id: workspace_id.to_owned(),
            tab_id: tab_id.to_owned(),
            presentation_chat_id,
        });
    }

    /// The engine's popups, as `setWindowOpenHandler` routes them: an address `browserUrl` refuses
    /// is dropped; with links set to open externally the host gets the URL for the system
    /// browser; otherwise it opens as a new shown tab in the source tab's workspace and profile,
    /// owned per `resolveBrowserPopupPresentation` (the source tab's owner, else the chat that
    /// presented it). At the tab limit it loads in place. Deviation: Electron allows a
    /// feature-bearing `new-window` (OAuth) as its own child window; the sidecar has no OS
    /// windows, so it opens as a tab.
    pub fn open_engine_popups(&self) -> Vec<BrowserPopupOutcome> {
        let mut out = Vec::new();
        for popup in self.engine().take_popups() {
            if crate::core_helpers::browser_url(&popup.url).is_err() {
                continue;
            }
            let source = {
                let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.workspaces.iter().find_map(|(ws_id, ws)| {
                    ws.tabs.iter().find(|t| t.id == popup.tab_id).map(|t| {
                        let presented_by =
                            ws.selected_tab_by_chat.iter().find_map(|(cid, tid)| (tid == &t.id).then(|| cid.clone()));
                        (ws_id.clone(), t.profile_id.clone(), t.presentation_chat_id.clone(), presented_by)
                    })
                })
            };
            let Some((workspace_id, profile_id, presentation_chat_id, presented_by)) = source else { continue };
            if self.defaults().link_opening == crate::link_routing::BrowserLinkOpening::External {
                out.push(BrowserPopupOutcome::External(popup.url));
                continue;
            }
            let presentation = crate::chat_presentation::resolve_browser_popup_presentation(
                presentation_chat_id.as_deref(),
                presented_by.as_deref(),
            );
            match self.create_tab(
                UserAction::explicit(),
                &workspace_id,
                Some(&popup.url),
                Some(&profile_id),
                presentation.presentation_chat_id.as_deref(),
                true,
            ) {
                Ok(result) => {
                    let tab_id = result.tab_id.unwrap_or_default();
                    let show_chat = crate::chat_presentation::resolve_browser_show_chat_id(
                        presentation.initiating_chat_id.as_deref(),
                        presentation.presentation_chat_id.as_deref(),
                    );
                    self.emit_show(&workspace_id, &tab_id, show_chat.map(str::to_owned));
                    out.push(BrowserPopupOutcome::Tab { workspace_id, tab_id });
                }
                Err(_) => drop(self.navigate_tab(&workspace_id, &popup.tab_id, &popup.url)),
            }
        }
        out
    }

    /// Take every pending show event (the window's `browserApi.onEvent` listener).
    pub fn take_show_events(&self) -> Vec<BrowserShowEvent> {
        std::mem::take(&mut *self.show_events.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// `tab.queue`: the tab's serialized action queue (created on first use).
    pub fn action_queue(&self, tab_id: &str) -> Arc<crate::core_helpers::BrowserActionQueue> {
        Arc::clone(self.action_queues.lock().unwrap_or_else(|e| e.into_inner()).entry(tab_id.to_owned()).or_default())
    }

    /// A person's own browser command (any action but `present`) cancels queued and running page
    /// actions on that tab (`if (context.source === "user" && command.action !== "present")
    /// tab.queue.interrupt()`).
    pub fn interrupt_tab_actions(&self, tab_id: &str) {
        self.action_queue(tab_id).interrupt();
    }

    /// A browser service whose profiles, defaults and workspace access persist in `storage`
    /// (`<userData>/browser/state.json`, `BrowserService.load`/`save` in `service.ts`). A corrupt
    /// or absent file does not block browsing: it loads as the defaults. Never starts the engine.
    pub fn with_storage(engine: Arc<dyn BrowserEngine>, storage: PathBuf) -> Self {
        let mut service = Self::new(engine);
        if let Some(saved) = std::fs::read_to_string(&storage).ok().and_then(|t| serde_json::from_str(&t).ok()) {
            let preferences = crate::preferences::parse_browser_preferences(&saved);
            let mut guard = service.inner.lock().unwrap_or_else(|e| e.into_inner());
            for profile in preferences.profiles {
                if let Some(seq) = profile.id.strip_prefix("profile-").and_then(|n| n.parse::<u64>().ok()) {
                    guard.next_profile_seq = guard.next_profile_seq.max(seq + 1);
                }
                if !guard.profiles.iter().any(|p| p.id == profile.id) {
                    guard.profiles.push(profile);
                }
            }
            guard.defaults = preferences.defaults;
            for (id, access) in preferences.workspace_access {
                guard.workspaces.entry(id).or_default().agent_access_override = match access {
                    crate::types::BrowserAgentAccess::Allow => BrowserAgentAccessOverride::Allow,
                    crate::types::BrowserAgentAccess::Off => BrowserAgentAccessOverride::Off,
                };
            }
        }
        service.storage = Some(storage);
        service
    }

    /// `save()`: custom profiles, defaults and workspace access overrides, written atomically
    /// with owner-only permissions. A failed write is reported and browsing continues.
    fn save(&self, guard: &BrowserServiceInner) {
        self.state_epoch.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let Some(target) = &self.storage else { return };
        let workspace_access: serde_json::Map<String, serde_json::Value> = guard
            .workspaces
            .iter()
            .filter_map(|(id, ws)| match ws.agent_access_override {
                BrowserAgentAccessOverride::Inherit => None,
                BrowserAgentAccessOverride::Allow => Some((id.clone(), serde_json::json!("allow"))),
                BrowserAgentAccessOverride::Off => Some((id.clone(), serde_json::json!("off"))),
            })
            .collect();
        let json = serde_json::json!({
            "profiles": guard.profiles.iter().filter(|p| p.id.starts_with("profile-")).collect::<Vec<_>>(),
            "defaults": guard.defaults,
            "workspaceAccess": workspace_access,
        });
        let options = aiden_fs::WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..Default::default() };
        if let Err(error) = aiden_fs::write_file_atomic(target, json.to_string().as_bytes(), options) {
            eprintln!("aiden: browser preferences could not be saved: {error}");
        }
    }

    /// Underlying engine handle (e.g. for HTML visual snapshots).
    pub fn engine(&self) -> Arc<dyn BrowserEngine> {
        self.engine.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Tests only: swap the underlying [`BrowserEngine`] (e.g. a loopback or offline snapshot test double).
    /// Never called by production paths.
    #[doc(hidden)]
    pub fn set_engine_for_tests(&self, engine: Arc<dyn BrowserEngine>) {
        *self.engine.lock().unwrap_or_else(|e| e.into_inner()) = engine;
        self.preview_grants_seen.store(0, std::sync::atomic::Ordering::SeqCst);
    }

    /// Read current defaults without starting the engine.
    pub fn defaults(&self) -> BrowserDefaults {
        self.inner.lock().map(|g| g.defaults.clone()).unwrap_or_default()
    }

    /// Update global defaults (`browser:set-link-preference` / Settings → Browser & Links).
    pub fn update_defaults(&self, mutate: impl FnOnce(&mut BrowserDefaults)) -> BrowserDefaults {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        mutate(&mut guard.defaults);
        self.save(&guard);
        // NOTE O-browser12: `defaults`: every tab of a workspace the new defaults leave without
        // agent access has its page actions interrupted (`tab.queue.interrupt()`).
        let ids: Vec<String> = guard.workspaces.keys().cloned().collect();
        let revoked: Vec<String> = ids
            .iter()
            .map(|id| self.build_state(&guard, id))
            .filter(|state| !state.agent_access_allowed)
            .flat_map(|state| state.tabs.into_iter().map(|t| t.id))
            .collect();
        let defaults = guard.defaults.clone();
        drop(guard);
        for tab_id in revoked {
            self.interrupt_tab_actions(&tab_id);
        }
        // NOTE O-browser13: and its agent file acquisitions are aborted.
        let acquiring: Vec<String> =
            self.file_acquisitions.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect();
        for workspace_id in acquiring {
            if !self.get_state(&workspace_id).agent_access_allowed {
                self.cancel_file_acquisitions(&workspace_id);
            }
        }
        defaults
    }

    /// NOTE O-browser13: registers an agent `open_file` acquisition for `workspace_id`
    /// (`agentFileAcquisitions`); the signal aborts when the workspace's agent access is turned
    /// off or the workspace closes. End it with [`Self::end_agent_file_acquisition`].
    pub fn begin_agent_file_acquisition(&self, workspace_id: &str) -> (u64, crate::tools::BrowserAbortSignal) {
        let id = self.next_file_acquisition.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let signal = crate::tools::BrowserAbortSignal::new();
        self.file_acquisitions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(workspace_id.to_owned())
            .or_default()
            .push((id, signal.clone()));
        (id, signal)
    }

    /// NOTE O-browser13: the acquisition `id` finished (`finally { acquisitions.delete(controller) }`).
    pub fn end_agent_file_acquisition(&self, workspace_id: &str, id: u64) {
        let mut guard = self.file_acquisitions.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = guard.get_mut(workspace_id) {
            list.retain(|(entry, _)| *entry != id);
            if list.is_empty() {
                guard.remove(workspace_id);
            }
        }
    }

    /// `cancelFileAcquisitions`.
    fn cancel_file_acquisitions(&self, workspace_id: &str) {
        let list = self.file_acquisitions.lock().unwrap_or_else(|e| e.into_inner()).remove(workspace_id);
        for (_, signal) in list.unwrap_or_default() {
            signal.abort("Agent browser file access was revoked.");
        }
    }

    /// NOTE O-browser13: `closeForWorkspace` (workspace-application-service `update` when the
    /// workspace's folder or permission changes, and its removal): agent file acquisitions abort,
    /// every tab of the workspace closes, the workspace's in-memory browser state is dropped and
    /// its preview listeners close. The person's agent-access override is kept, as TS keeps
    /// `workspaceAccess` apart from the workspace entry.
    pub fn close_for_workspace(&self, workspace_id: &str) {
        self.cancel_file_acquisitions(workspace_id);
        let tab_ids: Vec<String> = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .workspaces
                .get(workspace_id)
                .map(|ws| ws.tabs.iter().map(|t| t.id.clone()).collect())
                .unwrap_or_default()
        };
        for tab_id in tab_ids {
            drop(self.close_tab(workspace_id, &tab_id));
        }
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ws) = guard.workspaces.get_mut(workspace_id) {
                let fresh = WorkspaceBrowser {
                    revision: ws.revision + 1,
                    agent_access_override: ws.agent_access_override,
                    last_presentation_intent: ws.last_presentation_intent,
                    ..WorkspaceBrowser::default()
                };
                *ws = fresh;
            }
        }
        if let Some(files) = self.files.get() {
            files.close_for_workspace(workspace_id);
            self.sync_preview_grants();
        }
        self.state_epoch.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Close every tab belonging to a Bot (`closeBotTabs`): its registered browser workspaces
    /// and any tab opened with its `bot:<id>` profile, keeping its stored profile data.
    pub fn close_bot_tabs(&self, bot_id: &str) {
        let profile_id = crate::bot_profile::bot_browser_profile_id(bot_id)
            .unwrap_or_else(|_| format!("{}{bot_id}", crate::bot_profile::BOT_BROWSER_PROFILE_PREFIX));
        for workspace_id in crate::bot_workspaces::browser_workspaces_of_bot(bot_id) {
            let exists = self.inner.lock().unwrap_or_else(|e| e.into_inner()).workspaces.contains_key(&workspace_id);
            if exists {
                self.close_for_workspace(&workspace_id);
            }
        }
        let remaining: Vec<(String, String)> = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .workspaces
                .iter()
                .flat_map(|(workspace_id, ws)| {
                    ws.tabs
                        .iter()
                        .filter(|tab| tab.profile_id == profile_id)
                        .map(move |tab| (workspace_id.clone(), tab.id.clone()))
                })
                .collect()
        };
        for (workspace_id, tab_id) in remaining {
            drop(self.close_tab(&workspace_id, &tab_id));
        }
    }

    /// Delete a Bot's browser data (`clearBotProfile`): close its tabs (in its managed workspace
    /// and wherever its profile is open), clear the profile's storage/cache/auth through the
    /// engine, and forget the workspace admission. Idempotent, and works after a restart with
    /// no tabs.
    pub fn clear_bot_profile(&self, bot_id: &str) -> Result<(), BrowserEngineError> {
        let profile_id =
            crate::bot_profile::bot_browser_profile_id(bot_id).map_err(BrowserEngineError::CommandFailed)?;
        self.close_bot_tabs(bot_id);
        let cleared = self.engine().clear_profile_data(&profile_id);
        if cleared.is_ok() {
            crate::bot_workspaces::forget_bot_browser_workspace(bot_id);
        }
        cleared
    }

    /// The Bot-facing projection of a workspace's browser state: a held tab hides the person's
    /// address, title, icon and errors, and a tab whose held-field coverage was lost says its
    /// password protection is unavailable. The person's own [`Self::get_state`] stays unredacted.
    pub fn get_bot_state(&self, workspace_id: &str) -> BrowserState {
        let mut state = self.get_state(workspace_id);
        let bot_tabs = self.bot_tabs.lock().unwrap_or_else(|e| e.into_inner());
        for tab in &mut state.tabs {
            let lost = bot_tabs.get(&tab.id).is_some_and(|tab| tab.held_fields_observation_lost);
            if lost {
                tab.url.clear();
                tab.title = BROWSER_HELD_FIELDS_UNAVAILABLE_TITLE.to_owned();
                tab.favicon = None;
                tab.error = None;
                tab.can_go_back = false;
                tab.can_go_forward = false;
            } else if tab.held_for_person.is_some() {
                tab.url.clear();
                tab.title = BROWSER_HELD_TAB_TITLE.to_owned();
                tab.favicon = None;
                tab.error = None;
                tab.can_go_back = false;
                tab.can_go_forward = false;
            }
        }
        state
    }

    /// `${navigationSequence}:${committedNavigation}` for one tab's current document.
    fn document_revision_for(&self, workspace_id: &str, tab_id: &str) -> String {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .workspaces
            .get(workspace_id)
            .and_then(|workspace| workspace.document_revisions.get(tab_id))
            .copied()
            .unwrap_or_default()
            .render()
    }

    fn held_fields_observation_lost(&self, tab_id: &str) -> bool {
        self.bot_tabs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(tab_id)
            .is_some_and(|state| state.held_fields_observation_lost)
    }

    /// `assertHeldFieldsObserved`: a released document whose sensitive fields were never
    /// observed stays closed to Bot reads.
    fn assert_held_fields_observed(&self, tab_id: &str) -> Result<(), String> {
        if self.held_fields_observation_lost(tab_id) { Err(HELD_FIELDS_UNOBSERVED.to_owned()) } else { Ok(()) }
    }

    /// Read the page's sensitive fields into the tab's memory. With `mark`, fields only memory
    /// knows (a password field the page turned into plain text) are marked in Aiden's isolated
    /// world so typing guards, field probes and Bot locators treat them as what they were.
    fn recall_sensitive_fields(&self, workspace_id: &str, tab_id: &str, mark: bool) -> Result<(), String> {
        if mark {
            self.assert_held_fields_observed(tab_id)?;
        }
        let _ = self.tab_from(workspace_id, tab_id)?;
        let engine = self.engine();
        let cdp = crate::bot_boundary::EngineCdpPort::new(Arc::clone(&engine), tab_id);
        let remembered = self.remembered_sensitive_fields(tab_id);
        let scan = crate::scheduling::block_on(crate::credential_fields::scan_sensitive_fields(&cdp, &remembered))?;
        if mark {
            self.assert_held_fields_observed(tab_id)?;
        }
        self.remember_sensitive_fields(tab_id, scan.sensitive.iter().copied());
        if mark && !scan.recalled.is_empty() {
            // Make sure the isolated world exists, then mark each recalled field in it.
            drop(crate::page_actions::isolated_evaluate(engine.as_ref(), tab_id, "0")?);
            let tree = cdp.call_sync("Page.getFrameTree", serde_json::json!({}))?;
            let frame_id = tree
                .pointer("/frameTree/frame/id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| "The page has no main frame.".to_owned())?
                .to_owned();
            let created = cdp.call_sync(
                "Page.createIsolatedWorld",
                serde_json::json!({
                    "frameId": frame_id,
                    "worldName": crate::page_actions::BROWSER_ISOLATED_WORLD,
                    "grantUniveralAccess": false,
                }),
            )?;
            let context_id = created
                .get("executionContextId")
                .and_then(serde_json::Value::as_i64)
                .ok_or_else(|| "The browser did not create the isolated world.".to_owned())?;
            for backend_node_id in &scan.recalled {
                let resolved = cdp.call_sync(
                    "DOM.resolveNode",
                    serde_json::json!({
                        "backendNodeId": backend_node_id,
                        "executionContextId": context_id,
                        "objectGroup": "aiden-recall",
                    }),
                );
                if let Ok(resolved) = resolved
                    && let Some(object_id) = resolved.pointer("/object/objectId").and_then(serde_json::Value::as_str)
                {
                    drop(cdp.call_sync(
                        "Runtime.callFunctionOn",
                        serde_json::json!({
                            "objectId": object_id,
                            "functionDeclaration": crate::credential_boundary::BROWSER_RECALL_FIELD_FUNCTION,
                            "returnByValue": true,
                        }),
                    )?);
                }
            }
            drop(cdp.call_sync("Runtime.releaseObjectGroup", serde_json::json!({ "objectGroup": "aiden-recall" })));
        }
        drop(cdp.call_sync("DOM.disable", serde_json::json!({})));
        Ok(())
    }

    fn remembered_sensitive_fields(&self, tab_id: &str) -> HashSet<i64> {
        let bot_tabs = self.bot_tabs.lock().unwrap_or_else(|e| e.into_inner());
        crate::bot_boundary::remembered_fields(bot_tabs.get(tab_id))
    }

    fn remember_sensitive_fields(&self, tab_id: &str, ids: impl IntoIterator<Item = i64>) {
        let mut bot_tabs = self.bot_tabs.lock().unwrap_or_else(|e| e.into_inner());
        bot_tabs
            .entry(tab_id.to_owned())
            .or_default()
            .sensitive_fields
            .remember(crate::bot_boundary::BOT_TAB_PROCESS_ID, ids);
    }

    fn tab_from(&self, workspace_id: &str, tab_id: &str) -> Result<BrowserTab, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .workspaces
            .get(workspace_id)
            .and_then(|workspace| workspace.tabs.iter().find(|tab| tab.id == tab_id))
            .cloned()
            .ok_or_else(|| format!("Browser tab {tab_id} not found."))
    }

    /// The tab's current document and whether it is loading, counting an engine update the host has
    /// not folded in yet: a page the person just opened is never taken for the one read before it.
    fn tab_document_state(&self, workspace_id: &str, tab_id: &str) -> Result<(String, bool), String> {
        let latest = self.engine().latest_page_update(tab_id);
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let workspace = guard.workspaces.get(workspace_id).ok_or_else(|| format!("Browser tab {tab_id} not found."))?;
        let tab = workspace
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .ok_or_else(|| format!("Browser tab {tab_id} not found."))?;
        let mut revision = workspace.document_revisions.get(tab_id).copied().unwrap_or_default();
        let mut loading = tab.loading;
        if let Some(update) = latest {
            revision.engine_started = revision.engine_started.max(update.navigation_sequence);
            revision.engine_committed = revision.engine_committed.max(update.committed_navigation);
            if update.seq > workspace.applied_page_seq.get(tab_id).copied().unwrap_or(0) {
                loading |= update.loading;
            }
        }
        Ok((revision.render(), loading))
    }

    /// Scan and remember the sensitive fields of a tab the person holds, marking the current
    /// document as observed when the scan completes on the same ready document. A held tab
    /// released before this succeeds stays closed to Bot reads (`HELD_FIELDS_UNOBSERVED`).
    pub fn observe_held_fields(&self, workspace_id: &str, tab_id: &str) -> Result<(), String> {
        let before = self.tab_document_state(workspace_id, tab_id)?;
        self.recall_sensitive_fields(workspace_id, tab_id, false)?;
        let after = self.tab_document_state(workspace_id, tab_id)?;
        if !after.1 && after.0 == before.0 {
            let mut bot_tabs = self.bot_tabs.lock().unwrap_or_else(|e| e.into_inner());
            bot_tabs.entry(tab_id.to_owned()).or_default().observed_document = Some(after.0);
        }
        Ok(())
    }

    /// Hold a Bot tab for the person (`hold`): a sign-in, hand-off card or takeover. The Bot
    /// cannot read or drive the tab until the matching hold is released.
    pub fn hold(
        &self,
        workspace_id: &str,
        tab_id: &str,
        hold_id: &str,
        reason: BrowserHoldReason,
        show: bool,
    ) -> Result<BrowserState, String> {
        self.begin_hold(workspace_id, tab_id, hold_id, reason)?;
        // Start observing the held document now; `hold_and_watch` keeps reading it.
        drop(self.observe_held_fields(workspace_id, tab_id));
        self.show_held_tab(workspace_id, tab_id, show);
        Ok(self.get_state(workspace_id))
    }

    /// [`Self::hold`], plus `watchHeldFields`: a background reader re-reads the tab's fields for as
    /// long as this hold lasts, so every page the person opens is observed and a field they turn
    /// into plain text ("show password") stays covered once the Bot has the tab back.
    pub fn hold_and_watch(
        self: &Arc<Self>,
        workspace_id: &str,
        tab_id: &str,
        hold_id: &str,
        reason: BrowserHoldReason,
        show: bool,
    ) -> Result<BrowserState, String> {
        self.begin_hold(workspace_id, tab_id, hold_id, reason)?;
        let service = Arc::downgrade(self);
        let (workspace, tab, hold) = (workspace_id.to_owned(), tab_id.to_owned(), hold_id.to_owned());
        std::thread::Builder::new()
            .name("bot-held-fields".to_owned())
            .spawn(move || {
                use aiden_core::Clock as _;
                let clock = aiden_core::SystemClock::new();
                loop {
                    let started = clock.monotonic();
                    {
                        let Some(service) = service.upgrade() else { return };
                        if !service.hold_is_current(&tab, &hold) {
                            return;
                        }
                        // An unread document remains unobserved.
                        drop(service.observe_held_fields(&workspace, &tab));
                    }
                    // A slow read waits longer before the next, but a new page is read at once.
                    let read = clock.monotonic();
                    let resume = read + HELD_FIELD_SCAN.max((read - started) * 20);
                    while clock.monotonic() < resume {
                        std::thread::park_timeout(HELD_FIELD_POLL);
                        let Some(service) = service.upgrade() else { return };
                        if !service.hold_is_current(&tab, &hold) {
                            return;
                        }
                        if service.held_document_unread(&workspace, &tab) {
                            break;
                        }
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        self.show_held_tab(workspace_id, tab_id, show);
        Ok(self.get_state(workspace_id))
    }

    fn show_held_tab(&self, workspace_id: &str, tab_id: &str, show: bool) {
        if show {
            drop(self.select_tab(workspace_id, tab_id, None));
            self.emit_show(workspace_id, tab_id, None);
        }
    }

    fn hold_is_current(&self, tab_id: &str, hold_id: &str) -> bool {
        let bot_tabs = self.bot_tabs.lock().unwrap_or_else(|e| e.into_inner());
        bot_tabs.get(tab_id).is_some_and(|state| state.hold_id.as_deref() == Some(hold_id))
    }

    /// Whether the held tab shows a ready page that no read has covered yet.
    fn held_document_unread(&self, workspace_id: &str, tab_id: &str) -> bool {
        let Ok((document, loading)) = self.tab_document_state(workspace_id, tab_id) else { return false };
        let bot_tabs = self.bot_tabs.lock().unwrap_or_else(|e| e.into_inner());
        let observed = bot_tabs.get(tab_id).and_then(|state| state.observed_document.as_deref());
        !loading && observed.is_some_and(|observed| observed != document)
    }

    fn begin_hold(
        &self,
        workspace_id: &str,
        tab_id: &str,
        hold_id: &str,
        reason: BrowserHoldReason,
    ) -> Result<(), String> {
        if crate::bot_workspaces::bot_id_for_browser_workspace(workspace_id).is_none() {
            return Err("Only a Bot's tab can be held for the person.".to_owned());
        }
        if hold_id.is_empty() {
            return Err("Invalid browser hold.".to_owned());
        }
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let workspace = guard.workspaces.entry(workspace_id.to_owned()).or_default();
            let Some(tab) = workspace.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
                return Err(format!("Browser tab {tab_id} not found."));
            };
            tab.held_for_person = Some(BrowserHeldForPerson { reason });
            workspace.revision += 1;
        }
        {
            let mut bot_tabs = self.bot_tabs.lock().unwrap_or_else(|e| e.into_inner());
            let state = bot_tabs.entry(tab_id.to_owned()).or_default();
            state.hold_id = Some(hold_id.to_owned());
            state.observed_document = None;
        }
        self.interrupt_tab_actions(tab_id);
        Ok(())
    }

    /// Release a hold (`release`). Anything approved before it is stale, and a held document
    /// that was never observed marks the tab as permanently unreadable to the Bot.
    pub fn release(&self, workspace_id: &str, hold_id: &str) -> BrowserState {
        let tab_ids: Vec<String> = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .workspaces
                .get(workspace_id)
                .map(|workspace| workspace.tabs.iter().map(|tab| tab.id.clone()).collect())
                .unwrap_or_default()
        };
        for tab_id in tab_ids {
            let holds = self
                .bot_tabs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&tab_id)
                .is_some_and(|state| state.hold_id.as_deref() == Some(hold_id));
            if !holds {
                continue;
            }
            let (revision, loading) =
                self.tab_document_state(workspace_id, &tab_id).unwrap_or_else(|_| (String::new(), true));
            let observed = self
                .bot_tabs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&tab_id)
                .and_then(|state| state.observed_document.clone());
            let lost = loading || observed.as_deref() != Some(revision.as_str());
            {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(workspace) = guard.workspaces.get_mut(workspace_id)
                    && let Some(tab) = workspace.tabs.iter_mut().find(|tab| tab.id == tab_id)
                {
                    tab.held_for_person = None;
                    workspace.revision += 1;
                }
            }
            {
                let mut bot_tabs = self.bot_tabs.lock().unwrap_or_else(|e| e.into_inner());
                let state = bot_tabs.entry(tab_id.clone()).or_default();
                state.hold_id = None;
                state.observed_document = None;
                if lost {
                    state.held_fields_observation_lost = true;
                }
            }
            self.interrupt_tab_actions(&tab_id);
        }
        self.get_state(workspace_id)
    }

    /// The Bot credential-boundary command checks (`runCommand` in service.ts): a credential
    /// boundary port only drives a Bot's browser for its agent; an agent without the boundary
    /// can't drive a Bot's browser; refused actions and locators are refused; a held tab refuses
    /// the agent; and a tab whose held-field coverage was lost stays closed.
    pub fn check_bot_command(
        &self,
        workspace_id: &str,
        command: &serde_json::Value,
        source: crate::core_helpers::BrowserActionSource,
        credential_boundary: bool,
    ) -> Result<(), String> {
        let action = command
            .get("action")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "Invalid browser command.".to_owned())?;
        let bot_workspace = crate::bot_workspaces::bot_id_for_browser_workspace(workspace_id).is_some();
        if credential_boundary {
            if !bot_workspace || source != crate::core_helpers::BrowserActionSource::Agent {
                return Err(BROWSER_PORT_BELONGS_TO_BOT.to_owned());
            }
            if BROWSER_BOUNDARY_REFUSED_ACTIONS.contains(&action) {
                return Err(BROWSER_BOUNDARY_ACTION_REFUSED.to_owned());
            }
            for key in ["selector", "locator"] {
                if let Some(selector) = command.get(key).and_then(serde_json::Value::as_str) {
                    assert_boundary_selector(Some(selector))?;
                }
            }
        } else if bot_workspace && source == crate::core_helpers::BrowserActionSource::Agent {
            return Err(BROWSER_BELONGS_TO_BOT.to_owned());
        }
        const TABLESS_ACTIONS: [&str; 17] = [
            "open_file",
            "presentation_intent",
            "open_link",
            "create",
            "agent_access",
            "defaults",
            "profile_create",
            "profile_rename",
            "profile_delete",
            "clear_cookies",
            "clear_cache",
            "history_remove",
            "import_sources",
            "import_cookies",
            "save_image",
            "reveal_recording",
            "state",
        ];
        if TABLESS_ACTIONS.contains(&action) {
            return Ok(());
        }
        let Some(tab_id) = command.get("tabId").and_then(serde_json::Value::as_str) else {
            return Err("This browser command requires a tab.".to_owned());
        };
        let tab = self.tab_from(workspace_id, tab_id)?;
        if source == crate::core_helpers::BrowserActionSource::Agent {
            if tab.held_for_person.is_some() {
                return Err(BROWSER_HELD_TAB_REFUSED.to_owned());
            }
            self.assert_held_fields_observed(tab_id)?;
        }
        if bot_workspace && action == "grab" {
            return Err(BROWSER_BOT_GRAB_REFUSED.to_owned());
        }
        Ok(())
    }

    fn probe_target_expression(&self, target: &BrowserProbeTarget) -> Result<String, String> {
        let given = [target.r#ref.as_ref(), target.selector.as_ref(), target.locator.as_ref()]
            .into_iter()
            .filter(Option::is_some)
            .count();
        if given > 1 {
            return Err("Provide exactly one element reference, selector, or locator.".to_owned());
        }
        if target.r#ref.is_some() {
            return Err("This element reference is stale. Take a new snapshot.".to_owned());
        }
        let locator = target.locator.as_deref().or(target.selector.as_deref());
        match locator {
            Some(locator) if locator.encode_utf16().count() <= 4_000 => {
                Ok(browser_boundary_locator_expression(locator))
            }
            Some(_) => Err("Invalid selector.".to_owned()),
            None => Ok("document.activeElement".to_owned()),
        }
    }

    /// `probeAgentTarget`: what a Bot's pending click, typing or key press would touch, for its
    /// approval and rules classifier: the element's tag, type, autocomplete, role, accessible
    /// name and form action host, never its value. Read in Aiden's isolated world; `Ok(None)`
    /// when nothing can be read. A boundary locator refusal is returned as its clean sentence.
    pub fn probe_agent_target(
        &self,
        workspace_id: &str,
        tab_id: &str,
        target: &BrowserProbeTarget,
    ) -> Result<Option<BrowserFieldProbe>, String> {
        let _ = self.tab_from(workspace_id, tab_id)?;
        self.assert_held_fields_observed(tab_id)?;
        let pick = if target.focused == Some(true) {
            "__aidenFocused().element".to_owned()
        } else if let (Some(x), Some(y)) = (target.x, target.y) {
            let x = crate::core_helpers::browser_bounded_number(Some(x), 0.0, 8192.0, "Click X")?;
            let y = crate::core_helpers::browser_bounded_number(Some(y), 0.0, 8192.0, "Click Y")?;
            format!(
                "(()=>{{let e=document.elementFromPoint({x},{y});for(let i=0;i<32&&e&&e.shadowRoot;i+=1){{const inner=e.shadowRoot.elementFromPoint({x},{y});if(!inner||inner===e)break;e=inner;}}return e;}})()"
            )
        } else {
            match self.probe_target_expression(target) {
                Ok(pick) => pick,
                Err(_) => return Ok(None),
            }
        };
        let control = if target.click == Some(true) {
            "raw.closest('button,a[href],input,select,textarea,summary,label,[role=button],[role=link],[role=menuitem],[role=tab],[role=checkbox],[role=radio],[role=switch],[role=option]')||raw"
        } else {
            "raw"
        };
        let probe = (|| -> Result<Option<serde_json::Value>, String> {
            self.recall_sensitive_fields(workspace_id, tab_id, true)?;
            self.assert_held_fields_observed(tab_id)?;
            let name_source = browser_boundary_name_source();
            let expression = format!(
                "(()=>{{{BROWSER_SENSITIVE_FIELD_SOURCE}{name_source}const raw={pick};if(!raw||raw.nodeType!==1)return null;const e={control};const u=globalThis.__aidenPlaywright.utils;const attr=n=>{{const v=e.getAttribute(n);return v===null?undefined:v.slice(0,200);}};const form=e.form||e.closest('form');let host;try{{if(form)host=new URL(form.getAttribute('action')||location.href,location.href).hostname;}}catch{{host=undefined;}}let name;try{{name=String(__aidenBoundaryName(e)).slice(0,300)||undefined;}}catch{{name=undefined;}}return{{tag:String(e.localName||''),type:__aidenSensitive(e)&&!__aidenSensitiveNow(e)?'password':attr('type'),autocomplete:attr('autocomplete'),role:u.getAriaRole(e)||(e.isContentEditable?'textbox':undefined),accessibleName:name,formActionHost:host}};}})()"
            );
            let value = crate::page_actions::isolated_evaluate(self.engine().as_ref(), tab_id, &expression)?;
            self.assert_held_fields_observed(tab_id)?;
            if !value.is_object() {
                return Ok(None);
            }
            Ok(Some(value))
        })();
        match probe {
            Ok(Some(value)) => Ok(BrowserFieldProbe::from_json(&value)),
            Ok(None) => Ok(None),
            Err(error) => {
                self.assert_held_fields_observed(tab_id)?;
                let refused = boundary_refusal_of(&error);
                if refused != error {
                    return Err(refused);
                }
                Ok(None)
            }
        }
    }

    /// [`Self::probe_agent_target`] over JSON values, for command ports that receive the probe
    /// target as part of a Bot browser command.
    pub fn probe_agent_target_value(
        &self,
        workspace_id: &str,
        tab_id: &str,
        target: &serde_json::Value,
    ) -> Result<Option<serde_json::Value>, String> {
        let target: BrowserProbeTarget = serde_json::from_value(target.clone()).map_err(|error| error.to_string())?;
        let probe = self.probe_agent_target(workspace_id, tab_id, &target)?;
        probe.map(|probe| serde_json::to_value(probe).map_err(|error| error.to_string())).transpose()
    }

    /// A Bot credential-boundary snapshot (`snapshot` with `credentialBoundary: true`): masked
    /// screenshot pixels, scrubbed element text and accessibility tree, remembered sensitive
    /// fields, and the Bot's held-tab and held-field-observation guards.
    pub fn snapshot_tab_with_boundary(
        &self,
        workspace_id: &str,
        tab_id: &str,
        include_image: bool,
    ) -> Result<BrowserSnapshot, BrowserEngineError> {
        let failed = BrowserEngineError::CommandFailed;
        let tab = self.tab_from(workspace_id, tab_id).map_err(failed)?;
        if tab.held_for_person.is_some() {
            return Err(failed(BROWSER_HELD_TAB_REFUSED.to_owned()));
        }
        self.assert_held_fields_observed(tab_id).map_err(failed)?;
        self.recall_sensitive_fields(workspace_id, tab_id, true).map_err(failed)?;
        let _lease = self.acquire_background_lease(tab_id, None);
        let snapshot = self.engine().snapshot(tab_id, &tab, false)?;
        let mut snapshot = BrowserSnapshot { image: None, image_note: None, ..snapshot };
        let mut sensitive_ids: Vec<i64> = Vec::new();
        if include_image {
            let remembered = self.remembered_sensitive_fields(tab_id);
            let engine = self.engine();
            let port = ServiceBoundaryPort {
                service: self,
                workspace_id,
                tab_id,
                cdp: crate::bot_boundary::EngineCdpPort::new(Arc::clone(&engine), tab_id),
                engine,
                remembered,
            };
            match crate::scheduling::block_on(crate::credential_boundary::mask_browser_snapshot_image(&port)) {
                MaskedSnapshotImage::Masked { image, sensitive, masked } if !image.data.is_empty() => {
                    sensitive_ids.extend(sensitive);
                    snapshot.image = Some(image);
                    if masked > 0 {
                        snapshot.image_note = Some(BROWSER_IMAGE_MASKED_NOTE.to_owned());
                    }
                }
                MaskedSnapshotImage::Masked { sensitive, .. } => {
                    sensitive_ids.extend(sensitive);
                    snapshot.image = None;
                    snapshot.image_note = Some(crate::credential_boundary::BROWSER_IMAGE_OMITTED_UNREADABLE.to_owned());
                }
                MaskedSnapshotImage::Omitted { omitted, sensitive } => {
                    sensitive_ids.extend(sensitive);
                    snapshot.image = None;
                    snapshot.image_note = Some(omitted);
                }
            }
        }
        let engine = self.engine();
        let cdp = crate::bot_boundary::EngineCdpPort::new(Arc::clone(&engine), tab_id);
        let remembered = self.remembered_sensitive_fields(tab_id);
        let reach = crate::scheduling::block_on(crate::credential_fields::scan_sensitive_field_reach(
            &cdp,
            &remembered,
            &sensitive_ids,
        ))
        .map_err(failed)?;
        self.remember_sensitive_fields(tab_id, reach.sensitive.iter().copied());
        let scrubbed = crate::credential_boundary::scrub_browser_snapshot(&snapshot, &reach);
        Ok(serde_json::to_value(&scrubbed)
            .ok()
            .map(|value| crate::core_helpers::browser_redact_preview_urls(&value))
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or(scrubbed))
    }

    /// [`Self::snapshot_tab_with_boundary`], named for Bot-facing callers.
    pub fn snapshot_bot_tab(
        &self,
        workspace_id: &str,
        tab_id: &str,
        include_image: bool,
    ) -> Result<BrowserSnapshot, BrowserEngineError> {
        self.snapshot_tab_with_boundary(workspace_id, tab_id, include_image)
    }

    /// Run one Bot page action (`click`, `type`, `press`, `scroll`, `wait`) with the credential
    /// boundary active: held tabs refuse the Bot, lost held-field observation stays closed,
    /// sensitive fields are recalled first, locators run through the boundary expression, and
    /// typing into a password, one-time code or card field is refused.
    pub fn run_bot_page_action(
        &self,
        workspace_id: &str,
        tab_id: &str,
        action: &str,
        params: serde_json::Value,
        check: &crate::core_helpers::BrowserActionCheck,
        agent: bool,
    ) -> Result<serde_json::Value, String> {
        let tab = self.tab_from(workspace_id, tab_id)?;
        if tab.held_for_person.is_some() {
            return Err(BROWSER_HELD_TAB_REFUSED.to_owned());
        }
        self.assert_held_fields_observed(tab_id)?;
        if BROWSER_BOUNDARY_REFUSED_ACTIONS.contains(&action) {
            return Err(BROWSER_BOUNDARY_ACTION_REFUSED.to_owned());
        }
        for key in ["selector", "locator"] {
            if let Some(selector) = params.get(key).and_then(serde_json::Value::as_str) {
                assert_boundary_selector(Some(selector))?;
            }
        }
        let has_locator =
            params.get("selector").is_some_and(|v| !v.is_null()) || params.get("locator").is_some_and(|v| !v.is_null());
        let inserts_text = action == "press"
            && crate::credential_boundary::browser_key_inserts_text(
                params.get("key").and_then(serde_json::Value::as_str).unwrap_or_default(),
                &params
                    .get("modifiers")
                    .and_then(serde_json::Value::as_array)
                    .map(|modifiers| modifiers.iter().filter_map(serde_json::Value::as_str).collect::<Vec<_>>())
                    .unwrap_or_default(),
            );
        if action == "type" || (has_locator && matches!(action, "click" | "scroll" | "wait")) || inserts_text {
            self.recall_sensitive_fields(workspace_id, tab_id, true)?;
        }
        let engine = self.engine();
        let result =
            crate::page_actions::run_page_action_with_boundary(&engine, tab_id, action, params, check, agent, true);
        self.assert_held_fields_observed(tab_id)?;
        result
    }

    /// NOTE O-browser12: `runCommand(workspaceId, { action, tabId, ... }, { source: "user" })` for a
    /// page action (`click`, `type`, `press`, `scroll`, `wait`, `evaluate`): the person's command
    /// first interrupts the tab's queued and running page actions, then runs in the tab's queue as
    /// the person's own action, which physical input in the page never cancels
    /// (`interruptForHumanInput`); only a closed tab, revoked agent access or the person's next
    /// command does. Its down events dispatch abortably and its up events always follow.
    pub async fn run_user_page_action(
        self: &Arc<Self>,
        workspace_id: &str,
        tab_id: &str,
        action: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        if !self.get_state(workspace_id).tabs.iter().any(|t| t.id == tab_id) {
            return Err("The browser tab was closed.".to_owned());
        }
        let queue = self.action_queue(tab_id);
        queue.interrupt();
        let (service, tab, action) = (Arc::clone(self), tab_id.to_owned(), action.to_owned());
        queue
            .run(crate::core_helpers::BrowserActionSource::User, None, |check, interrupted| async move {
                let _lease = service.acquire_background_lease(&tab, None);
                let engine = service.engine();
                let (tx, mut rx) = tokio::sync::oneshot::channel();
                let op_check = Arc::clone(&check);
                std::thread::spawn(move || {
                    drop(tx.send(crate::page_actions::run_page_action(&engine, &tab, &action, params, &op_check, false)));
                });
                let (outcome, settled) = tokio::select! {
                    res = &mut rx => (res.unwrap_or_else(|_| Err("Browser action failed.".to_owned())), true),
                    () = interrupted.cancelled() => (Err(crate::core_helpers::BROWSER_ACTION_INTERRUPTED.to_owned()), false),
                };
                if !settled {
                    // The interrupted dispatch still sends its up event before the command rejects.
                    drop(tokio::time::timeout(std::time::Duration::from_millis(1_000), &mut rx).await);
                }
                outcome
            })
            .await
    }

    /// Counts persisted changes (`emitAll()`): a window re-reads [`Self::get_state`] when it moves.
    pub fn state_epoch(&self) -> u64 {
        self.state_epoch.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Snapshot workspace browser state (`browser:get-state`). Never starts the engine.
    pub fn get_state(&self, workspace_id: &str) -> BrowserState {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        self.build_state(&guard, workspace_id)
    }

    fn build_state(&self, guard: &BrowserServiceInner, workspace_id: &str) -> BrowserState {
        let ws = guard.workspaces.get(workspace_id);
        let override_val = ws.map(|w| w.agent_access_override).unwrap_or_default();
        BrowserState {
            workspace_id: workspace_id.to_owned(),
            revision: ws.map(|w| w.revision).unwrap_or(0),
            // NOTE O-browser13: `url: browserDisplayUrl(wc.getURL())` and `getState`'s
            // `redactBrowserData`: state never carries a preview capability (`__aiden_preview`);
            // the service keeps the full URL for reloads and preview leases.
            tabs: ws
                .map(|w| {
                    w.tabs
                        .iter()
                        .cloned()
                        .map(|mut tab| {
                            tab.url = crate::core_helpers::browser_display_url(&tab.url);
                            tab
                        })
                        .collect()
                })
                .unwrap_or_default(),
            active_tab_id: ws.and_then(|w| w.active_tab_id.clone()),
            selected_tab_id_by_chat: ws
                .filter(|w| !w.selected_tab_by_chat.is_empty())
                .map(|w| w.selected_tab_by_chat.clone()),
            profiles: guard.profiles.clone(),
            defaults: guard.defaults.clone(),
            agent_access_override: override_val,
            agent_access_allowed: resolve_browser_agent_access(guard.defaults.agent_access, override_val),
            history: ws
                .map(|w| {
                    w.history
                        .iter()
                        .cloned()
                        .map(|mut entry| {
                            entry.url = crate::core_helpers::browser_display_url(&entry.url);
                            entry
                        })
                        .collect()
                })
                .unwrap_or_default(),
            servers: ws.map(|w| w.servers.clone()).unwrap_or_default(),
        }
    }

    /// Attach the app's local preview service (`browserFileService` is a module singleton in TS):
    /// tabs then hold, keep and release preview listeners as they navigate and close.
    pub fn attach_files(&self, files: Arc<crate::files::BrowserFileService>) {
        drop(self.files.set(files));
    }

    /// `beginPreviewNavigation`: keep the preview origin `url` names alive while a tab navigates
    /// to it; `None` for any other URL. A revoked or closed preview refuses the navigation.
    fn begin_preview_navigation(
        &self,
        workspace_id: &str,
        url: Option<&str>,
    ) -> Result<Option<crate::files::BrowserFileReservation>, BrowserEngineError> {
        self.sync_preview_grants();
        let (Some(files), Some(url)) = (self.files.get(), url) else { return Ok(None) };
        files.reserve_url(workspace_id, url, None).map_err(BrowserEngineError::CommandFailed)
    }

    /// Electron's `onBeforeSendHeaders` reads the live grant table; the engine gets a copy each
    /// time the table changes (new, revoked or closed previews).
    pub fn sync_preview_grants(&self) {
        let Some(files) = self.files.get() else { return };
        let generation = files.grants_generation();
        let seen = self.preview_grants_seen.swap(generation, std::sync::atomic::Ordering::SeqCst);
        if seen == generation && seen != 0 {
            return;
        }
        if self.engine().set_preview_grants(&files.preview_grants()).is_err() {
            self.preview_grants_seen.store(0, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// `commitConsumer` on `did-navigate`: the tab now holds the lease of the preview origin it
    /// shows (or releases the one it left).
    fn commit_preview_consumer(&self, workspace_id: &str, tab_id: &str, url: &str) {
        if let Some(files) = self.files.get() {
            files.commit_consumer(workspace_id, tab_id, url);
        }
    }

    /// Create a new browser tab (`action: "create"` or `"open_link"`).
    /// Calls the real `BrowserEngine` when a URL is supplied or page creation is requested;
    /// if the engine fails with `SidecarUnavailable`, still records the error on the returned error
    /// (never fakes loaded page content!).
    pub fn create_tab(
        &self,
        action: UserAction,
        workspace_id: &str,
        url: Option<&str>,
        profile_id: Option<&str>,
        chat_id: Option<&str>,
        show: bool,
    ) -> Result<BrowserCommandResult, BrowserEngineError> {
        let (tab_id, resolved_profile, defaults) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
            if ws.tabs.len() >= MAX_BROWSER_TABS {
                return Err(BrowserEngineError::CommandFailed(format!(
                    "Close a browser tab before opening more than {MAX_BROWSER_TABS}."
                )));
            }
            let seq = guard.next_tab_seq;
            guard.next_tab_seq += 1;
            // A Bot's tabs always use its own profile; no other workspace may open it
            // (`botIdForBrowserWorkspace` in service.ts).
            let bot_profile = crate::bot_workspaces::bot_id_for_browser_workspace(workspace_id)
                .map(|bot_id| crate::bot_profile::bot_browser_profile_id(&bot_id))
                .transpose()
                .map_err(BrowserEngineError::CommandFailed)?;
            let pid = if let Some(bot_profile) = bot_profile {
                bot_profile
            } else {
                if profile_id.is_some_and(crate::bot_profile::is_bot_browser_profile_id) {
                    return Err(BrowserEngineError::CommandFailed("This browser profile belongs to a Bot.".to_owned()));
                }
                let selected = profile_id
                    .filter(|id| guard.profiles.iter().any(|p| p.id == *id))
                    .map(str::to_owned)
                    .unwrap_or_else(|| guard.defaults.profile_id.clone());
                if crate::bot_profile::is_bot_browser_profile_id(&selected) {
                    return Err(BrowserEngineError::CommandFailed("This browser profile belongs to a Bot.".to_owned()));
                }
                selected
            };
            (format!("tab-{seq}"), pid, guard.defaults.clone())
        };

        // `browserUrl(url)`: the service refuses privileged schemes and embedded credentials and
        // normalizes bare hosts before the engine sees the address.
        let normalized =
            url.map(crate::core_helpers::browser_url).transpose().map_err(BrowserEngineError::CommandFailed)?;
        let preview = self.begin_preview_navigation(workspace_id, normalized.as_deref())?;
        // NOTE O-browser8: `did-start-navigation` -> `tab.pendingNavigationUrl = url`.
        if let Some(url) = normalized.as_deref() {
            self.crash_recovery.navigation_started(&tab_id, url);
        }
        let create =
            || self.engine().create_page(action, workspace_id, &tab_id, &resolved_profile, normalized.as_deref());
        // `profileId === "incognito" ? this.privateSession.open(open) : open(...)`: a private tab
        // waits for the last private close's cleanup and is refused if it failed.
        let page_info = if resolved_profile == "incognito" {
            let _runtime = self.private_runtime().and_then(crate::scheduling::PrivateRuntime::enter);
            crate::scheduling::block_on(self.private_session().open(|_session| create()))
                .map_err(BrowserEngineError::CommandFailed)??
        } else {
            create()?
        };
        // `new BrowserBackgroundThrottling(view.webContents)`, then `this.hide(tab)` unless shown.
        self.tab_throttling(&tab_id);
        let mut visibility = vec![(tab_id.clone(), show)];

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        ws.revision += 1;
        // NOTE O-browser14: `activateTab` on a shown create: a floating previous page hands its
        // floating frame to the new tab (`plan.transferFloating`), so "New browser tab" in the
        // floating frame opens the new page there.
        let transfer_floating_from = show
            .then(|| ws.active_tab_id.as_deref().and_then(|aid| ws.tabs.iter().find(|t| t.id == aid)))
            .flatten()
            .filter(|prev| prev.floating)
            .and_then(|prev| {
                let plan = plan_browser_tab_activation(&TabActivationParams {
                    target: ActivationTarget { id: &tab_id, presentation_chat_id: chat_id },
                    previous: Some(ActivationPrevious {
                        id: &prev.id,
                        visible: prev.visible == Some(true),
                        floating: prev.floating,
                        presentation_chat_id: prev.presentation_chat_id.as_deref(),
                        presented_by_chat_id: ws
                            .selected_tab_by_chat
                            .iter()
                            .find_map(|(cid, tid)| (tid == &prev.id).then_some(cid.as_str())),
                    }),
                    initiating_chat_id: chat_id,
                    explicit_initiator: false,
                    foreground_intent: ws.foreground_intent.as_ref(),
                    preserve_foreground: false,
                });
                plan.transfer_floating.then(|| prev.id.clone())
            });
        if let Some(prev_id) = &transfer_floating_from
            && let Some(prev) = ws.tabs.iter_mut().find(|t| &t.id == prev_id)
        {
            prev.floating = false;
        }
        if show {
            for t in &mut ws.tabs {
                if t.visible == Some(true) {
                    visibility.push((t.id.clone(), false));
                }
                t.visible = Some(false);
            }
        }
        let title = if page_info.title.trim().is_empty() {
            if page_info.url.is_empty() || page_info.url == "about:blank" {
                "New tab".to_owned()
            } else {
                page_info.url.clone()
            }
        } else {
            page_info.title.clone()
        };
        let tab = BrowserTab {
            presentation_chat_id: chat_id.map(str::to_owned),
            selected_in_chat: chat_id.map(|_| true),
            id: tab_id.clone(),
            workspace_id: workspace_id.to_owned(),
            profile_id: resolved_profile,
            url: page_info.url.clone(),
            title: title.clone(),
            favicon: None,
            loading: false,
            can_go_back: page_info.can_go_back,
            can_go_forward: page_info.can_go_forward,
            error: None,
            crashed: false,
            audible: false,
            muted: false,
            viewport: defaults.viewport,
            appearance: defaults.appearance,
            zoom: defaults.zoom,
            recording: false,
            grabbing: Some(false),
            agent_controlling: false,
            floating: transfer_floating_from.is_some(),
            picture_in_picture: Some(false),
            visible: Some(show),
            held_for_person: None,
        };
        ws.tabs.push(tab);
        ws.active_tab_id = Some(tab_id.clone());
        if let Some(cid) = chat_id {
            ws.selected_tab_by_chat.insert(cid.to_owned(), tab_id.clone());
        }
        if !page_info.url.is_empty() && page_info.url != "about:blank" {
            ws.history.retain(|h| h.url != page_info.url);
            ws.history.insert(0, BrowserHistoryEntry { url: page_info.url.clone(), title, visited_at: 0 });
            ws.history.truncate(200);
        }
        let state = self.build_state(&guard, workspace_id);
        drop(guard);
        self.commit_preview_consumer(workspace_id, &tab_id, &page_info.url);
        if let Some(preview) = preview {
            preview.release();
        }
        self.sync_engine_visibility(visibility);
        Ok(BrowserCommandResult { state, tab_id: Some(tab_id), value: None })
    }

    /// Select a tab (`action: "select"`).
    pub fn select_tab(
        &self,
        workspace_id: &str,
        tab_id: &str,
        chat_id: Option<&str>,
    ) -> Result<BrowserCommandResult, BrowserEngineError> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        if !ws.tabs.iter().any(|t| t.id == tab_id) {
            return Err(BrowserEngineError::CommandFailed(format!("Browser tab {tab_id} not found.")));
        }
        ws.revision += 1;
        ws.active_tab_id = Some(tab_id.to_owned());
        if let Some(cid) = chat_id {
            ws.selected_tab_by_chat.insert(cid.to_owned(), tab_id.to_owned());
        }
        let state = self.build_state(&guard, workspace_id);
        Ok(BrowserCommandResult { state, tab_id: Some(tab_id.to_owned()), value: None })
    }

    /// Close a tab (`action: "close"`).
    pub fn close_tab(&self, workspace_id: &str, tab_id: &str) -> Result<BrowserCommandResult, BrowserEngineError> {
        // `close(tab)`: `tab.queue.interrupt()` before the page goes away.
        if let Some(queue) = self.action_queues.lock().unwrap_or_else(|e| e.into_inner()).remove(tab_id) {
            queue.interrupt();
        }
        // `tab.backgroundThrottling.reset()` and the recording's owner, before the page goes away.
        self.retire_tab_scheduling(tab_id, true);
        self.crash_recovery.forget(tab_id);
        self.navigation.forget(tab_id);
        self.bot_tabs.lock().unwrap_or_else(|e| e.into_inner()).remove(tab_id);
        if let Some(preview) = self.preview_navigations.lock().unwrap_or_else(|e| e.into_inner()).remove(tab_id) {
            preview.release();
        }
        drop(self.engine().close_page(tab_id));
        // `browserFileService.releaseConsumer(tab.state.id)`: the last tab showing a preview
        // closes its listener.
        if let Some(files) = self.files.get() {
            files.release_consumer(tab_id);
            self.sync_preview_grants();
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        let Some(pos) = ws.tabs.iter().position(|t| t.id == tab_id) else {
            let state = self.build_state(&guard, workspace_id);
            return Ok(BrowserCommandResult { state, tab_id: None, value: None });
        };
        let closed = ws.tabs.remove(pos);
        // The last private tab wipes the private session (`this.privateSession.clear()`).
        let private_closed =
            guard.profiles.iter().any(|p| p.id == closed.profile_id && p.kind == BrowserProfileKind::Incognito)
                && !guard.workspaces.values().any(|w| w.tabs.iter().any(|t| t.profile_id == closed.profile_id));
        if private_closed && closed.profile_id == "incognito" {
            let runtime = self.private_runtime().and_then(crate::scheduling::PrivateRuntime::enter);
            if runtime.is_some() {
                self.private_session().clear();
            }
            drop(runtime);
        }
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        ws.revision += 1;
        ws.selected_tab_by_chat =
            prune_remembered_browser_tab(Some(&ws.selected_tab_by_chat), tab_id).unwrap_or_default();
        if ws.active_tab_id.as_deref() == Some(tab_id) {
            ws.active_tab_id =
                if ws.tabs.is_empty() { None } else { Some(ws.tabs[pos.min(ws.tabs.len() - 1)].id.clone()) };
        }
        let next_tab_id = ws.active_tab_id.clone();
        let state = self.build_state(&guard, workspace_id);
        Ok(BrowserCommandResult { state, tab_id: next_tab_id, value: None })
    }

    /// Present or hide a tab's native surface (`action: "present"`), respecting monotonic
    /// `presentation_intent` ordering.
    pub fn present_tab(
        &self,
        workspace_id: &str,
        tab_id: &str,
        visible: bool,
        _bounds: Option<BrowserBounds>,
        intent: Option<u64>,
    ) -> BrowserCommandResult {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        if let Some(n) = intent {
            if n < ws.last_presentation_intent {
                let state = self.build_state(&guard, workspace_id);
                return BrowserCommandResult { state, tab_id: Some(tab_id.to_owned()), value: None };
            }
            ws.last_presentation_intent = n;
        }
        // NOTE O-browser12: a delayed layout report from the old tab must never cover the selected
        // page (`if (!command.visible || workspace.state.activeTabId === tab.state.id) present(...)`).
        if visible && ws.active_tab_id.as_deref() != Some(tab_id) {
            let state = self.build_state(&guard, workspace_id);
            return BrowserCommandResult { state, tab_id: Some(tab_id.to_owned()), value: None };
        }
        ws.revision += 1;
        let mut changes = Vec::new();
        for tab in &mut ws.tabs {
            let next = if tab.id == tab_id {
                visible
            } else if visible {
                false
            } else {
                continue;
            };
            if tab.visible != Some(next) {
                changes.push((tab.id.clone(), next));
            }
            tab.visible = Some(next);
        }
        let state = self.build_state(&guard, workspace_id);
        drop(guard);
        // `present(tab, visible)`: an attached view is visible to Chromium; a detached one hides.
        self.sync_engine_visibility(changes);
        BrowserCommandResult { state, tab_id: Some(tab_id.to_owned()), value: None }
    }

    /// Hide every tab in a workspace (e.g. when switching to launcher or another tool tab).
    pub fn hide_all(&self, workspace_id: &str) -> BrowserState {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        let mut changes = Vec::new();
        for tab in &mut ws.tabs {
            if tab.visible == Some(true) {
                tab.visible = Some(false);
                changes.push((tab.id.clone(), false));
            }
        }
        if !changes.is_empty() {
            ws.revision += 1;
        }
        let state = self.build_state(&guard, workspace_id);
        drop(guard);
        self.sync_engine_visibility(changes);
        state
    }

    /// Go back, go forward or reload an existing tab (`action: "back" | "forward" | "reload"`).
    pub fn history_tab(
        &self,
        workspace_id: &str,
        tab_id: &str,
        step: BrowserHistoryStep,
    ) -> Result<BrowserCommandResult, BrowserEngineError> {
        self.note_navigation_start(workspace_id, tab_id);
        // NOTE O-browser10: the person's reload (and a history step's `did-start-navigation`)
        // cancels a scheduled crash recovery; reload also clears the crash (`case "reload"`).
        self.crash_recovery.cancel(tab_id, false);
        if matches!(step, BrowserHistoryStep::Reload { .. }) {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
            if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.crashed = false;
                tab.error = None;
                ws.revision += 1;
            }
        }
        let engine = self.engine();
        let info = match step {
            BrowserHistoryStep::Back => engine.go_back(tab_id)?,
            BrowserHistoryStep::Forward => engine.go_forward(tab_id)?,
            BrowserHistoryStep::Reload { ignore_cache } => engine.reload(tab_id, ignore_cache)?,
        };
        self.apply_page_info(workspace_id, tab_id, info)
    }

    fn apply_page_info(
        &self,
        workspace_id: &str,
        tab_id: &str,
        info: EnginePageInfo,
    ) -> Result<BrowserCommandResult, BrowserEngineError> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return Err(BrowserEngineError::CommandFailed(format!("Browser tab {tab_id} not found.")));
        };
        tab.url = info.url.clone();
        tab.title = if info.title.trim().is_empty() { info.url.clone() } else { info.title };
        tab.can_go_back = info.can_go_back;
        tab.can_go_forward = info.can_go_forward;
        tab.loading = false;
        tab.error = None;
        ws.revision += 1;
        let state = self.build_state(&guard, workspace_id);
        drop(guard);
        self.commit_preview_consumer(workspace_id, tab_id, &info.url);
        Ok(BrowserCommandResult { state, tab_id: Some(tab_id.to_owned()), value: None })
    }

    /// Navigate an existing tab (`action: "navigate"`).
    pub fn navigate_tab(
        &self,
        workspace_id: &str,
        tab_id: &str,
        url: &str,
    ) -> Result<BrowserCommandResult, BrowserEngineError> {
        let url = crate::core_helpers::browser_url(url).map_err(BrowserEngineError::CommandFailed)?;
        let preview = self.begin_preview_navigation(workspace_id, Some(&url))?;
        self.note_navigation_start(workspace_id, tab_id);
        self.crash_recovery.navigation_started(tab_id, &url);
        let info = self.engine().navigate(tab_id, &url);
        let result = info.and_then(|info| self.apply_page_info(workspace_id, tab_id, info));
        // `finishPreviewNavigation`: the committed tab's own lease now keeps the origin.
        if let Some(preview) = preview {
            preview.release();
        }
        result
    }

    /// A navigation this service starts makes any pending approval for the page stale at once
    /// (`navigationSequence += 1` on `did-start-navigation`), before the engine reports it.
    fn note_navigation_start(&self, workspace_id: &str, tab_id: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ws) = guard.workspaces.get_mut(workspace_id) {
            ws.document_revisions.entry(tab_id.to_owned()).or_default().local_started += 1;
        }
    }

    /// A person's own input in the page takes control from agent work (`interruptForHumanInput`
    /// advancing `queue.epoch`): a browser approval asked before it no longer holds.
    fn note_human_input(&self, tab_id: &str) {
        self.action_queue(tab_id).interrupt_for_human_input();
    }

    /// `getApprovalTarget(workspaceId, tabId, presentationChatId)`: the page identity a browser
    /// action approval pins and re-checks right before the action runs. Read only from this
    /// service, never from model input.
    pub fn approval_target(
        &self,
        workspace_id: &str,
        tab_id: Option<&str>,
        presentation_chat_id: Option<&str>,
    ) -> Result<crate::policies::BrowserApprovalTarget, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.get(workspace_id);
        let selected = tab_id
            .map(str::to_owned)
            .or_else(|| ws.and_then(|w| w.active_tab_id.clone()))
            .ok_or_else(|| "Open a browser tab before reviewing this action.".to_owned())?;
        let (ws, tab) = ws
            .and_then(|w| w.tabs.iter().find(|t| t.id == selected).map(|t| (w, t)))
            .ok_or_else(|| format!("Browser tab {selected} not found."))?;
        if let (Some(chat), Some(owner)) = (presentation_chat_id, tab.presentation_chat_id.as_deref())
            && chat != owner
        {
            return Err("This browser tab belongs to another chat.".to_owned());
        }
        Ok(crate::policies::BrowserApprovalTarget {
            workspace_id: workspace_id.to_owned(),
            tab_id: selected.clone(),
            url: tab.url.clone(),
            document_revision: ws.document_revisions.get(&selected).copied().unwrap_or_default().render(),
            control_revision: self.action_queue(&selected).epoch(),
        })
    }

    /// Update mute state on a tab (`action: "mute"` — metadata update, never changes active/visible).
    pub fn set_muted(
        &self,
        workspace_id: &str,
        tab_id: &str,
        muted: bool,
    ) -> Result<BrowserCommandResult, BrowserEngineError> {
        drop(self.engine().set_page_state(tab_id, None, None, None, Some(muted)));
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return Err(BrowserEngineError::CommandFailed(format!("Browser tab {tab_id} not found.")));
        };
        tab.muted = muted;
        ws.revision += 1;
        let state = self.build_state(&guard, workspace_id);
        Ok(BrowserCommandResult { state, tab_id: Some(tab_id.to_owned()), value: None })
    }

    /// Create a named persistent browser profile (`action: "profile_create"`): at most 24
    /// custom profiles, named by `browserProfileName`, id `profile-<uuid>`.
    pub fn create_profile(&self, name: &str) -> Result<BrowserProfile, String> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.profiles.iter().filter(|p| p.id.starts_with("profile-")).count() >= 24 {
            return Err("The browser profile limit has been reached.".to_owned());
        }
        let name = crate::preferences::browser_profile_name(&serde_json::Value::String(name.to_owned()))?;
        let profile = BrowserProfile {
            id: format!("profile-{}", uuid::Uuid::new_v4()),
            name,
            kind: BrowserProfileKind::Persistent,
        };
        guard.profiles.push(profile.clone());
        self.save(&guard);
        Ok(profile)
    }

    /// Rename a custom profile (`action: "profile_rename"`).
    pub fn rename_profile(&self, profile_id: &str, name: &str) -> Result<(), String> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(profile) = guard.profiles.iter_mut().find(|p| p.id == profile_id) else {
            return Err("Browser profile not found.".to_owned());
        };
        if !profile.id.starts_with("profile-") {
            return Err("Built-in profiles cannot be renamed.".to_owned());
        }
        profile.name = crate::preferences::browser_profile_name(&serde_json::Value::String(name.to_owned()))?;
        self.save(&guard);
        Ok(())
    }

    /// Set workspace agent-access override (`action: "agent_access"`).
    pub fn set_agent_access(&self, workspace_id: &str, access: BrowserAgentAccessOverride) -> BrowserState {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        ws.agent_access_override = access;
        ws.revision += 1;
        self.save(&guard);
        let state = self.build_state(&guard, workspace_id);
        drop(guard);
        // NOTE O-browser12: `agent_access`: turning access off interrupts every page action on the
        // workspace's tabs (`tab.queue.interrupt()`), the person's own included.
        if !state.agent_access_allowed {
            // NOTE O-browser13: and the workspace's agent file acquisitions abort.
            self.cancel_file_acquisitions(workspace_id);
            for tab in &state.tabs {
                self.interrupt_tab_actions(&tab.id);
            }
        }
        state
    }

    /// Capture a snapshot of `tab_id`.
    pub fn snapshot_tab(
        &self,
        workspace_id: &str,
        tab_id: &str,
        include_image: bool,
    ) -> Result<BrowserSnapshot, BrowserEngineError> {
        let tab = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .workspaces
                .get(workspace_id)
                .and_then(|w| w.tabs.iter().find(|t| t.id == tab_id))
                .cloned()
                .ok_or_else(|| BrowserEngineError::CommandFailed(format!("Browser tab {tab_id} not found.")))?
        };
        let _lease = self.acquire_background_lease(tab_id, None);
        let snapshot = self.engine().snapshot(tab_id, &tab, include_image)?;
        // NOTE O-browser13: `browserRedactPreviewUrls`: the page's URL (and the accessibility
        // tree's copy of it) shows without its preview capability.
        Ok(serde_json::to_value(&snapshot)
            .ok()
            .map(|value| crate::core_helpers::browser_redact_preview_urls(&value))
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or(snapshot))
    }

    /// Remove a history URL entry (`action: "history_remove"`).
    pub fn remove_history(&self, workspace_id: &str, url: &str) -> BrowserState {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        ws.history.retain(|h| h.url != url);
        ws.revision += 1;
        self.build_state(&guard, workspace_id)
    }

    /// Update a tab's viewport (`action: "viewport"`).
    pub fn set_viewport(&self, workspace_id: &str, tab_id: &str, viewport: BrowserViewport) -> BrowserState {
        self.try_set_viewport(workspace_id, tab_id, viewport).unwrap_or_else(|_| self.get_state(workspace_id))
    }

    /// NOTE O-browser14: [`Self::set_viewport`] as the `viewport` command runs it: a fill
    /// measurement whose isolated evaluation fails (the page changed under it) rejects the command
    /// with that error (`applyEmulation` awaits `isolatedEvaluate`), the requested viewport kept.
    pub fn try_set_viewport(
        &self,
        workspace_id: &str,
        tab_id: &str,
        viewport: BrowserViewport,
    ) -> Result<BrowserState, String> {
        // NOTE O-browser12: `applyEmulation`: the pass token is taken before any engine round trip,
        // so a later pass or a float transition supersedes this measurement.
        let pass = self
            .fill_measurements
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(tab_id.to_owned())
            .or_default()
            .begin();
        let fill = viewport.mode == crate::types::BrowserViewportMode::Fill;
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
            if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.viewport = viewport.clone();
                ws.revision += 1;
            }
        }
        drop(self.engine().set_page_state(tab_id, Some(&viewport), None, None, None));
        // NOTE O-browser10: `fillMeasurements.store`: a fill viewport takes the page's measured CSS
        // size, read in the isolated world; an unusable reading keeps the requested size.
        if fill && self.engine().is_running() {
            let measured = self.try_measure_isolated_viewport(tab_id)?;
            let measurements = self.fill_measurements.lock().unwrap_or_else(|e| e.into_inner());
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
            if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id)
                && measurements.get(tab_id).is_some_and(|m| m.store(pass, &mut tab.viewport, &measured))
            {
                ws.revision += 1;
            }
        }
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Ok(self.build_state(&guard, workspace_id))
    }

    /// Update a tab's zoom factor (`action: "zoom"`).
    pub fn set_zoom(&self, workspace_id: &str, tab_id: &str, zoom: f64) -> BrowserState {
        drop(self.engine().set_page_state(tab_id, None, Some(zoom), None, None));
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.zoom = zoom;
            ws.revision += 1;
        }
        self.build_state(&guard, workspace_id)
    }

    /// Toggle element grab mode on a tab (`action: "grab"`).
    pub fn set_grabbing(&self, workspace_id: &str, tab_id: &str, enabled: bool) -> BrowserState {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.grabbing = Some(enabled);
            ws.revision += 1;
        }
        self.build_state(&guard, workspace_id)
    }

    /// Delete a custom profile (`action: "profile_delete"`): built-in profiles are refused, its
    /// tabs close, then its storage and cache are erased; only then is it forgotten (and the
    /// default profile falls back to `default`). A failed erase keeps the profile and returns the
    /// engine's message, which the panel shows.
    pub fn delete_profile(&self, workspace_id: &str, profile_id: &str) -> Result<BrowserState, String> {
        let tabs: Vec<(String, String)> = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(profile) = guard.profiles.iter().find(|p| p.id == profile_id) else {
                return Err("Browser profile not found.".to_owned());
            };
            if !profile.id.starts_with("profile-") {
                return Err("Built-in profiles cannot be deleted.".to_owned());
            }
            guard
                .workspaces
                .iter()
                .flat_map(|(ws, w)| {
                    w.tabs.iter().filter(|t| t.profile_id == profile_id).map(|t| (ws.clone(), t.id.clone()))
                })
                .collect()
        };
        for (ws, tab) in tabs {
            drop(self.close_tab(&ws, &tab));
        }
        self.engine().clear_profile_data(profile_id).map_err(|e| e.to_string())?;
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.profiles.retain(|p| p.id != profile_id);
        if guard.defaults.profile_id == profile_id {
            guard.defaults.profile_id = "default".to_owned();
        }
        for ws in guard.workspaces.values_mut() {
            ws.revision += 1;
        }
        self.save(&guard);
        Ok(self.build_state(&guard, workspace_id))
    }

    /// Stop loading an active tab (`action: "stop"`).
    pub fn stop_tab(&self, workspace_id: &str, tab_id: &str) -> Result<BrowserCommandResult, BrowserEngineError> {
        // NOTE O-browser10: `case "stop"`: no recovery overrides the person's stop, the pending
        // navigation is dropped, and a crashed page says how to recover.
        self.crash_recovery.cancel(tab_id, true);
        self.engine().stop_load(tab_id)?;
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
            if tab.crashed {
                tab.error = Some(crate::crash_recovery::BROWSER_CRASH_RELOAD.to_owned());
            }
            tab.loading = false;
            ws.revision += 1;
        }
        let state = self.build_state(&guard, workspace_id);
        Ok(BrowserCommandResult { state, tab_id: Some(tab_id.to_owned()), value: None })
    }

    /// Update forced appearance on a tab (`action: "appearance"`).
    pub fn set_appearance(
        &self,
        workspace_id: &str,
        tab_id: &str,
        appearance: BrowserAppearance,
    ) -> Result<BrowserCommandResult, BrowserEngineError> {
        drop(self.engine().set_page_state(tab_id, None, None, Some(appearance), None));
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return Err(BrowserEngineError::CommandFailed(format!("Browser tab {tab_id} not found.")));
        };
        tab.appearance = appearance;
        ws.revision += 1;
        let state = self.build_state(&guard, workspace_id);
        Ok(BrowserCommandResult { state, tab_id: Some(tab_id.to_owned()), value: None })
    }

    /// Toggle floating mode on a tab (`action: "float"`).
    pub fn set_floating(
        &self,
        workspace_id: &str,
        tab_id: &str,
        floating: bool,
    ) -> Result<BrowserCommandResult, BrowserEngineError> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        if !ws.tabs.iter().any(|t| t.id == tab_id) {
            return Err(BrowserEngineError::CommandFailed(format!("Browser tab {tab_id} not found.")));
        }
        for tab in &mut ws.tabs {
            if tab.id == tab_id {
                tab.floating = floating;
            } else if floating {
                tab.floating = false;
            }
        }
        ws.revision += 1;
        let state = self.build_state(&guard, workspace_id);
        drop(guard);
        // NOTE O-browser12: `floating(tab, enabled)`: `tab.fillMeasurements.invalidate()`.
        if let Some(measurements) = self.fill_measurements.lock().unwrap_or_else(|e| e.into_inner()).get_mut(tab_id) {
            measurements.invalidate();
        }
        Ok(BrowserCommandResult { state, tab_id: Some(tab_id.to_owned()), value: None })
    }

    /// NOTE O-browser9: `pictureInPicture(tab, enabled)`'s state half (`action:
    /// "picture_in_picture"`): `tab.state.pictureInPicture = enabled`. The always-on-top preview
    /// window and its frame feed belong to the desktop app (`aiden_desktop::browser_pip`), which
    /// also calls this with `false` when the person closes that window (`pip.once("closed")`).
    pub fn set_picture_in_picture(
        &self,
        workspace_id: &str,
        tab_id: &str,
        enabled: bool,
    ) -> Result<BrowserCommandResult, BrowserEngineError> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return Err(BrowserEngineError::CommandFailed(format!("Browser tab {tab_id} not found.")));
        };
        if tab.picture_in_picture != Some(enabled) {
            tab.picture_in_picture = Some(enabled);
            ws.revision += 1;
        }
        let state = self.build_state(&guard, workspace_id);
        Ok(BrowserCommandResult { state, tab_id: Some(tab_id.to_owned()), value: None })
    }

    /// Start or stop recording on a tab (`record_start` / `record_stop` at the default frame rate).
    pub fn set_recording(
        &self,
        workspace_id: &str,
        tab_id: &str,
        start: bool,
        _duration_ms: u64,
    ) -> Result<(BrowserCommandResult, Option<BrowserRecording>), BrowserEngineError> {
        self.set_recording_with_fps(workspace_id, tab_id, start, None)
    }

    /// `record_start` / `record_stop` (`startRecording(tab, input.fps ?? defaults.recordingFps)`).
    /// The engine encodes the tab's painted frames (an H.264 MP4 on macOS, WebM elsewhere) and the
    /// stop saves the video in `<userData>/browser/recordings`.
    pub fn set_recording_with_fps(
        &self,
        workspace_id: &str,
        tab_id: &str,
        start: bool,
        fps: Option<u32>,
    ) -> Result<(BrowserCommandResult, Option<BrowserRecording>), BrowserEngineError> {
        self.set_recording_with_signal(workspace_id, tab_id, start, fps, None)
    }

    /// [`Self::set_recording_with_fps`] with the start command's `signal`
    /// (`startRecording(tab, fps, signal)`): a start cancelled before or while the recorder starts
    /// rejects with the signal's reason and leaves the tab not recording, its scheduling released.
    pub fn set_recording_with_signal(
        &self,
        workspace_id: &str,
        tab_id: &str,
        start: bool,
        fps: Option<u32>,
        signal: Option<&crate::tools::BrowserAbortSignal>,
    ) -> Result<(BrowserCommandResult, Option<BrowserRecording>), BrowserEngineError> {
        let fps = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.workspaces.get(workspace_id).is_some_and(|ws| ws.tabs.iter().any(|t| t.id == tab_id)) {
                return Err(BrowserEngineError::CommandFailed(format!("Browser tab {tab_id} not found.")));
            }
            fps.unwrap_or(guard.defaults.recording_fps)
        };
        let recording = if start {
            let aborted = |signal: Option<&crate::tools::BrowserAbortSignal>| {
                signal.filter(|s| s.is_aborted()).map(|s| {
                    BrowserEngineError::CommandFailed(
                        s.reason().unwrap_or_else(|| "The operation was aborted.".to_owned()),
                    )
                })
            };
            if let Some(error) = aborted(signal) {
                return Err(error);
            }
            // A new recording supersedes an unclaimed automatic stop; its file stays on disk.
            crate::scheduling::lock(&self.auto_stopped).remove(tab_id);
            // "Recording outlives its start command; the recorder owns both leases."
            let lease = self.acquire_background_lease(tab_id, None);
            let engine = self.engine();
            engine.start_recording(tab_id, fps)?;
            if let Some(error) = aborted(signal) {
                // Cancelled while the recorder started: it is torn down and its lease released.
                drop(engine.stop_recording(tab_id));
                drop(lease);
                return Err(error);
            }
            if let Some(stale) =
                crate::scheduling::lock(&self.recording_leases).insert(tab_id.to_owned(), lease.into_release())
            {
                stale();
            }
            let deadline = self.recording_now() + self.recording_limit();
            crate::scheduling::lock(&self.recording_deadlines)
                .insert(tab_id.to_owned(), (workspace_id.to_owned(), deadline));
            None
        } else if let Some(saved) = crate::scheduling::lock(&self.auto_stopped).remove(tab_id) {
            // The next stop returns the video the limit saved, once.
            Some(saved.map_err(BrowserEngineError::CommandFailed)?)
        } else {
            self.stop_recording_now(workspace_id, tab_id)?
        };
        if start {
            self.set_tab_recording(workspace_id, tab_id, true);
        }
        let state = self.get_state(workspace_id);
        Ok((BrowserCommandResult { state, tab_id: Some(tab_id.to_owned()), value: None }, recording))
    }

    /// The recording capture limit (`automaticStopDelayMs`: five minutes).
    pub fn recording_limit(&self) -> std::time::Duration {
        *crate::scheduling::lock(&self.recording_limit)
    }

    /// Sets the capture limit for recordings started from now on.
    pub fn set_recording_limit(&self, limit: std::time::Duration) {
        *crate::scheduling::lock(&self.recording_limit) = limit;
    }

    /// Sets the clock the capture limit reads (tests pass an `aiden_core::FakeClock`).
    pub fn set_recording_clock(&self, clock: Arc<dyn aiden_core::Clock>) {
        *crate::scheduling::lock(&self.recording_clock) = clock;
    }

    fn recording_now(&self) -> std::time::Duration {
        let clock = Arc::clone(&crate::scheduling::lock(&self.recording_clock));
        aiden_core::Clock::monotonic(&*clock)
    }

    /// The `stopTimer` callbacks that are due: each recording past its capture limit stops on its
    /// own (`tab.autoStopped = this.stopRecording(tab)`), releasing its scheduling. Returns whether
    /// any stopped; the desktop calls it as it polls the engine.
    pub fn expire_recordings(&self) -> bool {
        let now = self.recording_now();
        let due: Vec<(String, String)> = {
            let mut deadlines = crate::scheduling::lock(&self.recording_deadlines);
            let due: Vec<(String, String)> = deadlines
                .iter()
                .filter(|(_, (_, deadline))| *deadline <= now)
                .map(|(tab, (ws, _))| (tab.clone(), ws.clone()))
                .collect();
            for (tab, _) in &due {
                deadlines.remove(tab);
            }
            due
        };
        for (tab_id, workspace_id) in &due {
            let stopped = self
                .stop_recording_now(workspace_id, tab_id)
                .and_then(|video| {
                    video.ok_or_else(|| {
                        BrowserEngineError::CommandFailed("This browser tab is not recording.".to_owned())
                    })
                })
                .map_err(|error| error.to_string());
            crate::scheduling::lock(&self.auto_stopped).insert(tab_id.clone(), stopped);
        }
        !due.is_empty()
    }

    /// How long until the next recording reaches its capture limit (zero when one is due).
    pub fn next_recording_deadline(&self) -> Option<std::time::Duration> {
        let now = self.recording_now();
        crate::scheduling::lock(&self.recording_deadlines)
            .values()
            .map(|(_, deadline)| deadline.saturating_sub(now))
            .min()
    }

    /// `stopRecording`: whatever happens, the tab is no longer recording and its leases end.
    fn stop_recording_now(
        &self,
        workspace_id: &str,
        tab_id: &str,
    ) -> Result<Option<BrowserRecording>, BrowserEngineError> {
        crate::scheduling::lock(&self.recording_deadlines).remove(tab_id);
        let stopped = self.engine().stop_recording(tab_id);
        if let Some(release) = crate::scheduling::lock(&self.recording_leases).remove(tab_id) {
            release();
        }
        self.set_tab_recording(workspace_id, tab_id, false);
        let stopped = stopped?;
        if stopped.bytes.len() < 16
            || !crate::recordings::browser_recording_bytes_match(&stopped.bytes, stopped.mime_type)
        {
            return Err(BrowserEngineError::CommandFailed(
                "The browser did not produce a video frame. Wait for the page to render and record again.".to_owned(),
            ));
        }
        let user_data = self
            .storage
            .as_deref()
            .and_then(Path::parent)
            .and_then(Path::parent)
            .ok_or_else(|| BrowserEngineError::CommandFailed("Browser recordings have no folder.".to_owned()))?;
        let id = format!("recording-{}", uuid::Uuid::new_v4());
        let stored = crate::recordings::save_browser_recording(user_data, &id, stopped.mime_type, &stopped.bytes)
            .map_err(BrowserEngineError::CommandFailed)?;
        Ok(Some(BrowserRecording {
            id,
            path: stored.path.to_string_lossy().into_owned(),
            mime_type: stored.mime_type.as_str().to_owned(),
            duration_ms: stopped.duration_ms,
            size_bytes: stored.size_bytes,
        }))
    }

    fn set_tab_recording(&self, workspace_id: &str, tab_id: &str, recording: bool) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ws) = guard.workspaces.get_mut(workspace_id)
            && let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id)
            && tab.recording != recording
        {
            tab.recording = recording;
            ws.revision += 1;
        }
    }

    /// Fold the engine's latest `tab_update` events (title, URL, loading, history, load error,
    /// crash) into the tabs of `workspace_id`, as `service.ts` does on its page listeners.
    /// Returns the new state when any tab changed.
    pub fn apply_engine_page_updates(&self, workspace_id: &str) -> Option<BrowserState> {
        let engine = self.engine();
        // NOTE O-browser14: an engine with ordered navigation events drives navigation, crash and
        // error state from them (`observe` in service.ts); its page updates then carry only what
        // `publish()` reads (URL, title, loading, history).
        let events = engine.reports_navigation_events();
        // NOTE Gate-rest2: a recording past its capture limit stops on its own.
        let expired = self.expire_recordings();
        let nav_changed = (events && self.apply_navigation_events(workspace_id)) | expired;
        let mut crashed = Vec::new();
        let mut committed = Vec::new();
        let changed = nav_changed | {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let ws = guard.workspaces.get_mut(workspace_id)?;
            let mut changed = false;
            for tab in &mut ws.tabs {
                // NOTE O-browser13: `page-favicon-updated` sets `tab.state.favicon`.
                if let Some(favicon) = engine.page_favicon(&tab.id)
                    && tab.favicon.as_deref() != Some(favicon.as_str())
                {
                    tab.favicon = Some(favicon);
                    changed = true;
                }
                let Some(update) = engine.latest_page_update(&tab.id) else {
                    continue;
                };
                // Each engine update is folded in once, so a later local navigation is not undone
                // by an older event.
                let seen = ws.applied_page_seq.entry(tab.id.clone()).or_insert(0);
                if update.seq <= *seen {
                    continue;
                }
                *seen = update.seq;
                let revision = ws.document_revisions.entry(tab.id.clone()).or_default();
                revision.engine_started = revision.engine_started.max(update.navigation_sequence);
                if events {
                    revision.engine_committed = revision.engine_committed.max(update.committed_navigation);
                    let url = if update.info.url.is_empty() { tab.url.clone() } else { update.info.url.clone() };
                    let title =
                        if update.info.title.is_empty() { tab.title.clone() } else { update.info.title.clone() };
                    // `publish()`: a crashed page stays not loading until its next start.
                    let loading = update.loading && !tab.crashed;
                    if tab.url != url
                        || tab.title != title
                        || tab.loading != loading
                        || tab.can_go_back != update.info.can_go_back
                        || tab.can_go_forward != update.info.can_go_forward
                    {
                        if tab.url != url {
                            committed.push((tab.id.clone(), url.clone()));
                        }
                        tab.url = url;
                        tab.title = title;
                        tab.loading = loading;
                        tab.can_go_back = update.info.can_go_back;
                        tab.can_go_forward = update.info.can_go_forward;
                        changed = true;
                    }
                    continue;
                }
                // NOTE O-browser8: `did-navigate` cancels a crash recovery and the pending URL.
                if update.committed_navigation > revision.engine_committed {
                    self.crash_recovery.committed(&tab.id);
                }
                revision.engine_committed = revision.engine_committed.max(update.committed_navigation);
                // NOTE O-browser10: every new `render-process-gone` counts, even on a page that
                // still shows the previous crash (it supersedes the scheduled recovery).
                let new_crash = update.crashed && update.crashes > revision.crashes_seen;
                revision.crashes_seen = revision.crashes_seen.max(update.crashes);
                let url = if update.info.url.is_empty() { tab.url.clone() } else { update.info.url.clone() };
                let title = if update.info.title.is_empty() { tab.title.clone() } else { update.info.title.clone() };
                if tab.url != url
                    || tab.title != title
                    || tab.loading != update.loading
                    || tab.can_go_back != update.info.can_go_back
                    || tab.can_go_forward != update.info.can_go_forward
                    || tab.error != update.error
                    || tab.crashed != update.crashed
                    || new_crash
                {
                    let crash = new_crash.then(|| self.crash_recovery.crashed(&tab.id));
                    if crash.is_some() {
                        crashed.push((tab.id.clone(), tab.recording));
                        // "A crash ends the preview": its frames die with the renderer.
                        if tab.picture_in_picture == Some(true) {
                            tab.picture_in_picture = Some(false);
                        }
                    }
                    if tab.url != url {
                        committed.push((tab.id.clone(), url.clone()));
                    }
                    tab.url = url;
                    tab.title = title;
                    tab.loading = update.loading;
                    tab.can_go_back = update.info.can_go_back;
                    tab.can_go_forward = update.info.can_go_forward;
                    tab.error = update.error;
                    tab.crashed = update.crashed;
                    // NOTE O-browser8: `render-process-gone`: `crashed = true`, `loading = false`,
                    // and the recovery line (or the reload-to-recover line after repeated crashes).
                    if let Some(outcome) = crash {
                        tab.loading = false;
                        tab.error = Some(outcome.error().to_owned());
                    } else if tab.crashed {
                        tab.loading = false;
                    }
                    changed = true;
                }
            }
            if changed {
                ws.revision += 1;
            }
            changed
        };
        // `did-navigate`: `browserFileService.commitConsumer(…, wc.getURL())`.
        for (tab_id, url) in committed {
            self.commit_preview_consumer(workspace_id, &tab_id, &url);
        }
        // `render-process-gone`: `tab.backgroundThrottling.reset()` retires every old owner.
        for (tab_id, recording) in crashed {
            self.retire_tab_scheduling(&tab_id, false);
            // "A crashed renderer cannot keep producing screencast frames": end the recording.
            if recording {
                drop(engine.stop_recording(&tab_id));
                self.set_tab_recording(workspace_id, &tab_id, false);
            }
        }
        changed.then(|| self.get_state(workspace_id))
    }

    /// NOTE O-browser14: fold each tab's ordered engine navigation events into its state, as
    /// `observe(tab)` and the session's `webRequest` listeners do in `service.ts`. Returns whether
    /// a tab of `workspace_id` changed. Safe to call at any time (a command calls it before it
    /// decides whether a failed navigation is still its own).
    pub fn apply_navigation_events(&self, workspace_id: &str) -> bool {
        let engine = self.engine();
        let tab_ids: Vec<String> = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .workspaces
                .get(workspace_id)
                .map(|w| w.tabs.iter().map(|t| t.id.clone()).collect())
                .unwrap_or_default()
        };
        let mut changed = false;
        for tab_id in tab_ids {
            for event in engine.take_navigation_events(&tab_id) {
                changed |= self.apply_navigation_event(workspace_id, &tab_id, &event);
            }
        }
        if changed {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ws) = guard.workspaces.get_mut(workspace_id) {
                ws.revision += 1;
            }
        }
        changed
    }

    fn with_tab_state<T>(&self, workspace_id: &str, tab_id: &str, f: impl FnOnce(&mut BrowserTab) -> T) -> Option<T> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.workspaces.get_mut(workspace_id)?.tabs.iter_mut().find(|t| t.id == tab_id).map(f)
    }

    /// `finishPreviewNavigation(tab)`.
    fn finish_preview_navigation(&self, tab_id: &str) {
        if let Some(preview) = self.preview_navigations.lock().unwrap_or_else(|e| e.into_inner()).remove(tab_id) {
            preview.release();
        }
    }

    /// NOTE Gate-rest2: the tab's load waiter hears `event` as `loadBrowserUrl`'s listeners do.
    fn feed_load_waiter(&self, tab_id: &str, event: &EngineNavEvent) {
        use crate::navigation_load::BrowserLoadEvent as E;
        let waiter = self.load_waiters.lock().unwrap_or_else(|e| e.into_inner()).get(tab_id).cloned();
        let Some(waiter) = waiter else { return };
        let load_event = match event.kind.as_str() {
            "start" => E::DidStartNavigation {
                url: event.url.clone().unwrap_or_default(),
                is_same_document: event.same_document,
                is_main_frame: true,
            },
            "commit" => E::DidNavigate,
            "in_page" => E::DidNavigateInPage,
            "fail" => E::DidFailLoad {
                error_code: event.code.unwrap_or(i64::from(crate::navigation_load::ERR_FAILED)) as i32,
                error_description: event
                    .name
                    .clone()
                    .or_else(|| (event.code == Some(-3)).then(|| "ERR_ABORTED".to_owned()))
                    .or_else(|| event.description.clone())
                    .unwrap_or_else(|| "ERR_FAILED".to_owned()),
                validated_url: event.url.clone().unwrap_or_default(),
                is_main_frame: true,
            },
            "finish" => E::DidFinishLoad,
            "stop" => E::DidStopLoading,
            _ => return,
        };
        waiter.lock().unwrap_or_else(|e| e.into_inner()).on_event(load_event);
    }

    fn apply_navigation_event(&self, workspace_id: &str, tab_id: &str, event: &EngineNavEvent) -> bool {
        self.feed_load_waiter(tab_id, event);
        match event.kind.as_str() {
            // NOTE Gate-rest2: a same-document start changes nothing `observe` tracks
            // (`isMainFrame && !inPlace`); `did-navigate-in-page` finishes the preview
            // navigation and counts as a committed navigation.
            "start" if event.same_document => false,
            "in_page" => {
                self.finish_preview_navigation(tab_id);
                self.navigation.committed_in_page(tab_id);
                false
            }
            "start" => {
                let url = event.url.clone().unwrap_or_default();
                if event.renderer {
                    self.navigation.renderer_started(tab_id);
                }
                // `if (tab.grab) void this.stopGrab(tab, "navigation")`: the host ends Grab on the
                // URL change it observes.
                self.crash_recovery.navigation_started(tab_id, &url);
                let epoch = self.action_queue(tab_id).epoch();
                self.navigation.started(tab_id, &url, event.crashed, epoch);
                // `beginPreviewNavigation(tab, url)`: an expired preview stops the navigation.
                match self.begin_preview_navigation(workspace_id, Some(&url)) {
                    Ok(next) => {
                        let previous = match next {
                            Some(next) => self
                                .preview_navigations
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(tab_id.to_owned(), next),
                            None => self.preview_navigations.lock().unwrap_or_else(|e| e.into_inner()).remove(tab_id),
                        };
                        if let Some(previous) = previous {
                            previous.release();
                        }
                        false
                    }
                    Err(error) => {
                        // `pendingNavigationUrl = undefined; wc.stop()`.
                        self.crash_recovery.clear_pending(tab_id);
                        drop(self.engine().stop_load(tab_id));
                        self.finish_preview_navigation(tab_id);
                        self.with_tab_state(workspace_id, tab_id, |tab| tab.error = Some(error.to_string())).is_some()
                    }
                }
            }
            "request" => {
                if let (Some(id), Some(url)) = (event.request_id, event.url.as_deref()) {
                    let pending = self.crash_recovery.pending_url(tab_id);
                    self.navigation.request_started(tab_id, id, url, pending.as_deref());
                }
                false
            }
            "response" | "request_error" => {
                // "These responses definitively retain the current document": 204/205 settle the
                // target before the loading-stop notification.
                let answered = event.kind == "response";
                if answered && !matches!(event.status, Some(204 | 205)) {
                    return false;
                }
                if let Some(id) = event.request_id
                    && self.navigation.request_finished(tab_id, id, answered, event.crashed, event.live)
                {
                    self.crash_recovery.clear_pending(tab_id);
                }
                false
            }
            "renderer" => {
                self.navigation.renderer_created(tab_id);
                false
            }
            "commit" => {
                self.navigation.committed(tab_id);
                self.crash_recovery.committed(tab_id);
                self.finish_preview_navigation(tab_id);
                self.with_tab_state(workspace_id, tab_id, |tab| {
                    let changed = tab.error.is_some() || tab.crashed;
                    tab.error = None;
                    tab.crashed = false;
                    changed
                })
                .unwrap_or(false)
            }
            "fail" => {
                if event.code == Some(-3) {
                    return false;
                }
                let description = event.description.clone().unwrap_or_default();
                self.with_tab_state(workspace_id, tab_id, |tab| {
                    tab.error = Some(description);
                    tab.loading = false;
                })
                .is_some()
            }
            "stop" => {
                self.finish_preview_navigation(tab_id);
                false
            }
            "gone" => {
                if !self.navigation.crash_is_current(tab_id, event.crashed) {
                    return false;
                }
                self.crash_recovery.cancel(tab_id, false);
                self.navigation.crashed(tab_id);
                self.action_queue(tab_id).interrupt();
                self.retire_tab_scheduling(tab_id, false);
                let outcome = self.crash_recovery.crashed(tab_id);
                let recording = self
                    .with_tab_state(workspace_id, tab_id, |tab| {
                        tab.crashed = true;
                        tab.loading = false;
                        tab.error = Some(outcome.error().to_owned());
                        // "A crash ends the preview": its frames die with the renderer.
                        if tab.picture_in_picture == Some(true) {
                            tab.picture_in_picture = Some(false);
                        }
                        tab.recording
                    })
                    .unwrap_or(false);
                // "A crashed renderer cannot keep producing screencast frames."
                if recording {
                    drop(self.engine().stop_recording(tab_id));
                    self.set_tab_recording(workspace_id, tab_id, false);
                }
                true
            }
            _ => false,
        }
    }

    /// NOTE O-browser14 (test seam): the next navigate command whose deadline is exactly `ms`
    /// waits for the returned hold's [`CommandDeadlineHold::expire`] instead of the clock.
    pub fn hold_command_deadline(&self, ms: u64) -> Arc<CommandDeadlineHold> {
        let hold = Arc::new(CommandDeadlineHold::default());
        *self.deadline_hold.lock().unwrap_or_else(|e| e.into_inner()) = Some((ms, Arc::clone(&hold)));
        hold
    }

    /// NOTE O-browser14: the `navigate` command (`case "navigate"` in service.ts), queued with the
    /// tab's other page actions under `options.source`: a person's command interrupts page actions
    /// first. It loads `url` and, unless `options.readiness` is [`NavigateReadiness::None`], waits
    /// for that page's own load within `options.timeout_ms` (15 s). A command that fails while the
    /// tab's current native navigation is still its own stops it (`wc.stop()`), so a recovery never
    /// retries it; one that a newer navigation replaced leaves that navigation alone.
    pub async fn navigate_command(
        self: &Arc<Self>,
        workspace_id: &str,
        tab_id: &str,
        url: &str,
        options: NavigateOptions,
    ) -> Result<BrowserCommandResult, String> {
        let NavigateOptions { source, readiness, timeout_ms, signal } = options;
        if !self.get_state(workspace_id).tabs.iter().any(|t| t.id == tab_id) {
            return Err(format!("Browser tab {tab_id} not found."));
        }
        let queue = self.action_queue(tab_id);
        if source == crate::core_helpers::BrowserActionSource::User {
            queue.interrupt();
        }
        let (service, ws, tab, url) = (Arc::clone(self), workspace_id.to_owned(), tab_id.to_owned(), url.to_owned());
        let run_queue = Arc::clone(&queue);
        let deadline_signal = signal.clone();
        queue
            .run(source, signal, |check, interrupted| async move {
                check()?;
                let url = crate::core_helpers::browser_url(&url)?;
                let events = service.engine().reports_navigation_events();
                let preview = service.begin_preview_navigation(&ws, Some(&url)).map_err(|e| e.to_string())?;
                if events {
                    if let Some(preview) = preview
                        && let Some(previous) = service
                            .preview_navigations
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(tab.clone(), preview)
                    {
                        previous.release();
                    }
                } else if let Some(preview) = preview {
                    // Without engine events the tab's committed lease takes over after the load.
                    service.preview_navigations.lock().unwrap_or_else(|e| e.into_inner()).insert(tab.clone(), preview);
                }
                service.note_navigation_start(&ws, &tab);
                if !events {
                    service.crash_recovery.navigation_started(&tab, &url);
                }
                let epoch = run_queue.epoch();
                let command = service.navigation.begin_command(&tab, &url, epoch);
                let wait = readiness == NavigateReadiness::Load;
                let timeout = timeout_ms.unwrap_or(15_000);
                // NOTE Gate-rest2: with engine events, `loadBrowserUrl(wc, url)` decides the
                // reply from the tab's own navigation events (this page's load, never a replaced
                // page's); the engine only starts the load. The events before the call are the
                // current page's and are folded in first.
                let waiter = if events && wait {
                    service.apply_navigation_events(&ws);
                    let replaced_loading = service.tab_loading(&ws, &tab);
                    let waiter = Arc::new(Mutex::new(crate::navigation_load::BrowserLoadTracker::new(
                        url.clone(),
                        replaced_loading,
                    )));
                    service
                        .load_waiters
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(tab.clone(), Arc::clone(&waiter));
                    Some(waiter)
                } else {
                    None
                };
                let (engine, nav_tab, nav_url) = (service.engine(), tab.clone(), url.clone());
                let engine_waits = wait && waiter.is_none();
                let (tx, rx) = tokio::sync::oneshot::channel();
                std::thread::spawn(move || {
                    drop(tx.send(engine.navigate_with(&nav_tab, &nav_url, engine_waits, Some(timeout))));
                });
                let load = async {
                    let reply = rx.await.map_err(|_| "Browser action failed.".to_owned())?;
                    let Some(waiter) = &waiter else { return reply.map_err(|e| e.to_string()) };
                    // Electron's own promise carries only the failures that precede any start.
                    let info = match reply {
                        Ok(info) => Some(info),
                        Err(error) => {
                            waiter
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .on_event(crate::navigation_load::BrowserLoadEvent::NativeReject(error.to_string()));
                            None
                        }
                    };
                    loop {
                        service.apply_navigation_events(&ws);
                        if !service.tab_exists(&ws, &tab) {
                            waiter
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .on_event(crate::navigation_load::BrowserLoadEvent::Destroyed);
                        }
                        let outcome = waiter.lock().unwrap_or_else(|e| e.into_inner()).outcome().cloned();
                        match outcome {
                            Some(Ok(())) => {
                                return info.ok_or_else(|| "Browser action failed.".to_owned());
                            }
                            Some(Err(error)) => return Err(error.message()),
                            None => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
                        }
                    }
                };
                let held = service
                    .deadline_hold
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take_if(|(ms, _)| wait && *ms == timeout)
                    .map(|(_, hold)| hold);
                let outcome = if wait {
                    let deadline = async {
                        match &held {
                            Some(hold) => hold.wait().await,
                            None => tokio::time::sleep(std::time::Duration::from_millis(timeout)).await,
                        }
                    };
                    let aborted = async {
                        match &deadline_signal {
                            Some(signal) => signal.aborted().await,
                            None => std::future::pending().await,
                        }
                    };
                    tokio::select! {
                        res = load => res,
                        () = deadline => Err("Browser action timed out.".to_owned()),
                        () = aborted => Err(crate::core_helpers::browser_abort(deadline_signal.as_ref())
                            .err()
                            .unwrap_or_else(|| "Browser action cancelled.".to_owned())),
                        () = interrupted.cancelled() => Err(crate::core_helpers::BROWSER_ACTION_INTERRUPTED.to_owned()),
                    }
                } else {
                    tokio::select! {
                        res = load => res,
                        () = interrupted.cancelled() => Err(crate::core_helpers::BROWSER_ACTION_INTERRUPTED.to_owned()),
                    }
                };
                let result = match outcome {
                    Ok(info) => {
                        if events {
                            service.apply_navigation_events(&ws);
                            Ok(BrowserCommandResult {
                                state: service.get_state(&ws),
                                tab_id: Some(tab.clone()),
                                value: None,
                            })
                        } else {
                            let applied = service.apply_page_info(&ws, &tab, info).map_err(|e| e.to_string());
                            service.finish_preview_navigation(&tab);
                            applied
                        }
                    }
                    Err(error) => {
                        // Fold in the native starts that arrived meanwhile before deciding.
                        if events {
                            service.apply_navigation_events(&ws);
                        }
                        if service.navigation.command_owns_navigation(&tab, command, run_queue.epoch()) {
                            service.crash_recovery.clear_pending(&tab);
                            drop(service.engine().stop_load(&tab));
                            service.finish_preview_navigation(&tab);
                        } else if !events {
                            service.finish_preview_navigation(&tab);
                        }
                        Err(error)
                    }
                };
                service.navigation.end_command(&tab, command);
                if let Some(waiter) = &waiter {
                    let mut waiters = service.load_waiters.lock().unwrap_or_else(|e| e.into_inner());
                    if waiters.get(&tab).is_some_and(|current| Arc::ptr_eq(current, waiter)) {
                        waiters.remove(&tab);
                    }
                }
                result
            })
            .await
    }

    /// NOTE Gate-rest2: `wc.isLoadingMainFrame()` as the service last saw it.
    fn tab_loading(&self, workspace_id: &str, tab_id: &str) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .workspaces
            .get(workspace_id)
            .and_then(|ws| ws.tabs.iter().find(|t| t.id == tab_id))
            .is_some_and(|t| t.loading)
    }

    /// NOTE Gate-rest2: the tab still exists (`!wc.isDestroyed()`).
    fn tab_exists(&self, workspace_id: &str, tab_id: &str) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.workspaces.get(workspace_id).is_some_and(|ws| ws.tabs.iter().any(|t| t.id == tab_id))
    }

    /// NOTE O-browser8: the `crashTimer` callbacks whose time has come: the tab stops showing the
    /// crash, then loads the navigation the crash interrupted (`recoveryUrl`) or reloads. Returns
    /// `workspace_id`'s new state when one of its tabs recovered.
    pub fn run_crash_recovery(&self, workspace_id: &str) -> Option<BrowserState> {
        let due = self.crash_recovery.take_due();
        if due.is_empty() {
            return None;
        }
        let mut touched = false;
        for recovery in due {
            let in_workspace = {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let mut found = None;
                for (ws_id, ws) in &mut guard.workspaces {
                    if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == recovery.tab_id) {
                        tab.crashed = false;
                        tab.error = None;
                        ws.revision += 1;
                        found = Some(ws_id.clone());
                        break;
                    }
                }
                found
            };
            let Some(ws_id) = in_workspace else { continue };
            touched |= ws_id == workspace_id;
            let engine = self.engine();
            // NOTE O-browser14: `void wc.loadURL(recoveryUrl)` / `wc.reload()` without waiting:
            // with engine events the native start and commit arrive as events.
            if engine.reports_navigation_events() {
                match recovery.url.as_deref() {
                    Some(url) => drop(engine.navigate_with(&recovery.tab_id, url, false, None)),
                    None => drop(engine.reload_with(&recovery.tab_id, false, false)),
                }
                continue;
            }
            let info = match recovery.url.as_deref() {
                Some(url) => {
                    self.note_navigation_start(&ws_id, &recovery.tab_id);
                    self.crash_recovery.navigation_started(&recovery.tab_id, url);
                    engine.navigate(&recovery.tab_id, url)
                }
                None => engine.reload(&recovery.tab_id, false),
            };
            if let Ok(info) = info {
                drop(self.apply_page_info(&ws_id, &recovery.tab_id, info));
            }
        }
        touched.then(|| self.apply_engine_page_updates(workspace_id).unwrap_or_else(|| self.get_state(workspace_id)))
    }

    /// NOTE O-browser10: the clock crash recovery reads (`Date.now()` and its timers); tests
    /// inject a fake one to drive the 300 ms / 1 s / 2 s timers and the 30 s window.
    pub fn set_crash_recovery_clock(&self, clock: Arc<dyn aiden_core::Clock>) {
        self.crash_recovery.set_clock(clock);
    }

    /// NOTE O-browser8: a crash recovery waits for its time (the host keeps ticking).
    pub fn crash_recovery_pending(&self) -> bool {
        self.crash_recovery.pending()
    }

    /// NOTE O-browser14: whether `tab_id` has a crash recovery scheduled (`tab.crashTimer`).
    pub fn crash_recovery_scheduled(&self, tab_id: &str) -> bool {
        self.crash_recovery.scheduled(tab_id)
    }

    /// Capture a PNG screenshot of `tab_id` (`action: "screenshot"`).
    pub fn capture_screenshot(&self, tab_id: &str) -> Result<BrowserImage, BrowserEngineError> {
        // `capture(tab)`: `const release = tab.backgroundThrottling.acquire(signal)` around it.
        let _lease = self.acquire_background_lease(tab_id, None);
        self.engine().screenshot(tab_id)
    }

    /// NOTE O-browser10: `capturePage(tab, false, bounds)`: a region of the page in CSS pixels.
    /// The viewport is read in Aiden's isolated world (`({width:innerWidth,height:innerHeight})`)
    /// so page-defined viewport globals cannot skew the crop; `browserCropBounds` maps the region
    /// onto the capture and refuses an unmeasurable viewport or a region outside it. The image is
    /// the crop at CSS-pixel size (Electron's `capturePage(bounds)`).
    pub fn capture_screenshot_region(
        &self,
        workspace_id: &str,
        tab_id: &str,
        bounds: BrowserBounds,
    ) -> Result<BrowserImage, BrowserEngineError> {
        use crate::core_helpers::{browser_bounded_number, browser_crop_bounds, browser_measured_viewport};
        let failed = BrowserEngineError::CommandFailed;
        // `boundedBounds(bounds)`.
        let round = |v: f64| (v + 0.5).floor();
        let region = BrowserBounds {
            x: round(browser_bounded_number(Some(bounds.x), -20_000.0, 20_000.0, "X").map_err(failed)?),
            y: round(browser_bounded_number(Some(bounds.y), -20_000.0, 20_000.0, "Y").map_err(failed)?),
            width: round(browser_bounded_number(Some(bounds.width), 1.0, 8_192.0, "Width").map_err(failed)?),
            height: round(browser_bounded_number(Some(bounds.height), 1.0, 8_192.0, "Height").map_err(failed)?),
        };
        let _lease = self.acquire_background_lease(tab_id, None);
        let measured = self.measure_isolated_viewport(tab_id);
        // Read the viewport and zoom after that read, as TS does after its await.
        let tab = self
            .get_state(workspace_id)
            .tabs
            .into_iter()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| failed(format!("Browser tab {tab_id} not found.")))?;
        let unmeasured =
            || failed("The browser viewport cannot be measured safely. Try resizing the browser.".to_owned());
        let viewport = browser_measured_viewport(&measured).ok_or_else(unmeasured)?;
        let image = self.engine().screenshot(tab_id)?;
        // The capture is in device pixels; the page's CSS size times zoom is its size in points.
        let page_points = if tab.viewport.mode == crate::types::BrowserViewportMode::Fill {
            f64::from(viewport.width) * tab.zoom
        } else {
            f64::from(tab.viewport.width)
        };
        if !page_points.is_finite() || page_points <= 0.0 {
            return Err(unmeasured());
        }
        let scale = (f64::from(image.width) / page_points).round().max(1.0);
        // NOTE O-browser12: `browserPageCaptureBounds(tab.view.getBounds(), viewport)`: the page
        // inside its slot, excluding responsive letterboxing.
        let page = crate::core_helpers::browser_page_capture_bounds(
            (f64::from(image.width) / scale).floor(),
            (f64::from(image.height) / scale).floor(),
            &tab.viewport,
        );
        let (page_width, page_height) = (page.width, page.height);
        let crop = browser_crop_bounds(region, page_width, page_height, tab.viewport.mode, tab.zoom, &measured)
            .map_err(failed)?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(image.data.as_bytes())
            .map_err(|e| BrowserEngineError::Protocol(e.to_string()))?;
        let decoded = image::load_from_memory(&bytes).map_err(|e| BrowserEngineError::Protocol(e.to_string()))?;
        let px = |v: f64| (v * scale) as u32;
        let cropped = decoded.crop_imm(px(crop.x), px(crop.y), px(crop.width), px(crop.height));
        let (width, height) = (crop.width as u32, crop.height as u32);
        let sized = if cropped.width() == width && cropped.height() == height {
            cropped
        } else {
            cropped.resize_exact(width, height, image::imageops::FilterType::Triangle)
        };
        let mut png = std::io::Cursor::new(Vec::new());
        sized.write_to(&mut png, image::ImageFormat::Png).map_err(|e| BrowserEngineError::Protocol(e.to_string()))?;
        Ok(BrowserImage {
            data: base64::engine::general_purpose::STANDARD.encode(png.into_inner()),
            mime_type: "image/png".to_owned(),
            width,
            height,
        })
    }

    /// NOTE O-browser10: `this.evaluate(tab, "({width:innerWidth,height:innerHeight})", …, true)`:
    /// the page's CSS viewport read in Aiden's isolated world; `null` when the read fails.
    /// NOTE O-browser14: the isolated `({width:innerWidth,height:innerHeight})` read, its failure
    /// (the "page changed before isolated evaluation" refusal included) as the error.
    fn try_measure_isolated_viewport(&self, tab_id: &str) -> Result<serde_json::Value, String> {
        let value = self
            .engine()
            .interact(
                tab_id,
                "evaluate",
                serde_json::json!({
                    "expression": "({width:innerWidth,height:innerHeight})",
                    "world": crate::page_actions::BROWSER_ISOLATED_WORLD,
                }),
            )
            .map_err(|e| e.to_string())?;
        Ok(value.get("value").cloned().unwrap_or(serde_json::Value::Null))
    }

    fn measure_isolated_viewport(&self, tab_id: &str) -> serde_json::Value {
        self.engine()
            .interact(
                tab_id,
                "evaluate",
                serde_json::json!({
                    "expression": "({width:innerWidth,height:innerHeight})",
                    "world": crate::page_actions::BROWSER_ISOLATED_WORLD,
                }),
            )
            .ok()
            .and_then(|v| v.get("value").cloned())
            .unwrap_or(serde_json::Value::Null)
    }

    /// Resize the engine surface for `tab_id`.
    pub fn resize_tab(&self, tab_id: &str, width: f32, height: f32, scale: f32) -> Result<(), BrowserEngineError> {
        self.engine().resize(tab_id, width, height, scale)
    }

    /// Forward mouse input to `tab_id`.
    #[allow(clippy::too_many_arguments)]
    pub fn send_mouse(
        &self,
        tab_id: &str,
        kind: &str,
        x: f32,
        y: f32,
        button: &str,
        modifiers: u32,
        click_count: i32,
    ) -> Result<(), BrowserEngineError> {
        if kind != "move" {
            self.note_human_input(tab_id);
        }
        self.engine().send_mouse(tab_id, kind, x, y, button, modifiers, click_count)
    }

    /// Forward wheel scroll input to `tab_id`.
    pub fn send_wheel(
        &self,
        tab_id: &str,
        x: f32,
        y: f32,
        delta_x: i32,
        delta_y: i32,
        modifiers: u32,
    ) -> Result<(), BrowserEngineError> {
        self.note_human_input(tab_id);
        self.engine().send_wheel(tab_id, x, y, delta_x, delta_y, modifiers)
    }

    /// Forward keyboard input to `tab_id`.
    pub fn send_key(
        &self,
        tab_id: &str,
        kind: &str,
        key: &str,
        text: Option<&str>,
        modifiers: u32,
    ) -> Result<(), BrowserEngineError> {
        self.note_human_input(tab_id);
        self.engine().send_key(tab_id, kind, key, text, modifiers)
    }

    /// Find text on `tab_id`.
    pub fn find_in_tab(
        &self,
        tab_id: &str,
        text: &str,
        forward: bool,
        match_case: bool,
        find_next: bool,
    ) -> Result<(), BrowserEngineError> {
        self.engine().find(tab_id, text, forward, match_case, find_next)
    }

    /// Stop find-in-page on `tab_id`.
    pub fn stop_find_in_tab(&self, tab_id: &str, clear_selection: bool) -> Result<(), BrowserEngineError> {
        self.engine().stop_find(tab_id, clear_selection)
    }

    /// Latest rendered BGRA frame for `tab_id`, if any.
    pub fn latest_frame(&self, tab_id: &str) -> Option<EngineFrame> {
        self.engine().latest_frame(tab_id)
    }

    /// The tab's newest frame only when it is not `last_frame_id` (no copy of a frame already drawn).
    pub fn latest_frame_if_changed(&self, tab_id: &str, last_frame_id: Option<u64>) -> Option<EngineFrame> {
        self.engine().latest_frame_if_changed(tab_id, last_frame_id)
    }

    /// Update detected local servers for `workspace_id`.
    pub fn set_servers(&self, workspace_id: &str, servers: Vec<BrowserServer>) -> BrowserState {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        ws.servers = servers;
        ws.revision += 1;
        self.build_state(&guard, workspace_id)
    }

    /// Check browser permission policy for a page permission request (`canGrantBrowserPermission`).
    pub fn check_permission(
        &self,
        kind: BrowserPermissionKind<'_>,
        permission: &str,
        guest_url: Option<&str>,
        is_main_frame: bool,
        requesting_url: Option<&str>,
    ) -> bool {
        can_grant_browser_permission(kind, permission, guest_url, is_main_frame, requesting_url)
    }

    /// Normalize and validate a sign-in origin for Bot sign-in handoff cards (`normalizeSignInOrigin`).
    pub fn normalize_sign_in_site(&self, site: &str) -> Result<String, String> {
        normalize_sign_in_origin(site)
    }

    /// Hold or release a tab for the person (`heldForPerson`, e.g. sign-in or handoff).
    pub fn set_tab_held_for_person(
        &self,
        workspace_id: &str,
        tab_id: &str,
        held: Option<BrowserHeldForPerson>,
    ) -> BrowserState {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.held_for_person = held;
            ws.revision += 1;
        }
        self.build_state(&guard, workspace_id)
    }

    /// Check whether `tab_id` is currently held for the person.
    pub fn is_tab_held_for_person(&self, workspace_id: &str, tab_id: &str) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .workspaces
            .get(workspace_id)
            .and_then(|w| w.tabs.iter().find(|t| t.id == tab_id))
            .is_some_and(|t| t.held_for_person.is_some())
    }

    /// Find an existing tab in `workspace_id` that matches `url` for `initiating_chat_id`
    /// (`findReusableBrowserTab`).
    pub fn find_reusable_tab(&self, workspace_id: &str, url: &str, initiating_chat_id: Option<&str>) -> Option<String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.get(workspace_id)?;
        // NOTE O-browser13: TS matches `state.tabs` (display URLs) against the link.
        let display = |value: &str| crate::core_helpers::browser_display_url(value);
        find_reusable_browser_tab(&ws.tabs, url, initiating_chat_id, |a, b| same_browser_page(&display(a), &display(b)))
            .map(|t| t.id.clone())
    }

    /// Select a tab using full `chat_presentation` activation planning (preserving foreground when
    /// another chat owns the visible tab, transferring floating state when allowed, and recording
    /// per-chat selection).
    pub fn activate_tab_with_plan(
        &self,
        workspace_id: &str,
        tab_id: &str,
        initiating_chat_id: Option<&str>,
        preserve_foreground: bool,
        intent: Option<i64>,
    ) -> Result<BrowserCommandResult, BrowserEngineError> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        let target_chat = ws
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| BrowserEngineError::CommandFailed(format!("Browser tab {tab_id} not found.")))?
            .presentation_chat_id
            .clone();
        if let Some(next_intent) =
            advance_browser_presentation_intent(ws.foreground_intent.as_ref(), intent, initiating_chat_id)
        {
            ws.foreground_intent = Some(next_intent);
        }
        let prev_tab = ws.active_tab_id.as_deref().and_then(|aid| ws.tabs.iter().find(|t| t.id == aid)).cloned();
        let prev_desc = prev_tab.as_ref().map(|p| ActivationPrevious {
            id: &p.id,
            visible: p.visible == Some(true),
            floating: p.floating,
            presentation_chat_id: p.presentation_chat_id.as_deref(),
            presented_by_chat_id: ws
                .selected_tab_by_chat
                .iter()
                .find_map(|(cid, tid)| (tid == &p.id).then_some(cid.as_str())),
        });
        let plan = plan_browser_tab_activation(&TabActivationParams {
            target: ActivationTarget { id: tab_id, presentation_chat_id: target_chat.as_deref() },
            previous: prev_desc,
            initiating_chat_id,
            explicit_initiator: initiating_chat_id.is_some(),
            foreground_intent: ws.foreground_intent.as_ref(),
            preserve_foreground,
        });
        if let Some(rem) = plan.remember_chat_selection {
            ws.selected_tab_by_chat.insert(rem.chat_id, rem.tab_id);
        }
        if !plan.preserve_foreground {
            if plan.hide_previous
                && let Some(prev_id) = prev_tab.as_ref().map(|p| p.id.as_str())
                && let Some(pt) = ws.tabs.iter_mut().find(|t| t.id == prev_id)
            {
                pt.visible = Some(false);
            }
            if plan.transfer_floating {
                for t in &mut ws.tabs {
                    t.floating = t.id == tab_id;
                }
            }
            ws.active_tab_id = Some(tab_id.to_owned());
        }
        ws.revision += 1;
        let state = self.build_state(&guard, workspace_id);
        Ok(BrowserCommandResult { state, tab_id: Some(tab_id.to_owned()), value: None })
    }

    /// NOTE O-browser13: the person's `presentation_intent` command (service.ts): BrowserPanel
    /// records a fresh monotonic intent for its chat each time it shows a chat, so a restore
    /// dispatched for an earlier chat can no longer be admitted (`canAdmitRestoreSelection`).
    pub fn record_presentation_intent(&self, workspace_id: &str, intent: i64, chat_id: Option<&str>) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ws) = guard.workspaces.get_mut(workspace_id) else { return };
        if let Some(next) = advance_browser_presentation_intent(ws.foreground_intent.as_ref(), Some(intent), chat_id) {
            ws.foreground_intent = Some(next);
        }
    }

    /// Admit a restore-selection request using `can_admit_restore_selection` (`chat-presentation.ts`).
    pub fn restore_chat_selection(
        &self,
        workspace_id: &str,
        tab_id: &str,
        previous_tab_id: Option<&str>,
        context_chat_id: Option<&str>,
        intent: Option<i64>,
    ) -> BrowserState {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        let target_chat = ws.tabs.iter().find(|t| t.id == tab_id).and_then(|t| t.presentation_chat_id.as_deref());
        let admitted = can_admit_restore_selection(&RestoreSelectionCheck {
            active_tab_id: ws.active_tab_id.as_deref(),
            previous_tab_id,
            target_presentation_chat_id: target_chat,
            context_presentation_chat_id: context_chat_id,
            intent,
            current_intent: ws.foreground_intent.as_ref(),
        });
        if admitted {
            // NOTE O-browser13: an admitted restore carries its intent forward (service.ts
            // `restore_selection`: `if (command.intent !== undefined) advanceBrowserPresentationIntent`).
            if intent.is_some()
                && let Some(next) =
                    advance_browser_presentation_intent(ws.foreground_intent.as_ref(), intent, context_chat_id)
            {
                ws.foreground_intent = Some(next);
            }
            ws.active_tab_id = Some(tab_id.to_owned());
            if let Some(cid) = context_chat_id {
                ws.selected_tab_by_chat.insert(cid.to_owned(), tab_id.to_owned());
            }
            ws.revision += 1;
        }
        self.build_state(&guard, workspace_id)
    }

    /// Prune closed tab from remembered per-chat selection via `prune_remembered_browser_tab`.
    pub fn prune_closed_tab_selection(&self, workspace_id: &str, closed_tab_id: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        ws.selected_tab_by_chat =
            prune_remembered_browser_tab(Some(&ws.selected_tab_by_chat), closed_tab_id).unwrap_or_default();
    }
}

/// `HELD_FIELD_SCAN_MS`: how often a held tab's fields are read again.
const HELD_FIELD_SCAN: std::time::Duration = std::time::Duration::from_millis(500);
/// How soon a newly opened page in a held tab is noticed.
const HELD_FIELD_POLL: std::time::Duration = std::time::Duration::from_millis(50);

fn boundary_engine_error(error: BrowserEngineError) -> String {
    match error {
        BrowserEngineError::CommandFailed(message) => message,
        other => other.to_string(),
    }
}

struct ServiceBoundaryPort<'a> {
    service: &'a BrowserService,
    workspace_id: &'a str,
    tab_id: &'a str,
    engine: Arc<dyn BrowserEngine>,
    cdp: crate::bot_boundary::EngineCdpPort,
    remembered: HashSet<i64>,
}

#[async_trait::async_trait]
impl CredentialBoundaryPort for ServiceBoundaryPort<'_> {
    fn cdp(&self) -> &dyn crate::credential_fields::CdpPort {
        &self.cdp
    }

    fn remembered(&self) -> HashSet<i64> {
        self.remembered.clone()
    }

    async fn viewport(&self) -> Result<BoundaryViewport, String> {
        let reply = self
            .engine
            .interact(
                self.tab_id,
                "evaluate",
                serde_json::json!({
                    "expression": "({width: innerWidth, height: innerHeight, scale: globalThis.visualViewport ? visualViewport.scale : 1, scrollX, scrollY})",
                    "world": crate::page_actions::BROWSER_ISOLATED_WORLD,
                }),
            )
            .map_err(boundary_engine_error)?;
        let value = reply.get("value").cloned().unwrap_or(serde_json::Value::Null);
        let number = |key: &str| value.get(key).and_then(serde_json::Value::as_f64).filter(|n| n.is_finite());
        Ok(BoundaryViewport {
            width: number("width").ok_or_else(|| "The page viewport could not be read.".to_owned())?,
            height: number("height").ok_or_else(|| "The page viewport could not be read.".to_owned())?,
            scale: number("scale").ok_or_else(|| "The page viewport could not be read.".to_owned())?,
            scroll_x: number("scrollX").ok_or_else(|| "The page viewport could not be read.".to_owned())?,
            scroll_y: number("scrollY").ok_or_else(|| "The page viewport could not be read.".to_owned())?,
        })
    }

    fn document_revision(&self) -> String {
        self.service.document_revision_for(self.workspace_id, self.tab_id)
    }

    async fn capture(&self) -> Result<BrowserImage, String> {
        self.engine.screenshot(self.tab_id).map_err(boundary_engine_error)
    }

    fn decode(&self, image: &BrowserImage) -> Result<RawBitmap, String> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(image.data.as_bytes())
            .map_err(|error| error.to_string())?;
        let decoded = image::load_from_memory(&bytes).map_err(|error| error.to_string())?.to_rgba8();
        Ok(RawBitmap { width: decoded.width(), height: decoded.height(), data: decoded.into_raw() })
    }

    fn encode(&self, bitmap: &RawBitmap) -> BrowserImage {
        let empty = || BrowserImage {
            data: String::new(),
            mime_type: "image/png".to_owned(),
            width: bitmap.width,
            height: bitmap.height,
        };
        let Some(buffer) = image::RgbaImage::from_raw(bitmap.width, bitmap.height, bitmap.data.clone()) else {
            return empty();
        };
        let mut png = std::io::Cursor::new(Vec::new());
        if image::DynamicImage::ImageRgba8(buffer).write_to(&mut png, image::ImageFormat::Png).is_err() {
            return empty();
        }
        BrowserImage {
            data: base64::engine::general_purpose::STANDARD.encode(png.into_inner()),
            mime_type: "image/png".to_owned(),
            width: bitmap.width,
            height: bitmap.height,
        }
    }
}

/// `process.platform` for the identity helpers (`"darwin"`, `"win32"` or `"linux"`).
/// NOTE O-browser12: the guest identity the engine gives every page (`browserGuestUserAgent` over
/// the engine's own Chromium user agent, `browserGuestBrands`, and the `sec-ch-ua-platform` /
/// `sec-ch-ua-mobile` values `applyBrowserGuestIdentityHeaders` sends). CEF's own user agent is
/// Chromium's reduced one (`Chrome/<major>.0.0.0` on the fixed reduced platform token); Electron's
/// also carries its own product tokens, which `browserGuestUserAgent` drops.
pub fn guest_identity(chromium_major: u64, platform: &str) -> serde_json::Value {
    let reduced_platform = match platform {
        "darwin" => "Macintosh; Intel Mac OS X 10_15_7",
        "win32" => "Windows NT 10.0; Win64; x64",
        _ => "X11; Linux x86_64",
    };
    let raw = format!(
        "Mozilla/5.0 ({reduced_platform}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{chromium_major}.0.0.0 Safari/537.36"
    );
    let user_agent = crate::core_helpers::browser_guest_user_agent(&raw);
    let brands: Vec<serde_json::Value> = crate::core_helpers::browser_guest_brands(&user_agent)
        .into_iter()
        .map(|b| serde_json::json!({ "brand": b.brand, "version": b.version }))
        .collect();
    // The hint values a secure guest request carries (any trustworthy URL other than sign-in).
    let hints = crate::core_helpers::apply_browser_guest_identity_headers(
        &std::collections::BTreeMap::new(),
        &user_agent,
        "https://localhost/",
        platform,
        0,
    );
    let hint = |name: &str| hints.get(name).map(|v| v.trim_matches('"').to_owned()).unwrap_or_default();
    serde_json::json!({
        "userAgent": user_agent,
        "brands": brands,
        "platform": hint("sec-ch-ua-platform"),
        "mobile": hint("sec-ch-ua-mobile") == "?1",
    })
}

fn node_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(windows) {
        "win32"
    } else {
        "linux"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link_routing::BrowserLinkOpening;
    use crate::types::BrowserAgentAccess;

    /// An engine whose pages commit whatever the history step names, so the service's tab
    /// bookkeeping can be checked without a renderer.
    struct ScriptedEngine;

    fn page(url: &str, back: bool, forward: bool) -> EnginePageInfo {
        EnginePageInfo { url: url.to_owned(), title: String::new(), can_go_back: back, can_go_forward: forward }
    }

    impl BrowserEngine for ScriptedEngine {
        fn is_running(&self) -> bool {
            true
        }
        fn create_page(
            &self,
            _action: UserAction,
            _workspace_id: &str,
            _tab_id: &str,
            _profile_id: &str,
            url: Option<&str>,
        ) -> Result<EnginePageInfo, BrowserEngineError> {
            Ok(page(url.unwrap_or("about:blank"), false, false))
        }
        fn navigate(&self, _tab_id: &str, url: &str) -> Result<EnginePageInfo, BrowserEngineError> {
            Ok(page(url, true, false))
        }
        fn reload(&self, _tab_id: &str, ignore_cache: bool) -> Result<EnginePageInfo, BrowserEngineError> {
            Ok(page(if ignore_cache { "http://127.0.0.1/hard" } else { "http://127.0.0.1/soft" }, true, false))
        }
        fn go_back(&self, _tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
            Ok(page("http://127.0.0.1/a", false, true))
        }
        fn go_forward(&self, _tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
            Err(BrowserEngineError::CommandFailed("no forward entry".to_owned()))
        }
        fn close_page(&self, _tab_id: &str) -> Result<(), BrowserEngineError> {
            Ok(())
        }
        fn snapshot(
            &self,
            _tab_id: &str,
            _tab: &BrowserTab,
            _include_image: bool,
        ) -> Result<BrowserSnapshot, BrowserEngineError> {
            Err(BrowserEngineError::CommandFailed("unused".to_owned()))
        }
        fn interact(
            &self,
            _tab_id: &str,
            _action: &str,
            _params: serde_json::Value,
        ) -> Result<serde_json::Value, BrowserEngineError> {
            Ok(serde_json::Value::Null)
        }
    }

    #[test]
    fn a_relative_engine_path_is_spawned_absolute_so_cef_finds_its_framework() {
        // `Cargo.toml` exists relative to the crate dir that `cargo test` runs from.
        let relative = PathBuf::from("Cargo.toml");
        assert!(relative.is_file());
        let engine = SidecarBrowserEngine::with_binary(relative);
        let path = engine.binary_path().expect("path");
        assert!(path.is_absolute(), "{}", path.display());
        assert!(path.ends_with("Cargo.toml"));
    }

    #[test]
    fn preferences_persist_in_state_json_and_reload_on_the_next_launch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("browser").join("state.json");
        let service = BrowserService::with_storage(Arc::new(ScriptedEngine), path.clone());
        assert_eq!(service.defaults().link_opening, BrowserLinkOpening::Ask);
        service.update_defaults(|d| {
            d.link_opening = BrowserLinkOpening::External;
            d.agent_access = BrowserAgentAccess::Off;
        });
        let profile = service.create_profile("Work").unwrap();
        service.set_agent_access("ws-1", BrowserAgentAccessOverride::Allow);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }

        let reopened = BrowserService::with_storage(Arc::new(ScriptedEngine), path.clone());
        assert_eq!(reopened.defaults().link_opening, BrowserLinkOpening::External);
        assert_eq!(reopened.defaults().agent_access, BrowserAgentAccess::Off);
        let state = reopened.get_state("ws-1");
        assert!(state.profiles.iter().any(|p| p.id == profile.id && p.name == "Work"));
        assert_eq!(state.agent_access_override, BrowserAgentAccessOverride::Allow);
        assert!(state.agent_access_allowed);
        // A new custom profile after a relaunch never reuses a saved id.
        assert_ne!(reopened.create_profile("Home").unwrap().id, profile.id);

        std::fs::write(&path, "{not json").unwrap();
        let corrupt = BrowserService::with_storage(Arc::new(ScriptedEngine), path);
        assert_eq!(corrupt.defaults(), BrowserDefaults::default());
    }

    #[test]
    fn back_forward_and_reload_commit_the_engine_page_or_surface_its_error() {
        let service = BrowserService::new(Arc::new(ScriptedEngine));
        let created =
            service.create_tab(UserAction::explicit(), "ws", Some("http://127.0.0.1/b"), None, None, true).unwrap();
        let tab_id = created.tab_id.unwrap();
        let back = service.history_tab("ws", &tab_id, BrowserHistoryStep::Back).unwrap();
        let tab = back.state.tabs.iter().find(|t| t.id == tab_id).unwrap();
        assert_eq!((tab.url.as_str(), tab.can_go_back, tab.can_go_forward), ("http://127.0.0.1/a", false, true));
        let hard = service.history_tab("ws", &tab_id, BrowserHistoryStep::Reload { ignore_cache: true }).unwrap();
        assert_eq!(hard.state.tabs[0].url, "http://127.0.0.1/hard");
        assert!(hard.state.revision > back.state.revision);
        let err = service.history_tab("ws", &tab_id, BrowserHistoryStep::Forward).unwrap_err();
        assert_eq!(err, BrowserEngineError::CommandFailed("no forward entry".to_owned()));
        assert_eq!(service.get_state("ws").tabs[0].url, "http://127.0.0.1/hard");
    }

    #[test]
    fn a_sidecar_with_no_binary_reports_unavailable_without_starting() {
        let engine = SidecarBrowserEngine {
            binary_path: None,
            next_id: AtomicU64::new(1),
            process: Mutex::new(None),
            frames: Arc::new(Mutex::new(HashMap::new())),
            find_states: Arc::new(Mutex::new(HashMap::new())),
            page_updates: Arc::new(Mutex::new(HashMap::new())),
            favicons: Arc::new(Mutex::new(HashMap::new())),
            popups: Arc::new(Mutex::new(Vec::new())),
            guest_events: Arc::new(Mutex::new(HashMap::new())),
            design_handler: Arc::default(),
            nav_events: Arc::new(Mutex::new(HashMap::new())),
            profile_dir: None,
            ephemeral: false,
            engine_args: Vec::new(),
            preview_grants: Mutex::new(None),
            rpc_timeout: RPC_TIMEOUT,
            generation: AtomicU64::new(0),
            os_keychain: false,
        };
        assert!(matches!(engine.availability(), Err(BrowserEngineError::SidecarUnavailable(_))));
        assert!(!engine.is_running());
        let service = BrowserService::new(Arc::new(engine));
        let err = service.create_tab(UserAction::explicit(), "ws", Some("https://example.com"), None, None, true);
        assert!(matches!(err, Err(BrowserEngineError::SidecarUnavailable(_))));
        assert!(service.get_state("ws").tabs.is_empty(), "no tab is invented when the engine cannot start");
    }
}
