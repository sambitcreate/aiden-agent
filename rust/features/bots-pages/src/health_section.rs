//! Profile → Health section for one Bot (`renderer/main/bots/bot-health-section.tsx`).

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, Tx, text};
use serde::{Deserialize, Serialize};

use crate::panel_fields::{group, stacked, words};

/// Health check result status (`BotHealthCheckResult["status"]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotHealthCheckStatus {
    Ok,
    Repaired,
    NeedsYou,
    Skipped,
}

/// Overall Bot health status (`BotHealthStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotHealthStatus {
    Ready,
    NeedsYou,
    Paused,
}

impl BotHealthStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::NeedsYou => "Needs you",
            Self::Paused => "Paused",
        }
    }
}

/// One row of a Bot health report (`BotHealthCheckResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotHealthCheckResult {
    pub id: String,
    pub status: BotHealthCheckStatus,
    pub label: String,
}

/// Complete Bot health check report (`BotHealthReport`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotHealthReport {
    pub bot_id: String,
    pub checked_at: i64,
    pub trigger: String,
    pub results: Vec<BotHealthCheckResult>,
}

fn result_word(status: BotHealthCheckStatus) -> &'static str {
    match status {
        BotHealthCheckStatus::Ok => "Working",
        BotHealthCheckStatus::Repaired => "Fixed",
        BotHealthCheckStatus::NeedsYou => "Needs you",
        BotHealthCheckStatus::Skipped => "Not checked",
    }
}

fn result_color(status: BotHealthCheckStatus, p: &Pal) -> rune::Color {
    match status {
        BotHealthCheckStatus::Ok | BotHealthCheckStatus::Repaired => p.text2,
        BotHealthCheckStatus::NeedsYou => p.status(Tone::Red).ink,
        BotHealthCheckStatus::Skipped => p.text3,
    }
}

/// "3:30 PM", on this computer's clock (`checkedWhen`).
fn checked_when(at_ms: i64) -> String {
    let zone = aiden_schedule::tz::system_timezone();
    let at = aiden_schedule::tz::to_local_datetime(&zone, at_ms.div_euclid(1_000));
    let (hour, minute) = at.map_or((0, 0), |at| (at.hour(), at.minute()));
    let (half, hour) = (if hour < 12 { "AM" } else { "PM" }, hour % 12);
    format!("{}:{minute:02} {half}", if hour == 0 { 12 } else { hour })
}

/// Renders `BotHealthGroup` using `FieldSet` / `Field` / `Button` (`bot-health-section.tsx`).
pub fn bot_health_group<S: 'static>(
    report: Option<&BotHealthReport>,
    status: Option<BotHealthStatus>,
    checking: bool,
    on_check: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let mut rows: Vec<El> = Vec::new();
    if let Some(st) = status {
        let color = if st == BotHealthStatus::NeedsYou { p.status(Tone::Red).ink } else { p.text2 };
        let word = text(st.label().to_owned()).font(t.small).color(color);
        rows.push(stacked("bot-health-status", "Status", None, word, p, t));
    }

    let shown: Vec<&BotHealthCheckResult> = report
        .map(|r| {
            r.results.iter().filter(|res| res.status != BotHealthCheckStatus::Skipped || res.id != "computer").collect()
        })
        .unwrap_or_default();

    if shown.is_empty() {
        let about = "Aiden checks a Bot before each routine runs.";
        rows.push(words("bot-health-empty", "Not checked yet", Some(about), p, t));
    } else {
        for res in shown {
            let word = text(result_word(res.status).to_owned()).font(t.small).color(result_color(res.status, p));
            rows.push(stacked(&format!("bot-health-row-{}", res.id), &res.label, None, word, p, t));
        }
    }

    let desc = report.map(|r| format!("Last checked at {}.", checked_when(r.checked_at)));
    let btn_label = if checking { "Checking…" } else { "Check now" };
    let mut check_btn = Button::new("bot-health-check-btn", btn_label)
        .size(Size::Small)
        .variant(Variant::Filled)
        .disabled(checking)
        .on_press(on_check);
    check_btn = check_btn.icon(&aiden_icons::lucide::REFRESH_CW);
    rows.push(stacked("bot-health-check-row", "Check now", desc.as_deref(), check_btn.build(p, t), p, t));

    group("bot-health-group", "Health", None, rows, p, t)
}
