//! Settings → Context & Limits (`limits-settings.tsx`): the context half
//! (`context-settings.tsx`: `AutomaticCompactionGroup`, `PromptCacheGroup`,
//! `CompactionBudgetGroup`) with its model budget editor (`compaction-budget-settings.tsx`),
//! followed by the Usage limits and Spending limits groups (`limits-settings.tsx` and
//! `spending-amount-select.tsx`).

use std::rc::Rc;

use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::{field, settings_group};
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
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, info_hint_trigger, menu};
use aiden_ui::components::settings::FieldLayout;
use aiden_ui::components::settings::{Chrome, settings_disclosure};
use rune::{El, TextEdit, Tx, col, el, row, text, text_input};

use crate::app::App;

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

/// UI state for Settings → Context & Limits (the React component's local state).
#[derive(Debug, Clone, Default)]
pub struct LimitsSettingsUi {
    /// The disclosure's open state once toggled; `None` follows `defaultOpen` (a saved budget).
    pub budgets_open: Option<bool>,
    pub model: TextEdit,
    pub reserved: TextEdit,
    pub recent: TextEdit,
    /// `loadedKeyRef`: the model whose saved numbers the fields were filled from.
    pub loaded_key: Option<String>,
    pub error: Option<String>,
    pub focused: Option<&'static str>,
    /// Which select dropdown menu on the page is currently open.
    pub open_menu: Option<&'static str>,
    /// Highlighted row inside the open select dropdown menu.
    pub menu_highlight: Option<usize>,
}

/// The stored settings object (the keys `AppSettings` keeps untyped).
fn raw_settings(s: &App) -> Object {
    s.settings.as_ref().map(|settings| settings.extra.clone()).unwrap_or_default()
}

/// `settings.compactionModelOverrides ?? {}` as `(key, reserveTokens, keepRecentTokens)`, in
/// stored order.
fn saved_budgets(settings: &Object) -> Vec<(String, Option<f64>, Option<f64>)> {
    let Some(raw) = settings.get("compactionModelOverrides") else { return Vec::new() };
    let Ok(parsed) = parse_compaction_model_overrides(raw) else { return Vec::new() };
    parsed.into_iter().map(|(key, budget)| (key, budget.reserve_tokens, budget.keep_recent_tokens)).collect()
}

fn token_text(n: Option<f64>) -> String {
    n.map(|n| format!("{n}")).unwrap_or_default()
}

/// `choose(key)`: picking a model with a saved budget fills its numbers; moving off a loaded
/// model clears them, while numbers typed for a new entry are kept.
fn choose(s: &mut App, key: &str) {
    if s.limits_ui.model.text != key {
        s.limits_ui.model = TextEdit::new(key);
    }
    let saved = saved_budgets(&raw_settings(s));
    if let Some((_, reserve, recent)) = saved.iter().find(|(k, _, _)| k == key) {
        s.limits_ui.reserved = TextEdit::new(token_text(*reserve));
        s.limits_ui.recent = TextEdit::new(token_text(*recent));
        s.limits_ui.loaded_key = Some(key.to_owned());
    } else if s.limits_ui.loaded_key.is_some() {
        s.limits_ui.reserved = TextEdit::new("");
        s.limits_ui.recent = TextEdit::new("");
        s.limits_ui.loaded_key = None;
    }
    s.limits_ui.error = None;
}

/// JavaScript `Number(text)` for a trimmed, non-empty field.
fn js_number(text: &str) -> f64 {
    text.trim().parse::<f64>().unwrap_or(f64::NAN)
}

/// `save(reset)`.
fn save(s: &mut App, reset: bool) {
    let key = aiden_shared::js::trim(&s.limits_ui.model.text).to_owned();
    let mut budget = Object::new();
    let reserve = s.limits_ui.reserved.text.clone();
    let recent = s.limits_ui.recent.text.clone();
    if !aiden_shared::js::trim(&reserve).is_empty() {
        budget.insert("reserveTokens", Value::Number(js_number(&reserve)));
    }
    if !aiden_shared::js::trim(&recent).is_empty() {
        budget.insert("keepRecentTokens", Value::Number(js_number(&recent)));
    }
    let mut check = Object::new();
    check.insert(key.clone(), Value::Object(if reset { Object::new() } else { budget.clone() }));
    if let Err(err) = parse_compaction_model_overrides(&Value::Object(check)) {
        s.limits_ui.error = Some(err.to_string());
        return;
    }
    let stored = if reset || budget.is_empty() { None } else { Some(&budget) };
    match s.services.config.set_compaction_model_budget(&key, stored) {
        Ok(_) => {
            if reset {
                s.limits_ui.reserved = TextEdit::new("");
                s.limits_ui.recent = TextEdit::new("");
                s.limits_ui.loaded_key = None;
            } else {
                s.limits_ui.loaded_key = if budget.is_empty() { None } else { Some(key) };
            }
            s.limits_ui.error = None;
            s.reload_settings();
            s.sync();
        }
        Err(err) => s.limits_ui.error = Some(err.to_string()),
    }
}

fn save_or_toast(s: &mut App, patch: Value, failure: &str) {
    if s.save_settings(&patch).is_err() {
        s.toast_error_now(failure, None);
    }
}

/// `Input` (`aiden_ui::components::field::input`) with the React element's role (`list` makes
/// it a combobox, `type="number"` a spinbutton) and `onChange`.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
fn budget_input(
    key: &'static str,
    role: &'static str,
    label: &str,
    edit: &TextEdit,
    access: fn(&mut App) -> &mut TextEdit,
    placeholder: &str,
    focused: bool,
    on_change: Option<fn(&mut App, &mut Tx)>,
    look: &aiden_feature_settings::Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut entry = text_input(edit, t.regular)
        .no_focus_ring()
        .on_focus_change(move |s: &mut App, on: bool, _tx: &mut Tx| {
            if on {
                s.limits_ui.focused = Some(key);
            } else if s.limits_ui.focused == Some(key) {
                s.limits_ui.focused = None;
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
    if let Some(change) = on_change {
        entry = entry.on_input_change(change);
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

fn automatic_compaction_group(settings: &Object, look: &aiden_feature_settings::Look) -> El {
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
        |s: &mut App, value: &str| {
            let next = CompactionEngine::parse(value).unwrap_or_default();
            save_or_toast(
                s,
                aiden_json::json!({ "compactionEngine": next.as_str() }),
                "Couldn't update automatic compaction.",
            );
        },
        p,
        t,
    ));
    settings_group(
        "limits-automatic-compaction",
        "Automatic compaction",
        Some(info_hint_trigger("limits-automatic-compaction-hint", "automatic compaction", false, p)),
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

fn prompt_cache_groups(s: &App, settings: &Object, look: &aiden_feature_settings::Look) -> [El; 2] {
    let (p, t) = (&look.p, &look.t);
    let warming = settings.get("cacheWarmingEnabled").and_then(Value::as_bool) == Some(true);
    let keeps_hour = settings.get("longPromptCacheRetention").and_then(Value::as_bool) == Some(true);
    let hour_available =
        s.providers.list.iter().any(|provider| LONG_PROMPT_CACHE_PROVIDER_IDS.contains(&provider.id.as_str()));
    let warming_row = field(
        "limits-cache-warming-row",
        "Warm caches during active chats",
        Some(
            "Optional paid one-token requests keep an eligible provider cache warm during long agent runs in Aiden Agent, and for a little while after a reply while the chat stays open. Off by default.",
        ),
        switch(
            CACHE_WARMING_KEY,
            "Warm prompt caches during active chats",
            warming,
            move |s: &mut App| {
                save_or_toast(
                    s,
                    aiden_json::json!({ "cacheWarmingEnabled": !warming }),
                    "Couldn’t update cache warming.",
                )
            },
            p,
        ),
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
    // Off with no provider to use it, it can't be turned on; once on, it can always be turned off.
    let hour_disabled = !hour_available && !keeps_hour;
    let mut hour_switch = switch(
        CACHE_HOUR_KEY,
        "Keep chat caches for an hour",
        keeps_hour,
        move |s: &mut App| {
            if hour_disabled {
                return;
            }
            save_or_toast(
                s,
                aiden_json::json!({ "longPromptCacheRetention": !keeps_hour }),
                "Couldn’t update how long caches are kept.",
            )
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

fn compaction_budget_group(s: &App, settings: &Object, look: &aiden_feature_settings::Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &s.limits_ui;
    let saved = saved_budgets(settings);
    let summary = match saved.len() {
        0 => "No overrides · models use automatic defaults".to_owned(),
        1 => "1 model has a saved budget".to_owned(),
        n => format!("{n} models have a saved budget"),
    };
    let open = ui.budgets_open.unwrap_or(!saved.is_empty());
    let no_model = aiden_shared::js::trim(&ui.model.text).is_empty();

    let reserve_default = aiden_shared::js::locale_integer(DEFAULT_COMPACTION_RESERVE_TOKENS);
    let recent_default = aiden_shared::js::locale_integer(DEFAULT_COMPACTION_KEEP_RECENT_TOKENS);
    let model_row = field(
        "limits-budget-model-row",
        "Model",
        Some("Choose or enter an exact provider/model. Models with no override keep automatic defaults."),
        budget_input(
            BUDGET_MODEL_KEY,
            "combobox",
            "Model for compaction budget",
            &ui.model,
            |s| &mut s.limits_ui.model,
            "openai/gpt-6-sol",
            ui.focused == Some(BUDGET_MODEL_KEY),
            Some(|s: &mut App, _tx: &mut Tx| {
                let key = s.limits_ui.model.text.clone();
                choose(s, &key);
            }),
            look,
        ),
        FieldLayout::Split,
        look,
    );
    let reserve_row = field(
        "limits-budget-reserved-row",
        "Reserved tokens",
        Some(&format!("Space for the compaction summary. Leave blank for {reserve_default} tokens.")),
        budget_input(
            BUDGET_RESERVED_KEY,
            "spinbutton",
            "Compaction reserved tokens",
            &ui.reserved,
            |s| &mut s.limits_ui.reserved,
            &format!("{DEFAULT_COMPACTION_RESERVE_TOKENS}"),
            ui.focused == Some(BUDGET_RESERVED_KEY),
            None,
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
        budget_input(
            BUDGET_RECENT_KEY,
            "spinbutton",
            "Compaction recent tokens",
            &ui.recent,
            |s| &mut s.limits_ui.recent,
            &format!("{DEFAULT_COMPACTION_KEEP_RECENT_TOKENS}"),
            ui.focused == Some(BUDGET_RECENT_KEY),
            None,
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
                .color(p.status(aiden_ui::pal::Tone::Red).ink)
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
                    .disabled(no_model)
                    .on_press(|s: &mut App, _tx: &mut Tx| save(s, true))
                    .build(p, t),
            )
            .child(
                Button::new("limits-save-budget", "Save budget")
                    .size(Size::Small)
                    .disabled(no_model)
                    .on_press(|s: &mut App, _tx: &mut Tx| save(s, false))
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
                    .on_press(move |s: &mut App, _tx: &mut Tx| choose(s, &chosen))
                    .build(p, t),
            );
        }
        footer = footer.child(chips);
    }

    let body = col().w_full().child(model_row).child(reserve_row).child(recent_row).child(footer);
    settings_disclosure(
        BUDGETS_KEY,
        "Model compaction budgets",
        Some(&summary),
        None,
        open,
        body,
        move |s: &mut App| s.limits_ui.budgets_open = Some(!open),
        Chrome::Settings,
        p,
        t,
    )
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

type SelectCallback = Rc<dyn Fn(&mut App, &str, &mut Tx)>;

#[allow(clippy::too_many_arguments)]
fn limits_select(
    s: &App,
    key: &'static str,
    aria_label: &str,
    current_label: &str,
    disabled: bool,
    entries: Vec<MenuEntry>,
    on_select: SelectCallback,
    look: &aiden_feature_settings::Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let open = !disabled && s.limits_ui.open_menu == Some(key);
    let trigger = select_trigger(
        key,
        aria_label,
        current_label,
        open,
        (SelectSize::Small, disabled),
        move |app: &mut App| {
            if disabled {
                return;
            }
            app.limits_ui.open_menu = if app.limits_ui.open_menu == Some(key) { None } else { Some(key) };
            app.limits_ui.menu_highlight = None;
        },
        p,
        t,
    );
    // `className="justify-self-end @[540px]:max-w-48"` (192 pt).
    let mut control = row().max_w(192.0).child(trigger);
    if open {
        control = control.child(menu(
            &format!("{key}-menu"),
            key,
            &entries,
            s.limits_ui.menu_highlight,
            MenuHandlers {
                select: on_select,
                highlight: Rc::new(|app: &mut App, row: Option<usize>| app.limits_ui.menu_highlight = row),
                dismiss: Box::new(|app: &mut App, _tx: &mut Tx| {
                    app.limits_ui.open_menu = None;
                    app.limits_ui.menu_highlight = None;
                }),
            },
            &look.m,
            p,
            t,
        ));
    }
    control
}

fn usage_limits_group(s: &App, settings: &Object, look: &aiden_feature_settings::Look) -> El {
    let p = &look.p;
    let locked = s.settings.is_none();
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
        s,
        WAIT_HOURS_KEY,
        "Longest wait for a usage limit",
        wait_label(wait_hours),
        locked,
        entries,
        Rc::new(move |app: &mut App, id: &str, tx: &mut Tx| {
            app.limits_ui.open_menu = None;
            app.limits_ui.menu_highlight = None;
            tx.focus(WAIT_HOURS_KEY, true);
            if let Ok(hours) = id.parse::<i64>()
                && USAGE_LIMIT_WAIT_HOURS.contains(&hours)
                && hours != wait_hours
            {
                save_or_toast(
                    app,
                    aiden_json::json!({ "usageLimitWaitHours": hours }),
                    "Couldn’t change how long Aiden waits.",
                );
            }
        }),
        look,
    );
    settings_group(
        "limits-usage",
        "Usage limits",
        Some(info_hint_trigger("limits-usage-hint", "usage limits", false, p)),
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
fn spending_amount_select(
    s: &App,
    key: &'static str,
    aria_label: &str,
    amount: Option<f64>,
    limits: SpendingLimitsSettings,
    which: SpendingField,
    locked: bool,
    look: &aiden_feature_settings::Look,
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
        s,
        key,
        aria_label,
        &current_label,
        locked,
        entries,
        Rc::new(move |app: &mut App, id: &str, tx: &mut Tx| {
            app.limits_ui.open_menu = None;
            app.limits_ui.menu_highlight = None;
            tx.focus(key, true);
            let mut next = limits;
            let parsed = if id == "none" { None } else { id.parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0) };
            match which {
                SpendingField::Chat => next.chat_usd = parsed,
                SpendingField::BotMonth => next.bot_month_usd = parsed,
                SpendingField::RoutineRun => next.routine_run_usd = parsed,
            }
            save_or_toast(
                app,
                aiden_json::json!({ "spendingLimits": next.to_value() }),
                "Couldn’t change the spending limit.",
            );
        }),
        look,
    )
}

fn spending_limits_group(s: &App, settings: &Object, look: &aiden_feature_settings::Look) -> Option<El> {
    let p = &look.p;
    let locked = s.settings.is_none();
    let limits = settings.get("spendingLimits").and_then(parse_spending_limits_settings).unwrap_or_default();
    let month_start_day = limits.month_start_day.unwrap_or(DEFAULT_SPENDING_MONTH_START_DAY);
    let provider_fields: Vec<SpendingProviderFields> = s
        .providers
        .list
        .iter()
        .map(|provider| SpendingProviderFields {
            id: provider.id.clone(),
            base_url: (!provider.base_url.is_empty()).then(|| provider.base_url.clone()),
            deployment: provider.deployment.clone(),
            has_key: Some(provider.has_key),
            credential_type: provider.credential_type.clone(),
        })
        .collect();
    let show_spending = metered_provider_connected(&provider_fields) || any_spending_limit_set(&limits);
    let nothing_costs = !show_spending && s.providers.loaded && s.settings.is_some();

    if show_spending {
        let day_entries: Vec<MenuEntry> = (1..=SPENDING_MONTH_START_DAY_MAX)
            .map(|day| MenuEntry::Radio {
                item: MenuItem::new(&day.to_string(), &format!("The {}", ordinal_day(day))),
                checked: day == month_start_day,
            })
            .collect();
        let month_select = limits_select(
            s,
            MONTH_START_DAY_KEY,
            "The day a Bot’s month starts",
            &format!("The {}", ordinal_day(month_start_day)),
            locked,
            day_entries,
            Rc::new(move |app: &mut App, id: &str, tx: &mut Tx| {
                app.limits_ui.open_menu = None;
                app.limits_ui.menu_highlight = None;
                tx.focus(MONTH_START_DAY_KEY, true);
                if let Ok(day) = id.parse::<i64>()
                    && (1..=SPENDING_MONTH_START_DAY_MAX).contains(&day)
                {
                    let mut next = limits;
                    next.month_start_day = (day != DEFAULT_SPENDING_MONTH_START_DAY).then_some(day);
                    save_or_toast(
                        app,
                        aiden_json::json!({ "spendingLimits": next.to_value() }),
                        "Couldn’t change when a Bot’s month starts.",
                    );
                }
            }),
            look,
        );
        return Some(settings_group(
            "limits-spending",
            "Spending limits",
            Some(info_hint_trigger("limits-spending-hint", "spending limits", false, p)),
            vec![
                field(
                    "limits-spending-chat-row",
                    "Each chat",
                    Some("The whole chat, with the helpers it starts."),
                    spending_amount_select(
                        s,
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
                        s,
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
                        s,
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
        let computer = match s.env.platform {
            aiden_core::Platform::MacOs => "Mac",
            _ => "computer",
        };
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

/// The body of the Context & Limits page.
pub fn page(s: &App, look: &aiden_feature_settings::Look) -> El {
    let settings = raw_settings(s);
    let [prompt_cache, cache_lifetime] = prompt_cache_groups(s, &settings, look);
    let mut root = col()
        .key(PAGE_KEY)
        .w_full()
        .child(automatic_compaction_group(&settings, look))
        .child(prompt_cache)
        .child(cache_lifetime)
        .child(compaction_budget_group(s, &settings, look))
        .child(usage_limits_group(s, &settings, look));
    if let Some(spending) = spending_limits_group(s, &settings, look) {
        root = root.child(spending);
    }
    root
}
