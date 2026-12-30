//! Bot routine model selector, durable pending journal, and run details
//! (`renderer/main/bots/bot-routine-models.tsx` + `routine-model-journal.ts`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

mod view;
pub use view::{RoutineModelParts, RoutineModelProps, bot_routine_model_dialog};

/// 24h max age before an expired uncertain routine-model request is refused without resending.
pub const ROUTINE_MODEL_RETRY_MAX_AGE_MS: i64 = 24 * 60 * 60 * 1_000;

/// Routine model thinking level (`BotRoutineThinkingLevel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotRoutineThinkingLevel {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl BotRoutineThinkingLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Minimal => "Minimal",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Xhigh => "Extra high",
            Self::Max => "Maximum",
        }
    }

    /// Stable key fragment for the thinking level (`off`, `minimal`, …).
    pub fn key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }
}

/// One model choice (`providerId`, `modelId`, `thinkingLevel`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineModelChoice {
    pub provider_id: String,
    pub model_id: String,
    pub thinking_level: BotRoutineThinkingLevel,
}

/// Routine model selection (`BotRoutineModelSelection`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum BotRoutineModelSelection {
    Inherit,
    Selected {
        primary: BotRoutineModelChoice,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fallback: Option<BotRoutineModelChoice>,
    },
}

/// Catalog model entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineCatalogModel {
    pub id: String,
    pub label: String,
    pub available: bool,
    pub supports_images: bool,
    pub thinking_levels: Vec<BotRoutineThinkingLevel>,
}

/// Catalog provider entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineCatalogProvider {
    pub id: String,
    pub label: String,
    pub available: bool,
    pub models: Vec<BotRoutineCatalogModel>,
}

/// Routine model catalog (`BotRoutineModelCatalog`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineModelCatalog {
    pub revision: String,
    pub providers: Vec<BotRoutineCatalogProvider>,
}

/// Routine model settings snapshot (`BotRoutineModelSettings`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineModelSettings {
    pub bot_id: String,
    pub routine_id: String,
    pub revision: String,
    pub selection: BotRoutineModelSelection,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_mutation_id: Option<String>,
}

/// Routine model save request (`BotRoutineModelSave`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineModelSave {
    pub bot_id: String,
    pub routine_id: String,
    pub mutation_id: String,
    pub expected_revision: String,
    pub catalog_revision: String,
    pub selection: BotRoutineModelSelection,
}

/// One pending durable routine-model attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineModelAttempt {
    pub version: u32,
    pub created_at: i64,
    pub attempts: u32,
    pub request: BotRoutineModelSave,
}

/// Durable journal for routine-model saves (`routine-model-journal.ts`).
#[derive(Debug, Clone, Default)]
pub struct RoutineModelJournal {
    entries: BTreeMap<String, RoutineModelAttempt>,
    pub storage_full: bool,
}

impl RoutineModelJournal {
    pub fn pending(&self, bot_id: &str, routine_id: &str) -> Vec<RoutineModelAttempt> {
        self.entries
            .values()
            .filter(|a| a.request.bot_id == bot_id && a.request.routine_id == routine_id)
            .cloned()
            .collect()
    }

    pub fn record(
        &mut self,
        request: BotRoutineModelSave,
        now_ms: i64,
        retry: bool,
    ) -> Result<RoutineModelAttempt, String> {
        if self.storage_full {
            return Err("Device storage is full.".to_owned());
        }
        let key = format!("{}:{}:{}", request.bot_id, request.routine_id, request.mutation_id);
        if let Some(existing) = self.entries.get_mut(&key) {
            if retry && now_ms - existing.created_at >= ROUTINE_MODEL_RETRY_MAX_AGE_MS {
                return Err("This saved request is too old to retry safely.".to_owned());
            }
            existing.attempts += 1;
            return Ok(existing.clone());
        }
        let attempt = RoutineModelAttempt { version: 1, created_at: now_ms, attempts: 1, request };
        self.entries.insert(key, attempt.clone());
        Ok(attempt)
    }

    /// Removes ONLY this specific `mutation_id` (another window's pending request stays intact!).
    pub fn clear_one(&mut self, bot_id: &str, routine_id: &str, mutation_id: &str) {
        self.entries.remove(&format!("{bot_id}:{routine_id}:{mutation_id}"));
    }

    /// Settles if `settings.last_mutation_id` matches a pending attempt.
    pub fn settle(&mut self, settings: &BotRoutineModelSettings) -> bool {
        let Some(last) = &settings.last_mutation_id else {
            return false;
        };
        self.entries.remove(&format!("{}:{}:{last}", settings.bot_id, settings.routine_id)).is_some()
    }
}

/// Run-detail model record (`BotRoutineRunDetail`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineRunModel {
    pub chosen: BotRoutineModelChoice,
    pub actual: BotRoutineModelChoice,
    pub chosen_provider_label: String,
    pub chosen_model_label: String,
    pub provider_label: String,
    pub model_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineRunRecord {
    pub run_id: String,
    pub admitted_at: i64,
    /// `None` when it was accepted and never started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_for: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    pub trigger_kind: String,
    pub model: BotRoutineRunModel,
}

/// Formats fallback reason for a routine run (`bot-routine-models.tsx`).
pub fn format_fallback_reason(reason: &str) -> &'static str {
    match reason {
        "credentials_unavailable" => "Configured fallback used because the primary credentials were unavailable.",
        "model_unavailable" => "Configured fallback used because the primary model was unavailable.",
        _ => "Configured fallback was used.",
    }
}

/// "Oct 30, 2026, 9:05 AM" on the clocks of `timezone`, else on the person's.
fn run_time(at_ms: i64, timezone: Option<&str>) -> String {
    let zone = timezone.map_or_else(aiden_schedule::tz::system_timezone, str::to_owned);
    let Some(at) = aiden_schedule::tz::to_local_datetime(&zone, at_ms.div_euclid(1_000)) else {
        return "Time unavailable".to_owned();
    };
    let month = at.month().to_string();
    let (hour, half) = (at.hour() % 12, if at.hour() < 12 { "AM" } else { "PM" });
    let hour = if hour == 0 { 12 } else { hour };
    format!("{} {}, {}, {hour}:{:02} {half}", month.get(..3).unwrap_or(&month), at.day(), at.year(), at.minute())
}

/// A run's title.
pub fn routine_run_title(run: &BotRoutineRunRecord) -> String {
    let verb = if run.started_at.is_some() { "Used" } else { "Selected" };
    format!("{verb} {}", run.model.model_label)
}

/// What a run says under its title: the service it used, what was chosen, when, and why it fell back.
pub fn format_routine_run_lines(run: &BotRoutineRunRecord) -> Vec<String> {
    let zone = run.timezone.as_deref();
    let started =
        run.started_at.map_or_else(|| "Not started".to_owned(), |at| format!("Started {}", run_time(at, zone)));
    let mut lines = vec![
        format!("{} · {} thinking", run.model.provider_label, run.model.actual.thinking_level.label()),
        format!(
            "Chosen {} · {} · {} thinking",
            run.model.chosen_model_label,
            run.model.chosen_provider_label,
            run.model.chosen.thinking_level.label()
        ),
        format!("Accepted {} · {started}", run_time(run.admitted_at, zone)),
    ];
    if let Some(due) = run.scheduled_for {
        let mut line = format!("Scheduled {}", run_time(due, zone));
        if let Some(zone) = zone {
            line.push_str(&format!(" · {zone}"));
        }
        let late = run.started_at.map_or(0, |at| (at - due) / 60_000);
        if late > 0 {
            line.push_str(&format!(" · {late} min late"));
        }
        lines.push(line);
    }
    lines.extend(run.model.fallback_reason.as_deref().map(|reason| format_fallback_reason(reason).to_owned()));
    lines
}

/// UI state for `BotRoutineModelDialog`.
#[derive(Debug, Clone)]
pub struct BotRoutineModelDialogState {
    pub routine_name: String,
    pub settings: Option<BotRoutineModelSettings>,
    pub load_error: bool,
    pub catalog: Option<BotRoutineModelCatalog>,
    pub mode_selected: bool,
    pub primary: Option<BotRoutineModelChoice>,
    pub fallback_enabled: bool,
    pub fallback: Option<BotRoutineModelChoice>,
    pub conflict: Option<BotRoutineModelSettings>,
    pub busy: bool,
    pub error: Option<String>,
    pub message: Option<String>,
    pub runs: Vec<BotRoutineRunRecord>,
    /// "Discard changes?" is asked before the dialog closes.
    pub leaving: bool,
}

impl BotRoutineModelCatalog {
    fn model(&self, choice: &BotRoutineModelChoice) -> Option<(&BotRoutineCatalogProvider, &BotRoutineCatalogModel)> {
        let provider = self.providers.iter().find(|provider| provider.id == choice.provider_id)?;
        Some((provider, provider.models.iter().find(|model| model.id == choice.model_id)?))
    }

    /// Whether `choice` can run now, with its thinking.
    pub fn offers(&self, choice: &BotRoutineModelChoice) -> bool {
        self.model(choice).is_some_and(|(provider, model)| {
            provider.available && model.available && model.thinking_levels.contains(&choice.thinking_level)
        })
    }
}

impl BotRoutineModelDialogState {
    /// The choices differ from the saved ones.
    pub fn is_dirty(&self) -> bool {
        self.build_selection()
            .zip(self.settings.as_ref())
            .is_some_and(|(selection, settings)| selection != settings.selection)
    }

    /// Whether Save has something to save that the catalog still offers.
    pub fn can_save(&self, has_pending: bool) -> bool {
        if self.busy || has_pending || self.conflict.is_some() || !self.is_dirty() {
            return false;
        }
        let Some(catalog) = &self.catalog else { return false };
        match self.build_selection() {
            Some(BotRoutineModelSelection::Selected { primary, fallback }) => {
                catalog.offers(&primary) && fallback.is_none_or(|fallback| catalog.offers(&fallback))
            }
            Some(BotRoutineModelSelection::Inherit) => true,
            None => false,
        }
    }

    pub fn build_selection(&self) -> Option<BotRoutineModelSelection> {
        if !self.mode_selected {
            return Some(BotRoutineModelSelection::Inherit);
        }
        let primary = self.primary.clone()?;
        let fallback = if self.fallback_enabled { Some(self.fallback.clone()?) } else { None };
        Some(BotRoutineModelSelection::Selected { primary, fallback })
    }
}

/// Which routine model slot a picker edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutineModelChoiceTarget {
    Primary,
    Fallback,
}

/// Actions emitted by the interactive routine-model dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant, reason = "action enum carries saved model payload inline")]
pub enum BotRoutineModelUiAction {
    /// Close, asking first when choices would be lost.
    Close,
    /// "Discard".
    Discard,
    /// Back to the choices.
    KeepEditing,
    SetMode {
        selected: bool,
    },
    ToggleFallback(bool),
    SelectModel {
        target: RoutineModelChoiceTarget,
        choice: BotRoutineModelChoice,
    },
    SelectThinking {
        target: RoutineModelChoiceTarget,
        thinking_level: BotRoutineThinkingLevel,
    },
    Save,
    RetrySaved(BotRoutineModelSave),
    UseLatestRevision,
    RetryLoad,
}
