//! Host contract and UI state for the Rune Browser feature (`aiden-feature-browser`).

use aiden_browser::engine::{BrowsingData, EngineFindState};
use aiden_browser::link_routing::BrowserLinkOpening;
use aiden_browser::types::{BrowserAppearance, BrowserHoldReason, BrowserRecording, BrowserState, BrowserViewport};
use aiden_ui::{Pal, Type};
use rune::{NativeSurface, TextEdit, Tx};

/// `BrowserPanelVariant` (`renderer/components/browser-panel.tsx`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BrowserPanelVariant {
    /// Normal workspace Environment browser.
    #[default]
    Workspace,
    /// A Bot's own browser (no profile choice, annotations, DevTools, capture, recording or floating).
    Bot,
}

/// `browserHoldNotice` (`renderer/components/browser-panel.tsx:48-57`).
pub fn browser_hold_notice(reason: BrowserHoldReason, agent_name: Option<&str>) -> String {
    let who = agent_name.unwrap_or("The Bot");
    match reason {
        BrowserHoldReason::SignIn => format!(
            "This tab is yours: sign in, then choose I’m done on {who}’s card. {who} can’t see or use it until then."
        ),
        BrowserHoldReason::Handoff => {
            format!("This tab is yours until you finish {who}’s hand-off. {who} can’t see or use it until then.")
        }
        BrowserHoldReason::Takeover => {
            format!("You’re using this tab. {who} can’t see or use it until you’re done.")
        }
    }
}

/// `browserRecordingDurationLabel` (`renderer/shared/browser-recording.ts`): `0:07`, `1:12`.
pub fn browser_recording_duration_label(duration_ms: u64) -> String {
    let seconds = (duration_ms as f64 / 1000.0).round().max(0.0) as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// `browserRecordingSizeLabel` (`renderer/components/browser-recording-card.tsx:25-28`).
pub fn browser_recording_size_label(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", ((bytes as f64 / 1024.0).round() as u64).max(1))
    }
}

/// Commands dispatched from `BrowserPanel` / `BrowserSettings` / `LinksSettings` to the host.
#[derive(Debug, Clone, PartialEq)]
pub enum BrowserPanelCommand {
    /// Open a new tab (optional URL and profile id).
    Create { url: Option<String>, profile_id: Option<String> },
    /// Select a tab.
    Select { tab_id: String },
    /// Close a tab.
    Close { tab_id: String },
    /// Navigate a tab to URL.
    Navigate { tab_id: String, url: String },
    /// Go back.
    Back { tab_id: String },
    /// Go forward.
    Forward { tab_id: String },
    /// Reload (`ignore_cache: true` for hard reload).
    Reload { tab_id: String, ignore_cache: bool },
    /// Stop loading.
    Stop { tab_id: String },
    /// Mute or unmute a tab.
    Mute { tab_id: String, muted: bool },
    /// Change viewport.
    Viewport { tab_id: String, viewport: BrowserViewport },
    /// Change forced appearance.
    Appearance { tab_id: String, appearance: BrowserAppearance },
    /// Change zoom factor.
    Zoom { tab_id: String, zoom: f64 },
    /// Toggle element grab mode.
    Grab { tab_id: String, enabled: bool },
    /// Toggle annotation picker.
    Annotate { tab_id: String, enabled: bool },
    /// NOTE O-browser5a2: the annotation editor's "Add to chat" / ⌘Enter (`submitAnnotation`).
    AnnotationSubmit,
    /// NOTE O-browser5a2: close the annotation editor and reset its page preview (`cancelAnnotation`).
    AnnotationCancel,
    /// NOTE O-browser5a2: "Retry" after a failed style preview.
    AnnotationPreviewRetry,
    /// Float / dock the browser over chat.
    Float { tab_id: String, floating: bool },
    /// NOTE O-browser8: the floating frame's "Open/Close separate preview window"
    /// (`{ action: "picture_in_picture", tabId, enabled }`).
    PictureInPicture { tab_id: String, enabled: bool },
    /// NOTE O-browser5a2: "Open DevTools" (`{ action: "devtools" }`).
    DevTools { tab_id: String },
    /// Open tab URL in system browser.
    OpenExternal { tab_id: String },
    /// Start or stop recording.
    Record { tab_id: String, start: bool },
    /// Capture screenshot.
    Screenshot { tab_id: String },
    /// Remove history entry.
    HistoryRemove { url: String },
    /// Set link-opening preference.
    SetLinkOpening(BrowserLinkOpening),
    /// Set global agent access default (`allow` or `off`).
    SetDefaultAgentAccess(bool),
    /// Set workspace agent access override (`inherit`, `allow`, `off`).
    SetWorkspaceAgentAccess(aiden_browser::types::BrowserAgentAccessOverride),
    /// Set `autoShow` default.
    SetAutoShow(bool),
    /// Create profile.
    ProfileCreate { name: String },
    /// Delete profile.
    ProfileDelete { profile_id: String },
    /// Clear a profile's cookies and other site data (`clear_cookies`) or its cache (`clear_cache`).
    ClearBrowsingData { profile_id: String, data: BrowsingData },
    /// Rename a custom profile (`profile_rename`).
    ProfileRename { profile_id: String, name: String },
    /// NOTE O-browser5a2: `import_sources`: discover the browser profiles cookies can come from.
    ImportSources,
    /// NOTE O-browser5a2: `import_cookies`: copy the chosen source's cookies into `profile_id`.
    ImportCookies { source_id: String, profile_id: String },
    /// `defaults` patch: the profile new tabs use.
    SetDefaultProfile(String),
    /// `defaults` patch: the viewport new tabs use.
    SetDefaultViewport(BrowserViewport),
    /// `defaults` patch: the appearance new tabs use.
    SetDefaultAppearance(BrowserAppearance),
    /// `defaults` patch: the zoom new tabs use.
    SetDefaultZoom(f64),
    /// `defaults` patch: the recording frame rate.
    SetRecordingFps(u32),
    /// Retry loading browser state after error.
    RetryLoad,
    /// Resize the native browser surface to match its laid-out slot.
    Resize { tab_id: String, width: f32, height: f32, scale: f32 },
    /// Forward a pointer/mouse event into the page.
    Mouse { tab_id: String, kind: String, x: f32, y: f32, button: u8, clicks: i32, mods: u32 },
    /// Forward a wheel scroll event into the page.
    Wheel { tab_id: String, x: f32, y: f32, dx: f32, dy: f32, mods: u32 },
    /// Forward a keyboard event into the page. `repeat` is the key's auto-repeat
    /// (`KeyboardEvent.repeat`, Rune's `tx.key_repeat()`).
    Key { tab_id: String, kind: String, key: String, text: String, mods: u32, repeat: bool },
    /// Find text in the active tab.
    Find { tab_id: String, query: String, forward: bool, match_case: bool, next: bool },
    /// Stop find-in-page highlighting.
    StopFind { tab_id: String },
}

/// Mutable UI state for `BrowserPanel` and `BrowserSettings`.
#[derive(Debug, Clone)]
pub struct BrowserUiState {
    /// Address bar text edit (`aria-label="Search or enter URL"`).
    pub address: TextEdit,
    /// Whether the address bar currently holds editing focus.
    pub address_focused: bool,
    /// Last synced tab URL so we refresh the address bar when not focused.
    pub synced_url: String,
    /// Settings dialog open.
    pub settings_open: bool,
    /// BrowserSettings: "Display & links" is unfolded.
    pub settings_display_open: bool,
    /// BrowserSettings: "Import browser cookies" is unfolded.
    pub settings_import_open: bool,
    /// Browser overflow menu open.
    pub more_menu_open: bool,
    /// The active tab the menu belongs to.
    pub menu_tab: Option<String>,
    /// Highlighted row in browser overflow menu.
    pub more_menu_highlighted: Option<usize>,
    /// Profile menu open.
    pub profile_menu_open: bool,
    /// Highlighted row in profile menu.
    pub profile_menu_highlighted: Option<usize>,
    /// Link-opening select menu open (in `LinksSettings` / `BrowserSettings`).
    pub link_select_open: bool,
    /// Highlighted row in link-opening select menu.
    pub link_select_highlighted: Option<usize>,
    /// Last user-visible browser action error.
    pub error: Option<String>,
    /// Responsive viewport width edit.
    pub viewport_width: TextEdit,
    /// Responsive viewport height edit.
    pub viewport_height: TextEdit,
    /// The `(tab id, width, height)` the device toolbar fields were last synced from (React's
    /// `[tab.id, tab.viewport.width, tab.viewport.height]` effect).
    pub viewport_synced: Option<(String, u32, u32)>,
    /// New profile name input in BrowserSettings.
    pub new_profile_name: TextEdit,
    /// Pending delete confirmation profile id.
    pub delete_profile_id: Option<String>,
    /// Find-in-page bar open.
    pub find_open: bool,
    /// Find-in-page query text edit.
    pub find_query: TextEdit,
    /// Last completed browser recording (for recording card feedback).
    pub last_recording: Option<BrowserRecording>,
    /// BrowserSettings: which select is open (`"profile"`, `"viewport"`, ...).
    pub settings_select: Option<String>,
    /// BrowserSettings: highlighted option in the open select.
    pub settings_select_highlight: Option<usize>,
    /// BrowserSettings `profileId` (Manage profile); `None` until chosen = the default profile.
    pub manage_profile_id: Option<String>,
    /// BrowserSettings "Profile name" field.
    pub profile_name: TextEdit,
    /// The `(id, name)` the profile name field was last synced from (React's effect deps).
    pub profile_name_synced: Option<(String, String)>,
    /// BrowserSettings default viewport width field.
    pub default_width: TextEdit,
    /// BrowserSettings default viewport height field.
    pub default_height: TextEdit,
    /// The defaults viewport size the width/height fields were last synced from.
    pub default_size_synced: Option<(u32, u32)>,
    /// "Delete the … profile?" confirmation open.
    pub delete_profile_open: bool,
    /// A profile operation is running (`busy`).
    pub settings_busy: bool,
    /// Which BrowserSettings text field holds focus (its key), for the Input focus fill.
    pub settings_focus: Option<&'static str>,
    /// NOTE O-browser5a2: the open annotation editor (`annotation`).
    pub annotation: Option<crate::annotation::AnnotationEditor>,
    /// NOTE O-browser5a2: the tab whose in-page annotation picker waits for a click (`pickerActive`).
    pub annotation_picking: Option<String>,
    /// NOTE O-browser5a2: BrowserSettings' Import browser cookies block.
    pub import: BrowserImportUi,
    /// NOTE O-browser8: `rememberedFrames`: each floating frame's width and position, by frame key.
    pub floating_frames: std::collections::HashMap<String, crate::floating::FloatingPreference>,
    /// NOTE O-browser8: the floating frame's move/resize in progress (`gesture.current`).
    pub floating_gesture: Option<crate::floating::FloatingGesture>,
    /// NOTE O-browser8: `floatingSourceRef`: `(tab id, width, height)` of the page when it started floating.
    pub floating_source: Option<(String, f64, f64)>,
    /// NOTE O-browser8: the responsive viewport handle drag in progress (`dragRef`).
    pub viewport_drag: Option<crate::floating::ViewportDrag>,
}

/// BrowserSettings' Import browser cookies block (`sources`, `sourceId`, `importMessage`).
#[derive(Debug, Clone, Default)]
pub struct BrowserImportUi {
    /// Discovered source profiles; `None` until Import browser cookies… was clicked.
    pub sources: Option<Vec<aiden_browser::import::BrowserImportSource>>,
    /// The chosen source (`sourceId`).
    pub source_id: String,
    /// The last import's summary (`importMessage`).
    pub message: String,
}

impl Default for BrowserUiState {
    fn default() -> Self {
        Self {
            address: TextEdit::new(""),
            address_focused: false,
            synced_url: String::new(),
            settings_open: false,
            settings_display_open: false,
            settings_import_open: false,
            more_menu_open: false,
            menu_tab: None,
            more_menu_highlighted: None,
            profile_menu_open: false,
            profile_menu_highlighted: None,
            link_select_open: false,
            link_select_highlighted: None,
            error: None,
            viewport_width: TextEdit::new("1280"),
            viewport_height: TextEdit::new("800"),
            viewport_synced: None,
            new_profile_name: TextEdit::new(""),
            delete_profile_id: None,
            find_open: false,
            find_query: TextEdit::new(""),
            last_recording: None,
            settings_select: None,
            settings_select_highlight: None,
            manage_profile_id: None,
            profile_name: TextEdit::new(""),
            profile_name_synced: None,
            default_width: TextEdit::new(""),
            default_height: TextEdit::new(""),
            default_size_synced: None,
            delete_profile_open: false,
            settings_busy: false,
            settings_focus: None,
            annotation: None,
            annotation_picking: None,
            import: BrowserImportUi::default(),
            floating_frames: std::collections::HashMap::new(),
            floating_gesture: None,
            floating_source: None,
            viewport_drag: None,
        }
    }
}

impl BrowserUiState {
    /// Whether a menu, a list, the settings or a note's editor is open over the page.
    pub const fn layer_open(&self) -> bool {
        self.more_menu_open
            || self.profile_menu_open
            || self.settings_open
            || self.settings_select.is_some()
            || self.annotation.is_some()
    }

    /// React's BrowserSettings effects: the profile name follows the managed profile's id/name,
    /// and the default size fields follow the defaults viewport.
    pub fn sync_settings_fields(&mut self, state: &BrowserState) {
        let profile = self.managed_profile(state).map(|p| (p.id.clone(), p.name.clone()));
        if profile != self.profile_name_synced {
            self.profile_name = TextEdit::new(profile.as_ref().map_or("", |p| p.1.as_str()));
            self.profile_name_synced = profile;
        }
        let size = (state.defaults.viewport.width, state.defaults.viewport.height);
        if self.default_size_synced != Some(size) {
            self.default_width = TextEdit::new(size.0.to_string());
            self.default_height = TextEdit::new(size.1.to_string());
            self.default_size_synced = Some(size);
        }
    }

    /// The `profile_delete` the confirmation waited for ended: it closes, and on success Browser
    /// settings manage the default profile.
    pub fn profile_delete_ended(&mut self, deleted: bool) {
        self.settings_busy = false;
        self.delete_profile_open = false;
        if deleted {
            self.manage_profile_id = Some("default".to_owned());
        }
    }

    /// Opens BrowserSettings with its folds closed.
    pub fn open_settings(&mut self) {
        self.settings_open = true;
        self.settings_display_open = false;
        self.settings_import_open = false;
    }

    /// Manage profile: what was found or imported belonged to the profile chosen before.
    pub fn manage_profile(&mut self, id: &str) {
        self.manage_profile_id = Some(id.to_owned());
        self.import = BrowserImportUi::default();
    }

    /// `state.profiles.find(id === profileId) ?? state.profiles[0]`.
    pub fn managed_profile<'a>(&self, state: &'a BrowserState) -> Option<&'a aiden_browser::types::BrowserProfile> {
        let id = self.manage_profile_id.as_deref().unwrap_or(state.defaults.profile_id.as_str());
        state.profiles.iter().find(|p| p.id == id).or_else(|| state.profiles.first())
    }

    /// NOTE O-browser8: `if (tab?.floating && floatingSourceRef.current?.tabId !== tab.id)
    /// floatingSourceRef.current = {...tab.viewport}; if (!tab?.floating) floatingSourceRef.current = null`.
    pub fn sync_floating_source(&mut self, tab: Option<&aiden_browser::types::BrowserTab>) {
        match tab {
            Some(tab) if tab.floating => {
                if self.floating_source.as_ref().is_none_or(|(id, _, _)| *id != tab.id) {
                    self.floating_source =
                        Some((tab.id.clone(), f64::from(tab.viewport.width), f64::from(tab.viewport.height)));
                }
            }
            _ => self.floating_source = None,
        }
    }

    /// `BrowserDeviceToolbar`'s effect: the width/height fields follow the active tab's viewport.
    pub fn sync_viewport_fields(&mut self, tab: Option<&aiden_browser::types::BrowserTab>) {
        let Some(tab) = tab else { return };
        let next = (tab.id.clone(), tab.viewport.width, tab.viewport.height);
        if self.viewport_synced.as_ref() != Some(&next) {
            self.viewport_width = TextEdit::new(next.1.to_string());
            self.viewport_height = TextEdit::new(next.2.to_string());
            self.viewport_synced = Some(next);
        }
    }

    /// Another tab coming forward closes the open menu: it was the last tab's.
    pub fn sync_menu(&mut self, tab_id: Option<&str>) {
        if self.menu_tab.as_deref() != tab_id {
            self.menu_tab = tab_id.map(str::to_owned);
            self.more_menu_open = false;
        }
    }

    /// Sync address bar text from the active tab URL when the user is not actively typing.
    pub fn sync_from_tab_url(&mut self, url: Option<&str>) {
        let display = match url {
            Some("about:blank") | None => "",
            Some(u) => u,
        };
        if !self.address_focused && self.synced_url != display {
            self.synced_url = display.to_owned();
            self.address = TextEdit::new(display);
        }
    }
}

/// Host contract implemented by `App` (desktop) and test harnesses for `aiden-feature-browser`.
pub trait BrowserHost: 'static {
    /// Active browser state for the current workspace (already chat-filtered when chat-scoped).
    fn browser_state(&self) -> Option<&BrowserState>;
    /// Mutable UI state.
    fn browser_ui(&self) -> &BrowserUiState;
    /// Mutable UI state handle.
    fn browser_ui_mut(&mut self) -> &mut BrowserUiState;
    /// Palette, typography, reduced-motion flag.
    fn browser_kit(&self) -> (Pal, Type, bool);
    /// Whether tabs are integrated into the shared Environment tool tab strip.
    fn browser_integrated_tabs(&self) -> bool {
        false
    }
    /// Workspace vs Bot browser variant.
    fn browser_variant(&self) -> BrowserPanelVariant {
        BrowserPanelVariant::Workspace
    }
    /// Optional Bot agent display name.
    fn browser_agent_name(&self) -> Option<&str> {
        None
    }
    /// Live CEF frame surface for `tab_id`, when the sidecar has painted at least one frame.
    fn browser_surface(&self, _tab_id: &str) -> Option<&NativeSurface> {
        None
    }
    /// Active find-in-page match counters for `tab_id`.
    fn browser_find_state(&self, _tab_id: &str) -> Option<EngineFindState> {
        None
    }
    /// NOTE O-browser13: the loaded favicon for `url` (`<img src={tab.favicon}>`); `None` while it
    /// loads or after it failed (`failedSource === src`), and the tab row shows its globe.
    fn browser_favicon(&self, _url: &str) -> Option<&rune::Image> {
        None
    }
    /// The app's recovery card for a fault in the panel. `None` draws the panel's own words.
    fn browser_fault_card(&self, _fault: &crate::fault::BrowserFault) -> Option<rune::El> {
        None
    }
    /// Execute a browser panel command.
    fn on_browser_command(&mut self, command: BrowserPanelCommand, tx: &mut Tx);

    /// NOTE O-browser8: `onDock`: the floating browser went back to the Environment ("Return to
    /// Environment"); the host shows its Browser tab. Default: nothing.
    fn on_browser_docked(&mut self, _tx: &mut Tx) {}
    /// Execute a browser panel command when no `Tx` focus handle is needed (e.g. checkbox toggles).
    fn on_browser_command_sync(&mut self, command: BrowserPanelCommand);
}
