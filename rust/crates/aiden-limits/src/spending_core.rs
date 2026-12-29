//! Port of `main/services/spending-core.ts`: what each chat, Bot and routine run has spent, and
//! whether it may send another request. Pure: the clock, the zone, the settings and the saved
//! document come in.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use aiden_generation_core::contracts::{SpendingStatusView, UsageOwner};
use aiden_json::{Object, Value};
use regex::Regex;

use crate::dispatch_ledger::SpendingDispatchReceipt;
use crate::js_record::JsRecord;
use crate::spending::{
    DEFAULT_SPENDING_MONTH_START_DAY, SPENDING_MONTH_START_DAY_MAX, SpendingLimitsSettings, format_usd,
    parse_spending_limit_usd, spending_state,
};
use crate::zone::{LocalZone, local_midnight, local_parts};

/// Routine runs remembered at once in a version 1 document.
pub const RUNS_KEPT: usize = 500;
/// Owners kept per table.
pub const MAX_OWNERS: usize = 20_000;

/// `"chat"` or `"bot"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScopeKind {
    /// A chat.
    Chat,
    /// A Bot.
    Bot,
}

impl ScopeKind {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Bot => "bot",
        }
    }
}

/// `SpendingOwnerScope`: a chat, or a Bot with the routine run a request belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SpendingOwnerScope {
    /// Kind.
    pub kind: ScopeKind,
    /// Chat or Bot id.
    pub id: String,
    /// A Bot's routine run.
    pub run: Option<String>,
}

impl SpendingOwnerScope {
    /// `{ kind, id, run? }`.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("kind", Value::from(self.kind.as_str()));
        o.insert("id", Value::from(self.id.as_str()));
        if let Some(run) = &self.run {
            o.insert("run", Value::from(run.as_str()));
        }
        Value::Object(o)
    }

    fn key(&self) -> String {
        format!("{}:{}", self.kind.as_str(), self.id)
    }
}

/// `SpendingOwner`: a scope plus private, host-authored overlapping budgets.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SpendingOwner {
    /// The primary scope.
    pub scope: SpendingOwnerScope,
    /// Overlapping root budgets.
    pub budget_scopes: Option<Vec<SpendingOwnerScope>>,
}

impl SpendingOwner {
    /// A chat.
    pub fn chat(id: &str) -> Self {
        Self { scope: SpendingOwnerScope { kind: ScopeKind::Chat, id: id.into(), run: None }, budget_scopes: None }
    }

    /// A Bot.
    pub fn bot(id: &str) -> Self {
        Self { scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: id.into(), run: None }, budget_scopes: None }
    }

    /// A Bot's routine run.
    pub fn bot_run(id: &str, run: &str) -> Self {
        Self {
            scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: id.into(), run: Some(run.into()) },
            budget_scopes: None,
        }
    }

    /// With overlapping budgets.
    pub fn with_budget_scopes(mut self, scopes: Vec<SpendingOwnerScope>) -> Self {
        self.budget_scopes = Some(scopes);
        self
    }

    /// The scope as a [`UsageOwner`].
    pub fn usage_owner(&self) -> UsageOwner {
        match self.scope.kind {
            ScopeKind::Chat => UsageOwner::Chat(self.scope.id.clone()),
            ScopeKind::Bot => UsageOwner::Bot(self.scope.id.clone()),
        }
    }

    /// The primary scope followed by every budget scope.
    pub fn all_scopes(&self) -> Vec<&SpendingOwnerScope> {
        std::iter::once(&self.scope).chain(self.budget_scopes.iter().flatten()).collect()
    }

    /// `{ kind, id, run?, budgetScopes? }`.
    pub fn to_value(&self) -> Value {
        let Value::Object(mut o) = self.scope.to_value() else { return Value::Null };
        if let Some(scopes) = &self.budget_scopes {
            o.insert("budgetScopes", Value::Array(scopes.iter().map(SpendingOwnerScope::to_value).collect()));
        }
        Value::Object(o)
    }
}

/// A chat's spend.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ChatSpend {
    /// Spent.
    pub spent_usd: f64,
    /// Added by "Allow more".
    pub extra_usd: f64,
}

/// A Bot's spend in one month (`BotSpend`, or a version 2 `botPeriods` row).
#[derive(Debug, Clone, PartialEq)]
pub struct BotSpend {
    /// The month as its first day: "2026-10-01".
    pub period: String,
    /// Spent.
    pub spent_usd: f64,
    /// Added by "Allow more".
    pub extra_usd: f64,
    /// A `botPeriods` row's Bot, and whether `botId` is its first key (as a parsed row) or its
    /// last (as a row spread from a `BotSpend`).
    pub bot_id: Option<(String, bool)>,
}

impl BotSpend {
    fn empty(period: &str) -> Self {
        Self { period: period.into(), spent_usd: 0.0, extra_usd: 0.0, bot_id: None }
    }

    fn to_value(&self) -> Value {
        let mut o = Object::new();
        if let Some((id, true)) = &self.bot_id {
            o.insert("botId", Value::from(id.as_str()));
        }
        o.insert("period", Value::from(self.period.as_str()));
        o.insert("spentUsd", Value::Number(self.spent_usd));
        o.insert("extraUsd", Value::Number(self.extra_usd));
        if let Some((id, false)) = &self.bot_id {
            o.insert("botId", Value::from(id.as_str()));
        }
        Value::Object(o)
    }

    fn with_bot(&self, bot_id: &str) -> Self {
        let mut next = self.clone();
        if next.bot_id.is_none() {
            next.bot_id = Some((bot_id.to_owned(), false));
        } else if let Some((id, _)) = &mut next.bot_id {
            id.clear();
            id.push_str(bot_id);
        }
        next
    }
}

/// `SpendingDocument` (`spending.json`).
#[derive(Debug, Clone, PartialEq)]
pub struct SpendingDocument {
    /// 1 or 2.
    pub version: u8,
    /// Chats.
    pub chats: JsRecord<ChatSpend>,
    /// Bots' current months (version 1).
    pub bots: JsRecord<BotSpend>,
    /// A Bot's own limit: an amount, or `None` for no limit.
    pub bot_limits: JsRecord<Option<f64>>,
    /// Recent routine runs' spend, oldest first.
    pub runs: JsRecord<f64>,
    /// Version 2 dispatch receipts.
    pub dispatches: Option<JsRecord<SpendingDispatchReceipt>>,
    /// Version 2 billing periods keyed `JSON.stringify([botId, period])`.
    pub bot_periods: Option<JsRecord<BotSpend>>,
}

impl Default for SpendingDocument {
    fn default() -> Self {
        empty_spending_document()
    }
}

/// `emptySpendingDocument`.
pub fn empty_spending_document() -> SpendingDocument {
    SpendingDocument {
        version: 1,
        chats: JsRecord::new(),
        bots: JsRecord::new(),
        bot_limits: JsRecord::new(),
        runs: JsRecord::new(),
        dispatches: None,
        bot_periods: None,
    }
}

impl SpendingDocument {
    /// The document as `JSON.stringify` sees it.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("version", Value::Number(f64::from(self.version)));
        let mut chats = Object::new();
        for (id, c) in self.chats.iter() {
            let mut e = Object::new();
            e.insert("spentUsd", Value::Number(c.spent_usd));
            e.insert("extraUsd", Value::Number(c.extra_usd));
            chats.insert(id.clone(), Value::Object(e));
        }
        o.insert("chats", Value::Object(chats));
        let mut bots = Object::new();
        for (id, b) in self.bots.iter() {
            bots.insert(id.clone(), b.to_value());
        }
        o.insert("bots", Value::Object(bots));
        let mut limits = Object::new();
        for (id, l) in self.bot_limits.iter() {
            limits.insert(id.clone(), l.map_or(Value::Null, Value::Number));
        }
        o.insert("botLimits", Value::Object(limits));
        let mut runs = Object::new();
        for (id, usd) in self.runs.iter() {
            runs.insert(id.clone(), Value::Number(*usd));
        }
        o.insert("runs", Value::Object(runs));
        if let Some(dispatches) = &self.dispatches {
            let mut d = Object::new();
            for (id, r) in dispatches.iter() {
                d.insert(id.clone(), r.to_value());
            }
            o.insert("dispatches", Value::Object(d));
        }
        if let Some(periods) = &self.bot_periods {
            let mut p = Object::new();
            for (key, b) in periods.iter() {
                p.insert(key.clone(), b.to_value());
            }
            o.insert("botPeriods", Value::Object(p));
        }
        Value::Object(o)
    }

    /// This document as version 1, the only version `createCliBotSpending` reads
    /// (packages/cli/src/bot-spending.ts:34). It has one month for each Bot: `period`, or else its latest.
    pub fn into_version_1(mut self, period: &str) -> Self {
        for row in self.bot_periods.take().iter().flat_map(JsRecord::values) {
            let Some((bot_id, _)) = &row.bot_id else { continue };
            let replaces = self.bots.get(bot_id).is_none_or(|kept| {
                row.period == kept.period || row.period == period || (kept.period != period && row.period > kept.period)
            });
            if replaces {
                self.bots.insert(bot_id.clone(), BotSpend { bot_id: None, ..row.clone() });
            }
        }
        self.dispatches = None;
        self.version = 1;
        self
    }

    /// Compact JSON text, as `DataStore` writes it with `compact: true`.
    pub fn to_json(&self) -> String {
        aiden_json::to_string(&self.to_value())
    }
}

/// One Bot's spend in the current spending month.
#[derive(Debug, Clone, PartialEq)]
pub struct BotMonthSpend {
    /// Bot id.
    pub bot_id: String,
    /// Spent.
    pub spent_usd: f64,
    /// The limit that applies; `None` when none does.
    pub limit_usd: Option<f64>,
}

/// The current spending month and what each Bot spent in it.
#[derive(Debug, Clone, PartialEq)]
pub struct BotMonthSpends {
    /// Epoch ms.
    pub period_start: f64,
    /// Epoch ms.
    pub period_end: f64,
    /// Most spent first.
    pub bots: Vec<BotMonthSpend>,
}

/// Which limit refused a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpendingBlockKind {
    /// A chat's total.
    Chat,
    /// A Bot's month.
    BotMonth,
    /// A routine run.
    Run,
}

/// `SpendingBlock`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpendingBlock {
    /// Kind.
    pub kind: SpendingBlockKind,
    /// Limit plus extra.
    pub allowed_usd: f64,
    /// Spent.
    pub spent_usd: f64,
}

/// A spending month.
#[derive(Debug, Clone, PartialEq)]
pub struct SpendingMonth {
    /// "2026-10-01".
    pub key: String,
    /// Epoch ms.
    pub start: f64,
    /// Epoch ms.
    pub end: f64,
}

/// `spendingMonth`: the Bot month `now` falls in; it starts on `start_day` at local midnight.
pub fn spending_month(zone: &dyn LocalZone, now: f64, start_day: Option<i64>) -> SpendingMonth {
    let day = start_day
        .filter(|d| (1..=SPENDING_MONTH_START_DAY_MAX).contains(d))
        .unwrap_or(DEFAULT_SPENDING_MONTH_START_DAY);
    let at = local_parts(zone, now as i64);
    let mut year = at.year;
    let mut month = at.month0;
    if at.day < day {
        month -= 1;
        if month < 0 {
            month = 11;
            year -= 1;
        }
    }
    let start = local_midnight(zone, year, month, day);
    let end = local_midnight(zone, year, month + 1, day);
    SpendingMonth { key: format!("{year:04}-{:02}-{day:02}", month + 1), start: start as f64, end: end as f64 }
}

/// Ids key plain objects: never one that names a prototype.
pub fn safe_id(id: &str) -> bool {
    let len = id.encode_utf16().count();
    len > 0 && len <= 200 && id != "__proto__" && id != "constructor" && id != "prototype"
}

fn spent(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) if n.is_finite() && *n > 0.0 => n.min(1e9),
        _ => 0.0,
    }
}

/// `JSON.stringify([botId, period])`.
pub fn bot_period_key(bot_id: &str, period: &str) -> String {
    aiden_json::to_string(&Value::Array(vec![Value::from(bot_id), Value::from(period)]))
}

static PERIOD: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2}$").ok());

/// `/^\d{4}-\d{2}-\d{2}$/u`.
pub fn is_period(text: &str) -> bool {
    PERIOD.as_ref().is_some_and(|r| r.is_match(text)) && text.is_ascii()
}

fn entries(field: Option<&Value>) -> Vec<(&String, &Value)> {
    match field {
        Some(Value::Object(o)) => o.iter().take(MAX_OWNERS).collect(),
        _ => Vec::new(),
    }
}

fn is_js_object(value: &Value) -> bool {
    matches!(value, Value::Object(_) | Value::Array(_))
}

/// `parseSpendingDocument`: strict; a bad entry is dropped, never the file.
pub fn parse_spending_document(value: Option<&Value>) -> SpendingDocument {
    let mut document = empty_spending_document();
    let Some(Value::Object(input)) = value else { return document };
    let version = input.get("version").and_then(Value::as_f64);
    if version != Some(1.0) && version != Some(2.0) {
        return document;
    }
    for (id, entry) in entries(input.get("chats")) {
        if !safe_id(id) || !is_js_object(entry) {
            continue;
        }
        document.chats.insert(
            id.clone(),
            ChatSpend { spent_usd: spent(entry.get("spentUsd")), extra_usd: spent(entry.get("extraUsd")) },
        );
    }
    for (id, entry) in entries(input.get("bots")) {
        if !safe_id(id) || !is_js_object(entry) {
            continue;
        }
        let Some(period) = entry.get("period").and_then(Value::as_str).filter(|p| is_period(p)) else { continue };
        document.bots.insert(
            id.clone(),
            BotSpend {
                period: period.into(),
                spent_usd: spent(entry.get("spentUsd")),
                extra_usd: spent(entry.get("extraUsd")),
                bot_id: None,
            },
        );
    }
    for (id, limit) in entries(input.get("botLimits")) {
        if !safe_id(id) {
            continue;
        }
        if limit.is_null() {
            document.bot_limits.insert(id.clone(), None);
        } else if let Some(amount) = parse_spending_limit_usd(limit) {
            document.bot_limits.insert(id.clone(), Some(amount));
        }
    }
    let runs = entries(input.get("runs"));
    let keep = if version == Some(1.0) { RUNS_KEPT } else { MAX_OWNERS };
    for (id, usd) in runs.iter().skip(runs.len().saturating_sub(keep)) {
        if safe_id(id) && spent(Some(usd)) > 0.0 {
            document.runs.insert((*id).clone(), spent(Some(usd)));
        }
    }
    document
}

/// `spendingBlockMessage`: what a refused request says.
pub fn spending_block_message(block: &SpendingBlock, bot_name: Option<&str>) -> String {
    let bot = bot_name.map(aiden_shared::js::trim).filter(|n| !n.is_empty()).unwrap_or("This Bot");
    match block.kind {
        SpendingBlockKind::Chat => {
            format!("This chat reached its {} spending limit. Allow more to keep going.", format_usd(block.allowed_usd))
        }
        SpendingBlockKind::BotMonth => format!(
            "{bot} reached its {} spending limit for this month. Allow more to keep going.",
            format_usd(block.allowed_usd)
        ),
        SpendingBlockKind::Run => format!(
            "This routine run reached its {} spending limit. The next run starts fresh.",
            format_usd(block.allowed_usd)
        ),
    }
}

/// `SpendingLedger`.
#[derive(Clone)]
pub struct SpendingLedger {
    document: SpendingDocument,
    zone: Arc<dyn LocalZone>,
}

impl std::fmt::Debug for SpendingLedger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpendingLedger").field("document", &self.document).finish_non_exhaustive()
    }
}

impl SpendingLedger {
    /// A ledger over `document`, with months in `zone`.
    pub fn new(document: SpendingDocument, zone: Arc<dyn LocalZone>) -> Self {
        Self { document, zone }
    }

    /// Replace the document.
    pub fn load(&mut self, document: SpendingDocument) {
        self.document = document;
    }

    /// A copy of the document.
    pub fn snapshot(&self) -> SpendingDocument {
        self.document.clone()
    }

    /// The live document.
    pub fn document(&self) -> &SpendingDocument {
        &self.document
    }

    /// The Bot's monthly limit: its own, else the default. `None`: no limit.
    pub fn bot_limit(&self, bot_id: &str, settings: &SpendingLimitsSettings) -> Option<f64> {
        match self.document.bot_limits.get(bot_id) {
            Some(own) => *own,
            None => settings.bot_month_usd,
        }
    }

    /// What the Bot itself set: `Some(Some(amount))`, `Some(None)` for no limit, `None` for the
    /// default.
    pub fn own_bot_limit(&self, bot_id: &str) -> Option<Option<f64>> {
        self.document.bot_limits.get(bot_id).copied()
    }

    /// `setBotLimit`: `None` returns to the default; `Some(None)` sets no limit.
    pub fn set_bot_limit(&mut self, bot_id: &str, limit: Option<Option<f64>>) {
        if !safe_id(bot_id) {
            return;
        }
        match limit {
            None => {
                self.document.bot_limits.remove(bot_id);
            }
            Some(limit) => self.document.bot_limits.insert(bot_id, limit),
        }
    }

    fn bot_spend(&self, bot_id: &str, settings: &SpendingLimitsSettings, now: f64) -> BotSpend {
        let key = spending_month(self.zone.as_ref(), now, settings.month_start_day).key;
        self.bot_spend_in_period(bot_id, &key)
    }

    fn bot_spend_in_period(&self, bot_id: &str, key: &str) -> BotSpend {
        if let Some(period) = self.document.bot_periods.as_ref().and_then(|p| p.get(&bot_period_key(bot_id, key))) {
            return period.clone();
        }
        match self.document.bots.get(bot_id) {
            Some(stored) if stored.period == key => stored.clone(),
            _ => BotSpend::empty(key),
        }
    }

    fn write_bot_spend(&mut self, bot_id: &str, bot: BotSpend) {
        if self.document.version == 2 {
            let key = bot_period_key(bot_id, &bot.period);
            self.document.bot_periods.get_or_insert_with(JsRecord::new).insert(key, bot.with_bot(bot_id));
        } else {
            self.document.bots.insert(bot_id, BotSpend { bot_id: None, ..bot });
        }
    }

    /// Count a request's cost. Zero or less changes nothing.
    pub fn record(
        &mut self,
        owner: &SpendingOwner,
        usd: f64,
        settings: &SpendingLimitsSettings,
        now: f64,
        billing_periods: Option<&JsRecord<String>>,
    ) -> bool {
        let cost = spent(Some(&Value::Number(usd)));
        if cost == 0.0 || !safe_id(&owner.scope.id) {
            return false;
        }
        if owner.budget_scopes.as_ref().is_some_and(|s| !s.is_empty()) {
            let mut owners = HashSet::new();
            let mut runs = HashSet::new();
            for scope in owner.all_scopes() {
                if owners.insert(scope.key()) {
                    let plain = SpendingOwner {
                        scope: SpendingOwnerScope { kind: scope.kind, id: scope.id.clone(), run: None },
                        budget_scopes: None,
                    };
                    self.record(&plain, cost, settings, now, billing_periods);
                }
                if let (ScopeKind::Bot, Some(run)) = (scope.kind, &scope.run)
                    && safe_id(run)
                    && runs.insert(run.clone())
                {
                    let next = self.document.runs.get(run).copied().unwrap_or(0.0) + cost;
                    self.document.runs.insert(run.clone(), next);
                }
            }
            return true;
        }
        let id = owner.scope.id.as_str();
        if owner.scope.kind == ScopeKind::Chat {
            let chat = self.document.chats.get(id).copied().unwrap_or_default();
            self.document.chats.insert(id, ChatSpend { spent_usd: chat.spent_usd + cost, ..chat });
            return true;
        }
        let frozen = billing_periods.and_then(|b| b.get(id));
        let bot = match frozen {
            None => self.bot_spend(id, settings, now),
            Some(period) => self.bot_spend_in_period(id, period),
        };
        let spent_usd = bot.spent_usd + cost;
        self.write_bot_spend(id, BotSpend { spent_usd, ..bot });
        if let Some(run) = owner.scope.run.as_deref().filter(|r| safe_id(r)) {
            let runs = &mut self.document.runs;
            let total = runs.get(run).copied().unwrap_or(0.0) + cost;
            runs.remove(run);
            runs.insert(run, total);
            if self.document.version == 1 {
                let excess = runs.len().saturating_sub(RUNS_KEPT);
                let old: Vec<String> = runs.keys().take(excess).cloned().collect();
                for id in old {
                    runs.remove(&id);
                }
            }
        }
        true
    }

    /// The limit the next request would break, if any.
    pub fn block(&self, owner: &SpendingOwner, settings: &SpendingLimitsSettings, now: f64) -> Option<SpendingBlock> {
        if owner.budget_scopes.as_ref().is_some_and(|s| !s.is_empty()) {
            return owner.all_scopes().into_iter().find_map(|scope| {
                let run = if scope.kind == ScopeKind::Bot { scope.run.clone() } else { None };
                let plain = SpendingOwner {
                    scope: SpendingOwnerScope { kind: scope.kind, id: scope.id.clone(), run },
                    budget_scopes: None,
                };
                self.block(&plain, settings, now)
            });
        }
        let id = owner.scope.id.as_str();
        if owner.scope.kind == ScopeKind::Chat {
            let limit = settings.chat_usd?;
            let chat = self.document.chats.get(id).copied().unwrap_or_default();
            let allowed_usd = limit + chat.extra_usd;
            return (chat.spent_usd >= allowed_usd).then_some(SpendingBlock {
                kind: SpendingBlockKind::Chat,
                allowed_usd,
                spent_usd: chat.spent_usd,
            });
        }
        if let Some(limit) = self.bot_limit(id, settings) {
            let bot = self.bot_spend(id, settings, now);
            let allowed_usd = limit + bot.extra_usd;
            if bot.spent_usd >= allowed_usd {
                return Some(SpendingBlock {
                    kind: SpendingBlockKind::BotMonth,
                    allowed_usd,
                    spent_usd: bot.spent_usd,
                });
            }
        }
        if let (Some(run), Some(limit)) = (&owner.scope.run, settings.routine_run_usd) {
            let spent_usd = self.document.runs.get(run).copied().unwrap_or(0.0);
            if spent_usd >= limit {
                return Some(SpendingBlock { kind: SpendingBlockKind::Run, allowed_usd: limit, spent_usd });
            }
        }
        None
    }

    /// What a chat or Bot shows. `None` when no limit applies to it.
    pub fn status(
        &self,
        kind: ScopeKind,
        id: &str,
        settings: &SpendingLimitsSettings,
        now: f64,
    ) -> Option<SpendingStatusView> {
        if kind == ScopeKind::Chat {
            let limit_usd = settings.chat_usd?;
            let chat = self.document.chats.get(id).copied().unwrap_or_default();
            return Some(SpendingStatusView {
                owner: UsageOwner::Chat(id.into()),
                period: "chat".into(),
                limit_usd,
                extra_usd: chat.extra_usd,
                spent_usd: chat.spent_usd,
                state: spending_state(chat.spent_usd, limit_usd + chat.extra_usd),
                period_start: None,
                period_end: None,
            });
        }
        let limit_usd = self.bot_limit(id, settings)?;
        let bot = self.bot_spend(id, settings, now);
        let month = spending_month(self.zone.as_ref(), now, settings.month_start_day);
        Some(SpendingStatusView {
            owner: UsageOwner::Bot(id.into()),
            period: "month".into(),
            limit_usd,
            extra_usd: bot.extra_usd,
            spent_usd: bot.spent_usd,
            state: spending_state(bot.spent_usd, limit_usd + bot.extra_usd),
            period_start: Some(month.start),
            period_end: Some(month.end),
        })
    }

    /// What every Bot spent in the spending month `now` falls in, most spent first.
    pub fn bot_month_spends(&self, settings: &SpendingLimitsSettings, now: f64) -> BotMonthSpends {
        let month = spending_month(self.zone.as_ref(), now, settings.month_start_day);
        let mut ids: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for (id, entry) in self.document.bots.iter() {
            if entry.period == month.key && seen.insert(id.clone()) {
                ids.push(id.clone());
            }
        }
        for entry in self.document.bot_periods.iter().flat_map(JsRecord::values) {
            if let Some((bot_id, _)) = &entry.bot_id
                && entry.period == month.key
                && seen.insert(bot_id.clone())
            {
                ids.push(bot_id.clone());
            }
        }
        let mut rows: Vec<BotMonthSpend> = ids
            .into_iter()
            .filter(|id| safe_id(id))
            .filter_map(|bot_id| {
                let spent_usd = self.bot_spend_in_period(&bot_id, &month.key).spent_usd;
                (spent_usd > 0.0).then(|| BotMonthSpend {
                    limit_usd: self.bot_limit(&bot_id, settings),
                    bot_id,
                    spent_usd,
                })
            })
            .collect();
        rows.sort_by(|a, b| {
            b.spent_usd
                .partial_cmp(&a.spent_usd)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.bot_id.encode_utf16().cmp(b.bot_id.encode_utf16()))
        });
        BotMonthSpends { period_start: month.start, period_end: month.end, bots: rows }
    }

    /// "Allow $X more": raise the limit once more, only while reached or nearing.
    pub fn allow_more(
        &mut self,
        kind: ScopeKind,
        id: &str,
        settings: &SpendingLimitsSettings,
        now: f64,
    ) -> Option<SpendingStatusView> {
        let view = self.status(kind, id, settings, now)?;
        if view.state == aiden_generation_core::contracts::SpendingState::Under || !safe_id(id) {
            return Some(view);
        }
        let extra_usd = view.extra_usd + view.limit_usd;
        if kind == ScopeKind::Chat {
            self.document.chats.insert(id, ChatSpend { spent_usd: view.spent_usd, extra_usd });
        } else {
            let bot = self.bot_spend(id, settings, now);
            self.write_bot_spend(id, BotSpend { extra_usd, ..bot });
        }
        self.status(kind, id, settings, now)
    }

    /// `forgetChat`.
    pub fn forget_chat(&mut self, id: &str) -> bool {
        self.document.chats.remove(id).is_some()
    }

    /// `forgetBot`.
    pub fn forget_bot(&mut self, id: &str) -> bool {
        let periods: Vec<String> = self
            .document
            .bot_periods
            .iter()
            .flat_map(JsRecord::iter)
            .filter(|(_, e)| e.bot_id.as_ref().is_some_and(|(b, _)| b == id))
            .map(|(k, _)| k.clone())
            .collect();
        let had =
            self.document.bots.contains_key(id) || self.document.bot_limits.contains_key(id) || !periods.is_empty();
        self.document.bots.remove(id);
        self.document.bot_limits.remove(id);
        if let Some(p) = &mut self.document.bot_periods {
            for key in periods {
                p.remove(&key);
            }
        }
        had
    }
}
