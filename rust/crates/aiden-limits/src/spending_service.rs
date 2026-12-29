//! Port of `main/services/spending-service.ts`: the app's one spending ledger, saved to
//! `spending.json` and mirrored to the windows and phones. Every mutation is durable before it
//! returns; operations are serialized.

use std::sync::{Arc, Mutex, MutexGuard};

use aiden_core::Clock;
use aiden_generation_core::contracts::{SpendingState, SpendingStatusView, UsageOwner};
use aiden_json::Value;

use crate::dispatch_ledger::{
    DispatchErrorCode, DispatchState, RECEIPTS_LIMIT, SpendingDispatchError, SpendingDispatchInput,
    SpendingDispatchReceipt, SpendingUnknownAcknowledgement, assert_spending_capacity,
    inspect_spending_unknown_acknowledgement, is_dispatch_id, normalize_spending_dispatch, normalize_spending_owner,
    parse_durable_spending_document, pending_spending_dispatch, same_spending_dispatch,
};
use crate::js_record::JsRecord;
use crate::spending::{SpendingLimitsSettings, parse_spending_limits_settings};
use crate::spending_core::{
    BotMonthSpends, ScopeKind, SpendingBlock, SpendingDocument, SpendingLedger, SpendingOwner, SpendingOwnerScope,
    empty_spending_document, spending_block_message, spending_month,
};
use crate::zone::LocalZone;

/// `SPENDING_FILE`.
pub const SPENDING_FILE: &str = "spending.json";
/// `SPENDING_UNKNOWN_RESUME_MESSAGE`.
pub const SPENDING_UNKNOWN_RESUME_MESSAGE: &str = "The prior provider request may have incurred charges, but its cost is unknown. Resume acknowledges that uncertainty and may incur charges again.";

/// `SpendingPersistence`. `load` returns `None` for "no document" (`undefined`).
pub trait SpendingPersistence: Send + Sync {
    /// Load the saved document.
    fn load(&self) -> Result<Option<Value>, String>;
    /// Fresh disk reconciliation after an ambiguous publication failure; defaults to `load`.
    fn reload(&self) -> Result<Option<Value>, String> {
        self.load()
    }
    /// Save the whole document.
    fn save(&self, document: &SpendingDocument) -> Result<(), String>;
}

/// `SpendingChangedEvent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpendingChangedEvent {
    /// `"chat"` or `"bot"`.
    pub owner_kind: String,
    /// The id, or `"*"` after a settings change.
    pub owner_id: String,
}

/// Settings → Context & Limits read at every check; `None` is no setting.
pub type SettingsSource = Arc<dyn Fn() -> Result<Option<Value>, String> + Send + Sync>;
/// Change broadcaster; an `Err` is reported to `on_error` and never fails the operation.
pub type Broadcast = Arc<dyn Fn(&SpendingChangedEvent) -> Result<(), String> + Send + Sync>;

/// Whether the answers of the provider with this id cost money ([`spend_counts`]), asked at each answer.
pub type ProviderCounts = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Reports a failure (never amounts or ids).
pub type ErrorReporter = Arc<dyn Fn(&str) + Send + Sync>;

/// `SpendingServiceDependencies`.
#[derive(Clone)]
pub struct SpendingServiceDependencies {
    /// Persistence.
    pub persistence: Arc<dyn SpendingPersistence>,
    /// Settings.
    pub settings: SettingsSource,
    /// Broadcast.
    pub broadcast: Broadcast,
    /// The clock.
    pub clock: Arc<dyn Clock>,
    /// Local time for Bot months.
    pub zone: Arc<dyn LocalZone>,
    /// Error reporter (never receives amounts or ids).
    pub on_error: Option<ErrorReporter>,
}

/// `beforeDispatch`'s outcome.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DispatchAdmission {
    /// Send it.
    Admitted,
    /// Already recorded; do not send.
    Recorded {
        /// The saved charge.
        cost_usd: f64,
    },
}

struct Inner {
    ledger: SpendingLedger,
    loaded: Option<Result<(), SpendingDispatchError>>,
    reconcile: bool,
}

/// `SpendingService`.
pub struct SpendingService {
    deps: SpendingServiceDependencies,
    inner: Mutex<Inner>,
    provider_counts: Mutex<Option<ProviderCounts>>,
}

impl std::fmt::Debug for SpendingService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpendingService").finish_non_exhaustive()
    }
}

fn other(message: String) -> SpendingDispatchError {
    SpendingDispatchError::new(DispatchErrorCode::Error, message)
}

/// `responseCostUsd`: one response's cost as Pi priced it.
pub fn response_cost_usd(total: Option<f64>) -> f64 {
    match total {
        Some(t) if t.is_finite() && t > 0.0 => t,
        _ => 0.0,
    }
}

/// `spendCounts`: a key, not a sign-in, and not a model on this Mac. An unreadable sign-in
/// state counts, so a limit is never dodged by an error.
pub fn spend_counts(local: bool, auth_type: impl FnOnce() -> Result<Option<String>, String>) -> bool {
    if local {
        return false;
    }
    match auth_type() {
        Ok(kind) => kind.as_deref() != Some("oauth"),
        Err(_) => true,
    }
}

impl SpendingService {
    /// A service over `deps`; nothing is read until the first call.
    pub fn new(deps: SpendingServiceDependencies) -> Self {
        let ledger = SpendingLedger::new(empty_spending_document(), deps.zone.clone());
        Self {
            deps,
            inner: Mutex::new(Inner { ledger, loaded: None, reconcile: false }),
            provider_counts: Mutex::new(None),
        }
    }

    /// Says how the configured providers are paid for. Until then every answer counts.
    pub fn set_provider_counts(&self, counts: ProviderCounts) {
        *self.provider_counts.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(counts);
    }

    /// `spendCounts(runtime)`: whether the answers of `provider_id` count toward a limit now.
    pub fn provider_counts(&self, provider_id: &str) -> bool {
        let counts = self.provider_counts.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        counts.is_none_or(|counts| counts(provider_id))
    }

    fn now(&self) -> f64 {
        self.deps.clock.now_ms() as f64
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn report(&self, message: &str) {
        if let Some(on_error) = &self.deps.on_error {
            on_error(message);
        }
    }

    fn ready_locked(&self, inner: &mut Inner) -> Result<(), SpendingDispatchError> {
        if inner.loaded.is_none() {
            let loaded = self
                .deps
                .persistence
                .load()
                .map_err(other)
                .and_then(|value| parse_durable_spending_document(value.as_ref()))
                .map(|document| inner.ledger.load(document));
            inner.loaded = Some(loaded);
        }
        inner.loaded.clone().unwrap_or(Ok(()))
    }

    /// `ready()`: unreadable money is never silently replaced by a zero balance.
    pub fn ready(&self) -> Result<(), SpendingDispatchError> {
        let mut inner = self.lock();
        self.ready_locked(&mut inner)
    }

    fn serial<T>(
        &self,
        operation: impl FnOnce(&mut Inner) -> Result<T, SpendingDispatchError>,
    ) -> Result<T, SpendingDispatchError> {
        let mut inner = self.lock();
        self.ready_locked(&mut inner)?;
        if inner.reconcile {
            let value = self.deps.persistence.reload().map_err(other)?;
            let document = parse_durable_spending_document(value.as_ref())?;
            inner.ledger.load(document);
            inner.reconcile = false;
        }
        operation(&mut inner)
    }

    fn publish(&self, inner: &mut Inner, next: SpendingDocument) -> Result<(), SpendingDispatchError> {
        assert_spending_capacity(&next)?;
        parse_durable_spending_document(Some(&next.to_value()))?;
        match self.deps.persistence.save(&next) {
            Ok(()) => {
                inner.ledger.load(next);
                Ok(())
            }
            Err(message) => {
                // A failed directory fsync may follow a committed rename: reconcile from disk.
                inner.reconcile = true;
                self.report(&message);
                Err(SpendingDispatchError::new(
                    DispatchErrorCode::Storage,
                    "Spending could not be saved. The request outcome must be reconciled before sending more requests.",
                ))
            }
        }
    }

    /// `settings()`.
    pub fn settings(&self) -> Result<SpendingLimitsSettings, SpendingDispatchError> {
        let Some(value) = (self.deps.settings)().map_err(other)? else { return Ok(SpendingLimitsSettings::default()) };
        parse_spending_limits_settings(&value).ok_or_else(|| {
            SpendingDispatchError::new(DispatchErrorCode::Storage, "Spending limits could not be read safely.")
        })
    }

    /// `block(owner)`.
    pub fn block(&self, owner: &SpendingOwner) -> Result<Option<SpendingBlock>, SpendingDispatchError> {
        self.serial(|inner| {
            let parsed = normalize_spending_owner(owner)?;
            if pending_spending_dispatch(inner.ledger.document(), &parsed).is_some() {
                return Err(SpendingDispatchError::new(DispatchErrorCode::Uncertain, SPENDING_UNKNOWN_RESUME_MESSAGE));
            }
            Ok(inner.ledger.block(&parsed, &self.settings()?, self.now()))
        })
    }

    /// `refusal(owner, botName)`.
    pub fn refusal(
        &self,
        owner: &SpendingOwner,
        bot_name: Option<&str>,
    ) -> Result<Option<String>, SpendingDispatchError> {
        Ok(self.block(owner)?.map(|b| spending_block_message(&b, bot_name)))
    }

    /// `pendingDispatch(owner)`: private execution recovery lookup.
    pub fn pending_dispatch(
        &self,
        owner: &SpendingOwner,
    ) -> Result<Option<SpendingDispatchInput>, SpendingDispatchError> {
        self.serial(|inner| {
            let owner = normalize_spending_owner(owner)?;
            pending_spending_dispatch(inner.ledger.document(), &owner)
                .map(|r| normalize_spending_dispatch(&r.input))
                .transpose()
        })
    }

    /// `dispatchReceipt(id)`: an exact copy.
    pub fn dispatch_receipt(
        &self,
        dispatch_id: &str,
    ) -> Result<Option<SpendingDispatchReceipt>, SpendingDispatchError> {
        if !is_dispatch_id(dispatch_id) {
            return Err(SpendingDispatchError::new(DispatchErrorCode::Invalid, "Invalid provider receipt identity."));
        }
        self.serial(|inner| Ok(inner.ledger.document().dispatches.as_ref().and_then(|d| d.get(dispatch_id)).cloned()))
    }

    /// `acknowledgeUncertain(token)`: person-only; keeps the unknown cost and the consumed id.
    pub fn acknowledge_uncertain(&self, token: &SpendingUnknownAcknowledgement) -> Result<(), SpendingDispatchError> {
        let (dispatch_id, owner) = inspect_spending_unknown_acknowledgement(token)?;
        self.serial(|inner| {
            let mut document = inner.ledger.snapshot();
            let Some(prior) = document.dispatches.as_mut().and_then(|d| d.get_mut(&dispatch_id)) else {
                return Err(conflict_owner());
            };
            if prior.input.owner != owner {
                return Err(conflict_owner());
            }
            if prior.state != DispatchState::Pending {
                return Ok(());
            }
            prior.state = DispatchState::AcknowledgedUnknown;
            prior.acknowledged_at = Some(self.now());
            let changed = prior.input.owner.clone();
            self.publish(inner, document)?;
            self.changed(&changed);
            Ok(())
        })
    }

    /// `beforeDispatch(input)`: durable intent and current overlapping budget gates precede
    /// provider I/O.
    pub fn before_dispatch(&self, value: &SpendingDispatchInput) -> Result<DispatchAdmission, SpendingDispatchError> {
        let input = normalize_spending_dispatch(value)?;
        self.serial(|inner| {
            let mut document = inner.ledger.snapshot();
            if let Some(prior) = document.dispatches.as_ref().and_then(|d| d.get(&input.dispatch_id)) {
                if !same_spending_dispatch(prior, &input) {
                    return Err(SpendingDispatchError::new(
                        DispatchErrorCode::Conflict,
                        "This provider dispatch identity belongs to different work.",
                    ));
                }
                if prior.state == DispatchState::Recorded {
                    return Ok(DispatchAdmission::Recorded { cost_usd: prior.cost_usd.unwrap_or(0.0) });
                }
                return Err(SpendingDispatchError::new(
                    DispatchErrorCode::Uncertain,
                    if prior.state == DispatchState::AcknowledgedUnknown {
                        "This acknowledged request remains consumed and its cost is unknown. Only a new, person-authorized attempt may be sent."
                    } else {
                        SPENDING_UNKNOWN_RESUME_MESSAGE
                    },
                ));
            }
            if pending_spending_dispatch(&document, &input.owner).is_some() {
                return Err(SpendingDispatchError::new(DispatchErrorCode::Uncertain, SPENDING_UNKNOWN_RESUME_MESSAGE));
            }
            let settings = self.settings()?;
            if let Some(block) = inner.ledger.block(&input.owner, &settings, self.now()) {
                return Err(SpendingDispatchError::new(DispatchErrorCode::Limit, spending_block_message(&block, None)));
            }
            if document.dispatches.as_ref().is_some_and(|d| d.len() >= RECEIPTS_LIMIT) {
                return Err(SpendingDispatchError::new(
                    DispatchErrorCode::Capacity,
                    "The saved spending journal is full. Preserve it and contact support before sending more requests.",
                ));
            }
            document.version = 2;
            let started_at = self.now();
            let period = spending_month(self.deps.zone.as_ref(), started_at, settings.month_start_day).key;
            let mut billing_periods = JsRecord::new();
            for scope in input.owner.all_scopes().into_iter().filter(|s| s.kind == ScopeKind::Bot) {
                billing_periods.insert(scope.id.clone(), period.clone());
            }
            document.dispatches.get_or_insert_with(JsRecord::new).insert(
                input.dispatch_id.clone(),
                SpendingDispatchReceipt {
                    input: input.clone(),
                    started_at,
                    month_start_day: settings.month_start_day.unwrap_or(1),
                    billing_periods: Some(billing_periods),
                    state: DispatchState::Pending,
                    cost_usd: None,
                    finished_at: None,
                    acknowledged_at: None,
                    acknowledged_before_cost: false,
                },
            );
            self.publish(inner, document)?;
            Ok(DispatchAdmission::Admitted)
        })
    }

    /// `afterDispatch(input, message)`: the response checkpoint must be durable first; safe to
    /// replay. `cost_total` is `message?.usage?.cost?.total`.
    pub fn after_dispatch(
        &self,
        value: &SpendingDispatchInput,
        cost_total: Option<f64>,
    ) -> Result<(), SpendingDispatchError> {
        let input = normalize_spending_dispatch(value)?;
        let amount = if input.counts { cost_total } else { Some(0.0) };
        let Some(amount) = amount.filter(|a| a.is_finite() && *a >= 0.0 && *a <= 1e9) else {
            return Err(SpendingDispatchError::new(DispatchErrorCode::Uncertain, SPENDING_UNKNOWN_RESUME_MESSAGE));
        };
        self.serial(|inner| {
            let mut document = inner.ledger.snapshot();
            let prior = document.dispatches.as_ref().and_then(|d| d.get(&input.dispatch_id)).cloned();
            let Some(prior) = prior.filter(|p| same_spending_dispatch(p, &input)) else {
                return Err(SpendingDispatchError::new(
                    DispatchErrorCode::Conflict,
                    "The provider result has no matching saved dispatch.",
                ));
            };
            if prior.state == DispatchState::Recorded {
                if prior.cost_usd != Some(amount) {
                    return Err(SpendingDispatchError::new(
                        DispatchErrorCode::Conflict,
                        "This provider result disagrees with its saved charge.",
                    ));
                }
                return Ok(());
            }
            if amount > 0.0
                && input.owner.all_scopes().iter().any(|s| s.kind == ScopeKind::Bot)
                && prior.billing_periods.is_none()
            {
                return Err(SpendingDispatchError::new(
                    DispatchErrorCode::Uncertain,
                    "The prior provider request has no saved billing period. Its charge cannot be assigned reliably. Resume acknowledges that uncertainty and may incur charges again.",
                ));
            }
            let settings = SpendingLimitsSettings { month_start_day: Some(prior.month_start_day), ..self.settings()? };
            let receipt = SpendingDispatchReceipt {
                state: DispatchState::Recorded,
                cost_usd: Some(amount),
                finished_at: Some(self.now()),
                acknowledged_before_cost: prior.acknowledged_at.is_some(),
                ..prior.clone()
            };
            if let Some(d) = document.dispatches.as_mut() {
                d.insert(input.dispatch_id.clone(), receipt);
            }
            let mut ledger = SpendingLedger::new(document, self.deps.zone.clone());
            ledger.record(&input.owner, amount, &settings, prior.started_at, prior.billing_periods.as_ref());
            self.publish(inner, ledger.snapshot())?;
            self.changed(&input.owner);
            Ok(())
        })
    }

    /// `record(owner, usd)`: legacy callers without a replay identity.
    pub fn record(&self, owner: &SpendingOwner, usd: f64) -> Result<(), SpendingDispatchError> {
        self.serial(|inner| {
            let parsed = normalize_spending_owner(owner)?;
            let mut document = inner.ledger.snapshot();
            document.version = 2;
            document.dispatches.get_or_insert_with(JsRecord::new);
            let mut next = SpendingLedger::new(document, self.deps.zone.clone());
            if !next.record(&parsed, usd, &self.settings()?, self.now(), None) {
                return Ok(());
            }
            self.publish(inner, next.snapshot())?;
            self.changed(&parsed);
            Ok(())
        })
    }

    /// Records one answer of `provider_id` as `owner`'s spending, when its answers cost money:
    /// `responseCostUsd(message)`, then `spendCounts(runtime)`, then `record(owner, usd)`.
    pub fn record_answer(
        &self,
        owner: &SpendingOwner,
        provider_id: &str,
        cost_total: f64,
    ) -> Result<(), SpendingDispatchError> {
        let cost = response_cost_usd(Some(cost_total));
        if cost <= 0.0 || !self.provider_counts(provider_id) {
            return Ok(());
        }
        self.record(owner, cost)
    }

    /// `status(kind, id)`.
    pub fn status(&self, kind: ScopeKind, id: &str) -> Result<Option<SpendingStatusView>, SpendingDispatchError> {
        self.serial(|inner| Ok(inner.ledger.status(kind, id, &self.settings()?, self.now())))
    }

    /// `botMonthSpends()`.
    pub fn bot_month_spends(&self) -> Result<BotMonthSpends, SpendingDispatchError> {
        self.serial(|inner| Ok(inner.ledger.bot_month_spends(&self.settings()?, self.now())))
    }

    /// `allowMore(kind, id)`.
    pub fn allow_more(&self, kind: ScopeKind, id: &str) -> Result<Option<SpendingStatusView>, SpendingDispatchError> {
        Ok(self.allow_more_if(kind, id, |_| true)?.0)
    }

    /// `allowMoreIf(kind, id, current)`: `(view, accepted)`.
    pub fn allow_more_if(
        &self,
        kind: ScopeKind,
        id: &str,
        current: impl FnOnce(&SpendingStatusView) -> bool,
    ) -> Result<(Option<SpendingStatusView>, bool), SpendingDispatchError> {
        self.serial(|inner| {
            let settings = self.settings()?;
            let now = self.now();
            let Some(before) = inner.ledger.status(kind, id, &settings, now) else { return Ok((None, true)) };
            if !current(&before) {
                return Ok((Some(before), false));
            }
            let mut next = SpendingLedger::new(inner.ledger.snapshot(), self.deps.zone.clone());
            let after = next.allow_more(kind, id, &settings, now);
            if after.as_ref().is_some_and(|a| a.extra_usd != before.extra_usd) {
                self.publish(inner, next.snapshot())?;
                self.changed(&scope_owner(kind, id));
            }
            Ok((after, true))
        })
    }

    /// `ownBotLimit(botId)`.
    pub fn own_bot_limit(&self, bot_id: &str) -> Result<Option<Option<f64>>, SpendingDispatchError> {
        self.serial(|inner| Ok(inner.ledger.own_bot_limit(bot_id)))
    }

    /// `setBotLimit(botId, limit)`.
    pub fn set_bot_limit(
        &self,
        bot_id: &str,
        limit: Option<Option<f64>>,
    ) -> Result<Option<SpendingStatusView>, SpendingDispatchError> {
        self.serial(|inner| {
            let mut next = SpendingLedger::new(inner.ledger.snapshot(), self.deps.zone.clone());
            next.set_bot_limit(bot_id, limit);
            let settings = self.settings()?;
            self.publish(inner, next.snapshot())?;
            self.changed(&SpendingOwner::bot(bot_id));
            Ok(next.status(ScopeKind::Bot, bot_id, &settings, self.now()))
        })
    }

    /// `forgetChat(id)`.
    pub fn forget_chat(&self, id: &str) -> Result<(), SpendingDispatchError> {
        self.serial(|inner| {
            let mut next = SpendingLedger::new(inner.ledger.snapshot(), self.deps.zone.clone());
            if next.forget_chat(id) {
                self.publish(inner, next.snapshot())?;
            }
            Ok(())
        })
    }

    /// `forgetBot(id)`.
    pub fn forget_bot(&self, id: &str) -> Result<(), SpendingDispatchError> {
        self.serial(|inner| {
            let mut next = SpendingLedger::new(inner.ledger.snapshot(), self.deps.zone.clone());
            if next.forget_bot(id) {
                self.publish(inner, next.snapshot())?;
            }
            Ok(())
        })
    }

    /// `settingsChanged()`.
    pub fn settings_changed(&self) {
        self.changed(&SpendingOwner::chat("*").with_budget_scopes(vec![SpendingOwnerScope {
            kind: ScopeKind::Bot,
            id: "*".into(),
            run: None,
        }]));
    }

    /// `flush()`: every mutation is already durable; this drains in-flight work.
    pub fn flush(&self) {
        drop(self.lock());
    }

    fn changed(&self, owner: &SpendingOwner) {
        let mut seen = std::collections::HashSet::new();
        for scope in owner.all_scopes() {
            if !seen.insert((scope.kind, scope.id.clone())) {
                continue;
            }
            let event = SpendingChangedEvent { owner_kind: scope.kind.as_str().into(), owner_id: scope.id.clone() };
            if let Err(message) = (self.deps.broadcast)(&event) {
                self.report(&message);
            }
        }
    }
}

fn conflict_owner() -> SpendingDispatchError {
    SpendingDispatchError::new(
        DispatchErrorCode::Conflict,
        "This uncertain request belongs to different work or root budgets.",
    )
}

fn scope_owner(kind: ScopeKind, id: &str) -> SpendingOwner {
    match kind {
        ScopeKind::Chat => SpendingOwner::chat(id),
        ScopeKind::Bot => SpendingOwner::bot(id),
    }
}

/// Status of an owner as a port view: the state of a [`UsageOwner`].
pub fn scope_of(owner: &UsageOwner) -> (ScopeKind, &str) {
    match owner {
        UsageOwner::Chat(id) => (ScopeKind::Chat, id),
        UsageOwner::Bot(id) => (ScopeKind::Bot, id),
    }
}

/// Whether a view refuses the next request.
pub fn is_reached(view: &SpendingStatusView) -> bool {
    view.state == SpendingState::Reached
}
