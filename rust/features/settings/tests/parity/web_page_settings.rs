//! port-of: renderer/components/settings/web-page-settings.test.tsx

use aiden_core::Platform;
use aiden_feature_settings::web_search::{
    WEB_PAGE_ACCOUNT_INPUT_KEY, WebFetchExtractSettingsDoc, WebFetchSettingsDoc, WebFetchSnapshot,
    normalize_web_extract_account_id, sync_web_page_ui, web_page_settings,
};
use aiden_feature_settings::{Look, SettingsHost, SettingsUi};
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_rune_test::Harness;
use aiden_settings_core::{SettingsCapabilities, SettingsSection};
use aiden_web::search::key_pool::{KeyPoolStrategy, RendererState};
use rune::{Cx, El, col};

use crate::{has_text, states, texts};

const ACCOUNT_ID: &str = "0123456789abcdef0123456789abcdef";

struct WebPageTestHost {
    ui: SettingsUi,
    settings: WebFetchSettingsDoc,
    keys: usize,
    web_search_enabled: bool,
    account_id_calls: Vec<Option<String>>,
}

impl WebPageTestHost {
    fn new(settings: WebFetchSettingsDoc, keys: usize, web_search_enabled: bool) -> Self {
        let mut ui = SettingsUi::new(SettingsSection::Websearch, 900.0);
        let snap = WebFetchSnapshot::from_settings(settings.clone(), web_search_enabled, keys);
        sync_web_page_ui(&mut ui.web_search.web_page, &snap);
        ui.web_search.web_fetch_snapshot = Some(snap);
        Self { ui, settings, keys, web_search_enabled, account_id_calls: Vec::new() }
    }

    fn snapshot(&self) -> WebFetchSnapshot {
        WebFetchSnapshot::from_settings(self.settings.clone(), self.web_search_enabled, self.keys)
    }
}

impl AppEnv for WebPageTestHost {
    fn platform(&self) -> Platform {
        Platform::MacOs
    }
    fn now_ms(&self) -> i64 {
        1_000_000
    }
}
impl AppFeedback for WebPageTestHost {
    fn toast(&mut self, _: &str, _: Option<&str>) {}
    fn toast_success(&mut self, _: &str, _: Option<&str>) {}
    fn toast_error(&mut self, _: &str, _: Option<&str>) {}
}
impl AppOverlays for WebPageTestHost {}

impl SettingsHost for WebPageTestHost {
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
        SettingsCapabilities::v0_1()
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
    fn web_fetch_snapshot(&self) -> Option<WebFetchSnapshot> {
        Some(self.snapshot())
    }
    fn web_fetch_set_enabled(&mut self, enabled: bool) -> Result<WebFetchSnapshot, String> {
        self.settings.enabled = enabled;
        Ok(self.snapshot())
    }
    fn web_fetch_set_extract_enabled(&mut self, enabled: bool) -> Result<WebFetchSnapshot, String> {
        if enabled && !self.snapshot().extract.ready {
            return Err(
                "Add the Cloudflare account ID and at least one API key before turning on extract mode.".to_owned()
            );
        }
        self.settings.extract.enabled = enabled;
        Ok(self.snapshot())
    }
    fn web_fetch_set_extract_account_id(&mut self, account_id: Option<&str>) -> Result<WebFetchSnapshot, String> {
        self.account_id_calls.push(account_id.map(str::to_owned));
        self.settings.extract.account_id = account_id.and_then(normalize_web_extract_account_id);
        Ok(self.snapshot())
    }
    fn web_search_key_pool_get(&self, provider_id: &str) -> Result<RendererState, String> {
        Ok(RendererState {
            provider_id: provider_id.to_owned(),
            strategy: KeyPoolStrategy::Ordered,
            max_entries: 8,
            observed_at: 0,
            entries: Vec::new(),
        })
    }
}

fn mount(host: WebPageTestHost) -> Harness<WebPageTestHost> {
    fn view(s: &WebPageTestHost, _cx: &mut Cx<WebPageTestHost>) -> El {
        let look = s.settings_look();
        let mut c = col().w_full().fill(look.p.window_base).padding(24.0);
        if let Some(el) = web_page_settings(s, &look) {
            c = c.child(el);
        }
        c
    }
    Harness::mount(host, view, (900.0, 1400.0), false)
}

fn switch_checked(h: &Harness<WebPageTestHost>, name: &str) -> bool {
    let key = h.by_role("switch", name).unwrap_or_else(|| panic!("switch {name}")).key().to_owned();
    states(h, &key).iter().any(|s| s == "checked")
}

fn switch_disabled(h: &Harness<WebPageTestHost>, name: &str) -> bool {
    let key = h.by_role("switch", name).unwrap_or_else(|| panic!("switch {name}")).key().to_owned();
    states(h, &key).iter().any(|s| s == "disabled")
}

fn button_disabled(h: &Harness<WebPageTestHost>, name: &str) -> bool {
    let key = h.by_role("button", name).unwrap_or_else(|| panic!("button {name}")).key().to_owned();
    states(h, &key).iter().any(|s| s == "disabled")
}

/// ts: page reading is on, and extract mode cannot turn on until it is set up
#[test]
fn page_reading_is_on_and_extract_mode_cannot_turn_on_until_it_is_set_up() {
    let h = mount(WebPageTestHost::new(WebFetchSettingsDoc::default(), 0, true));
    assert!(switch_checked(&h, "Read web pages"));
    assert!(switch_disabled(&h, "Extract only the values asked for"));
    assert!(has_text(&h, "Needs setup"));
    assert!(h.by_role("button", "Set up Cloudflare…").is_some());
}

/// ts: the setup form stays folded until asked for, and Cancel folds it again
#[test]
fn the_setup_form_stays_folded_until_asked_for_and_cancel_folds_it_again() {
    let mut h = mount(WebPageTestHost::new(WebFetchSettingsDoc::default(), 0, true));
    assert!(h.by_key(WEB_PAGE_ACCOUNT_INPUT_KEY).is_none());

    let setup_key = h.by_role("button", "Set up Cloudflare…").unwrap().key().to_owned();
    assert!(h.click(&setup_key));
    assert!(h.by_key(WEB_PAGE_ACCOUNT_INPUT_KEY).is_some());
    assert!(has_text(&h, "Add your Cloudflare account ID and an API key"));
    assert!(h.by_role("textbox", "Cloudflare key label").is_some());
    assert!(has_text(&h, "the page's text and the field names go to Cloudflare"));

    h.update(|s, _| s.ui.web_search.web_page.account_draft = rune::TextEdit::new("half-typed"));
    let cancel_key = h.by_role("button", "Cancel").unwrap().key().to_owned();
    assert!(h.click(&cancel_key));
    assert!(h.by_key(WEB_PAGE_ACCOUNT_INPUT_KEY).is_none());
    assert!(h.by_role("button", "Set up Cloudflare…").is_some());

    let setup_key = h.by_role("button", "Set up Cloudflare…").unwrap().key().to_owned();
    assert!(h.click(&setup_key));
    assert_eq!(h.state().ui.web_search.web_page.account_draft.text, "");
}

/// ts: anything saved keeps the form open, even after the last of it is removed
#[test]
fn anything_saved_keeps_the_form_open_even_after_the_last_of_it_is_removed() {
    let settings = WebFetchSettingsDoc {
        enabled: true,
        extract: WebFetchExtractSettingsDoc {
            enabled: false,
            account_id: Some(ACCOUNT_ID.to_owned()),
            ..Default::default()
        },
    };
    let mut h = mount(WebPageTestHost::new(settings, 0, true));
    assert!(h.by_key(WEB_PAGE_ACCOUNT_INPUT_KEY).is_some());
    assert!(h.by_role("button", "Set up Cloudflare…").is_none());

    h.update(|s, _| s.ui.web_search.web_page.account_draft = rune::TextEdit::new(""));
    let remove_key = h.by_role("button", "Remove").unwrap().key().to_owned();
    assert!(h.click(&remove_key));
    assert!(has_text(&h, "Account ID removed."));
    assert!(h.by_key(WEB_PAGE_ACCOUNT_INPUT_KEY).is_some());
}

/// ts: a key with no account ID still shows the form
#[test]
fn a_key_with_no_account_id_still_shows_the_form() {
    let h = mount(WebPageTestHost::new(WebFetchSettingsDoc::default(), 1, true));
    assert!(h.by_key(WEB_PAGE_ACCOUNT_INPUT_KEY).is_some());
}

/// ts: a malformed account ID is not sent; a valid one is saved lowercase
#[test]
fn a_malformed_account_id_is_not_sent_a_valid_one_is_saved_lowercase() {
    let mut h = mount(WebPageTestHost::new(WebFetchSettingsDoc::default(), 0, true));
    let setup_key = h.by_role("button", "Set up Cloudflare…").unwrap().key().to_owned();
    assert!(h.click(&setup_key));

    h.update(|s, _| s.ui.web_search.web_page.account_draft = rune::TextEdit::new("acct-123"));
    assert!(has_text(&h, "32 letters and digits"));
    assert!(button_disabled(&h, "Save"));

    let upper = ACCOUNT_ID.to_ascii_uppercase();
    let upper_for_edit = upper.clone();
    h.update(|s, _| s.ui.web_search.web_page.account_draft = rune::TextEdit::new(&upper_for_edit));
    let save_key = h.by_role("button", "Save").unwrap().key().to_owned();
    assert!(h.click(&save_key));
    assert!(has_text(&h, "Account ID saved."));
    assert_eq!(h.state().account_id_calls, vec![Some(upper)]);
    assert_eq!(h.state().settings.extract.account_id.as_deref(), Some(ACCOUNT_ID));
}

/// ts: once set up, extract mode turns on and says so
#[test]
fn once_set_up_extract_mode_turns_on_and_says_so() {
    let settings = WebFetchSettingsDoc {
        enabled: true,
        extract: WebFetchExtractSettingsDoc {
            enabled: false,
            account_id: Some(ACCOUNT_ID.to_owned()),
            ..Default::default()
        },
    };
    let mut h = mount(WebPageTestHost::new(settings, 1, true));
    assert!(!switch_disabled(&h, "Extract only the values asked for"));

    let extract_key = h.by_role("switch", "Extract only the values asked for").unwrap().key().to_owned();
    assert!(h.click(&extract_key));
    assert!(switch_checked(&h, "Extract only the values asked for"));
    assert!(texts(&h).iter().any(|t| t == "On"));
    assert!(h.state().settings.extract.enabled);
}

/// ts: extract mode left on after its key is removed shows as paused and can be turned off
#[test]
fn extract_mode_left_on_after_its_key_is_removed_shows_as_paused_and_can_be_turned_off() {
    let settings = WebFetchSettingsDoc {
        enabled: true,
        extract: WebFetchExtractSettingsDoc {
            enabled: true,
            account_id: Some(ACCOUNT_ID.to_owned()),
            ..Default::default()
        },
    };
    let mut h = mount(WebPageTestHost::new(settings, 0, true));
    assert!(switch_checked(&h, "Extract only the values asked for"));
    assert!(!switch_disabled(&h, "Extract only the values asked for"));
    assert!(has_text(&h, "Needs setup"));
    assert!(has_text(&h, "Paused until you add your Cloudflare account ID and an API key"));

    let extract_key = h.by_role("switch", "Extract only the values asked for").unwrap().key().to_owned();
    assert!(h.click(&extract_key));
    assert!(!switch_checked(&h, "Extract only the values asked for"));
    assert!(!h.state().settings.extract.enabled);
    assert!(h.by_role("alert", "").is_none());
    assert!(switch_disabled(&h, "Extract only the values asked for"));
}

/// ts: turning page reading off hides the extract setup
#[test]
fn turning_page_reading_off_hides_the_extract_setup() {
    let mut h = mount(WebPageTestHost::new(WebFetchSettingsDoc::default(), 0, true));
    let read_key = h.by_role("switch", "Read web pages").unwrap().key().to_owned();
    assert!(h.click(&read_key));
    assert!(h.by_role("switch", "Extract only the values asked for").is_none());
    assert!(!h.state().settings.enabled);
}

/// ts: with Web Search off, the row says how to make pages readable
#[test]
fn with_web_search_off_the_row_says_how_to_make_pages_readable() {
    let h = mount(WebPageTestHost::new(WebFetchSettingsDoc::default(), 0, false));
    assert!(has_text(&h, "Turn on Web Search above to let the agent read pages."));
}
