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
use aiden_feature_providers::dialogs::{BUILTIN_DIALOG, deliver, open_builtin_setup};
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

fn legacy_bots_step_host(
    notice_decision: Option<&str>,
    fail_access_notice: Option<&str>,
    fail_create_first_bot: Option<&str>,
) -> FakeOnboardingHost {
    let mut host = host_after_provider(Ok(true), true, notice_decision, fail_access_notice, fail_create_first_bot);
    host.ui.first_bot_shown = true;
    host
}

fn has_text<S>(h: &Harness<S>, needle: &str) -> bool {
    texts(h).iter().any(|t| t.contains(needle))
}

/// ts: a first run makes the first Bot silently and says what a Bot is, with no starter carousel
#[test]
fn a_first_run_makes_the_first_bot_silently_and_says_what_a_bot_is_with_no_starter_carousel() {
    let host = legacy_bots_step_host(None, None, None);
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
    let host = legacy_bots_step_host(None, None, None);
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
    let host = legacy_bots_step_host(Some("customize_first"), None, None);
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
    let host = legacy_bots_step_host(None, None, None);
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
    let host = legacy_bots_step_host(None, Some("Bot access is unavailable."), None);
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
    let host = legacy_bots_step_host(Some("customize_first"), Some("Bot access is unavailable."), None);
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

    assert!(h.by_role("heading", "Project folder & safety").is_some());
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

    assert!(h.by_role("heading", "Project folder & safety").is_some());
    assert!(!h.state().calls.iter().any(|c| matches!(c, FakeCall::BotsList)));
    assert!(!h.state().calls.iter().any(|c| matches!(c, FakeCall::CreateFirstBot)));
    let stepper = h.by_role("list", "Setup steps").expect("Setup steps stepper");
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

    assert!(h.by_role("heading", "Project folder & safety").is_some());
    assert!(!h.state().calls.iter().any(|c| matches!(c, FakeCall::CreateFirstBot)));
}

/// ts: making the first Bot that fails offers only Try again, which makes it
#[test]
fn making_the_first_bot_that_fails_offers_only_try_again_which_makes_it() {
    let host = legacy_bots_step_host(None, None, Some("Bots are open in another Aiden window."));
    let mut h = mount(host);
    h.settle();

    assert!(h.by_key(FIRST_BOT_RETRY_KEY).is_some());
    assert!(!h.state().calls.contains(&FakeCall::Progress(SatisfiedStep::Bots, None)));

    h.update(|s, tx| {
        s.fail_create_first_bot = None;
        tx.scroll_into_view(FIRST_BOT_RETRY_KEY.to_owned());
    });
    h.settle();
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
    fn validate_onboarding_api_key(&mut self, provider_id: &str, key: &str) -> u64 {
        ProvidersHost::request(
            self,
            ProvidersRequest::ValidateKey { provider_id: provider_id.to_owned(), key: key.to_owned() },
        )
    }
    fn set_onboarding_builtin_key(&mut self, provider_id: &str, key: &str) -> u64 {
        ProvidersHost::request(
            self,
            ProvidersRequest::SetBuiltinKey { provider_id: provider_id.to_owned(), key: key.to_owned() },
        )
    }
    fn start_onboarding_builtin_oauth(&mut self, provider_id: &str, method_type: &str, _tx: &mut rune::Tx) -> u64 {
        ProvidersHost::request(
            self,
            ProvidersRequest::StartBuiltinAuth { provider_id: provider_id.to_owned(), method: method_type.to_owned() },
        )
    }
    fn cancel_onboarding_builtin_auth(&mut self, provider_id: &str) {
        ProvidersHost::request(self, ProvidersRequest::CancelBuiltinAuth { provider_id: provider_id.to_owned() });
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
    use aiden_feature_onboarding::view::{HOSTED_API_KEY_INPUT_KEY, VALIDATE_KEY_BUTTON_KEY};

    let mut anthropic = ready_provider("anthropic", "Anthropic");
    anthropic.has_key = false;
    anthropic.auth_methods = Some(json!([{ "type": "api_key", "canLogin": true, "label": "API key" }]));
    let mut h = mount_with_providers(OnboardingProviderHost::new(anthropic.clone(), "models_and_transcription"));
    h.settle();

    let anthropic_btn = h.by_key("onboarding-choice-anthropic").expect("Anthropic API key button");
    assert!(h.click(anthropic_btn.key()));
    h.settle();
    assert!(h.by_key(HOSTED_API_KEY_INPUT_KEY).is_some(), "inline API key input expands without a modal");
    assert!(h.state().onboarding.ui.api_key.is_secure(), "inline API key input must mask secrets");

    // Rejected key shows error and records no progress.
    assert!(h.click(HOSTED_API_KEY_INPUT_KEY));
    h.type_text("rejected-fixture");
    h.settle();
    assert!(h.click(VALIDATE_KEY_BUTTON_KEY));
    let (req_id, req) = h.state().requests.last().cloned().expect("validate request");
    assert_eq!(
        req,
        ProvidersRequest::ValidateKey { provider_id: "anthropic".to_owned(), key: "rejected-fixture".to_owned() }
    );
    h.update(|s, tx| {
        machine::on_hosted_key_validated(s, req_id, Err("The provider rejected this key.".to_owned()), tx);
    });
    h.settle();
    assert!(has_text(&h, "The provider rejected this key."));
    assert!(!h.state().onboarding.calls.iter().any(|c| matches!(c, FakeCall::Progress(_, _))));

    // Accepted key verifies Anthropic inline, still waiting for Continue + Start using Aiden.
    h.update(|s, _| {
        s.onboarding.ui.api_key = rune::TextEdit::new("fixture-key").secure();
    });
    h.settle();
    assert!(h.click(VALIDATE_KEY_BUTTON_KEY));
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
        machine::on_hosted_key_validated(s, req_id, Ok(updated), tx);
    });
    h.settle();
    assert!(has_text(&h, "Key verified — 1 model available."));
    assert!(!h.state().onboarding.calls.iter().any(|c| matches!(c, FakeCall::Progress(_, _))));

    // Continue records provider progress, clears the pasted key, and enters Project folder & safety.
    assert!(h.click(NEXT_KEY));
    h.settle();
    assert!(h.state().onboarding.ui.api_key.text.is_empty(), "pasted key cleared after Continue");
    assert!(h.state().onboarding.ui.api_key.is_secure());
    assert!(
        h.state().onboarding.calls.contains(&FakeCall::Progress(SatisfiedStep::Provider, Some("anthropic".to_owned())))
    );
    assert!(h.by_role("heading", "Project folder & safety").is_some());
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

    let chatgpt_btn = h.by_key("onboarding-choice-chatgpt").expect("ChatGPT choice");
    assert!(h.click(chatgpt_btn.key()));
    h.settle();

    let sign_in = h.by_role("button", "Sign in with OpenAI").expect("Sign in with OpenAI");
    assert!(h.click(sign_in.key()));
    let (auth_req_id, _) = h
        .state()
        .requests
        .iter()
        .find(|(_, r)| matches!(r, ProvidersRequest::StartBuiltinAuth { provider_id, .. } if provider_id == "openai"))
        .cloned()
        .expect("StartBuiltinAuth request");

    // Choose Skip provider -> advances to Step 3 and cancels the active sign-in.
    assert!(h.click(SKIP_KEY));
    h.settle();
    assert!(h.by_role("heading", "Project folder & safety").is_some());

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
        deliver(s, auth_req_id, ProvidersReply::Provider(Ok(updated.clone())), tx);
        machine::on_builtin_auth_finished(s, auth_req_id, "openai", Ok(updated));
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
    use aiden_feature_onboarding::view::{INLINE_AUTH_INPUT_KEY, INLINE_AUTH_SUBMIT_KEY};

    let mut google = ready_provider("google", "Google");
    google.has_key = false;
    google.can_logout = Some(true);
    google.auth_methods = Some(json!([{ "type": "api_key", "canLogin": true, "label": "API key" }]));
    let mut h = mount_with_providers(OnboardingProviderHost::new(google, "transcription_only"));
    h.settle();

    let repair_btn = h.by_role("button", "Finish connection: Google").expect("Finish connection: Google");
    assert!(h.click(repair_btn.key()));
    h.settle();
    assert!(h.by_key(BUILTIN_DIALOG).is_none(), "Finish expands the inline Google card instead of opening a modal");
    assert_eq!(h.state().onboarding.ui.builtin_choice_id.as_deref(), Some("google"));

    let api_key_btn = h.by_role("button", "API key").expect("API key method");
    assert!(h.click(api_key_btn.key()));
    h.settle();
    assert!(h.state().onboarding.ui.inline_auth.as_ref().is_some_and(|a| a.input.is_secure()));

    assert!(h.click(INLINE_AUTH_INPUT_KEY));
    h.type_text("replacement-fixture");
    assert!(h.click(INLINE_AUTH_SUBMIT_KEY));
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
        machine::on_builtin_auth_finished(s, auth_req_id, "google", Ok(updated));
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

    // Allowing chat records provider progress for google and enters Project folder & safety
    // (`949c8031c2:renderer/components/onboarding-flow.tsx:1363-1397`).
    assert!(h.by_role("heading", "Project folder & safety").is_some());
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
    assert_eq!(h.state().onboarding.ui.index, 1);
    assert_eq!(h.state().onboarding.ui.ready_provider_id, None);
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
    use aiden_feature_onboarding::get_started::{CAPABILITIES_DIALOG_KEY, capabilities_dialog};

    let mount_caps = |design_live: bool| {
        let mut host = FakeOnboardingHost::new();
        host.capabilities = Some(caps(Platform::MacOs, false, Some(true), Some(design_live)));
        host.ui.open = false;
        host.ui.get_started_capabilities_open = true;
        let mut h = Harness::mount(
            host,
            |s, _cx| {
                let look = s.onboarding_look();
                capabilities_dialog(s, &look).unwrap_or_else(col)
            },
            (1280.0, 900.0),
            false,
        );
        h.settle();
        h
    };

    let h_off = mount_caps(false);
    assert!(h_off.by_key(CAPABILITIES_DIALOG_KEY).is_some());
    let off_tile = h_off.by_key(&tile_key("designMode")).expect("Design Mode tile renders when designLive is off");
    let off_label = off_tile.info.label.as_deref().unwrap_or("");
    assert!(off_label.contains("notes, shapes, flows, images, and static files"), "got: {off_label}");
    assert!(!off_label.contains("localhost only"), "got: {off_label}");
    assert!(h_off.by_key(&description_key("designMode")).is_some());

    let h_live = mount_caps(true);
    assert!(h_live.by_key(CAPABILITIES_DIALOG_KEY).is_some());
    let live_tile = h_live.by_key(&tile_key("designMode")).expect("Design Mode tile renders when designLive is on");
    let live_label = live_tile.info.label.as_deref().unwrap_or("");
    assert!(live_label.contains("routes and component cards live"), "got: {live_label}");
    assert!(live_label.contains("localhost only"), "got: {live_label}");
    let _ = EXPLORE_KEY;
}

/// rust-only (R1): inline API key fields are masked (`.secure()`), manual OAuth code prompts stay
/// readable, and pasted API keys are cleared on Continue and Skip so Back never reveals them.
#[test]
fn step_two_api_keys_are_masked_and_cleared_on_continue_and_skip() {
    use aiden_feature_onboarding::view::{HOSTED_API_KEY_INPUT_KEY, INLINE_AUTH_INPUT_KEY, VALIDATE_KEY_BUTTON_KEY};
    use aiden_feature_onboarding::{InlineAuthEvent, InlineAuthQuestion};

    let google = Provider {
        id: "google".to_owned(),
        kind: "google".to_owned(),
        label: "Google".to_owned(),
        models: vec!["gemini-2.5-pro".to_owned()],
        needs_key: true,
        is_builtin: Some(true),
        auth_methods: Some(json!([
            { "type": "api_key", "label": "Gemini API key", "canLogin": true },
            { "type": "oauth", "label": "Sign in with Google", "canLogin": true }
        ])),
        ..Provider::default()
    };
    let mut host = FakeOnboardingHost::new();
    host.ui.index = 1;
    host.providers = ProvidersState::Ready(vec![google]);
    let mut h = mount(host);

    // 1. Hosted Anthropic/OpenAI API key field is always secure.
    assert!(h.state().ui.api_key.is_secure());
    assert!(h.click("onboarding-choice-anthropic"));
    h.settle();
    assert!(h.state().ui.api_key.is_secure());
    assert!(h.click(HOSTED_API_KEY_INPUT_KEY));
    h.type_text("sk-ant-secret-1");
    h.settle();
    assert!(h.state().ui.api_key.is_secure());
    assert!(h.click(VALIDATE_KEY_BUTTON_KEY));
    h.update(|s, tx| {
        let verified = Provider {
            id: "anthropic".to_owned(),
            kind: "anthropic".to_owned(),
            label: "Anthropic".to_owned(),
            models: vec!["claude-sonnet-4-6".to_owned()],
            needs_key: true,
            has_key: true,
            is_builtin: Some(true),
            ..Provider::default()
        };
        s.add_provider(verified.clone(), "claude-sonnet-4-6");
        let req_id = s.next_request_id - 1;
        machine::on_hosted_key_validated(s, req_id, Ok(verified), tx);
    });
    h.settle();

    // Advance via Continue -> Back: API key must be cleared and still secure.
    assert!(h.click(NEXT_KEY));
    h.settle();
    assert_eq!(h.state().ui.index, 2);
    assert!(h.state().ui.api_key.text.is_empty());
    assert!(h.state().ui.api_key.is_secure());
    assert!(h.click(BACK_KEY));
    h.settle();
    assert_eq!(h.state().ui.index, 1);
    assert!(h.state().ui.api_key.text.is_empty());
    assert!(h.state().ui.api_key.is_secure());

    // 2. Skip provider also clears any pasted API key before leaving Step 2.
    assert!(h.click("onboarding-choice-openai-key"));
    h.settle();
    assert!(h.click(HOSTED_API_KEY_INPUT_KEY));
    h.type_text("sk-openai-secret-2");
    h.settle();
    assert!(h.click(SKIP_KEY));
    h.settle();
    assert!(h.state().ui.api_key.text.is_empty());
    assert!(h.state().ui.api_key.is_secure());
    assert!(h.click(BACK_KEY));
    h.settle();
    assert!(h.state().ui.api_key.text.is_empty());

    // 3. Built-in API key field is secure; manual OAuth code prompt stays readable (!is_secure).
    assert!(h.click("onboarding-choice-google"));
    h.settle();
    assert!(h.click("onboarding-builtin-method-google-api_key"));
    h.settle();
    assert!(h.by_key(INLINE_AUTH_INPUT_KEY).is_some());
    assert!(h.state().ui.inline_auth.as_ref().is_some_and(|a| a.input.is_secure()));
    assert!(h.click("onboarding-inline-auth-cancel"));
    h.settle();

    assert!(h.click("onboarding-builtin-method-google-oauth"));
    h.settle();
    h.update(|s, tx| {
        machine::on_builtin_auth_event(
            s,
            InlineAuthEvent::Prompt {
                provider_id: "google".to_owned(),
                question: InlineAuthQuestion::ManualCode,
                message: "Paste redirect URL".to_owned(),
                placeholder: Some("http://127.0.0.1/callback".to_owned()),
            },
            tx,
        );
    });
    h.settle();
    assert!(h.by_key(INLINE_AUTH_INPUT_KEY).is_some());
    assert!(
        h.state().ui.inline_auth.as_ref().is_some_and(|a| !a.input.is_secure()),
        "manual OAuth code prompt stays readable"
    );
}

/// rust-only (R2): Google Antigravity renders the managed runtime section inline, requests local
/// status without downloading, disables Sign in while not installed, and enables it once installed.
#[test]
fn step_two_antigravity_gates_sign_in_on_runtime_install_without_downloading() {
    let antigravity = Provider {
        id: "antigravity".to_owned(),
        kind: "acp".to_owned(),
        label: "Google Antigravity".to_owned(),
        models: vec!["gemini-3-pro".to_owned()],
        needs_key: true,
        is_builtin: Some(true),
        auth_methods: Some(json!([
            { "type": "oauth", "label": "Sign in with Google", "canLogin": true }
        ])),
        ..Provider::default()
    };
    let mut host = FakeOnboardingHost::new();
    host.ui.index = 1;
    host.harness_ready = false;
    host.harness_hint = Some("Install Google Antigravity before signing in.".to_owned());
    host.providers = ProvidersState::Ready(vec![antigravity]);
    let mut h = mount(host);

    // Selecting Antigravity reads local runtime status and disables Sign in until installed.
    assert!(h.click("onboarding-choice-antigravity"));
    h.settle();
    assert!(h.state().calls.contains(&FakeCall::RequestHarnessStatus("antigravity".to_owned())));
    assert!(h.by_key("harness-runtime-section").is_some(), "runtime section rendered inside card");
    assert!(
        h.by_key("onboarding-harness-sign-in-hint")
            .and_then(|n| n.info.text)
            .is_some_and(|t| t.contains("Install Google Antigravity before signing in."))
    );
    let sign_in_btn = h.by_key("onboarding-builtin-method-antigravity-oauth").expect("Sign in button");
    assert!(sign_in_btn.info.disabled, "Sign in must stay disabled until runtime is installed");
    let _ = h.click("onboarding-builtin-method-antigravity-oauth");
    h.settle();
    assert!(!h.state().calls.iter().any(|c| matches!(c, FakeCall::StartBuiltinOAuth { .. })));

    // Once installed, Sign in enables and dispatches StartBuiltinOAuth.
    h.update(|s, _| {
        s.harness_ready = true;
        s.harness_hint = None;
    });
    h.settle();
    let sign_in_btn = h.by_key("onboarding-builtin-method-antigravity-oauth").expect("Sign in button");
    assert!(!sign_in_btn.info.disabled, "Sign in enables once runtime is installed");
    assert!(h.click("onboarding-builtin-method-antigravity-oauth"));
    h.settle();
    assert!(h.state().calls.contains(&FakeCall::StartBuiltinOAuth {
        provider_id: "antigravity".to_owned(),
        method_type: "oauth".to_owned(),
    }));
}

/// rust-only (R3): out-of-order endpoint discovery replies and late errors from a cancelled
/// sign-in are strictly ignored by exact request id.
#[test]
fn step_two_ignores_out_of_order_endpoint_and_cancelled_signin_replies() {
    use aiden_feature_onboarding::OnboardingEndpointDiscovery;
    use aiden_feature_onboarding::view::{CHECK_SERVER_BUTTON_KEY, SERVER_URL_INPUT_KEY};

    let copilot = Provider {
        id: "github-copilot".to_owned(),
        kind: "openai".to_owned(),
        label: "GitHub Copilot".to_owned(),
        models: vec!["gpt-4.1".to_owned()],
        needs_key: true,
        is_builtin: Some(true),
        auth_methods: Some(json!([
            { "type": "oauth", "label": "Sign in with GitHub", "canLogin": true }
        ])),
        ..Provider::default()
    };
    let mut host = FakeOnboardingHost::new();
    host.ui.index = 1;
    host.providers = ProvidersState::Ready(vec![copilot]);
    let mut h = mount(host);

    // Part A: Check server for slow address A, press Continue while check is running -> late A
    // reply ignored, failed Continue unlocks address field & Check button (Minor 1), editing
    // address clears stale error (Minor 3), then retry Continue succeeds with B's models.
    assert!(h.click("onboarding-choice-ollama"));
    h.settle();
    assert!(h.click(SERVER_URL_INPUT_KEY));
    h.type_text("http://127.0.0.1:11434/v1");
    h.settle();
    assert!(h.click(CHECK_SERVER_BUTTON_KEY));
    h.settle();
    let req_a = h.state().next_request_id - 1;
    assert!(h.state().ui.checking_server);

    // Press Continue while Check server is still in flight (replaces pending check and resets
    // checking_server so the address field cannot lock if Continue fails).
    assert!(h.click(NEXT_KEY));
    h.settle();
    let req_fail = h.state().next_request_id - 1;
    assert_ne!(req_a, req_fail);
    assert!(!h.state().ui.checking_server, "Continue must reset checking_server");

    // Late reply for A arrives first -> strictly ignored (must not save or advance).
    h.update(|s, tx| {
        machine::on_endpoint_discovered(
            s,
            req_a,
            Ok(OnboardingEndpointDiscovery {
                models: vec!["model-from-A".to_owned()],
                ..OnboardingEndpointDiscovery::default()
            }),
            tx,
        );
    });
    h.settle();
    assert_eq!(h.state().ui.index, 1, "late reply A must not advance");
    assert!(!h.state().calls.iter().any(|c| matches!(c, FakeCall::SaveEndpoint(_))), "A must not save");

    // First Continue fails -> address field and Check server button stay unlocked (not stuck on Checking…).
    h.update(|s, tx| {
        machine::on_endpoint_discovered(s, req_fail, Err("Connection refused.".to_owned()), tx);
    });
    h.settle();
    assert!(has_text(&h, "Connection refused."));
    assert!(!h.state().ui.checking_server);
    assert!(!h.by_key(SERVER_URL_INPUT_KEY).expect("server URL input").info.disabled, "address field must unlock");
    let check_btn = h.by_key(CHECK_SERVER_BUTTON_KEY).expect("Check server button");
    assert!(!check_btn.info.disabled, "Check server button must unlock after failed Continue");
    assert!(has_text(&h, "Check server"), "Check server label must not stay stuck on Checking…");

    // Editing the address through the real control immediately clears the stale error (Minor 3).
    h.update(|s, _| s.ui.base_url = rune::TextEdit::new(""));
    assert!(h.click(SERVER_URL_INPUT_KEY));
    h.type_text("http://127.0.0.1:11435/v1");
    h.settle();
    assert!(!has_text(&h, "Connection refused."), "editing server URL clears stale error");

    // Press Continue on the edited address B -> reply for B saves B with B's models and advances.
    assert!(h.click(NEXT_KEY));
    h.settle();
    let req_b = h.state().next_request_id - 1;
    assert_ne!(req_fail, req_b);
    h.update(|s, tx| {
        machine::on_endpoint_discovered(
            s,
            req_b,
            Ok(OnboardingEndpointDiscovery {
                models: vec!["model-from-B".to_owned()],
                ..OnboardingEndpointDiscovery::default()
            }),
            tx,
        );
    });
    h.settle();
    let save_id = h.state().next_request_id - 1;
    let saved_b = h
        .state()
        .calls
        .iter()
        .find_map(|c| match c {
            FakeCall::SaveEndpoint(p) => Some(p.clone()),
            _ => None,
        })
        .expect("SaveEndpoint called for B");
    assert_eq!(saved_b.base_url, "http://127.0.0.1:11435/v1");
    assert_eq!(saved_b.models, vec!["model-from-B".to_owned()]);
    h.update(|s, tx| {
        s.add_provider(saved_b.clone(), "model-from-B");
        machine::on_endpoint_saved(s, save_id, Ok(saved_b.clone()), tx);
    });
    h.settle();
    assert_eq!(h.state().ui.index, 2);
    assert!(h.state().calls.contains(&FakeCall::PersistModel("custom:ollama".to_owned(), "model-from-B".to_owned())));

    // Part B: Sign-in Cancel followed by retry -> late cancel error from req_1 ignored.
    h.update(|s, _| {
        s.ui.index = 1;
        s.ui.more_providers_open = true;
        machine::select_builtin_provider(s, "github-copilot");
    });
    h.settle();
    h.update(|s, tx| {
        machine::start_builtin_auth(s, "github-copilot", "oauth", "Sign in with GitHub", tx);
    });
    let req_1 = h.state().next_request_id - 1;
    h.update(|s, _| machine::cancel_active_inline_auth(s));
    assert!(h.state().ui.inline_auth.is_none());

    h.update(|s, tx| {
        machine::start_builtin_auth(s, "github-copilot", "oauth", "Sign in with GitHub", tx);
    });
    let req_2 = h.state().next_request_id - 1;
    assert_ne!(req_1, req_2);

    h.update(|s, _| {
        machine::on_builtin_auth_finished(s, req_1, "github-copilot", Err("Sign-in was cancelled.".to_owned()));
    });
    assert!(h.state().ui.inline_auth.is_some(), "late cancel from req_1 must not close req_2");
    assert!(h.state().ui.provider_error.is_none(), "late cancel from req_1 must not set error on req_2");
}

/// rust-only (Minors 1, 2, 4, 5): hidden-model providers never verify/advance, unconfigurable
/// built-in cards are disabled, clicking a selected built-in card toggles it closed, and OAuth
/// instructions render inline.
#[test]
fn step_two_hidden_models_unconfigurable_cards_toggle_and_instructions() {
    use aiden_feature_onboarding::InlineAuthEvent;
    use aiden_feature_onboarding::machine::SCROLL_KEY;
    use aiden_feature_onboarding::view::{HOSTED_API_KEY_INPUT_KEY, MORE_PROVIDERS_KEY, VALIDATE_KEY_BUTTON_KEY};

    let env_only = Provider {
        id: "amazon-bedrock".to_owned(),
        kind: "bedrock".to_owned(),
        label: "Amazon Bedrock".to_owned(),
        models: vec!["claude-3-7".to_owned()],
        needs_key: true,
        is_builtin: Some(true),
        auth_methods: None,
        ..Provider::default()
    };
    let google = Provider {
        id: "google".to_owned(),
        kind: "google".to_owned(),
        label: "Google".to_owned(),
        models: vec!["gemini-2.5-pro".to_owned()],
        needs_key: true,
        is_builtin: Some(true),
        auth_methods: Some(json!([
            { "type": "oauth", "label": "Sign in with Google", "canLogin": true }
        ])),
        ..Provider::default()
    };
    let mut host = FakeOnboardingHost::new();
    host.ui.index = 1;
    host.providers = ProvidersState::Ready(vec![env_only, google]);
    let mut h = mount(host);

    // Minor 1: Anthropic validates with models present, but available_chat_model returns None (all hidden).
    assert!(h.click("onboarding-choice-anthropic"));
    h.settle();
    assert!(h.click(HOSTED_API_KEY_INPUT_KEY));
    h.type_text("sk-ant-hidden");
    h.settle();
    assert!(h.click(VALIDATE_KEY_BUTTON_KEY));
    h.update(|s, tx| {
        let verified = Provider {
            id: "anthropic".to_owned(),
            kind: "anthropic".to_owned(),
            label: "Anthropic".to_owned(),
            models: vec!["claude-sonnet-4-6".to_owned()],
            default_model: Some("claude-sonnet-4-6".to_owned()),
            needs_key: true,
            has_key: true,
            is_builtin: Some(true),
            ..Provider::default()
        };
        let req_id = s.next_request_id - 1;
        machine::on_hosted_key_validated(s, req_id, Ok(verified), tx);
    });
    h.settle();
    assert!(h.state().ui.validated_hosted.is_none());
    assert!(has_text(&h, "no available chat model"));

    // Minor 2 + 5: Google card opens, renders the instructions, and toggles closed on second click.
    assert!(h.click("onboarding-choice-google"));
    h.settle();
    assert_eq!(h.state().ui.builtin_choice_id.as_deref(), Some("google"));
    h.update(|s, tx| {
        machine::start_builtin_auth(s, "google", "oauth", "Sign in with Google", tx);
        machine::on_builtin_auth_event(
            s,
            InlineAuthEvent::AuthUrl {
                provider_id: "google".to_owned(),
                url: "https://example.com/auth".to_owned(),
                instructions: "Finish signing in in your browser window.".to_owned(),
            },
            tx,
        );
    });
    h.settle();
    assert!(has_text(&h, "Finish signing in in your browser window."));
    assert!(h.click("onboarding-choice-google"));
    h.settle();
    assert_eq!(h.state().ui.builtin_choice_id, None, "second press toggles built-in card closed");

    // Minor 4: unconfigurable built-in under More providers is disabled.
    assert!(h.click(MORE_PROVIDERS_KEY));
    h.settle();
    h.wheel(SCROLL_KEY, -500.0);
    h.settle();
    let bedrock = h.by_key("onboarding-choice-more-amazon-bedrock").expect("Bedrock card");
    assert!(bedrock.info.disabled, "unconfigurable built-in card must be disabled");
}

/// `startInlineAuth` (onboarding-flow.tsx:1433-1608): one message at a time, a question
/// replaces the link unless it is the pasted redirect, and an answer clears the question.
#[test]
fn an_inline_sign_in_asks_chooses_and_continues() {
    use aiden_feature_onboarding::view::{INLINE_AUTH_SUBMIT_KEY, MORE_PROVIDERS_KEY, inline_auth_option_key};
    use aiden_feature_onboarding::{InlineAuthEvent, InlineAuthOption, InlineAuthQuestion};

    const LINK: &str = "onboarding-inline-auth-open-url";
    let copilot = Provider {
        id: "github-copilot".to_owned(),
        kind: "openai".to_owned(),
        label: "GitHub Copilot".to_owned(),
        models: vec!["gpt-5".to_owned()],
        needs_key: true,
        is_builtin: Some(true),
        auth_methods: Some(json!([{ "type": "oauth", "label": "GitHub Copilot", "canLogin": true }])),
        ..Provider::default()
    };
    let mut host = FakeOnboardingHost::new();
    host.ui.index = 1;
    host.providers = ProvidersState::Ready(vec![copilot.clone()]);
    let mut h = mount(host);
    assert!(h.click(MORE_PROVIDERS_KEY));
    h.settle();
    assert!(h.click("onboarding-choice-more-github-copilot"));
    h.settle();
    assert!(h.click("onboarding-builtin-method-github-copilot-oauth"));
    h.settle();
    assert!(has_text(&h, "Starting GitHub Copilot sign-in…"));
    let event = |h: &mut Harness<FakeOnboardingHost>, event: InlineAuthEvent| {
        h.update(move |s, tx| machine::on_builtin_auth_event(s, event, tx));
        h.settle();
    };
    let ask = |question, message: &str| InlineAuthEvent::Prompt {
        provider_id: "github-copilot".to_owned(),
        question,
        message: message.to_owned(),
        placeholder: None,
    };
    let page = || InlineAuthEvent::AuthUrl {
        provider_id: "github-copilot".to_owned(),
        url: "https://github.com/login/device".to_owned(),
        instructions: "Use code ABCD-1234 in the browser that just opened.".to_owned(),
    };

    // "blank for github.com": an empty answer is an answer.
    event(&mut h, page());
    event(&mut h, ask(InlineAuthQuestion::Text, "GitHub Enterprise URL/domain (blank for github.com)"));
    assert!(h.by_key(LINK).is_none(), "a question replaces the link");
    assert!(h.click(INLINE_AUTH_SUBMIT_KEY));
    h.settle();
    let answers = |h: &Harness<FakeOnboardingHost>| -> Vec<String> {
        h.state()
            .calls
            .iter()
            .filter_map(|call| match call {
                FakeCall::RespondBuiltinAuth { value, .. } => Some(value.clone()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(answers(&h), [""]);
    assert!(has_text(&h, "Continuing sign-in…"));
    assert!(h.by_key(INLINE_AUTH_SUBMIT_KEY).is_none(), "an answered question is gone");

    event(&mut h, page());
    assert!(has_text(&h, "Use code ABCD-1234 in the browser that just opened."));
    assert!(!has_text(&h, "Continuing sign-in…"), "one message at a time");
    event(&mut h, ask(InlineAuthQuestion::ManualCode, "Paste the code"));
    assert!(h.by_key(LINK).is_some(), "a pasted redirect is a fallback for the open page");
    assert!(!h.click(INLINE_AUTH_SUBMIT_KEY) || answers(&h).len() == 1, "a code cannot be empty");

    let options = ["One", "Two"].map(|label| InlineAuthOption {
        id: label.to_lowercase(),
        label: label.to_owned(),
        description: None,
    });
    event(&mut h, ask(InlineAuthQuestion::Select(options.to_vec()), "Which account?"));
    assert!(h.click(&inline_auth_option_key(1)));
    h.settle();
    assert_eq!(answers(&h), ["", "two"]);
}
