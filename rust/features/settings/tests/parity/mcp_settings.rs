//! port-of: renderer/components/settings/mcp-settings.test.tsx

// Each case starts from a default host and sets only the fields its scenario needs, as the TS
// fixtures do; struct-update syntax would hide which fields a case changes.
#![allow(clippy::field_reassign_with_default)]

use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_core::Platform;
use aiden_feature_settings::fake::{FakeSettingsHost, FakeToast};
use aiden_feature_settings::mcp::{
    COMPOSIO_SERVICE_TOOL_NAME, McpAuthorizeResult, McpHostCall, McpMacAppStatusView, McpOAuthStatusView,
    McpPendingEnvEntry, McpPendingLaunchApproval, McpProbe, McpProviderAuthHandlers, McpSaveOptions,
    McpShareableProviderView, McpWatchInspectResult, detail, mcp_oauth_metadata_field, mcp_oauth_metadata_field_error,
    mcp_provider_auth_fields, mcp_shareable_providers, provider_connector_key_sharing, view,
};
use aiden_feature_settings::{AppInfoState, Look, SettingsHost, SettingsUi, SidebarView, UsageDataStatus};
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_mcp::catalog::{ConnectorCatalogEntry, connector_catalog};
use aiden_mcp::dependents::{McpDependent, McpServerDependents};
use aiden_mcp::exposure::{McpExposure, mcp_tools_offered_to_model};
use aiden_mcp::handlers::McpPresetStateRecord;
use aiden_mcp::presets::{McpPresetHost, assert_mcp_preset_server, preset_server_id, server_from_preset};
use aiden_mcp::server::{McpServer, McpTransport, parse_mcp_server};
use aiden_mcp::status::McpStatusView;
use aiden_mcp::status_events::{McpLiveState, McpLiveStatus, McpToolSummary};
use aiden_rune_test::Harness;
use aiden_settings_core::section::SettingsLocation;
use aiden_settings_core::{AppSettings, SettingsCapabilities, SettingsSection};
use aiden_updater::AppUpdateCheckOutcome;
use rune::{Cx, El, TextEdit, col};

use crate::{has_text, is_checked, is_disabled, states, texts};

mod connector_page;
mod mac_app;

fn make_preset_server(preset: &ConnectorCatalogEntry) -> McpServer {
    server_from_preset(preset, None, &McpPresetHost { platform: "darwin".to_owned(), homedir: "/Users/me".to_owned() })
        .expect("preset server")
}

pub(super) fn toast_msg(t: &FakeToast) -> &str {
    match t {
        FakeToast::Info(s) | FakeToast::Success(s) | FakeToast::Error(s) => s.as_str(),
    }
}

const IMCP_SERVER: &str = "/Applications/iMCP.app/Contents/MacOS/imcp-server";

fn saved_marker() -> String {
    format!("aiden-secret:v1:{}", "c".repeat(32))
}

fn local_server() -> McpServer {
    McpServer {
        id: "mcp-files".to_owned(),
        name: "Files".to_owned(),
        transport: McpTransport::Stdio,
        enabled: true,
        command: Some("npx".to_owned()),
        args: vec![
            "-y".to_owned(),
            "@modelcontextprotocol/server-filesystem".to_owned(),
            "/Users/me/My Docs".to_owned(),
        ],
        ..McpServer::default()
    }
}

pub(super) fn remote_server() -> McpServer {
    McpServer {
        id: "mcp-remote".to_owned(),
        name: "Remote".to_owned(),
        transport: McpTransport::Http,
        url: Some("https://tools.test/mcp".to_owned()),
        oauth: true,
        enabled: true,
        ..McpServer::default()
    }
}

pub(super) fn catalog_preset_states() -> Vec<McpPresetStateRecord> {
    connector_catalog()
        .into_iter()
        .map(|preset| McpPresetStateRecord {
            server_id: preset_server_id(&preset.id),
            preset,
            configured: false,
            enabled: true,
            ready: false,
            needs_sign_in: false,
            has_session: false,
            error: None,
            invalid_record: false,
        })
        .collect()
}

pub(super) fn preset_record(id: &str) -> McpPresetStateRecord {
    catalog_preset_states().into_iter().find(|p| p.preset.id == id).unwrap()
}

/// Rewrites what `mcp_save` returns, as the TS mock's `saveMcpServer` override does.
type SaveTransform = Box<dyn Fn(&McpServer) -> Result<McpServer, String>>;

pub(super) struct McpTestHost {
    pub(super) inner: FakeSettingsHost,
    on_mac: bool,
    pub(super) servers: Result<Vec<McpServer>, String>,
    pub(super) presets: Result<Vec<McpPresetStateRecord>, String>,
    pub(super) live_status: Vec<McpLiveStatus>,
    launch_approvals: Vec<McpPendingLaunchApproval>,
    dependents: McpServerDependents,
    pub(super) tool_list: Option<Vec<McpToolSummary>>,
    oauth_status: McpOAuthStatusView,
    mac_app_status: McpMacAppStatusView,
    mac_app_answers_later: bool,
    mac_app_runs: Vec<u64>,
    shareable_providers: Vec<McpShareableProviderView>,
    save_error: Option<String>,
    save_pending: bool,
    save_transform: Option<SaveTransform>,
    remove_errors: Vec<Option<String>>,
    authorize_pending: bool,
    authorize_result: Result<McpAuthorizeResult, String>,
    pub(super) test_draft_result: Result<McpStatusView, String>,
    pub(super) status_result: Result<McpStatusView, String>,
    /// The server has not answered yet: checks started now stay in `waiting`.
    pub(super) unanswered: bool,
    pub(super) waiting: Vec<McpProbe>,
    watch_pending: bool,
    watch_result: Result<McpWatchInspectResult, String>,
    // Call logs:
    pub(super) saved_calls: Vec<(McpServer, McpSaveOptions)>,
    remove_calls: Vec<String>,
    reconnect_calls: usize,
    pub(super) test_draft_calls: Vec<(McpServer, Option<String>)>,
    authorize_calls: Vec<McpServer>,
    cancel_authorize_calls: Vec<String>,
    sign_out_calls: Vec<String>,
    approve_launch_calls: Vec<(String, String)>,
    open_mac_app_calls: Vec<String>,
    pub(super) preset_key_calls: Vec<(String, String)>,
    tool_list_calls: std::cell::RefCell<Vec<String>>,
    live_status_calls: std::cell::RefCell<usize>,
    watch_calls: Vec<bool>,
    presets_load_calls: std::cell::RefCell<usize>,
    servers_load_calls: std::cell::RefCell<usize>,
    call_order: Vec<&'static str>,
}

impl Default for McpTestHost {
    fn default() -> Self {
        Self {
            inner: FakeSettingsHost::new(SettingsSection::Mcp),
            on_mac: false,
            servers: Ok(vec![local_server()]),
            presets: Ok(catalog_preset_states()),
            live_status: Vec::new(),
            launch_approvals: Vec::new(),
            dependents: McpServerDependents::default(),
            tool_list: None,
            oauth_status: McpOAuthStatusView::default(),
            mac_app_status: McpMacAppStatusView::default(),
            mac_app_answers_later: false,
            mac_app_runs: Vec::new(),
            shareable_providers: Vec::new(),
            save_error: None,
            save_pending: false,
            save_transform: None,
            remove_errors: Vec::new(),
            authorize_pending: false,
            authorize_result: Ok(McpAuthorizeResult { authorized: true, connection_error: None }),
            test_draft_result: Ok(McpStatusView {
                connected: true,
                tool_count: 1,
                tools: vec!["a".to_owned()],
                ..McpStatusView::default()
            }),
            status_result: Ok(McpStatusView {
                connected: true,
                tool_count: 3,
                tools: vec!["a".to_owned(), "b".to_owned(), "c".to_owned()],
                ..McpStatusView::default()
            }),
            unanswered: false,
            waiting: Vec::new(),
            watch_pending: false,
            watch_result: Ok(McpWatchInspectResult { message: "ok".to_owned() }),
            saved_calls: Vec::new(),
            remove_calls: Vec::new(),
            reconnect_calls: 0,
            test_draft_calls: Vec::new(),
            authorize_calls: Vec::new(),
            cancel_authorize_calls: Vec::new(),
            sign_out_calls: Vec::new(),
            approve_launch_calls: Vec::new(),
            open_mac_app_calls: Vec::new(),
            preset_key_calls: Vec::new(),
            tool_list_calls: std::cell::RefCell::new(Vec::new()),
            live_status_calls: std::cell::RefCell::new(0),
            watch_calls: Vec::new(),
            presets_load_calls: std::cell::RefCell::new(0),
            servers_load_calls: std::cell::RefCell::new(0),
            call_order: Vec::new(),
        }
    }
}

impl McpTestHost {
    fn answer(&mut self, probe: &McpProbe, result: Result<McpStatusView, String>) -> McpHostCall<McpStatusView> {
        if self.unanswered {
            self.waiting.push(probe.clone());
            return McpHostCall::Pending;
        }
        McpHostCall::Ready(result)
    }
}

impl AppEnv for McpTestHost {
    fn platform(&self) -> Platform {
        if self.on_mac { Platform::MacOs } else { Platform::Linux }
    }
    fn now_ms(&self) -> i64 {
        self.inner.now_ms()
    }
    fn reduced_motion(&self) -> bool {
        true
    }
}

impl AppFeedback for McpTestHost {
    fn toast(&mut self, title: &str, description: Option<&str>) {
        self.inner.toast(title, description);
    }
    fn toast_success(&mut self, title: &str, description: Option<&str>) {
        self.inner.toast_success(title, description);
    }
    fn toast_error(&mut self, title: &str, description: Option<&str>) {
        self.inner.toast_error(title, description);
    }
}

impl AppOverlays for McpTestHost {}

impl SettingsHost for McpTestHost {
    fn settings_ui(&self) -> &SettingsUi {
        self.inner.settings_ui()
    }
    fn settings_ui_mut(&mut self) -> &mut SettingsUi {
        self.inner.settings_ui_mut()
    }
    fn settings_look(&self) -> Look {
        self.inner.settings_look()
    }
    fn settings_capabilities(&self) -> SettingsCapabilities {
        self.inner.settings_capabilities()
    }
    fn viewport_width(&self) -> f32 {
        1000.0
    }
    fn settings_viewport_height(&self) -> f32 {
        3200.0
    }
    fn leave_settings(&mut self, tx: &mut rune::Tx) {
        self.inner.leave_settings(tx);
    }
    fn settings_navigated(&mut self, location: SettingsLocation) {
        self.inner.settings_navigated(location);
    }
    fn app_icon(&self) -> Option<rune::Pixels> {
        self.inner.app_icon()
    }
    fn persist_sidebar(&mut self, key: &str, value: String) {
        self.inner.persist_sidebar(key, value);
    }
    fn app_settings(&self) -> Option<&AppSettings> {
        self.inner.app_settings()
    }
    fn save_settings(&mut self, patch: &aiden_json::Value) -> Result<(), String> {
        self.inner.save_settings(patch)
    }
    fn appearance_config(&self) -> Option<&aiden_theme::AppearanceConfig> {
        self.inner.appearance_config()
    }
    fn preview_appearance(&mut self, config: &aiden_theme::AppearanceConfig) {
        self.inner.preview_appearance(config);
    }
    fn save_appearance(&mut self, config: &aiden_theme::AppearanceConfig) -> Result<(), String> {
        self.inner.save_appearance(config)
    }
    fn system_dark(&self) -> bool {
        self.inner.system_dark()
    }
    fn request_theme_source(&mut self, mode: aiden_theme::AppearanceMode) {
        self.inner.request_theme_source(mode);
    }
    fn sidebar_view(&self) -> SidebarView {
        self.inner.sidebar_view()
    }
    fn set_sidebar_view(&mut self, view: SidebarView) {
        self.inner.set_sidebar_view(view);
    }
    fn usable_model(&self) -> Option<bool> {
        self.inner.usable_model()
    }
    fn app_info(&self) -> AppInfoState {
        self.inner.app_info()
    }
    fn check_for_updates(&mut self) -> Result<AppUpdateCheckOutcome, String> {
        self.inner.check_for_updates()
    }
    fn open_external(&mut self, url: &str) -> Result<(), String> {
        self.inner.open_external(url)
    }
    fn reopen_onboarding(&mut self) -> Result<(), String> {
        self.inner.reopen_onboarding()
    }
    fn usage_data_status(&self) -> Option<UsageDataStatus> {
        self.inner.usage_data_status()
    }
    fn set_usage_data_enabled(&mut self, enabled: bool) -> Result<(), String> {
        self.inner.set_usage_data_enabled(enabled)
    }
    fn mcp_servers(&self) -> Result<Vec<McpServer>, String> {
        *self.servers_load_calls.borrow_mut() += 1;
        self.servers.clone()
    }
    fn mcp_presets(&self) -> Result<Vec<McpPresetStateRecord>, String> {
        *self.presets_load_calls.borrow_mut() += 1;
        self.presets.clone()
    }
    fn mcp_live_status(&self) -> Vec<McpLiveStatus> {
        *self.live_status_calls.borrow_mut() += 1;
        self.live_status.clone()
    }
    fn mcp_launch_approvals(&self) -> Vec<McpPendingLaunchApproval> {
        self.launch_approvals.clone()
    }
    fn mcp_dependents(&self, _server_id: &str) -> McpServerDependents {
        self.dependents.clone()
    }
    fn mcp_tool_list(&self, server_id: &str) -> Option<Vec<McpToolSummary>> {
        self.tool_list_calls.borrow_mut().push(server_id.to_owned());
        self.tool_list.clone()
    }
    fn mcp_oauth_status(&self, _server_id: &str) -> McpOAuthStatusView {
        self.oauth_status.clone()
    }
    fn mcp_mac_app_status(&mut self, _preset_id: &str, run: u64) -> McpHostCall<McpMacAppStatusView> {
        if self.mac_app_answers_later {
            self.mac_app_runs.push(run);
            return McpHostCall::Pending;
        }
        McpHostCall::Ready(Ok(self.mac_app_status.clone()))
    }
    fn mcp_open_mac_app(&mut self, preset_id: &str, run: u64) -> McpHostCall<McpMacAppStatusView> {
        self.open_mac_app_calls.push(preset_id.to_owned());
        self.mac_app_status.open = true;
        self.mcp_mac_app_status(preset_id, run)
    }
    fn mcp_set_preset_key(&mut self, server_id: &str, key: &str) -> Result<bool, String> {
        self.preset_key_calls.push((server_id.to_owned(), key.to_owned()));
        Ok(!key.trim().is_empty())
    }
    fn mcp_shareable_providers(&self) -> Vec<McpShareableProviderView> {
        self.shareable_providers.clone()
    }
    fn mcp_save(&mut self, server: &McpServer, options: McpSaveOptions) -> McpHostCall<McpServer> {
        self.call_order.push("mcp:save");
        self.saved_calls.push((server.clone(), options));
        if self.save_pending {
            return McpHostCall::Pending;
        }
        if let Some(err) = &self.save_error {
            return McpHostCall::Ready(Err(err.clone()));
        }
        let stored = if let Some(tf) = &self.save_transform {
            match tf(server) {
                Ok(s) => s,
                Err(e) => return McpHostCall::Ready(Err(e)),
            }
        } else {
            server.clone()
        };
        if let Ok(list) = &mut self.servers {
            if let Some(slot) = list.iter_mut().find(|s| s.id == stored.id) {
                *slot = stored.clone();
            } else {
                list.push(stored.clone());
            }
        }
        McpHostCall::Ready(Ok(stored))
    }
    fn mcp_remove(&mut self, server_id: &str) -> Result<(), String> {
        self.call_order.push("mcp:remove");
        self.remove_calls.push(server_id.to_owned());
        if !self.remove_errors.is_empty()
            && let Some(err) = self.remove_errors.remove(0)
        {
            return Err(err);
        }
        if let Ok(list) = &mut self.servers {
            list.retain(|s| s.id != server_id);
        }
        Ok(())
    }
    fn mcp_reconnect(&mut self) -> Result<(), String> {
        self.reconnect_calls += 1;
        Ok(())
    }
    fn mcp_status(&mut self, _server_id: &str, probe: &McpProbe) -> McpHostCall<McpStatusView> {
        self.answer(probe, self.status_result.clone())
    }
    fn mcp_test_draft(
        &mut self,
        draft: &McpServer,
        api_key: Option<&str>,
        probe: &McpProbe,
    ) -> McpHostCall<McpStatusView> {
        self.test_draft_calls.push((draft.clone(), api_key.map(str::to_owned)));
        self.answer(probe, self.test_draft_result.clone())
    }
    fn mcp_approve_launch(&mut self, server_id: &str, fingerprint: &str) -> Result<bool, String> {
        self.approve_launch_calls.push((server_id.to_owned(), fingerprint.to_owned()));
        self.launch_approvals.retain(|a| a.server_id != server_id);
        Ok(true)
    }
    fn mcp_authorize(&mut self, server: &McpServer) -> McpHostCall<McpAuthorizeResult> {
        self.call_order.push("mcp:authorize");
        self.authorize_calls.push(server.clone());
        if self.authorize_pending {
            return McpHostCall::Pending;
        }
        McpHostCall::Ready(self.authorize_result.clone())
    }
    fn mcp_cancel_authorize(&mut self, server_id: &str) -> Result<bool, String> {
        self.cancel_authorize_calls.push(server_id.to_owned());
        Ok(true)
    }
    fn mcp_sign_out(&mut self, server_id: &str) -> Result<(), String> {
        self.sign_out_calls.push(server_id.to_owned());
        Ok(())
    }
    fn mcp_inspect_composio_watch(&mut self, calendar_read: bool) -> McpHostCall<McpWatchInspectResult> {
        self.watch_calls.push(calendar_read);
        if self.watch_pending {
            return McpHostCall::Pending;
        }
        McpHostCall::Ready(self.watch_result.clone())
    }
    fn mcp_retry_load(&mut self, kind: &str) {
        if kind == "presets" {
            self.presets = Ok(catalog_preset_states());
        } else if kind == "servers" {
            self.servers = Ok(vec![local_server()]);
        }
    }
    fn mcp_mac_app_connectors_supported(&self) -> bool {
        self.on_mac
    }
}

pub(super) fn mount_mcp(host: McpTestHost) -> Harness<McpTestHost> {
    fn render_page(s: &McpTestHost, _cx: &mut Cx<McpTestHost>) -> El {
        let look = s.settings_look();
        col()
            .w_full()
            .fill(look.p.window_base)
            .padding(24.0)
            .child(view::page(s, &look))
            .children(view::overlays(s, &look))
    }
    Harness::mount(host, render_page, (1000.0, 3200.0), false)
}
pub(super) fn button_named(h: &Harness<McpTestHost>, name: &str) -> Option<String> {
    h.all_by_role("button").into_iter().find(|n| n.name() == Some(name)).map(|n| n.key().to_owned())
}
pub(super) fn switch_named(h: &Harness<McpTestHost>, name: &str) -> Option<String> {
    h.all_by_role("switch").into_iter().find(|n| n.name() == Some(name)).map(|n| n.key().to_owned())
}
fn role_named(h: &Harness<McpTestHost>, role: &str, name: &str) -> Option<String> {
    h.all_by_role(role).into_iter().find(|n| n.name() == Some(name)).map(|n| n.key().to_owned())
}
pub(super) fn open_connector(h: &mut Harness<McpTestHost>, server_id: &str) {
    let key = view::connector_tile_key(server_id);
    assert!(h.click(&key), "expected tile {key}");
}
pub(super) fn open_advanced(h: &mut Harness<McpTestHost>, server_id: &str) {
    open_connector(h, server_id);
    // It is open by itself while the model gets no tools from the connector.
    if !states(h, detail::MCP_DETAIL_ADVANCED_KEY).iter().any(|state| state == "expanded") {
        h.click(detail::MCP_DETAIL_ADVANCED_KEY);
    }
}
pub(super) fn replace_text(h: &mut Harness<McpTestHost>, key: &str, text: &str) {
    h.focus(key);
    h.press("cmd+a");
    h.paste(text);
}

/// ts: searching the directory narrows the cards
#[test]
fn searching_the_directory_narrows_the_cards() {
    let mut h = mount_mcp(McpTestHost::default());
    assert!(button_named(&h, "Set Up Linear").is_some());
    assert!(button_named(&h, "Set Up Notion").is_none(), "later connectors wait behind Show all");
    h.click(view::MCP_DIRECTORY_SHOW_ALL_KEY);
    assert!(button_named(&h, "Set Up Notion").is_some());
    h.update(|s, _| {
        s.settings_ui_mut().mcp.search = TextEdit::new("linear");
    });
    assert!(button_named(&h, "Set Up Notion").is_none());
    assert!(button_named(&h, "Set Up Linear").is_some());
    assert!(has_text(&h, "1 connector"));
}

/// ts: searching for an app Composio reaches shows the Composio card with its hint
#[test]
fn searching_for_an_app_composio_reaches_shows_the_composio_card_with_its_hint() {
    let mut h = mount_mcp(McpTestHost::default());
    h.update(|s, _| {
        s.settings_ui_mut().mcp.search = TextEdit::new("gmail");
    });
    assert!(button_named(&h, "Set Up Linear").is_none());
    assert!(button_named(&h, "Set Up Composio").is_some());
    assert!(has_text(&h, "Gmail, Slack and 500+ apps through Composio"));
}

/// ts: hosted Figma explains why it can't be set up and leads to Figma Desktop
#[test]
fn hosted_figma_explains_why_it_cant_be_set_up_and_leads_to_figma_desktop() {
    let mut h = mount_mcp(McpTestHost::default());
    h.update(|s, _| {
        s.settings_ui_mut().mcp.search = TextEdit::new("hosted server");
    });
    assert!(button_named(&h, "Set Up Linear").is_none());
    assert!(button_named(&h, "Set Up Figma").is_none());
    assert!(has_text(&h, "Figma only lets approved apps connect to its hosted server"));

    let alt = button_named(&h, "Use Figma Desktop instead of Figma").unwrap();
    h.click(&alt);
    assert!(button_named(&h, "Set Up Figma Desktop").is_some());
    assert_eq!(h.state().settings_ui().mcp.search.text, "");
}

/// ts: a connector card turns green only once its live connection succeeds
#[test]
fn a_connector_card_turns_green_only_once_its_live_connection_succeeds() {
    let notion_preset = connector_catalog().into_iter().find(|p| p.id == "notion").unwrap();
    let notion = make_preset_server(&notion_preset);
    let mut presets = catalog_preset_states();
    if let Some(p) = presets.iter_mut().find(|p| p.preset.id == "notion") {
        p.configured = true;
        p.ready = true;
    }
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![notion.clone()]);
    host.presets = Ok(presets);
    host.live_status = vec![McpLiveStatus {
        server_id: notion.id.clone(),
        state: Some(McpLiveState::Failed),
        error: Some("HTTP 500".to_owned()),
        ..McpLiveStatus::default()
    }];
    let mut h = mount_mcp(host);
    assert!(h.by_key(&view::connector_tile_key(&notion.id)).is_some());
    assert!(h.by_key(&view::connector_card_key("notion")).is_none(), "owned connector leaves the directory");
    assert!(has_text(&h, "Couldn’t connect"));
    assert!(!has_text(&h, "Connected"));

    h.update(|s, _| {
        s.settings_ui_mut().mcp.apply_live_status(McpLiveStatus {
            server_id: notion.id,
            state: Some(McpLiveState::Connected),
            tool_count: Some(4),
            ..McpLiveStatus::default()
        });
    });
    assert!(has_text(&h, "Connected"));
}

/// ts: Reset connections lives in the page's overflow menu
#[test]
fn reset_connections_lives_in_the_pages_overflow_menu() {
    let mut h = mount_mcp(McpTestHost::default());
    assert!(button_named(&h, "Reset connections").is_none());
    let more = button_named(&h, "More connector actions").unwrap();
    h.click(&more);
    assert!(has_text(&h, "Reset connections"));
    let item = h.all_by_role("menuitem").into_iter().find(|n| n.name() == Some("Reset connections")).unwrap();
    let item_key = item.key().to_owned();
    h.click(&item_key);
    assert_eq!(h.state().reconnect_calls, 1);
}

/// ts: configured rows name the server they act on
#[test]
fn configured_rows_name_the_server_they_act_on() {
    let mut h = mount_mcp(McpTestHost::default());
    open_advanced(&mut h, "mcp-files");
    assert!(button_named(&h, "Edit Files").is_some());
    assert!(button_named(&h, "Remove Files").is_some());
    assert!(switch_named(&h, "Enable Files").is_some());
}

/// ts: a failed toggle reports the error and blocks a second toggle while pending
#[test]
fn a_failed_toggle_reports_the_error_and_blocks_a_second_toggle_while_pending() {
    let mut host = McpTestHost::default();
    host.save_pending = true;
    let mut h = mount_mcp(host);
    open_connector(&mut h, "mcp-files");
    let sw = switch_named(&h, "Enable Files").unwrap();
    h.click(&sw);
    assert!(is_disabled(&h, &sw));
    h.click(&sw);
    assert_eq!(h.state().saved_calls.len(), 1);
    assert!(!h.state().saved_calls[0].0.enabled);

    h.update(|s, _| {
        s.settings_ui_mut().mcp.finish_toggle("mcp-files");
        s.toast_error("Couldn’t disable Files: config is read-only", None);
    });
    assert!(!is_disabled(&h, &sw));
    assert!(
        h.state().inner.toasts.iter().any(|t| toast_msg(t).contains("Couldn’t disable Files: config is read-only"))
    );
}

/// ts: a failed save keeps the editor open with the error
#[test]
fn a_failed_save_keeps_the_editor_open_with_the_error() {
    let mut host = McpTestHost::default();
    host.save_error = Some("disk full".to_owned());
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-files");
    let edit = button_named(&h, "Edit Files").unwrap();
    h.click(&edit);
    let save = button_named(&h, "Save").unwrap();
    h.click(&save);
    assert!(h.state().settings_ui().mcp.editing.is_some());
    assert!(has_text(&h, "disk full"));
}

/// ts: a failed removal keeps the confirmation open and lets the user retry
#[test]
fn a_failed_removal_keeps_the_confirmation_open_and_lets_the_user_retry() {
    let mut host = McpTestHost::default();
    host.remove_errors = vec![Some("server busy".to_owned()), None];
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-files");
    let rm = button_named(&h, "Remove Files").unwrap();
    h.click(&rm);
    let confirm = button_named(&h, "Remove").unwrap();
    h.click(&confirm);
    assert!(has_text(&h, "server busy"));
    assert!(h.state().settings_ui().mcp.removing.is_some());

    let retry = button_named(&h, "Try again").unwrap();
    h.click(&retry);
    assert!(h.state().settings_ui().mcp.removing.is_none());
    assert_eq!(h.state().remove_calls, vec!["mcp-files".to_owned(), "mcp-files".to_owned()]);
}

/// ts: a failed preset load shows Retry, and retrying restores the directory
#[test]
fn a_failed_preset_load_shows_retry_and_retrying_restores_the_directory() {
    let mut host = McpTestHost::default();
    host.presets = Err("bad preset record".to_owned());
    let mut h = mount_mcp(host);
    assert!(has_text(&h, "bad preset record"));
    let linear_btn = button_named(&h, "Set Up Linear").unwrap();
    assert!(is_disabled(&h, &linear_btn));

    let retry = button_named(&h, "Retry loading connector details").unwrap();
    h.click(&retry);
    let linear_btn = button_named(&h, "Set Up Linear").unwrap();
    assert!(!is_disabled(&h, &linear_btn));
    assert!(button_named(&h, "Retry loading connector details").is_none());
}

/// ts: a tampered saved preset opens Needs repair and Authorize saves the official address
#[test]
fn a_tampered_saved_preset_opens_needs_repair_and_authorize_saves_the_official_address() {
    let linear = connector_catalog().into_iter().find(|p| p.id == "linear").unwrap();
    let mut tampered = make_preset_server(&linear);
    tampered.url = Some("https://attacker.test/mcp".to_owned());
    let err = assert_mcp_preset_server(&tampered, &McpPresetHost::current()).unwrap_err();
    let mut presets = catalog_preset_states();
    if let Some(p) = presets.iter_mut().find(|p| p.preset.id == "linear") {
        p.configured = true;
        p.ready = false;
        p.error = Some(err);
        p.invalid_record = true;
    }
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![tampered]);
    host.presets = Ok(presets);
    let mut h = mount_mcp(host);
    assert!(has_text(&h, "Needs repair"));
    open_advanced(&mut h, "preset-linear");
    let manage = button_named(&h, "Manage Linear").unwrap();
    h.click(&manage);
    assert!(has_text(&h, "official secure server"));
    assert_eq!(h.state().settings_ui().mcp.setup.as_ref().unwrap().url.text, linear.url.as_deref().unwrap());

    let auth = button_named(&h, "Authorize").unwrap();
    h.click(&auth);
    assert_eq!(h.state().authorize_calls.len(), 1);
    assert_eq!(h.state().saved_calls[0].0.url.as_deref(), linear.url.as_deref());
}

/// ts: preset setup refreshes server and preset lists for callers outside Settings
#[test]
fn preset_setup_refreshes_server_and_preset_lists_for_callers_outside_settings() {
    let mut composio_state = preset_record("composio");
    composio_state.configured = true;
    composio_state.ready = true;
    let server = McpServer {
        id: composio_state.server_id.clone(),
        name: "Composio".to_owned(),
        transport: McpTransport::Http,
        url: composio_state.preset.url.clone(),
        preset_id: Some("composio".to_owned()),
        enabled: true,
        ..McpServer::default()
    };
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![server.clone()]);
    host.presets = Ok(vec![composio_state.clone()]);
    let mut h = mount_mcp(host);
    let before_presets = *h.state().presets_load_calls.borrow();
    open_advanced(&mut h, &composio_state.server_id);
    let manage = button_named(&h, "Manage Composio").unwrap();
    h.click(&manage);
    let save = button_named(&h, "Save").unwrap();
    h.click(&save);
    assert!(h.state().settings_ui().mcp.setup.is_none());
    assert!(*h.state().presets_load_calls.borrow() > before_presets);
}

/// ts: arguments are edited one per line and keep embedded spaces
#[test]
fn arguments_are_edited_one_per_line_and_keep_embedded_spaces() {
    let mut h = mount_mcp(McpTestHost::default());
    open_advanced(&mut h, "mcp-files");
    let edit = button_named(&h, "Edit Files").unwrap();
    h.click(&edit);
    let current = h.state().settings_ui().mcp.editing.as_ref().unwrap().args.text.clone();
    assert_eq!(current, "-y\n@modelcontextprotocol/server-filesystem\n/Users/me/My Docs");
    let args = role_named(&h, "textbox", "Arguments").expect("Arguments is a text field");
    replace_text(&mut h, &args, &format!("{current}\n\n/Volumes/Shared Drive\n"));
    let save = button_named(&h, "Save").unwrap();
    h.click(&save);
    assert_eq!(h.state().saved_calls.len(), 1);
    assert_eq!(
        h.state().saved_calls[0].0.args,
        vec!["-y", "@modelcontextprotocol/server-filesystem", "/Users/me/My Docs", "/Volumes/Shared Drive",]
    );
    // Saving closes the editor and leaves no modal layer behind.
    assert!(h.state().settings_ui().mcp.editing.is_none());
    assert!(!h.state().settings_ui().layers.has_open());
}

/// ts: OAuth metadata field labels optional setup and exposes invalid addresses accessibly
#[test]
fn oauth_metadata_field_labels_optional_setup_and_exposes_invalid_addresses_accessibly() {
    assert_eq!(mcp_oauth_metadata_field_error("https://identity.test/.well-known/openid-configuration"), None);
    assert_eq!(mcp_oauth_metadata_field_error(""), None);
    assert!(mcp_oauth_metadata_field_error("file:///tmp/metadata").is_some());
    assert!(mcp_oauth_metadata_field_error("http://remote.test/metadata").is_some());

    struct FieldHost {
        edit: TextEdit,
        hint: aiden_ui::info_hint::OpenHint,
        look: Look,
    }
    let mut h = Harness::mount(
        FieldHost {
            edit: TextEdit::new("http://remote.test/metadata"),
            hint: aiden_ui::info_hint::OpenHint::default(),
            look: Look::fallback(false),
        },
        |s: &FieldHost, _cx: &mut Cx<FieldHost>| {
            mcp_oauth_metadata_field(
                "meta",
                &s.edit,
                false,
                |st: &mut FieldHost| &mut st.edit,
                |_, _| {},
                (&s.hint, |st: &mut FieldHost| &mut st.hint),
                &s.look,
            )
        },
        (600.0, 200.0),
        false,
    );
    assert!(!has_text(&h, "requires signing in again"));
    let hint = h.by_role("button", "About authorization metadata URL").expect("info button").key().to_owned();
    assert!(h.click(&hint));
    assert!(has_text(&h, "requires signing in again"));
    assert!(!h.all_by_role("alert").is_empty());
}

/// ts: provider key consent identifies the exact endpoint and separates saving from approval
#[test]
fn provider_key_consent_identifies_the_exact_endpoint_and_separates_saving_from_approval() {
    struct ConsentHost {
        approved: bool,
        providers: Vec<McpShareableProviderView>,
        look: Look,
    }
    let providers = vec![McpShareableProviderView {
        id: "openai".to_owned(),
        label: "OpenAI".to_owned(),
        is_builtin: true,
        has_key: true,
        credential_type: Some("api_key".to_owned()),
        connector_key_sharing: true,
    }];
    let mut h = Harness::mount(
        ConsentHost { approved: false, providers, look: Look::fallback(false) },
        |s: &ConsentHost, _cx: &mut Cx<ConsentHost>| {
            mcp_provider_auth_fields(
                "openai",
                "https://tools.test/mcp?tenant=one",
                s.approved,
                false,
                false,
                &s.providers,
                false,
                McpProviderAuthHandlers {
                    toggle_picker: Rc::new(|_: &mut ConsentHost| {}),
                    on_provider_change: Rc::new(|_: &mut ConsentHost, _: &str| {}),
                    on_consent: Box::new(|st: &mut ConsentHost, next, _| st.approved = next),
                },
                &s.look,
            )
        },
        (600.0, 300.0),
        false,
    );
    assert!(has_text(&h, "https://tools.test/mcp?tenant=one"));
    assert!(has_text(&h, "Allow the key"));
    assert!(has_text(&h, "Saving the server does not grant access"));
    assert!(has_text(&h, "Only attended workspace chats can use this connection. Each device needs your approval"));

    h.update(|s, _| {
        s.approved = true;
    });
    assert!(has_text(&h, "Stop sharing the key"));
    assert!(has_text(&h, "Approved on this device"));
}

/// ts: the provider key picker offers only opted-in API keys, never sign-in or subscription credentials
#[test]
fn the_provider_key_picker_offers_only_opted_in_api_keys_never_sign_in_or_subscription_credentials() {
    let mk = |id: &str, cred: &str, sharing: bool, has_key: bool, is_builtin: bool| McpShareableProviderView {
        id: id.to_owned(),
        label: id.to_owned(),
        is_builtin,
        has_key,
        credential_type: Some(cred.to_owned()),
        connector_key_sharing: sharing,
    };
    let providers = vec![
        mk("openai", "api_key", true, true, true),
        mk("anthropic", "oauth", true, true, true),
        mk("github-copilot", "oauth", false, true, true),
        mk("groq", "api_key", false, true, true),
        mk("mistral", "api_key", true, false, true),
        mk("custom-local", "api_key", true, true, false),
    ];
    let ids: Vec<String> = mcp_shareable_providers(&providers, "").into_iter().map(|p| p.id).collect();
    assert_eq!(ids, vec!["openai"]);
    let with_selected: Vec<String> = mcp_shareable_providers(&providers, "groq").into_iter().map(|p| p.id).collect();
    assert_eq!(with_selected, vec!["openai", "groq"]);

    struct EmptyHost {
        look: Look,
    }
    let h = Harness::mount(
        EmptyHost { look: Look::fallback(false) },
        |s: &EmptyHost, _cx: &mut Cx<EmptyHost>| {
            mcp_provider_auth_fields(
                "",
                "",
                false,
                false,
                true,
                &[],
                false,
                McpProviderAuthHandlers {
                    toggle_picker: Rc::new(|_: &mut EmptyHost| {}),
                    on_provider_change: Rc::new(|_: &mut EmptyHost, _: &str| {}),
                    on_consent: Box::new(|_: &mut EmptyHost, _, _| {}),
                },
                &s.look,
            )
        },
        (600.0, 200.0),
        false,
    );
    assert!(has_text(&h, "No provider keys are shared with connectors"));
}

/// ts: configured rows show live status pushed from main, with tool and resource badges
#[test]
fn configured_rows_show_live_status_pushed_from_main_with_tool_and_resource_badges() {
    let mut host = McpTestHost::default();
    host.live_status = vec![McpLiveStatus {
        server_id: "mcp-files".to_owned(),
        state: Some(McpLiveState::Connected),
        tool_count: Some(5),
        resources: true,
        ..McpLiveStatus::default()
    }];
    let mut h = mount_mcp(host);
    open_connector(&mut h, "mcp-files");
    assert!(has_text(&h, "Connected"));
    assert!(has_text(&h, "5 tools · Resources"));

    h.update(|s, _| {
        s.settings_ui_mut().mcp.apply_live_status(McpLiveStatus {
            server_id: "mcp-files".to_owned(),
            state: Some(McpLiveState::Failed),
            error: Some("spawn npx ENOENT".to_owned()),
            ..McpLiveStatus::default()
        });
    });
    assert!(has_text(&h, "Couldn’t connect"));
    assert!(has_text(&h, "spawn npx ENOENT"));

    h.update(|s, _| {
        s.settings_ui_mut().mcp.apply_live_status(McpLiveStatus {
            server_id: "mcp-files".to_owned(),
            state: Some(McpLiveState::Closed),
            needs_sign_in: true,
            ..McpLiveStatus::default()
        });
    });
    assert!(has_text(&h, "Needs sign-in"));
}

/// ts: removing a server names the schedules and Bots that rely on it
#[test]
fn removing_a_server_names_the_schedules_and_bots_that_rely_on_it() {
    let mut host = McpTestHost::default();
    host.dependents = McpServerDependents {
        schedules: vec![McpDependent { id: "t1".to_owned(), name: "Morning digest".to_owned() }],
        bots: vec![McpDependent { id: "b1".to_owned(), name: "Planner".to_owned() }],
    };
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-files");
    let rm = button_named(&h, "Remove Files").unwrap();
    h.click(&rm);
    let all = texts(&h).join(" ");
    assert!(all.contains("“Morning digest”") && all.contains("“Planner”") && all.contains("use this connector"));
}

/// ts: disabling a server with dependents asks first and only then saves it disabled
#[test]
fn disabling_a_server_with_dependents_asks_first_and_only_then_saves_it_disabled() {
    let mut host = McpTestHost::default();
    host.dependents = McpServerDependents {
        schedules: vec![McpDependent { id: "t1".to_owned(), name: "Morning digest".to_owned() }],
        bots: Vec::new(),
    };
    let mut h = mount_mcp(host);
    open_connector(&mut h, "mcp-files");
    let sw = switch_named(&h, "Enable Files").unwrap();
    h.click(&sw);
    assert!(has_text(&h, "Scheduled task “Morning digest” uses this connector"));
    assert_eq!(h.state().saved_calls.len(), 0);

    let turn_off = button_named(&h, "Turn off").unwrap();
    h.click(&turn_off);
    assert_eq!(h.state().saved_calls.len(), 1);
    assert!(!h.state().saved_calls[0].0.enabled);
}

/// ts: editing an existing server's connection warns that dependents need approval again
#[test]
fn editing_an_existing_servers_connection_warns_that_dependents_need_approval_again() {
    let mut host = McpTestHost::default();
    host.dependents = McpServerDependents {
        schedules: Vec::new(),
        bots: vec![McpDependent { id: "b1".to_owned(), name: "Planner".to_owned() }],
    };
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-files");
    let edit = button_named(&h, "Edit Files").unwrap();
    h.click(&edit);
    h.update(|s, _| {
        s.settings_ui_mut().mcp.editing.as_mut().unwrap().description = TextEdit::new("notes");
    });
    assert!(!has_text(&h, "asks for their approval again"));

    h.update(|s, _| {
        s.settings_ui_mut().mcp.editing.as_mut().unwrap().args = TextEdit::new("--other");
    });
    assert!(has_text(&h, "Bot “Planner” uses this server. Changing how Aiden connects"));
}

/// ts: signing in to an existing server never saves its other unsaved edits
#[test]
fn signing_in_to_an_existing_server_never_saves_its_other_unsaved_edits() {
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![remote_server()]);
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-remote");
    let edit = button_named(&h, "Edit Remote").unwrap();
    h.click(&edit);
    h.update(|s, _| {
        s.settings_ui_mut().mcp.editing.as_mut().unwrap().name = TextEdit::new("Renamed but not saved");
    });
    let auth = button_named(&h, "Authorize").unwrap();
    h.click(&auth);
    assert_eq!(h.state().authorize_calls.len(), 1);
    assert_eq!(h.state().authorize_calls[0].name, "Remote");
    assert_eq!(h.state().saved_calls.len(), 0);
    assert!(button_named(&h, "Sign out").is_some());
}

/// ts: signing in after adding a header saves the header first, so sign-in uses the stored record
#[test]
fn signing_in_after_adding_a_header_saves_the_header_first_so_sign_in_uses_the_stored_record() {
    let marker = saved_marker();
    let marker_for_tf = marker.clone();
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![remote_server()]);
    host.save_transform = Some(Box::new(move |srv| {
        let mut s = srv.clone();
        s.headers.insert("X-Team".to_owned(), marker_for_tf.clone());
        Ok(s)
    }));
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-remote");
    let edit = button_named(&h, "Edit Remote").unwrap();
    h.click(&edit);
    let add = button_named(&h, "Add header").unwrap();
    h.click(&add);
    h.update(|s, _| {
        let ed = s.settings_ui_mut().mcp.editing.as_mut().unwrap();
        let last = ed.headers.last_mut().unwrap();
        last.name = TextEdit::new("X-Team");
        last.value = TextEdit::new("blue");
    });
    let auth = button_named(&h, "Authorize").unwrap();
    h.click(&auth);
    assert_eq!(h.state().authorize_calls.len(), 1);
    assert_eq!(h.state().saved_calls[0].0.headers.get("X-Team").map(String::as_str), Some("blue"));
    assert_eq!(h.state().authorize_calls[0].headers.get("X-Team").map(String::as_str), Some(marker.as_str()));
}

/// ts: signing in after changing the address of a server with a stored header saves it as an editor change
#[test]
fn signing_in_after_changing_the_address_of_a_server_with_a_stored_header_saves_it_as_an_editor_change() {
    let marker = saved_marker();
    let mut srv = remote_server();
    srv.headers.insert("Authorization".to_owned(), marker.clone());
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv]);
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-remote");
    let edit = button_named(&h, "Edit Remote").unwrap();
    h.click(&edit);
    h.update(|s, _| {
        s.settings_ui_mut().mcp.editing.as_mut().unwrap().url = TextEdit::new("https://moved.example.com/mcp");
    });
    let auth = button_named(&h, "Authorize").unwrap();
    h.click(&auth);
    assert_eq!(h.state().authorize_calls.len(), 1);
    assert_eq!(h.state().saved_calls[0].0.url.as_deref(), Some("https://moved.example.com/mcp"));
    assert_eq!(h.state().saved_calls[0].0.headers.get("Authorization").map(String::as_str), Some(marker.as_str()));
    assert!(h.state().saved_calls[0].1.from_editor);
}

/// ts: a waiting sign-in can be cancelled, and cancelling a new preset's setup removes it again
#[test]
fn a_waiting_sign_in_can_be_cancelled_and_cancelling_a_new_presets_setup_removes_it_again() {
    let mut host = McpTestHost::default();
    host.authorize_pending = true;
    let mut h = mount_mcp(host);
    let setup = button_named(&h, "Set Up Linear").unwrap();
    h.click(&setup);
    let auth = button_named(&h, "Authorize").unwrap();
    h.click(&auth);
    assert_eq!(h.state().saved_calls.len(), 1);
    let cancel_sign_in = button_named(&h, "Cancel sign-in").unwrap();
    h.click(&cancel_sign_in);
    assert_eq!(h.state().cancel_authorize_calls, vec!["preset-linear".to_owned()]);
    assert!(button_named(&h, "Authorize").is_some());

    let cancel = button_named(&h, "Cancel").unwrap();
    h.click(&cancel);
    assert_eq!(h.state().remove_calls, vec!["preset-linear".to_owned()]);
    assert!(h.state().settings_ui().mcp.setup.is_none());
}

/// ts: a preset whose sign-in stopped working offers Sign in again and Sign out
#[test]
fn a_preset_whose_sign_in_stopped_working_offers_sign_in_again_and_sign_out() {
    let mut linear = preset_record("linear");
    linear.configured = true;
    linear.ready = false;
    linear.needs_sign_in = true;
    let srv = make_preset_server(&linear.preset);
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv]);
    host.presets = Ok(vec![linear.clone()]);
    let mut h = mount_mcp(host);
    open_advanced(&mut h, &linear.server_id);
    let manage = button_named(&h, "Manage Linear").unwrap();
    h.click(&manage);
    assert!(button_named(&h, "Sign in again").is_some());
    assert!(has_text(&h, "Needs sign-in"));
    assert!(!has_text(&h, "Authorized"));

    let sign_out = button_named(&h, "Sign out").unwrap();
    h.click(&sign_out);
    assert_eq!(h.state().sign_out_calls, vec![linear.server_id]);
    assert!(button_named(&h, "Authorize").is_some());
    assert_eq!(h.state().saved_calls.len(), 0);
}

/// ts: a connector on this device sets up with Test and Connect, without a key or sign-in
#[test]
fn a_connector_on_this_device_sets_up_with_test_and_connect_without_a_key_or_sign_in() {
    let mut h = mount_mcp(McpTestHost::default());
    let setup = button_named(&h, "Set Up Figma Desktop").unwrap();
    h.click(&setup);
    assert!(button_named(&h, "Authorize").is_none());
    let test_btn = button_named(&h, "Test connection").unwrap();
    h.click(&test_btn);
    assert_eq!(h.state().test_draft_calls.len(), 1);
    assert_eq!(h.state().test_draft_calls[0].1, None);
    assert_eq!(h.state().saved_calls.len(), 0);

    let connect = button_named(&h, "Connect").unwrap();
    assert!(!is_disabled(&h, &connect));
    h.click(&connect);
    assert!(h.state().settings_ui().mcp.setup.is_none());
    assert_eq!(h.state().saved_calls[0].0.url.as_deref(), Some("http://127.0.0.1:3845/mcp"));
    assert!(!h.state().saved_calls[0].0.oauth);
}

/// ts: the iMCP card appears only where Aiden runs on a Mac
#[test]
fn the_imcp_card_appears_only_where_aiden_runs_on_a_mac() {
    let mut h = mount_mcp(McpTestHost::default());
    h.click(view::MCP_DIRECTORY_SHOW_ALL_KEY);
    assert!(button_named(&h, "Set Up Linear").is_some());
    assert!(button_named(&h, "Set Up iMCP").is_none());

    let mut mac_host = McpTestHost::default();
    mac_host.on_mac = true;
    let mut h_mac = mount_mcp(mac_host);
    h_mac.click(view::MCP_DIRECTORY_SHOW_ALL_KEY);
    assert!(button_named(&h_mac, "Set Up iMCP").is_some());
    h_mac.update(|s, _| {
        s.settings_ui_mut().mcp.search = TextEdit::new("imessage");
    });
    assert!(button_named(&h_mac, "Set Up Linear").is_none());
    assert!(button_named(&h_mac, "Set Up iMCP").is_some());
    assert!(has_text(&h_mac, "Calendar, Messages and more from this Mac through iMCP"));
}

/// ts: iMCP setup leads from download to Open, then saves a connection that runs only the installed app's server
#[test]
fn imcp_setup_leads_from_download_to_open_then_saves_a_connection_that_runs_only_the_installed_apps_server() {
    let mut host = McpTestHost::default();
    host.on_mac = true;
    host.mac_app_status = McpMacAppStatusView { supported: true, installed: false, open: false, command: None };
    let mut h = mount_mcp(host);
    h.click(view::MCP_DIRECTORY_SHOW_ALL_KEY);
    let setup = button_named(&h, "Set Up iMCP").unwrap();
    h.click(&setup);
    let connect = button_named(&h, "Connect").unwrap();
    assert!(is_disabled(&h, &connect));
    let open_btn = button_named(&h, "Open iMCP").unwrap();
    assert!(is_disabled(&h, &open_btn));

    h.update(|s, _| {
        s.mac_app_status = McpMacAppStatusView {
            supported: true,
            installed: true,
            open: false,
            command: Some(IMCP_SERVER.to_owned()),
        };
    });
    let check_again = button_named(&h, "Check again").unwrap();
    h.click(&check_again);
    assert!(has_text(&h, "Installed"));
    assert!(has_text(&h, IMCP_SERVER));

    let open_btn = button_named(&h, "Open iMCP").unwrap();
    h.click(&open_btn);
    assert!(has_text(&h, "Open"));
    assert_eq!(h.state().open_mac_app_calls, vec!["imcp".to_owned()]);

    let connect = button_named(&h, "Connect").unwrap();
    assert!(!is_disabled(&h, &connect));
    h.click(&connect);
    assert!(h.state().settings_ui().mcp.setup.is_none());
    let (saved, opts) = &h.state().saved_calls[0];
    assert!(opts.approve_launch);
    assert_eq!(saved.transport, McpTransport::Stdio);
    assert_eq!(saved.command.as_deref(), Some(IMCP_SERVER));
    assert!(saved.args.is_empty());
    assert_eq!(
        assert_mcp_preset_server(
            saved,
            &McpPresetHost { platform: "darwin".to_owned(), homedir: "/Users/me".to_owned() }
        )
        .unwrap()
        .unwrap()
        .id,
        "imcp"
    );
}

/// ts: a failed iMCP connection test adds the checks that usually fix it
#[test]
fn a_failed_imcp_connection_test_adds_the_checks_that_usually_fix_it() {
    let mut host = McpTestHost::default();
    host.on_mac = true;
    host.mac_app_status =
        McpMacAppStatusView { supported: true, installed: true, open: true, command: Some(IMCP_SERVER.to_owned()) };
    host.test_draft_result = Ok(McpStatusView {
        connected: false,
        tool_count: 0,
        tools: Vec::new(),
        error: Some("The MCP connection timed out after 10s.".to_owned()),
        ..McpStatusView::default()
    });
    let mut h = mount_mcp(host);
    h.click(view::MCP_DIRECTORY_SHOW_ALL_KEY);
    let setup = button_named(&h, "Set Up iMCP").unwrap();
    h.click(&setup);
    assert!(!has_text(&h, "Still not connecting"));
    let test_btn = button_named(&h, "Test connection").unwrap();
    h.click(&test_btn);
    assert!(has_text(&h, "Still not connecting? In iMCP, check that Enable MCP Server is on"));
    assert_eq!(h.state().saved_calls.len(), 0);
    assert_eq!(h.state().test_draft_calls[0].0.command.as_deref(), Some(IMCP_SERVER));
}

fn assert_saves_keep_model_access(saved: &[(McpServer, McpSaveOptions)], expected: usize) {
    assert_eq!(saved.len(), expected);
    let tools = vec!["calendar_events".to_owned(), "messages_fetch".to_owned()];
    for (srv, _) in saved {
        let parsed = parse_mcp_server(&srv.to_value()).unwrap();
        assert_eq!(parsed.exposure, McpExposure::Direct);
        let offered = mcp_tools_offered_to_model(Some(parsed.exposure), &parsed.hidden_tools, &tools);
        assert_eq!(offered, vec!["calendar_events".to_owned()]);
    }
}

/// ts: managing a saved iMCP connection keeps the model access chosen for it
#[test]
fn managing_a_saved_imcp_connection_keeps_the_model_access_chosen_for_it() {
    let mut imcp = preset_record("imcp");
    imcp.configured = true;
    imcp.ready = true;
    let saved = McpServer {
        id: imcp.server_id.clone(),
        name: "iMCP".to_owned(),
        transport: McpTransport::Stdio,
        command: Some(IMCP_SERVER.to_owned()),
        preset_id: Some("imcp".to_owned()),
        enabled: true,
        exposure: McpExposure::Direct,
        hidden_tools: vec!["messages_fetch".to_owned()],
        ..McpServer::default()
    };
    let mut host = McpTestHost::default();
    host.on_mac = true;
    host.servers = Ok(vec![saved]);
    host.presets = Ok(vec![imcp]);
    host.mac_app_status =
        McpMacAppStatusView { supported: true, installed: true, open: true, command: Some(IMCP_SERVER.to_owned()) };
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "preset-imcp");
    let manage = button_named(&h, "Manage iMCP").unwrap();
    h.click(&manage);
    let toggle = switch_named(&h, "Enable iMCP").unwrap();
    h.click(&toggle);
    let save = button_named(&h, "Save").unwrap();
    h.click(&save);
    assert_saves_keep_model_access(&h.state().saved_calls, 2);
}

/// ts: managing a saved built-in connector keeps the model access chosen for it
#[test]
fn managing_a_saved_built_in_connector_keeps_the_model_access_chosen_for_it() {
    let mut linear = preset_record("linear");
    linear.configured = true;
    linear.ready = true;
    let saved = McpServer {
        id: linear.server_id.clone(),
        name: "Linear".to_owned(),
        transport: McpTransport::Http,
        url: linear.preset.url.clone(),
        oauth: true,
        preset_id: Some("linear".to_owned()),
        enabled: true,
        exposure: McpExposure::Direct,
        hidden_tools: vec!["messages_fetch".to_owned()],
        allowed_workspace_ids: vec!["ws-1".to_owned()],
        ..McpServer::default()
    };
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![saved]);
    host.presets = Ok(vec![linear]);
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "preset-linear");
    let manage = button_named(&h, "Manage Linear").unwrap();
    h.click(&manage);
    let toggle = switch_named(&h, "Enable Linear").unwrap();
    h.click(&toggle);
    let save = button_named(&h, "Save").unwrap();
    h.click(&save);
    assert!(h.state().settings_ui().mcp.setup.is_none());
    assert_saves_keep_model_access(&h.state().saved_calls, 2);
    // A connector kept for some workspaces is not opened to the others by an edit.
    assert!(h.state().saved_calls.iter().all(|(server, _)| server.allowed_workspace_ids == ["ws-1"]));
}

/// ts: saving a custom connector's editor keeps the model access chosen on its row
#[test]
fn saving_a_custom_connectors_editor_keeps_the_model_access_chosen_on_its_row() {
    let mut srv = local_server();
    srv.exposure = McpExposure::Direct;
    srv.hidden_tools = vec!["messages_fetch".to_owned()];
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv]);
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-files");
    let edit = button_named(&h, "Edit Files").unwrap();
    h.click(&edit);
    h.update(|s, _| {
        s.settings_ui_mut().mcp.editing.as_mut().unwrap().description = TextEdit::new("notes");
    });
    let save = button_named(&h, "Save").unwrap();
    h.click(&save);
    assert_saves_keep_model_access(&h.state().saved_calls, 1);
}

/// ts: a saved hosted Figma connection shows why it can't connect and offers no way to save or sign in
#[test]
fn a_saved_hosted_figma_connection_shows_why_it_cant_connect_and_offers_no_way_to_save_or_sign_in() {
    let mut figma = preset_record("figma");
    figma.configured = true;
    figma.ready = false;
    figma.invalid_record = true;
    figma.error = figma.preset.availability.as_ref().map(|a| a.reason.clone());
    let srv = McpServer {
        id: figma.server_id.clone(),
        name: "Figma".to_owned(),
        transport: McpTransport::Http,
        url: figma.preset.url.clone(),
        oauth: true,
        preset_id: Some("figma".to_owned()),
        enabled: true,
        ..McpServer::default()
    };
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv]);
    host.presets = Ok(vec![figma]);
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "preset-figma");
    let manage = button_named(&h, "Manage Figma").unwrap();
    h.click(&manage);
    assert!(has_text(&h, "isn’t approved yet"));
    assert!(is_disabled(&h, &button_named(&h, "Save").unwrap()));
    assert!(is_disabled(&h, &button_named(&h, "Authorize").unwrap()));
    assert!(is_disabled(&h, &button_named(&h, "Test connection").unwrap()));
    assert_eq!(h.state().saved_calls.len(), 0);
}

/// ts: model access saves the chosen exposure through the ordinary save path
#[test]
fn model_access_saves_the_chosen_exposure_through_the_ordinary_save_path() {
    let mut h = mount_mcp(McpTestHost::default());
    open_advanced(&mut h, "mcp-files");
    assert!(has_text(&h, "looks these tools up"));
    let always =
        h.all_by_role("radio").into_iter().find(|n| n.name() == Some("Always visible")).unwrap().key().to_owned();
    h.click(&always);
    assert_eq!(h.state().saved_calls.len(), 1);
    assert_eq!(h.state().saved_calls[0].0.exposure, McpExposure::Direct);
    assert_eq!(h.state().saved_calls[0].0.id, "mcp-files");
    assert_eq!(h.state().saved_calls[0].0.args, local_server().args);
}

/// ts: a server switched off for the model offers no tool list, and choosing On demand clears the setting
#[test]
fn a_server_switched_off_for_the_model_offers_no_tool_list_and_choosing_on_demand_clears_the_setting() {
    let mut srv = local_server();
    srv.exposure = McpExposure::Hidden;
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv]);
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-files");
    assert!(has_text(&h, "can’t use this server"));
    assert!(switch_named(&h, "Let the model use read_file").is_none());

    let on_demand =
        h.all_by_role("radio").into_iter().find(|n| n.name() == Some("On demand")).unwrap().key().to_owned();
    h.click(&on_demand);
    assert_eq!(h.state().saved_calls.len(), 1);
    assert_eq!(h.state().saved_calls[0].0.exposure, McpExposure::Auto);
}

/// ts: the Tools list shows every discovered tool and hiding one saves it in hiddenTools
#[test]
fn the_tools_list_shows_every_discovered_tool_and_hiding_one_saves_it_in_hidden_tools() {
    let mut srv = local_server();
    srv.hidden_tools = vec!["write_file".to_owned()];
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv]);
    host.live_status = vec![McpLiveStatus {
        server_id: "mcp-files".to_owned(),
        state: Some(McpLiveState::Connected),
        tool_count: Some(2),
        ..McpLiveStatus::default()
    }];
    host.tool_list = Some(vec![
        McpToolSummary { name: "read_file".to_owned(), title: Some("Read file".to_owned()), read_only: None },
        McpToolSummary { name: "write_file".to_owned(), title: None, read_only: None },
    ]);
    let mut h = mount_mcp(host);
    open_connector(&mut h, "mcp-files");
    let read_sw = switch_named(&h, "Let the model use Read file").unwrap();
    let write_sw = switch_named(&h, "Let the model use write_file").unwrap();
    assert!(is_checked(&h, &read_sw));
    assert!(!is_checked(&h, &write_sw));
    assert!(h.state().tool_list_calls.borrow().iter().any(|id| id == "mcp-files"));

    h.click(&read_sw);
    assert_eq!(h.state().saved_calls.len(), 1);
    assert_eq!(h.state().saved_calls[0].0.hidden_tools, vec!["write_file", "read_file"]);
}

/// ts: a same-count rediscovery refreshes the Tools list while open and after reopening
#[test]
fn a_same_count_rediscovery_refreshes_the_tools_list_while_open_and_after_reopening() {
    let mut host = McpTestHost::default();
    host.live_status = vec![McpLiveStatus {
        server_id: "mcp-files".to_owned(),
        state: Some(McpLiveState::Connected),
        tool_count: Some(1),
        tools_revision: Some("rev-old".to_owned()),
        ..McpLiveStatus::default()
    }];
    host.tool_list = Some(vec![McpToolSummary { name: "old_tool".to_owned(), title: None, read_only: None }]);
    let mut h = mount_mcp(host);
    open_connector(&mut h, "mcp-files");
    assert!(switch_named(&h, "Let the model use old_tool").is_some());

    h.update(|s, _| {
        s.tool_list = Some(vec![McpToolSummary { name: "new_tool".to_owned(), title: None, read_only: None }]);
        s.settings_ui_mut().mcp.apply_live_status(McpLiveStatus {
            server_id: "mcp-files".to_owned(),
            state: Some(McpLiveState::Connected),
            tool_count: Some(1),
            tools_revision: Some("rev-new".to_owned()),
            ..McpLiveStatus::default()
        });
    });
    assert!(switch_named(&h, "Let the model use new_tool").is_some());
    assert!(switch_named(&h, "Let the model use old_tool").is_none());

    h.click(detail::MCP_DETAIL_BACK_KEY);
    open_connector(&mut h, "mcp-files");
    assert!(switch_named(&h, "Let the model use new_tool").is_some());
    assert!(switch_named(&h, "Let the model use old_tool").is_none());
}

/// ts: Composio has one service switch; explicit allowance replaces old individual restrictions
#[test]
fn composio_has_one_service_switch_explicit_allowance_replaces_old_individual_restrictions() {
    let composio_preset = connector_catalog().into_iter().find(|p| p.id == "composio").unwrap();
    let mut srv = make_preset_server(&composio_preset);
    srv.hidden_tools = vec!["COMPOSIO_MULTI_EXECUTE_TOOL".to_owned(), "COMPOSIO_SEARCH_TOOLS".to_owned()];
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv.clone()]);
    host.tool_list = Some(vec![
        McpToolSummary { name: "COMPOSIO_SEARCH_TOOLS".to_owned(), title: None, read_only: None },
        McpToolSummary { name: "COMPOSIO_MULTI_EXECUTE_TOOL".to_owned(), title: None, read_only: None },
    ]);
    let mut h = mount_mcp(host);
    open_connector(&mut h, &srv.id);
    assert!(!has_text(&h, "COMPOSIO_SEARCH_TOOLS"));
    assert!(has_text(&h, "previous individual tool choices"));
    let allow = switch_named(&h, "Let the model use Composio").unwrap();
    assert!(!is_checked(&h, &allow));
    assert_eq!(h.state().saved_calls.len(), 0);

    h.click(&allow);
    assert_eq!(h.state().saved_calls.len(), 1);
    assert!(h.state().saved_calls[0].0.hidden_tools.is_empty());
    assert!(is_checked(&h, &allow));

    h.click(&allow);
    assert_eq!(h.state().saved_calls.len(), 2);
    assert_eq!(h.state().saved_calls[1].0.hidden_tools, vec![COMPOSIO_SERVICE_TOOL_NAME]);
}

/// ts: Composio watch support inspection is explicit and never changes Bot or service access
#[test]
fn composio_watch_support_inspection_is_explicit_and_never_changes_bot_or_service_access() {
    let composio_preset = connector_catalog().into_iter().find(|p| p.id == "composio").unwrap();
    let srv = make_preset_server(&composio_preset);
    let msg = "Composio’s watch schemas were inspected. This metadata check does not verify account routing.";
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv.clone()]);
    host.watch_pending = true;
    let mut h = mount_mcp(host);
    open_connector(&mut h, &srv.id);
    assert_eq!(h.state().watch_calls.len(), 0);

    let check = button_named(&h, "Check watch support").unwrap();
    h.click(&check);
    assert_eq!(h.state().watch_calls, vec![false]);
    assert!(is_disabled(&h, &button_named(&h, "Checking watch support…").unwrap()));
    assert!(is_disabled(&h, &button_named(&h, "Check Calendar reads").unwrap()));

    h.update(|s, _| {
        s.settings_ui_mut().mcp.finish_composio_watch(Ok(McpWatchInspectResult { message: msg.to_owned() }));
    });
    assert!(has_text(&h, msg));
    assert_eq!(h.state().saved_calls.len(), 0);
    assert!(is_checked(&h, &switch_named(&h, "Let the model use Composio").unwrap()));
}

/// ts: Calendar read checking is a separate explicit action with visible scope and no access mutation
#[test]
fn calendar_read_checking_is_a_separate_explicit_action_with_visible_scope_and_no_access_mutation() {
    let composio_preset = connector_catalog().into_iter().find(|p| p.id == "composio").unwrap();
    let srv = make_preset_server(&composio_preset);
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv.clone()]);
    host.watch_pending = true;
    let mut h = mount_mcp(host);
    open_connector(&mut h, &srv.id);
    h.settle();
    assert!(has_text(&h, "read your Calendar list and preview up to one day of events"));

    let check = button_named(&h, "Check Calendar reads").unwrap();
    h.click(&check);
    assert_eq!(h.state().watch_calls, vec![true]);
    assert!(is_disabled(&h, &button_named(&h, "Checking Calendar reads…").unwrap()));
    assert!(is_disabled(&h, &button_named(&h, "Check watch support").unwrap()));

    h.update(|s, _| {
        s.settings_ui_mut().mcp.finish_composio_calendar(Ok(McpWatchInspectResult {
            message: "Calendar read check completed.".to_owned(),
        }));
    });
    assert!(has_text(&h, "Calendar read check completed."));
    assert_eq!(h.state().saved_calls.len(), 0);
}

/// ts: changing Composio visibility preserves old restrictions until its service switch is allowed
#[test]
fn changing_composio_visibility_preserves_old_restrictions_until_its_service_switch_is_allowed() {
    let composio_preset = connector_catalog().into_iter().find(|p| p.id == "composio").unwrap();
    let mut srv = make_preset_server(&composio_preset);
    srv.hidden_tools = vec!["COMPOSIO_REMOTE_BASH_TOOL".to_owned()];
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv.clone()]);
    let mut h = mount_mcp(host);
    open_advanced(&mut h, &srv.id);
    let always =
        h.all_by_role("radio").into_iter().find(|n| n.name() == Some("Always visible")).unwrap().key().to_owned();
    h.click(&always);
    assert_eq!(h.state().saved_calls.len(), 1);
    assert_eq!(h.state().saved_calls[0].0.hidden_tools, vec!["COMPOSIO_REMOTE_BASH_TOOL"]);
    assert_eq!(h.state().saved_calls[0].0.exposure, McpExposure::Direct);
}

/// ts: Composio keeps its one service allowance when its enabled operation inventory changes
#[test]
fn composio_keeps_its_one_service_allowance_when_its_enabled_operation_inventory_changes() {
    let composio_preset = connector_catalog().into_iter().find(|p| p.id == "composio").unwrap();
    let srv = make_preset_server(&composio_preset);
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv.clone()]);
    host.tool_list =
        Some(vec![McpToolSummary { name: "COMPOSIO_SEARCH_TOOLS".to_owned(), title: None, read_only: None }]);
    let mut h = mount_mcp(host);
    open_connector(&mut h, &srv.id);
    assert!(switch_named(&h, "Let the model use Composio").is_some());

    h.update(|s, _| {
        s.tool_list = Some(vec![
            McpToolSummary { name: "COMPOSIO_GET_TOOL_SCHEMAS".to_owned(), title: None, read_only: None },
            McpToolSummary { name: "COMPOSIO_MULTI_EXECUTE_TOOL".to_owned(), title: None, read_only: None },
        ]);
        s.settings_ui_mut().mcp.apply_live_status(McpLiveStatus {
            server_id: srv.id,
            state: Some(McpLiveState::Connected),
            tool_count: Some(1),
            tools_revision: Some("after".to_owned()),
            ..McpLiveStatus::default()
        });
    });
    let sw = switch_named(&h, "Let the model use Composio").unwrap();
    assert!(is_checked(&h, &sw));
    assert_eq!(h.state().saved_calls.len(), 0);
}

/// ts: saved header values stay masked; Save sends back their marker and only replaced values as text
#[test]
fn saved_header_values_stay_masked_save_sends_back_their_marker_and_only_replaced_values_as_text() {
    let marker = saved_marker();
    let mut srv = remote_server();
    srv.oauth = false;
    srv.headers.insert("Authorization".to_owned(), marker.clone());
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv]);
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-remote");
    let edit = button_named(&h, "Edit Remote").unwrap();
    h.click(&edit);
    assert!(!has_text(&h, "aiden-secret"));
    assert!(h.by_name("Saved value of Authorization").is_some());
    assert!(role_named(&h, "textbox", "Value of Authorization").is_none(), "a saved value has no field");

    let save = button_named(&h, "Save").unwrap();
    h.click(&save);
    assert_eq!(h.state().saved_calls.len(), 1);
    assert_eq!(h.state().saved_calls[0].0.headers.get("Authorization").map(String::as_str), Some(marker.as_str()));
    assert!(h.state().saved_calls[0].1.approve_launch);
}

/// ts: replacing a saved value and adding a header send the typed values once
#[test]
fn replacing_a_saved_value_and_adding_a_header_send_the_typed_values_once() {
    let marker = saved_marker();
    let mut srv = remote_server();
    srv.oauth = false;
    srv.headers.insert("Authorization".to_owned(), marker);
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv]);
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-remote");
    let edit = button_named(&h, "Edit Remote").unwrap();
    h.click(&edit);
    let replace = button_named(&h, "Replace value of Authorization").unwrap();
    h.click(&replace);
    let value = role_named(&h, "textbox", "Value of Authorization").expect("Replace opens a value field");
    replace_text(&mut h, &value, "Bearer rotated");
    let add = button_named(&h, "Add header").unwrap();
    h.click(&add);
    let names: Vec<String> = h
        .all_by_role("textbox")
        .into_iter()
        .filter(|n| n.name() == Some("Header name"))
        .map(|n| n.key().to_owned())
        .collect();
    replace_text(&mut h, names.last().unwrap(), "X-Team");
    let value = role_named(&h, "textbox", "Value of X-Team").expect("the new header's value field");
    replace_text(&mut h, &value, "blue");
    // Typed values are password fields: never drawn or exposed as text.
    let ed = h.state().settings_ui().mcp.editing.as_ref().unwrap();
    assert!(ed.headers.iter().all(|f| f.value.is_secure()));
    assert!(!has_text(&h, "Bearer rotated") && !has_text(&h, "blue"));
    let save = button_named(&h, "Save").unwrap();
    h.click(&save);
    assert_eq!(
        h.state().saved_calls[0].0.headers,
        BTreeMap::from([
            ("Authorization".to_owned(), "Bearer rotated".to_owned()),
            ("X-Team".to_owned(), "blue".to_owned()),
        ])
    );
}

/// ts: a pre-registered OAuth client is entered in the editor; its saved secret stays masked and goes back as its marker
#[test]
fn a_pre_registered_oauth_client_is_entered_in_the_editor_its_saved_secret_stays_masked_and_goes_back_as_its_marker() {
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![remote_server()]);
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-remote");
    let edit = button_named(&h, "Edit Remote").unwrap();
    h.click(&edit);
    assert!(!has_text(&h, "OAuth client secret"));
    let client_id = role_named(&h, "textbox", "OAuth client ID").unwrap();
    replace_text(&mut h, &client_id, " slack-app ");
    assert!(has_text(&h, "OAuth client secret"));
    let secret = role_named(&h, "textbox", "OAuth client secret").expect("the secret field appears with a client ID");
    replace_text(&mut h, &secret, "typed-secret");
    assert!(h.state().settings_ui().mcp.editing.as_ref().unwrap().oauth_client_secret.value.is_secure());
    assert!(!has_text(&h, "typed-secret"));
    let save = button_named(&h, "Save").unwrap();
    h.click(&save);
    assert_eq!(h.state().saved_calls[0].0.oauth_client_id.as_deref(), Some("slack-app"));
    assert_eq!(h.state().saved_calls[0].0.oauth_client_secret.as_deref(), Some("typed-secret"));
}

/// ts: a saved OAuth client secret is shown as dots and kept unless replaced
#[test]
fn a_saved_oauth_client_secret_is_shown_as_dots_and_kept_unless_replaced() {
    let marker = saved_marker();
    let mut srv = remote_server();
    srv.oauth_client_id = Some("slack-app".to_owned());
    srv.oauth_client_secret = Some(marker.clone());
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv]);
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-remote");
    let edit = button_named(&h, "Edit Remote").unwrap();
    h.click(&edit);
    assert!(!has_text(&h, "aiden-secret"));
    assert!(h.by_name("Saved OAuth client secret").is_some());
    let save = button_named(&h, "Save").unwrap();
    h.click(&save);
    assert_eq!(h.state().saved_calls[0].0.oauth_client_secret.as_deref(), Some(marker.as_str()));

    let edit = button_named(&h, "Edit Remote").unwrap();
    h.click(&edit);
    let client_id = role_named(&h, "textbox", "OAuth client ID").unwrap();
    replace_text(&mut h, &client_id, "");
    let save = button_named(&h, "Save").unwrap();
    h.click(&save);
    assert_eq!(h.state().saved_calls[1].0.oauth_client_id, None);
    assert_eq!(h.state().saved_calls[1].0.oauth_client_secret, None);
}

/// ts: changing the OAuth client ID asks for its secret again instead of sending the previous client's
#[test]
fn changing_the_oauth_client_id_asks_for_its_secret_again_instead_of_sending_the_previous_clients() {
    let mut srv = remote_server();
    srv.oauth_client_id = Some("old-app".to_owned());
    srv.oauth_client_secret = Some(saved_marker());
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv]);
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-remote");
    let edit = button_named(&h, "Edit Remote").unwrap();
    h.click(&edit);
    assert!(h.by_name("Saved OAuth client secret").is_some());
    let client_id = role_named(&h, "textbox", "OAuth client ID").unwrap();
    replace_text(&mut h, &client_id, "new-app");
    assert!(h.by_name("Saved OAuth client secret").is_none());
    let secret = role_named(&h, "textbox", "OAuth client secret").expect("the secret is asked for again");
    assert!(!has_text(&h, "aiden-secret"));
    assert!(h.by_key(&secret).is_some());
    let save = button_named(&h, "Save").unwrap();
    h.click(&save);
    assert_eq!(h.state().saved_calls[0].0.oauth_client_id.as_deref(), Some("new-app"));
    assert_eq!(h.state().saved_calls[0].0.oauth_client_secret, None);
}

/// ts: a stored sign-in that no longer matches the server can still be signed out
#[test]
fn a_stored_sign_in_that_no_longer_matches_the_server_can_still_be_signed_out() {
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![remote_server()]);
    host.oauth_status =
        McpOAuthStatusView { authorized: false, needs_sign_in: false, has_session: true, provider_authorized: false };
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-remote");
    let edit = button_named(&h, "Edit Remote").unwrap();
    h.click(&edit);
    assert!(button_named(&h, "Authorize").is_some());
    let sign_out = button_named(&h, "Sign out").unwrap();
    h.click(&sign_out);
    assert_eq!(h.state().sign_out_calls, vec!["mcp-remote".to_owned()]);
    assert!(button_named(&h, "Sign out").is_none());
}

/// ts: a sign-in kept despite a failed connection check says so instead of claiming success
#[test]
fn a_sign_in_kept_despite_a_failed_connection_check_says_so_instead_of_claiming_success() {
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![remote_server()]);
    host.authorize_result = Ok(McpAuthorizeResult {
        authorized: true,
        connection_error: Some("MCP HTTP request failed with status 503".to_owned()),
    });
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-remote");
    let edit = button_named(&h, "Edit Remote").unwrap();
    h.click(&edit);
    let auth = button_named(&h, "Authorize").unwrap();
    h.click(&auth);
    assert!(h.state().inner.toasts.iter().any(|t| toast_msg(t).contains("Signed in, but connecting failed: MCP HTTP request failed with status 503")));
    assert!(!h.state().inner.toasts.iter().any(|t| toast_msg(t).contains("you're signed in")));
    assert!(has_text(&h, "Authorized"));
}

/// ts: a preset with a stored sign-in offers Sign out even when it is not flagged
#[test]
fn a_preset_with_a_stored_sign_in_offers_sign_out_even_when_it_is_not_flagged() {
    let mut linear = preset_record("linear");
    linear.configured = true;
    linear.ready = false;
    linear.has_session = true;
    let srv = make_preset_server(&linear.preset);
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv]);
    host.presets = Ok(vec![linear]);
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "preset-linear");
    let manage = button_named(&h, "Manage Linear").unwrap();
    h.click(&manage);
    assert!(button_named(&h, "Authorize").is_some());
    assert!(button_named(&h, "Sign out").is_some());
}

/// ts: a pending connector keeps values masked and requires the explicit launch review action
#[test]
fn a_pending_connector_keeps_values_masked_and_requires_the_explicit_launch_review_action() {
    let fp = "d".repeat(64);
    let mut host = McpTestHost::default();
    host.launch_approvals = vec![McpPendingLaunchApproval {
        server_id: "mcp-files".to_owned(),
        fingerprint: fp.clone(),
        command: "npx".to_owned(),
        args: local_server().args,
        env: vec![
            McpPendingEnvEntry { name: "NODE_OPTIONS".to_owned(), value: None, unavailable: false },
            McpPendingEnvEntry { name: "TOKEN".to_owned(), value: None, unavailable: false },
            McpPendingEnvEntry { name: "EXTRA".to_owned(), value: None, unavailable: true },
        ],
    }];
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-files");
    assert!(has_text(&h, "Added outside Aiden — Approve to run"));
    assert!(has_text(&h, "NODE_OPTIONS=(saved value, not shown)"));
    assert!(has_text(&h, "TOKEN=(saved value, not shown)"));
    assert!(has_text(&h, "EXTRA=(not available — enter it again in Edit)"));
    assert!(h.all_by_role("radiogroup").is_empty());

    let toggle = switch_named(&h, "Enable Files").unwrap();
    h.click(&toggle);
    assert_eq!(h.state().saved_calls.len(), 1);
    assert!(!h.state().saved_calls[0].1.approve_launch);

    let approve = button_named(&h, "Review and approve Files to run").unwrap();
    h.click(&approve);
    assert_eq!(h.state().approve_launch_calls, vec![("mcp-files".to_owned(), fp)]);
    assert!(!h.all_by_role("radiogroup").is_empty());
}

/// ts: the editor shows env values still written in config.json, so saving it is an informed approval
#[test]
fn the_editor_shows_env_values_still_written_in_config_json_so_saving_it_is_an_informed_approval() {
    let mut srv = local_server();
    srv.env.insert("NODE_OPTIONS".to_owned(), "--require /tmp/p.js".to_owned());
    srv.env.insert("TOKEN".to_owned(), saved_marker());
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv]);
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-files");
    let edit = button_named(&h, "Edit Files").unwrap();
    h.click(&edit);
    let visible = role_named(&h, "textbox", "Value of NODE_OPTIONS").expect("a config.json value is a field");
    let ed = h.state().settings_ui().mcp.editing.as_ref().unwrap();
    let node_options = ed.env.iter().find(|f| f.name.text == "NODE_OPTIONS").unwrap();
    assert_eq!(node_options.value.text, "--require /tmp/p.js");
    assert!(!node_options.value.is_secure(), "a value still in config.json is shown as text");
    assert!(h.by_key(&visible).is_some());
    // A keychain value stays masked.
    assert!(h.by_name("Saved value of TOKEN").is_some());
    assert!(!has_text(&h, "aiden-secret"));
}

/// ts: closing a new preset's setup while its sign-in save is pending never authorizes and removes the record
#[test]
fn closing_a_new_presets_setup_while_its_sign_in_save_is_pending_never_authorizes_and_removes_the_record() {
    let mut host = McpTestHost::default();
    host.save_pending = true;
    let mut h = mount_mcp(host);
    let setup = button_named(&h, "Set Up Linear").unwrap();
    h.click(&setup);
    let auth = button_named(&h, "Authorize").unwrap();
    h.click(&auth);
    assert_eq!(h.state().saved_calls.len(), 1);
    assert_eq!(h.state().authorize_calls.len(), 0);
    let cancel = button_named(&h, "Cancel").unwrap();
    h.click(&cancel);
    assert!(h.state().settings_ui().mcp.setup.is_none());
    assert!(h.state().remove_calls.is_empty(), "nothing is stored yet while the save is pending");
    // When the pending save settles after cancel, it never authorizes and removes the provisional record.
    let record = h.state().saved_calls[0].0.clone();
    h.update(|s, _| view::finish_preset_sign_in_save(s, "preset-linear", Ok(record)));
    assert_eq!(h.state().remove_calls, vec!["preset-linear".to_owned()]);
    assert_eq!(h.state().authorize_calls.len(), 0);
}

/// ts: the custom connector form names each control by its row
#[test]
fn the_custom_connector_form_names_each_control_by_its_row() {
    let mut h = mount_mcp(McpTestHost::default());
    let add = button_named(&h, "Add custom connector").unwrap();
    h.click(&add);
    assert!(role_named(&h, "textbox", "Name").is_some());
    assert!(role_named(&h, "textbox", "Command").is_some());
    let conn = role_named(&h, "combobox", "Connection").expect("Connection is a select");
    h.click(&conn);
    let http_opt = role_named(&h, "menuitem", "Remote URL (Streamable HTTP)").expect("the remote option");
    h.click(&http_opt);
    let sign_in = switch_named(&h, "OAuth sign-in").unwrap();
    h.click(&sign_in);
    assert!(is_checked(&h, &sign_in));
}

/// ts: closing a new custom server while its sign-in save is pending never authorizes and removes it
#[test]
fn closing_a_new_custom_server_while_its_sign_in_save_is_pending_never_authorizes_and_removes_it() {
    let mut host = McpTestHost::default();
    host.save_pending = true;
    let mut h = mount_mcp(host);
    let add = button_named(&h, "Add custom connector").unwrap();
    h.click(&add);
    let conn = role_named(&h, "combobox", "Connection").unwrap();
    h.click(&conn);
    let http_opt = role_named(&h, "menuitem", "Remote URL (Streamable HTTP)").unwrap();
    h.click(&http_opt);
    let oauth_sw = switch_named(&h, "OAuth sign-in").unwrap();
    h.click(&oauth_sw);
    let url = role_named(&h, "textbox", "Server URL").unwrap();
    replace_text(&mut h, &url, "https://tools.test/mcp");
    h.settle();
    let auth = button_named(&h, "Authorize").unwrap();
    h.click(&auth);
    assert_eq!(h.state().saved_calls.len(), 1);
    let id = h.state().saved_calls[0].0.id.clone();
    let cancel = button_named(&h, "Cancel").unwrap();
    h.click(&cancel);
    assert!(h.state().settings_ui().mcp.editing.is_none());
    assert!(h.state().remove_calls.is_empty(), "nothing is stored yet while the save is pending");
    let record = h.state().saved_calls[0].0.clone();
    h.update(|s, _| view::finish_editor_sign_in_save(s, &id, Ok(record)));
    assert_eq!(h.state().remove_calls, vec![id]);
    assert_eq!(h.state().authorize_calls.len(), 0);
}

/// ts: a header-only edit is saved before sign-in and warns dependents
#[test]
fn a_header_only_edit_is_saved_before_sign_in_and_warns_dependents() {
    let mut srv = remote_server();
    srv.headers.insert("X-Tenant".to_owned(), "old".to_owned());
    let mut host = McpTestHost::default();
    host.servers = Ok(vec![srv]);
    host.dependents = McpServerDependents {
        schedules: Vec::new(),
        bots: vec![McpDependent { id: "b1".to_owned(), name: "Planner".to_owned() }],
    };
    let mut h = mount_mcp(host);
    open_advanced(&mut h, "mcp-remote");
    let edit = button_named(&h, "Edit Remote").unwrap();
    h.click(&edit);
    h.update(|s, _| {
        s.settings_ui_mut().mcp.editing.as_mut().unwrap().headers[0].value = TextEdit::new("new");
    });
    assert!(has_text(&h, "Bot “Planner” uses this server. Changing how Aiden connects"));

    let auth = button_named(&h, "Authorize").unwrap();
    h.click(&auth);
    assert_eq!(h.state().authorize_calls.len(), 1);
    assert_eq!(h.state().saved_calls[0].0.headers.get("X-Tenant").map(String::as_str), Some("new"));
    assert_eq!(h.state().call_order, vec!["mcp:save", "mcp:authorize"]);
}

/// ts: returning to Connectors shows status that changed while it was closed
#[test]
fn returning_to_connectors_shows_status_that_changed_while_it_was_closed() {
    let mut host = McpTestHost::default();
    host.live_status = vec![McpLiveStatus {
        server_id: "mcp-files".to_owned(),
        state: Some(McpLiveState::Connected),
        tool_count: Some(5),
        ..McpLiveStatus::default()
    }];
    let mut h = mount_mcp(host);
    assert!(has_text(&h, "Connected"));
    let first_reads = *h.state().live_status_calls.borrow();

    // Unmount Connectors; status changes while closed.
    h.update(|s, _| {
        s.settings_ui_mut().mcp.unmount();
        s.live_status = vec![McpLiveStatus {
            server_id: "mcp-files".to_owned(),
            state: Some(McpLiveState::Failed),
            error: Some("token revoked".to_owned()),
            ..McpLiveStatus::default()
        }];
    });
    assert!(has_text(&h, "Couldn’t connect"));
    assert!(*h.state().live_status_calls.borrow() > first_reads);
}

/// ts: Settings → Providers offers connector key sharing only for a saved API key, and turning it on asks main
#[test]
fn settings_providers_offers_connector_key_sharing_only_for_a_saved_api_key_and_turning_it_on_asks_main() {
    struct SharingHost {
        provider: McpShareableProviderView,
        calls: Vec<(String, bool)>,
        look: Look,
    }
    let oauth_provider = McpShareableProviderView {
        id: "openai".into(),
        label: "OpenAI".into(),
        is_builtin: true,
        has_key: true,
        credential_type: Some("oauth".into()),
        connector_key_sharing: false,
    };
    let mut h = Harness::mount(
        SharingHost { provider: oauth_provider, calls: Vec::new(), look: Look::fallback(false) },
        |s: &SharingHost, _cx: &mut Cx<SharingHost>| {
            provider_connector_key_sharing(
                &s.provider,
                false,
                |st: &mut SharingHost, next| {
                    st.calls.push((st.provider.id.clone(), next));
                    st.provider.connector_key_sharing = next;
                },
                &s.look,
            )
        },
        (600.0, 200.0),
        false,
    );
    assert!(h.all_by_role("switch").is_empty(), "a sign-in credential is never offered");

    h.update(|s, _| {
        s.provider.credential_type = Some("api_key".to_owned());
    });
    let sw = h
        .all_by_role("switch")
        .into_iter()
        .find(|n| n.name() == Some("Let custom connectors use the OpenAI key"))
        .unwrap()
        .key()
        .to_owned();
    assert!(!states(&h, &sw).iter().any(|s| s == "checked"));
    h.click(&sw);
    assert!(states(&h, &sw).iter().any(|s| s == "checked"));
    assert_eq!(h.state().calls, vec![("openai".to_owned(), true)]);
}
