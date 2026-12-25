//! `aiden-remote-tailscale.ts`: the Tailscale Serve controller. It inspects the existing Serve
//! configuration before any mutation, owns only `/api/aiden/v1` on the HTTPS 443 listener, never
//! enables Funnel, and records an unknown outcome before a second route change can run.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value};
use aiden_remote_crypto::RandomSource as _;
use futures_util::FutureExt as _;
use sha2::{Digest, Sha256};

use super::route::{
    RouteClassification, TailscaleHandler, TailscaleOwnership, TailscaleStatus, TailscaleTcpListener,
    TailscaleWebListener, aiden_tailscale_canonical_route_snapshot, aiden_tailscale_health_endpoint,
    classify_aiden_tailscale_route, plan_aiden_tailscale_connect, plan_aiden_tailscale_disconnect,
};
use crate::access::{
    RouteAssessment, RouteInspection, TailscaleStatus as AccessTailscaleStatus, TailscaleTakeoverReview,
};

/// `MAX_STATUS_BYTES`.
pub const MAX_STATUS_BYTES: usize = 256 * 1_024;
/// `HEALTH_TIMEOUT_MS`.
pub const HEALTH_TIMEOUT_MS: u64 = 800;
/// `TAKEOVER_REVIEW_TTL_MS`.
pub const TAKEOVER_REVIEW_TTL_MS: i64 = 30_000;
/// `MAX_TAKEOVER_REVIEWS`.
pub const MAX_TAKEOVER_REVIEWS: usize = 16;
/// `ROUTE_LOCK_ATTEMPTS`.
pub const ROUTE_LOCK_ATTEMPTS: usize = 20;
/// `ROUTE_LOCK_RETRY_MS`.
pub const ROUTE_LOCK_RETRY_MS: u64 = 50;
/// `ROUTE_LOCK_PORT`.
pub const ROUTE_LOCK_PORT: u16 = 49_191;
/// `STATUS_READ_ATTEMPTS`.
pub const STATUS_READ_ATTEMPTS: usize = 3;
/// `STATUS_READ_RETRY_MS`.
pub const STATUS_READ_RETRY_MS: u64 = 75;
/// `POST_MUTATION_STATUS_ATTEMPTS`.
pub const POST_MUTATION_STATUS_ATTEMPTS: usize = 3;
/// `POST_MUTATION_STATUS_RETRY_MS`.
pub const POST_MUTATION_STATUS_RETRY_MS: u64 = 50;

/// One Tailscale CLI invocation.
pub trait TailscaleCommandRunner: Send + Sync {
    /// Run `tailscale <args>` and return stdout.
    fn run(&self, args: &[&str]) -> aiden_remote_host::util::BoxFut<'_, Result<String, String>>;
}

/// `AidenTailscaleConnectionStatus`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectionStatus {
    /// The CLI is installed.
    pub installed: bool,
    /// The tailnet DNS name.
    pub dns_name: Option<String>,
    /// HTTPS certificates are available.
    pub https_available: Option<bool>,
    /// `not_installed`, `not_connected`, `https_unavailable` or `status_unavailable`.
    pub error_code: Option<String>,
    /// The Serve status, when read.
    pub serve_status: Option<TailscaleStatus>,
}

/// `AidenTailscalePendingRouteOutcome`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRouteOutcome {
    /// `connect`, `takeover` or `disconnect`.
    pub operation: String,
    /// The route target this operation writes.
    pub target: String,
    /// The route target it replaced.
    pub previous_target: Option<String>,
    /// The whole-document fingerprint before the mutation.
    pub before_fingerprint: String,
    /// The non-Aiden Serve fingerprint to preserve.
    pub preserved_fingerprint: String,
    /// Whether a listener scaffold may appear or disappear.
    pub normalize_listener_scaffolding: bool,
    /// Creation time.
    pub created_at: i64,
}

/// The durable record of a route mutation whose outcome may be unknown.
pub trait TailscaleOutcomeStore: Send + Sync {
    /// `begin(outcome)`.
    fn begin(&self, outcome: PendingRouteOutcome) -> aiden_remote_host::util::BoxFut<'_, Result<(), String>>;
    /// `snapshot()`.
    fn snapshot(&self) -> aiden_remote_host::util::BoxFut<'_, Result<Option<PendingRouteOutcome>, String>>;
    /// `commit(ownership)`.
    fn commit(&self, ownership: Option<TailscaleOwnership>) -> aiden_remote_host::util::BoxFut<'_, Result<(), String>>;
    /// `clear()`.
    fn clear(&self) -> aiden_remote_host::util::BoxFut<'_, Result<(), String>>;
}

/// `AidenTailscaleTakeoverReview`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakeoverReview {
    /// One-use token.
    pub token: String,
    /// Wall-clock expiry.
    pub expires_at: i64,
}

/// `AidenTailscaleRouteInspection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControllerRouteInspection {
    /// Connection status.
    pub connection_status: ConnectionStatus,
    /// Route assessment.
    pub assessment: RouteAssessment,
}

/// `AidenRemoteTailscaleControllerOptions`.
#[derive(Clone)]
pub struct ControllerOptions {
    /// Wall clock.
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Monotonic clock.
    pub monotonic_now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Health probe.
    pub probe_health: Option<Arc<dyn Fn(String) -> aiden_remote_host::util::BoxFut<'static, bool> + Send + Sync>>,
    /// Takeover token.
    pub random_token: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// Durable outcome store.
    pub outcome_store: Option<Arc<dyn TailscaleOutcomeStore>>,
    /// Status-read failure observer.
    pub on_status_read_failure: Option<StatusReadFailureObserver>,
    /// The UDP port the cross-process route mutex binds (`withAidenTailscaleRouteLock`'s `port`).
    /// Tests isolate each controller on a private kernel port; production uses [`ROUTE_LOCK_PORT`].
    pub route_lock_port: Option<u16>,
}

/// Status-read failure observer `(stage, attempt, retrying, reason)`.
pub type StatusReadFailureObserver = Arc<dyn Fn(&str, usize, bool, &str) + Send + Sync>;
/// Persists the ownership a connect now holds.
pub type PersistOwnershipFn =
    Arc<dyn Fn(TailscaleOwnership) -> aiden_remote_host::util::BoxFut<'static, Result<(), String>> + Send + Sync>;
/// Clears the persisted ownership on disconnect.
pub type ClearOwnershipFn = Arc<dyn Fn() -> aiden_remote_host::util::BoxFut<'static, Result<(), String>> + Send + Sync>;
/// Resolves the Tailscale binary for a platform.
pub type ResolveBinaryFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

impl Default for ControllerOptions {
    fn default() -> Self {
        Self {
            now: Arc::new(|| 0),
            monotonic_now: Arc::new(|| {
                use aiden_core::Clock as _;
                aiden_core::SystemClock::new().now_ms()
            }),
            probe_health: None,
            random_token: None,
            outcome_store: None,
            on_status_read_failure: None,
            route_lock_port: None,
        }
    }
}

struct TakeoverRecord {
    target: String,
    incumbent_target: String,
    serve_fingerprint: String,
    monotonic_expires_at: i64,
}

type SharedRead =
    futures_util::future::Shared<futures_util::future::BoxFuture<'static, Result<ConnectionStatus, String>>>;

/// `AidenRemoteTailscaleController`.
pub struct TailscaleController {
    runner: Option<Arc<dyn TailscaleCommandRunner>>,
    options: ControllerOptions,
    takeover_reviews: Mutex<BTreeMap<String, TakeoverRecord>>,
    connection_status_read: tokio::sync::Mutex<Option<SharedRead>>,
}

impl TailscaleController {
    /// `new AidenRemoteTailscaleController(runner, options)`.
    pub fn new(runner: Option<Arc<dyn TailscaleCommandRunner>>, options: ControllerOptions) -> Arc<Self> {
        Arc::new(Self {
            runner,
            options,
            takeover_reviews: Mutex::new(BTreeMap::new()),
            connection_status_read: tokio::sync::Mutex::new(None),
        })
    }

    fn now(&self) -> i64 {
        (self.options.now)()
    }

    fn monotonic_now(&self) -> i64 {
        (self.options.monotonic_now)()
    }

    fn probe_health(&self, target: String) -> aiden_remote_host::util::BoxFut<'static, bool> {
        match &self.options.probe_health {
            Some(probe) => probe(target),
            None => Box::pin(probe_loopback_health(target)),
        }
    }

    fn route_lock_port(&self) -> u16 {
        self.options.route_lock_port.unwrap_or(ROUTE_LOCK_PORT)
    }

    async fn serve_status(&self) -> Result<TailscaleStatus, String> {
        let Some(runner) = &self.runner else {
            return Err("tailscale_not_installed".to_owned());
        };
        let stdout = runner.run(&["serve", "status", "--json"]).await?;
        parse_serve_status(&stdout)
    }

    async fn node_status(&self) -> Result<NodeStatus, String> {
        let Some(runner) = &self.runner else {
            return Err("tailscale_not_installed".to_owned());
        };
        let stdout = runner.run(&["status", "--json", "--peers=false"]).await?;
        parse_node_status(&stdout)
    }

    fn connection_status(&self, node: &NodeStatus, serve: &TailscaleStatus) -> ConnectionStatus {
        let error_code = if !node.connected || node.dns_name.is_none() {
            Some("not_connected".to_owned())
        } else if !node.https_available {
            Some("https_unavailable".to_owned())
        } else {
            None
        };
        ConnectionStatus {
            installed: true,
            dns_name: node.dns_name.clone(),
            https_available: Some(node.https_available),
            error_code,
            serve_status: Some(serve.clone()),
        }
    }

    async fn read_connection_status_with_retry(&self) -> Result<ConnectionStatus, String> {
        for attempt in 1..=STATUS_READ_ATTEMPTS {
            let mut phase = "node";
            let _ = phase;
            let node = match self.node_status().await {
                Ok(node) => node,
                Err(error) => {
                    self.observe_status_failure(phase, attempt, &error);
                    if attempt < STATUS_READ_ATTEMPTS {
                        tokio::time::sleep(Duration::from_millis(STATUS_READ_RETRY_MS)).await;
                    }
                    continue;
                }
            };
            phase = "serve";
            match self.serve_status().await {
                Ok(serve) => return Ok(self.connection_status(&node, &serve)),
                Err(error) => {
                    self.observe_status_failure(phase, attempt, &error);
                    if attempt < STATUS_READ_ATTEMPTS {
                        tokio::time::sleep(Duration::from_millis(STATUS_READ_RETRY_MS)).await;
                    }
                }
            }
        }
        Err("tailscale_status_unavailable".to_owned())
    }

    fn observe_status_failure(&self, phase: &str, attempt: usize, error: &str) {
        if let Some(observe) = &self.options.on_status_read_failure {
            observe(phase, attempt, attempt == STATUS_READ_ATTEMPTS, status_read_failure_category(error));
        }
    }

    async fn read_connection_status(self: &Arc<Self>) -> Result<ConnectionStatus, String> {
        let mut slot = self.connection_status_read.lock().await;
        if let Some(shared) = slot.as_ref() {
            let shared = shared.clone();
            drop(slot);
            return shared.await;
        }
        let shared = {
            let this = Arc::clone(self);
            async move { this.read_connection_status_with_retry().await }.boxed().shared()
        };
        *slot = Some(shared.clone());
        drop(slot);
        let result = shared.await;
        let mut slot = self.connection_status_read.lock().await;
        *slot = None;
        result
    }

    /// `status()`.
    pub async fn status(self: &Arc<Self>) -> ConnectionStatus {
        if self.runner.is_none() {
            return ConnectionStatus {
                installed: false,
                error_code: Some("not_installed".to_owned()),
                ..Default::default()
            };
        }
        match self.read_connection_status().await {
            Ok(status) => status,
            Err(_) => ConnectionStatus {
                installed: true,
                error_code: Some("status_unavailable".to_owned()),
                ..Default::default()
            },
        }
    }

    /// `inspectRoute(target, ownership)`.
    pub async fn inspect_route(
        self: &Arc<Self>,
        target: &str,
        ownership: Option<&TailscaleOwnership>,
    ) -> ControllerRouteInspection {
        if self.runner.is_none() {
            return ControllerRouteInspection {
                connection_status: ConnectionStatus {
                    installed: false,
                    error_code: Some("not_installed".to_owned()),
                    ..Default::default()
                },
                assessment: RouteAssessment {
                    state: "unavailable".to_owned(),
                    error_code: Some("not_installed".to_owned()),
                },
            };
        }
        match self.read_connection_status().await {
            Ok(connection) => {
                let Some(serve) = connection.serve_status.clone() else {
                    return ControllerRouteInspection {
                        connection_status: connection,
                        assessment: RouteAssessment {
                            state: "unavailable".to_owned(),
                            error_code: Some("status_unavailable".to_owned()),
                        },
                    };
                };
                let assessment = self.assessment(&connection, &serve, target, ownership).await;
                ControllerRouteInspection { connection_status: connection, assessment }
            }
            Err(_) => ControllerRouteInspection {
                connection_status: ConnectionStatus {
                    installed: true,
                    error_code: Some("status_unavailable".to_owned()),
                    ..Default::default()
                },
                assessment: RouteAssessment {
                    state: "unavailable".to_owned(),
                    error_code: Some("status_unavailable".to_owned()),
                },
            },
        }
    }

    /// `assessRoute(target, ownership)`: the combined inspection's route assessment only.
    pub async fn assess_route(
        self: &Arc<Self>,
        target: &str,
        ownership: Option<&TailscaleOwnership>,
    ) -> RouteAssessment {
        self.inspect_route(target, ownership).await.assessment
    }

    async fn assessment(
        self: &Arc<Self>,
        connection: &ConnectionStatus,
        serve: &TailscaleStatus,
        target: &str,
        ownership: Option<&TailscaleOwnership>,
    ) -> RouteAssessment {
        let classification = classify_aiden_tailscale_route(serve, target, ownership);
        match classification {
            Ok(RouteClassification::Owned { .. }) => {
                RouteAssessment { state: "owned".to_owned(), error_code: connection.error_code.clone() }
            }
            Ok(RouteClassification::OtherAiden { target: incumbent }) => {
                let live = self.probe_health(incumbent).await;
                RouteAssessment {
                    state: if live { "other_aiden_live" } else { "other_aiden_stale" }.to_owned(),
                    error_code: None,
                }
            }
            Ok(RouteClassification::Available) => RouteAssessment { state: "available".to_owned(), error_code: None },
            Ok(RouteClassification::UnrelatedConflict) => {
                RouteAssessment { state: "unrelated_conflict".to_owned(), error_code: None }
            }
            Ok(RouteClassification::FunnelConflict) => {
                RouteAssessment { state: "funnel_conflict".to_owned(), error_code: None }
            }
            Err(_) => {
                RouteAssessment { state: "unavailable".to_owned(), error_code: Some("status_unavailable".to_owned()) }
            }
        }
    }

    async fn node_and_serve_status(&self) -> Result<(NodeStatus, TailscaleStatus), String> {
        if self.runner.is_none() {
            return Err("tailscale_not_installed".to_owned());
        }
        let node = self.node_status().await?;
        let serve = self.serve_status().await?;
        if !node.connected || node.dns_name.is_none() {
            return Err("tailscale_not_connected".to_owned());
        }
        if !node.https_available {
            return Err("tailscale_https_unavailable".to_owned());
        }
        Ok((node, serve))
    }

    async fn set_exact_route(&self, target: &str) -> Result<(), String> {
        let Some(runner) = &self.runner else {
            return Err("tailscale_not_installed".to_owned());
        };
        runner.run(&["serve", "--yes", "--bg", "--https=443", "--set-path=/api/aiden/v1", target]).await.map(drop)
    }

    async fn clear_exact_route(&self) -> Result<(), String> {
        let Some(runner) = &self.runner else {
            return Err("tailscale_not_installed".to_owned());
        };
        runner.run(&["serve", "--https=443", "--set-path=/api/aiden/v1", "off"]).await.map(drop)
    }

    async fn serve_status_after_mutation(&self, failure_code: &str) -> Result<TailscaleStatus, String> {
        for attempt in 0..POST_MUTATION_STATUS_ATTEMPTS {
            match self.serve_status().await {
                Ok(status) => return Ok(status),
                Err(_) if attempt + 1 < POST_MUTATION_STATUS_ATTEMPTS => {
                    tokio::time::sleep(Duration::from_millis(POST_MUTATION_STATUS_RETRY_MS)).await;
                }
                Err(_) => break,
            }
        }
        Err(failure_code.to_owned())
    }

    async fn apply_exact_route_mutation(
        &self,
        before: &TailscaleStatus,
        next_target: Option<&str>,
        operation: &str,
    ) -> Result<String, String> {
        let before_snapshot = aiden_tailscale_canonical_route_snapshot(before)?;
        let permits_scaffolding_change = permits_https_listener_scaffolding_change(before, next_target);
        let preserved = if permits_scaffolding_change {
            preserved_serve_fingerprint_for_listener_transition(before)
        } else {
            preserved_serve_fingerprint(before)
        };
        if let Some(store) = &self.options.outcome_store {
            store
                .begin(PendingRouteOutcome {
                    operation: operation.to_owned(),
                    target: next_target
                        .map_or_else(|| before_snapshot.target.clone().unwrap_or_default(), str::to_owned),
                    previous_target: before_snapshot.target.clone(),
                    before_fingerprint: serve_fingerprint(before),
                    preserved_fingerprint: preserved.clone(),
                    normalize_listener_scaffolding: permits_scaffolding_change,
                    created_at: self.now(),
                })
                .await?;
        }
        let mut command_failed = false;
        let mut command_failure_code = None;
        let mutation = match next_target {
            Some(target) => self.set_exact_route(target).await,
            None => self.clear_exact_route().await,
        };
        if let Err(error) = mutation {
            command_failed = true;
            command_failure_code = tailscale_command_error_code(&error);
        }
        let observed = self.serve_status_after_mutation("tailscale_route_outcome_unknown").await?;
        let observed_snapshot = aiden_tailscale_canonical_route_snapshot(&observed)?;
        let observed_fingerprint = serve_fingerprint(&observed);
        let preserved_now = if permits_scaffolding_change {
            preserved_serve_fingerprint_for_listener_transition(&observed)
        } else {
            preserved_serve_fingerprint(&observed)
        };
        if observed_snapshot.funnel
            || observed_snapshot.target.as_deref() != next_target
            || (next_target.is_some() && observed.tcp.get("443").and_then(|listener| listener.https) != Some(true))
            || preserved_now != preserved
        {
            if !observed_snapshot.funnel && observed_snapshot.target.as_deref() == next_target {
                if let Err(_error) = self
                    .conditional_recover_route(&observed_fingerprint, next_target, before_snapshot.target.as_deref())
                    .await
                {
                    return Err("tailscale_route_recovery_failed".to_owned());
                }
                if let Some(store) = &self.options.outcome_store {
                    store.clear().await?;
                }
            } else if observed_fingerprint == serve_fingerprint(before) {
                if let Some(store) = &self.options.outcome_store {
                    store.clear().await?;
                }
                if let Some(code) = command_failure_code {
                    return Err(code.to_owned());
                }
            }
            return Err(if command_failed {
                "tailscale_route_outcome_unknown".to_owned()
            } else {
                "tailscale_route_verification_failed".to_owned()
            });
        }
        Ok(observed_fingerprint)
    }

    async fn conditional_recover_route(
        &self,
        expected_current_fingerprint: &str,
        expected_current_target: Option<&str>,
        previous_target: Option<&str>,
    ) -> Result<(), String> {
        let current = self.serve_status_after_mutation("tailscale_route_recovery_failed").await?;
        let current_snapshot =
            aiden_tailscale_canonical_route_snapshot(&current).map_err(|_| "tailscale_route_recovery_failed")?;
        if serve_fingerprint(&current) != expected_current_fingerprint
            || current_snapshot.funnel
            || current_snapshot.target.as_deref() != expected_current_target
        {
            return Err("tailscale_route_recovery_failed".to_owned());
        }
        let permits = permits_https_listener_scaffolding_change(&current, previous_target);
        let preserved = if permits {
            preserved_serve_fingerprint_for_listener_transition(&current)
        } else {
            preserved_serve_fingerprint(&current)
        };
        match previous_target {
            Some(target) => {
                // Best effort: the status read below decides the outcome.
                self.set_exact_route(target).await.ok();
            }
            None => {
                self.clear_exact_route().await.ok();
            }
        }
        let recovered = self.serve_status_after_mutation("tailscale_route_recovery_failed").await?;
        let recovered_snapshot =
            aiden_tailscale_canonical_route_snapshot(&recovered).map_err(|_| "tailscale_route_recovery_failed")?;
        let recovered_preserved = if permits {
            preserved_serve_fingerprint_for_listener_transition(&recovered)
        } else {
            preserved_serve_fingerprint(&recovered)
        };
        if recovered_snapshot.funnel
            || recovered_snapshot.target.as_deref() != previous_target
            || (previous_target.is_some() && recovered.tcp.get("443").and_then(|listener| listener.https) != Some(true))
            || recovered_preserved != preserved
        {
            return Err("tailscale_route_recovery_failed".to_owned());
        }
        Ok(())
    }

    /// `connect(target, ownership)`: the ownership now held.
    pub async fn connect(
        self: &Arc<Self>,
        target: &str,
        ownership: Option<TailscaleOwnership>,
        persist_ownership: Option<PersistOwnershipFn>,
    ) -> Result<TailscaleOwnership, String> {
        let this = self.clone();
        let target = target.to_owned();
        let lock_port = self.route_lock_port();
        run_locked(lock_port, async move {
            let (_node, serve) = this.node_and_serve_status().await?;
            let plan = plan_aiden_tailscale_connect(&serve, &target, ownership.as_ref(), true)?;
            let mut committed_fingerprint = serve_fingerprint(&serve);
            if plan.action == super::route::RoutePlanAction::Set {
                committed_fingerprint = this.apply_exact_route_mutation(&serve, Some(&target), "connect").await?;
            }
            let Some(next) = plan.ownership else {
                return Err("tailscale_ownership_commit_failed".to_owned());
            };
            if let Some(persist) = persist_ownership
                && persist(next.clone()).await.is_err()
            {
                if committed_fingerprint != serve_fingerprint(&serve) {
                    if this.conditional_recover_route(&committed_fingerprint, Some(&target), None).await.is_err() {
                        return Err("tailscale_route_recovery_failed".to_owned());
                    }
                    if let Some(store) = &this.options.outcome_store {
                        store.clear().await.ok();
                    }
                }
                return Err("tailscale_ownership_commit_failed".to_owned());
            }
            Ok(next)
        })
        .await
    }

    /// `reviewTakeover(target, ownership)`.
    pub async fn review_takeover(
        self: &Arc<Self>,
        target: &str,
        ownership: Option<&TailscaleOwnership>,
    ) -> Result<TakeoverReview, String> {
        let (_node, serve) = self.node_and_serve_status().await?;
        let classification = classify_aiden_tailscale_route(&serve, target, ownership)?;
        let RouteClassification::OtherAiden { target: incumbent } = classification else {
            return Err("tailscale_takeover_unavailable".to_owned());
        };
        if self.probe_health(incumbent.clone()).await {
            return Err("tailscale_route_live".to_owned());
        }
        let now = self.now();
        let monotonic_now = self.monotonic_now();
        let mut reviews = self.takeover_reviews.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        reviews.retain(|_, review| review.monotonic_expires_at > monotonic_now);
        while reviews.len() >= MAX_TAKEOVER_REVIEWS {
            let Some(oldest) = reviews.keys().next().cloned() else { break };
            reviews.remove(&oldest);
        }
        let random_token: Arc<dyn Fn() -> String + Send + Sync> =
            self.options.random_token.clone().unwrap_or_else(|| Arc::new(default_token));
        let mut token = random_token();
        for _ in 0..4 {
            if !reviews.contains_key(&token) {
                break;
            }
            token = random_token();
        }
        if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            return Err("tailscale_takeover_token_failed".to_owned());
        }
        if reviews.contains_key(&token) {
            return Err("tailscale_takeover_token_failed".to_owned());
        }
        let expires_at = now + TAKEOVER_REVIEW_TTL_MS;
        reviews.insert(
            token.clone(),
            TakeoverRecord {
                target: target.to_owned(),
                incumbent_target: incumbent,
                serve_fingerprint: serve_fingerprint(&serve),
                monotonic_expires_at: monotonic_now + TAKEOVER_REVIEW_TTL_MS,
            },
        );
        Ok(TakeoverReview { token, expires_at })
    }

    /// `takeOver(target, token, persistOwnership)`.
    pub async fn take_over(
        self: &Arc<Self>,
        target: &str,
        token: &str,
        persist_ownership: Arc<
            dyn Fn(TailscaleOwnership) -> aiden_remote_host::util::BoxFut<'static, Result<(), String>> + Send + Sync,
        >,
    ) -> Result<TailscaleOwnership, String> {
        let review = self
            .takeover_reviews
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(token)
            .ok_or_else(|| "tailscale_takeover_expired".to_owned())?;
        if review.target != target || review.monotonic_expires_at <= self.monotonic_now() {
            return Err("tailscale_takeover_expired".to_owned());
        }
        let this = self.clone();
        let target = target.to_owned();
        let lock_port = self.route_lock_port();
        run_locked(lock_port, async move {
            let (_node, serve) = this.node_and_serve_status().await?;
            if serve_fingerprint(&serve) != review.serve_fingerprint {
                return Err("tailscale_takeover_changed".to_owned());
            }
            let classification = classify_aiden_tailscale_route(&serve, &target, None)?;
            let RouteClassification::OtherAiden { target: incumbent } = classification else {
                return Err("tailscale_takeover_changed".to_owned());
            };
            if incumbent != review.incumbent_target {
                return Err("tailscale_takeover_changed".to_owned());
            }
            if this.probe_health(incumbent.clone()).await {
                return Err("tailscale_route_live".to_owned());
            }
            let immediate = this.serve_status().await?;
            if serve_fingerprint(&immediate) != review.serve_fingerprint {
                return Err("tailscale_takeover_changed".to_owned());
            }
            let immediate_classification = classify_aiden_tailscale_route(&immediate, &target, None)?;
            let RouteClassification::OtherAiden { target: immediate_incumbent } = immediate_classification else {
                return Err("tailscale_takeover_changed".to_owned());
            };
            if immediate_incumbent != review.incumbent_target {
                return Err("tailscale_takeover_changed".to_owned());
            }
            let next = super::route::aiden_ownership(target.clone());
            let committed = this.apply_exact_route_mutation(&immediate, Some(&target), "takeover").await?;
            if persist_ownership(next.clone()).await.is_err() {
                if this
                    .conditional_recover_route(&committed, Some(&target), Some(&review.incumbent_target))
                    .await
                    .is_err()
                {
                    return Err("tailscale_route_recovery_failed".to_owned());
                }
                if let Some(store) = &this.options.outcome_store {
                    store.clear().await.ok();
                }
                return Err("tailscale_ownership_commit_failed".to_owned());
            }
            Ok(next)
        })
        .await
    }

    /// `disconnect(target, ownership)`.
    pub async fn disconnect(
        self: &Arc<Self>,
        target: &str,
        ownership: Option<TailscaleOwnership>,
        clear_ownership: Option<ClearOwnershipFn>,
    ) -> Result<(), String> {
        let this = self.clone();
        let target = target.to_owned();
        let lock_port = self.route_lock_port();
        run_locked(lock_port, async move {
            if this.runner.is_none() {
                return Err("tailscale_not_installed".to_owned());
            }
            let serve = this.serve_status().await?;
            let plan = plan_aiden_tailscale_disconnect(&serve, &target, ownership.as_ref())?;
            let mut committed = serve_fingerprint(&serve);
            if plan.action == super::route::RoutePlanAction::Clear {
                committed = this.apply_exact_route_mutation(&serve, None, "disconnect").await?;
            }
            if let Some(clear) = clear_ownership
                && clear().await.is_err()
            {
                if plan.action == super::route::RoutePlanAction::Clear
                    && this.conditional_recover_route(&committed, None, Some(&target)).await.is_err()
                {
                    return Err("tailscale_route_recovery_failed".to_owned());
                }
                if let Some(store) = &this.options.outcome_store {
                    store.clear().await.ok();
                }
                return Err("tailscale_ownership_commit_failed".to_owned());
            }
            Ok(())
        })
        .await
    }

    /// `reconcilePendingOutcome()`.
    pub async fn reconcile_pending_outcome(self: &Arc<Self>) -> Result<&'static str, String> {
        let Some(store) = self.options.outcome_store.clone() else {
            return Err("tailscale_reconciliation_unavailable".to_owned());
        };
        let this = self.clone();
        let lock_port = self.route_lock_port();
        run_locked(lock_port, async move {
            let pending = store.snapshot().await?;
            let Some(pending) = pending else {
                return Err("tailscale_reconciliation_unavailable".to_owned());
            };
            let route = reconciliation_route(&this.serve_status().await?)?;
            if route.funnel {
                return Err("tailscale_reconciliation_conflict".to_owned());
            }
            let confirm_unchanged = || {
                let this = this.clone();
                let expected = route.clone();
                async move {
                    let confirmed = reconciliation_route(&this.serve_status().await?)?;
                    if confirmed != expected {
                        return Err("tailscale_reconciliation_conflict".to_owned());
                    }
                    Ok(())
                }
            };
            if pending.operation != "disconnect" && route.target.as_deref() == Some(&pending.target) {
                if !route.https {
                    return Err("tailscale_reconciliation_conflict".to_owned());
                }
                if !this.probe_health(pending.target.clone()).await {
                    return Err("tailscale_reconciliation_unhealthy".to_owned());
                }
                confirm_unchanged().await?;
                store.commit(Some(super::route::aiden_ownership(pending.target.clone()))).await?;
                return Ok("connected");
            }
            confirm_unchanged().await?;
            if pending.operation == "disconnect" && route.target.as_deref() != Some(&pending.target) {
                store.commit(None).await?;
                return Ok("disconnected");
            }
            store.clear().await?;
            Ok("not_applied")
        })
        .await
    }
}

impl crate::access::TailscalePort for Arc<TailscaleController> {
    fn status(&self) -> aiden_remote_host::util::BoxFut<'_, Result<AccessTailscaleStatus, String>> {
        let this = Arc::clone(self);
        Box::pin(async move {
            let status = this.status().await;
            Ok(AccessTailscaleStatus {
                installed: status.installed,
                dns_name: status.dns_name.clone(),
                https_available: status.https_available,
                error_code: status.error_code.clone(),
                serve_targets: status
                    .serve_status
                    .as_ref()
                    .map(super::route::aiden_tailscale_canonical_loopback_targets)
                    .unwrap_or_default(),
                serve_status: status.serve_status.clone(),
            })
        })
    }

    fn inspect_route(
        &self,
        target: String,
        ownership: Option<TailscaleOwnership>,
    ) -> Option<aiden_remote_host::util::BoxFut<'_, Result<RouteInspection, String>>> {
        let this = Arc::clone(self);
        Some(Box::pin(async move {
            let inspected = this.inspect_route(&target, ownership.as_ref()).await;
            Ok(RouteInspection {
                connection_status: AccessTailscaleStatus {
                    installed: inspected.connection_status.installed,
                    dns_name: inspected.connection_status.dns_name.clone(),
                    https_available: inspected.connection_status.https_available,
                    error_code: inspected.connection_status.error_code.clone(),
                    serve_targets: inspected
                        .connection_status
                        .serve_status
                        .as_ref()
                        .map(super::route::aiden_tailscale_canonical_loopback_targets)
                        .unwrap_or_default(),
                    serve_status: inspected.connection_status.serve_status.clone(),
                },
                assessment: inspected.assessment,
            })
        }))
    }

    fn assess_route(
        &self,
        target: String,
        ownership: Option<TailscaleOwnership>,
    ) -> Option<aiden_remote_host::util::BoxFut<'_, Result<RouteAssessment, String>>> {
        let this = Arc::clone(self);
        Some(Box::pin(async move { Ok(this.inspect_route(&target, ownership.as_ref()).await.assessment) }))
    }

    fn connect(
        &self,
        target: String,
        ownership: Option<TailscaleOwnership>,
    ) -> aiden_remote_host::util::BoxFut<'_, Result<TailscaleOwnership, String>> {
        let this = Arc::clone(self);
        Box::pin(async move { this.connect(&target, ownership, None).await })
    }

    fn disconnect(
        &self,
        target: String,
        ownership: TailscaleOwnership,
    ) -> aiden_remote_host::util::BoxFut<'_, Result<(), String>> {
        let this = Arc::clone(self);
        Box::pin(async move { this.disconnect(&target, Some(ownership), None).await })
    }

    fn review_takeover(
        &self,
        target: String,
        ownership: Option<TailscaleOwnership>,
    ) -> Option<aiden_remote_host::util::BoxFut<'_, Result<TailscaleTakeoverReview, String>>> {
        let this = Arc::clone(self);
        Some(Box::pin(async move {
            let review = this.review_takeover(&target, ownership.as_ref()).await?;
            Ok(TailscaleTakeoverReview { token: review.token, expires_at: review.expires_at })
        }))
    }

    fn take_over(
        &self,
        target: String,
        token: String,
        persist: crate::access::PersistOwnership,
    ) -> Option<aiden_remote_host::util::BoxFut<'_, Result<TailscaleOwnership, String>>> {
        let this = Arc::clone(self);
        Some(Box::pin(async move { this.take_over(&target, &token, persist).await }))
    }

    fn reconcile_pending_outcome(&self) -> Option<aiden_remote_host::util::BoxFut<'_, Result<&'static str, String>>> {
        let this = Arc::clone(self);
        Some(Box::pin(async move { this.reconcile_pending_outcome().await }))
    }
}

/// `AidenTailscaleNodeStatus`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NodeStatus {
    /// Connected.
    pub connected: bool,
    /// DNS name.
    pub dns_name: Option<String>,
    /// HTTPS certificates.
    pub https_available: bool,
}

/// `tailscaleBinaryCandidates(platform)`.
pub fn tailscale_binary_candidates(platform: &str) -> Vec<&'static str> {
    match platform {
        "darwin" => vec![
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
            "/usr/local/bin/tailscale",
            "/opt/homebrew/bin/tailscale",
        ],
        "linux" => vec!["/usr/bin/tailscale", "/usr/local/bin/tailscale", "/run/current-system/sw/bin/tailscale"],
        _ => Vec::new(),
    }
}

/// `resolveTailscaleBinary`: fixed, trusted installation locations only.
pub fn resolve_tailscale_binary(platform: &str) -> Option<String> {
    for candidate in tailscale_binary_candidates(platform) {
        if let Ok(metadata) = std::fs::metadata(candidate)
            && metadata.is_file()
            && is_executable(&metadata)
        {
            return Some(candidate.to_owned());
        }
    }
    None
}

#[cfg(unix)]
fn is_executable(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_metadata: &std::fs::Metadata) -> bool {
    true
}

/// One CLI execution: the command, its arguments, and the environment the child receives.
pub type TailscaleCommandExecutor = Arc<
    dyn Fn(
            &str,
            &[String],
            &BTreeMap<String, String>,
        ) -> aiden_remote_host::util::BoxFut<'static, Result<String, String>>
        + Send
        + Sync,
>;

/// The system CLI runner (`createSystemTailscaleCommandRunner`): fixed binary, bounded stdout,
/// CLI mode for Finder-style production launches on macOS.
pub struct SystemTailscaleRunner {
    binary: String,
    force_cli_environment: bool,
    environment: Option<BTreeMap<String, String>>,
    execute: Option<TailscaleCommandExecutor>,
}

impl SystemTailscaleRunner {
    /// A runner for the platform's resolved binary, or `None` when Tailscale is not installed.
    pub fn detect(platform: &str) -> Option<Arc<dyn TailscaleCommandRunner>> {
        let binary = resolve_tailscale_binary(platform)?;
        Some(Arc::new(Self { binary, force_cli_environment: platform == "darwin", environment: None, execute: None }))
    }

    /// A runner over an explicit binary (tests, dev builds).
    pub fn at(binary: impl Into<String>) -> Arc<dyn TailscaleCommandRunner> {
        Arc::new(Self { binary: binary.into(), force_cli_environment: false, environment: None, execute: None })
    }

    /// `createSystemTailscaleCommandRunner({ platform, environment, resolveBinary, execute })`:
    /// the same runner over an injected binary resolver, base environment and executor.
    pub fn with_hooks(
        platform: &str,
        environment: BTreeMap<String, String>,
        resolve_binary: Option<ResolveBinaryFn>,
        execute: Option<TailscaleCommandExecutor>,
    ) -> Option<Arc<dyn TailscaleCommandRunner>> {
        let binary = match resolve_binary {
            Some(resolve) => resolve(platform)?,
            None => resolve_tailscale_binary(platform)?,
        };
        Some(Arc::new(Self {
            binary,
            force_cli_environment: platform == "darwin",
            environment: Some(environment),
            execute,
        }))
    }

    fn child_environment(&self) -> BTreeMap<String, String> {
        let mut environment: BTreeMap<String, String> = match &self.environment {
            Some(environment) => environment.clone(),
            None => aiden_core::EnvSnapshot::capture_all().iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect(),
        };
        if self.force_cli_environment {
            environment.insert("TAILSCALE_BE_CLI".to_owned(), "1".to_owned());
        }
        environment
    }
}

impl TailscaleCommandRunner for SystemTailscaleRunner {
    fn run<'a>(&'a self, args: &[&str]) -> aiden_remote_host::util::BoxFut<'a, Result<String, String>> {
        let binary = self.binary.clone();
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let environment = self.child_environment();
        let execute = self.execute.clone();
        let own_environment = self.environment.is_some();
        let force = self.force_cli_environment;
        Box::pin(async move {
            if let Some(execute) = execute {
                let args_ref = args.clone();
                return match execute(&binary, &args_ref, &environment).await {
                    Ok(stdout) => Ok(stdout),
                    Err(error) => Err(tailscale_command_error_code(&error).map_or(error, str::to_owned)),
                };
            }
            let mut command = tokio::process::Command::new(binary);
            command.args(&args).kill_on_drop(true);
            if own_environment {
                command.env_clear().envs(&environment);
            } else if force {
                command.env("TAILSCALE_BE_CLI", "1");
            }
            let output = tokio::time::timeout(
                Duration::from_secs(15),
                aiden_core::spawn_lock::with_spawn_lock(|| command.output()),
            )
            .await
            .map_err(|_| "ETIMEDOUT".to_owned())?
            .map_err(|error| error.to_string())?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                if stderr.contains("Access denied: serve config denied") && stderr.contains("tailscale set --operator=")
                {
                    return Err("tailscale_permission_denied".to_owned());
                }
                // A process killed by a timeout has no exit code; the controller classifies that
                // shape like Node's `killed: true`.
                if output.status.code().is_none() {
                    return Err("ETIMEDOUT".to_owned());
                }
                return Err(format!("tailscale exited with status {}", output.status));
            }
            if output.stdout.len() > MAX_STATUS_BYTES {
                return Err("tailscale_status_invalid_response".to_owned());
            }
            String::from_utf8(output.stdout).map_err(|_| "tailscale_status_invalid_response".to_owned())
        })
    }
}

fn parse_bounded_json(serialized: &str, label: &str) -> Result<Value, String> {
    if serialized.len() > MAX_STATUS_BYTES {
        return Err("tailscale_status_invalid_response".to_owned());
    }
    let _ = label;
    aiden_json::parse(serialized).map_err(|_| "tailscale_status_invalid_response".to_owned())
}

/// `normalizeDnsName`.
pub fn normalize_dns_name(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    let dns = text.trim().trim_end_matches('.').to_lowercase();
    if dns.is_empty() {
        return None;
    }
    let valid = dns.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        && dns.as_bytes().first().is_some_and(|b| b.is_ascii_alphanumeric())
        && dns.as_bytes().last().is_some_and(|b| b.is_ascii_alphanumeric());
    valid.then_some(dns)
}

fn parse_node_status(serialized: &str) -> Result<NodeStatus, String> {
    let value = parse_bounded_json(serialized, "Tailscale status")?;
    let root = value.as_object().ok_or_else(|| "tailscale_status_invalid_response".to_owned())?;
    let this = root.get("Self").and_then(Value::as_object);
    let connected = root.get("BackendState").and_then(Value::as_str) == Some("Running")
        && this.and_then(|value| value.get("Online")).and_then(Value::as_bool) == Some(true);
    let dns_name = normalize_dns_name(this.and_then(|value| value.get("DNSName")));
    let cert_domains: Vec<String> = root
        .get("CertDomains")
        .and_then(Value::as_array)
        .map(|values| values.iter().filter_map(|value| normalize_dns_name(Some(value))).collect())
        .unwrap_or_default();
    let https_available = dns_name.as_ref().is_some_and(|dns| cert_domains.iter().any(|domain| domain == dns));
    Ok(NodeStatus { connected, dns_name, https_available })
}

fn parse_serve_status(serialized: &str) -> Result<TailscaleStatus, String> {
    let value = parse_bounded_json(serialized, "Tailscale Serve status")?;
    let root = value.as_object().ok_or_else(|| "tailscale_status_invalid_response".to_owned())?;
    let mut status = TailscaleStatus::default();
    if let Some(tcp) = root.get("TCP").and_then(Value::as_object) {
        for (authority, listener) in tcp {
            let https = listener.get("HTTPS").and_then(Value::as_bool);
            status.tcp.insert(authority.clone(), TailscaleTcpListener { https });
        }
    }
    if let Some(web) = root.get("Web").and_then(Value::as_object) {
        for (authority, listener) in web {
            let mut handlers = BTreeMap::new();
            if let Some(list) = listener.get("Handlers").and_then(Value::as_object) {
                for (path, handler) in list {
                    handlers.insert(
                        path.clone(),
                        TailscaleHandler { proxy: handler.get("Proxy").and_then(Value::as_str).map(str::to_owned) },
                    );
                }
            }
            status.web.insert(
                authority.clone(),
                TailscaleWebListener { handlers, funnel: listener.get("Funnel").and_then(Value::as_bool) },
            );
        }
    }
    if let Some(funnel) = root.get("AllowFunnel").and_then(Value::as_object) {
        for (authority, allowed) in funnel {
            status.allow_funnel.insert(authority.clone(), allowed.as_bool() == Some(true));
        }
    }
    Ok(status)
}

fn status_read_failure_category(error: &str) -> &'static str {
    if error == "tailscale_status_invalid_response" {
        "invalid-response"
    } else if error == "ETIMEDOUT" || error.starts_with("killed:") {
        "timed-out"
    } else {
        "command-failed"
    }
}

/// `stableValue`: object keys sorted recursively.
fn stable_value(value: &Value) -> Value {
    match value {
        Value::Object(object) => {
            let mut keys: Vec<&String> = object.keys().collect();
            keys.sort();
            let mut out = Object::new();
            for key in keys {
                out.insert(key.clone(), stable_value(object.get(key).unwrap_or(&Value::Null)));
            }
            Value::Object(out)
        }
        Value::Array(values) => Value::Array(values.iter().map(stable_value).collect()),
        other => other.clone(),
    }
}

fn status_value(status: &TailscaleStatus) -> Value {
    let mut root = Object::new();
    let mut tcp = Object::new();
    for (authority, listener) in &status.tcp {
        let mut entry = Object::new();
        if let Some(https) = listener.https {
            entry.insert("HTTPS", https.into());
        }
        tcp.insert(authority.as_str(), Value::Object(entry));
    }
    if !tcp.is_empty() {
        root.insert("TCP", Value::Object(tcp));
    }
    let mut web = Object::new();
    for (authority, listener) in &status.web {
        let mut entry = Object::new();
        if !listener.handlers.is_empty() {
            let mut handlers = Object::new();
            for (path, handler) in &listener.handlers {
                let mut item = Object::new();
                if let Some(proxy) = &handler.proxy {
                    item.insert("Proxy", proxy.as_str().into());
                }
                handlers.insert(path.as_str(), Value::Object(item));
            }
            entry.insert("Handlers", Value::Object(handlers));
        }
        if let Some(funnel) = listener.funnel {
            entry.insert("Funnel", funnel.into());
        }
        web.insert(authority.as_str(), Value::Object(entry));
    }
    if !web.is_empty() {
        root.insert("Web", Value::Object(web));
    }
    let mut allow = Object::new();
    for (authority, allowed) in &status.allow_funnel {
        allow.insert(authority.as_str(), (*allowed).into());
    }
    if !allow.is_empty() {
        root.insert("AllowFunnel", Value::Object(allow));
    }
    Value::Object(root)
}

/// `serveFingerprint`.
pub fn serve_fingerprint(status: &TailscaleStatus) -> String {
    let text = aiden_json::to_string(&stable_value(&status_value(status)));
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn preserved_serve_fingerprint(status: &TailscaleStatus) -> String {
    aiden_tailscale_canonical_route_snapshot(status)
        .map(|snapshot| serve_fingerprint(&snapshot.preserved_status))
        .unwrap_or_default()
}

fn preserved_serve_fingerprint_for_listener_transition(status: &TailscaleStatus) -> String {
    let Ok(snapshot) = aiden_tailscale_canonical_route_snapshot(status) else {
        return String::new();
    };
    let mut preserved = snapshot.preserved_status;
    let tcp443 = preserved.tcp.get("443").cloned();
    if preserved.web.is_empty()
        && tcp443.as_ref().is_some_and(|listener| listener.https == Some(true))
        && tcp443.as_ref().is_some_and(|listener| listener == &TailscaleTcpListener { https: Some(true) })
        && preserved.tcp.len() == 1
    {
        preserved.tcp.clear();
    }
    serve_fingerprint(&preserved)
}

fn permits_https_listener_scaffolding_change(before: &TailscaleStatus, next_target: Option<&str>) -> bool {
    let Ok(snapshot) = aiden_tailscale_canonical_route_snapshot(before) else {
        return false;
    };
    match next_target {
        Some(_) => {
            snapshot.target.is_none()
                && !before.tcp.contains_key("443")
                && snapshot.preserved_status.tcp.is_empty()
                && snapshot.preserved_status.web.is_empty()
                && snapshot.preserved_status.allow_funnel.is_empty()
        }
        None => {
            snapshot.target.is_some()
                && preserved_serve_fingerprint_for_listener_transition(before)
                    == serve_fingerprint(&TailscaleStatus::default())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ReconciliationRoute {
    target: Option<String>,
    funnel: bool,
    https: bool,
}

fn reconciliation_route(status: &TailscaleStatus) -> Result<ReconciliationRoute, String> {
    let snapshot =
        aiden_tailscale_canonical_route_snapshot(status).map_err(|_| "tailscale_reconciliation_conflict".to_owned())?;
    Ok(ReconciliationRoute {
        target: snapshot.target,
        funnel: snapshot.funnel,
        https: status.tcp.get("443").and_then(|listener| listener.https) == Some(true),
    })
}

fn default_token() -> String {
    let random = aiden_remote_crypto::OsRandom;
    aiden_remote_crypto::encode_base64url(&random.bytes(24).unwrap_or_else(|_| vec![0; 24]))
}

async fn run_locked<T>(port: u16, future: impl std::future::Future<Output = Result<T, String>>) -> Result<T, String> {
    let _guard = acquire_route_lock_at(port, ROUTE_LOCK_ATTEMPTS, ROUTE_LOCK_RETRY_MS).await?;
    future.await
}

async fn acquire_route_lock_at(port: u16, attempts: usize, retry_ms: u64) -> Result<tokio::net::UdpSocket, String> {
    for attempt in 0..attempts {
        // A program that inherited this socket would keep the lock for as long as it runs.
        let bound = aiden_core::spawn_lock::with_spawn_lock(|| std::net::UdpSocket::bind(("127.0.0.1", port)));
        let bound = bound.and_then(|socket| {
            socket.set_nonblocking(true)?;
            tokio::net::UdpSocket::from_std(socket)
        });
        match bound {
            Ok(socket) => return Ok(socket),
            Err(error) => {
                if attempt + 1 < attempts {
                    let _ = error;
                    tokio::time::sleep(Duration::from_millis(retry_ms)).await;
                }
            }
        }
    }
    Err("tailscale_route_busy".to_owned())
}

/// `withAidenTailscaleRouteLock(action, options)`: one cross-process UDP mutex on a loopback
/// port, released when `action` returns. A failed bind closes its socket immediately (RAII), and
/// the UDP namespace cannot collide with Aiden's retained TCP listener ports.
pub async fn with_route_lock<T, F>(port: u16, attempts: usize, retry_ms: u64, action: F) -> Result<T, String>
where
    F: std::future::Future<Output = Result<T, String>>,
{
    let _guard = acquire_route_lock_at(port, attempts, retry_ms).await?;
    action.await
}

/// `tailscaleCommandErrorCode`: the one actionable CLI failure the host exposes by code.
pub fn tailscale_command_error_code(message: &str) -> Option<&'static str> {
    if message == "tailscale_permission_denied"
        || (message.contains("Access denied: serve config denied") && message.contains("tailscale set --operator="))
    {
        return Some("tailscale_permission_denied");
    }
    None
}

/// `probeLoopbackHealth`: GET `/health` within 800 ms, accept exactly `{ok:true,protocolVersion:1}`.
pub async fn probe_loopback_health(target: String) -> bool {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let Ok(endpoint) = aiden_tailscale_health_endpoint(&target) else {
        return false;
    };
    let Ok(url) = endpoint.strip_prefix("http://").ok_or(()).and_then(|rest| {
        let (authority, path) = rest.split_once('/').ok_or(())?;
        let (host, port) = authority.rsplit_once(':').ok_or(())?;
        Ok((host.to_owned(), port.parse::<u16>().map_err(|_| ())?, format!("/{path}")))
    }) else {
        return false;
    };
    let request =
        format!("GET {} HTTP/1.1\r\nhost: {}\r\naccept: application/json\r\nconnection: close\r\n\r\n", url.2, url.0);
    let probe = async move {
        let mut stream = tokio::net::TcpStream::connect((url.0.trim_matches(['[', ']']), url.1)).await.ok()?;
        stream.write_all(request.as_bytes()).await.ok()?;
        let mut body = Vec::new();
        let mut buffer = [0_u8; 4_096];
        loop {
            let read = stream.read(&mut buffer).await.ok()?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&buffer[..read]);
            if body.len() > MAX_STATUS_BYTES {
                return None;
            }
        }
        let text = String::from_utf8(body).ok()?;
        let (head, payload) = text.split_once("\r\n\r\n")?;
        if !head.starts_with("HTTP/1.1 200") {
            return None;
        }
        let value = aiden_json::parse(payload).ok()?;
        let object = value.as_object()?;
        (object.len() == 2
            && object.get("ok").and_then(Value::as_bool) == Some(true)
            && object.get("protocolVersion").and_then(Value::as_f64) == Some(1.0))
        .then_some(())
    };
    matches!(tokio::time::timeout(Duration::from_millis(HEALTH_TIMEOUT_MS), probe).await, Ok(Some(())))
}
