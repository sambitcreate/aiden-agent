//! Consent state for product analytics (`main/services/analytics/analytics-consent.ts`), stored
//! under `analytics` in the machine-local `settings.json` (never the portable config). Pure
//! functions over a plain value, so the desktop app and `aiden serve` bind them to their own
//! stores. The Electron and Rust apps share one profile, so parsing and the written shape match
//! the TS app field by field.

use aiden_core::{EnvSnapshot, IdSource};
use aiden_json::{Object, Value};

use crate::events::is_valid_version;
use crate::time::{is_parseable_date, to_iso_string};

/// `AnalyticsState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalyticsState {
    /// The person's switch.
    pub enabled: bool,
    /// Random per-install id: created only once sending is allowed, deleted when analytics is
    /// turned off, so data from before and after cannot be linked.
    pub install_id: Option<String>,
    /// Nothing is sent until the person has seen the notice.
    pub notice_shown_at: Option<String>,
    /// The local day `app_active` last went out.
    pub last_active_day: Option<String>,
    /// The version of the last launch.
    pub last_version: Option<String>,
}

/// `DEFAULT_ANALYTICS_STATE`.
pub const DEFAULT_ANALYTICS_STATE: AnalyticsState = AnalyticsState {
    enabled: true,
    install_id: None,
    notice_shown_at: None,
    last_active_day: None,
    last_version: None,
};

impl Default for AnalyticsState {
    fn default() -> Self {
        DEFAULT_ANALYTICS_STATE
    }
}

impl AnalyticsState {
    /// The state as `settings.json` stores it (absent fields left out, TS key order).
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("enabled", self.enabled.into());
        for (key, value) in [
            ("installId", &self.install_id),
            ("noticeShownAt", &self.notice_shown_at),
            ("lastActiveDay", &self.last_active_day),
            ("lastVersion", &self.last_version),
        ] {
            if let Some(value) = value {
                o.insert(key, value.as_str().into());
            }
        }
        Value::Object(o)
    }
}

/// Why sending is blocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockReason {
    /// The person turned usage data off.
    Disabled,
    /// `DO_NOT_TRACK` or `AIDEN_ANALYTICS=0`.
    Environment,
    /// The notice has not been shown.
    NoticePending,
    /// The build carries no project key (every v0.1 build).
    NoKey,
}

impl BlockReason {
    /// The TS value (`disabled`, `environment`, `notice_pending`, `no_key`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Environment => "environment",
            Self::NoticePending => "notice_pending",
            Self::NoKey => "no_key",
        }
    }
}

/// `AnalyticsSendStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendStatus {
    /// Sending is allowed.
    CanSend,
    /// Sending is blocked.
    Blocked(BlockReason),
}

impl SendStatus {
    /// `canSend`.
    pub const fn can_send(self) -> bool {
        matches!(self, Self::CanSend)
    }
}

/// `^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$`.
pub fn is_uuid_v4(value: &str) -> bool {
    let b = value.as_bytes();
    let hex = |c: &u8| c.is_ascii_digit() || (b'a'..=b'f').contains(c);
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            14 => *c == b'4',
            19 => b"89ab".contains(c),
            _ => hex(c),
        })
}

fn is_day(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() == 10 && b.iter().enumerate().all(|(i, c)| if i == 4 || i == 7 { *c == b'-' } else { c.is_ascii_digit() })
}

fn string_matching(record: &Object, key: &str, valid: impl Fn(&str) -> bool) -> Option<String> {
    match record.get(key) {
        Some(Value::String(s)) if !s.has_lone_surrogates() && valid(s.as_str()) => Some(s.as_str().to_owned()),
        _ => None,
    }
}

/// `parseAnalyticsState`: unknown or damaged values fall back field by field; a damaged
/// `enabled` keeps the default rather than silently turning analytics off or on.
pub fn parse_analytics_state(raw: Option<&Value>) -> AnalyticsState {
    let Some(Value::Object(record)) = raw else { return DEFAULT_ANALYTICS_STATE };
    let enabled = match record.get("enabled") {
        Some(Value::Bool(b)) => *b,
        _ => DEFAULT_ANALYTICS_STATE.enabled,
    };
    AnalyticsState {
        enabled,
        install_id: if enabled { string_matching(record, "installId", is_uuid_v4) } else { None },
        notice_shown_at: string_matching(record, "noticeShownAt", |s| {
            s.encode_utf16().count() <= 40 && is_parseable_date(s)
        }),
        last_active_day: string_matching(record, "lastActiveDay", is_day),
        last_version: string_matching(record, "lastVersion", is_valid_version),
    }
}

fn flag_in(value: Option<&str>, set: &[&str]) -> bool {
    value.is_some_and(|v| {
        let v = v.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}').to_lowercase();
        set.contains(&v.as_str())
    })
}

/// `envDisablesAnalytics`: `DO_NOT_TRACK=1` (consoledonottrack.com) or `AIDEN_ANALYTICS=0` turn
/// analytics off regardless of the saved setting.
pub fn env_disables_analytics(env: &EnvSnapshot) -> bool {
    flag_in(env.get("DO_NOT_TRACK"), &["1", "true", "yes", "on"])
        || flag_in(env.get("AIDEN_ANALYTICS"), &["0", "false", "no", "off"])
}

/// `analyticsSendStatus`.
pub fn analytics_send_status(state: &AnalyticsState, env: &EnvSnapshot, has_key: bool) -> SendStatus {
    if env_disables_analytics(env) {
        SendStatus::Blocked(BlockReason::Environment)
    } else if !state.enabled {
        SendStatus::Blocked(BlockReason::Disabled)
    } else if !has_key {
        SendStatus::Blocked(BlockReason::NoKey)
    } else if state.notice_shown_at.is_none() {
        SendStatus::Blocked(BlockReason::NoticePending)
    } else {
        SendStatus::CanSend
    }
}

/// `markNoticeShown`: records the first time only.
#[must_use]
pub fn mark_notice_shown(state: AnalyticsState, now_ms: i64) -> AnalyticsState {
    if state.notice_shown_at.is_some() {
        return state;
    }
    AnalyticsState { notice_shown_at: Some(to_iso_string(now_ms)), ..state }
}

/// An id source returned something that is not a random UUID v4.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Analytics install id must be a random UUID v4.")]
pub struct InvalidInstallId;

/// `ensureInstallId`: an enabled state without an id gets a fresh one.
pub fn ensure_install_id(state: AnalyticsState, ids: &dyn IdSource) -> Result<AnalyticsState, InvalidInstallId> {
    if !state.enabled || state.install_id.is_some() {
        return Ok(state);
    }
    let install_id = ids.uuid();
    if !is_uuid_v4(&install_id) {
        return Err(InvalidInstallId);
    }
    Ok(AnalyticsState { install_id: Some(install_id), ..state })
}

/// `disableAnalytics`: off, and the install id is forgotten.
#[must_use]
pub fn disable_analytics(state: AnalyticsState) -> AnalyticsState {
    AnalyticsState { enabled: false, install_id: None, ..state }
}

/// `enableAnalytics`: a fresh install id is created on the next send, never the old one.
#[must_use]
pub fn enable_analytics(state: AnalyticsState) -> AnalyticsState {
    if state.enabled {
        return state;
    }
    AnalyticsState { enabled: true, install_id: None, ..state }
}
