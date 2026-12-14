//! `renderer/shared/browser.ts`: shared browser state, tab, profile, viewport, snapshot,
//! command, and recording types.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub use crate::link_routing::BrowserLinkOpening;

/// `BrowserAppearance`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserAppearance {
    /// Follow the OS / app appearance.
    #[default]
    System,
    /// Force light color scheme.
    Light,
    /// Force dark color scheme.
    Dark,
}

/// One device preset in [`BROWSER_VIEWPORT_PRESETS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserViewportPreset {
    /// Stable preset id.
    pub id: &'static str,
    /// Display name.
    pub name: &'static str,
    /// CSS pixel width.
    pub width: u32,
    /// CSS pixel height.
    pub height: u32,
}

/// `BROWSER_VIEWPORT_PRESETS` (17 Chromium device presets).
pub const BROWSER_VIEWPORT_PRESETS: [BrowserViewportPreset; 17] = [
    BrowserViewportPreset { id: "iphone-se", name: "iPhone SE", width: 375, height: 667 },
    BrowserViewportPreset { id: "iphone-xr", name: "iPhone XR", width: 414, height: 896 },
    BrowserViewportPreset { id: "iphone-12-pro", name: "iPhone 12 Pro", width: 390, height: 844 },
    BrowserViewportPreset { id: "iphone-14-pro-max", name: "iPhone 14 Pro Max", width: 430, height: 932 },
    BrowserViewportPreset { id: "pixel-7", name: "Pixel 7", width: 412, height: 915 },
    BrowserViewportPreset { id: "samsung-galaxy-s8-plus", name: "Samsung Galaxy S8+", width: 360, height: 740 },
    BrowserViewportPreset { id: "samsung-galaxy-s20-ultra", name: "Samsung Galaxy S20 Ultra", width: 412, height: 915 },
    BrowserViewportPreset { id: "ipad-mini", name: "iPad Mini", width: 768, height: 1024 },
    BrowserViewportPreset { id: "ipad-air", name: "iPad Air", width: 820, height: 1180 },
    BrowserViewportPreset { id: "ipad-pro", name: "iPad Pro", width: 1024, height: 1366 },
    BrowserViewportPreset { id: "surface-pro-7", name: "Surface Pro 7", width: 912, height: 1368 },
    BrowserViewportPreset { id: "surface-duo", name: "Surface Duo", width: 540, height: 720 },
    BrowserViewportPreset { id: "galaxy-z-fold-5", name: "Galaxy Z Fold 5", width: 344, height: 882 },
    BrowserViewportPreset { id: "asus-zenbook-fold", name: "Asus Zenbook Fold", width: 853, height: 1280 },
    BrowserViewportPreset { id: "samsung-galaxy-a51-71", name: "Samsung Galaxy A51/71", width: 412, height: 914 },
    BrowserViewportPreset { id: "nest-hub", name: "Nest Hub", width: 1024, height: 600 },
    BrowserViewportPreset { id: "nest-hub-max", name: "Nest Hub Max", width: 1280, height: 800 },
];

/// `BrowserViewport["mode"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserViewportMode {
    /// Fill the available panel width/height.
    #[default]
    Fill,
    /// Responsive / device preset dimensions.
    Responsive,
}

/// `BrowserViewport`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserViewport {
    /// Fill or responsive.
    pub mode: BrowserViewportMode,
    /// Width in CSS pixels.
    pub width: u32,
    /// Height in CSS pixels.
    pub height: u32,
    /// Selected device preset name, when any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    /// Aspect-ratio lock for responsive resizing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ratio_locked: Option<bool>,
}

impl Default for BrowserViewport {
    fn default() -> Self {
        Self { mode: BrowserViewportMode::Fill, width: 1280, height: 720, device_name: None, ratio_locked: None }
    }
}

/// `BrowserProfile["kind"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserProfileKind {
    /// Persistent on-disk browser profile.
    Persistent,
    /// Ephemeral private/incognito profile.
    Incognito,
}

/// `BrowserProfile`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserProfile {
    /// Stable profile id (`default`, `incognito`, or custom id).
    pub id: String,
    /// Display name.
    pub name: String,
    /// Persistent or incognito.
    pub kind: BrowserProfileKind,
}

/// `BrowserDefaults["agentAccess"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserAgentAccess {
    /// Agent browser tools are off.
    Off,
    /// Agent browser tools are allowed.
    #[default]
    Allow,
}

/// `BrowserAgentAccessOverride`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserAgentAccessOverride {
    /// Inherit global default.
    #[default]
    Inherit,
    /// Allow in this workspace.
    Allow,
    /// Disable in this workspace.
    Off,
}

/// `resolveBrowserAgentAccess`.
pub fn resolve_browser_agent_access(global: BrowserAgentAccess, override_val: BrowserAgentAccessOverride) -> bool {
    match override_val {
        BrowserAgentAccessOverride::Inherit => global == BrowserAgentAccess::Allow,
        BrowserAgentAccessOverride::Allow => true,
        BrowserAgentAccessOverride::Off => false,
    }
}

/// `BrowserDefaults`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserDefaults {
    /// Default profile id.
    pub profile_id: String,
    /// Default viewport.
    pub viewport: BrowserViewport,
    /// Default color scheme.
    pub appearance: BrowserAppearance,
    /// Default zoom factor (`1.0`).
    pub zoom: f64,
    /// Default recording FPS (`12`).
    pub recording_fps: u32,
    /// Default link-opening mode.
    pub link_opening: BrowserLinkOpening,
    /// Global agent access toggle.
    pub agent_access: BrowserAgentAccess,
    /// Automatically reveal Browser tab when agent opens a page.
    pub auto_show: bool,
}

impl Default for BrowserDefaults {
    fn default() -> Self {
        Self {
            profile_id: "default".to_owned(),
            viewport: BrowserViewport::default(),
            appearance: BrowserAppearance::System,
            zoom: 1.0,
            recording_fps: 30,
            link_opening: BrowserLinkOpening::Ask,
            agent_access: BrowserAgentAccess::Allow,
            auto_show: true,
        }
    }
}

/// `BrowserHoldReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserHoldReason {
    /// Sign-in card active.
    SignIn,
    /// Hand-off card active.
    Handoff,
    /// Person took over control.
    Takeover,
}

/// `BrowserTab["heldForPerson"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserHeldForPerson {
    /// Why the tab is held.
    pub reason: BrowserHoldReason,
}

/// `BrowserTab`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTab {
    /// Desktop panel chat ownership.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presentation_chat_id: Option<String>,
    /// Whether selected in its chat.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_in_chat: Option<bool>,
    /// Stable tab id.
    pub id: String,
    /// Owning workspace id.
    pub workspace_id: String,
    /// Profile id.
    pub profile_id: String,
    /// Current URL.
    pub url: String,
    /// Page title.
    pub title: String,
    /// Favicon data URL, when any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favicon: Option<String>,
    /// True while navigating/loading.
    pub loading: bool,
    /// Back history available.
    pub can_go_back: bool,
    /// Forward history available.
    pub can_go_forward: bool,
    /// Last load/engine error message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// True if the renderer process crashed.
    pub crashed: bool,
    /// True if playing audio.
    pub audible: bool,
    /// True if muted.
    pub muted: bool,
    /// Viewport configuration.
    pub viewport: BrowserViewport,
    /// Forced appearance.
    pub appearance: BrowserAppearance,
    /// Zoom factor.
    pub zoom: f64,
    /// Recording active.
    pub recording: bool,
    /// Element grab mode active.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grabbing: Option<bool>,
    /// Agent currently driving this tab.
    pub agent_controlling: bool,
    /// Floating PiP mode active.
    pub floating: bool,
    /// Picture-in-picture active.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture_in_picture: Option<bool>,
    /// Whether the native browser surface is currently visible/presented.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    /// Whether the tab is held for the person.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_for_person: Option<BrowserHeldForPerson>,
}

/// `BrowserHistoryEntry`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserHistoryEntry {
    /// Visited URL.
    pub url: String,
    /// Page title.
    pub title: String,
    /// Visit timestamp in ms.
    pub visited_at: i64,
}

/// `BrowserServer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserServer {
    /// Discovered local dev server URL.
    pub url: String,
    /// Display label.
    pub label: String,
}

/// `BrowserState`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserState {
    /// Workspace id.
    pub workspace_id: String,
    /// Monotonic revision for stale-snapshot fencing.
    pub revision: u64,
    /// Open tabs.
    pub tabs: Vec<BrowserTab>,
    /// Active tab id.
    pub active_tab_id: Option<String>,
    /// Per-chat remembered page selection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_tab_id_by_chat: Option<BTreeMap<String, String>>,
    /// Available profiles.
    pub profiles: Vec<BrowserProfile>,
    /// Defaults.
    pub defaults: BrowserDefaults,
    /// Workspace-specific agent access override.
    pub agent_access_override: BrowserAgentAccessOverride,
    /// Effective agent access boolean.
    pub agent_access_allowed: bool,
    /// Recent visited history.
    pub history: Vec<BrowserHistoryEntry>,
    /// Detected local dev servers.
    pub servers: Vec<BrowserServer>,
}

/// `BrowserBounds`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BrowserBounds {
    /// X coordinate.
    pub x: f64,
    /// Y coordinate.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

/// `BrowserDiagnostic`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserDiagnostic {
    /// Level (`info`, `warn`, `error`).
    pub level: String,
    /// Message text.
    pub message: String,
    /// Timestamp in ms.
    pub timestamp: i64,
}

/// `BrowserElement`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowserElement {
    /// Actionable ref id (e.g. `e1`).
    pub ref_id: String,
    /// Lowercase tag name.
    pub tag: String,
    /// ARIA role.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Visible text.
    pub text: String,
    /// CSS selector.
    pub selector: String,
    /// Viewport bounds.
    pub bounds: BrowserBounds,
    /// Filtered attributes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attributes: Option<BTreeMap<String, String>>,
    /// Optional source file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// `BrowserImage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserImage {
    /// Base64-encoded image bytes.
    pub data: String,
    /// `image/png` or `image/jpeg`.
    pub mime_type: String,
    /// Pixel width.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
}

/// `BrowserSnapshot`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSnapshot {
    /// Tab metadata.
    pub tab: BrowserTab,
    /// Extracted page text.
    pub text: String,
    /// Interactive elements.
    pub elements: Vec<BrowserElement>,
    /// Optional screenshot image.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<BrowserImage>,
    /// Optional image explanation note.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_note: Option<String>,
    /// Console/page diagnostics.
    pub diagnostics: Vec<BrowserDiagnostic>,
    /// Optional accessibility tree JSON.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accessibility_tree: Option<serde_json::Value>,
    /// Optional console entries JSON.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub console_entries: Option<Vec<serde_json::Value>>,
    /// Optional network entries JSON.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_entries: Option<Vec<serde_json::Value>>,
    /// Optional action timeline JSON.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_timeline: Option<Vec<serde_json::Value>>,
}

/// `BrowserRecording`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserRecording {
    /// Recording id.
    pub id: String,
    /// Output file path.
    pub path: String,
    /// MIME type (`video/mp4`).
    pub mime_type: String,
    /// Duration in ms.
    pub duration_ms: u64,
    /// File size in bytes.
    pub size_bytes: u64,
}

/// Result of a browser command (`BrowserCommandResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserCommandResult {
    /// Updated workspace browser state.
    pub state: BrowserState,
    /// Affected tab id, when any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    /// Optional structured result payload.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
}

/// `BrowserAnnotation` (`renderer/shared/browser.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserAnnotation {
    /// Page URL.
    pub url: String,
    /// Optional comment text.
    pub comment: String,
    /// Optional captured image.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<BrowserImage>,
    /// Optional crop bounds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_bounds: Option<BrowserBounds>,
    /// Selected elements.
    pub elements: Vec<BrowserElement>,
    /// Drawn rectangular regions.
    pub regions: Vec<BrowserBounds>,
    /// Drawn freehand strokes (list of `(x, y)` points).
    pub strokes: Vec<Vec<(f64, f64)>>,
}

/// Built-in browser profiles (`BUILT_IN_BROWSER_PROFILES`).
pub fn built_in_browser_profiles() -> Vec<BrowserProfile> {
    vec![
        BrowserProfile { id: "default".to_owned(), name: "Default".to_owned(), kind: BrowserProfileKind::Persistent },
        BrowserProfile {
            id: "incognito".to_owned(),
            name: "Incognito".to_owned(),
            kind: BrowserProfileKind::Incognito,
        },
    ]
}

/// Maximum open tabs per workspace before refusing new tabs.
pub const MAX_BROWSER_TABS: usize = 24;

impl BrowserState {
    /// Empty browser state for `workspace_id`.
    pub fn empty(workspace_id: &str) -> Self {
        Self {
            workspace_id: workspace_id.to_owned(),
            revision: 0,
            tabs: Vec::new(),
            active_tab_id: None,
            selected_tab_id_by_chat: None,
            profiles: built_in_browser_profiles(),
            defaults: BrowserDefaults::default(),
            agent_access_override: BrowserAgentAccessOverride::Inherit,
            agent_access_allowed: true,
            history: Vec::new(),
            servers: Vec::new(),
        }
    }
}

/// `chatBrowserState` (`renderer/shared/browser.ts`): filter a workspace's browser tabs to those
/// visible to `chat_id` (shared ownerless tabs + tabs owned by `chat_id`) and restore the chat's
/// remembered active tab selection.
pub fn chat_browser_state(state: &BrowserState, chat_id: Option<&str>) -> BrowserState {
    let tabs: Vec<BrowserTab> = state
        .tabs
        .iter()
        .filter(|t| match (&t.presentation_chat_id, chat_id) {
            (None, _) => true,
            (Some(owner), Some(cid)) => owner == cid,
            (Some(_), None) => false,
        })
        .cloned()
        .collect();
    let has_tab = |id: &str| tabs.iter().any(|t| t.id == id);
    let remembered = chat_id
        .and_then(|cid| state.selected_tab_id_by_chat.as_ref().and_then(|m| m.get(cid)))
        .filter(|id| has_tab(id))
        .cloned();
    let selected_owned = chat_id.and_then(|cid| {
        tabs.iter()
            .find(|t| t.presentation_chat_id.as_deref() == Some(cid) && t.selected_in_chat == Some(true))
            .map(|t| t.id.clone())
    });
    let active_in_chat = state.active_tab_id.as_ref().filter(|id| has_tab(id)).cloned();
    let fallback = tabs.first().map(|t| t.id.clone());
    let active_tab_id = remembered.or(selected_owned).or(active_in_chat).or(fallback);
    BrowserState { tabs, active_tab_id, ..state.clone() }
}
