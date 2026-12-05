//! Port of `renderer/shared/spending.ts`: spending limits as the app and the phones show them.
//! Device-local; nothing here leaves the Mac.

use aiden_generation_core::contracts::{SpendingState, SpendingStatusView, UsageOwner};
use aiden_json::{Object, Value, js_to_fixed};
use aiden_provider_prefs::helpers::resolve_provider_deployment;
use aiden_shared::js::is_safe_integer;

/// The amounts the owner can pick, in US dollars.
pub const SPENDING_LIMIT_PRESETS_USD: [f64; 9] = [1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0];
/// The largest limit a stored setting may hold.
pub const SPENDING_LIMIT_MAX_USD: f64 = 100_000.0;
/// A heads-up shows from this share of the limit on.
pub const SPENDING_NEARING_SHARE: f64 = 0.8;
/// The latest day a Bot's month may start on.
pub const SPENDING_MONTH_START_DAY_MAX: i64 = 28;
/// The default first day of a Bot's month.
pub const DEFAULT_SPENDING_MONTH_START_DAY: i64 = 1;
/// The change broadcast channel.
pub const SPENDING_CHANGED_CHANNEL: &str = "spending:changed";
/// Desktop-only ACP harness providers (`ACP_HARNESS_PROVIDER_IDS`).
pub const ACP_HARNESS_PROVIDER_IDS: [&str; 1] = ["antigravity"];

/// Settings → Context & Limits. An absent amount means no limit.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SpendingLimitsSettings {
    /// Each chat's total.
    pub chat_usd: Option<f64>,
    /// Each Bot's month.
    pub bot_month_usd: Option<f64>,
    /// Each routine run.
    pub routine_run_usd: Option<f64>,
    /// The day a Bot's month starts over, 1 to 28.
    pub month_start_day: Option<i64>,
}

impl SpendingLimitsSettings {
    /// The settings as TS stores them.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        for (key, v) in
            [("chatUsd", self.chat_usd), ("botMonthUsd", self.bot_month_usd), ("routineRunUsd", self.routine_run_usd)]
        {
            if let Some(v) = v {
                o.insert(key, Value::Number(v));
            }
        }
        if let Some(day) = self.month_start_day {
            o.insert("monthStartDay", Value::Number(day as f64));
        }
        Value::Object(o)
    }
}

/// `parseSpendingLimitUsd`: more than zero, at most the maximum, whole cents.
pub fn parse_spending_limit_usd(value: &Value) -> Option<f64> {
    let Value::Number(value) = value else { return None };
    let value = *value;
    if !value.is_finite() || value <= 0.0 || value > SPENDING_LIMIT_MAX_USD {
        return None;
    }
    let cents = aiden_json::js_round(value * 100.0);
    (cents > 0.0).then_some(cents / 100.0)
}

/// `isSpendingMonthStartDay`.
pub fn is_spending_month_start_day(value: &Value) -> bool {
    matches!(value, Value::Number(n) if n.fract() == 0.0 && *n >= 1.0 && *n <= SPENDING_MONTH_START_DAY_MAX as f64)
}

/// `parseSpendingLimitsSettings`: strict; `None` refuses the whole value.
pub fn parse_spending_limits_settings(value: &Value) -> Option<SpendingLimitsSettings> {
    let Value::Object(input) = value else { return None };
    if input.keys().any(|k| !["chatUsd", "botMonthUsd", "routineRunUsd", "monthStartDay"].contains(&k.as_str())) {
        return None;
    }
    let mut parsed = SpendingLimitsSettings::default();
    for key in ["chatUsd", "botMonthUsd", "routineRunUsd"] {
        let Some(raw) = input.get(key) else { continue };
        let amount = parse_spending_limit_usd(raw)?;
        match key {
            "chatUsd" => parsed.chat_usd = Some(amount),
            "botMonthUsd" => parsed.bot_month_usd = Some(amount),
            _ => parsed.routine_run_usd = Some(amount),
        }
    }
    if let Some(day) = input.get("monthStartDay") {
        if !is_spending_month_start_day(day) {
            return None;
        }
        parsed.month_start_day = day.as_f64().map(|d| d as i64);
    }
    Some(parsed)
}

/// What a provider row says about how its requests are paid for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpendingProviderFields {
    /// Provider id.
    pub id: String,
    /// Base URL.
    pub base_url: Option<String>,
    /// `"local"` or `"hosted"`.
    pub deployment: Option<String>,
    /// A credential is stored.
    pub has_key: Option<bool>,
    /// `"api_key"` or `"oauth"`.
    pub credential_type: Option<String>,
}

/// `isAcpHarnessProvider`.
pub fn is_acp_harness_provider(provider_id: &str) -> bool {
    ACP_HARNESS_PROVIDER_IDS.contains(&provider_id)
}

/// `meteredProviderConnected`: a stored key that is not a sign-in, on a hosted provider that is
/// not an agent harness.
pub fn metered_provider_connected(providers: &[SpendingProviderFields]) -> bool {
    providers.iter().any(|p| {
        p.has_key == Some(true)
            && p.credential_type.as_deref() != Some("oauth")
            && !is_acp_harness_provider(&p.id)
            && resolve_provider_deployment(p.deployment.as_deref(), p.base_url.as_deref()) == "hosted"
    })
}

/// `anySpendingLimitSet`.
pub fn any_spending_limit_set(limits: &SpendingLimitsSettings) -> bool {
    limits.chat_usd.is_some() || limits.bot_month_usd.is_some() || limits.routine_run_usd.is_some()
}

/// `formatUsd`: "$5.00", "$1,250.00", "less than $0.01".
pub fn format_usd(amount: f64) -> String {
    if !amount.is_finite() || amount <= 0.0 {
        return "$0.00".into();
    }
    if amount < 0.005 {
        return "less than $0.01".into();
    }
    let fixed = js_to_fixed(amount, 2);
    let (whole, cents) = fixed.split_once('.').unwrap_or((fixed.as_str(), "00"));
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("${grouped}.{cents}")
}

/// `ordinalDay`: "1st", "2nd", "3rd", "28th".
pub fn ordinal_day(day: i64) -> String {
    let tens = day % 100;
    if (11..=13).contains(&tens) {
        return format!("{day}th");
    }
    let suffix = match day % 10 {
        1 => "st",
        2 => "nd",
        3 => "rd",
        _ => "th",
    };
    format!("{day}{suffix}")
}

/// `spendingAllowedUsd`.
pub fn spending_allowed_usd(view: &SpendingStatusView) -> f64 {
    view.limit_usd + view.extra_usd
}

/// `spendingState`.
pub fn spending_state(spent_usd: f64, allowed_usd: f64) -> SpendingState {
    if spent_usd >= allowed_usd {
        SpendingState::Reached
    } else if spent_usd >= allowed_usd * SPENDING_NEARING_SHARE {
        SpendingState::Nearing
    } else {
        SpendingState::Under
    }
}

/// The wire name of a state.
pub fn spending_state_name(state: SpendingState) -> &'static str {
    match state {
        SpendingState::Under => "under",
        SpendingState::Nearing => "nearing",
        SpendingState::Reached => "reached",
    }
}

/// `"chat"` or `"bot"` and the id.
pub fn owner_parts(owner: &UsageOwner) -> (&'static str, &str) {
    match owner {
        UsageOwner::Chat(id) => ("chat", id),
        UsageOwner::Bot(id) => ("bot", id),
    }
}

/// The owner of a kind and id.
pub fn owner_of(kind: &str, id: &str) -> UsageOwner {
    if kind == "bot" { UsageOwner::Bot(id.to_owned()) } else { UsageOwner::Chat(id.to_owned()) }
}

/// The status as main sends it (`SpendingStatusView` JSON).
pub fn spending_status_to_value(view: &SpendingStatusView) -> Value {
    let (kind, id) = owner_parts(&view.owner);
    let mut o = Object::new();
    o.insert("ownerKind", Value::from(kind));
    o.insert("ownerId", Value::from(id));
    o.insert("period", Value::from(view.period.as_str()));
    o.insert("limitUsd", Value::Number(view.limit_usd));
    o.insert("extraUsd", Value::Number(view.extra_usd));
    o.insert("spentUsd", Value::Number(view.spent_usd));
    o.insert("state", Value::from(spending_state_name(view.state)));
    if let Some(start) = view.period_start {
        o.insert("periodStart", Value::Number(start));
    }
    if let Some(end) = view.period_end {
        o.insert("periodEnd", Value::Number(end));
    }
    Value::Object(o)
}

fn amount(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) if n.is_finite() && *n >= 0.0 && *n <= SPENDING_LIMIT_MAX_USD * 100.0 => Some(*n),
        _ => None,
    }
}

fn optional_time(value: Option<&Value>) -> Result<Option<f64>, ()> {
    match value {
        None => Ok(None),
        Some(Value::Number(n)) if is_safe_integer(*n) && *n >= 0.0 => Ok(Some(*n)),
        Some(_) => Err(()),
    }
}

/// `parseSpendingStatusView`: strict; anything malformed is dropped.
pub fn parse_spending_status_view(value: &Value) -> Option<SpendingStatusView> {
    let Value::Object(view) = value else { return None };
    let kind = view.get("ownerKind").and_then(Value::as_str).filter(|k| *k == "chat" || *k == "bot")?;
    let id = view.get("ownerId").and_then(Value::as_str).filter(|id| !id.is_empty())?;
    let period = view.get("period").and_then(Value::as_str).filter(|p| *p == "chat" || *p == "month")?;
    let limit_usd = amount(view.get("limitUsd")).filter(|l| *l > 0.0)?;
    let extra_usd = amount(view.get("extraUsd"))?;
    let spent_usd = amount(view.get("spentUsd"))?;
    let state = match view.get("state").and_then(Value::as_str)? {
        "under" => SpendingState::Under,
        "nearing" => SpendingState::Nearing,
        "reached" => SpendingState::Reached,
        _ => return None,
    };
    let period_start = optional_time(view.get("periodStart")).ok()?;
    let period_end = optional_time(view.get("periodEnd")).ok()?;
    Some(SpendingStatusView {
        owner: owner_of(kind, id),
        period: period.to_owned(),
        limit_usd,
        extra_usd,
        spent_usd,
        state,
        period_start,
        period_end,
    })
}

/// What a nearing or reached chat or Bot says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpendingNotice {
    /// Title line.
    pub title: String,
    /// Body.
    pub body: String,
    /// "Allow $X more".
    pub allow_more_label: String,
}

/// `spendingNotice`: a quiet line while nearing, a notice once reached.
pub fn spending_notice(view: &SpendingStatusView, name: Option<&str>) -> Option<SpendingNotice> {
    if view.state == SpendingState::Under {
        return None;
    }
    let is_bot = matches!(view.owner, UsageOwner::Bot(_));
    let who = if is_bot {
        name.map(aiden_shared::js::trim).filter(|n| !n.is_empty()).unwrap_or("This Bot").to_owned()
    } else {
        "This chat".to_owned()
    };
    let allowed = spending_allowed_usd(view);
    let period = if view.period == "month" { " this month" } else { "" };
    let allow_more_label = format!("Allow {} more", format_usd(view.limit_usd));
    if view.state == SpendingState::Nearing {
        return Some(SpendingNotice {
            title: format!(
                "{who} has used {} of its {} limit{period}.",
                format_usd(view.spent_usd),
                format_usd(allowed)
            ),
            body: if is_bot {
                format!("{who} stops when it reaches the limit.")
            } else {
                "Replies stop when the chat reaches its limit.".into()
            },
            allow_more_label,
        });
    }
    Some(SpendingNotice {
        title: format!("{who} reached its {} spending limit{period}.", format_usd(allowed)),
        body: format!(
            "It has spent {}. {allow_more_label} to keep going, or change the limit in Settings.",
            format_usd(view.spent_usd)
        ),
        allow_more_label,
    })
}
