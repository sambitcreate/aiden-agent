//! `renderer/shared/keep-awake.ts`: the status projection the Settings row and phones show.

use std::collections::BTreeMap;

use aiden_json::Value;

use crate::controller::KeepAwakeReasonKind;

/// `KEEP_AWAKE_REASON_KINDS`, in the order React renders them.
pub const KEEP_AWAKE_REASON_KINDS: [KeepAwakeReasonKind; 7] = [
    KeepAwakeReasonKind::Chat,
    KeepAwakeReasonKind::Job,
    KeepAwakeReasonKind::Check,
    KeepAwakeReasonKind::Goal,
    KeepAwakeReasonKind::UsageLimit,
    KeepAwakeReasonKind::CheckBack,
    KeepAwakeReasonKind::WakeUp,
];

/// `KeepAwakeStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepAwakeStatus {
    /// This host can keep itself awake (macOS and Linux).
    pub supported: bool,
    /// Settings → Scheduled tasks → Keep this computer awake while Aiden works.
    pub enabled: bool,
    /// A power-save blocker is held right now.
    pub holding: bool,
    /// Work is running, but nobody has used the computer for 4 hours, so the hold let go.
    pub paused_while_idle: bool,
    /// How many distinct things of each kind are holding it now.
    pub counts: BTreeMap<String, usize>,
}

impl KeepAwakeStatus {
    /// `KEEP_AWAKE_UNSUPPORTED`.
    pub fn unsupported() -> Self {
        Self { supported: false, enabled: false, holding: false, paused_while_idle: false, counts: BTreeMap::new() }
    }
}

/// `KEEP_AWAKE_UNSUPPORTED` as a fresh value.
pub fn keep_awake_unsupported() -> KeepAwakeStatus {
    KeepAwakeStatus::unsupported()
}

fn integer(value: &Value) -> Option<usize> {
    let number = value.as_f64()?;
    // `Number.isSafeInteger(count)` and `count > 0`.
    (number.is_finite() && number.fract() == 0.0 && number > 0.0 && number <= 9_007_199_254_740_991.0)
        .then_some(number as usize)
}

/// `parseKeepAwakeStatus(value)`.
pub fn parse_keep_awake_status(value: &Value) -> KeepAwakeStatus {
    let Some(record) = value.as_object() else {
        return KeepAwakeStatus::unsupported();
    };
    let raw_counts = record.get("counts").and_then(Value::as_object);
    let mut counts = BTreeMap::new();
    for kind in KEEP_AWAKE_REASON_KINDS {
        let count = raw_counts.and_then(|counts| counts.get(kind.as_str())).and_then(integer);
        if let Some(count) = count {
            counts.insert(kind.as_str().to_owned(), count);
        }
    }
    KeepAwakeStatus {
        supported: record.get("supported") == Some(&Value::Bool(true)),
        enabled: record.get("enabled") == Some(&Value::Bool(true)),
        holding: record.get("holding") == Some(&Value::Bool(true)),
        paused_while_idle: record.get("pausedWhileIdle") == Some(&Value::Bool(true)),
        counts,
    }
}

/// `REASON_LABELS`: the one and many labels of a reason kind.
pub const fn reason_labels(kind: KeepAwakeReasonKind) -> (&'static str, &'static str) {
    match kind {
        KeepAwakeReasonKind::Chat => ("chat working", "chats working"),
        KeepAwakeReasonKind::Job => ("background job running", "background jobs running"),
        KeepAwakeReasonKind::Check => ("check running", "checks running"),
        KeepAwakeReasonKind::Goal => ("goal being checked", "goals being checked"),
        KeepAwakeReasonKind::UsageLimit => ("usage limit ending soon", "usage limits ending soon"),
        KeepAwakeReasonKind::CheckBack => ("check-back due soon", "check-backs due soon"),
        KeepAwakeReasonKind::WakeUp => ("Bot wake-up due soon", "Bot wake-ups due soon"),
    }
}

/// `keepAwakeStatusLine(status)`: the live line under the Settings row, or `None` where the host
/// can't keep awake.
pub fn keep_awake_status_line(status: &KeepAwakeStatus) -> Option<String> {
    if !status.supported {
        return None;
    }
    if !status.enabled {
        return Some("Off: this computer sleeps as usual".to_owned());
    }
    if status.paused_while_idle {
        return Some("Paused: nobody has used this computer for 4 hours".to_owned());
    }
    let parts: Vec<String> = KEEP_AWAKE_REASON_KINDS
        .iter()
        .filter_map(|kind| {
            let count = status.counts.get(kind.as_str()).copied().unwrap_or(0);
            let (one, many) = reason_labels(*kind);
            (count > 0).then(|| format!("{count} {}", if count == 1 { one } else { many }))
        })
        .collect();
    if !parts.is_empty() {
        return Some(format!("Keeping awake: {}", parts.join(", ")));
    }
    if status.holding {
        return Some("Keeping awake for one more minute".to_owned());
    }
    Some("Not needed right now".to_owned())
}
