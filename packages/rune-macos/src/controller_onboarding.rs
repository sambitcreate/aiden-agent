//! First-run intent ownership and private host effects. Views never persist readiness.
use super::*;
use crate::local_setup::{FinishOutcome, Request, Snapshot};

#[derive(Default)]
pub(super) struct SetupState {
    generation: u64,
    binding: String,
    snapshot: Option<Snapshot>,
    step_override: Option<OnboardingStep>,
    pending_step: Option<OnboardingStep>,
    busy: OnboardingBusy,
    error: Option<String>,
    requires_reload: bool,
    auth: Option<(String, String)>,
    cancelling_flow: Option<String>,
    submitted_prompt: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{fs, path::PathBuf, time::Duration};

    struct Storage(PathBuf, Option<host::Host>);
    impl Drop for Storage {
        fn drop(&mut self) {
            if let Some(host) = self.1.take() {
                host.stop();
            }
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture() -> (Controller, UiState, Storage) {
        let mut storage = Storage(
            std::env::temp_dir().join(format!("rune-setup-controller-{}", key())),
            None,
        );
        fs::create_dir(&storage.0).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&storage.0, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let entry = storage.0.join("host.py");
        fs::write(&entry, include_str!("../tests/fixtures/local-setup.py")).unwrap();
        let mut c = Controller::new(Arc::new(|| {}));
        let (sender, wake, epoch) = (c.sender.clone(), c.wake.clone(), c.epoch);
        c.local_host = Some(
            host::Host::start_test_at(&entry, &storage.0, move |event| {
                report(&sender, &wake, epoch, None, Update::LocalEvent(event))
            })
            .unwrap(),
        );
        storage.1 = c.local_host.clone();
        let mut s = UiState::default();
        s.host_mode = Some(HostMode::Local);
        s.local_host.phase = LocalHostPhase::Ready;
        s.local_host.owned = true;
        s.local_host.providers = vec![LocalProviderRow {
            id: "openai".into(),
            label: "OpenAI".into(),
            supports_api_key: true,
            ..Default::default()
        }];
        c.reset_setup(&mut s);
        c.read_setup(&mut s);
        assert_eq!(
            s.onboarding.as_ref().unwrap().snapshot.busy,
            OnboardingBusy::Loading
        );
        pump(&mut c, &mut s, |c, s| {
            c.setup.busy == OnboardingBusy::Idle && s.onboarding.is_some()
        });
        (c, s, storage)
    }

    fn pump(c: &mut Controller, s: &mut UiState, done: impl Fn(&Controller, &UiState) -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !done(c, s) {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let update = c
                .receiver
                .recv_timeout(remaining)
                .expect("owned setup response");
            c.receive(s, update);
        }
    }

    fn binding(s: &UiState) -> String {
        s.onboarding.as_ref().unwrap().snapshot.binding.clone()
    }
    fn cancellation_ack(c: &mut Controller, s: &mut UiState) {
        loop {
            let envelope = c
                .receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("cancel acknowledgment");
            let seen = matches!(&envelope.update,Update::LocalAction(method,_) if method.starts_with("auth.cancel|"));
            c.receive(s, envelope);
            if seen {
                break;
            }
        }
    }
    fn methods(storage: &Storage) -> Vec<String> {
        fs::read_to_string(storage.0.join("calls.jsonl"))
            .unwrap()
            .lines()
            .map(|line| {
                serde_json::from_str::<Value>(line).unwrap()["method"]
                    .as_str()
                    .unwrap()
                    .into()
            })
            .collect()
    }
    fn save(c: &mut Controller, s: &mut UiState, name: &str) {
        c.onboarding_action(
            s,
            binding(s),
            OnboardingIntent::SaveProfile { name: name.into() },
        );
        pump(c, s, |c, _| c.setup.busy == OnboardingBusy::Idle);
    }

    #[test]
    fn profile_and_provider_progress_wait_for_ack_and_old_bindings_cannot_finish() {
        let (mut c, mut s, storage) = fixture();
        let old = binding(&s);
        c.onboarding_action(
            &mut s,
            old.clone(),
            OnboardingIntent::SaveProfile {
                name: "Draft name".into(),
            },
        );
        assert!(!s.onboarding.as_ref().unwrap().snapshot.profile_ready);
        assert_eq!(
            s.onboarding.as_ref().unwrap().snapshot.busy,
            OnboardingBusy::SavingProfile
        );
        pump(&mut c, &mut s, |c, _| c.setup.busy == OnboardingBusy::Idle);
        assert_eq!(
            s.onboarding.as_ref().unwrap().snapshot.profile_name,
            "Saved name"
        );
        assert_eq!(
            s.onboarding.as_ref().unwrap().snapshot.step,
            OnboardingStep::Provider
        );
        c.onboarding_action(
            &mut s,
            old,
            OnboardingIntent::Finish {
                provider_skipped: true,
            },
        );
        let current = binding(&s);
        c.onboarding_action(
            &mut s,
            current.clone(),
            OnboardingIntent::Finish {
                provider_skipped: false,
            },
        );
        assert!(!methods(&storage).iter().any(|m| m == "onboarding.finish"));
        c.onboarding_action(
            &mut s,
            current,
            OnboardingIntent::UseProvider {
                provider_id: "fixture".into(),
            },
        );
        assert!(!s.onboarding.as_ref().unwrap().snapshot.provider_ready);
        pump(&mut c, &mut s, |c, _| c.setup.busy == OnboardingBusy::Idle);
        assert_eq!(
            s.onboarding.as_ref().unwrap().snapshot.step,
            OnboardingStep::Tour
        );
        let current = binding(&s);
        c.onboarding_action(
            &mut s,
            current,
            OnboardingIntent::Finish {
                provider_skipped: false,
            },
        );
        assert!(s.onboarding.is_some());
        pump(&mut c, &mut s, |_, s| s.onboarding.is_none());
        assert_eq!(
            methods(&storage)
                .iter()
                .filter(|m| m.as_str() == "onboarding.finish")
                .count(),
            1
        );
        c.local_host.take().unwrap().stop();
    }

    #[test]
    fn partial_write_requires_explicit_read_and_never_automatically_repeats_save() {
        let (mut c, mut s, storage) = fixture();
        save(&mut c, &mut s, "Fail after save");
        assert!(s.onboarding.as_ref().unwrap().snapshot.requires_reload);
        assert!(!s.onboarding.as_ref().unwrap().snapshot.profile_ready);
        let old = binding(&s);
        c.onboarding_action(
            &mut s,
            old.clone(),
            OnboardingIntent::SaveProfile {
                name: "Changed intent".into(),
            },
        );
        assert_eq!(
            methods(&storage)
                .iter()
                .filter(|m| m.as_str() == "onboarding.saveProfile")
                .count(),
            1
        );
        c.onboarding_action(&mut s, old, OnboardingIntent::Reload);
        pump(&mut c, &mut s, |c, _| c.setup.busy == OnboardingBusy::Idle);
        assert_eq!(
            s.onboarding.as_ref().unwrap().snapshot.step,
            OnboardingStep::Provider
        );
        assert!(!s.onboarding.as_ref().unwrap().snapshot.requires_reload);
        assert_eq!(
            methods(&storage)
                .iter()
                .filter(|m| m.as_str() == "onboarding.saveProfile")
                .count(),
            1
        );
        c.local_host.take().unwrap().stop();
    }

    #[test]
    fn cancelled_auth_waits_for_terminal_cleanup_and_late_done_cannot_advance_setup() {
        let (mut c, mut s, storage) = fixture();
        save(&mut c, &mut s, "Draft name");
        let current = binding(&s);
        c.onboarding_action(
            &mut s,
            current.clone(),
            OnboardingIntent::BeginProvider {
                provider_id: "openai".into(),
                auth_type: "api_key".into(),
            },
        );
        pump(&mut c, &mut s, |_, s| s.auth_prompt.is_some());
        let flow = s.auth_flow.as_ref().unwrap().flow_id.clone();
        c.onboarding_action(
            &mut s,
            current.clone(),
            OnboardingIntent::CancelAuth {
                flow_id: flow.clone(),
            },
        );
        assert!(s.auth_prompt.is_none());
        c.onboarding_action(
            &mut s,
            current.clone(),
            OnboardingIntent::BeginProvider {
                provider_id: "openai".into(),
                auth_type: "api_key".into(),
            },
        );
        assert_eq!(
            s.auth_flow.as_ref().unwrap().flow_id,
            flow,
            "replacement cannot outrun cancellation"
        );
        cancellation_ack(&mut c, &mut s);
        assert_eq!(
            c.setup.busy,
            OnboardingBusy::ConnectingProvider,
            "an ack is not provider cleanup"
        );
        c.local_event(
            &mut s,
            host::Event::Auth(
                "providers:auth:done".into(),
                json!({"flowId":flow,"providerId":"openai","cancelled":true}),
            ),
        );
        assert_eq!(c.setup.busy, OnboardingBusy::Idle);
        assert!(s.auth_flow.is_none());
        c.local_event(
            &mut s,
            host::Event::Auth(
                "providers:auth:done".into(),
                json!({"flowId":flow,"providerId":"openai","cancelled":false}),
            ),
        );
        assert!(!s.onboarding.as_ref().unwrap().snapshot.provider_ready);
        assert!(!methods(&storage).iter().any(|m| m == "onboarding.setStep"));
        c.local_host.take().unwrap().stop();
    }

    #[test]
    fn finishing_and_lost_cancel_responses_cannot_release_the_provider_slot() {
        let (mut c, mut s, _storage) = fixture();
        save(&mut c, &mut s, "Draft name");
        let current = binding(&s);
        c.onboarding_action(
            &mut s,
            current.clone(),
            OnboardingIntent::BeginProvider {
                provider_id: "openai".into(),
                auth_type: "api_key".into(),
            },
        );
        pump(&mut c, &mut s, |_, s| s.auth_prompt.is_some());
        let flow = s.auth_flow.as_ref().unwrap().flow_id.clone();
        c.onboarding_action(
            &mut s,
            current.clone(),
            OnboardingIntent::CancelAuth {
                flow_id: flow.clone(),
            },
        );
        let method = format!("auth.cancel|{flow}|");
        c.setup_local_action(
            &mut s,
            &method,
            &Ok(json!({"cancelled":false,"reason":"finishing"})),
        );
        assert_eq!(c.setup.busy, OnboardingBusy::ConnectingProvider);
        assert!(s.auth_note.contains("Finishing"));
        c.setup_local_action(&mut s, &method, &Err("Lost acknowledgment".into()));
        c.onboarding_action(&mut s, current.clone(), OnboardingIntent::Reload);
        c.onboarding_action(
            &mut s,
            current,
            OnboardingIntent::BeginProvider {
                provider_id: "openai".into(),
                auth_type: "api_key".into(),
            },
        );
        assert_eq!(s.auth_flow.as_ref().unwrap().flow_id, flow);
        assert_eq!(c.setup.busy, OnboardingBusy::ConnectingProvider);
        assert!(s.onboarding.as_ref().unwrap().snapshot.requires_reload);
        cancellation_ack(&mut c, &mut s);
        assert_eq!(c.setup.busy, OnboardingBusy::ConnectingProvider);
        c.local_event(
            &mut s,
            host::Event::Auth(
                "providers:auth:done".into(),
                json!({"flowId":flow,"providerId":"openai","cancelled":true}),
            ),
        );
        assert_eq!(c.setup.busy, OnboardingBusy::Idle);
        assert!(!s.onboarding.as_ref().unwrap().snapshot.requires_reload);
        c.local_host.take().unwrap().stop();
    }

    #[test]
    fn delayed_failure_for_an_earlier_auth_prompt_does_not_poison_the_current_prompt() {
        let (mut c, mut s, _storage) = fixture();
        save(&mut c, &mut s, "Draft name");
        let current = binding(&s);
        c.onboarding_action(
            &mut s,
            current.clone(),
            OnboardingIntent::BeginProvider {
                provider_id: "openai".into(),
                auth_type: "api_key".into(),
            },
        );
        pump(&mut c, &mut s, |_, s| s.auth_prompt.is_some());
        let flow = s.auth_flow.as_ref().unwrap().flow_id.clone();
        c.local_event(&mut s,host::Event::Auth("providers:auth:prompt".into(),json!({"flowId":flow,"providerId":"openai","promptId":"next-prompt","type":"secret","message":"New prompt"})));
        c.update(
            &mut s,
            Update::LocalAction(
                format!("auth.respond|{flow}|prompt_fixture"),
                Err("Old failure".into()),
            ),
        );
        assert_eq!(s.auth_prompt.as_ref().unwrap().prompt_id, "next-prompt");
        assert!(!s.onboarding.as_ref().unwrap().snapshot.requires_reload);
        assert!(c.setup.auth.is_some());
        s.auth_response.replace_text("synthetic response");
        c.onboarding_action(
            &mut s,
            current,
            OnboardingIntent::RespondAuth {
                flow_id: flow,
                prompt_id: "next-prompt".into(),
            },
        );
        assert_eq!(c.setup.submitted_prompt.as_deref(), Some("next-prompt"));
        c.local_host.take().unwrap().stop();
    }

    #[test]
    fn lost_current_auth_ack_keeps_owner_and_only_a_new_prompt_or_terminal_can_settle_it() {
        let (mut c, mut s, storage) = fixture();
        save(&mut c, &mut s, "Draft name");
        let current = binding(&s);
        c.onboarding_action(
            &mut s,
            current.clone(),
            OnboardingIntent::BeginProvider {
                provider_id: "openai".into(),
                auth_type: "api_key".into(),
            },
        );
        pump(&mut c, &mut s, |_, s| s.auth_prompt.is_some());
        let flow = s.auth_flow.as_ref().unwrap().flow_id.clone();
        s.auth_response.replace_text("synthetic response");
        c.onboarding_action(
            &mut s,
            current.clone(),
            OnboardingIntent::RespondAuth {
                flow_id: flow.clone(),
                prompt_id: "prompt_fixture".into(),
            },
        );
        c.update(
            &mut s,
            Update::LocalAction(
                format!("auth.respond|{flow}|prompt_fixture"),
                Err("Lost response".into()),
            ),
        );
        assert_eq!(s.auth_flow.as_ref().unwrap().flow_id, flow);
        assert!(s.auth_prompt.is_none());
        assert!(s.onboarding.as_ref().unwrap().snapshot.requires_reload);
        assert_eq!(c.setup.busy, OnboardingBusy::ConnectingProvider);
        let generation = c.setup.generation;
        c.onboarding_action(&mut s, current.clone(), OnboardingIntent::Reload);
        c.onboarding_action(
            &mut s,
            current.clone(),
            OnboardingIntent::BeginProvider {
                provider_id: "openai".into(),
                auth_type: "api_key".into(),
            },
        );
        assert_eq!(
            c.setup.generation, generation,
            "setup reads cannot establish auth settlement"
        );
        c.local_event(&mut s,host::Event::Auth("providers:auth:prompt".into(),json!({"flowId":flow,"providerId":"openai","promptId":"prompt_fixture","type":"secret","message":"Replayed old prompt"})));
        assert!(s.auth_prompt.is_none());
        c.local_event(&mut s,host::Event::Auth("providers:auth:prompt".into(),json!({"flowId":flow,"providerId":"openai","promptId":"next-prompt","type":"secret","message":"New prompt"})));
        assert_eq!(s.auth_prompt.as_ref().unwrap().prompt_id, "next-prompt");
        assert!(s.auth_response.text.is_empty());
        assert!(!s.onboarding.as_ref().unwrap().snapshot.requires_reload);
        assert_eq!(s.auth_flow.as_ref().unwrap().flow_id, flow);
        // Drain the original acknowledged request. Its old prompt receipt must
        // not clear the new prompt, and no response is automatically repeated.
        loop {
            let envelope = c
                .receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("original auth response");
            let seen = matches!(&envelope.update,Update::LocalAction(method,_) if method.starts_with("auth.respond|"));
            c.receive(&mut s, envelope);
            if seen {
                break;
            }
        }
        assert_eq!(s.auth_prompt.as_ref().unwrap().prompt_id, "next-prompt");
        assert_eq!(
            methods(&storage)
                .iter()
                .filter(|m| m.as_str() == "auth.respond")
                .count(),
            1
        );
        c.local_host.take().unwrap().stop();
    }

    #[test]
    fn host_replacement_drops_delayed_setup_and_retired_actions() {
        let (mut c, mut s, _storage) = fixture();
        let retired = binding(&s);
        let generation = c.setup.generation;
        let old = serde_json::to_value(c.setup.snapshot.as_ref().unwrap()).unwrap();
        c.reset_setup(&mut s);
        c.adopt_setup(&mut s, generation, Ok(old));
        assert!(s.onboarding.is_none());
        c.onboarding_action(
            &mut s,
            retired,
            OnboardingIntent::SaveProfile {
                name: "Retired".into(),
            },
        );
        assert!(s.onboarding.is_none());
        c.local_host.take().unwrap().stop();
    }

    #[test]
    fn an_owned_prompt_proves_start_admission_despite_a_lost_start_receipt() {
        let (mut c, mut s, _storage) = fixture();
        save(&mut c, &mut s, "Draft name");
        let current = binding(&s);
        c.onboarding_action(
            &mut s,
            current,
            OnboardingIntent::BeginProvider {
                provider_id: "openai".into(),
                auth_type: "api_key".into(),
            },
        );
        pump(&mut c, &mut s, |_, s| s.auth_prompt.is_some());
        let flow = s.auth_flow.as_ref().unwrap().flow_id.clone();
        c.update(
            &mut s,
            Update::LocalAction(
                format!("auth.start|{flow}|"),
                Err("Lost start receipt".into()),
            ),
        );
        assert_eq!(
            s.auth_flow.as_ref().map(|f| f.flow_id.as_str()),
            Some(flow.as_str())
        );
        assert_eq!(s.auth_prompt.as_ref().unwrap().prompt_id, "prompt_fixture");
        assert!(!s.onboarding.as_ref().unwrap().snapshot.requires_reload);
        c.local_host.take().unwrap().stop();
    }

    #[test]
    fn saving_profile_again_returns_to_provider_even_when_its_readiness_survives() {
        let (mut c, mut s, _storage) = fixture();
        save(&mut c, &mut s, "Draft name");
        let current = binding(&s);
        c.onboarding_action(
            &mut s,
            current,
            OnboardingIntent::UseProvider {
                provider_id: "fixture".into(),
            },
        );
        pump(&mut c, &mut s, |c, _| c.setup.busy == OnboardingBusy::Idle);
        assert_eq!(
            s.onboarding.as_ref().unwrap().snapshot.step,
            OnboardingStep::Tour
        );
        // The real UI's Back controls permit editing the profile again. Desktop
        // Next always returns to Provider after its save, even for a ready provider.
        save(&mut c, &mut s, "Edited name");
        let snapshot = &s.onboarding.as_ref().unwrap().snapshot;
        assert!(snapshot.profile_ready && snapshot.provider_ready);
        assert_eq!(snapshot.step, OnboardingStep::Provider);
        c.local_host.take().unwrap().stop();
    }
}

impl Controller {
    pub(super) fn reset_setup(&mut self, s: &mut UiState) {
        let generation = self.setup.generation + 1;
        self.setup = SetupState {
            generation,
            binding: key(),
            ..Default::default()
        };
        s.onboarding = None;
    }

    fn setup_host_ready(&self, s: &UiState) -> bool {
        s.host_mode == Some(HostMode::Local)
            && s.local_host.phase == LocalHostPhase::Ready
            && self.local_host.as_ref().is_some_and(host::Host::is_alive)
    }

    fn publish_setup(&self, s: &mut UiState) {
        if self
            .setup
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| !snapshot.needs_onboarding())
        {
            s.onboarding = None;
            s.show_desktop_conversations();
            return;
        }
        let saved = self.setup.snapshot.as_ref();
        let snapshot = OnboardingSnapshot {
            binding: self.setup.binding.clone(),
            revision: saved.map(|v| v.revision.clone()).unwrap_or_default(),
            step: self
                .setup
                .step_override
                .filter(|_| saved.is_some_and(|v| v.onboarding.profile_ready))
                .unwrap_or_else(|| match saved.map(Snapshot::step_index).unwrap_or(0) {
                    0 => OnboardingStep::Profile,
                    1 => OnboardingStep::Provider,
                    _ => OnboardingStep::Tour,
                }),
            profile_name: saved
                .and_then(|v| v.profile.as_ref())
                .map(|p| p.name.clone())
                .unwrap_or_default(),
            profile_ready: saved.is_some_and(|v| v.onboarding.profile_ready),
            provider_ready: saved.is_some_and(|v| v.onboarding.provider_ready),
            selected_provider_id: saved.and_then(|v| v.onboarding.selected_provider_id.clone()),
            usable_provider_ids: saved
                .map(|v| {
                    v.available_providers
                        .iter()
                        .filter(|p| p.model_count > 0)
                        .map(|p| p.id.clone())
                        .collect()
                })
                .unwrap_or_default(),
            provider_skipped: false,
            busy: self.setup.busy,
            error: self.setup.error.clone(),
            requires_reload: self.setup.requires_reload,
        };
        if let Some(presentation) = &mut s.onboarding {
            presentation.apply_snapshot(snapshot);
        } else {
            s.onboarding = Some(OnboardingPresentation::new(snapshot));
        }
    }

    pub(super) fn read_setup(&mut self, s: &mut UiState) {
        if self.setup.busy != OnboardingBusy::Idle {
            return;
        }
        if self.setup.binding.is_empty() {
            self.setup.binding = key();
        }
        self.request_setup(s, Request::get(), OnboardingBusy::Loading);
    }

    fn request_setup(&mut self, s: &mut UiState, request: Request, busy: OnboardingBusy) {
        if !self.setup_host_ready(s) {
            return;
        }
        let Some(host) = self.local_host.clone() else {
            return;
        };
        self.setup.generation += 1;
        let generation = self.setup.generation;
        self.setup.pending_step =
            (request.method() == "onboarding.saveProfile").then_some(OnboardingStep::Provider);
        self.setup.busy = busy;
        self.setup.error = None;
        self.publish_setup(s);
        self.spawn(None, move || {
            let (method, params) = request.into_parts();
            Update::SetupResult(generation, host.request(method, params))
        });
    }

    pub(super) fn adopt_setup(
        &mut self,
        s: &mut UiState,
        generation: u64,
        result: Result<Value, String>,
    ) {
        if generation != self.setup.generation || !self.setup_host_ready(s) {
            return;
        }
        self.setup.busy = OnboardingBusy::Idle;
        match result.and_then(Snapshot::parse) {
            Ok(snapshot) => {
                self.setup.step_override = self
                    .setup
                    .pending_step
                    .take()
                    .filter(|_| snapshot.onboarding.profile_ready);
                if self.setup.snapshot.as_ref().map(|v| &v.revision) != Some(&snapshot.revision) {
                    self.setup.binding = key();
                }
                self.setup.snapshot = Some(snapshot);
                self.setup.requires_reload = false;
                self.setup.error = None;
            }
            Err(error) => {
                self.setup.pending_step = None;
                // An error may follow a partial durable write. Only a read can
                // establish its new revision; never automatically repeat a mutation.
                self.setup.requires_reload = true;
                self.setup.error = Some(format!("{error} Reload setup before continuing."));
            }
        }
        self.publish_setup(s);
    }

    fn owns_setup(&self, s: &UiState, binding: &str) -> bool {
        self.setup_host_ready(s)
            && self.setup.binding == binding
            && s.onboarding
                .as_ref()
                .is_some_and(|p| p.snapshot.binding == binding)
    }

    pub(super) fn onboarding_open_url(&self, s: &UiState, action: &UiAction) -> Option<String> {
        let UiAction::Onboarding {
            binding,
            intent: OnboardingIntent::OpenAuthUrl { flow_id },
        } = action
        else {
            return None;
        };
        if !self.owns_setup(s, binding)
            || self.setup.requires_reload
            || self.setup.cancelling_flow.is_some()
            || self
                .setup
                .auth
                .as_ref()
                .is_none_or(|(flow, _)| flow != flow_id)
            || s.auth_flow.as_ref().is_none_or(|f| &f.flow_id != flow_id)
        {
            return None;
        }
        s.auth_url
            .as_deref()
            .filter(|url| safe_auth_url(url))
            .map(str::to_owned)
    }

    pub(super) fn onboarding_action(
        &mut self,
        s: &mut UiState,
        binding: String,
        intent: OnboardingIntent,
    ) {
        if !self.owns_setup(s, &binding) {
            return;
        }
        match intent {
            OnboardingIntent::Reload => {
                if self.setup.busy == OnboardingBusy::Idle && s.auth_flow.is_none() {
                    self.read_setup(s);
                }
            }
            OnboardingIntent::CancelAuth { flow_id } => {
                if self
                    .setup
                    .auth
                    .as_ref()
                    .is_none_or(|(flow, _)| flow != &flow_id)
                {
                    return;
                }
                if s.auth_flow.as_ref().is_none_or(|f| f.flow_id != flow_id) {
                    return;
                }
                if self.setup.cancelling_flow.is_some() {
                    return;
                }
                self.setup.cancelling_flow = Some(flow_id.clone());
                let flow = s.auth_flow.as_ref().unwrap();
                self.local_request("auth.cancel", serde_json::json!({"flowId":flow.flow_id,"providerId":flow.provider_id,"authType":flow.auth_type}));
                s.set_local_auth_prompt(None);
                s.auth_url = None;
                s.auth_note = "Cancelling sign-in…".into();
                self.setup.submitted_prompt = None;
                // Wait for this exact cancellation's acknowledgment before a
                // different sign-in may start. Late auth events cannot advance setup.
                self.setup.busy = OnboardingBusy::ConnectingProvider;
                self.setup.error = None;
                self.publish_setup(s);
            }
            OnboardingIntent::RespondAuth { flow_id, prompt_id } => {
                if self.setup.requires_reload
                    || s.auth_response.text.is_empty()
                    || self
                        .setup
                        .auth
                        .as_ref()
                        .is_none_or(|(flow, _)| flow != &flow_id)
                    || s.auth_flow.as_ref().is_none_or(|f| f.flow_id != flow_id)
                    || s.auth_prompt
                        .as_ref()
                        .is_none_or(|p| p.prompt_id != prompt_id)
                    || self.setup.submitted_prompt.as_deref() == Some(&prompt_id)
                    || s.auth_response.text.len() > 8192
                {
                    return;
                }
                self.setup.submitted_prompt = Some(prompt_id);
                self.respond_provider_auth(s);
            }
            OnboardingIntent::OpenAuthUrl { .. } => {} // Tx handles this on the main thread.
            intent => {
                if self.setup.busy != OnboardingBusy::Idle
                    || self.setup.requires_reload
                    || s.auth_flow.is_some()
                {
                    return;
                }
                let Some(saved) = &self.setup.snapshot else {
                    return;
                };
                let request = match intent {
                    OnboardingIntent::SaveProfile { name } => {
                        Request::save_profile(&saved.revision, &name)
                    }
                    OnboardingIntent::UseProvider { provider_id } => {
                        if !saved.onboarding.profile_ready {
                            return;
                        }
                        if !saved
                            .available_providers
                            .iter()
                            .any(|p| p.id == provider_id && p.model_count > 0)
                        {
                            return;
                        }
                        Request::set_provider(&saved.revision, &provider_id)
                    }
                    OnboardingIntent::BeginProvider {
                        provider_id,
                        auth_type,
                    } => {
                        if !saved.onboarding.profile_ready {
                            return;
                        }
                        self.start_provider_auth(s, provider_id.clone(), auth_type);
                        if let Some(flow) = &s.auth_flow {
                            if flow.provider_id == provider_id {
                                self.setup.auth = Some((flow.flow_id.clone(), provider_id));
                                self.setup.busy = OnboardingBusy::ConnectingProvider;
                                self.setup.error = None;
                                self.setup.submitted_prompt = None;
                                self.publish_setup(s);
                            }
                        }
                        return;
                    }
                    OnboardingIntent::Finish { provider_skipped } => {
                        if !saved.onboarding.profile_ready
                            || (!provider_skipped && !saved.onboarding.provider_ready)
                        {
                            return;
                        }
                        Request::finish(
                            &saved.revision,
                            if provider_skipped {
                                FinishOutcome::Deferred
                            } else {
                                FinishOutcome::Completed
                            },
                            if provider_skipped {
                                None
                            } else {
                                saved.onboarding.selected_provider_id.as_deref()
                            },
                        )
                    }
                    _ => return,
                };
                match request {
                    Ok(request) => {
                        let busy = match request.method() {
                            "onboarding.saveProfile" => OnboardingBusy::SavingProfile,
                            "onboarding.finish" => OnboardingBusy::Finishing,
                            _ => OnboardingBusy::ConnectingProvider,
                        };
                        self.request_setup(s, request, busy);
                    }
                    Err(error) => {
                        self.setup.error = Some(error);
                        self.publish_setup(s);
                    }
                }
            }
        }
    }

    pub(super) fn setup_local_action(
        &mut self,
        s: &mut UiState,
        method: &str,
        result: &Result<Value, String>,
    ) -> bool {
        let mut parts = method.split('|');
        let action = parts.next().unwrap_or("");
        let owner = parts.next().unwrap_or("");
        if action == "auth.cancel" && self.setup.cancelling_flow.as_deref() == Some(owner) {
            match result {
                Ok(value) if value["cancelled"] == true => {
                    s.auth_note = "Cancelling sign-in…".into()
                }
                Ok(value) if value["cancelled"] == false && value["reason"] == "finishing" => {
                    s.auth_note = "Finishing sign-in…".into()
                }
                _ => {
                    self.setup.requires_reload = true;
                    self.setup.error=Some("Cancellation could not be confirmed. Wait for sign-in to finish, or stop Aiden on this Mac.".into());
                }
            }
            // The terminal auth event, not this receipt, establishes slot reuse.
            self.publish_setup(s);
            return true;
        }
        let prompt = parts.next();
        if action == "auth.respond"
            && s.auth_prompt.as_ref().map(|p| p.prompt_id.as_str()) != prompt
        {
            return false;
        }
        if action.starts_with("auth.")
            && result.is_err()
            && self
                .setup
                .auth
                .as_ref()
                .is_some_and(|(flow, _)| flow == owner)
        {
            if action == "auth.start" && s.auth_prompt.is_some() {
                // The owned prompt already proves start admission, even if
                // its separate acknowledgment was lost.
                return true;
            }
            // Delivery may have reached the running provider. Preserve its
            // immutable owner until a later prompt or terminal event proves progress.
            self.setup.busy = OnboardingBusy::ConnectingProvider;
            self.setup.requires_reload = true;
            self.setup.error = Some("The sign-in response could not be confirmed. Wait for sign-in to continue, cancel it, or stop Aiden on this Mac.".into());
            s.set_local_auth_prompt(None);
            s.auth_url = None;
            self.publish_setup(s);
            return true;
        }
        false
    }

    pub(super) fn setup_auth_event(
        &mut self,
        s: &mut UiState,
        channel: &str,
        value: &Value,
    ) -> bool {
        let Some((flow, provider)) = &self.setup.auth else {
            return false;
        };
        if value["flowId"].as_str() != Some(flow) || value["providerId"].as_str() != Some(provider)
        {
            return false;
        }
        if self.setup.cancelling_flow.is_some()
            && !matches!(channel, "providers:auth:done" | "providers:auth:error")
        {
            return true;
        }
        if self.setup.requires_reload
            && !matches!(channel, "providers:auth:done" | "providers:auth:error")
        {
            let next = string(value, "promptId");
            if channel == "providers:auth:prompt"
                && !next.is_empty()
                && self.setup.submitted_prompt.as_deref() != Some(next)
            {
                // A different authoritative prompt proves the prior response
                // advanced. It never authorizes resending the previous answer.
                self.setup.requires_reload = false;
                self.setup.error = None;
                self.setup.submitted_prompt = None;
                self.publish_setup(s);
            } else {
                return true;
            }
        }
        if channel == "providers:auth:done" {
            if value["cancelled"].as_bool().is_none() {
                self.setup.requires_reload = true;
                self.setup.error=Some("Sign-in settlement could not be confirmed. Stop Aiden on this Mac to reset the owned flow.".into());
                self.publish_setup(s);
                return true;
            }
            self.setup.cancelling_flow = None;
            self.setup.requires_reload = false;
            self.setup.error = None;
            let provider = provider.clone();
            self.setup.auth = None;
            self.setup.submitted_prompt = None;
            self.setup.busy = OnboardingBusy::Idle;
            if value["cancelled"] != true {
                if let Some(snapshot) = &self.setup.snapshot {
                    match Request::set_provider(&snapshot.revision, &provider) {
                        Ok(request) => {
                            self.request_setup(s, request, OnboardingBusy::ConnectingProvider)
                        }
                        Err(error) => {
                            self.setup.error = Some(error);
                            self.publish_setup(s);
                        }
                    }
                }
            } else {
                self.publish_setup(s);
            }
        } else if channel == "providers:auth:error" {
            self.setup.cancelling_flow = None;
            self.setup.auth = None;
            self.setup.submitted_prompt = None;
            self.setup.busy = OnboardingBusy::Idle;
            self.setup.error = Some(string(value, "message").into());
            self.setup.requires_reload = true;
            self.publish_setup(s);
        }
        false
    }
}
