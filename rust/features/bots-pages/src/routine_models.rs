//! Bot routine model selector, durable pending journal, and run details
//! (`renderer/main/bots/bot-routine-models.tsx` + `routine-model-journal.ts`).

use std::collections::BTreeMap;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, col, el, icon, row, text};
use serde::{Deserialize, Serialize};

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
    pub started_at: i64,
    pub scheduled_for: i64,
    pub timezone: String,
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

/// Formats a routine run's summary lines: actual model, chosen model, schedule delay, fallback reason.
pub fn format_routine_run_lines(run: &BotRoutineRunRecord) -> Vec<String> {
    let mut lines = vec![
        format!("Used {}", run.model.model_label),
        format!(
            "Chosen {} · {} · {} thinking",
            run.model.chosen_model_label,
            run.model.chosen_provider_label,
            run.model.chosen.thinking_level.label()
        ),
    ];
    let late_min = ((run.started_at - run.scheduled_for) / 60_000).max(0);
    if late_min > 0 {
        lines.push(format!("Scheduled ({}) · {late_min} min late", run.timezone));
    } else {
        lines.push(format!("Scheduled ({})", run.timezone));
    }
    if let Some(reason) = &run.model.fallback_reason {
        lines.push(format_fallback_reason(reason).to_owned());
    }
    lines
}

/// Dialog actions for `BotRoutineModelDialog`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant, reason = "action enum carries saved model payload inline")]
pub enum BotRoutineModelAction {
    Save,
    RetrySaved(BotRoutineModelSave),
    UseLatestRevision,
    ToggleFallback(bool),
    RetryLoad,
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
}

impl BotRoutineModelDialogState {
    /// Whether the Save button is enabled (requires primary when selected, and fallback when fallback switch is on).
    pub fn can_save(&self, has_pending: bool) -> bool {
        if self.busy || has_pending || self.conflict.is_some() || self.settings.is_none() || self.catalog.is_none() {
            return false;
        }
        if !self.mode_selected {
            return true;
        }
        if self.primary.is_none() {
            return false;
        }
        if self.fallback_enabled && self.fallback.is_none() {
            return false;
        }
        true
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

/// Renders `BotRoutineModelDialog` (`bot-routine-models.tsx`).
pub fn bot_routine_model_dialog<S: 'static>(
    state: &BotRoutineModelDialogState,
    pending: &[RoutineModelAttempt],
    on_action: crate::ActionCallback<S, BotRoutineModelAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut body = col()
        .key("bot-routine-model-dialog")
        .role("dialog")
        .label(format!("Routine model · {}", state.routine_name))
        .gap(12.0);

    if let Some(err) = &state.error {
        body = body.child(
            el().key("rm-error").role("alert").child(text(err.clone()).font(t.small).color(p.status(Tone::Red).ink)),
        );
    }
    if let Some(msg) = &state.message {
        body = body.child(el().key("rm-status").role("status").child(text(msg.clone()).font(t.small).color(p.text2)));
    }

    for attempt in pending {
        let req = attempt.request.clone();
        let cb = on_action.clone();
        body = body.child(field(
            &format!("rm-pending-{}", attempt.request.mutation_id),
            "Saved request awaiting confirmation",
            None,
            Button::new("rm-retry-saved", "Retry saved request")
                .size(Size::Small)
                .disabled(state.busy)
                .on_press(move |s: &mut S, _tx| cb(s, BotRoutineModelAction::RetrySaved(req.clone())))
                .build(p, t),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }

    if state.load_error && state.settings.is_none() {
        let cb = on_action.clone();
        body = body.child(field(
            "rm-load-error",
            "Routine model unavailable",
            None,
            Button::new("rm-try-again", "Try again")
                .size(Size::Small)
                .on_press(move |s: &mut S, _tx| cb(s, BotRoutineModelAction::RetryLoad))
                .build(p, t),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
        return body;
    }

    if state.settings.is_some() {
        let mut rows: Vec<El> = Vec::new();
        rows.push(field(
            "rm-mode-row",
            "Model choice",
            None,
            row()
                .key("rm-mode-select")
                .role("combobox")
                .label("Model choice")
                .items_center()
                .gap(6.0)
                .px(10.0)
                .py(6.0)
                .radius(RADII.control)
                .fill(p.input)
                .border(1.0, p.border_field)
                .child(
                    text(if state.mode_selected { "Choose a routine model" } else { "Inherit Bot model" })
                        .font(t.small)
                        .color(p.text),
                )
                .child(icon(&lucide::CHEVRON_DOWN, 14.0).color(p.text3).a11y_hidden()),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
        if state.mode_selected {
            let primary_label = state
                .primary
                .as_ref()
                .and_then(|c| {
                    state
                        .catalog
                        .as_ref()
                        .and_then(|cat| cat.providers.iter().flat_map(|pr| &pr.models).find(|m| m.id == c.model_id))
                        .map(|m| m.label.as_str())
                })
                .unwrap_or("Choose model");
            rows.push(field(
                "rm-primary-row",
                "Primary model",
                None,
                Button::<S>::new("rm-primary-btn", primary_label)
                    .aria_label("Primary model")
                    .size(Size::Small)
                    .build(p, t),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            ));
            let fb = state.fallback_enabled;
            let cb_fb = on_action.clone();
            rows.push(field(
                "rm-fallback-toggle-row",
                "Allow a fallback I choose",
                None,
                switch(
                    "rm-fallback-switch",
                    "Allow a fallback I choose",
                    fb,
                    move |s: &mut S| {
                        cb_fb(s, BotRoutineModelAction::ToggleFallback(!fb));
                    },
                    p,
                ),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            ));
        }
        if state.conflict.is_some() {
            let cb = on_action.clone();
            rows.push(field(
                "rm-conflict-row",
                "Changed on another device",
                None,
                Button::new("rm-use-latest", "Use latest revision for my choices")
                    .size(Size::Small)
                    .on_press(move |s: &mut S, _tx| cb(s, BotRoutineModelAction::UseLatestRevision))
                    .build(p, t),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            ));
        }
        let cb_save = on_action;
        rows.push(field(
            "rm-save-row",
            "",
            None,
            Button::new("rm-save-btn", "Save model")
                .size(Size::Small)
                .variant(Variant::Accent)
                .disabled(!state.can_save(!pending.is_empty()))
                .on_press(move |s: &mut S, _tx| cb_save(s, BotRoutineModelAction::Save))
                .build(p, t),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
        body = body.child(field_set("rm-fieldset", "Model", None, rows, Chrome::Settings, p, t));
    }

    if !state.runs.is_empty() {
        let mut run_col = col().key("rm-runs").gap(6.0);
        for run in &state.runs {
            for (idx, line) in format_routine_run_lines(run).into_iter().enumerate() {
                run_col =
                    run_col.child(text(line).key(format!("rm-run-{}-{idx}", run.run_id)).font(t.small).color(p.text2));
            }
        }
        body = body.child(run_col);
    }

    body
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
    Close,
    SetMode { selected: bool },
    ToggleFallback(bool),
    SelectModel { target: RoutineModelChoiceTarget, choice: BotRoutineModelChoice },
    SelectThinking { target: RoutineModelChoiceTarget, thinking_level: BotRoutineThinkingLevel },
    Save,
    RetrySaved(BotRoutineModelSave),
    UseLatestRevision,
    RetryLoad,
}

/// Renders `BotRoutineModelDialog` with real mode, model and thinking pickers.
pub fn bot_routine_model_dialog_with_picker<S: 'static>(
    state: &BotRoutineModelDialogState,
    pending: &[RoutineModelAttempt],
    on_ui: crate::ActionCallback<S, BotRoutineModelUiAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut body = col()
        .key("bot-routine-model-dialog")
        .role("dialog")
        .label(format!("Routine model · {}", state.routine_name))
        .gap(12.0);

    let cb_close = on_ui.clone();
    body = body.child(
        row().justify_end().child(
            Button::new("rm-close", "Close")
                .size(Size::Small)
                .variant(Variant::Transparent)
                .on_press(move |s: &mut S, _tx| cb_close(s, BotRoutineModelUiAction::Close))
                .build(p, t),
        ),
    );

    if let Some(err) = &state.error {
        body = body.child(
            el().key("rm-error").role("alert").child(text(err.clone()).font(t.small).color(p.status(Tone::Red).ink)),
        );
    }
    if let Some(msg) = &state.message {
        body = body.child(el().key("rm-status").role("status").child(text(msg.clone()).font(t.small).color(p.text2)));
    }

    for attempt in pending {
        let req = attempt.request.clone();
        let cb = on_ui.clone();
        body = body.child(field(
            &format!("rm-pending-{}", attempt.request.mutation_id),
            "Saved request awaiting confirmation",
            None,
            Button::new("rm-retry-saved", "Retry saved request")
                .size(Size::Small)
                .disabled(state.busy)
                .on_press(move |s: &mut S, _tx| cb(s, BotRoutineModelUiAction::RetrySaved(req.clone())))
                .build(p, t),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }

    if state.load_error && state.settings.is_none() {
        let cb = on_ui.clone();
        body = body.child(field(
            "rm-load-error",
            "Routine model unavailable",
            None,
            Button::new("rm-try-again", "Try again")
                .size(Size::Small)
                .on_press(move |s: &mut S, _tx| cb(s, BotRoutineModelUiAction::RetryLoad))
                .build(p, t),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
        return body;
    }

    if state.settings.is_some() {
        let mut rows: Vec<El> = Vec::new();
        rows.push(field(
            "rm-mode-row",
            "Model choice",
            None,
            row()
                .key("rm-mode-select")
                .role("combobox")
                .label("Model choice")
                .items_center()
                .gap(6.0)
                .px(10.0)
                .py(6.0)
                .radius(RADII.control)
                .fill(p.input)
                .border(1.0, p.border_field)
                .child(
                    text(if state.mode_selected { "Choose a routine model" } else { "Inherit Bot model" })
                        .font(t.small)
                        .color(p.text),
                )
                .child(icon(&lucide::CHEVRON_DOWN, 14.0).color(p.text3).a11y_hidden()),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
        let mode_inherit = on_ui.clone();
        let mode_selected = on_ui.clone();
        rows.push(
            row()
                .key("rm-mode-options")
                .gap(6.0)
                .child(
                    Button::new("rm-mode-inherit", "Inherit Bot model")
                        .size(Size::Small)
                        .variant(if state.mode_selected { Variant::Transparent } else { Variant::Accent })
                        .disabled(state.busy)
                        .on_press(move |s: &mut S, _tx| {
                            mode_inherit(s, BotRoutineModelUiAction::SetMode { selected: false })
                        })
                        .build(p, t),
                )
                .child(
                    Button::new("rm-mode-selected", "Choose a routine model")
                        .size(Size::Small)
                        .variant(if state.mode_selected { Variant::Accent } else { Variant::Transparent })
                        .disabled(state.busy)
                        .on_press(move |s: &mut S, _tx| {
                            mode_selected(s, BotRoutineModelUiAction::SetMode { selected: true })
                        })
                        .build(p, t),
                ),
        );
        if state.mode_selected {
            let primary_label = state
                .primary
                .as_ref()
                .and_then(|c| {
                    state
                        .catalog
                        .as_ref()
                        .and_then(|cat| cat.providers.iter().flat_map(|pr| &pr.models).find(|m| m.id == c.model_id))
                        .map(|m| m.label.as_str())
                })
                .unwrap_or("Choose model");
            rows.push(field(
                "rm-primary-row",
                "Primary model",
                None,
                el().key("rm-primary-btn")
                    .role("combobox")
                    .label("Primary model")
                    .child(text(primary_label.to_owned()).font(t.small).color(p.text)),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            ));
            if let Some(catalog) = &state.catalog {
                rows.push(model_options::<S>(
                    "rm-primary-option",
                    RoutineModelChoiceTarget::Primary,
                    state.primary.as_ref(),
                    catalog,
                    state.busy,
                    &on_ui,
                    p,
                    t,
                ));
                if let Some(primary) = &state.primary {
                    rows.push(thinking_options::<S>(
                        "rm-primary-thinking",
                        RoutineModelChoiceTarget::Primary,
                        primary,
                        catalog,
                        state.busy,
                        &on_ui,
                        p,
                        t,
                    ));
                }
            }
            let fb = state.fallback_enabled;
            let cb_fb = on_ui.clone();
            rows.push(field(
                "rm-fallback-toggle-row",
                "Allow a fallback I choose",
                None,
                switch(
                    "rm-fallback-switch",
                    "Allow a fallback I choose",
                    fb,
                    move |s: &mut S| {
                        cb_fb(s, BotRoutineModelUiAction::ToggleFallback(!fb));
                    },
                    p,
                ),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            ));
            if state.fallback_enabled {
                let fallback_label = state
                    .fallback
                    .as_ref()
                    .and_then(|c| {
                        state
                            .catalog
                            .as_ref()
                            .and_then(|cat| cat.providers.iter().flat_map(|pr| &pr.models).find(|m| m.id == c.model_id))
                            .map(|m| m.label.as_str())
                    })
                    .unwrap_or("Choose model");
                rows.push(field(
                    "rm-fallback-row",
                    "Fallback model",
                    None,
                    el().key("rm-fallback-btn")
                        .role("combobox")
                        .label("Fallback model")
                        .child(text(fallback_label.to_owned()).font(t.small).color(p.text)),
                    FieldLayout::Trailing,
                    Chrome::Settings,
                    p,
                    t,
                ));
                if let Some(catalog) = &state.catalog {
                    rows.push(model_options::<S>(
                        "rm-fallback-option",
                        RoutineModelChoiceTarget::Fallback,
                        state.fallback.as_ref(),
                        catalog,
                        state.busy,
                        &on_ui,
                        p,
                        t,
                    ));
                    if let Some(fallback) = &state.fallback {
                        rows.push(thinking_options::<S>(
                            "rm-fallback-thinking",
                            RoutineModelChoiceTarget::Fallback,
                            fallback,
                            catalog,
                            state.busy,
                            &on_ui,
                            p,
                            t,
                        ));
                    }
                }
            }
        }
        if state.conflict.is_some() {
            let cb = on_ui.clone();
            rows.push(field(
                "rm-conflict-row",
                "Changed on another device",
                None,
                Button::new("rm-use-latest", "Use latest revision for my choices")
                    .size(Size::Small)
                    .on_press(move |s: &mut S, _tx| cb(s, BotRoutineModelUiAction::UseLatestRevision))
                    .build(p, t),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            ));
        }
        let cb_save = on_ui;
        rows.push(field(
            "rm-save-row",
            "",
            None,
            Button::new("rm-save-btn", "Save model")
                .size(Size::Small)
                .variant(Variant::Accent)
                .disabled(!state.can_save(!pending.is_empty()))
                .on_press(move |s: &mut S, _tx| cb_save(s, BotRoutineModelUiAction::Save))
                .build(p, t),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
        body = body.child(field_set("rm-fieldset", "Model", None, rows, Chrome::Settings, p, t));
    }

    if !state.runs.is_empty() {
        let mut run_col = col().key("rm-runs").gap(6.0);
        for run in &state.runs {
            for (idx, line) in format_routine_run_lines(run).into_iter().enumerate() {
                run_col =
                    run_col.child(text(line).key(format!("rm-run-{}-{idx}", run.run_id)).font(t.small).color(p.text2));
            }
        }
        body = body.child(run_col);
    }

    body
}

#[allow(clippy::too_many_arguments, reason = "view helper mirroring the component props")]
fn model_options<S: 'static>(
    prefix: &str,
    target: RoutineModelChoiceTarget,
    current: Option<&BotRoutineModelChoice>,
    catalog: &BotRoutineModelCatalog,
    busy: bool,
    on_ui: &crate::ActionCallback<S, BotRoutineModelUiAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut options = col().key(format!("{prefix}-list")).gap(2.0);
    for provider in &catalog.providers {
        if !provider.available {
            continue;
        }
        for model in &provider.models {
            if !model.available {
                continue;
            }
            let selected = current.is_some_and(|c| c.provider_id == provider.id && c.model_id == model.id);
            let choice = BotRoutineModelChoice {
                provider_id: provider.id.clone(),
                model_id: model.id.clone(),
                thinking_level: model.thinking_levels.first().copied().unwrap_or(BotRoutineThinkingLevel::Off),
            };
            let cb = on_ui.clone();
            options = options.child(
                Button::<S>::new(
                    format!("{prefix}-{}-{}", provider.id, model.id),
                    format!("{} · {}", provider.label, model.label),
                )
                .size(Size::Small)
                .variant(if selected { Variant::Accent } else { Variant::Transparent })
                .disabled(busy)
                .on_press(move |s: &mut S, _tx| {
                    cb(s, BotRoutineModelUiAction::SelectModel { target, choice: choice.clone() })
                })
                .build(p, t),
            );
        }
    }
    options
}

#[allow(clippy::too_many_arguments, reason = "view helper mirroring the component props")]
fn thinking_options<S: 'static>(
    prefix: &str,
    target: RoutineModelChoiceTarget,
    current: &BotRoutineModelChoice,
    catalog: &BotRoutineModelCatalog,
    busy: bool,
    on_ui: &crate::ActionCallback<S, BotRoutineModelUiAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let model_levels = catalog
        .providers
        .iter()
        .flat_map(|provider| &provider.models)
        .find(|model| {
            model.id == current.model_id
                && catalog
                    .providers
                    .iter()
                    .any(|pr| pr.id == current.provider_id && pr.models.iter().any(|m| m.id == model.id))
        })
        .map(|model| model.thinking_levels.clone())
        .unwrap_or_default();
    let mut levels: Vec<BotRoutineThinkingLevel> = model_levels.clone();
    if !levels.contains(&current.thinking_level) {
        levels.push(current.thinking_level);
    }
    let mut row_el = row()
        .key(format!("{prefix}-options"))
        .gap(4.0)
        .items_center()
        .child(text("Thinking".to_owned()).font(t.small).color(p.text2));
    for level in levels {
        let available = model_levels.contains(&level);
        let selected = current.thinking_level == level;
        let cb = on_ui.clone();
        row_el = row_el.child(
            Button::<S>::new(format!("{prefix}-{}", level.key()), level.label())
                .size(Size::Small)
                .variant(if selected { Variant::Accent } else { Variant::Transparent })
                .disabled(busy || !available)
                .on_press(move |s: &mut S, _tx| {
                    cb(s, BotRoutineModelUiAction::SelectThinking { target, thinking_level: level })
                })
                .build(p, t),
        );
    }
    row_el
}
