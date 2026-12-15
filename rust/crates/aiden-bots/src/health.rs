//! A Bot's health checks, cheapest first (spec §5 S1).
//!
//! Ports `main/services/bot-health/checks.ts` and the status parts of
//! `renderer/shared/bot-health.ts`. Every check is injected; this module never contacts the
//! network or starts a Bot computer.

use serde::{Deserialize, Serialize};

/// `BotHealthCheckId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotHealthCheckId {
    /// Bot session state.
    BotState,
    /// AI model binding.
    Model,
    /// Provider sign-in.
    ProviderAuth,
    /// Connected services.
    Connections,
    /// The Bot computer.
    Computer,
}

impl BotHealthCheckId {
    /// The TS id string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BotState => "bot_state",
            Self::Model => "model",
            Self::ProviderAuth => "provider_auth",
            Self::Connections => "connections",
            Self::Computer => "computer",
        }
    }
}

/// `BotHealthCheckResult.status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotHealthCheckStatus {
    /// Healthy.
    Ok,
    /// Repaired automatically.
    Repaired,
    /// Needs the person.
    NeedsYou,
    /// Skipped.
    Skipped,
}

/// `BotRoutineFailureKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotRoutineFailureKind {
    /// Temporary provider/network failure.
    Temporary,
    /// Sign-in needed.
    SignIn,
    /// Access or settings drifted.
    AccessChanged,
    /// Model setup needed.
    ModelSetup,
    /// Tool error.
    ToolError,
    /// Stalled run.
    Stalled,
    /// Anything else.
    Other,
}

/// `BotRoutineFailure`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineFailure {
    /// Group of the failure.
    pub kind: BotRoutineFailureKind,
    /// Stable cause inside the kind.
    pub code: String,
    /// Optional redacted provider text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Tool name for a tool error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
}

/// `BotHealthCheckResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotHealthCheckResult {
    /// Which check this is.
    pub id: BotHealthCheckId,
    /// Outcome.
    pub status: BotHealthCheckStatus,
    /// Failure details when `needs_you`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<BotRoutineFailure>,
    /// Plain words for the person.
    pub label: String,
}

/// `BotHealthReport.trigger`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotHealthTrigger {
    /// Before a routine fires.
    PreFire,
    /// Person asked.
    Manual,
    /// After a failed run.
    AfterFailure,
}

/// `BotHealthReport`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotHealthReport {
    /// The Bot id.
    pub bot_id: String,
    /// When the report was made (epoch ms).
    pub checked_at: i64,
    /// What triggered the check.
    pub trigger: BotHealthTrigger,
    /// The routine id, for a pre-fire check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_id: Option<String>,
    /// Check results in order.
    pub results: Vec<BotHealthCheckResult>,
}

/// `BotHealthStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotHealthStatus {
    /// Ready.
    Ok,
    /// Needs the person.
    NeedsYou,
    /// Paused.
    Paused,
}

/// `botHealthStatus`.
pub fn bot_health_status(
    paused: bool,
    session_state: &str,
    open_issues: usize,
    report: Option<&BotHealthReport>,
) -> BotHealthStatus {
    if paused || session_state == "paused" {
        return BotHealthStatus::Paused;
    }
    if open_issues > 0 {
        return BotHealthStatus::NeedsYou;
    }
    if session_state == "needs_model" || session_state == "model_error" {
        return BotHealthStatus::NeedsYou;
    }
    if report.is_some_and(|report| report.results.iter().any(|result| result.status == BotHealthCheckStatus::NeedsYou))
    {
        return BotHealthStatus::NeedsYou;
    }
    BotHealthStatus::Ok
}

/// What a failed admission probe says about the Model check.
pub fn model_binding_after_admission_failure(error_name: &str, notice_required: bool) -> &'static str {
    if error_name != "BotRuntimeAuthorityError" || notice_required { "unknown" } else { "drifted" }
}

/// Result of the model binding refresh check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelBindingCheck {
    /// Current.
    Current,
    /// Repaired automatically.
    Repaired,
    /// Drifted; needs the person.
    Drifted,
    /// Couldn't tell.
    Unknown,
}

/// Result of the provider sign-in check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderAuthCheck {
    /// Signed in.
    Ok,
    /// Refreshed automatically.
    Refreshed,
    /// Signed out.
    SignedOut,
    /// Couldn't tell.
    Unknown,
}

/// A degraded connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DegradedConnection {
    /// Connection id.
    pub id: String,
    /// Display label.
    pub label: String,
}

/// Read-only Bot computer state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotComputerCheck {
    /// No Bot computer.
    None,
    /// Ready.
    Ready,
    /// Stale; needs the person.
    Stale,
}

/// Injected health check ports.
pub trait BotHealthCheckDeps {
    /// Session state (`paused`, `idle`, `needs_model`, `model_error`, `unavailable`, ...).
    fn session_state(&self, bot_id: &str) -> Result<String, String>;
    /// Refresh the model binding.
    fn refresh_model_binding(&self, bot_id: &str) -> Result<ModelBindingCheck, String>;
    /// Check provider sign-in.
    fn provider_auth(&self, bot_id: &str) -> Result<ProviderAuthCheck, String>;
    /// Check connected services.
    fn connections(&self, bot_id: &str) -> Result<Vec<DegradedConnection>, String>;
    /// Read-only Bot computer state.
    fn computer(&self, bot_id: &str) -> Result<BotComputerCheck, String>;
}

fn labels(id: BotHealthCheckId) -> &'static str {
    match id {
        BotHealthCheckId::BotState => "Bot",
        BotHealthCheckId::Model => "AI model",
        BotHealthCheckId::ProviderAuth => "Sign-in",
        BotHealthCheckId::Connections => "Connections",
        BotHealthCheckId::Computer => "Bot computer",
    }
}

/// Run the Bot health checks in order, stopping after the first blocking problem.
pub fn run_bot_health_checks(
    bot_id: &str,
    deps: &dyn BotHealthCheckDeps,
    trigger: BotHealthTrigger,
    routine_id: Option<&str>,
    now: i64,
) -> BotHealthReport {
    let mut results: Vec<BotHealthCheckResult> = Vec::new();
    let skip_rest = |results: &mut Vec<BotHealthCheckResult>, ids: &[BotHealthCheckId]| {
        for id in ids {
            results.push(BotHealthCheckResult {
                id: *id,
                status: BotHealthCheckStatus::Skipped,
                failure: None,
                label: labels(*id).to_owned(),
            });
        }
    };
    let state = deps.session_state(bot_id).unwrap_or_else(|_| "unavailable".to_owned());
    if state == "paused" {
        results.push(BotHealthCheckResult {
            id: BotHealthCheckId::BotState,
            status: BotHealthCheckStatus::Skipped,
            failure: None,
            label: "Paused".to_owned(),
        });
        skip_rest(
            &mut results,
            &[
                BotHealthCheckId::Model,
                BotHealthCheckId::ProviderAuth,
                BotHealthCheckId::Connections,
                BotHealthCheckId::Computer,
            ],
        );
        return BotHealthReport {
            bot_id: bot_id.to_owned(),
            checked_at: now,
            trigger,
            routine_id: routine_id.map(str::to_owned),
            results,
        };
    }
    if matches!(state.as_str(), "needs_model" | "model_error" | "unavailable") {
        let unavailable = state == "unavailable";
        results.push(BotHealthCheckResult {
            id: BotHealthCheckId::BotState,
            status: if unavailable { BotHealthCheckStatus::Skipped } else { BotHealthCheckStatus::NeedsYou },
            label: if unavailable { "Bots are open in another window" } else { "AI model" }.to_owned(),
            failure: (!unavailable).then(|| BotRoutineFailure {
                kind: BotRoutineFailureKind::ModelSetup,
                code: state.clone(),
                detail: None,
                tool_name: None,
            }),
        });
        skip_rest(
            &mut results,
            &[
                BotHealthCheckId::Model,
                BotHealthCheckId::ProviderAuth,
                BotHealthCheckId::Connections,
                BotHealthCheckId::Computer,
            ],
        );
        return BotHealthReport {
            bot_id: bot_id.to_owned(),
            checked_at: now,
            trigger,
            routine_id: routine_id.map(str::to_owned),
            results,
        };
    }
    results.push(BotHealthCheckResult {
        id: BotHealthCheckId::BotState,
        status: BotHealthCheckStatus::Ok,
        failure: None,
        label: "Bot".to_owned(),
    });

    match deps.refresh_model_binding(bot_id) {
        Err(_) | Ok(ModelBindingCheck::Unknown) => {
            results.push(BotHealthCheckResult {
                id: BotHealthCheckId::Model,
                status: BotHealthCheckStatus::Skipped,
                failure: None,
                label: labels(BotHealthCheckId::Model).to_owned(),
            });
            skip_rest(
                &mut results,
                &[BotHealthCheckId::ProviderAuth, BotHealthCheckId::Connections, BotHealthCheckId::Computer],
            );
            return BotHealthReport {
                bot_id: bot_id.to_owned(),
                checked_at: now,
                trigger,
                routine_id: routine_id.map(str::to_owned),
                results,
            };
        }
        Ok(ModelBindingCheck::Drifted) => {
            results.push(BotHealthCheckResult {
                id: BotHealthCheckId::Model,
                status: BotHealthCheckStatus::NeedsYou,
                failure: Some(BotRoutineFailure {
                    kind: BotRoutineFailureKind::AccessChanged,
                    code: "model_changed".to_owned(),
                    detail: None,
                    tool_name: None,
                }),
                label: labels(BotHealthCheckId::Model).to_owned(),
            });
            skip_rest(
                &mut results,
                &[BotHealthCheckId::ProviderAuth, BotHealthCheckId::Connections, BotHealthCheckId::Computer],
            );
            return BotHealthReport {
                bot_id: bot_id.to_owned(),
                checked_at: now,
                trigger,
                routine_id: routine_id.map(str::to_owned),
                results,
            };
        }
        Ok(ModelBindingCheck::Current) => results.push(BotHealthCheckResult {
            id: BotHealthCheckId::Model,
            status: BotHealthCheckStatus::Ok,
            failure: None,
            label: labels(BotHealthCheckId::Model).to_owned(),
        }),
        Ok(ModelBindingCheck::Repaired) => results.push(BotHealthCheckResult {
            id: BotHealthCheckId::Model,
            status: BotHealthCheckStatus::Repaired,
            failure: None,
            label: labels(BotHealthCheckId::Model).to_owned(),
        }),
    }

    match deps.provider_auth(bot_id) {
        Err(_) | Ok(ProviderAuthCheck::Unknown) => {
            results.push(BotHealthCheckResult {
                id: BotHealthCheckId::ProviderAuth,
                status: BotHealthCheckStatus::Skipped,
                failure: None,
                label: labels(BotHealthCheckId::ProviderAuth).to_owned(),
            });
            skip_rest(&mut results, &[BotHealthCheckId::Connections, BotHealthCheckId::Computer]);
            return BotHealthReport {
                bot_id: bot_id.to_owned(),
                checked_at: now,
                trigger,
                routine_id: routine_id.map(str::to_owned),
                results,
            };
        }
        Ok(ProviderAuthCheck::SignedOut) => {
            results.push(BotHealthCheckResult {
                id: BotHealthCheckId::ProviderAuth,
                status: BotHealthCheckStatus::NeedsYou,
                failure: Some(BotRoutineFailure {
                    kind: BotRoutineFailureKind::SignIn,
                    code: "signed_out".to_owned(),
                    detail: None,
                    tool_name: None,
                }),
                label: labels(BotHealthCheckId::ProviderAuth).to_owned(),
            });
            skip_rest(&mut results, &[BotHealthCheckId::Connections, BotHealthCheckId::Computer]);
            return BotHealthReport {
                bot_id: bot_id.to_owned(),
                checked_at: now,
                trigger,
                routine_id: routine_id.map(str::to_owned),
                results,
            };
        }
        Ok(ProviderAuthCheck::Ok) => results.push(BotHealthCheckResult {
            id: BotHealthCheckId::ProviderAuth,
            status: BotHealthCheckStatus::Ok,
            failure: None,
            label: labels(BotHealthCheckId::ProviderAuth).to_owned(),
        }),
        Ok(ProviderAuthCheck::Refreshed) => results.push(BotHealthCheckResult {
            id: BotHealthCheckId::ProviderAuth,
            status: BotHealthCheckStatus::Repaired,
            failure: None,
            label: labels(BotHealthCheckId::ProviderAuth).to_owned(),
        }),
    }

    match deps.connections(bot_id) {
        Err(_) => results.push(BotHealthCheckResult {
            id: BotHealthCheckId::Connections,
            status: BotHealthCheckStatus::Skipped,
            failure: None,
            label: labels(BotHealthCheckId::Connections).to_owned(),
        }),
        Ok(degraded) if !degraded.is_empty() => {
            let names = degraded.iter().map(|c| c.label.as_str()).collect::<Vec<_>>().join(", ");
            let word = if degraded.len() == 1 { "needs" } else { "need" };
            results.push(BotHealthCheckResult {
                id: BotHealthCheckId::Connections,
                status: BotHealthCheckStatus::NeedsYou,
                label: format!("{names} {word} reconnecting"),
                failure: Some(BotRoutineFailure {
                    kind: BotRoutineFailureKind::AccessChanged,
                    code: "connection_unavailable".to_owned(),
                    detail: None,
                    tool_name: None,
                }),
            });
        }
        Ok(_) => results.push(BotHealthCheckResult {
            id: BotHealthCheckId::Connections,
            status: BotHealthCheckStatus::Ok,
            failure: None,
            label: labels(BotHealthCheckId::Connections).to_owned(),
        }),
    }

    match deps.computer(bot_id).unwrap_or(BotComputerCheck::None) {
        BotComputerCheck::Stale => results.push(BotHealthCheckResult {
            id: BotHealthCheckId::Computer,
            status: BotHealthCheckStatus::NeedsYou,
            label: "Bot computer needs attention".to_owned(),
            failure: Some(BotRoutineFailure {
                kind: BotRoutineFailureKind::Other,
                code: "computer_stale".to_owned(),
                detail: None,
                tool_name: None,
            }),
        }),
        BotComputerCheck::Ready => results.push(BotHealthCheckResult {
            id: BotHealthCheckId::Computer,
            status: BotHealthCheckStatus::Ok,
            failure: None,
            label: labels(BotHealthCheckId::Computer).to_owned(),
        }),
        BotComputerCheck::None => results.push(BotHealthCheckResult {
            id: BotHealthCheckId::Computer,
            status: BotHealthCheckStatus::Skipped,
            failure: None,
            label: labels(BotHealthCheckId::Computer).to_owned(),
        }),
    }
    BotHealthReport {
        bot_id: bot_id.to_owned(),
        checked_at: now,
        trigger,
        routine_id: routine_id.map(str::to_owned),
        results,
    }
}
