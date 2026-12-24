//! Settings → Context & Limits (`limits-settings.tsx`, `context-settings.tsx`,
//! `compaction-budget-settings.tsx`, `spending-amount-select.tsx`).

use std::rc::Rc;

use aiden_generation_core::compaction::{
    CompactionEngine, DEFAULT_COMPACTION_KEEP_RECENT_TOKENS, DEFAULT_COMPACTION_RESERVE_TOKENS, compaction_engine_from,
    parse_compaction_model_overrides,
};
use aiden_json::{Object, Value};
use aiden_limits::spending::{
    DEFAULT_SPENDING_MONTH_START_DAY, SPENDING_LIMIT_PRESETS_USD, SPENDING_MONTH_START_DAY_MAX, SpendingLimitsSettings,
    SpendingProviderFields, any_spending_limit_set, format_usd, metered_provider_connected, ordinal_day,
    parse_spending_limits_settings,
};
use aiden_limits::usage_limits::{DEFAULT_USAGE_LIMIT_WAIT_HOURS, USAGE_LIMIT_WAIT_HOURS, is_usage_limit_wait_hours};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{ChoiceCard, radio_cards, switch};
use aiden_ui::components::field::{SelectSize, hover_border, select_trigger};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, info_hint_content, info_hint_trigger, menu};
use aiden_ui::components::settings::{Chrome, FieldLayout, settings_disclosure};
use aiden_ui::components::text::callout;
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, Tx, col, el, row, text, text_input};

use crate::Look;
use crate::host::{SettingsHost, computer_noun};
use crate::widgets::{field, settings_group};

/// The page body's key.
pub const PAGE_KEY: &str = "settings-limits-page";
/// `Model for compaction budget`.
pub const BUDGET_MODEL_KEY: &str = "limits-budget-model";
/// `Compaction reserved tokens`.
pub const BUDGET_RESERVED_KEY: &str = "limits-budget-reserved";
/// `Compaction recent tokens`.
pub const BUDGET_RECENT_KEY: &str = "limits-budget-recent";
/// The budget disclosure.
pub const BUDGETS_KEY: &str = "limits-budgets";
/// `Warm prompt caches during active chats`.
pub const CACHE_WARMING_KEY: &str = "limits-cache-warming";
/// `Keep chat caches for an hour`.
pub const CACHE_HOUR_KEY: &str = "limits-cache-hour";
/// `Longest wait for a usage limit`.
pub const WAIT_HOURS_KEY: &str = "limits-usage-wait-hours";
/// `Spending limit for each chat`.
pub const CHAT_LIMIT_KEY: &str = "limits-spending-chat";
/// `Spending limit for each Bot per month`.
pub const BOT_MONTH_LIMIT_KEY: &str = "limits-spending-bot-month";
/// `Spending limit for each routine run`.
pub const ROUTINE_RUN_LIMIT_KEY: &str = "limits-spending-routine-run";
/// `The day a Bot’s month starts`.
pub const MONTH_START_DAY_KEY: &str = "limits-spending-month-start";
/// Automatic compaction hint trigger.
pub const COMPACTION_HINT_KEY: &str = "limits-automatic-compaction-hint";
/// Usage limits hint trigger.
pub const USAGE_HINT_KEY: &str = "limits-usage-hint";
/// Spending limits hint trigger.
pub const SPENDING_HINT_KEY: &str = "limits-spending-hint";
/// The model field's suggestion list (`<datalist>`).
pub const BUDGET_SUGGESTIONS_KEY: &str = "limits-budget-suggestions";
/// `max={10000000}` on the token fields.
const BUDGET_TOKENS_MAX: f64 = 10_000_000.0;
/// Settings load error alert.
pub const LIMITS_ERROR_KEY: &str = "limits-load-error";

/// `LONG_PROMPT_CACHE_PROVIDER_IDS` (`renderer/shared/prompt-cache-retention.ts`).
const LONG_PROMPT_CACHE_PROVIDER_IDS: [&str; 2] = ["anthropic", "amazon-bedrock"];

const ENGINES: [(&str, &str, &str); 2] = [
    ("llm", "LLM Compaction", "Uses your chat model to summarize older context. Takes time and uses model tokens."),
    (
        "vcc",
        "pi-vcc Compaction — Experimental",
        "Compacts locally without a summarization call. Preserves selected excerpts and retrieves earlier details when needed.",
    ),
];

/// Independent save lanes on Context & Limits (each group saves without blocking the others;
/// Usage & Spending limits serialize in [`LimitsSaveLane::Limits`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitsSaveLane {
    /// Serialized Usage & Spending limits queue.
    Limits,
    /// `AutomaticCompactionGroup` (`compactionEngine`).
    CompactionEngine,
    /// `PromptCacheGroup` (`cacheWarmingEnabled`).
    CacheWarming,
    /// `Cache lifetime` (`longPromptCacheRetention`).
    CacheHour,
}

/// Provider metadata Context & Limits inspects for spending & hour-long prompt cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitsProviderView {
    pub id: String,
    pub base_url: Option<String>,
    pub deployment: Option<String>,
    pub has_key: bool,
    pub credential_type: Option<String>,
    pub models: Vec<String>,
}

/// UI state for Settings → Context & Limits.
#[derive(Debug, Clone, Default)]
pub struct LimitsUi {
    /// The disclosure's open state once toggled by the user; `None` follows `defaultOpen`.
    pub budgets_open: Option<bool>,
    /// True once saved overrides have auto-opened the disclosure; stays open if the last is reset.
    pub budgets_auto_opened: bool,
    pub model: TextEdit,
    pub reserved: TextEdit,
    pub recent: TextEdit,
    /// `loadedKeyRef`: the model whose saved numbers the fields were filled from.
    pub loaded_key: Option<String>,
    pub error: Option<String>,
    /// True while a compaction budget save or reset is in flight.
    pub budget_saving: bool,
    pub focused: Option<&'static str>,
    /// Which select dropdown menu on the page is currently open.
    pub open_menu: Option<&'static str>,
    /// Highlighted row inside the open select dropdown menu.
    pub menu_highlight: Option<usize>,
    /// Which InfoHint tooltip on the page is open (`COMPACTION_HINT_KEY`, `USAGE_HINT_KEY`, `SPENDING_HINT_KEY`).
    pub open_hint: Option<&'static str>,
    /// Serialized limits save queue: `(patch, failure_message)` waiting after the active save.
    pub limits_queue: Vec<(Value, String)>,
    /// Whether a `Limits` lane save is currently in flight.
    pub limits_in_flight: Option<String>,
    /// Optimistic overrides for the `Limits` lane while saves are in flight.
    pub limits_optimistic: Object,
    /// Optimistic value for `compactionEngine` while its save is in flight.
    pub engine_optimistic: Option<String>,
    /// Failure message for an in-flight `CompactionEngine` save.
    pub engine_failure: Option<String>,
    /// Optimistic value for `cacheWarmingEnabled` while its save is in flight.
    pub warming_optimistic: Option<bool>,
    /// Failure message for an in-flight `CacheWarming` save.
    pub warming_failure: Option<String>,
    /// Optimistic value for `longPromptCacheRetention` while its save is in flight.
    pub hour_optimistic: Option<bool>,
    /// Failure message for an in-flight `CacheHour` save.
    pub hour_failure: Option<String>,
    /// Last patch sent on each lane so `finish_save` can retain/retry failures in the shared banner.
    pub limits_patch: Option<Value>,
    pub engine_patch: Option<Value>,
    pub warming_patch: Option<Value>,
    pub hour_patch: Option<Value>,
}

/// The stored settings object, overlaid with any in-flight optimistic values.
fn effective_settings(host: &dyn SettingsHost) -> Object {
    let mut obj = host.app_settings().map(|s| s.to_object()).unwrap_or_default();
    let ui = &host.settings_ui().limits;
    for (k, v) in &ui.limits_optimistic {
        obj.insert(k.clone(), v.clone());
    }
    if let Some(engine) = &ui.engine_optimistic {
        obj.insert("compactionEngine", Value::from(engine.as_str()));
    }
    if let Some(warming) = ui.warming_optimistic {
        obj.insert("cacheWarmingEnabled", Value::Bool(warming));
    }
    if let Some(hour) = ui.hour_optimistic {
        obj.insert("longPromptCacheRetention", Value::Bool(hour));
    }
    obj
}

/// `settings.compactionModelOverrides ?? {}` as `(key, reserveTokens, keepRecentTokens)`, in
/// stored order.
pub fn saved_budgets(settings: &Object) -> Vec<(String, Option<f64>, Option<f64>)> {
    let Some(raw) = settings.get("compactionModelOverrides") else {
        return Vec::new();
    };
    let Ok(parsed) = parse_compaction_model_overrides(raw) else {
        return Vec::new();
    };
    parsed.into_iter().map(|(key, budget)| (key, budget.reserve_tokens, budget.keep_recent_tokens)).collect()
}

/// Exact model suggestions (`saved keys` + connected providers' `providerId/model` keys, deduped in order).
pub fn model_budget_suggestions(host: &dyn SettingsHost) -> Vec<String> {
    let settings = effective_settings(host);
    let mut out = Vec::new();
    for (key, _, _) in saved_budgets(&settings) {
        if !out.contains(&key) {
            out.push(key);
        }
    }
    for provider in &host.limits_providers().unwrap_or_default() {
        for model in &provider.models {
            let key = format!("{}/{model}", provider.id);
            if !out.contains(&key) {
                out.push(key);
            }
        }
    }
    out
}

fn token_text(n: Option<f64>) -> String {
    n.map(|n| format!("{n}")).unwrap_or_default()
}

/// `choose(key)`: picking a model with a saved budget fills its numbers; moving off a loaded
/// model clears them, while numbers typed for a new entry are kept.
pub fn choose_budget_model(host: &mut dyn SettingsHost, key: &str) {
    let saved = saved_budgets(&effective_settings(host));
    let ui = &mut host.settings_ui_mut().limits;
    if ui.model.text != key {
        ui.model = TextEdit::new(key);
    }
    if let Some((_, reserve, recent)) = saved.iter().find(|(k, _, _)| k == key) {
        ui.reserved = TextEdit::new(token_text(*reserve));
        ui.recent = TextEdit::new(token_text(*recent));
        ui.loaded_key = Some(key.to_owned());
    } else if ui.loaded_key.is_some() {
        ui.reserved = TextEdit::new("");
        ui.recent = TextEdit::new("");
        ui.loaded_key = None;
    }
    ui.error = None;
}

/// JavaScript `Number(text)` for a trimmed, non-empty field.
fn js_number(text: &str) -> f64 {
    text.trim().parse::<f64>().unwrap_or(f64::NAN)
}

/// `save(reset)` for `CompactionBudgetSettings`.
pub fn save_budget(host: &mut dyn SettingsHost, reset: bool) {
    // `defaultOpen` already opened the form for the saved overrides; resetting the last one keeps it open.
    sync_disclosure(host);
    let (key, reserve, recent) = {
        let ui = &host.settings_ui().limits;
        (aiden_shared::js::trim(&ui.model.text).to_owned(), ui.reserved.text.clone(), ui.recent.text.clone())
    };
    let mut budget = Object::new();
    if !aiden_shared::js::trim(&reserve).is_empty() {
        budget.insert("reserveTokens", Value::Number(js_number(&reserve)));
    }
    if !aiden_shared::js::trim(&recent).is_empty() {
        budget.insert("keepRecentTokens", Value::Number(js_number(&recent)));
    }
    let mut check = Object::new();
    check.insert(key.clone(), Value::Object(if reset { Object::new() } else { budget.clone() }));
    if let Err(err) = parse_compaction_model_overrides(&Value::Object(check)) {
        host.settings_ui_mut().limits.error = Some(err.to_string());
        return;
    }
    let stored = if reset || budget.is_empty() { None } else { Some(&budget) };
    host.settings_ui_mut().limits.budget_saving = true;
    let res = host.set_compaction_model_budget(&key, stored);
    host.settings_ui_mut().limits.budget_saving = false;
    match res {
        Ok(()) => {
            let ui = &mut host.settings_ui_mut().limits;
            if reset {
                ui.reserved = TextEdit::new("");
                ui.recent = TextEdit::new("");
                ui.loaded_key = None;
            } else {
                ui.loaded_key = if budget.is_empty() { None } else { Some(key) };
            }
            ui.error = None;
        }
        Err(err) => host.settings_ui_mut().limits.error = Some(err),
    }
}

/// Starts a save on `lane`, showing the change optimistically at once.
fn start_save(host: &mut dyn SettingsHost, lane: LimitsSaveLane, patch: Value, failure: &str) {
    match lane {
        LimitsSaveLane::Limits => {
            if let Some(obj) = patch.as_object() {
                let ui = &mut host.settings_ui_mut().limits;
                for (k, v) in obj {
                    ui.limits_optimistic.insert(k.clone(), v.clone());
                }
                if ui.limits_in_flight.is_some() {
                    ui.limits_queue.push((patch, failure.to_owned()));
                    return;
                }
                ui.limits_in_flight = Some(failure.to_owned());
                ui.limits_patch = Some(patch.clone());
            }
            if let Some(result) = host.start_limits_save(&patch, lane) {
                finish_save(host, lane, result);
            }
        }
        LimitsSaveLane::CompactionEngine => {
            if let Some(v) = patch.get("compactionEngine").and_then(Value::as_str) {
                let ui = &mut host.settings_ui_mut().limits;
                ui.engine_optimistic = Some(v.to_owned());
                ui.engine_failure = Some(failure.to_owned());
                ui.engine_patch = Some(patch.clone());
            }
            if let Some(result) = host.start_limits_save(&patch, lane) {
                finish_save(host, lane, result);
            }
        }
        LimitsSaveLane::CacheWarming => {
            if let Some(v) = patch.get("cacheWarmingEnabled").and_then(Value::as_bool) {
                let ui = &mut host.settings_ui_mut().limits;
                ui.warming_optimistic = Some(v);
                ui.warming_failure = Some(failure.to_owned());
                ui.warming_patch = Some(patch.clone());
            }
            if let Some(result) = host.start_limits_save(&patch, lane) {
                finish_save(host, lane, result);
            }
        }
        LimitsSaveLane::CacheHour => {
            if let Some(v) = patch.get("longPromptCacheRetention").and_then(Value::as_bool) {
                let ui = &mut host.settings_ui_mut().limits;
                ui.hour_optimistic = Some(v);
                ui.hour_failure = Some(failure.to_owned());
                ui.hour_patch = Some(patch.clone());
            }
            if let Some(result) = host.start_limits_save(&patch, lane) {
                finish_save(host, lane, result);
            }
        }
    }
}

fn record_lane_outcome(
    host: &mut dyn SettingsHost,
    patch: Option<Value>,
    failure: Option<String>,
    result: Result<(), String>,
) {
    let Some(patch) = patch else { return };
    let msg = failure.unwrap_or_else(|| "Changes could not be saved.".to_owned());
    let _ = host.settings_ui_mut().save_state_mut("limits").save_with(
        patch,
        msg,
        crate::save_banner::SaveOptions::default(),
        |_| result.clone(),
    );
}

/// Settles an in-flight save on `lane` (called synchronously by [`start_save`] when the host
/// answers immediately, or by a test / async host when a held save completes).
pub fn finish_save(host: &mut dyn SettingsHost, lane: LimitsSaveLane, result: Result<(), String>) {
    match lane {
        LimitsSaveLane::Limits => {
            let (failure, patch) = {
                let ui = &mut host.settings_ui_mut().limits;
                (ui.limits_in_flight.take(), ui.limits_patch.take())
            };
            record_lane_outcome(host, patch, failure, result);
            let next = {
                let ui = &mut host.settings_ui_mut().limits;
                if ui.limits_queue.is_empty() {
                    ui.limits_optimistic = Object::new();
                    None
                } else {
                    let (patch, msg) = ui.limits_queue.remove(0);
                    ui.limits_in_flight = Some(msg);
                    ui.limits_patch = Some(patch.clone());
                    Some(patch)
                }
            };
            if let Some(patch) = next
                && let Some(res) = host.start_limits_save(&patch, LimitsSaveLane::Limits)
            {
                finish_save(host, LimitsSaveLane::Limits, res);
            }
        }
        LimitsSaveLane::CompactionEngine => {
            let (failure, patch) = {
                let ui = &mut host.settings_ui_mut().limits;
                ui.engine_optimistic = None;
                (ui.engine_failure.take(), ui.engine_patch.take())
            };
            record_lane_outcome(host, patch, failure, result);
        }
        LimitsSaveLane::CacheWarming => {
            let (failure, patch) = {
                let ui = &mut host.settings_ui_mut().limits;
                ui.warming_optimistic = None;
                (ui.warming_failure.take(), ui.warming_patch.take())
            };
            record_lane_outcome(host, patch, failure, result);
        }
        LimitsSaveLane::CacheHour => {
            let (failure, patch) = {
                let ui = &mut host.settings_ui_mut().limits;
                ui.hour_optimistic = None;
                (ui.hour_failure.take(), ui.hour_patch.take())
            };
            record_lane_outcome(host, patch, failure, result);
        }
    }
}

/// Syncs `budgets_auto_opened` when overrides load after mount (mirrors React's `SettingsDisclosure`
/// `defaultOpen` effect: opens once saved overrides appear unless the user toggled it, and stays
/// open if the last override is later reset).
pub fn sync_disclosure(host: &mut dyn SettingsHost) {
    let has_saved = !saved_budgets(&effective_settings(host)).is_empty();
    if has_saved {
        host.settings_ui_mut().limits.budgets_auto_opened = true;
    }
}

fn hint_button<H: SettingsHost + 'static>(
    host: &H,
    key: &'static str,
    topic: &'static str,
    body: &'static str,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let open = host.settings_ui().limits.open_hint == Some(key);
    let trigger = info_hint_trigger(key, topic, open, p).on_press(move |s: &mut H| {
        let slot = &mut s.settings_ui_mut().limits.open_hint;
        *slot = if *slot == Some(key) { None } else { Some(key) };
    });
    let mut wrap = row().items_center().child(trigger);
    if open {
        wrap = wrap.child(info_hint_content(&format!("{key}-tip"), key, body, &look.m, p, t));
    }
    wrap
}

#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
fn budget_input<H: SettingsHost + 'static>(
    key: &'static str,
    role: &'static str,
    label: &str,
    edit: &TextEdit,
    access: fn(&mut H) -> &mut TextEdit,
    placeholder: &str,
    focused: bool,
    disabled: bool,
    on_change: Option<fn(&mut H, &mut Tx)>,
    range: Option<(f64, f64)>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut entry = text_input(edit, t.regular)
        .no_focus_ring()
        .on_focus_change(move |s: &mut H, on: bool, _tx: &mut Tx| {
            if on {
                s.settings_ui_mut().limits.focused = Some(key);
            } else if s.settings_ui().limits.focused == Some(key) {
                s.settings_ui_mut().limits.focused = None;
            }
        })
        .key(key)
        .role(role)
        .label(label.to_owned())
        .single_line()
        .placeholder(placeholder.to_owned(), p.text2)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .on_edit(access);
    if disabled {
        entry = entry.disabled(true);
    }
    if let Some(change) = on_change {
        entry = entry.on_input_change(change);
    }
    // `type="number" min max step={1}`.
    if let Some((min, max)) = range {
        let now = js_number(&edit.text);
        entry = entry.range_value(if now.is_finite() { now } else { min }, min, max).range_step(1.0);
    }
    row()
        .key(format!("{key}-shell"))
        .items_center()
        .w_full()
        .h(32.0)
        .px(12.0)
        .radius(RADII.control)
        .border(1.0, p.border_field)
        .hover_border(hover_border(p))
        .fill(if focused { p.control } else { p.input })
        .focus_within_flat()
        .child(entry)
}

fn automatic_compaction_group<H: SettingsHost + 'static>(host: &H, settings: &Object, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let engine = compaction_engine_from(settings.get("compactionEngine"));
    let cards: Vec<ChoiceCard> = ENGINES
        .iter()
        .map(|(value, title, description)| ChoiceCard {
            value: (*value).to_owned(),
            title: (*title).to_owned(),
            description: (*description).to_owned(),
            badge: None,
        })
        .collect();
    let note = |s: &str| text(s.to_owned()).font(t.small).color(p.text2).px(16.0).pb(16.0).wrap();
    let radios = col().padding(8.0).child(radio_cards(
        "limits-compaction-engine",
        "Automatic compaction engine",
        &cards,
        engine.as_str(),
        |s: &mut H, value: &str| {
            let next = CompactionEngine::parse(value).unwrap_or_default();
            start_save(
                s,
                LimitsSaveLane::CompactionEngine,
                aiden_json::json!({ "compactionEngine": next.as_str() }),
                "Couldn't update automatic compaction.",
            );
        },
        p,
        t,
    ));
    let hint = hint_button(
        host,
        COMPACTION_HINT_KEY,
        "automatic compaction",
        "Applies to new runs and /compact. Try /compact-LLM or /compact-VCC in an idle chat for a one-time override.",
        look,
    );
    settings_group(
        "limits-automatic-compaction",
        "Automatic compaction",
        Some(hint),
        vec![
            col()
                .w_full()
                .child(radios)
                .child(note("Local compaction can omit details, which Aiden can retrieve from the current chat. That context may be sent to your chat model when the conversation continues. Current-chat recall works even when Memory is off."))
                .child(note("When you come back to a chat over 100K tokens after its prompt cache expired, pi-vcc compacts it right away. With LLM Compaction, Aiden asks “Compact first?” instead, since summarizing uses model tokens.")),
        ],
        look,
    )
}

fn prompt_cache_groups<H: SettingsHost + 'static>(host: &H, settings: &Object, look: &Look) -> [El; 2] {
    let (p, t) = (&look.p, &look.t);
    let settings_loading = host.app_settings().is_none() && !host.limits_settings_error();
    let providers_loading = host.limits_providers().is_none() && !host.limits_providers_error();
    let warming = settings.get("cacheWarmingEnabled").and_then(Value::as_bool) == Some(true);
    let keeps_hour = settings.get("longPromptCacheRetention").and_then(Value::as_bool) == Some(true);
    let hour_available = host
        .limits_providers()
        .unwrap_or_default()
        .iter()
        .any(|provider| LONG_PROMPT_CACHE_PROVIDER_IDS.contains(&provider.id.as_str()));
    let warming_disabled = settings_loading || host.settings_ui().limits.warming_optimistic.is_some();
    let mut warming_sw = switch(
        CACHE_WARMING_KEY,
        "Warm prompt caches during active chats",
        warming,
        move |s: &mut H| {
            if warming_disabled {
                return;
            }
            start_save(
                s,
                LimitsSaveLane::CacheWarming,
                aiden_json::json!({ "cacheWarmingEnabled": !warming }),
                "Couldn’t update cache warming.",
            );
        },
        p,
    );
    if warming_disabled {
        warming_sw = warming_sw.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true);
    }
    let warming_row = field(
        "limits-cache-warming-row",
        "Warm caches during active chats",
        Some(
            "Optional paid one-token requests keep an eligible provider cache warm during long agent runs in Aiden Agent, and for a little while after a reply while the chat stays open. Off by default.",
        ),
        warming_sw,
        FieldLayout::Trailing,
        look,
    );
    let warming_note = text("Only refreshes when provider-reported usage and known pricing estimate at least $0.05 in savings. Charges appear in Usage. A run stops warming after one hour, on cancellation, or when switched off. After a reply it refreshes at most three times, within 30 minutes, and stops once you leave the chat or close its window; a chat whose cache is kept for an hour needs no refresh then. Does not warm Bots, scheduled tasks, or subagents.")
        .font(t.small)
        .color(p.text2)
        .px(16.0)
        .pb(16.0)
        .wrap();
    let hour_description = if hour_available {
        "Anthropic and Amazon Bedrock (newer Claude models) can keep a chat’s cache for an hour instead of five minutes. Writing it costs twice the input price on Anthropic, instead of 1.25 times for the five-minute cache, so it pays off when you come back to chats within the hour. Off by default; side questions keep the default."
    } else if keeps_hour {
        "On, but paused: add Anthropic or Amazon Bedrock in Providers to use it. Other providers keep their own cache lifetime."
    } else {
        "Available with Anthropic or Amazon Bedrock. Add one in Providers to choose an hour-long cache."
    };
    let hour_disabled = settings_loading
        || providers_loading
        || host.settings_ui().limits.hour_optimistic.is_some()
        || (!hour_available && !keeps_hour);
    let mut hour_switch = switch(
        CACHE_HOUR_KEY,
        "Keep chat caches for an hour",
        keeps_hour,
        move |s: &mut H| {
            if hour_disabled {
                return;
            }
            start_save(
                s,
                LimitsSaveLane::CacheHour,
                aiden_json::json!({ "longPromptCacheRetention": !keeps_hour }),
                "Couldn’t update how long caches are kept.",
            );
        },
        p,
    );
    if hour_disabled {
        hour_switch = hour_switch.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true);
    }
    [
        settings_group(
            "limits-prompt-cache",
            "Prompt cache",
            None,
            vec![col().w_full().child(warming_row).child(warming_note)],
            look,
        ),
        settings_group(
            "limits-cache-lifetime",
            "Cache lifetime",
            None,
            vec![field(
                "limits-cache-hour-row",
                "Keep chat caches for an hour",
                Some(hour_description),
                hour_switch,
                FieldLayout::Trailing,
                look,
            )],
            look,
        ),
    ]
}

/// The `CompactionBudgetSettings` disclosure (`compaction-budget-settings.tsx`).
pub fn compaction_budget_group<H: SettingsHost + 'static>(host: &H, settings: &Object, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().limits;
    let saved = saved_budgets(settings);
    let summary = match saved.len() {
        0 => "No overrides · models use automatic defaults".to_owned(),
        1 => "1 model has a saved budget".to_owned(),
        n => format!("{n} models have a saved budget"),
    };
    let open = ui.budgets_open.unwrap_or(!saved.is_empty() || ui.budgets_auto_opened);
    let saving = ui.budget_saving;
    let disabled = saving || (host.app_settings().is_none() && !host.limits_settings_error());
    let no_model = aiden_shared::js::trim(&ui.model.text).is_empty();

    let reserve_default = aiden_shared::js::locale_integer(DEFAULT_COMPACTION_RESERVE_TOKENS);
    let recent_default = aiden_shared::js::locale_integer(DEFAULT_COMPACTION_KEEP_RECENT_TOKENS);
    let model_row = field(
        "limits-budget-model-row",
        "Model",
        Some("Choose or enter an exact provider/model. Models with no override keep automatic defaults."),
        budget_input::<H>(
            BUDGET_MODEL_KEY,
            "combobox",
            "Model for compaction budget",
            &ui.model,
            |s| &mut s.settings_ui_mut().limits.model,
            "openai/gpt-6-sol",
            ui.focused == Some(BUDGET_MODEL_KEY),
            disabled,
            Some(|s: &mut H, _tx: &mut Tx| {
                let key = s.settings_ui().limits.model.text.clone();
                choose_budget_model(s, &key);
            }),
            None,
            look,
        ),
        FieldLayout::Split,
        look,
    );
    let reserve_row = field(
        "limits-budget-reserved-row",
        "Reserved tokens",
        Some(&format!("Space for the compaction summary. Leave blank for {reserve_default} tokens.")),
        budget_input::<H>(
            BUDGET_RESERVED_KEY,
            "spinbutton",
            "Compaction reserved tokens",
            &ui.reserved,
            |s| &mut s.settings_ui_mut().limits.reserved,
            &format!("{DEFAULT_COMPACTION_RESERVE_TOKENS}"),
            ui.focused == Some(BUDGET_RESERVED_KEY),
            disabled,
            None,
            Some((2.0, BUDGET_TOKENS_MAX)),
            look,
        ),
        FieldLayout::Split,
        look,
    );
    let recent_row = field(
        "limits-budget-recent-row",
        "Recent tokens",
        Some(&format!(
            "Recent conversation to retain. Leave blank for {recent_default} tokens; zero allows summarizing all older context."
        )),
        budget_input::<H>(
            BUDGET_RECENT_KEY,
            "spinbutton",
            "Compaction recent tokens",
            &ui.recent,
            |s| &mut s.settings_ui_mut().limits.recent,
            &format!("{DEFAULT_COMPACTION_KEEP_RECENT_TOKENS}"),
            ui.focused == Some(BUDGET_RECENT_KEY),
            disabled,
            None,
            Some((0.0, BUDGET_TOKENS_MAX)),
            look,
        ),
        FieldLayout::Split,
        look,
    );

    let mut footer = col().w_full().gap(12.0).px(16.0).pb(16.0).child(
        text("Applies to new runs and manual compaction, including subagents using this model. Budgets are reduced to fit small model windows. Request safety reserves still apply.")
            .font(t.small)
            .color(p.text2)
            .wrap(),
    );
    if let Some(error) = &ui.error {
        footer = footer.child(
            text(error.clone())
                .key("limits-budget-error")
                .role("alert")
                .label(error.clone())
                .font(t.small)
                .color(p.status(Tone::Red).ink)
                .wrap(),
        );
    }
    footer = footer.child(
        row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .child(
                Button::new("limits-reset-budget", "Reset model")
                    .size(Size::Small)
                    .variant(Variant::Muted)
                    .disabled(disabled || no_model)
                    .on_press(|s: &mut H, _tx: &mut Tx| save_budget(s, true))
                    .build(p, t),
            )
            .child(
                Button::new("limits-save-budget", if saving { "Saving\u{2026}" } else { "Save budget" })
                    .size(Size::Small)
                    .disabled(disabled || no_model)
                    .on_press(|s: &mut H, _tx: &mut Tx| save_budget(s, false))
                    .build(p, t),
            ),
    );
    if !saved.is_empty() {
        let mut chips = row().key("limits-saved-budgets").role("group").label("Saved model budgets").wrap().gap(8.0);
        for (key, _, _) in &saved {
            let chosen = key.clone();
            chips = chips.child(
                Button::new(format!("limits-saved-{key}"), key.clone())
                    .size(Size::Small)
                    .variant(Variant::Muted)
                    .disabled(disabled)
                    .on_press(move |s: &mut H, _tx: &mut Tx| choose_budget_model(s, &chosen))
                    .build(p, t),
            );
        }
        footer = footer.child(chips);
    }

    let mut body = col().w_full().child(model_row);
    if let Some(list) = model_suggestion_list(host, look) {
        body = body.child(list);
    }
    let body = body.child(reserve_row).child(recent_row).child(footer);
    settings_disclosure(
        BUDGETS_KEY,
        "Model compaction budgets",
        Some(&summary),
        None,
        open,
        body,
        move |s: &mut H| s.settings_ui_mut().limits.budgets_open = Some(!open),
        Chrome::Settings,
        p,
        t,
    )
}

/// The model input's `<datalist>`: exact `provider/model` keys offered while the field has focus,
/// narrowed to those containing the typed text (Chromium's datalist matching).
fn model_suggestion_list<H: SettingsHost + 'static>(host: &H, look: &Look) -> Option<El> {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().limits;
    if ui.focused != Some(BUDGET_MODEL_KEY) {
        return None;
    }
    let typed = aiden_shared::js::trim(&ui.model.text).to_lowercase();
    let matches: Vec<String> = model_budget_suggestions(host)
        .into_iter()
        .filter(|key| key.to_lowercase().contains(&typed) && *key != ui.model.text)
        .collect();
    if matches.is_empty() {
        return None;
    }
    let mut list = col()
        .key(BUDGET_SUGGESTIONS_KEY)
        .role("listbox")
        .label("Model for compaction budget")
        .w_full()
        .gap(2.0)
        .padding(4.0)
        .radius(RADII.menu)
        .fill(p.popover);
    for key in matches {
        let chosen = key.clone();
        list = list.child(
            row()
                .key(format!("{BUDGET_SUGGESTIONS_KEY}-{key}"))
                .role("option")
                .label(key.clone())
                .px(8.0)
                .py(6.0)
                .radius(RADII.control)
                .hover_fill(p.control)
                .on_press(move |s: &mut H| choose_budget_model(s, &chosen))
                .child(text(key).font(t.small).color(p.text)),
        );
    }
    Some(col().w_full().px(16.0).pb(12.0).child(list))
}

fn wait_label(hours: i64) -> &'static str {
    match hours {
        0 => "Don’t wait",
        1 => "Up to 1 hour",
        6 => "Up to 6 hours",
        12 => "Up to 12 hours",
        24 => "Up to 24 hours",
        _ => "Up to 6 hours",
    }
}

type SelectCallback<H> = Rc<dyn Fn(&mut H, &str, &mut Tx)>;

#[allow(clippy::too_many_arguments)]
fn limits_select<H: SettingsHost + 'static>(
    host: &H,
    key: &'static str,
    aria_label: &str,
    current_label: &str,
    disabled: bool,
    entries: Vec<MenuEntry>,
    on_select: SelectCallback<H>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let open = !disabled && host.settings_ui().limits.open_menu == Some(key);
    let trigger = select_trigger(
        key,
        aria_label,
        current_label,
        open,
        (SelectSize::Small, disabled),
        move |s: &mut H| {
            if disabled {
                return;
            }
            let ui = &mut s.settings_ui_mut().limits;
            ui.open_menu = if ui.open_menu == Some(key) { None } else { Some(key) };
            ui.menu_highlight = None;
        },
        p,
        t,
    )
    .min_w(0.0);
    // React: `<SelectTrigger className="justify-self-end @[540px]:max-w-48">`; the trigger is
    // `w-full min-w-0`, so a long label truncates inside the 192 px cap instead of widening the
    // field (the Linux face measures a longer model label and the row overflowed the page).
    let mut control = row().w(192.0).min_w(0.0).justify_end().child(trigger.grow(1.0));
    if open {
        control = control.child(menu(
            &format!("{key}-menu"),
            key,
            &entries,
            host.settings_ui().limits.menu_highlight,
            MenuHandlers {
                select: on_select,
                highlight: Rc::new(|s: &mut H, row: Option<usize>| s.settings_ui_mut().limits.menu_highlight = row),
                dismiss: Box::new(|s: &mut H, _tx: &mut Tx| {
                    let ui = &mut s.settings_ui_mut().limits;
                    ui.open_menu = None;
                    ui.menu_highlight = None;
                }),
            },
            &look.m,
            p,
            t,
        ));
    }
    control
}

fn usage_limits_group<H: SettingsHost + 'static>(host: &H, settings: &Object, look: &Look) -> El {
    let locked = host.app_settings().is_none();
    let stored = settings.get("usageLimitWaitHours");
    let wait_hours = match stored {
        Some(v) if is_usage_limit_wait_hours(v) => v.as_i64().unwrap_or(DEFAULT_USAGE_LIMIT_WAIT_HOURS),
        _ => DEFAULT_USAGE_LIMIT_WAIT_HOURS,
    };
    let entries: Vec<MenuEntry> = USAGE_LIMIT_WAIT_HOURS
        .iter()
        .map(|&hours| MenuEntry::Radio {
            item: MenuItem::new(&hours.to_string(), wait_label(hours)),
            checked: hours == wait_hours,
        })
        .collect();
    let select = limits_select(
        host,
        WAIT_HOURS_KEY,
        "Longest wait for a usage limit",
        wait_label(wait_hours),
        locked,
        entries,
        Rc::new(move |s: &mut H, id: &str, tx: &mut Tx| {
            let ui = &mut s.settings_ui_mut().limits;
            ui.open_menu = None;
            ui.menu_highlight = None;
            tx.focus(WAIT_HOURS_KEY, true);
            if let Ok(hours) = id.parse::<i64>()
                && USAGE_LIMIT_WAIT_HOURS.contains(&hours)
                && hours != wait_hours
            {
                start_save(
                    s,
                    LimitsSaveLane::Limits,
                    aiden_json::json!({ "usageLimitWaitHours": hours }),
                    "Couldn’t change how long Aiden waits.",
                );
            }
        }),
        look,
    );
    let hint = hint_button(
        host,
        USAGE_HINT_KEY,
        "usage limits",
        "Aiden tries once when the limit resets, then lets waiting replies go one at a time. Weekly caps and billing problems fail right away.",
        look,
    );
    settings_group(
        "limits-usage",
        "Usage limits",
        Some(hint),
        vec![field(
            "limits-usage-wait-row",
            "Wait for a limit to clear",
            Some(
                "When a provider’s rate limit or plan limit turns a reply away before it starts, Aiden waits and sends it again with the same model. Chats, Bots and routines all wait.",
            ),
            select,
            FieldLayout::Split,
            look,
        )],
        look,
    )
}

#[derive(Clone, Copy)]
enum SpendingField {
    Chat,
    BotMonth,
    RoutineRun,
}

#[allow(clippy::too_many_arguments)]
fn spending_amount_select<H: SettingsHost + 'static>(
    host: &H,
    key: &'static str,
    aria_label: &str,
    amount: Option<f64>,
    limits: SpendingLimitsSettings,
    which: SpendingField,
    locked: bool,
    look: &Look,
) -> El {
    let mut amounts: Vec<f64> = SPENDING_LIMIT_PRESETS_USD.to_vec();
    if let Some(current) = amount
        && current.is_finite()
        && current > 0.0
        && !amounts.iter().any(|&a| (a - current).abs() < f64::EPSILON)
    {
        amounts.push(current);
        amounts.sort_by(f64::total_cmp);
    }
    let current_label = amount.map_or_else(|| "No limit".to_owned(), format_usd);
    let mut entries = Vec::with_capacity(amounts.len() + 1);
    entries.push(MenuEntry::Radio { item: MenuItem::new("none", "No limit"), checked: amount.is_none() });
    for preset in amounts {
        entries.push(MenuEntry::Radio {
            item: MenuItem::new(&format!("{preset}"), &format_usd(preset)),
            checked: amount.is_some_and(|a| (a - preset).abs() < f64::EPSILON),
        });
    }
    limits_select(
        host,
        key,
        aria_label,
        &current_label,
        locked,
        entries,
        Rc::new(move |s: &mut H, id: &str, tx: &mut Tx| {
            let ui = &mut s.settings_ui_mut().limits;
            ui.open_menu = None;
            ui.menu_highlight = None;
            tx.focus(key, true);
            let mut next = limits;
            let parsed = if id == "none" { None } else { id.parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0) };
            match which {
                SpendingField::Chat => next.chat_usd = parsed,
                SpendingField::BotMonth => next.bot_month_usd = parsed,
                SpendingField::RoutineRun => next.routine_run_usd = parsed,
            }
            start_save(
                s,
                LimitsSaveLane::Limits,
                aiden_json::json!({ "spendingLimits": next.to_value() }),
                "Couldn’t change the spending limit.",
            );
        }),
        look,
    )
}

fn spending_limits_group<H: SettingsHost + 'static>(host: &H, settings: &Object, look: &Look) -> Option<El> {
    let locked = host.app_settings().is_none();
    let limits = settings.get("spendingLimits").and_then(parse_spending_limits_settings).unwrap_or_default();
    let month_start_day = limits.month_start_day.unwrap_or(DEFAULT_SPENDING_MONTH_START_DAY);
    let provider_fields: Vec<SpendingProviderFields> = host
        .limits_providers()
        .unwrap_or_default()
        .iter()
        .map(|provider| SpendingProviderFields {
            id: provider.id.clone(),
            base_url: provider.base_url.clone(),
            deployment: provider.deployment.clone(),
            has_key: Some(provider.has_key),
            credential_type: provider.credential_type.clone(),
        })
        .collect();
    let show_spending = host.limits_providers_error()
        || host.limits_settings_error()
        || metered_provider_connected(&provider_fields)
        || any_spending_limit_set(&limits);
    let nothing_costs = !show_spending && host.limits_providers().is_some() && host.app_settings().is_some();

    if show_spending {
        let day_entries: Vec<MenuEntry> = (1..=SPENDING_MONTH_START_DAY_MAX)
            .map(|day| MenuEntry::Radio {
                item: MenuItem::new(&day.to_string(), &format!("The {}", ordinal_day(day))),
                checked: day == month_start_day,
            })
            .collect();
        let month_select = limits_select(
            host,
            MONTH_START_DAY_KEY,
            "The day a Bot’s month starts",
            &format!("The {}", ordinal_day(month_start_day)),
            locked,
            day_entries,
            Rc::new(move |s: &mut H, id: &str, tx: &mut Tx| {
                let ui = &mut s.settings_ui_mut().limits;
                ui.open_menu = None;
                ui.menu_highlight = None;
                tx.focus(MONTH_START_DAY_KEY, true);
                if let Ok(day) = id.parse::<i64>()
                    && (1..=SPENDING_MONTH_START_DAY_MAX).contains(&day)
                {
                    let mut next = limits;
                    next.month_start_day = (day != DEFAULT_SPENDING_MONTH_START_DAY).then_some(day);
                    start_save(
                        s,
                        LimitsSaveLane::Limits,
                        aiden_json::json!({ "spendingLimits": next.to_value() }),
                        "Couldn’t change when a Bot’s month starts.",
                    );
                }
            }),
            look,
        );
        let hint = hint_button(
            host,
            SPENDING_HINT_KEY,
            "spending limits",
            "Only API key requests count; sign-ins and local models are $0. At a limit, the reply finishes its step and stops until you allow more.",
            look,
        );
        return Some(settings_group(
            "limits-spending",
            "Spending limits",
            Some(hint),
            vec![
                field(
                    "limits-spending-chat-row",
                    "Each chat",
                    Some("The whole chat, with the helpers it starts."),
                    spending_amount_select(
                        host,
                        CHAT_LIMIT_KEY,
                        "Spending limit for each chat",
                        limits.chat_usd,
                        limits,
                        SpendingField::Chat,
                        locked,
                        look,
                    ),
                    FieldLayout::Split,
                    look,
                ),
                field(
                    "limits-spending-bot-month-row",
                    "Each Bot, per month",
                    Some("A Bot can set its own limit on its Profile."),
                    spending_amount_select(
                        host,
                        BOT_MONTH_LIMIT_KEY,
                        "Spending limit for each Bot per month",
                        limits.bot_month_usd,
                        limits,
                        SpendingField::BotMonth,
                        locked,
                        look,
                    ),
                    FieldLayout::Split,
                    look,
                ),
                field(
                    "limits-spending-routine-run-row",
                    "Each routine run",
                    Some("Also counts toward its Bot’s month."),
                    spending_amount_select(
                        host,
                        ROUTINE_RUN_LIMIT_KEY,
                        "Spending limit for each routine run",
                        limits.routine_run_usd,
                        limits,
                        SpendingField::RoutineRun,
                        locked,
                        look,
                    ),
                    FieldLayout::Split,
                    look,
                ),
                field(
                    "limits-spending-month-start-row",
                    "A Bot’s month starts on",
                    None,
                    month_select,
                    FieldLayout::Split,
                    look,
                ),
            ],
            look,
        ));
    }

    if nothing_costs {
        let computer = computer_noun(host);
        return Some(settings_group(
            "limits-spending",
            "Spending limits",
            None,
            vec![field(
                "limits-spending-empty-row",
                "Nothing here costs money yet",
                Some(&format!(
                    "Sign-ins and models on this {computer} are $0. Spending limits appear once you add a provider with an API key."
                )),
                el(),
                FieldLayout::Trailing,
                look,
            )],
            look,
        ));
    }

    None
}

/// The body of Settings → Context & Limits.
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let settings = effective_settings(host);
    let [prompt_cache, cache_lifetime] = prompt_cache_groups(host, &settings, look);
    let mut root = col()
        .key(PAGE_KEY)
        .w_full()
        .children(crate::save_banner::save_banner::<H>(host, "limits", 28.0, look))
        .child(automatic_compaction_group(host, &settings, look))
        .child(prompt_cache)
        .child(cache_lifetime)
        .child(compaction_budget_group(host, &settings, look));
    if host.limits_settings_error() {
        root = root.child(
            col().w_full().mb(28.0).child(
                callout("Couldn’t load your limits, so they can’t be changed right now.", None, Some(Tone::Red), p, t)
                    .key(LIMITS_ERROR_KEY)
                    .role("alert"),
            ),
        );
    }
    root = root.child(usage_limits_group(host, &settings, look));
    if let Some(spending) = spending_limits_group(host, &settings, look) {
        root = root.child(spending);
    }
    root
}
