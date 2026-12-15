//! port-of: renderer/components/onboarding-bots-step.test.tsx

use aiden_core::Platform;
use aiden_feature_onboarding::bots_step::{FIRST_BOT_RETRY_KEY, FIRST_BOT_SECTION_KEY};
use aiden_feature_onboarding::fake::{FakeCall, FakeOnboardingHost, snapshot};
use aiden_feature_onboarding::gallery::{description_key, tile_key};
use aiden_feature_onboarding::machine;
use aiden_feature_onboarding::provider::FeatureCapabilities;
use aiden_feature_onboarding::view::{
    BACK_KEY, EXPLORE_KEY, GOOGLE_ACCESS_DIALOG_KEY, GOOGLE_REPAIR_KEY, GOOGLE_SCOPE_ERROR_KEY,
    GOOGLE_SCOPE_MODELS_KEY, GOOGLE_SCOPE_SAVE_KEY, NEXT_KEY, SKIP_KEY,
};
use aiden_feature_onboarding::{Look, OnboardingHost, OnboardingUi, ProvidersState, UsageDataView};
use aiden_feature_providers::dialogs::{
    BUILTIN_DIALOG, BUILTIN_KEY_INPUT, KEY_DIALOG, KEY_INPUT, deliver, open_builtin_setup,
};
use aiden_feature_providers::host::{
    CatalogStatus, ProvidersHost, ProvidersLoad, ProvidersReply, ProvidersRequest, ProvidersUi, RequestId,
};
use aiden_json::json;
use aiden_provider_prefs::types::Provider;
use aiden_rune_test::Harness;
use aiden_settings_core::onboarding::{OnboardingOutcome, OnboardingSnapshot, SatisfiedStep};
use rune::{Cx, El, col};

use crate::{mount, texts};

fn caps(platform: Platform, bots: bool, design_mode: Option<bool>, design_live: Option<bool>) -> FeatureCapabilities {
    FeatureCapabilities {
        computer_use: false,
        bots,
        bot_computers: false,
        platform,
        design_mode,
        design_live,
        mcp_server: Some(false),
        child_chats: Some(false),
    }
}

fn ready_provider(id: &str, label: &str) -> Provider {
    Provider {
        id: id.to_owned(),
        kind: "openai".to_owned(),
        label: label.to_owned(),
        base_url: "https://api.openai.com/v1".to_owned(),
        models: vec!["gpt-test".to_owned()],
        default_model: Some("gpt-test".to_owned()),
        needs_key: true,
        has_key: true,
        is_builtin: Some(true),
        ..Provider::default()
    }
}

fn host_after_provider(
    bots_empty: Result<bool, String>,
    bots_capability: bool,
    notice_decision: Option<&str>,
    fail_access_notice: Option<&str>,
    fail_create_first_bot: Option<&str>,
) -> FakeOnboardingHost {
    let mut host = FakeOnboardingHost::new();
    host.capabilities = Some(caps(Platform::MacOs, bots_capability, Some(false), Some(false)));
    host.bots_list_empty = bots_empty;
    host.notice_decision = notice_decision.map(str::to_owned);
    host.fail_access_notice = fail_access_notice.map(str::to_owned);
    host.fail_create_first_bot = fail_create_first_bot.map(str::to_owned);
    host.add_provider(ready_provider("openai", "OpenAI"), "gpt-test");
    host.calls.clear();
    machine::loaded(&mut host, Ok(snapshot(SatisfiedStep::Provider, Some("openai"), true, true)));
    host
}

fn has_text<S>(h: &Harness<S>, needle: &str) -> bool {
    texts(h).iter().any(|t| t.contains(needle))
}

/// ts: a first run makes the first Bot silently and says what a Bot is, with no starter carousel
#[test]
fn a_first_run_makes_the_first_bot_silently_and_says_what_a_bot_is_with_no_starter_carousel() {
    let host = host_after_provider(Ok(true), true, None, None, None);
    let mut h = mount(host);
    h.settle();

    assert!(has_text(&h, "Chief is ready"));
    assert!(has_text(&h, "A Bot is a helper with its own chat, memory and routines."));
    assert!(h.by_role("list", "Starter Bots").is_none());
    assert!(h.by_role("button", "Skip").is_none(), "nothing to choose");
    let create_count = h.state().calls.iter().filter(|c| matches!(c, FakeCall::CreateFirstBot)).count();
    assert!(create_count >= 1);
    assert!(h.state().calls.contains(&FakeCall::Progress(SatisfiedStep::Bots, None)));
}

/// ts: finishing onboarding opens the first Bot's chat, where it asks what it should help with
#[test]
fn finishing_onboarding_opens_the_first_bots_chat_where_it_asks_what_it_should_help_with() {
    let host = host_after_provider(Ok(true), true, None, None, None);
    let mut h = mount(host);
    h.settle();

    assert!(has_text(&h, "Chief is ready"));
    assert!(has_text(&h, "Chief gets Full access:"));
    assert!(has_text(&h, "Starting accepts this"));
    assert!(!h.state().calls.iter().any(|c| matches!(c, FakeCall::OpenBotChat(_))), "chat waits until finish");
    assert!(!h.state().calls.iter().any(|c| matches!(c, FakeCall::AcceptFirstBotAccess(_))));
    assert!(!h.state().calls.iter().any(|c| matches!(c, FakeCall::IntroduceBot(_))));

    assert!(h.click(NEXT_KEY));
    h.settle();

    let opened: Vec<&str> = h
        .state()
        .calls
        .iter()
        .filter_map(|c| match c {
            FakeCall::OpenBotChat(id) => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(opened, vec!["bot-chief"]);
    let accept_idx = h
        .state()
        .calls
        .iter()
        .position(|c| matches!(c, FakeCall::AcceptFirstBotAccess(d) if d == "continue_full"))
        .expect("acceptFirstBotAccess called with continue_full");
    let intro_idx = h
        .state()
        .calls
        .iter()
        .position(|c| matches!(c, FakeCall::IntroduceBot(id) if id == "bot-chief"))
        .expect("introduce called");
    assert!(accept_idx < intro_idx, "it greets only once Full access is accepted");
}

/// ts: a person who chose to review Bot access first keeps that choice through onboarding
#[test]
fn a_person_who_chose_to_review_bot_access_first_keeps_that_choice_through_onboarding() {
    let host = host_after_provider(Ok(true), true, Some("customize_first"), None, None);
    let mut h = mount(host);
    h.settle();

    assert!(has_text(&h, "Chief is ready"));
    assert!(has_text(&h, "You chose to review a Bot’s access first"));

    assert!(h.click(NEXT_KEY));
    h.settle();

    assert!(h.state().calls.contains(&FakeCall::OpenBotChat("bot-chief".to_owned())));
    assert!(!h.state().calls.iter().any(|c| matches!(c, FakeCall::AcceptFirstBotAccess(_))));
    assert!(!h.state().calls.iter().any(|c| matches!(c, FakeCall::IntroduceBot(_))));
}

/// ts: a review-first choice made elsewhere after the step showed stands, and the Bot doesn't greet
#[test]
fn a_review_first_choice_made_elsewhere_after_the_step_showed_stands_and_the_bot_doesnt_greet() {
    let host = host_after_provider(Ok(true), true, None, None, None);
    let mut h = mount(host);
    h.settle();

    assert!(has_text(&h, "Chief is ready"));
    assert!(has_text(&h, "Chief gets Full access"));

    h.update(|s, _| s.notice_decision = Some("customize_first".to_owned()));
    assert!(h.click(NEXT_KEY));
    h.settle();

    assert!(h.state().calls.contains(&FakeCall::OpenBotChat("bot-chief".to_owned())));
    assert!(h.state().calls.iter().any(|c| matches!(c, FakeCall::AcceptFirstBotAccess(_))));
    assert!(!h.state().calls.iter().any(|c| matches!(c, FakeCall::IntroduceBot(_))));
}

/// ts: an access notice that can't be read still lets the first Bot be ready and greet after Start
#[test]
fn an_access_notice_that_cant_be_read_still_lets_the_first_bot_be_ready_and_greet_after_start() {
    let host = host_after_provider(Ok(true), true, None, Some("Bot access is unavailable."), None);
    let mut h = mount(host);
    h.settle();

    assert!(has_text(&h, "Chief is ready"));
    assert!(has_text(&h, "Unless you chose to review a Bot’s access first, Chief gets Full access"));

    assert!(h.click(NEXT_KEY));
    h.settle();

    assert!(h.state().calls.contains(&FakeCall::OpenBotChat("bot-chief".to_owned())));
    assert!(h.state().calls.contains(&FakeCall::IntroduceBot("bot-chief".to_owned())));
}

/// ts: an unreadable notice over a stored review-first choice claims no Full access, and Start keeps the choice
#[test]
fn an_unreadable_notice_over_a_stored_review_first_choice_claims_no_full_access_and_start_keeps_the_choice() {
    let host = host_after_provider(Ok(true), true, Some("customize_first"), Some("Bot access is unavailable."), None);
    let mut h = mount(host);
    h.settle();

    assert!(has_text(&h, "Chief is ready"));
    assert!(
        !texts(&h).iter().any(|t| t.starts_with("Chief gets Full access")),
        "the card doesn't say the choice was Full access"
    );
    assert!(has_text(&h, "Unless you chose to review a Bot’s access first"));

    assert!(h.click(NEXT_KEY));
    h.settle();

    assert!(h.state().calls.contains(&FakeCall::OpenBotChat("bot-chief".to_owned())));
    assert!(h.state().calls.iter().any(|c| matches!(c, FakeCall::AcceptFirstBotAccess(_))));
    assert!(!h.state().calls.iter().any(|c| matches!(c, FakeCall::IntroduceBot(_))));
}

/// ts: the first Bot is never made when Bots already exist
#[test]
fn the_first_bot_is_never_made_when_bots_already_exist() {
    let host = host_after_provider(Ok(false), true, None, None, None);
    let mut h = mount(host);
    h.settle();

    assert!(h.by_role("heading", "Finish setup").is_some());
    assert!(h.by_role("region", "Your first Bot").is_none());
    assert!(h.by_key(FIRST_BOT_SECTION_KEY).is_none());
    assert!(!h.state().calls.iter().any(|c| matches!(c, FakeCall::CreateFirstBot)));
}

/// ts: without the Bots capability no Bot is made and the Bot store is not read
#[test]
fn without_the_bots_capability_no_bot_is_made_and_the_bot_store_is_not_read() {
    let host = host_after_provider(Ok(true), false, None, None, None);
    let mut h = mount(host);
    h.settle();

    assert!(h.by_role("heading", "Finish setup").is_some());
    assert!(!h.state().calls.iter().any(|c| matches!(c, FakeCall::BotsList)));
    assert!(!h.state().calls.iter().any(|c| matches!(c, FakeCall::CreateFirstBot)));
    let stepper = h.by_role("list", "Setup progress").expect("Setup progress stepper");
    let path = stepper.info.path;
    let nested = format!("{path}/");
    let stepper_text: String = h
        .elements()
        .into_iter()
        .filter(|e| e.path == path || e.path.starts_with(&nested))
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join(" ");
    assert!(!stepper_text.contains("Your first Bot"));
}

/// ts: no Bot is made when the Bot store can't be read
#[test]
fn no_bot_is_made_when_the_bot_store_cant_be_read() {
    let host = host_after_provider(Err("Bots are open in another Aiden window.".to_owned()), true, None, None, None);
    let mut h = mount(host);
    h.settle();

    assert!(h.by_role("heading", "Finish setup").is_some());
    assert!(!h.state().calls.iter().any(|c| matches!(c, FakeCall::CreateFirstBot)));
}

/// ts: making the first Bot that fails offers only Try again, which makes it
#[test]
fn making_the_first_bot_that_fails_offers_only_try_again_which_makes_it() {
    let host = host_after_provider(Ok(true), true, None, None, Some("Bots are open in another Aiden window."));
    let mut h = mount(host);
    h.settle();

    assert!(h.by_key(FIRST_BOT_RETRY_KEY).is_some());
    assert!(!h.state().calls.contains(&FakeCall::Progress(SatisfiedStep::Bots, None)));

    h.update(|s, _| s.fail_create_first_bot = None);
    assert!(h.click(FIRST_BOT_RETRY_KEY));
    h.settle();

    assert!(has_text(&h, "Chief is ready"));
    assert!(h.click(NEXT_KEY));
    h.settle();
    assert!(h.state().calls.contains(&FakeCall::OpenBotChat("bot-chief".to_owned())));
}

// ---- Provider chooser + repair tests (cases 11–13) ----

struct OnboardingProviderHost {
    onboarding: FakeOnboardingHost,
    providers_ui: ProvidersUi,
    next_req: RequestId,
    requests: Vec<(RequestId, ProvidersRequest)>,
    provider_list_reads: usize,
    gemini_scope: String,
    fail_scope: Option<String>,
}

impl OnboardingProviderHost {
    fn new(provider: Provider, gemini_scope: &str) -> Self {
        let mut onboarding = FakeOnboardingHost::new();
        onboarding.capabilities = Some(caps(Platform::MacOs, false, Some(false), Some(false)));
        onboarding.providers = ProvidersState::Ready(vec![provider]);
        onboarding.calls.clear();
        machine::loaded(&mut onboarding, Ok(snapshot(SatisfiedStep::Profile, None, true, false)));
        Self {
            onboarding,
            providers_ui: ProvidersUi::default(),
            next_req: 1,
            requests: Vec::new(),
            provider_list_reads: 0,
            gemini_scope: gemini_scope.to_owned(),
            fail_scope: None,
        }
    }

    fn provider_mut(&mut self, id: &str) -> Option<&mut Provider> {
        match &mut self.onboarding.providers {
            ProvidersState::Ready(list) => list.iter_mut().find(|p| p.id == id),
            _ => None,
        }
    }
}

impl aiden_kernel::AppEnv for OnboardingProviderHost {
    fn now_ms(&self) -> i64 {
        self.onboarding.now_ms()
    }
    fn platform(&self) -> Platform {
        self.onboarding.platform()
    }
    fn reduced_motion(&self) -> bool {
        self.onboarding.reduced_motion()
    }
}

impl aiden_kernel::AppFeedback for OnboardingProviderHost {
    fn toast_error(&mut self, title: &str, description: Option<&str>) {
        self.onboarding.toast_error(title, description);
    }
}

impl aiden_kernel::AppOverlays for OnboardingProviderHost {}

impl OnboardingHost for OnboardingProviderHost {
    fn onboarding_ui(&self) -> &OnboardingUi {
        self.onboarding.onboarding_ui()
    }
    fn onboarding_ui_mut(&mut self) -> &mut OnboardingUi {
        self.onboarding.onboarding_ui_mut()
    }
    fn onboarding_look(&self) -> Look {
        self.onboarding.onboarding_look()
    }
    fn viewport(&self) -> (f32, f32) {
        self.onboarding.viewport()
    }
    fn save_profile_name(&mut self, name: &str) -> Result<(), String> {
        self.onboarding.save_profile_name(name)
    }
    fn set_onboarding_progress(
        &mut self,
        step: SatisfiedStep,
        provider_id: Option<&str>,
    ) -> Result<OnboardingSnapshot, String> {
        self.onboarding.set_onboarding_progress(step, provider_id)
    }
    fn set_onboarding_outcome(
        &mut self,
        outcome: OnboardingOutcome,
        provider_id: Option<&str>,
    ) -> Result<OnboardingSnapshot, String> {
        self.onboarding.set_onboarding_outcome(outcome, provider_id)
    }
    fn onboarding_providers(&self) -> ProvidersState {
        self.onboarding.onboarding_providers()
    }
    fn reload_providers(&mut self) {
        self.provider_list_reads += 1;
    }
    fn available_chat_model(&self, provider: &Provider) -> Option<String> {
        aiden_feature_providers::available_chat_model(provider, None, Some(&self.gemini_scope)).map(str::to_owned)
    }
    fn persist_model_selection(&mut self, provider_id: &str, model: &str) {
        self.onboarding.persist_model_selection(provider_id, model);
    }
    fn provider_chooser(&self) -> Option<aiden_feature_onboarding::ChooserView<Self>> {
        Some(|host: &Self, look: &Look| {
            let p_look = aiden_feature_providers::Look { p: look.p, t: look.t, m: look.m };
            aiden_feature_providers::connection_chooser(host, false, &p_look)
        })
    }
    fn repair_connection(&mut self, provider: &Provider, tx: &mut rune::Tx) {
        open_builtin_setup(self, provider, None, tx);
    }
    fn usage_data(&self) -> Option<UsageDataView> {
        self.onboarding.usage_data()
    }
    fn set_usage_data_enabled(&mut self, enabled: bool) -> Result<(), String> {
        self.onboarding.set_usage_data_enabled(enabled)
    }
    fn mark_usage_notice_shown(&mut self) -> Result<(), String> {
        self.onboarding.mark_usage_notice_shown()
    }
    fn feature_capabilities(&self) -> Option<FeatureCapabilities> {
        self.onboarding.feature_capabilities()
    }
    fn onboarding_gemini_usage_scope(&self) -> Option<String> {
        Some(self.gemini_scope.clone())
    }
    fn set_gemini_usage_scope(&mut self, scope: &str) -> Result<(), String> {
        if let Some(message) = self.fail_scope.take() {
            return Err(message);
        }
        self.gemini_scope = scope.to_owned();
        Ok(())
    }
}

impl ProvidersHost for OnboardingProviderHost {
    fn providers_ui(&self) -> &ProvidersUi {
        &self.providers_ui
    }
    fn providers_ui_mut(&mut self) -> &mut ProvidersUi {
        &mut self.providers_ui
    }
    fn provider_list(&self) -> ProvidersLoad<'_> {
        match &self.onboarding.providers {
            ProvidersState::Loading => ProvidersLoad::Loading,
            ProvidersState::Failed => ProvidersLoad::Failed,
            ProvidersState::Ready(list) => ProvidersLoad::Ready(list),
        }
    }
    fn refetch_providers(&mut self) {
        self.provider_list_reads += 1;
    }
    fn catalog_status(&self) -> CatalogStatus {
        CatalogStatus { source: "bundled".to_owned(), fetched_at: None }
    }
    fn gemini_usage_scope(&self) -> Option<&str> {
        Some(&self.gemini_scope)
    }
    fn request(&mut self, request: ProvidersRequest) -> RequestId {
        let id = self.next_req;
        self.next_req += 1;
        self.requests.push((id, request));
        id
    }
}

fn mount_with_providers(host: OnboardingProviderHost) -> Harness<OnboardingProviderHost> {
    fn view(s: &OnboardingProviderHost, cx: &mut Cx<OnboardingProviderHost>) -> El {
        let look = s.onboarding_look();
        let p_look = aiden_feature_providers::Look { p: look.p, t: look.t, m: look.m };
        let mut root = col().w_full().h_full().child(aiden_feature_onboarding::view(s, cx));
        for overlay in aiden_feature_providers::dialogs::overlays(s, &p_look) {
            root = root.child(overlay);
        }
        root
    }
    Harness::mount(host, view, (1280.0, 800.0), false)
}

/// ts: onboarding validates the chosen key, records a usable model and waits for Finish
#[test]
fn onboarding_validates_the_chosen_key_records_a_usable_model_and_waits_for_finish() {
    let mut anthropic = ready_provider("anthropic", "Anthropic");
    anthropic.has_key = false;
    anthropic.auth_methods = Some(json!([{ "type": "api_key", "canLogin": true, "label": "API key" }]));
    let mut h = mount_with_providers(OnboardingProviderHost::new(anthropic.clone(), "models_and_transcription"));
    h.settle();

    let api_key_btn = h.by_role("button", "I have an API key Use a key from your AI provider.").expect("API key route");
    assert!(h.click(api_key_btn.key()));
    let anthropic_btn = h.by_role("button", "Anthropic").expect("Anthropic button");
    assert!(h.click(anthropic_btn.key()));
    assert!(h.by_key(KEY_DIALOG).is_some());

    // Rejected key shows error and records no progress.
    assert!(h.click(KEY_INPUT));
    h.type_text("rejected-fixture");
    let validate_btn = h.by_role("button", "Validate key").expect("Validate key");
    assert!(h.click(validate_btn.key()));
    let (req_id, req) = h.state().requests.last().cloned().expect("validate request");
    assert_eq!(
        req,
        ProvidersRequest::ValidateKey { provider_id: "anthropic".to_owned(), key: "rejected-fixture".to_owned() }
    );
    h.update(|s, tx| {
        deliver(s, req_id, ProvidersReply::Provider(Err("The provider rejected this key.".to_owned())), tx)
    });
    h.settle();
    assert!(has_text(&h, "The provider rejected this key."));
    assert!(!h.state().onboarding.calls.iter().any(|c| matches!(c, FakeCall::Progress(_, _))));

    // Accepted key confirms Anthropic ready for chat, still waiting for Continue setup + Finish.
    h.update(|s, _| {
        if let Some(d) = &mut s.providers_ui.key_dialog {
            d.key = rune::TextEdit::new("fixture-key");
        }
    });
    h.settle();
    let validate_btn = h.by_role("button", "Validate key").expect("Validate key");
    assert!(h.click(validate_btn.key()));
    let (req_id, req) = h.state().requests.last().cloned().expect("validate request 2");
    assert_eq!(
        req,
        ProvidersRequest::ValidateKey { provider_id: "anthropic".to_owned(), key: "fixture-key".to_owned() }
    );
    h.update(|s, tx| {
        if let Some(p) = s.provider_mut("anthropic") {
            p.has_key = true;
        }
        let updated = match &s.onboarding.providers {
            ProvidersState::Ready(list) => list[0].clone(),
            _ => unreachable!(),
        };
        deliver(s, req_id, ProvidersReply::KeyStored { provider: updated.clone(), catalog_warning: None }, tx);
        machine::provider_connected(s, &updated);
    });
    h.settle();
    assert!(has_text(&h, "Anthropic is ready for chat"));
    assert!(has_text(&h, "gpt-test"));
    assert!(!h.state().onboarding.calls.iter().any(|c| matches!(c, FakeCall::Progress(_, _))));

    // Continue setup records provider progress and enters Finish setup.
    assert!(h.click(NEXT_KEY));
    h.settle();
    assert!(
        h.state().onboarding.calls.contains(&FakeCall::Progress(SatisfiedStep::Provider, Some("anthropic".to_owned())))
    );
    assert!(h.by_role("heading", "Finish setup").is_some());
    assert!(!h.state().onboarding.calls.iter().any(|c| matches!(c, FakeCall::Outcome(_, _))));

    // Start using Aiden records completed outcome.
    assert!(h.click(NEXT_KEY));
    h.settle();
    assert!(
        h.state()
            .onboarding
            .calls
            .contains(&FakeCall::Outcome(OnboardingOutcome::Completed, Some("anthropic".to_owned())))
    );
}

/// ts: a sign-in finishing after cancellation leaves the user's deferred setup intact
#[test]
fn a_sign_in_finishing_after_cancellation_leaves_the_users_deferred_setup_intact() {
    let mut openai = ready_provider("openai", "OpenAI");
    openai.has_key = false;
    openai.auth_methods = Some(json!([{ "type": "oauth", "canLogin": true, "label": "Sign in with OpenAI" }]));
    let mut h = mount_with_providers(OnboardingProviderHost::new(openai, "models_and_transcription"));
    h.settle();

    let account_btn =
        h.by_role("button", "I have an account Sign in with ChatGPT or another service.").expect("account route");
    assert!(h.click(account_btn.key()));
    let chatgpt_btn = h.by_role("button", "ChatGPT").expect("ChatGPT choice");
    assert!(h.click(chatgpt_btn.key()));
    assert!(h.by_key(BUILTIN_DIALOG).is_some());

    let sign_in = h.by_role("button", "Sign in with OpenAI").expect("Sign in with OpenAI");
    assert!(h.click(sign_in.key()));
    let (auth_req_id, _) = h
        .state()
        .requests
        .iter()
        .find(|(_, r)| matches!(r, ProvidersRequest::StartBuiltinAuth { provider_id, .. } if provider_id == "openai"))
        .cloned()
        .expect("StartBuiltinAuth request");

    // Close dialog and choose Set up later -> Finish setup.
    let close_btn = h.all_by_role("button").into_iter().find(|b| b.name() == Some("Close")).expect("Close dialog");
    assert!(h.click(close_btn.key()));
    h.settle();
    if h.by_key(BUILTIN_DIALOG).is_some() {
        h.update(|s, _| s.providers_ui.builtin = None);
        h.settle();
    }
    assert!(h.click(SKIP_KEY));
    h.settle();
    assert!(h.by_role("heading", "Finish setup").is_some());

    // Late sign-in completion reconciles inventory without overwriting the deferred outcome.
    let reads_before = h.state().provider_list_reads;
    h.update(|s, tx| {
        if let Some(p) = s.provider_mut("openai") {
            p.has_key = true;
        }
        let updated = match &s.onboarding.providers {
            ProvidersState::Ready(list) => list[0].clone(),
            _ => unreachable!(),
        };
        deliver(s, auth_req_id, ProvidersReply::Provider(Ok(updated)), tx);
        s.reload_providers();
    });
    h.settle();
    assert!(h.state().provider_list_reads > reads_before, "reconcile the credential commit with provider inventory");

    assert!(h.click(NEXT_KEY));
    h.settle();
    assert!(h.state().onboarding.calls.contains(&FakeCall::Outcome(OnboardingOutcome::Deferred, None)));
    assert!(!h.state().onboarding.calls.iter().any(|c| matches!(c, FakeCall::Progress(SatisfiedStep::Provider, _))));
}

/// ts: Google repair saves the missing key, requests chat access and confirms a usable connection
#[test]
fn google_repair_saves_the_missing_key_requests_chat_access_and_confirms_a_usable_connection() {
    let mut google = ready_provider("google", "Google");
    google.has_key = false;
    google.can_logout = Some(true);
    google.auth_methods = Some(json!([{ "type": "api_key", "canLogin": true, "label": "API key" }]));
    let mut h = mount_with_providers(OnboardingProviderHost::new(google, "transcription_only"));
    h.settle();

    let repair_btn = h.by_role("button", "Finish connection: Google").expect("Finish connection: Google");
    assert!(h.click(repair_btn.key()));
    assert!(h.by_key(BUILTIN_DIALOG).is_some());

    let api_key_btn = h.by_role("button", "API key").expect("API key method");
    assert!(h.click(api_key_btn.key()));
    h.settle();

    assert!(h.click(BUILTIN_KEY_INPUT));
    h.type_text("replacement-fixture");
    let save_btn = h
        .by_role("button", "Save key")
        .or_else(|| h.by_role("button", "Continue"))
        .expect("Save key / Continue button");
    assert!(h.click(save_btn.key()));
    let (auth_req_id, _) = h
        .state()
        .requests
        .iter()
        .find(|(_, r)| {
            matches!(r, ProvidersRequest::SetBuiltinKey { provider_id, key } if provider_id == "google" && key == "replacement-fixture")
        })
        .cloned()
        .expect("SetBuiltinKey for google");

    // Key saved and auth done -> opens "Set up Google Gemini access?" dialog, scope still transcription_only.
    h.update(|s, tx| {
        if let Some(p) = s.provider_mut("google") {
            p.has_key = true;
        }
        let updated = match &s.onboarding.providers {
            ProvidersState::Ready(list) => list[0].clone(),
            _ => unreachable!(),
        };
        deliver(s, auth_req_id, ProvidersReply::Provider(Ok(updated.clone())), tx);
        machine::provider_connected(s, &updated);
    });
    h.settle();
    assert!(h.by_key(GOOGLE_ACCESS_DIALOG_KEY).is_some());
    assert_eq!(h.state().gemini_scope, "transcription_only", "saving a key must wait for explicit chat access consent");
    assert!(!h.state().onboarding.calls.iter().any(|c| matches!(c, FakeCall::Progress(_, _))));

    // Choose Models + transcription and Save Gemini access.
    assert!(h.click(GOOGLE_SCOPE_MODELS_KEY));
    assert!(h.click(GOOGLE_SCOPE_SAVE_KEY));
    h.settle();
    assert!(h.by_key(GOOGLE_ACCESS_DIALOG_KEY).is_none());
    assert!(has_text(&h, "Google is ready for chat"));

    // Continue setup records provider progress for google and enters Finish setup.
    assert!(h.click(NEXT_KEY));
    h.settle();
    assert!(h.by_role("heading", "Finish setup").is_some());
    assert!(
        h.state().onboarding.calls.contains(&FakeCall::Progress(SatisfiedStep::Provider, Some("google".to_owned())))
    );
}

/// Google with a key but transcription-only access goes straight to the access dialog. Keeping
/// transcription alone saves and closes without claiming a chat connection, and a failed save
/// stays in the dialog.
#[test]
fn google_with_a_key_reviews_chat_access_without_a_false_connection() {
    let mut google = ready_provider("google", "Google");
    google.can_logout = Some(true);
    let mut h = mount_with_providers(OnboardingProviderHost::new(google, "transcription_only"));
    h.settle();

    assert!(h.by_role("button", "Finish connection: Google").is_none());
    let review = h.by_role("button", "Review chat access: Google").expect("Review chat access: Google");
    assert!(h.click(review.key()));
    h.settle();
    assert!(h.by_key(BUILTIN_DIALOG).is_none(), "the key is already saved");
    assert!(h.by_key(GOOGLE_ACCESS_DIALOG_KEY).is_some());
    assert!(has_text(&h, "Privacy & device access"));

    // Transcription only, as it opened: saved, closed, and no connection or error.
    assert!(h.click(GOOGLE_SCOPE_SAVE_KEY));
    h.settle();
    assert!(h.by_key(GOOGLE_ACCESS_DIALOG_KEY).is_none());
    assert!(h.state().onboarding.ui.connected.is_none());
    assert_eq!(h.state().onboarding.ui.provider_error, None);

    // A failed save keeps the dialog, its choice and the reason.
    assert!(h.click(GOOGLE_REPAIR_KEY));
    h.settle();
    h.update(|s, _| s.fail_scope = Some("disk full".to_owned()));
    assert!(h.click(GOOGLE_SCOPE_MODELS_KEY));
    h.settle();
    assert!(h.click(GOOGLE_SCOPE_SAVE_KEY));
    h.settle();
    assert!(h.by_key(GOOGLE_SCOPE_ERROR_KEY).is_some());
    assert_eq!(h.state().onboarding.ui.google_scope_dialog.as_deref(), Some("models_and_transcription"));

    // Escape closes it and gives the opener its focus back.
    h.press("Escape");
    h.settle();
    assert!(h.by_key(GOOGLE_ACCESS_DIALOG_KEY).is_none());
    assert_eq!(h.focused().as_deref(), Some(GOOGLE_REPAIR_KEY));
}

/// Back waits like Finish does while the first Bot is being made, so its chat can open.
#[test]
fn back_waits_while_the_first_bot_is_being_made() {
    let mut host = host_after_provider(Ok(true), false, None, None, None);
    host.ui.creating_bot = true;
    let index = host.ui.index;
    let mut h = mount(host);
    h.click(BACK_KEY);
    h.update(|s, tx| {
        s.ui.creating_bot = true;
        machine::back(s, tx);
    });
    assert_eq!(h.state().ui.index, index);
}

/// ts: OnboardingFlow threads designLive through to the Design Mode tour tile on darwin
#[test]
fn onboarding_flow_threads_design_live_through_to_the_design_mode_tour_tile_on_darwin() {
    let mut off_host = host_after_provider(Ok(true), false, None, None, None);
    off_host.capabilities = Some(caps(Platform::MacOs, false, Some(true), Some(false)));
    off_host.ui.features_open = true;
    let mut h_off = mount(off_host);
    h_off.settle();
    assert!(h_off.by_role("heading", "Finish setup").is_some());
    let off_tile = h_off.by_key(&tile_key("designMode")).expect("Design Mode tile renders when designLive is off");
    let off_label = off_tile.info.label.as_deref().unwrap_or("");
    assert!(off_label.contains("notes, shapes, flows, images, and static files"), "got: {off_label}");
    assert!(!off_label.contains("localhost only"), "got: {off_label}");
    assert!(h_off.by_key(&description_key("designMode")).is_some());
    assert!(h_off.by_key(EXPLORE_KEY).is_some());

    let mut live_host = host_after_provider(Ok(true), false, None, None, None);
    live_host.capabilities = Some(caps(Platform::MacOs, false, Some(true), Some(true)));
    live_host.ui.features_open = true;
    let mut h_live = mount(live_host);
    h_live.settle();
    assert!(h_live.by_role("heading", "Finish setup").is_some());
    let live_tile = h_live.by_key(&tile_key("designMode")).expect("Design Mode tile renders when designLive is on");
    let live_label = live_tile.info.label.as_deref().unwrap_or("");
    assert!(live_label.contains("routes and component cards live"), "got: {live_label}");
    assert!(live_label.contains("localhost only"), "got: {live_label}");
}
