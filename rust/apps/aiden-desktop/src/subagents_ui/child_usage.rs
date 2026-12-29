//! What a helper's model calls add to Settings → Usage (`recordUsage`,
//! `main/services/subagents/subagent-child-runtime.ts:42`). Their cost counts toward the chat where
//! the request is made ([`PiRuntime::stream_child_for_chat`]).

use std::sync::Arc;

use aiden_chat_orchestration::usage::ResponseUsage;
use aiden_compaction::{SummaryAccounting, SummaryRefusal};
use aiden_limits::spending_core::SpendingOwner;
use aiden_pi_ai::{AssistantMessage, Model};

use crate::turns::generation::PiRuntime;

/// Records one finished answer.
pub(crate) type AnswerRecorder = Arc<dyn Fn(&AssistantMessage) + Send + Sync>;

/// Records `model`'s answers in Usage as `source`.
pub(crate) fn answer_recorder(pi: &PiRuntime, model: &Model, source: &'static str) -> Option<AnswerRecorder> {
    let bridge = pi.usage_limit_bridge()?;
    let recorder = bridge.limits.usage_recorder(pi.provider_book());
    let (local, model, clock) = (runs_locally(pi, &model.provider), model.clone(), Arc::clone(&bridge.clock));
    Some(Arc::new(move |message| {
        recorder.record(&ResponseUsage::from_assistant(message, &model, local, source, clock.now_ms() as f64));
    }))
}

/// Whether the provider runs on this computer, so its answers cost nothing.
fn runs_locally(pi: &PiRuntime, provider_id: &str) -> bool {
    pi.provider_book().get(provider_id).is_some_and(|provider| {
        aiden_provider_prefs::helpers::is_local_provider_deployment(
            provider.deployment.as_deref(),
            Some(provider.base_url.as_str()),
        )
    })
}

/// The summary accounting of a helper's compactions (`createPiCompactionModels(childRuntime,
/// recordUsage, beforeSendRefusal)`): each finished summary counts to the parent chat's
/// spending (`spendingMeter.count`) and is recorded as `compaction` usage; the chat cap is
/// checked before every summary request.
pub(crate) fn child_summary_accounting(
    pi: &PiRuntime,
    chat_id: &str,
    model: &Model,
) -> (Option<SummaryAccounting>, Option<SummaryRefusal>) {
    let Some(bridge) = pi.usage_limit_bridge().filter(|_| !chat_id.is_empty()) else { return (None, None) };
    let owner = SpendingOwner::chat(chat_id);
    let record_usage = answer_recorder(pi, model, "compaction");
    let accounting: SummaryAccounting = {
        let spending = Arc::clone(&bridge.limits.spending);
        let (owner, provider_id) = (owner.clone(), model.provider.clone());
        Arc::new(move |message: AssistantMessage| {
            drop(spending.record_answer(&owner, &provider_id, message.usage.cost.total));
            if let Some(record) = &record_usage {
                record(&message);
            }
            Box::pin(async {})
        })
    };
    let refusal: SummaryRefusal = {
        let spending = Arc::clone(&bridge.limits.spending);
        Arc::new(move || {
            let refusal = spending.refusal(&owner, None).ok().flatten();
            Box::pin(async move { refusal })
        })
    };
    (Some(accounting), Some(refusal))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests fail loudly")]
mod tests {
    use aiden_core::{EnvSnapshot, Platform};
    use aiden_json::json;

    use super::*;
    use crate::launch::{bootstrap, launch_env, test_profile};
    use crate::turns::generation::UsageLimitWaitBridge;

    /// A helper's summary counts to its chat by the sign-in it was asked with, also when that can't be
    /// read any more, and Usage lists its tokens every time.
    #[test]
    fn a_helpers_summary_pauses_its_chat_with_a_key_and_never_with_an_account() {
        crate::providers::services::install_memory_keyring_for_test();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let account = json!({ "type": "oauth", "access": "a", "refresh": "r", "expires": 9e15 });
        for (credential, damaged, spent) in [
            (account.clone(), false, 0.0),
            (json!({ "type": "api_key", "key": "k" }), false, 0.25),
            (account, true, 0.25),
        ] {
            let folder = tempfile::tempdir().unwrap();
            let paths = test_profile(folder.path());
            std::fs::create_dir_all(paths.user_data.join("chats")).unwrap();
            bootstrap(&paths).unwrap();
            let env = launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
            let app = crate::app::App::new(paths, env);
            let credential = credential.as_object().unwrap().clone();
            let store = &app.services.provider_services.pi_credentials;
            store.modify("openrouter", Box::new(move |_| Ok(Some(credential))), None).unwrap();
            if damaged {
                std::fs::write(app.paths.user_data.join(aiden_secrets::pi_store::FILE), "{ damaged").unwrap();
            }
            let limit = [("spendingLimits", json!({ "chatUsd": 0.1 }))];
            app.services.stores.patch_settings(limit.into_iter().collect()).unwrap();

            let limits = app.services.limits.clone();
            let clock = Arc::clone(&app.env.clock);
            let pi = PiRuntime::new(Arc::clone(&clock), app.services.providers.clone(), Arc::new(|_| Ok(None)), None)
                .with_usage_limits(UsageLimitWaitBridge { limits: limits.clone(), ui: app.services.ui.clone(), clock });
            let model = aiden_pi_ai::catalog::pinned_models("openrouter").remove(0);
            let (accounting, refusal) = child_summary_accounting(&pi, "chat-1", &model);
            let mut answer = aiden_pi_ai::faux::faux_assistant_message(Vec::new(), aiden_pi_ai::StopReason::Stop, 0.0);
            answer.usage.input = 100.0;
            answer.usage.cost.total = 0.25;
            rt.block_on(accounting.unwrap()(answer));

            let status = limits.spending.status(aiden_limits::spending_core::ScopeKind::Chat, "chat-1").unwrap();
            assert_eq!(status.unwrap().spent_usd, spent);
            assert_eq!(rt.block_on(refusal.unwrap()()).is_some(), spent > 0.0);
            assert_eq!(limits.usage.summary("all").unwrap().totals.reported_token_requests, 1.0);
        }
    }
}
