//! Production Bot health checks (`main/services/bot-health/health-main.ts`): the session, the model
//! binding, the provider sign-in, the connections a Custom grant names, and the Bot's computer.

use std::collections::HashMap;

use aiden_bot_computers::shared::BotComputerRunState;
use aiden_bot_runtime::bot_session_service::BotSessionState;
use aiden_bots::capability::bindings::BotCapabilityDriftGroup;
use aiden_bots::health::{
    BotComputerCheck, BotHealthCheckDeps, BotHealthReport, BotHealthTrigger, DegradedConnection, ModelBindingCheck,
    ProviderAuthCheck, model_binding_after_admission_failure, run_bot_health_checks,
};
use aiden_bots::health_preflight::{BotHealthReports, PreflightIssueSink, reconcile_health_issues};

use super::execution_port::{DESKTOP_AUDIENCE_ID, canonical_chat_id};
use super::tools::DesktopBotToolContext;

pub(super) struct DesktopBotHealthDeps(pub(super) DesktopBotToolContext);

fn session_state_name(state: &BotSessionState) -> &'static str {
    match state {
        BotSessionState::Idle => "idle",
        BotSessionState::NeedsModel => "needs_model",
        BotSessionState::ModelError { .. } => "model_error",
        BotSessionState::Running { .. } => "running",
        BotSessionState::Interrupted { .. } => "interrupted",
        BotSessionState::Paused { .. } => "paused",
    }
}

impl DesktopBotHealthDeps {
    /// `probeBotAdmission`: the provider and model a turn would run on now, or the health answer.
    fn probe(&self, bot_id: &str) -> Result<(String, String), ModelBindingCheck> {
        let ctx = &self.0;
        let chat_id = canonical_chat_id(&ctx.app_service, bot_id).map_err(|_| ModelBindingCheck::Unknown)?;
        let failed = |error: aiden_bots::runtime_authority::BotRuntimeAuthorityError| {
            match model_binding_after_admission_failure("BotRuntimeAuthorityError", error.notice_required) {
                "drifted" => ModelBindingCheck::Drifted,
                _ => ModelBindingCheck::Unknown,
            }
        };
        let admitted = ctx.authority.admit(DESKTOP_AUDIENCE_ID, bot_id, &chat_id).map_err(failed)?;
        let current = admitted.revalidate_before_effect().map_err(failed);
        let provider = &admitted.authority.provider;
        let target = (provider.source_provider_id.clone(), provider.source_model_id.clone());
        admitted.release();
        current.map(|()| target)
    }
}

impl BotHealthCheckDeps for DesktopBotHealthDeps {
    fn session_state(&self, bot_id: &str) -> Result<String, String> {
        // What was wrong when Bots started may be put right by now.
        drop(self.0.app_service.check_bot_problem(bot_id));
        let (sessions, bot_id) = (self.0.sessions.clone(), bot_id.to_owned());
        let state = super::peers::run_sync(async move { sessions.state(&bot_id).await });
        Ok(state.map_or("unavailable", |state| session_state_name(&state)).to_owned())
    }

    fn refresh_model_binding(&self, bot_id: &str) -> Result<ModelBindingCheck, String> {
        Ok(self.probe(bot_id).map_or_else(|check| check, |_| ModelBindingCheck::Current))
    }

    /// Signed out only when the credential or provider is gone: anything it can't tell is unknown.
    fn provider_auth(&self, bot_id: &str) -> Result<ProviderAuthCheck, String> {
        let Ok(target) = self.probe(bot_id) else { return Ok(ProviderAuthCheck::Unknown) };
        let Ok(snapshot) = self.0.catalog.runtime_snapshot(Some(bot_id), None, std::slice::from_ref(&target)) else {
            return Ok(ProviderAuthCheck::Unknown);
        };
        Ok(match snapshot.resources.providers.iter().find(|provider| provider.source_id == target.0) {
            Some(provider) if provider.option.available => ProviderAuthCheck::Ok,
            Some(_) => ProviderAuthCheck::SignedOut,
            None => ProviderAuthCheck::Unknown,
        })
    }

    /// Only a Custom grant names the connections a Bot relies on. Under Full access one broken
    /// server is no reason to bother the person about every routine.
    fn connections(&self, bot_id: &str) -> Result<Vec<DegradedConnection>, String> {
        let Some(binding) = self.0.capability_store.get_bot_binding(bot_id).map_err(|e| e.to_string())? else {
            return Ok(Vec::new());
        };
        let labels: HashMap<&str, &str> = binding
            .connections
            .iter()
            .map(|connection| (connection.option.id.as_str(), connection.option.label.as_str()))
            .collect();
        let issues = self.0.catalog.binding_issues(&binding, DESKTOP_AUDIENCE_ID, bot_id)?;
        Ok(issues
            .into_iter()
            .filter(|issue| issue.group == BotCapabilityDriftGroup::Connection)
            .filter_map(|issue| issue.selection_id)
            .map(|id| DegradedConnection {
                label: labels.get(id.as_str()).copied().unwrap_or("A connection").to_owned(),
                id,
            })
            .collect())
    }

    fn computer(&self, bot_id: &str) -> Result<BotComputerCheck, String> {
        if !self.0.bot_computers.supported() {
            return Ok(BotComputerCheck::None);
        }
        let (host, bot_id) = (self.0.bot_computers.host(), bot_id.to_owned());
        let status = super::peers::run_sync(async move { Ok::<_, String>(host.computer(&bot_id).await) })?;
        Ok(match status {
            None => BotComputerCheck::None,
            Some(status) if status.state == BotComputerRunState::Stale => BotComputerCheck::Stale,
            Some(_) => BotComputerCheck::Ready,
        })
    }
}

/// `checkBotHealth`: run the checks now, keep the report, and bring the Bot's issue cards up to date.
pub(super) fn check_bot_health(
    ctx: &DesktopBotToolContext,
    reports: &BotHealthReports,
    issues: &dyn PreflightIssueSink,
    bot_id: &str,
    trigger: BotHealthTrigger,
    routine_id: Option<&str>,
) -> BotHealthReport {
    // After a failure the routine's own card already says what is wrong: only clear what passes.
    let raise = trigger != BotHealthTrigger::AfterFailure;
    let deps = DesktopBotHealthDeps(ctx.clone());
    let report = run_bot_health_checks(bot_id, &deps, trigger, routine_id, ctx.clock.now_ms());
    reports.set(report.clone());
    let routine = routine_id.and_then(|id| ctx.schedule_store.get(id)).map(|task| task.name);
    if let Err(error) = reconcile_health_issues(issues, &report, routine.as_deref(), raise) {
        eprintln!("aiden-desktop: Bot {bot_id} health issues were not updated: {error}");
    }
    report
}
