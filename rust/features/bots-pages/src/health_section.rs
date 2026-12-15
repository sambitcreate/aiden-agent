//! Profile → Health section for one Bot (`renderer/main/bots/bot-health-section.tsx`).

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, Tx, text};
use serde::{Deserialize, Serialize};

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

fn checked_when_utc(at_ms: i64) -> String {
    let secs_of_day = at_ms.div_euclid(1_000).rem_euclid(86_400) as u32;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let suffix = if hour < 12 { "AM" } else { "PM" };
    let h12 = match hour % 12 {
        0 => 12,
        h => h,
    };
    format!("{h12}:{minute:02} {suffix}")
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
        rows.push(field(
            "bot-health-status",
            "Status",
            None,
            text(st.label().to_owned()).font(t.small).color(color),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }

    let shown: Vec<&BotHealthCheckResult> = report
        .map(|r| {
            r.results.iter().filter(|res| res.status != BotHealthCheckStatus::Skipped || res.id != "computer").collect()
        })
        .unwrap_or_default();

    if shown.is_empty() {
        rows.push(field(
            "bot-health-empty",
            "Not checked yet",
            Some("Aiden checks a Bot before each routine runs."),
            rune::el(),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    } else {
        for res in shown {
            rows.push(field(
                &format!("bot-health-row-{}", res.id),
                &res.label,
                None,
                text(result_word(res.status).to_owned()).font(t.small).color(result_color(res.status, p)),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            ));
        }
    }

    let desc = report.map(|r| format!("Last checked at {}.", checked_when_utc(r.checked_at)));
    let btn_label = if checking { "Checking…" } else { "Check now" };
    let mut check_btn = Button::new("bot-health-check-btn", btn_label)
        .size(Size::Small)
        .variant(Variant::Filled)
        .disabled(checking)
        .on_press(on_check);
    check_btn = check_btn.icon(&aiden_icons::lucide::REFRESH_CW);
    rows.push(field(
        "bot-health-check-row",
        "Check now",
        desc.as_deref(),
        check_btn.build(p, t),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    ));

    field_set("bot-health-group", "Health", None, rows, Chrome::Settings, p, t)
}
