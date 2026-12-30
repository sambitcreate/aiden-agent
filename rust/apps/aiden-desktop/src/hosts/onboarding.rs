//! `OnboardingHost` and the provider chooser the onboarding machine draws.

use aiden_feature_onboarding::ProvidersState as OnboardingProvidersState;
use aiden_feature_onboarding::{
    ChooserView, OnboardingHost, OnboardingProviderChoice, OnboardingUi, OnboardingWorkspaceSummary, UsageDataView,
};
use aiden_icons::lucide;
use aiden_json::{Object, Value};
use aiden_provider_prefs::model_picker_data::{InfoByValue, create_model_entries};
use aiden_provider_prefs::types::Provider;
use aiden_settings_core::onboarding::{
    OnboardingOutcome, OnboardingReadiness, OnboardingSnapshot, OnboardingState, SatisfiedStep,
};
use aiden_theme::generated::RADII;
use aiden_theme::{AppearanceConfig, AppearanceMode, PresetId, Scheme, preset_variant};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Focus, ListSearch};
use rune::{El, ScrollSpec, Tx, col, el, row, text};

use crate::app::App;

/// `ONBOARDING_GET_STARTED_DISMISSED_KEY` persisted in local `<userData>/rust-ui-state.json`.
pub const GET_STARTED_DISMISSED_KEY: &str = "aiden:onboarding:v2:get-started-dismissed";

/// Loads onboarding snapshot into `s.onboarding_ui` (and reopens when requested from Settings → About).
pub(crate) fn reload_onboarding_state(s: &mut App, reopen: bool) {
    let profile_name = s.services.profile.name().ok().flatten();
    let profile_ready = profile_name.as_deref().is_some_and(|n| !n.trim().is_empty());
    let providers = crate::providers::onboarding::onboarding_providers(&s.providers.list);
    let snapshot = s.services.onboarding.snapshot(profile_ready, &providers).map_err(|e| e.to_string());
    aiden_feature_onboarding::machine::loaded(s, snapshot);
    if let Some(name) = profile_name
        && !name.trim().is_empty()
    {
        s.onboarding_ui.name = rune::TextEdit::new(name);
    }
    if reopen {
        crate::ui_state::persist(s, GET_STARTED_DISMISSED_KEY, "");
        aiden_feature_onboarding::machine::reopen(s);
        s.sync();
    } else {
        let ui_state = crate::ui_state::load(s);
        s.onboarding_ui.get_started_dismissed =
            ui_state.get(GET_STARTED_DISMISSED_KEY).and_then(aiden_json::Value::as_str) == Some("true");
    }
}

/// Forwards a provider reply or saved provider id into Step 2 when onboarding is open.
/// Any request originated by an inline Step 2 flow is tracked in `onboarding_request_ids` and
/// routed exclusively by exact request id so late replies never hijack a newer selection.
pub(crate) fn handle_onboarding_provider_completion(
    s: &mut App,
    id: aiden_feature_providers::RequestId,
    request: Option<&aiden_feature_providers::ProvidersRequest>,
    inline_reply: Option<aiden_feature_providers::ProvidersReply>,
    saved: Option<&str>,
    tx: &mut Tx,
) {
    if s.onboarding_ui.onboarding_request_ids.remove(&id) {
        if let Some(reply) = inline_reply {
            deliver_inline_provider_reply(s, id, request, reply, tx);
        }
        return;
    }
    if let Some(saved) = saved
        && s.onboarding_ui.open
        && aiden_feature_onboarding::machine::step(s) == aiden_feature_onboarding::Step::Provider
        && let Some(provider) = s.providers.list.iter().find(|p| p.id == saved).cloned()
    {
        aiden_feature_onboarding::machine::provider_connected(s, &provider, tx);
    }
}

/// Captures a clone of `reply` when `id` was started by an inline Step 2 provider flow.
pub(crate) fn capture_inline_provider_reply(
    s: &App,
    id: aiden_feature_providers::RequestId,
    reply: &aiden_feature_providers::ProvidersReply,
) -> Option<aiden_feature_providers::ProvidersReply> {
    s.onboarding_ui.onboarding_request_ids.contains(&id).then(|| reply.clone())
}

/// The provider connection chooser (`chooseConnection`), shared with the onboarding overlay.
fn chooser(s: &App, look: &aiden_feature_onboarding::Look) -> El {
    let look = aiden_feature_providers::Look { p: look.p, t: look.t, m: look.m };
    // `GuidedProviderChooser` in onboarding keeps `showEndpoints` at its default (true); only
    // Settings → Providers hides them.
    let chooser = aiden_feature_providers::connection_chooser(s, true, &look);
    if !codex_route_open(s) {
        return chooser;
    }
    col().gap(12.0).child(chooser).child(aiden_feature_providers::codex::card(s, &look))
}

/// The inline ChatGPT / Codex card rendered inside `#1047`'s Step 2 Sign-in group.
fn codex_card_view(s: &App, look: &aiden_feature_onboarding::Look) -> El {
    let look = aiden_feature_providers::Look { p: look.p, t: look.t, m: look.m };
    aiden_feature_providers::codex::card(s, &look)
}

/// Delivers live built-in OAuth events (and any browser-open failure notice) to both the inline
/// Step 2 onboarding card and the Providers dialog.
pub(crate) fn deliver_builtin_auth_event_both(
    s: &mut App,
    auth_ev: aiden_feature_providers::BuiltinAuthUiEvent,
    open_failed: Option<String>,
    tx: &mut Tx,
) {
    deliver_inline_builtin_auth_event(s, &auth_ev, tx);
    aiden_feature_providers::dialogs::deliver_builtin_auth_event(s, auth_ev, tx);
    if let Some(provider_id) = open_failed {
        let info = aiden_feature_providers::BuiltinAuthUiEvent::Info {
            provider_id,
            message: "Aiden couldn't open the browser automatically. Use the sign-in link below.".to_owned(),
        };
        deliver_inline_builtin_auth_event(s, &info, tx);
        aiden_feature_providers::dialogs::deliver_builtin_auth_event(s, info, tx);
    }
}

/// Forwards live built-in OAuth progress/URL/prompt events into Step 2's inline auth card.
fn deliver_inline_builtin_auth_event(s: &mut App, auth_ev: &aiden_feature_providers::BuiltinAuthUiEvent, tx: &mut Tx) {
    use aiden_feature_onboarding::{InlineAuthEvent, InlineAuthOption, InlineAuthQuestion};
    use aiden_feature_providers::{BuiltinAuthQuestion, BuiltinAuthUiEvent};
    if !s.onboarding_ui.open {
        return;
    }
    let event = match auth_ev.clone() {
        BuiltinAuthUiEvent::Progress { provider_id, message } => InlineAuthEvent::Progress { provider_id, message },
        BuiltinAuthUiEvent::Info { provider_id, message } => InlineAuthEvent::Info { provider_id, message },
        BuiltinAuthUiEvent::AuthUrl { provider_id, url, instructions } => {
            InlineAuthEvent::AuthUrl { provider_id, url, instructions }
        }
        BuiltinAuthUiEvent::Prompt { provider_id, prompt } => InlineAuthEvent::Prompt {
            provider_id,
            question: match prompt.question {
                BuiltinAuthQuestion::Text => InlineAuthQuestion::Text,
                BuiltinAuthQuestion::Secret => InlineAuthQuestion::Secret,
                BuiltinAuthQuestion::ManualCode => InlineAuthQuestion::ManualCode,
                BuiltinAuthQuestion::Select(options) => InlineAuthQuestion::Select(
                    options
                        .into_iter()
                        .map(|option| InlineAuthOption {
                            id: option.id,
                            label: option.label,
                            description: option.description,
                        })
                        .collect(),
                ),
            },
            message: prompt.message,
            placeholder: prompt.placeholder,
        },
    };
    aiden_feature_onboarding::machine::on_builtin_auth_event(s, event, tx);
}

/// Handles inline Step 2 provider request completions (`ValidateKey`, `Discover`, `Save`,
/// `SetBuiltinKey`, `StartBuiltinAuth`), binding each reply to its exact `id`.
pub(crate) fn deliver_inline_provider_reply(
    s: &mut App,
    id: aiden_feature_providers::RequestId,
    request: Option<&aiden_feature_providers::ProvidersRequest>,
    reply: aiden_feature_providers::ProvidersReply,
    tx: &mut Tx,
) {
    use aiden_feature_providers::{ProvidersReply, ProvidersRequest};
    match (request, reply) {
        (Some(ProvidersRequest::ValidateKey { .. }), ProvidersReply::KeyStored { provider, catalog_warning }) => {
            if let Some(warning) = catalog_warning {
                s.toast_error_now(&warning, None);
            }
            let latest = s.providers.list.iter().find(|p| p.id == provider.id).cloned().unwrap_or(provider);
            aiden_feature_onboarding::machine::on_hosted_key_validated(s, id, Ok(latest), tx);
        }
        (Some(ProvidersRequest::ValidateKey { .. }), ProvidersReply::Provider(Err(err))) => {
            aiden_feature_onboarding::machine::on_hosted_key_validated(s, id, Err(err), tx);
        }
        (Some(ProvidersRequest::Discover { .. }), ProvidersReply::Discovered(result)) => {
            let mapped = result.map(|found| aiden_feature_onboarding::OnboardingEndpointDiscovery {
                models: found.models,
                model_metadata: found.model_metadata,
                recommended_model: found.recommended_model,
            });
            aiden_feature_onboarding::machine::on_endpoint_discovered(s, id, mapped, tx);
        }
        (Some(ProvidersRequest::Save { .. }), ProvidersReply::Provider(result)) => {
            let latest = result
                .map(|provider| s.providers.list.iter().find(|p| p.id == provider.id).cloned().unwrap_or(provider));
            aiden_feature_onboarding::machine::on_endpoint_saved(s, id, latest, tx);
        }
        (
            Some(ProvidersRequest::StartBuiltinAuth { provider_id, .. }),
            ProvidersReply::KeyStored { provider, catalog_warning },
        ) => {
            match catalog_warning {
                Some(warning) => s.toast_error_now(&warning, None),
                None => s.toast_now(crate::app::ToastKind::Success, &format!("{} connected.", provider.label), None),
            }
            let latest = s.providers.list.iter().find(|p| p.id == provider.id).cloned().unwrap_or(provider);
            aiden_feature_onboarding::machine::on_builtin_auth_finished(s, id, provider_id, Ok(latest));
        }
        (
            Some(
                ProvidersRequest::SetBuiltinKey { provider_id, .. }
                | ProvidersRequest::StartBuiltinAuth { provider_id, .. },
            ),
            ProvidersReply::Provider(result),
        ) => {
            let latest = result
                .map(|provider| s.providers.list.iter().find(|p| p.id == provider.id).cloned().unwrap_or(provider));
            aiden_feature_onboarding::machine::on_builtin_auth_finished(s, id, provider_id, latest);
        }
        _ => {}
    }
}

/// The ChatGPT / Codex card shows inside Step 2 until the person collapses it or goes on.
pub(crate) fn codex_route_open(s: &App) -> bool {
    s.onboarding_ui.open
        && aiden_feature_onboarding::machine::step(s) == aiden_feature_onboarding::Step::Provider
        && (s.onboarding_ui.provider_choice == Some(OnboardingProviderChoice::OpenAiSignIn)
            || (s.providers_ui.chooser.method.is_some() && s.providers_ui.codex.chosen))
}

const GOOGLE: &str = aiden_shared::google_provider::GOOGLE_PROVIDER_ID;

/// One `settings:*ModelVisibility` call; `fallback` is the toast when the failure has no message.
fn save_google_models(
    s: &mut App,
    saved: Result<Object, aiden_settings_service::config_store::ConfigStoreError>,
    fallback: &str,
) {
    if let Err(error) = saved {
        let message = error.to_string();
        s.toast_error_now(if message.is_empty() { fallback } else { &message }, None);
    }
    s.reload_settings();
    s.sync();
}

/// `ProviderModelVisibility` for Google in the Gemini access dialog, which shows it only for Full
/// models (`policyHidden={false}`).
fn google_model_visibility_view(s: &App, look: &aiden_feature_onboarding::Look) -> El {
    let Some(provider) = s.providers.list.iter().find(|p| p.id == GOOGLE) else { return el() };
    let entries = create_model_entries(std::slice::from_ref(provider), &InfoByValue::default());
    if entries.is_empty() {
        return el();
    }
    let (p, t) = (&look.p, &look.t);
    let ui = &s.onboarding_ui;
    let raw = s.services.settings.get_raw().unwrap_or_default();
    let hidden = raw.get("hiddenModelsByProvider");
    let is_hidden = |model: &str| aiden_shared::model_visibility::is_model_hidden(hidden, GOOGLE, model);
    let hidden_count = entries.iter().filter(|entry| is_hidden(&entry.model)).count();
    let shown_count = entries.len() - hidden_count;

    let mut actions = row()
        .role("group")
        .label(format!("{} model visibility actions", provider.label))
        .gap(4.0)
        .items_center()
        .justify_end();
    if shown_count > 0 {
        let models = provider.models.clone();
        actions = actions.child(
            Button::new("onboarding-google-models-hide-all", "Hide all")
                .size(Size::Small)
                .variant(Variant::Transparent)
                .on_press(move |s: &mut App, _| {
                    let saved = s.services.config.hide_all_provider_models(GOOGLE, &models);
                    save_google_models(s, saved, "Couldn't hide all models.");
                })
                .build(p, t),
        );
    }
    if hidden_count > 0 {
        actions = actions.child(
            Button::new("onboarding-google-models-show-all", "Show all")
                .size(Size::Small)
                .variant(Variant::Muted)
                .on_press(|s: &mut App, _| {
                    let saved = s.services.config.show_all_provider_models(GOOGLE);
                    save_google_models(s, saved, "Couldn't show all models.");
                })
                .build(p, t),
        );
    }
    let mut section = col()
        .key("onboarding-google-model-visibility")
        .role("region")
        .label("Model visibility")
        .w_full()
        .child(el().w_full().h(1.0).fill(p.separator))
        .child(
            row()
                .w_full()
                .items_start()
                .justify_between()
                .gap(12.0)
                .mt(16.0)
                .child(
                    col()
                        .min_w(0.0)
                        .grow(1.0)
                        .gap(2.0)
                        .child(
                            text("Model visibility")
                                .role("heading")
                                .level(3)
                                .label("Model visibility")
                                .font(t.small_strong)
                                .color(p.text),
                        )
                        .child(
                            text("Hidden models stay configured and keep working in existing chats, but disappear from model pickers on this device and paired Aiden clients. Models the provider adds later start shown.")
                                .font(t.small)
                                .color(p.text3)
                                .wrap(),
                        ),
                )
                .child(actions),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .mt(12.0)
                .child(text(format!("{shown_count} shown · {hidden_count} hidden")).font(t.small).color(p.text3))
                .child(
                    Button::new("onboarding-google-models-manage", "Manage individual models")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .trailing_icon(if ui.google_models_open { &lucide::CHEVRON_UP } else { &lucide::CHEVRON_DOWN })
                        .expanded(ui.google_models_open)
                        .on_press(|s: &mut App, _| s.onboarding_ui.google_models_open ^= true)
                        .build(p, t),
                ),
        );
    if shown_count == 0 {
        let note = "All models are hidden from new model selections. Existing chats keep their configured model.";
        section = section.child(text(note).role("status").label(note).font(t.small).color(p.text3).wrap().mt(8.0));
    }
    if !ui.google_models_open {
        return section;
    }
    let query = ui.google_models_query.text.trim().to_lowercase();
    let mut list = col()
        .key("onboarding-google-models-list")
        .w_full()
        .max_h(288.0)
        .radius(RADII.card)
        .fill(p.well)
        .scroll(ScrollSpec::default());
    let mut matches = 0;
    for entry in &entries {
        if !format!("{} {}", entry.label, entry.model).to_lowercase().contains(&query) {
            continue;
        }
        matches += 1;
        let visible = !is_hidden(&entry.model);
        let model = entry.model.clone();
        let mut name = col()
            .min_w(0.0)
            .grow(1.0)
            .child(text(entry.label.clone()).font(t.small).color(p.text).truncate().help(entry.model.clone()));
        if entry.label != entry.model {
            name = name.gap(2.0).child(text(entry.model.clone()).font(t.mini).color(p.text3).truncate());
        }
        list =
            list.child(row().w_full().min_h(44.0).items_center().px(16.0).py(8.0).gap(12.0).child(name).child(switch(
                &format!("onboarding-google-model-vis-{}", entry.model),
                &format!("{} {} in model pickers", if visible { "Hide" } else { "Show" }, entry.label),
                visible,
                move |s: &mut App| {
                    let saved = s.services.config.set_model_visibility(GOOGLE, &model, visible);
                    save_google_models(s, saved, "Couldn't update model visibility.");
                },
                p,
            )));
    }
    if matches == 0 {
        list = list.child(
            row()
                .w_full()
                .justify_center()
                .px(12.0)
                .py(16.0)
                .child(text("No matching models.").font(t.small).color(p.text3)),
        );
    }
    let noun = format!("{} models", provider.label);
    let search = ListSearch::<App> {
        key: "onboarding-google-models-search",
        noun: &noun,
        placeholder: Some("Search models"),
        aria_label: None,
        edit: &ui.google_models_query,
        access: |s| &mut s.onboarding_ui.google_models_query,
        full_width: true,
        clearable: true,
        clear_label: None,
        focus: Focus {
            focused: ui.google_models_focused,
            set: |s, focused| s.onboarding_ui.google_models_focused = focused,
        },
    };
    section.child(col().w_full().gap(8.0).mt(8.0).child(search.build(p, t)).child(list))
}

impl App {
    fn readiness(&self, provider_id: Option<&str>) -> OnboardingReadiness {
        let profile_ready = self.services.profile.ready().unwrap_or(false);
        let provider_ready = provider_id
            .and_then(|id| self.providers.list.iter().find(|p| p.id == id))
            .is_some_and(|p| !p.models.is_empty() && (!p.needs_key || p.has_key));
        OnboardingReadiness { profile_ready, provider_ready, selected_provider_id: provider_id.map(str::to_owned) }
    }

    fn onboarding_snapshot(&self) -> Result<OnboardingSnapshot, String> {
        let profile_ready = self.services.profile.ready().unwrap_or(false);
        let providers = crate::providers::onboarding::onboarding_providers(&self.providers.list);
        self.services.onboarding.snapshot(profile_ready, &providers).map_err(|e| e.to_string())
    }
}

fn first_bot_notice(
    status: aiden_bots::capability::shared::BotNoticeStatus,
) -> aiden_feature_onboarding::bots_step::FirstBotNotice {
    use aiden_bots::capability::shared::BotNoticeStatus;
    let accepted_decision = match &status {
        BotNoticeStatus::Pending => None,
        BotNoticeStatus::Acknowledged { accepted_decision, .. } => Some(accepted_decision.as_str().to_owned()),
    };
    aiden_feature_onboarding::bots_step::FirstBotNotice {
        requires_acknowledgement: status.requires_acknowledgement(),
        accepted_decision,
    }
}

impl OnboardingHost for App {
    fn onboarding_ui(&self) -> &OnboardingUi {
        &self.onboarding_ui
    }
    fn onboarding_ui_mut(&mut self) -> &mut OnboardingUi {
        &mut self.onboarding_ui
    }
    fn onboarding_look(&self) -> aiden_feature_onboarding::Look {
        aiden_feature_onboarding::Look::applied(&self.applied, self.applied.reduce_motion)
    }
    fn app_icon(&self) -> Option<rune::Pixels> {
        crate::hosts::shell::app_icon_pixels()
    }
    fn feature_capabilities(&self) -> Option<aiden_feature_onboarding::provider::FeatureCapabilities> {
        let platform = match self.env.platform {
            aiden_core::Platform::MacOs => "darwin",
            aiden_core::Platform::Linux => "linux",
            aiden_core::Platform::Other => std::env::consts::OS,
        };
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            "x86_64" => "x64",
            other => other,
        };
        let host_caps = aiden_profile::host_platform_capabilities(platform, arch);
        Some(aiden_feature_onboarding::provider::FeatureCapabilities {
            design_mode: Some(self.design_mode_enabled()),
            design_live: Some(self.design_live_enabled()),
            ..aiden_feature_onboarding::provider::FeatureCapabilities::from_host_capabilities(&host_caps)
        })
    }
    fn viewport(&self) -> (f32, f32) {
        App::viewport(self)
    }
    fn leading_cluster_offset(&self) -> f32 {
        aiden_shell::look::leading_cluster_offset_for(self.window_chrome)
    }
    fn window_controls_inset(&self) -> f32 {
        aiden_shell::look::window_controls_inset(self.window_chrome, self.shell_cores.window.full_screen)
    }
    fn save_profile_name(&mut self, name: &str) -> Result<(), String> {
        self.services.profile.set_name(name).map(|_| ()).map_err(|e| e.to_string())
    }
    fn set_onboarding_progress(
        &mut self,
        step: SatisfiedStep,
        provider_id: Option<&str>,
    ) -> Result<OnboardingSnapshot, String> {
        let ready = self.readiness(provider_id);
        if !ready.profile_ready {
            return Err("Choose a profile name before continuing.".to_owned());
        }
        let prior = self.services.onboarding.state().ok();
        if step == SatisfiedStep::Provider {
            if prior.as_ref().is_none_or(|state| state.last_satisfied_step == SatisfiedStep::None) {
                return Err("Finish the profile step before connecting a model provider.".to_owned());
            }
            if provider_id.is_none() {
                return Err("A ready provider must be selected.".to_owned());
            }
            if !ready.provider_ready {
                return Err("The selected model provider is not ready.".to_owned());
            }
        }
        let prior_step = prior.as_ref().map(|s| s.last_satisfied_step);
        let prior_selected = prior.and_then(|s| s.selected_provider_id);
        let last_satisfied_step = match step {
            SatisfiedStep::Bots => SatisfiedStep::Bots,
            SatisfiedStep::Provider => SatisfiedStep::Provider,
            SatisfiedStep::Profile => match prior_step {
                Some(SatisfiedStep::Bots) => SatisfiedStep::Bots,
                Some(SatisfiedStep::Provider | SatisfiedStep::Tour) => SatisfiedStep::Provider,
                _ => SatisfiedStep::Profile,
            },
            SatisfiedStep::Tour => SatisfiedStep::Tour,
            SatisfiedStep::None => {
                self.services.onboarding.record_progress(&ready).map_err(|e| e.to_string())?;
                return self.onboarding_snapshot();
            }
        };
        let state = OnboardingState {
            outcome: OnboardingOutcome::Incomplete,
            last_satisfied_step,
            selected_provider_id: provider_id.map(str::to_owned).or(prior_selected),
        };
        let mut patch = Object::new();
        patch.insert("onboarding", state.to_value());
        self.services.stores.patch_settings(patch).map_err(|e| e.to_string())?;
        self.onboarding_snapshot()
    }
    fn set_onboarding_outcome(
        &mut self,
        outcome: OnboardingOutcome,
        provider_id: Option<&str>,
    ) -> Result<OnboardingSnapshot, String> {
        let ready = self.readiness(provider_id);
        match outcome {
            OnboardingOutcome::Completed => self.services.onboarding.complete(&ready).map(|_| ()),
            OnboardingOutcome::Deferred => self.services.onboarding.defer(&ready).map(|_| ()),
            OnboardingOutcome::Incomplete => self.services.onboarding.record_progress(&ready).map(|_| ()),
        }
        .map_err(|e| e.to_string())?;
        self.onboarding_snapshot()
    }
    fn reload_onboarding(&mut self) {
        self.reload_onboarding_state(false);
        self.sync();
    }
    fn onboarding_providers(&self) -> OnboardingProvidersState {
        if self.providers.loaded {
            OnboardingProvidersState::Ready(self.providers.list.clone())
        } else {
            OnboardingProvidersState::Loading
        }
    }
    fn reload_providers(&mut self) {
        App::reload_providers(self);
    }
    fn onboarding_codex_card(&self) -> Option<ChooserView<Self>> {
        Some(codex_card_view)
    }
    fn select_onboarding_chatgpt(&mut self) {
        self.providers_ui.codex.chosen = true;
        crate::providers::sign_in::track_surface(self);
    }
    fn validate_onboarding_api_key(&mut self, provider_id: &str, key: &str) -> u64 {
        let id = aiden_feature_providers::ProvidersHost::request(
            self,
            aiden_feature_providers::ProvidersRequest::ValidateKey {
                provider_id: provider_id.to_owned(),
                key: key.to_owned(),
            },
        );
        self.onboarding_ui.onboarding_request_ids.insert(id);
        id
    }
    fn check_onboarding_endpoint(&mut self, draft: Provider) -> u64 {
        let id = aiden_feature_providers::ProvidersHost::request(
            self,
            aiden_feature_providers::ProvidersRequest::Discover { draft, api_key: None },
        );
        self.onboarding_ui.onboarding_request_ids.insert(id);
        id
    }
    fn save_onboarding_endpoint(&mut self, provider: Provider) -> u64 {
        let id = aiden_feature_providers::ProvidersHost::request(
            self,
            aiden_feature_providers::ProvidersRequest::Save { provider, api_key: None },
        );
        self.onboarding_ui.onboarding_request_ids.insert(id);
        id
    }
    fn set_onboarding_builtin_key(&mut self, provider_id: &str, key: &str) -> u64 {
        let id = aiden_feature_providers::ProvidersHost::request(
            self,
            aiden_feature_providers::ProvidersRequest::SetBuiltinKey {
                provider_id: provider_id.to_owned(),
                key: key.to_owned(),
            },
        );
        self.onboarding_ui.onboarding_request_ids.insert(id);
        id
    }
    fn start_onboarding_builtin_oauth(&mut self, provider_id: &str, method_type: &str, _tx: &mut Tx) -> u64 {
        let id = aiden_feature_providers::ProvidersHost::request(
            self,
            aiden_feature_providers::ProvidersRequest::StartBuiltinAuth {
                provider_id: provider_id.to_owned(),
                method: method_type.to_owned(),
            },
        );
        self.onboarding_ui.onboarding_request_ids.insert(id);
        id
    }
    fn request_onboarding_harness_status(&mut self, provider_id: &str) {
        aiden_feature_providers::harness_runtime::request_onboarding_harness_status(self, provider_id);
    }
    fn onboarding_harness_runtime_section(
        &self,
        provider_id: &str,
        label: &str,
        look: &aiden_feature_onboarding::Look,
    ) -> Option<El> {
        let p_look = aiden_feature_providers::Look { p: look.p, t: look.t, m: look.m };
        Some(aiden_feature_providers::harness_runtime::onboarding_harness_section(self, provider_id, label, &p_look))
    }
    fn onboarding_harness_ready(&self, provider_id: &str) -> bool {
        aiden_feature_providers::harness_runtime::onboarding_harness_ready(self, provider_id)
    }
    fn onboarding_harness_sign_in_hint(&self, provider_id: &str) -> Option<String> {
        aiden_feature_providers::harness_runtime::onboarding_harness_sign_in_hint(self, provider_id)
    }
    fn respond_onboarding_builtin_auth(&mut self, provider_id: &str, value: &str) {
        aiden_feature_providers::ProvidersHost::request(
            self,
            aiden_feature_providers::ProvidersRequest::RespondBuiltinAuth {
                provider_id: provider_id.to_owned(),
                value: value.to_owned(),
            },
        );
    }
    fn cancel_onboarding_builtin_auth(&mut self, provider_id: &str) {
        aiden_feature_providers::ProvidersHost::request(
            self,
            aiden_feature_providers::ProvidersRequest::CancelBuiltinAuth { provider_id: provider_id.to_owned() },
        );
    }
    fn open_onboarding_custom_provider(&mut self, existing: Option<Provider>, tx: &mut Tx) {
        match existing {
            Some(provider) => {
                aiden_feature_providers::dialogs::open_editor(self, provider, None, tx);
                if let Some(editor) = self.providers_ui.editor.as_mut() {
                    editor.require_ready = true;
                }
            }
            None => aiden_feature_providers::dialogs::open_custom_editor_requiring_ready(self, None, tx),
        }
    }
    fn open_external_url(&mut self, url: &str) -> Result<(), String> {
        crate::links::open_external(self, url)
    }
    fn available_chat_model(&self, provider: &Provider) -> Option<String> {
        let provider = self.providers.list.iter().find(|p| p.id == provider.id).unwrap_or(provider);
        let raw = self.services.settings.get_raw().unwrap_or_default();
        let hidden = raw.get("hiddenModelsByProvider");
        let scope = raw.get("geminiUsageScope").and_then(Value::as_str);
        aiden_feature_providers::available_chat_model(provider, hidden, scope).map(str::to_owned)
    }
    fn persist_model_selection(&mut self, provider_id: &str, model: &str) {
        self.providers.selection = aiden_feature_models::ModelSelection {
            provider_id: provider_id.to_owned(),
            model: model.to_owned(),
            thinking_level: None,
        };
        self.save_selection();
        self.sync();
    }
    fn seed_agent_slider_for_model(&mut self, provider_id: &str, model: &str) {
        // A fresh provider read, never the cached list: the connection was made a moment ago.
        let providers = crate::providers::load_providers(&self.services.stores, &|_| true).unwrap_or_default();
        // `load_providers` omits virtual ChatGPT / Codex, which `reload_providers` merges into `providers.list`.
        let provider = providers
            .iter()
            .find(|p| p.id == provider_id)
            .or_else(|| self.providers.list.iter().find(|p| p.id == provider_id));
        // `models:info` for this model, read now through the offline reader (no network).
        let reasoning = provider.and_then(|provider| {
            crate::providers::model_facts::model_info(&self.services.provider_services, std::slice::from_ref(provider))
                .remove(provider_id)?
                .remove(model)?
                .reasoning
        });
        let levels =
            aiden_provider_prefs::composer_thinking_levels::composer_thinking_levels(provider, model, reasoning).levels;
        if let Ok(seeded) = super::models::seed_agent_slider(&self.services.stores, provider_id, model, None, &levels) {
            self.agent_slider = seeded;
        }
    }
    fn provider_chooser(&self) -> Option<ChooserView<Self>> {
        Some(chooser)
    }
    fn repair_connection(&mut self, provider: &Provider, tx: &mut Tx) {
        if provider.is_builtin == Some(true) {
            aiden_feature_providers::dialogs::open_builtin_setup(self, provider, None, tx);
        } else {
            aiden_feature_providers::dialogs::open_editor(self, provider.clone(), None, tx);
        }
    }
    fn onboarding_gemini_usage_scope(&self) -> Option<String> {
        self.services.settings.get_raw().ok()?.get("geminiUsageScope").and_then(Value::as_str).map(str::to_owned)
    }
    fn google_model_visibility(&self) -> Option<ChooserView<Self>> {
        Some(google_model_visibility_view)
    }
    fn set_gemini_usage_scope(&mut self, scope: &str) -> Result<(), String> {
        // `settings:setGeminiUsageScope`: the generic settings patch drops this key, and the scope
        // also decides whether Google's chat models show.
        if !aiden_tts::is_gemini_usage_scope(Some(scope)) {
            return Err("Invalid Gemini usage scope.".to_owned());
        }
        let has_google_auth = self.providers.list.iter().any(|p| p.id == GOOGLE && p.has_key);
        if !has_google_auth {
            return Err("Add a Google API key in Providers before updating Gemini access.".to_owned());
        }
        self.services.config.set_gemini_usage_scope(scope).map_err(|e| e.to_string())?;
        self.reload_settings();
        self.reload_providers();
        self.sync();
        Ok(())
    }
    fn usage_data(&self) -> Option<UsageDataView> {
        Some(self.services.provider_services.consent.status())
    }
    fn set_usage_data_enabled(&mut self, enabled: bool) -> Result<(), String> {
        self.services.provider_services.consent.set_enabled(enabled)
    }
    fn mark_usage_notice_shown(&mut self) -> Result<(), String> {
        self.services.provider_services.consent.mark_notice_shown()
    }
    fn onboarding_closed(&mut self, tx: &mut Tx) {
        self.reload_providers();
        self.sync();
        tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
    }

    fn bots_list_is_empty(&mut self) -> Result<bool, String> {
        Ok(self.services.bots.list_bots()?.is_empty())
    }

    fn create_first_bot(&mut self) -> Result<aiden_feature_onboarding::bots_step::FirstBotSummary, String> {
        let bot = self.services.bots.create_first_bot()?;
        Ok(aiden_feature_onboarding::bots_step::FirstBotSummary { id: bot.id, name: bot.name })
    }

    fn first_bot_access_notice(&mut self) -> Result<aiden_feature_onboarding::bots_step::FirstBotNotice, String> {
        self.services.bots.access_notice().map(first_bot_notice)
    }

    fn accept_first_bot_access_decision(
        &mut self,
        decision: &str,
    ) -> Result<aiden_feature_onboarding::bots_step::FirstBotNotice, String> {
        self.services.bots.acknowledge_notice(decision, true).map(first_bot_notice)
    }

    fn introduce_bot(&mut self, bot_id: &str) -> Result<(), String> {
        self.services.bots.introduce_async(bot_id);
        Ok(())
    }

    fn open_bot_chat(&mut self, bot_id: &str) {
        self.open_bot_route(bot_id);
    }

    fn provider_route_reset(&mut self, clear_method: bool) {
        if clear_method {
            self.providers_ui.chooser.method = None;
            self.providers_ui.codex.chosen = false;
            self.onboarding_ui.provider_choice = None;
        }
        crate::providers::sign_in::track_surface(self);
    }

    fn onboarding_appearance(&self) -> AppearanceConfig {
        self.appearance.clone()
    }

    fn set_onboarding_appearance_mode(&mut self, mode: AppearanceMode) {
        let mut next = self.appearance.clone();
        next.mode = mode;
        aiden_feature_settings::SettingsHost::preview_appearance(self, &next);
        if let Err(err) = aiden_feature_settings::SettingsHost::save_appearance(self, &next) {
            self.toast_error_now(if err.is_empty() { "Aiden could not save appearance settings." } else { &err }, None);
        }
    }

    fn set_onboarding_appearance_preset(&mut self, preset: PresetId) {
        let mut next = self.appearance.clone();
        next.light = preset_variant(preset, Scheme::Light);
        next.dark = preset_variant(preset, Scheme::Dark);
        aiden_feature_settings::SettingsHost::preview_appearance(self, &next);
        if let Err(err) = aiden_feature_settings::SettingsHost::save_appearance(self, &next) {
            self.toast_error_now(if err.is_empty() { "Aiden could not save appearance settings." } else { &err }, None);
        }
    }

    fn active_onboarding_workspace(&self) -> Option<OnboardingWorkspaceSummary> {
        let active_id = self.composer_snap.active_workspace_id.as_deref()?;
        let ws = self.workspaces.iter().find(|w| w.id == active_id)?;
        Some(workspace_summary_for(self, ws))
    }

    fn pick_onboarding_folder(&mut self, tx: &mut Tx) {
        if self.onboarding_ui.picking_folder || self.onboarding_ui.saving {
            return;
        }
        self.onboarding_ui.picking_folder = true;
        let options =
            rune::FileDialogOptions { title: "Choose project folder".to_owned(), ..rune::FileDialogOptions::default() };
        tx.open_folder(options, |s: &mut App, answer, _| {
            s.onboarding_ui.picking_folder = false;
            match answer {
                Ok(Some(folder)) => match crate::workspaces::add_folder(s, &folder) {
                    Ok(ws_id) => {
                        s.reload_workspaces();
                        if let Some(ws) = s.workspaces.iter().find(|w| w.id == ws_id) {
                            s.onboarding_ui.picked_workspace = Some(workspace_summary_for(s, ws));
                        }
                        s.sync();
                    }
                    Err(err) => {
                        s.toast_error_now(
                            if err.is_empty() { "Couldn't open that project folder." } else { &err },
                            None,
                        );
                    }
                },
                Ok(None) => {}
                Err(err) => {
                    let msg = err.to_string();
                    s.toast_error_now(if msg.is_empty() { "Couldn't open that project folder." } else { &msg }, None);
                }
            }
        });
    }

    fn apply_starter_workspace_approvals(
        &mut self,
        workspace_id: &str,
        permission: &str,
        approval_mode: Option<&str>,
    ) -> Result<(), String> {
        let patch = aiden_json::json!({
            "permission": permission,
            "approvalMode": approval_mode,
        });
        self.workspace_changes.service.update(workspace_id, &patch, Default::default())?;
        self.reload_workspaces();
        self.sync();
        Ok(())
    }

    fn open_new_chat_in_workspace(&mut self, workspace_id: &str) {
        self.new_chat(Some(workspace_id));
        self.sync();
    }

    fn open_folder_from_get_started(&mut self, tx: &mut Tx) {
        aiden_shell::sidebar::open_folder_as_workspace::<App>(tx);
    }

    fn open_bot_templates_from_get_started(&mut self, _tx: &mut Tx) {
        aiden_feature_bots::bot_create_flow::open_templates_dialog(self);
    }

    fn dismiss_get_started(&mut self) {
        self.onboarding_ui.get_started_dismissed = true;
        crate::ui_state::persist(self, GET_STARTED_DISMISSED_KEY, "true");
        self.sync();
    }
}

fn workspace_summary_for(s: &App, ws: &aiden_feature_composer::WorkspaceEntry) -> OnboardingWorkspaceSummary {
    let raw = s.workspace_changes.service.list().ok();
    let raw_ws = raw
        .as_ref()
        .and_then(|list| list.iter().find(|entry| entry.get("id").and_then(Value::as_str) == Some(ws.id.as_str())));
    let permission =
        raw_ws.and_then(|entry| entry.get("permission").and_then(Value::as_str)).unwrap_or("ask").to_owned();
    let approval_mode = raw_ws.and_then(|entry| entry.get("approvalMode").and_then(Value::as_str)).map(str::to_owned);
    OnboardingWorkspaceSummary {
        id: ws.id.clone(),
        name: ws.name.clone(),
        folder_path: ws.folder_path.clone(),
        permission,
        approval_mode,
    }
}
