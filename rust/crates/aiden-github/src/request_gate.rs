//! The single policy every GitHub request passes through: a per-scope pause
//! after rate limits, the GraphQL point budget, and usage accounting.
//!
//! Port of `main/services/github/github-request-gate.ts`.

use std::sync::Arc;

use aiden_core::Clock;
use serde_json::Value;

use crate::api::{
    GateTicketBox, GitHubAdmission, GitHubAdmissionRequest, GitHubApiResult, GitHubRequestGate,
    GitHubRequestObservation,
};
use crate::graphql_budget::{
    BudgetCheck, BudgetTicket, GitHubGraphQlBudget, is_graphql_mutation, read_graphql_rate_limit,
    with_rate_limit_selection,
};
use crate::rate_limit::{GitHubRateLimitGovernor, RateLimitCheck, RateLimitLease};
use crate::usage_ledger::{GitHubOutcomeKind, GitHubRequestKind, GitHubUsageLedger, ScopeUpdate, UsageLogFn};

const PAUSED_MESSAGE: &str = "GitHub's API rate limit was reached; Aiden paused GitHub reads until it resets.";

struct GateTicket {
    lease: RateLimitLease,
    budget: Option<BudgetTicket>,
}

pub struct GitHubRateLimitGate {
    pub governor: GitHubRateLimitGovernor,
    pub budget: GitHubGraphQlBudget,
    pub ledger: GitHubUsageLedger,
}

impl GitHubRateLimitGate {
    pub fn new(clock: Option<Arc<dyn Clock>>, log: Option<UsageLogFn>) -> Self {
        Self {
            governor: GitHubRateLimitGovernor::new(clock.clone()),
            budget: GitHubGraphQlBudget::new(clock.clone()),
            ledger: GitHubUsageLedger::new(clock, log),
        }
    }
}

impl GitHubRequestGate for GitHubRateLimitGate {
    fn prepare_query(&self, query: &str) -> String {
        with_rate_limit_selection(query)
    }

    fn admit(&self, request: &GitHubAdmissionRequest<'_>) -> GitHubAdmission {
        let lease = match self.governor.check(request.scope) {
            RateLimitCheck::Ok(lease) => lease,
            RateLimitCheck::Paused { retry_at } => {
                self.ledger.record_refusal(request.operation, request.kind, true);
                return GitHubAdmission::Refused(GitHubApiResult::RateLimited {
                    retry_at: Some(retry_at),
                    message: PAUSED_MESSAGE.to_owned(),
                    sent: false,
                });
            }
        };
        let mut ticket = GateTicket { lease, budget: None };
        if request.kind == GitHubRequestKind::GraphQl
            && let Some(query) = request.query
            && !is_graphql_mutation(query)
        {
            match self.budget.reserve(request.scope, request.operation, request.interactive) {
                BudgetCheck::Ok(bt) => ticket.budget = Some(bt),
                BudgetCheck::Exhausted { retry_at } => {
                    self.ledger.record_refusal(request.operation, request.kind, false);
                    return GitHubAdmission::Refused(GitHubApiResult::RateLimited {
                        retry_at: Some(retry_at),
                        message:
                            "GitHub's GraphQL budget is nearly spent; Aiden is saving the rest for actions you take."
                                .to_owned(),
                        sent: false,
                    });
                }
            }
        }
        GitHubAdmission::Ok(Some(Box::new(ticket)))
    }

    fn cancel(&self, raw_ticket: Option<GateTicketBox>) {
        if let Some(boxed) = raw_ticket
            && let Ok(ticket) = boxed.downcast::<GateTicket>()
            && let Some(bt) = ticket.budget
        {
            self.budget.record(&bt, None);
        }
    }

    fn settle(&self, observation: &GitHubRequestObservation, raw_ticket: Option<GateTicketBox>, body: Option<&Value>) {
        let ticket = raw_ticket.and_then(|b| b.downcast::<GateTicket>().ok());
        let reading =
            if observation.kind == GitHubRequestKind::GraphQl { body.and_then(read_graphql_rate_limit) } else { None };
        if let Some(bt) = ticket.as_ref().and_then(|t| t.budget.as_ref()) {
            self.budget.record(bt, reading.clone());
        }
        let mut paused_until = None;
        if observation.outcome == GitHubOutcomeKind::RateLimited {
            paused_until = Some(self.governor.record_rate_limit(&observation.scope, observation.retry_at));
            if observation.kind == GitHubRequestKind::GraphQl {
                self.budget.exhaust(&observation.scope, observation.retry_at);
            }
        } else if let Some(t) = ticket.as_ref()
            && observation.status.is_some_and(|s| s < 500)
        {
            self.governor.record_success(&t.lease);
        }
        self.ledger.record(
            &observation.operation,
            observation.kind,
            observation.outcome,
            reading.as_ref().map_or(0, |r| r.cost),
        );
        let remaining = reading.as_ref().map(|r| r.remaining).or_else(|| {
            (observation.kind == GitHubRequestKind::GraphQl)
                .then(|| observation.headers.as_ref().and_then(|h| h.remaining))
                .flatten()
        });
        let limit = reading.as_ref().map(|r| r.limit).or_else(|| {
            (observation.kind == GitHubRequestKind::GraphQl)
                .then(|| observation.headers.as_ref().and_then(|h| h.limit))
                .flatten()
        });
        let reset_at = reading.as_ref().map(|r| r.reset_at).or_else(|| {
            (observation.kind == GitHubRequestKind::GraphQl)
                .then(|| observation.headers.as_ref().and_then(|h| h.reset_at))
                .flatten()
        });
        self.ledger.update_scope(
            &observation.scope,
            &observation.host,
            ScopeUpdate { remaining, limit, reset_at, paused_until },
        );
    }
}
