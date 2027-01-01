//! port-of: renderer/components/settings/web-search-settings.test.tsx

use std::cell::Cell;
use std::collections::BTreeMap;

use aiden_core::Platform;
use aiden_feature_settings::web_search::{
    ADD_ROUTE_SELECT_KEY, BROWSE_PROVIDERS_KEY, BROWSER_HEADING_KEY, BROWSER_SEARCH_KEY, DETAIL_HEADING_KEY,
    DIALOG_ENDPOINT_INPUT_KEY, DIALOG_KEY_INPUT_KEY, EXISTING_AUTH_MODEL_SELECT_KEY, FIXED_PROVIDER_SELECT_KEY,
    MASTER_SWITCH_KEY, MORE_PROVIDERS_TOGGLE_KEY, ROUTING_TOGGLE_KEY, SETUP_DIALOG_KEY, WebFetchSettingsDoc,
    WebFetchSnapshot, WebSearchExistingAuthModelView, WebSearchExistingAuthOptionView, WebSearchExistingAuthStatusView,
    WebSearchExistingAuthView, WebSearchProviderView, WebSearchRouteReadinessView, WebSearchSnapshot, ensure_loaded,
    page, route_for_selection,
};
use aiden_feature_settings::{Look, SettingsHost, SettingsUi};
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_rune_test::Harness;
use aiden_settings_core::{SettingsCapabilities, SettingsSection};
use aiden_web::search::registry::{
    Capability, ConfigurationStatus, CostClass, CredentialKind, CredentialMode, ProviderConfig, ReleaseState,
    RouteEntry, Selection, WebSearchSettings,
};
use rune::{Cx, El, col};

use crate::{has_text, states, texts};

fn provider(
    id: &str,
    label: &str,
    credential_kind: CredentialKind,
    cost_class: CostClass,
    config_status: ConfigurationStatus,
    ready: bool,
) -> WebSearchProviderView {
    WebSearchProviderView {
        id: id.to_owned(),
        label: label.to_owned(),
        description: format!("{label} search."),
        credential_kind,
        cost_class,
        capabilities: vec![Capability::Search],
        privacy_url: format!("https://{id}.example/privacy"),
        terms_url: format!("https://{id}.example/terms"),
        adapter_version: 1,
        release_state: ReleaseState::Shipped,
        explicit_only: false,
        automatic_by_default: false,
        configuration_status: config_status,
        ready,
        configured_credential_modes: if config_status == ConfigurationStatus::Configured {
            vec![CredentialMode::ApiKey]
        } else {
            Vec::new()
        },
    }
}

fn default_providers() -> Vec<WebSearchProviderView> {
    let mut exa =
        provider("exa", "Exa", CredentialKind::None, CostClass::BuiltInFree, ConfigurationStatus::NotRequired, true);
    exa.automatic_by_default = true;
    let brave = provider(
        "brave",
        "Brave Search",
        CredentialKind::ApiKey,
        CostClass::Paid,
        ConfigurationStatus::Configured,
        true,
    );
    let serper =
        provider("serper", "Serper", CredentialKind::ApiKey, CostClass::Quota, ConfigurationStatus::NeedsSetup, false);
    let ddg = provider(
        "duckduckgo",
        "DuckDuckGo",
        CredentialKind::None,
        CostClass::ProviderFree,
        ConfigurationStatus::NotRequired,
        true,
    );
    let jina = provider(
        "jina",
        "Jina",
        CredentialKind::OptionalApiKey,
        CostClass::ProviderFree,
        ConfigurationStatus::NotRequired,
        true,
    );
    let searxng = provider(
        "searxng",
        "SearXNG",
        CredentialKind::Endpoint,
        CostClass::SelfHosted,
        ConfigurationStatus::NeedsSetup,
        false,
    );
    let mut openai =
        provider("openai", "OpenAI", CredentialKind::ApiKey, CostClass::Quota, ConfigurationStatus::NeedsSetup, false);
    openai.capabilities = vec![Capability::Search, Capability::ExistingProviderAuth];
    let mut kagi_exp = provider(
        "kagi",
        "Kagi Experimental",
        CredentialKind::None,
        CostClass::ProviderFree,
        ConfigurationStatus::NotRequired,
        true,
    );
    kagi_exp.release_state = ReleaseState::Experimental;
    vec![exa, brave, serper, ddg, jina, searxng, openai, kagi_exp]
}

fn default_selection() -> Selection {
    Selection::Automatic {
        route: vec![
            RouteEntry::new("exa", CredentialMode::Anonymous),
            RouteEntry::new("brave", CredentialMode::ApiKey),
        ],
        fallback_on: vec!["transient".to_owned(), "quota".to_owned()],
    }
}

struct WebSearchTestHost {
    ui: SettingsUi,
    providers: Vec<WebSearchProviderView>,
    selection: Selection,
    enabled: bool,
    provider_config: BTreeMap<String, ProviderConfig>,
    existing_auth: WebSearchExistingAuthView,
    bots_enabled: bool,
    get_failures: Cell<usize>,
    fail_channels: BTreeMap<String, String>,
    calls: std::cell::RefCell<Vec<(String, String)>>,
    navigated: Vec<String>,
    opened_urls: Vec<String>,
}

impl WebSearchTestHost {
    fn new() -> Self {
        Self {
            ui: SettingsUi::new(SettingsSection::Websearch, 1100.0),
            providers: default_providers(),
            selection: default_selection(),
            enabled: true,
            provider_config: BTreeMap::new(),
            existing_auth: WebSearchExistingAuthView::default(),
            bots_enabled: false,
            get_failures: Cell::new(0),
            fail_channels: BTreeMap::new(),
            calls: std::cell::RefCell::new(Vec::new()),
            navigated: Vec::new(),
            opened_urls: Vec::new(),
        }
    }

    fn snapshot(&self) -> WebSearchSnapshot {
        let route = route_for_selection(&self.selection);
        let route_readiness = route
            .iter()
            .map(|entry| {
                let pr = self.providers.iter().find(|p| p.id == entry.provider_id);
                WebSearchRouteReadinessView {
                    provider_id: entry.provider_id.clone(),
                    ready: pr.is_some_and(|p| p.ready),
                    configuration_status: pr.map(|p| p.configuration_status).unwrap_or(ConfigurationStatus::Invalid),
                }
            })
            .collect();
        let settings = WebSearchSettings {
            enabled: self.enabled,
            selection: self.selection.clone(),
            provider_config: self.provider_config.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        };
        WebSearchSnapshot {
            settings,
            providers: self.providers.clone(),
            selection: self.selection.clone(),
            route,
            route_readiness,
            existing_auth: self.existing_auth.clone(),
        }
    }

    fn guard(&self, channel: &str) -> Result<(), String> {
        if let Some(msg) = self.fail_channels.get(channel) {
            return Err(msg.clone());
        }
        Ok(())
    }

    fn calls_to(&self, channel: &str) -> Vec<String> {
        self.calls.borrow().iter().filter(|(c, _)| c == channel).map(|(_, arg)| arg.clone()).collect()
    }

    fn mutation_channels(&self) -> Vec<String> {
        self.calls
            .borrow()
            .iter()
            .filter(|(c, _)| c.starts_with("webSearch:") && c != "webSearch:get" && c != "webSearch:pages:get")
            .map(|(c, _)| c.clone())
            .collect()
    }
}

impl AppEnv for WebSearchTestHost {
    fn platform(&self) -> Platform {
        Platform::MacOs
    }
    fn now_ms(&self) -> i64 {
        1_000_000
    }
}
impl AppFeedback for WebSearchTestHost {
    fn toast(&mut self, _: &str, _: Option<&str>) {}
    fn toast_success(&mut self, _: &str, _: Option<&str>) {}
    fn toast_error(&mut self, _: &str, _: Option<&str>) {}
}
impl AppOverlays for WebSearchTestHost {}

impl SettingsHost for WebSearchTestHost {
    fn settings_ui(&self) -> &SettingsUi {
        &self.ui
    }
    fn settings_ui_mut(&mut self) -> &mut SettingsUi {
        &mut self.ui
    }
    fn settings_look(&self) -> Look {
        Look::fallback(false)
    }
    fn settings_capabilities(&self) -> SettingsCapabilities {
        SettingsCapabilities::electron(true, true, true, true, true)
    }
    fn viewport_width(&self) -> f32 {
        1100.0
    }
    fn settings_viewport_height(&self) -> f32 {
        2400.0
    }
    fn leave_settings(&mut self, _tx: &mut rune::Tx) {}
    fn app_settings(&self) -> Option<&aiden_settings_core::AppSettings> {
        None
    }
    fn save_settings(&mut self, _: &aiden_json::Value) -> Result<(), String> {
        Ok(())
    }
    fn appearance_config(&self) -> Option<&aiden_theme::AppearanceConfig> {
        None
    }
    fn preview_appearance(&mut self, _: &aiden_theme::AppearanceConfig) {}
    fn save_appearance(&mut self, _: &aiden_theme::AppearanceConfig) -> Result<(), String> {
        Ok(())
    }
    fn system_dark(&self) -> bool {
        false
    }
    fn request_theme_source(&mut self, _: aiden_theme::AppearanceMode) {}
    fn sidebar_view(&self) -> aiden_feature_settings::SidebarView {
        aiden_feature_settings::SidebarView::Projects
    }
    fn set_sidebar_view(&mut self, _: aiden_feature_settings::SidebarView) {}
    fn usable_model(&self) -> Option<bool> {
        None
    }
    fn app_info(&self) -> aiden_feature_settings::AppInfoState {
        aiden_feature_settings::AppInfoState::Loading
    }
    fn check_for_updates(&mut self) -> Result<aiden_updater::AppUpdateCheckOutcome, String> {
        Err("disabled".to_owned())
    }
    fn open_external(&mut self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn reopen_onboarding(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn usage_data_status(&self) -> Option<aiden_feature_settings::UsageDataStatus> {
        None
    }
    fn set_usage_data_enabled(&mut self, _: bool) -> Result<(), String> {
        Ok(())
    }
    fn web_search_bots_enabled(&self) -> bool {
        self.bots_enabled
    }
    fn web_search_navigate_grants(&mut self, target: &str, _tx: &mut rune::Tx) {
        self.navigated.push(target.to_owned());
    }
    fn web_search_open_url(&mut self, url: &str) {
        self.opened_urls.push(url.to_owned());
    }
    fn web_search_snapshot(&self) -> Result<WebSearchSnapshot, String> {
        self.calls.borrow_mut().push(("webSearch:get".to_owned(), String::new()));
        let rem = self.get_failures.get();
        if rem > 0 {
            self.get_failures.set(rem - 1);
            return Err("catalog unreadable".to_owned());
        }
        Ok(self.snapshot())
    }
    fn web_search_set_enabled(&mut self, enabled: bool) -> Result<WebSearchSnapshot, String> {
        self.calls.borrow_mut().push(("webSearch:setEnabled".to_owned(), enabled.to_string()));
        self.guard("webSearch:setEnabled")?;
        self.enabled = enabled;
        Ok(self.snapshot())
    }
    fn web_search_set_selection(&mut self, selection: &Selection) -> Result<WebSearchSnapshot, String> {
        self.calls.borrow_mut().push(("webSearch:setSelection".to_owned(), format!("{selection:?}")));
        self.guard("webSearch:setSelection")?;
        self.selection = selection.clone();
        Ok(self.snapshot())
    }
    fn web_search_set_automatic_route(&mut self, route: &[RouteEntry]) -> Result<WebSearchSnapshot, String> {
        self.calls.borrow_mut().push(("webSearch:setAutomaticRoute".to_owned(), format!("{route:?}")));
        self.guard("webSearch:setAutomaticRoute")?;
        let fallback_on = match &self.selection {
            Selection::Automatic { fallback_on, .. } => fallback_on.clone(),
            Selection::Fixed { .. } => vec!["transient".to_owned(), "quota".to_owned()],
        };
        self.selection = Selection::Automatic { route: route.to_vec(), fallback_on };
        Ok(self.snapshot())
    }
    fn web_search_set_provider_config(
        &mut self,
        provider_id: &str,
        config: &ProviderConfig,
    ) -> Result<WebSearchSnapshot, String> {
        self.calls.borrow_mut().push(("webSearch:setProviderConfig".to_owned(), format!("{provider_id}:{config:?}")));
        self.guard("webSearch:setProviderConfig")?;
        self.provider_config.insert(provider_id.to_owned(), config.clone());
        if let Some(pr) = self.providers.iter_mut().find(|p| p.id == provider_id) {
            pr.configuration_status = ConfigurationStatus::Configured;
            pr.ready = true;
        }
        Ok(self.snapshot())
    }
    fn web_search_set_credential(&mut self, provider_id: &str, key: &str) -> Result<WebSearchSnapshot, String> {
        self.calls.borrow_mut().push(("webSearch:setCredential".to_owned(), format!("{provider_id}:{key}")));
        self.guard("webSearch:setCredential")?;
        if let Some(pr) = self.providers.iter_mut().find(|p| p.id == provider_id) {
            pr.configuration_status = ConfigurationStatus::Configured;
            pr.ready = true;
            pr.configured_credential_modes = vec![CredentialMode::ApiKey];
        }
        Ok(self.snapshot())
    }
    fn web_search_remove_credential(&mut self, provider_id: &str) -> Result<WebSearchSnapshot, String> {
        self.calls.borrow_mut().push(("webSearch:removeCredential".to_owned(), provider_id.to_owned()));
        self.guard("webSearch:removeCredential")?;
        if let Some(pr) = self.providers.iter_mut().find(|p| p.id == provider_id) {
            pr.configuration_status = ConfigurationStatus::NeedsSetup;
            pr.ready = false;
            pr.configured_credential_modes.clear();
        }
        Ok(self.snapshot())
    }
    fn web_search_consent_existing_auth(
        &mut self,
        source_provider_id: &str,
        model_id: &str,
    ) -> Result<WebSearchSnapshot, String> {
        self.calls
            .borrow_mut()
            .push(("webSearch:existingAuth:consent".to_owned(), format!("{source_provider_id}:{model_id}")));
        self.guard("webSearch:existingAuth:consent")?;
        self.existing_auth.status = WebSearchExistingAuthStatusView {
            target_provider_id: "openai".to_owned(),
            state: "ready".to_owned(),
            configured: true,
            source_provider_id: Some(source_provider_id.to_owned()),
            model_id: Some(model_id.to_owned()),
        };
        Ok(self.snapshot())
    }
    fn web_search_revoke_existing_auth(&mut self) -> Result<WebSearchSnapshot, String> {
        self.calls.borrow_mut().push(("webSearch:existingAuth:revoke".to_owned(), String::new()));
        self.guard("webSearch:existingAuth:revoke")?;
        self.existing_auth.status = WebSearchExistingAuthStatusView::default();
        Ok(self.snapshot())
    }
    fn web_fetch_snapshot(&self) -> Option<WebFetchSnapshot> {
        Some(WebFetchSnapshot::from_settings(WebFetchSettingsDoc::default(), self.enabled, 0))
    }
}

fn mount(mut host: WebSearchTestHost) -> Harness<WebSearchTestHost> {
    ensure_loaded(&mut host);
    fn view(s: &WebSearchTestHost, _cx: &mut Cx<WebSearchTestHost>) -> El {
        let look = s.settings_look();
        col().w_full().h_full().fill(look.p.window_base).padding(24.0).child(page(s, &look))
    }
    Harness::mount(host, view, (1100.0, 2600.0), false)
}

fn open_routing(h: &mut Harness<WebSearchTestHost>) {
    assert!(h.click(ROUTING_TOGGLE_KEY));
}

fn open_browser(h: &mut Harness<WebSearchTestHost>) {
    assert!(h.click(BROWSE_PROVIDERS_KEY));
    assert!(h.by_key(BROWSER_HEADING_KEY).is_some());
}

fn open_provider_setup(h: &mut Harness<WebSearchTestHost>, provider_id: &str, label: &str) {
    open_browser(h);
    let label_owned = label.to_owned();
    h.update(|s, _| s.ui.web_search.search = rune::TextEdit::new(&label_owned));
    let row_key = format!("settings-web-search-provider-row-{provider_id}");
    assert!(h.click(&row_key));
    let cfg_key = format!("ws-configure-{provider_id}");
    assert!(h.click(&cfg_key));
    assert!(h.by_key(SETUP_DIALOG_KEY).is_some());
}

fn rendered_surface(h: &Harness<WebSearchTestHost>) -> String {
    let mut parts = texts(h);
    parts.push(h.a11y().to_string());
    parts.join("\n")
}

fn is_disabled(h: &Harness<WebSearchTestHost>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "disabled")
}

fn is_checked(h: &Harness<WebSearchTestHost>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "checked")
}

/// ts: settings read only the generic Web Search IPC seam and list only shipped providers
#[test]
fn settings_read_only_the_generic_web_search_ipc_seam_and_list_only_shipped_providers() {
    let mut h = mount(WebSearchTestHost::new());
    assert!(h.by_role("heading", "Web Search").is_some());
    assert_eq!(h.state().calls.borrow()[0].0, "webSearch:get");

    open_browser(&mut h);
    for label in ["Exa", "Brave Search", "Serper", "DuckDuckGo", "Jina", "SearXNG", "OpenAI"] {
        h.update(|s, _| s.ui.web_search.search = rune::TextEdit::new(label));
        assert!(has_text(&h, label), "{label} should be listed");
    }
    h.update(|s, _| s.ui.web_search.search = rune::TextEdit::new("Kagi"));
    assert!(!has_text(&h, "Kagi Experimental"));
    assert!(has_text(&h, "No shipped providers match"));
    assert!(
        h.state().calls.borrow().iter().all(|(c, _)| !c.starts_with("exa:")),
        "legacy Exa-only channels are not used"
    );
}

/// ts: a failed catalog read shows a request-free error with a working retry
#[test]
fn a_failed_catalog_read_shows_a_request_free_error_with_a_working_retry() {
    let host = WebSearchTestHost::new();
    host.get_failures.set(1);
    let mut h = mount(host);
    assert!(has_text(&h, "Web Search settings are unavailable"));
    assert!(has_text(&h, "No provider was contacted"));

    assert!(h.click("settings-web-search-retry"));
    assert!(h.by_role("heading", "Web Search").is_some());
    assert_eq!(h.state().calls_to("webSearch:get").len(), 2);
}

/// ts: the overview keeps enablement, recipients, readiness, and cost visible
#[test]
fn the_overview_keeps_enablement_recipients_readiness_and_cost_visible() {
    let mut h = mount(WebSearchTestHost::new());
    assert!(is_checked(&h, MASTER_SWITCH_KEY));
    assert!(has_text(&h, "No startup or background search occurs"));
    assert!(has_text(&h, "Available"));
    assert!(has_text(&h, "2/2 ready"));
    assert!(has_text(&h, "Exa → Brave Search"));
    assert!(has_text(&h, "May use provider quota or paid usage"));
    assert!(has_text(&h, "sent sequentially to Exa, Brave Search; Aiden never fans out"));

    assert!(h.click(MASTER_SWITCH_KEY));
    assert_eq!(h.state().calls_to("webSearch:setEnabled"), vec!["false"]);
    assert!(has_text(&h, "Web Search is off"));
    assert!(has_text(&h, "route and credentials are preserved"));
    assert!(!is_checked(&h, MASTER_SWITCH_KEY));
    assert!(has_text(&h, "Turned off"));
}

/// ts: a single-destination free route names its only recipient
#[test]
fn a_single_destination_free_route_names_its_only_recipient() {
    let mut host = WebSearchTestHost::new();
    host.selection = Selection::Automatic {
        route: vec![RouteEntry::new("exa", CredentialMode::Anonymous)],
        fallback_on: vec!["transient".to_owned(), "quota".to_owned()],
    };
    let h = mount(host);
    assert!(has_text(&h, "Free route"));
    assert!(has_text(&h, "may be sent to Exa only when search is used"));
}

/// ts: a route with no ready destination raises a fail-closed alert
#[test]
fn a_route_with_no_ready_destination_raises_a_fail_closed_alert() {
    let mut host = WebSearchTestHost::new();
    host.selection = Selection::Fixed { provider_id: "serper".to_owned(), credential_mode: CredentialMode::ApiKey };
    let h = mount(host);
    assert!(has_text(&h, "No listed provider is ready"));
    assert!(has_text(&h, "Searches fail closed"));
    assert!(has_text(&h, "0/1 ready"));
}

/// ts: routing options are a disclosure that switches between automatic and fixed policies
#[test]
fn routing_options_are_a_disclosure_that_switches_between_automatic_and_fixed_policies() {
    let mut h = mount(WebSearchTestHost::new());
    assert!(h.by_role("radiogroup", "Web Search routing policy").is_none());

    open_routing(&mut h);
    assert!(h.by_role("radiogroup", "Web Search routing policy").is_some());
    assert!(is_checked(&h, "settings-web-search-policy-automatic"));
    assert!(!is_checked(&h, "settings-web-search-policy-fixed"));

    assert!(h.click("settings-web-search-policy-fixed"));
    assert!(has_text(&h, "Fixed mode never falls back"));
    assert_eq!(h.state().calls_to("webSearch:setSelection").len(), 1);
    assert!(h.by_key(FIXED_PROVIDER_SELECT_KEY).is_some());
    assert!(h.by_role("list", "Ordered automatic Web Search route").is_none());

    assert!(h.click("settings-web-search-policy-automatic"));
    assert_eq!(h.state().calls_to("webSearch:setSelection").len(), 2);
    match &h.state().selection {
        Selection::Automatic { fallback_on, .. } => assert!(!fallback_on.is_empty()),
        other => panic!("expected Automatic, got {other:?}"),
    }
    assert!(h.by_role("list", "Ordered automatic Web Search route").is_some());
}

/// ts: the automatic route is an ordered list that reorders by button and Alt+Arrow
#[test]
fn the_automatic_route_is_an_ordered_list_that_reorders_by_button_and_alt_arrow() {
    let mut h = mount(WebSearchTestHost::new());
    open_routing(&mut h);
    assert!(h.by_role("list", "Ordered automatic Web Search route").is_some());
    assert!(is_disabled(&h, "ws-route-up-exa"));
    assert!(is_disabled(&h, "ws-route-down-brave"));

    assert!(h.click("ws-route-up-brave"));
    assert_eq!(h.state().calls_to("webSearch:setAutomaticRoute").len(), 1);
    assert_eq!(
        route_for_selection(&h.state().selection),
        vec![RouteEntry::new("brave", CredentialMode::ApiKey), RouteEntry::new("exa", CredentialMode::Anonymous)]
    );

    // Plain ArrowDown does not move the entry; only Alt+ArrowDown does.
    h.focus("settings-web-search-route-entry-brave");
    h.press("ArrowDown");
    assert_eq!(h.state().calls_to("webSearch:setAutomaticRoute").len(), 1);
    h.press("Alt+ArrowDown");
    assert_eq!(h.state().calls_to("webSearch:setAutomaticRoute").len(), 2);
    assert_eq!(
        route_for_selection(&h.state().selection),
        vec![RouteEntry::new("exa", CredentialMode::Anonymous), RouteEntry::new("brave", CredentialMode::ApiKey)]
    );

    // web-search-settings.test.tsx:587-597: the conditions are folded until asked for.
    assert!(!has_text(&h, "Temporary provider error"));
    assert!(h.click("settings-web-search-fallback-toggle"));
    assert!(has_text(&h, "Fallback conditions"));
    assert!(has_text(&h, "Temporary provider error"));
    assert!(has_text(&h, "Quota or rate limit"));
}

/// ts: removing a route entry keeps at least one destination
#[test]
fn removing_a_route_entry_keeps_at_least_one_destination() {
    let mut h = mount(WebSearchTestHost::new());
    open_routing(&mut h);

    assert!(h.click("ws-route-remove-exa"));
    assert!(has_text(&h, "Exa removed from the automatic route"));
    assert_eq!(route_for_selection(&h.state().selection), vec![RouteEntry::new("brave", CredentialMode::ApiKey)]);
    // The last one stays, stays reachable by keyboard, and says why.
    let remove = "ws-route-remove-brave";
    assert!(is_disabled(&h, remove));
    let reason = h.by_key(remove).and_then(|node| node.info.description.clone());
    assert_eq!(reason.as_deref(), Some("At least one destination is required"));
    h.focus(remove);
    assert_eq!(h.focused().as_deref(), Some(remove));
    h.click(remove);
    assert_eq!(route_for_selection(&h.state().selection), vec![RouteEntry::new("brave", CredentialMode::ApiKey)]);
}

/// ts: a failed route save shows a dismissible alert and keeps the routing editor open
#[test]
fn a_failed_route_save_shows_a_dismissible_alert_and_keeps_the_routing_editor_open() {
    let mut host = WebSearchTestHost::new();
    host.fail_channels.insert("webSearch:setAutomaticRoute".to_owned(), "Route store is read-only.".to_owned());
    let mut h = mount(host);
    open_routing(&mut h);

    assert!(h.click("ws-route-up-brave"));
    assert!(has_text(&h, "Couldn’t save Web Search settings. Route store is read-only."));
    assert!(h.by_key("settings-save-banner-web-search-retry").is_some());
    assert!(h.by_role("list", "Ordered automatic Web Search route").is_some());

    let dismiss = h.by_role("button", "Dismiss Web Search error").expect("Dismiss");
    h.click_node(&dismiss);
    h.settle();
    assert!(!has_text(&h, "Couldn’t save Web Search settings. Route store is read-only."));
}

/// ts: the add-to-route menu labels each provider's cost and appends the choice
#[test]
fn the_add_to_route_menu_labels_each_provider_s_cost_and_appends_the_choice() {
    let mut h = mount(WebSearchTestHost::new());
    open_routing(&mut h);

    assert!(h.click(ADD_ROUTE_SELECT_KEY));
    assert!(has_text(&h, "Serper · Quota-based"));
    assert!(has_text(&h, "DuckDuckGo · Provider free"));
    assert!(has_text(&h, "SearXNG · Self-hosted"));
    assert!(h.by_key("ws-add-route-opt-exa").is_none());
    assert!(h.by_key("ws-add-route-opt-kagi").is_none());

    assert!(h.click("ws-add-route-opt-duckduckgo"));
    assert_eq!(h.state().calls_to("webSearch:setAutomaticRoute").len(), 1);
    assert_eq!(
        route_for_selection(&h.state().selection),
        vec![
            RouteEntry::new("exa", CredentialMode::Anonymous),
            RouteEntry::new("brave", CredentialMode::ApiKey),
            RouteEntry::new("duckduckgo", CredentialMode::Anonymous),
        ]
    );
}

/// ts: the provider catalog searches, filters, discloses more providers, and restores focus
#[test]
fn the_provider_catalog_searches_filters_discloses_more_providers_and_restores_focus() {
    let mut h = mount(WebSearchTestHost::new());
    open_browser(&mut h);

    assert!(has_text(&h, "Built in"));
    assert!(has_text(&h, "Connected"));
    assert!(!has_text(&h, "Serper"));
    assert!(has_text(&h, "Show 5 more providers"));
    assert!(h.click(MORE_PROVIDERS_TOGGLE_KEY));
    assert!(has_text(&h, "Serper"));

    assert!(h.click("ws-filter-self-hosted"));
    assert!(has_text(&h, "SearXNG"));
    assert!(h.by_key("settings-web-search-provider-row-exa").is_none());
    assert!(has_text(&h, "1 shipped provider · select one for details"));

    h.update(|s, _| s.ui.web_search.search = rune::TextEdit::new("no such provider"));
    assert!(has_text(&h, "No shipped providers match"));
    assert!(h.click("ws-clear-filters"));
    assert_eq!(h.state().ui.web_search.search.text, "");

    // Escape clears query first, then leaves catalog.
    h.update(|s, _| s.ui.web_search.search = rune::TextEdit::new("brave"));
    h.focus(BROWSER_SEARCH_KEY);
    h.press("Escape");
    assert_eq!(h.state().ui.web_search.search.text, "");
    h.press("Escape");
    assert!(h.by_role("heading", "Web Search").is_some());

    open_browser(&mut h);
    assert!(h.click("settings-web-search-back-overview"));
    assert!(h.by_key(MASTER_SWITCH_KEY).is_some());
}

/// ts: a provider's detail page links privacy and terms safely and adds it to the route
#[test]
fn a_provider_s_detail_page_links_privacy_and_terms_safely_and_adds_it_to_the_route() {
    let mut h = mount(WebSearchTestHost::new());
    open_browser(&mut h);
    h.update(|s, _| s.ui.web_search.search = rune::TextEdit::new("duck"));
    assert!(h.click("settings-web-search-provider-row-duckduckgo"));
    assert!(h.by_role("heading", "DuckDuckGo").is_some());

    assert!(h.click("ws-privacy-link-duckduckgo"));
    assert!(h.click("ws-terms-link-duckduckgo"));
    assert_eq!(
        h.state().opened_urls,
        vec!["https://duckduckgo.example/privacy".to_owned(), "https://duckduckgo.example/terms".to_owned()]
    );

    assert!(h.by_role("button", "Add DuckDuckGo to route").is_some());
    assert!(h.click("ws-add-to-route-duckduckgo"));
    assert_eq!(h.state().calls_to("webSearch:setAutomaticRoute").len(), 1);
    assert_eq!(
        route_for_selection(&h.state().selection).last(),
        Some(&RouteEntry::new("duckduckgo", CredentialMode::Anonymous))
    );
    assert!(h.by_key("ws-in-route-duckduckgo").is_some());
    assert!(h.by_role("button", "DuckDuckGo is in route").is_some());

    assert!(h.click("settings-web-search-back-all"));
    assert!(h.by_key(BROWSER_HEADING_KEY).is_some());
}

/// ts: Browse providers and provider detail hide parent tabs, render one h1, restore focus across both levels, and reset on sidebar re-select
/// main: Browse providers and provider detail hide parent tabs, render one h1, restore focus across
/// both levels, and reset on sidebar re-select (web-search-settings.test.tsx:1059)
#[test]
fn browse_providers_and_provider_detail_hide_parent_tabs_render_one_h1_restore_focus_across_both_levels_and_reset_on_sidebar_re_select()
 {
    use aiden_feature_settings::shell::{nav_key, open_section, shell};
    fn h1(h: &Harness<WebSearchTestHost>) -> Vec<String> {
        let mut names = Vec::new();
        crate::settings_design::h1_names(&crate::a11y_node(h, "settings-page").expect("the page"), &mut names);
        names
    }
    fn focus_on(h: &Harness<WebSearchTestHost>, key: &str) {
        let focused = h.focused();
        assert!(focused.as_deref().is_some_and(|k| k.ends_with(key)), "focus is on {focused:?}, not {key}");
    }
    const ROW: &str = "settings-web-search-provider-row-duckduckgo";
    let mut host = WebSearchTestHost::new();
    host.ui.section = SettingsSection::Websearch;
    ensure_loaded(&mut host);
    let mut h = Harness::mount(host, |s, _| shell(s, &s.settings_look()), (1280.0, 900.0), false);
    h.settle();
    assert_eq!(h1(&h), ["Web & Media"]);
    assert!(h.by_role("tablist", "Web & Media").is_some());

    assert!(h.click(BROWSE_PROVIDERS_KEY));
    h.settle();
    assert_eq!(h1(&h), ["Browse providers"]);
    assert!(h.by_role("tablist", "Web & Media").is_none());
    focus_on(&h, BROWSER_HEADING_KEY);

    h.update(|s, _| s.ui.web_search.search = rune::TextEdit::new("duck"));
    h.settle();
    assert!(h.click(ROW));
    h.settle();
    assert_eq!(h1(&h), ["DuckDuckGo"]);
    assert!(h.by_role("tablist", "Web & Media").is_none());
    focus_on(&h, DETAIL_HEADING_KEY);

    assert!(h.click("settings-web-search-back-all"));
    h.settle();
    assert_eq!(h1(&h), ["Browse providers"]);
    focus_on(&h, ROW);

    // Choosing the section again from a provider goes back to the page itself.
    assert!(h.click(ROW));
    h.settle();
    assert!(h.click(&nav_key(aiden_settings_core::SettingsPageId::WebMedia)));
    h.settle();
    assert_eq!(h1(&h), ["Web & Media"]);
    assert!(h.by_role("tablist", "Web & Media").is_some());
    assert!(h.by_key(MASTER_SWITCH_KEY).is_some());

    // So does choosing another one: it isn't still open on the way back.
    assert!(h.click(BROWSE_PROVIDERS_KEY));
    h.settle();
    for section in [SettingsSection::Appearance, SettingsSection::Websearch] {
        h.update(|s, tx| open_section(s, section, tx));
        h.settle();
    }
    assert_eq!(h1(&h), ["Web & Media"]);
}

/// ts: provider setup keeps API keys write-only and never selects the provider
#[test]
fn provider_setup_keeps_api_keys_write_only_and_never_selects_the_provider() {
    const SECRET: &str = "sk-test-SENTINEL-4f1e9c";
    let mut h = mount(WebSearchTestHost::new());
    open_provider_setup(&mut h, "serper", "Serper");
    assert!(has_text(&h, "Setup performs no network request"));
    assert!(is_disabled(&h, "ws-dialog-save-key"));
    assert!(is_disabled(&h, "ws-dialog-remove-key"));
    // `input.type === "password"`: the key field masks what is typed.
    assert!(h.state().ui.web_search.dialog.as_ref().unwrap().key_draft.is_secure());
    assert!(h.by_label("Serper API key").is_some());

    h.focus(DIALOG_KEY_INPUT_KEY);
    h.type_text(&format!("  {SECRET}  "));
    assert!(!is_disabled(&h, "ws-dialog-save-key"));
    assert!(h.click("ws-dialog-save-key"));
    assert!(has_text(&h, "API key saved"));
    assert_eq!(h.state().calls_to("webSearch:setCredential"), vec![format!("serper:{SECRET}")]);
    assert!(
        h.state().mutation_channels().iter().all(|c| c == "webSearch:setCredential"),
        "saving a key does not touch route, selection, or enablement"
    );
    assert!(!rendered_surface(&h).contains(SECRET), "the saved key is not echoed");
    assert!(has_text(&h, "Keys are write-only"));

    assert!(h.by_role("button", "Replace key").is_some());
    assert!(h.click("ws-dialog-remove-key"));
    assert!(has_text(&h, "API key removed"));
    assert_eq!(h.state().calls_to("webSearch:removeCredential"), vec!["serper"]);
}

/// ts: a failed credential save is announced as an alert without echoing the key
#[test]
fn a_failed_credential_save_is_announced_as_an_alert_without_echoing_the_key() {
    const SECRET: &str = "sk-test-SENTINEL-failing-77a";
    let mut host = WebSearchTestHost::new();
    host.fail_channels.insert("webSearch:setCredential".to_owned(), "Keychain is locked.".to_owned());
    let mut h = mount(host);
    open_provider_setup(&mut h, "serper", "Serper");
    h.focus(DIALOG_KEY_INPUT_KEY);
    h.type_text(SECRET);
    assert!(h.click("ws-dialog-save-key"));
    assert!(has_text(&h, "Keychain is locked."));
    // `document.body.textContent` excludes the key: the masked field exposes no plaintext either.
    let all_text: String = h.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join("\n");
    assert!(!all_text.contains(SECRET));
}

/// ts: an optional-key provider asks for a connection method before showing the key field
#[test]
fn an_optional_key_provider_asks_for_a_connection_method_before_showing_the_key_field() {
    let mut h = mount(WebSearchTestHost::new());
    open_provider_setup(&mut h, "jina", "Jina");
    assert!(is_checked(&h, "ws-method-jina-anonymous"));
    assert!(h.by_key(DIALOG_KEY_INPUT_KEY).is_none());

    assert!(h.click("ws-method-jina-api-key"));
    assert!(h.by_key(DIALOG_KEY_INPUT_KEY).is_some());
    assert!(h.state().mutation_channels().is_empty(), "choosing a method does not change the route");
}

/// ts: self-hosted setup saves only the non-secret endpoint through provider settings
#[test]
fn self_hosted_setup_saves_only_the_non_secret_endpoint_through_provider_settings() {
    let mut h = mount(WebSearchTestHost::new());
    open_provider_setup(&mut h, "searxng", "SearXNG");
    let confirm_key = h.by_role("button", "Save provider settings").unwrap().key().to_owned();
    assert!(is_disabled(&h, &confirm_key));

    h.update(|s, _| {
        s.ui.web_search.dialog.as_mut().unwrap().endpoint_draft = rune::TextEdit::new(" https://search.local.test ");
    });
    assert!(!is_disabled(&h, &confirm_key));
    assert!(h.click(&confirm_key));
    assert!(has_text(&h, "does not send a test request"));
    assert_eq!(h.state().calls_to("webSearch:setProviderConfig").len(), 1);
    assert_eq!(
        h.state().provider_config.get("searxng").and_then(|c| c.endpoint.as_deref()),
        Some("https://search.local.test")
    );
    let _ = DIALOG_ENDPOINT_INPUT_KEY;
}

/// rust-only: the key and SERP zone fields keep their second sentence behind an info button (#1180)
#[test]
fn the_key_and_serp_zone_fields_keep_the_rest_behind_an_info_button() {
    for (id, label, topic, short, rest) in [
        (
            "tavily",
            "Tavily",
            "API key rotation",
            "Stored encrypted on this device and never shown again.",
            "Aiden cools it down and tries the next one.",
        ),
        (
            "brightdata",
            "Bright Data",
            "SERP zone",
            "Check billing and quota limits before adding this zone to an automatic route.",
            "Non-secret provider configuration stored locally.",
        ),
    ] {
        let mut host = WebSearchTestHost::new();
        host.providers.push(provider(
            id,
            label,
            if id == "tavily" { CredentialKind::ApiKey } else { CredentialKind::ApiKeyAndZone },
            CostClass::Paid,
            ConfigurationStatus::NeedsSetup,
            false,
        ));
        let mut h = mount(host);
        open_provider_setup(&mut h, id, label);
        assert!(has_text(&h, short), "{topic}");
        assert!(!has_text(&h, rest), "{topic}");
        let hint = h.by_role("button", &format!("About {topic}")).unwrap_or_else(|| panic!("About {topic}"));
        let key = hint.key().to_owned();
        h.focus(&key);
        h.press("Enter");
        assert!(has_text(&h, rest), "{topic}");
    }
}

/// ts: OpenAI saved-account reuse is an explicit, separate, redacted consent path
#[test]
fn openai_saved_account_reuse_is_an_explicit_separate_redacted_consent_path() {
    const FINGERPRINT: &str = "fp-SENTINEL-credential-91b";
    let mut host = WebSearchTestHost::new();
    host.existing_auth = WebSearchExistingAuthView {
        options: vec![WebSearchExistingAuthOptionView {
            source_provider_id: "openai".to_owned(),
            label: "OpenAI".to_owned(),
            available: true,
            models: vec![WebSearchExistingAuthModelView {
                id: "gpt-search-test".to_owned(),
                label: "GPT Search Test".to_owned(),
            }],
        }],
        status: WebSearchExistingAuthStatusView::default(),
    };
    let mut h = mount(host);
    open_provider_setup(&mut h, "openai", "OpenAI");

    assert!(is_checked(&h, "ws-method-openai-api-key"));
    assert!(h.by_key("ws-dialog-approve-existing").is_none());

    assert!(h.click("ws-method-openai-existing-provider-auth"));
    assert!(h.by_key("ws-dialog-approve-existing").is_some());
    assert!(h.by_key(DIALOG_KEY_INPUT_KEY).is_none());
    assert!(has_text(&h, "OpenAI API quota and billing"));
    let hint = h.by_role("button", "About saved OpenAI account").expect("info button").key().to_owned();
    h.focus(&hint);
    h.press("Enter");
    assert!(has_text(&h, "never sends a request"));
    h.press("Escape");
    assert!(!has_text(&h, "never sends a request"));
    assert!(h.by_key(EXISTING_AUTH_MODEL_SELECT_KEY).is_some());
    assert!(has_text(&h, "GPT Search Test"));

    let approve_key = h.by_key("ws-dialog-approve-existing").unwrap().key().to_owned();
    h.focus(&approve_key);
    h.press("Space");
    assert!(has_text(&h, "Route selection is unchanged"));
    assert_eq!(h.state().calls_to("webSearch:existingAuth:consent"), vec!["openai:gpt-search-test"]);
    assert_eq!(h.state().mutation_channels(), vec!["webSearch:existingAuth:consent"]);

    assert!(has_text(&h, "Model: gpt-search-test"));
    let revoke_key = h.by_key("ws-dialog-revoke-existing").unwrap().key().to_owned();
    h.focus(&revoke_key);
    h.press("Space");
    assert_eq!(h.state().calls_to("webSearch:existingAuth:revoke").len(), 1);
    assert!(!rendered_surface(&h).contains(FINGERPRINT));
}

/// ts: OpenAI account approval explains when no saved key exists and offers no approve action
#[test]
fn openai_account_approval_explains_when_no_saved_key_exists_and_offers_no_approve_action() {
    let mut host = WebSearchTestHost::new();
    host.selection =
        Selection::Fixed { provider_id: "openai".to_owned(), credential_mode: CredentialMode::ExistingProviderAuth };
    host.existing_auth = WebSearchExistingAuthView {
        options: vec![WebSearchExistingAuthOptionView {
            source_provider_id: "openai".to_owned(),
            label: "OpenAI".to_owned(),
            available: false,
            models: Vec::new(),
        }],
        status: WebSearchExistingAuthStatusView::default(),
    };
    let mut h = mount(host);
    open_provider_setup(&mut h, "openai", "OpenAI");
    assert!(has_text(&h, "No saved OpenAI API key is available"));
    assert!(h.by_key("ws-dialog-approve-existing").is_none());
    assert!(is_disabled(&h, "ws-method-openai-existing-provider-auth"));
}

/// ts: privacy copy links to Bot and schedule grants without granting access
#[test]
fn privacy_copy_links_to_bot_and_schedule_grants_without_granting_access() {
    let mut host = WebSearchTestHost::new();
    host.bots_enabled = true;
    let mut h = mount(host);
    assert!(has_text(&h, "Bots and schedules still require their own explicit"));
    assert!(h.click("settings-web-search-bot-grants"));
    assert!(h.click("settings-web-search-schedule-grants"));
    assert_eq!(h.state().navigated, vec!["/bots".to_owned(), "/scheduled".to_owned()]);
    assert!(h.state().mutation_channels().is_empty());
}

/// ts: without Bots, privacy copy and actions mention only schedules
#[test]
fn without_bots_privacy_copy_and_actions_mention_only_schedules() {
    let h = mount(WebSearchTestHost::new());
    assert!(h.by_key("settings-web-search-bot-grants").is_none());
    assert!(h.by_key("settings-web-search-schedule-grants").is_some());
    assert!(!has_text(&h, "Bots and schedules"));
}
