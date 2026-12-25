//! New bot, the Create menu and Templates
//! (`renderer/main/bots/bot-create-flow.tsx`, `bot-create-menu.tsx`,
//! `bot-templates-dialog.tsx`, `bot-character-card.tsx`'s `BotLookPicker`) with the shared Bot
//! presets, starter instructions, routine labels and Full-access model choice
//! (`renderer/shared/bot-presets.ts`, `bot-routine-label.ts`, `bot-connections.ts`,
//! `renderer/main/bots/bot-access-draft.ts` and `bot-model-choice.ts`).
//!
//! State lives in [`BotCreateUi`]; the desktop implements [`BotCreateHost`] to answer the Bot IPC
//! reads/writes, routing and cache invalidation. Async writes return `None` and settle through the
//! `complete_*` functions, the same deterministic hold/complete shape as Settings' held saves.

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::LazyLock;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{Focus, input_submitting};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem, dialog,
    dialog_footer, menu, menu_trigger,
};
use aiden_ui::components::text::callout;
use aiden_ui::pal::Tone;
use aiden_ui::{FocusExt, Pal, ShapeExt, Type};
use rune::{El, Key, KeyEvent, TextEdit, Tx, col, el, icon, row, text};
use serde::{Deserialize, Serialize};

use crate::Look;
use crate::bot_avatar::{BotAvatarProps, BotAvatarSize, avatar_face_preview, bot_avatar};
use crate::sprite::{
    BOT_AVATAR_FACE_HEX, BotAvatar as BotAvatarRecipe, BotAvatarColor, BotAvatarShape, BotAvatarState,
    DEFAULT_BOT_AVATAR,
};
use aiden_ui::live_guard::live_guard_you;

// ---------------------------------------------------------------------------
// Shared Bot types (`renderer/shared/bots.ts`, `bot-capabilities.ts`)
// ---------------------------------------------------------------------------

/// `BOT_FULL_ACCESS_NOTICE_VERSION`.
pub const BOT_FULL_ACCESS_NOTICE_VERSION: &str = "bot-full-access-v1";
/// `BOT_LIMITS.nameChars`.
pub const BOT_NAME_MAX_CHARS: usize = 80;

/// `BotDefinition`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDefinition {
    pub id: String,
    pub revision: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub avatar: BotAvatarRecipe,
    pub created_at: i64,
    pub updated_at: i64,
}

/// `BotCreateInput`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCreateInput {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub instructions: String,
    pub avatar: BotAvatarRecipe,
}

/// A model selection in a Bot's access update.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotModelSelection {
    pub provider_id: String,
    pub model_id: String,
}

/// `BotAccessUpdate` (the Full-access create payload).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotAccessUpdate {
    pub access_mode: String,
    pub catalog_revision: String,
    pub confirmed_foreground: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    pub web_search_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision_model: Option<BotModelSelection>,
}

/// One model in the capability catalog.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotModelOption {
    pub id: String,
    pub label: String,
    pub available: bool,
    #[serde(default)]
    pub supports_images: bool,
}

/// One provider in the capability catalog.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotProviderOption {
    pub id: String,
    pub label: String,
    pub available: bool,
    pub models: Vec<BotModelOption>,
}

/// The Full Access notice state in the capability catalog.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotAccessNotice {
    pub version: String,
    pub requires_acknowledgement: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_decision: Option<String>,
}

/// `BotCapabilityCatalog` (the parts the create flow reads).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCapabilityCatalog {
    pub revision: String,
    pub providers: Vec<BotProviderOption>,
    pub notice: BotAccessNotice,
}

/// `BotNoticeAcknowledgement`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeAcknowledgement {
    pub version: String,
    pub decision: String,
    pub confirmed_foreground: bool,
}

/// `BotModelChoice` (recommended model plus its photo model when text-only).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotModelChoice {
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    pub vision_provider_id: Option<String>,
    pub vision_model_id: Option<String>,
}

/// `findBotModel` result.
pub struct FoundBotModel<'a> {
    pub provider: &'a BotProviderOption,
    pub model: &'a BotModelOption,
}

/// `firstAvailableModel`.
pub fn first_available_model(catalog: &BotCapabilityCatalog) -> Option<BotModelSelection> {
    let provider = catalog
        .providers
        .iter()
        .find(|candidate| candidate.available && candidate.models.iter().any(|model| model.available))?;
    let model = provider.models.iter().find(|candidate| candidate.available)?;
    Some(BotModelSelection { provider_id: provider.id.clone(), model_id: model.id.clone() })
}

/// `firstAvailableVisionModel`.
pub fn first_available_vision_model(
    catalog: &BotCapabilityCatalog,
    preferred_provider_id: Option<&str>,
) -> Option<BotModelSelection> {
    let mut providers: Vec<&BotProviderOption> = Vec::new();
    if let Some(preferred) = preferred_provider_id {
        providers.extend(catalog.providers.iter().filter(|provider| provider.id == preferred));
    }
    if let Some(preferred) = preferred_provider_id {
        providers.extend(catalog.providers.iter().filter(|provider| provider.id != preferred));
    } else {
        providers.extend(catalog.providers.iter());
    }
    for provider in providers {
        if !provider.available {
            continue;
        }
        if let Some(model) = provider.models.iter().find(|model| model.available && model.supports_images) {
            return Some(BotModelSelection { provider_id: provider.id.clone(), model_id: model.id.clone() });
        }
    }
    None
}

/// `findBotModel`.
pub fn find_bot_model<'a>(
    catalog: &'a BotCapabilityCatalog,
    provider_id: Option<&str>,
    model_id: Option<&str>,
) -> Option<FoundBotModel<'a>> {
    let provider_id = provider_id?;
    let model_id = model_id?;
    let provider = catalog.providers.iter().find(|p| p.id == provider_id)?;
    let model = provider.models.iter().find(|m| m.id == model_id)?;
    Some(FoundBotModel { provider, model })
}

/// `recommendedBotModelChoice`.
pub fn recommended_bot_model_choice(catalog: &BotCapabilityCatalog) -> BotModelChoice {
    let Some(model) = first_available_model(catalog) else {
        return BotModelChoice::default();
    };
    let reads_images = find_bot_model(catalog, Some(&model.provider_id), Some(&model.model_id))
        .is_some_and(|found| found.model.supports_images);
    let vision = if reads_images { None } else { first_available_vision_model(catalog, Some(&model.provider_id)) };
    BotModelChoice {
        provider_id: Some(model.provider_id),
        model_id: Some(model.model_id),
        vision_provider_id: vision.as_ref().map(|v| v.provider_id.clone()),
        vision_model_id: vision.as_ref().map(|v| v.model_id.clone()),
    }
}

/// `botFullAccess`: the Full-access update a new Bot is created with. No model means no model keys.
pub fn bot_full_access(catalog: &BotCapabilityCatalog, choice: &BotModelChoice) -> (BotAccessUpdate, bool) {
    let has_model = choice.provider_id.is_some() && choice.model_id.is_some();
    let has_vision = has_model && choice.vision_provider_id.is_some() && choice.vision_model_id.is_some();
    let access = BotAccessUpdate {
        access_mode: "full".to_owned(),
        catalog_revision: catalog.revision.clone(),
        confirmed_foreground: true,
        provider_id: if has_model { choice.provider_id.clone() } else { None },
        model_id: if has_model { choice.model_id.clone() } else { None },
        web_search_enabled: true,
        vision_model: if has_vision {
            Some(BotModelSelection {
                provider_id: choice.vision_provider_id.clone().unwrap_or_default(),
                model_id: choice.vision_model_id.clone().unwrap_or_default(),
            })
        } else {
            None
        },
    };
    (access, has_model)
}

/// `BOT_NO_MODEL_MESSAGE`.
pub const BOT_NO_MODEL_MESSAGE: &str = "No AI model set up yet. Set one up first so your Bot can answer.";
/// `BOT_STARTER_INSTRUCTIONS`.
pub const BOT_STARTER_INSTRUCTIONS: &str = "You don't have a job yet.\nAsk me what I'd like you to help with.\nOnce I tell you, write yourself a short description and first instructions with update_bot, then get started.";
/// `BOT_TEMPLATE_STALE_MESSAGE`.
pub const BOT_TEMPLATE_STALE_MESSAGE: &str = "This template changed. Close it and open it again.";
/// `BOT_FIRST_BOT_NAME`.
pub const BOT_FIRST_BOT_NAME: &str = "Chief";
/// `BOT_FIRST_BOT_KEY`.
pub const BOT_FIRST_BOT_KEY: &str = "first-bot";

/// `botHasNoJobYet`.
pub fn bot_has_no_job_yet(instructions: &str) -> bool {
    instructions.trim() == BOT_STARTER_INSTRUCTIONS
}

/// `truncate(name, BOT_LIMITS.nameChars)` from the create flow.
pub fn truncate_bot_name(value: &str) -> String {
    value.trim().chars().take(BOT_NAME_MAX_CHARS).collect()
}

/// `randomBotAvatar`: a random colour and shape from the curated lists.
pub fn random_bot_avatar(mut random: impl FnMut() -> f64) -> BotAvatarRecipe {
    let pick_color = {
        let value = random();
        let index = ((value * BotAvatarColor::ALL.len() as f64).floor() as usize).min(BotAvatarColor::ALL.len() - 1);
        BotAvatarColor::ALL[index]
    };
    let pick_shape = {
        let value = random();
        let index = ((value * BotAvatarShape::ALL.len() as f64).floor() as usize).min(BotAvatarShape::ALL.len() - 1);
        BotAvatarShape::ALL[index]
    };
    BotAvatarRecipe { version: 1, shape: pick_shape, color: pick_color }
}

/// `botFirstCreateInput`.
pub fn bot_first_create_input(mut random: impl FnMut() -> f64) -> BotCreateInput {
    BotCreateInput {
        name: BOT_FIRST_BOT_NAME.to_owned(),
        description: None,
        instructions: BOT_STARTER_INSTRUCTIONS.to_owned(),
        avatar: random_bot_avatar(&mut random),
    }
}

// ---------------------------------------------------------------------------
// Presets and templates (`renderer/shared/bot-presets.ts`)
// ---------------------------------------------------------------------------

/// `BotPresetCharacter`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotPresetCharacter {
    pub shape: BotAvatarShape,
    pub color: BotAvatarColor,
}

/// `BotPresetRoutineSchedule`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotPresetRoutineSchedule {
    Daily { time: String },
    Weekdays { time: String },
    Weekly { days: Vec<u8>, time: String },
}

/// `BotPresetRoutine`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotPresetRoutine {
    pub name: String,
    pub schedule: BotPresetRoutineSchedule,
    pub prompt: String,
}

/// `BotPreset`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotPreset {
    pub id: String,
    pub version: u32,
    pub name: String,
    /// `botPresetCreateInput` description (the preset's subtitle).
    pub description: String,
    pub subtitle: String,
    pub avatar: BotPresetCharacter,
    pub instructions: String,
    pub suggested_connections: Vec<String>,
    pub suggested_routine: Option<BotPresetRoutine>,
    pub sample: Vec<String>,
}

#[allow(clippy::too_many_arguments, reason = "mirrors the preset table's columns")]
fn preset(
    id: &str,
    version: u32,
    name: &str,
    subtitle: &str,
    shape: BotAvatarShape,
    color: BotAvatarColor,
    instructions: &[&str],
    suggested_connections: &[&str],
    sample: &[&str],
    routine: Option<(&str, BotPresetRoutineSchedule, &str)>,
) -> BotPreset {
    BotPreset {
        id: id.to_owned(),
        version,
        name: name.to_owned(),
        description: subtitle.to_owned(),
        subtitle: subtitle.to_owned(),
        avatar: BotPresetCharacter { shape, color },
        instructions: instructions.join("\n"),
        suggested_connections: suggested_connections.iter().map(|s| (*s).to_owned()).collect(),
        suggested_routine: routine.map(|(name, schedule, prompt)| BotPresetRoutine {
            name: name.to_owned(),
            schedule,
            prompt: prompt.to_owned(),
        }),
        sample: sample.iter().map(|s| (*s).to_owned()).collect(),
    }
}

/// `BOT_PRESETS`: the four starter Bots, versioned.
pub static BOT_PRESETS: LazyLock<Vec<BotPreset>> = LazyLock::new(|| {
    vec![
        preset(
            "chief-of-staff",
            1,
            "Chief of Staff",
            "Keeps your week on track",
            BotAvatarShape::Hex,
            BotAvatarColor::Periwinkle,
            &[
                "You help me stay on top of my week.",
                "Keep track of what I've promised, what's coming up, and what needs a reply.",
                "Be brief. Lead with what matters most today, then the rest.",
                "When you need a decision from me, offer a few clear choices.",
            ],
            &["gmail", "google-calendar", "notion"],
            &[
                "Today: design review at 10, Priya’s draft is due at 3.",
                "Two emails still need a reply: the venue and the invoice.",
                "Want me to block an hour for the deck?",
            ],
            Some((
                "Morning brief",
                BotPresetRoutineSchedule::Weekdays { time: "8:00".to_owned() },
                "Give me a short brief for today: meetings, deadlines, and anything I should reply to.",
            )),
        ),
        preset(
            "meal-planner",
            1,
            "Meal Planner",
            "Plans meals and shopping lists",
            BotAvatarShape::Drop,
            BotAvatarColor::Peach,
            &[
                "You plan meals for me for the week.",
                "Ask about tastes, allergies, and how much time I have to cook before you plan.",
                "Give a simple plan, a cooking order, and one shopping list grouped by aisle.",
                "Reuse ingredients so little goes to waste.",
            ],
            &["notion"],
            &[
                "Mon: lemon chicken with rice. Tue: leftovers in wraps.",
                "Shopping, produce: lemons, spinach, 2 onions.",
                "Cook the rice once on Monday for both nights.",
            ],
            Some((
                "Weekly meal plan",
                BotPresetRoutineSchedule::Weekly { days: vec![0], time: "9:00".to_owned() },
                "Plan this week's meals and the shopping list.",
            )),
        ),
        preset(
            "inbox-helper",
            1,
            "Inbox Helper",
            "Sorts email and drafts replies",
            BotAvatarShape::Cloud,
            BotAvatarColor::Sky,
            &[
                "You help me get through my email.",
                "Sort messages into: needs a reply, worth reading, and can wait.",
                "Draft short, friendly replies in my voice, and never send anything without asking me first.",
            ],
            &["gmail", "outlook-email"],
            &[
                "Needs a reply (3): the landlord, Sam, the dentist.",
                "Draft to Sam: “Thursday works, see you at 6.”",
                "Can wait: 12 newsletters and receipts.",
            ],
            Some((
                "Inbox wrap-up",
                BotPresetRoutineSchedule::Weekdays { time: "17:00".to_owned() },
                "Tell me which emails from today still need a reply, with a draft for each.",
            )),
        ),
        preset(
            "researcher",
            1,
            "Researcher",
            "Digs into topics and sums them up",
            BotAvatarShape::Orb,
            BotAvatarColor::Mint,
            &[
                "You research topics for me.",
                "Look things up, compare sources, and say how sure you are.",
                "Start with a short answer, then the details, then links to where you found them.",
            ],
            &["notion", "composio"],
            &[
                "Short answer: yes, heat pumps save money in mild winters.",
                "Fairly sure. Three of four sources agree.",
                "Details and links below.",
            ],
            None,
        ),
    ]
});

/// `getBotPreset`.
pub fn get_bot_preset(id: &str) -> Option<BotPreset> {
    BOT_PRESETS.iter().find(|preset| preset.id == id).cloned()
}

/// `botPresetRoutineSchedule`.
pub fn bot_preset_routine_schedule(schedule: &BotPresetRoutineSchedule) -> BotRoutineSchedule {
    let normalize = |time: &str| {
        let mut parts = time.split(':');
        let hour = parts.next().unwrap_or("0");
        let minute = parts.next().unwrap_or("00");
        format!("{:0>2}:{:0>2}", hour, minute)
    };
    match schedule {
        BotPresetRoutineSchedule::Daily { time } => BotRoutineSchedule::Daily { time: normalize(time) },
        BotPresetRoutineSchedule::Weekdays { time } => BotRoutineSchedule::Weekdays { time: normalize(time) },
        BotPresetRoutineSchedule::Weekly { days, time } => {
            let mut days = days.clone();
            days.sort_unstable();
            BotRoutineSchedule::Weekly { days, time: normalize(time) }
        }
    }
}

/// `botPresetIdempotencyKey`.
pub fn bot_preset_idempotency_key(preset_id: &str) -> String {
    format!("preset:{preset_id}")
}

/// `botPresetAvatar`.
pub fn bot_preset_avatar(preset: &BotPreset) -> BotAvatarRecipe {
    BotAvatarRecipe { version: 1, shape: preset.avatar.shape, color: preset.avatar.color }
}

/// `botPresetCreateInput`.
pub fn bot_preset_create_input(preset: &BotPreset) -> BotCreateInput {
    BotCreateInput {
        name: preset.name.clone(),
        description: Some(preset.subtitle.clone()),
        instructions: preset.instructions.clone(),
        avatar: bot_preset_avatar(preset),
    }
}

/// `resolveBotPresetForCreate`: the template exists and its version is the one shown.
pub fn resolve_bot_preset_for_create(preset_id: &str, version: Option<u32>) -> Result<BotPreset, String> {
    let Some(preset) = get_bot_preset(preset_id) else {
        return Err("That starter Bot isn't available.".to_owned());
    };
    if let Some(version) = version
        && version != preset.version
    {
        return Err(BOT_TEMPLATE_STALE_MESSAGE.to_owned());
    }
    Ok(preset)
}

/// `CreateFromPreset` input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateFromPresetInput {
    pub preset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<BotAccessUpdate>,
}

/// `BotPresetCreateResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetCreateResult {
    pub bot: BotDefinition,
    pub created: bool,
}

// ---------------------------------------------------------------------------
// Routine label (`renderer/shared/bot-routine-label.ts`)
// ---------------------------------------------------------------------------

/// `BotRoutineSchedule`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotRoutineSchedule {
    Once { date: String, time: String },
    Daily { time: String },
    Weekdays { time: String },
    Weekly { days: Vec<u8>, time: String },
    Monthly { day: u8, time: String },
}

fn parse_routine_time(value: &str) -> (u32, u32) {
    let mut parts = value.split(':');
    let hour = parts.next().and_then(|h| h.parse().ok()).unwrap_or(0);
    let minute = parts.next().and_then(|m| m.parse().ok()).unwrap_or(0);
    (hour, minute)
}

fn clock_time(value: &str) -> String {
    let (hour, minute) = parse_routine_time(value);
    let period = if hour < 12 { "AM" } else { "PM" };
    let display_hour = match hour % 12 {
        0 => 12,
        h => h,
    };
    format!("{display_hour}:{minute:02} {period}")
}

fn ordinal(value: u32) -> String {
    let last_two = value % 100;
    if (11..=13).contains(&last_two) {
        return format!("{value}th");
    }
    match value % 10 {
        1 => format!("{value}st"),
        2 => format!("{value}nd"),
        3 => format!("{value}rd"),
        _ => format!("{value}th"),
    }
}

fn join_names(names: &[String]) -> String {
    if names.len() <= 1 {
        return names.join("");
    }
    format!("{} and {}", names[..names.len() - 1].join(", "), names[names.len() - 1])
}

fn weekly_phrase(days: &[u8]) -> String {
    const DAY_NAMES: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const SHORT_DAY_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let mut unique = days.to_vec();
    unique.sort_unstable();
    unique.dedup();
    if unique.len() == 7 {
        return "Every day".to_owned();
    }
    if unique.len() == 5 && unique.iter().enumerate().all(|(index, day)| *day == index as u8 + 1) {
        return "Weekdays".to_owned();
    }
    if unique.len() == 1 {
        return format!("Every {}", DAY_NAMES[unique[0] as usize]);
    }
    let names: Vec<String> =
        unique.iter().filter_map(|day| SHORT_DAY_NAMES.get(*day as usize).map(|s| (*s).to_owned())).collect();
    format!("Every {}", join_names(&names))
}

/// `formatBotRoutineLabel`.
pub fn format_bot_routine_label(schedule: &BotRoutineSchedule, current_year: Option<i32>) -> String {
    let at = |time: &str| format!("at {}", clock_time(time));
    match schedule {
        BotRoutineSchedule::Daily { time } => format!("Every day {}", at(time)),
        BotRoutineSchedule::Weekdays { time } => format!("Weekdays {}", at(time)),
        BotRoutineSchedule::Weekly { days, time } => format!("{} {}", weekly_phrase(days), at(time)),
        BotRoutineSchedule::Monthly { day, time } => {
            format!("Monthly on the {} {}", ordinal(u32::from(*day)), at(time))
        }
        BotRoutineSchedule::Once { date, time } => {
            let mut parts = date.split('-');
            let year: i32 = parts.next().and_then(|y| y.parse().ok()).unwrap_or(0);
            let month: usize = parts.next().and_then(|m| m.parse().ok()).unwrap_or(1);
            let day: u32 = parts.next().and_then(|d| d.parse().ok()).unwrap_or(1);
            const SHORT_MONTH_NAMES: [&str; 12] =
                ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
            let year_suffix = match current_year {
                Some(current) if current != year => format!(", {year}"),
                _ => String::new(),
            };
            let month_name = SHORT_MONTH_NAMES.get(month.saturating_sub(1)).copied().unwrap_or("Jan");
            format!("Once on {month_name} {day}{year_suffix} {}", at(time))
        }
    }
}

/// `templateRoutineLine`: e.g. "Weekdays at 8:00 AM, paused until you turn it on".
pub fn template_routine_line(preset: &BotPreset, current_year: Option<i32>) -> Option<String> {
    let routine = preset.suggested_routine.as_ref()?;
    Some(format!(
        "{}, paused until you turn it on",
        format_bot_routine_label(&bot_preset_routine_schedule(&routine.schedule), current_year)
    ))
}

fn current_year() -> i32 {
    use aiden_core::{Clock, SystemClock};
    let seconds = SystemClock::new().now_ms().div_euclid(1_000);
    let days = seconds.div_euclid(86_400);
    // Civil-from-days (Howard Hinnant), enough for the one-off routine label's year.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + i64::from(month <= 2)) as i32
}

// ---------------------------------------------------------------------------
// Connection suggestions (`renderer/shared/bot-connections.ts`)
// ---------------------------------------------------------------------------

/// `BotConnectionSetupEntry`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotConnectionSetupEntry {
    McpPreset { preset_id: String },
    Composio { preset_id: String, app_name: String },
}

/// `BotConnectionSuggestion`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotConnectionSuggestion {
    pub plugin_id: String,
    pub name: String,
    pub icon_id: String,
    pub setup_entry: BotConnectionSetupEntry,
}

/// `connectionSuggestionFor`: the connector catalog entries a preset can suggest.
pub fn connection_suggestion_for(plugin_id: &str) -> Option<BotConnectionSuggestion> {
    let (name, entry) = match plugin_id {
        "gmail" => ("Gmail", BotConnectionSetupEntry::McpPreset { preset_id: "gmail".to_owned() }),
        "google-calendar" => {
            ("Google Calendar", BotConnectionSetupEntry::McpPreset { preset_id: "google-calendar".to_owned() })
        }
        "notion" => ("Notion", BotConnectionSetupEntry::McpPreset { preset_id: "notion".to_owned() }),
        "outlook-email" => {
            ("Outlook Email", BotConnectionSetupEntry::McpPreset { preset_id: "outlook-email".to_owned() })
        }
        "composio" => ("Composio", BotConnectionSetupEntry::McpPreset { preset_id: "composio".to_owned() }),
        _ => return None,
    };
    Some(BotConnectionSuggestion {
        plugin_id: plugin_id.to_owned(),
        name: name.to_owned(),
        icon_id: plugin_id.to_owned(),
        setup_entry: entry,
    })
}

// ---------------------------------------------------------------------------
// Look picker (`renderer/main/bots/bot-character-card.tsx`)
// ---------------------------------------------------------------------------

/// Handles a look-picker selection.
pub type LookChange<S> = Rc<dyn Fn(&mut S, BotAvatarRecipe)>;

/// Colour radio group's key.
pub const LOOK_COLOURS_KEY: &str = "bot-look-colours";
/// Shape radio group's key.
pub const LOOK_SHAPES_KEY: &str = "bot-look-shapes";

/// One colour radio's key.
pub fn look_colour_key(color: BotAvatarColor) -> String {
    format!("bot-look-colour-{}", color.as_str())
}

/// One shape radio's key.
pub fn look_shape_key(shape: BotAvatarShape) -> String {
    format!("bot-look-shape-{}", shape.as_str())
}

static LOOK_COLOR_VALUES: LazyLock<Vec<String>> =
    LazyLock::new(|| BotAvatarColor::ALL.iter().map(|c| c.as_str().to_owned()).collect());
static LOOK_SHAPE_VALUES: LazyLock<Vec<String>> =
    LazyLock::new(|| BotAvatarShape::ALL.iter().map(|s| s.as_str().to_owned()).collect());

fn hex(value: &str) -> rune::Color {
    rune_core::color::hex(value).unwrap_or(rune::Color::TRANSPARENT)
}

/// Roving radio navigation (`handleRadioNavigation`): arrows move and select, Home/End jump.
fn roving_key<S: 'static>(
    values: &'static [String],
    index: usize,
    select: Rc<dyn Fn(&mut S, String)>,
    key_of: fn(&str) -> String,
) -> impl Fn(&mut S, &KeyEvent, &mut Tx) -> bool + 'static {
    move |s, ev, tx| {
        let n = values.len();
        if n == 0 || ev.mods.cmd || ev.mods.alt || ev.mods.ctrl {
            return false;
        }
        let next = match ev.key {
            Key::Right | Key::Down => (index + 1) % n,
            Key::Left | Key::Up => (index + n - 1) % n,
            Key::Home => 0,
            Key::End => n - 1,
            _ => return false,
        };
        let value = values[next].clone();
        select(s, value.clone());
        tx.focus(key_of(&value), true);
        true
    }
}

/// `BotLookPicker`: colour radios then shape radios, each drawn in the current colour.
/// Selection is a check or a soft fill, never a border.
pub fn bot_look_picker<S: 'static>(
    avatar: BotAvatarRecipe,
    disabled: bool,
    on_change: LookChange<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let current = avatar.resolve();
    let mut root = col().key("bot-look-picker").gap(12.0).items_center();

    let mut colours = col().key(LOOK_COLOURS_KEY).role("radiogroup").label("Colour").gap(8.0);
    let color_values: &'static [String] = LOOK_COLOR_VALUES.as_slice();
    let color_select: Rc<dyn Fn(&mut S, String)> = {
        let on_change = on_change.clone();
        let shape = current.shape;
        Rc::new(move |state: &mut S, value: String| {
            if let Some(color) = BotAvatarColor::parse(&value) {
                on_change(state, BotAvatarRecipe::new(shape, color));
            }
        })
    };
    let mut color_rows: Vec<El> = Vec::new();
    let color_list = BotAvatarColor::ALL;
    for chunk in color_list.chunks(6) {
        let mut line = row().gap(8.0).items_center();
        for color in chunk {
            let index = color_list.iter().position(|c| c == color).unwrap_or(0);
            let checked = current.color == *color;
            let cb = on_change.clone();
            let next = BotAvatarRecipe::new(current.shape, *color);
            let mut radio = el()
                .key(look_colour_key(*color))
                .role("radio")
                .label(color.label())
                .checked(checked)
                .focus_selected(checked)
                .focusable(!disabled)
                .size(32.0, 32.0)
                .circle()
                .fill(hex(color.hex()))
                .items_center()
                .justify_center()
                .focus_default(p);
            if checked {
                radio = radio.child(icon(&lucide::CHECK, 16.0).color(hex(BOT_AVATAR_FACE_HEX)));
            }
            if disabled {
                radio = radio.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true);
            } else {
                let select = color_select.clone();
                radio = radio.on_press(move |s: &mut S| cb(s, next.clone())).on_key(roving_key(
                    color_values,
                    index,
                    select,
                    |value| look_colour_key(BotAvatarColor::parse(value).unwrap_or(default_color())),
                ));
            }
            line = line.child(radio);
        }
        color_rows.push(line);
    }
    for line in color_rows {
        colours = colours.child(line);
    }
    root = root.child(colours);

    let mut shapes = col().key(LOOK_SHAPES_KEY).role("radiogroup").label("Shape").gap(6.0);
    let shape_values: &'static [String] = LOOK_SHAPE_VALUES.as_slice();
    let shape_select: Rc<dyn Fn(&mut S, String)> = {
        let on_change = on_change.clone();
        let color = current.color;
        Rc::new(move |state: &mut S, value: String| {
            if let Some(shape) = BotAvatarShape::parse(&value) {
                on_change(state, BotAvatarRecipe::new(shape, color));
            }
        })
    };
    let mut shape_rows: Vec<El> = Vec::new();
    let shape_list = BotAvatarShape::ALL;
    for chunk in shape_list.chunks(4) {
        let mut line = row().gap(6.0).items_center();
        for shape in chunk {
            let index = shape_list.iter().position(|s| s == shape).unwrap_or(0);
            let checked = current.shape == *shape;
            let cb = on_change.clone();
            let next = BotAvatarRecipe::new(*shape, current.color);
            let preview =
                avatar_face_preview(BotAvatarRecipe::new(*shape, current.color), checked, BotAvatarState::Idle)
                    .key(format!("look-shape-preview-{}", shape.as_str()));
            let mut radio = el()
                .key(look_shape_key(*shape))
                .role("radio")
                .label(shape.label())
                .checked(checked)
                .focus_selected(checked)
                .focusable(!disabled)
                .size(40.0, 40.0)
                .radius(RADII.control)
                .padding(6.0)
                .fill(if checked { p.list_selection } else { aiden_ui::pal::CLEAR })
                .hover_fill(p.list_hover)
                .focus_default(p)
                .child(preview);
            if disabled {
                radio = radio.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true);
            } else {
                let select = shape_select.clone();
                radio = radio.on_press(move |s: &mut S| cb(s, next.clone())).on_key(roving_key(
                    shape_values,
                    index,
                    select,
                    |value| look_shape_key(BotAvatarShape::parse(value).unwrap_or_default()),
                ));
            }
            line = line.child(radio);
        }
        shape_rows.push(line);
    }
    for line in shape_rows {
        shapes = shapes.child(line);
    }
    root = root.child(shapes);
    let _ignored = t;
    root
}

fn default_color() -> BotAvatarColor {
    DEFAULT_BOT_AVATAR.color
}

// ---------------------------------------------------------------------------
// State and host
// ---------------------------------------------------------------------------

/// A held create-dialog step (`Option::None` from a host write).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CreatePending {
    Acknowledge,
    CreateBot { has_model: bool },
}

/// A held Templates-dialog step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TemplatesPending {
    CreateFromPreset,
    OpenExisting,
}

/// The create flow, menu and Templates dialog's local state.
pub struct BotCreateUi {
    pub create_open: bool,
    pub create_name: TextEdit,
    pub create_name_focused: bool,
    pub create_avatar: BotAvatarRecipe,
    pub create_busy: bool,
    pub create_error: Option<String>,
    pub create_catalog: Option<BotCapabilityCatalog>,
    pub create_pending: Option<CreatePending>,
    pub menu_open: bool,
    pub menu_highlight: Option<usize>,
    pub templates_open: bool,
    pub templates_chosen: Option<String>,
    pub templates_busy: bool,
    pub templates_error: Option<String>,
    pub templates_pending: Option<TemplatesPending>,
    /// Open "Adds" disclosure keys (`"<preset id>:instructions"` / `":routine"`).
    pub template_open_rows: Vec<String>,
    rng_state: u64,
}

impl Default for BotCreateUi {
    fn default() -> Self {
        Self::new()
    }
}

impl BotCreateUi {
    /// Fresh closed state, with no dialog open and a random look source.
    pub fn new() -> Self {
        Self {
            create_open: false,
            create_name: TextEdit::new(""),
            create_name_focused: false,
            create_avatar: DEFAULT_BOT_AVATAR,
            create_busy: false,
            create_error: None,
            create_catalog: None,
            create_pending: None,
            menu_open: false,
            menu_highlight: None,
            templates_open: false,
            templates_chosen: None,
            templates_busy: false,
            templates_error: None,
            templates_pending: None,
            template_open_rows: Vec::new(),
            rng_state: 0x2545_F491_4F6C_DD1D,
        }
    }
}

/// The Bot create/Templates host.
pub trait BotCreateHost {
    fn create_ui(&self) -> &BotCreateUi;
    fn create_ui_mut(&mut self) -> &mut BotCreateUi;

    /// `bots:list` (already in the host's cache).
    fn bots_list(&self) -> Vec<BotDefinition>;
    /// `bots:getCapabilityCatalog`, or `None` while the query is loading.
    fn capability_catalog(&self) -> Option<BotCapabilityCatalog>;
    /// `bots:acknowledgeAccessNotice`; `Some` when answered at once, `None` when held.
    fn acknowledge_access_notice(&mut self, ack: NoticeAcknowledgement) -> Option<Result<(), String>>;
    /// `bots:create`; `Some` when answered at once, `None` when held.
    fn create_bot(&mut self, input: BotCreateInput, access: BotAccessUpdate) -> Option<Result<BotDefinition, String>>;
    /// `bots:introduce`.
    fn introduce(&mut self, bot_id: &str) -> bool;
    /// `bots:presetBots` (template id -> the Bot it already made).
    fn preset_bots(&self) -> BTreeMap<String, String>;
    /// `bots:createFromPreset`; `Some` when answered at once, `None` when held.
    fn create_from_preset(&mut self, input: CreateFromPresetInput) -> Option<Result<PresetCreateResult, String>>;
    /// `bots:get`; `Some` when answered at once, `None` when held.
    fn get_bot(&mut self, bot_id: &str) -> Option<Result<Option<BotDefinition>, String>>;

    /// Opens `/bots/<id>/chat`.
    fn open_chat(&mut self, bot_id: &str);
    /// Opens `/settings` with the providers search section.
    fn navigate_settings(&mut self, section: &str);

    /// Added to the cache after a create or template create.
    fn bot_created(&mut self, _bot: &BotDefinition) {}
    /// `presetBots` refetch when Open found no Bot.
    fn refetch_preset_bots(&mut self) {}
    /// Whether a suggested connection is connected in this host.
    fn connection_connected(&self, _plugin_id: &str) -> bool {
        false
    }
    /// The template list as shown (tests pass an older version of one).
    fn template_presets(&self) -> Vec<BotPreset> {
        BOT_PRESETS.clone()
    }
    /// Invalidates the capability catalog query.
    fn invalidate_capability_catalog(&mut self) {}
}

// ---------------------------------------------------------------------------
// View keys and state transitions
// ---------------------------------------------------------------------------

/// The toolbar Create trigger.
pub const CREATE_MENU_TRIGGER_KEY: &str = "bots-create-menu-trigger";
/// The Create dropdown menu.
pub const CREATE_MENU_KEY: &str = "bots-create-menu";
/// The New bot dialog.
pub const CREATE_DIALOG_KEY: &str = "bot-create-dialog";
/// The New bot name field.
pub const CREATE_NAME_KEY: &str = "bot-create-name";
/// The Templates dialog.
pub const TEMPLATES_DIALOG_KEY: &str = "bot-templates-dialog";
/// The Templates list.
pub const TEMPLATES_LIST_KEY: &str = "bot-templates-list";

/// Marker on the template detail (`data-template-detail`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateDetailMarker(pub String);

/// Opens New bot: each opening starts empty with a fresh random look.
pub fn open_create_dialog<H: BotCreateHost + 'static>(host: &mut H, tx: &mut Tx) {
    {
        let ui = host.create_ui_mut();
        ui.menu_open = false;
        ui.menu_highlight = None;
        ui.create_open = true;
        ui.create_name = TextEdit::new("");
        ui.create_name_focused = false;
        ui.create_busy = false;
        ui.create_error = None;
        ui.create_pending = None;
    }
    let avatar = {
        let mut rng = host.create_ui().rng_state;
        let avatar = random_bot_avatar(|| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng >> 11) as f64 / (u64::MAX >> 11) as f64
        });
        host.create_ui_mut().rng_state = rng;
        avatar
    };
    let catalog = host.capability_catalog();
    {
        let ui = host.create_ui_mut();
        ui.create_avatar = avatar;
        ui.create_catalog = catalog;
    }
    tx.focus_when_shown(CREATE_NAME_KEY, false);
}

fn close_create_dialog<H: BotCreateHost + 'static>(host: &mut H) {
    let ui = host.create_ui_mut();
    ui.create_open = false;
    ui.create_busy = false;
    ui.create_pending = None;
}

fn create_name_edit<H: BotCreateHost + 'static>(host: &mut H) -> &mut TextEdit {
    &mut host.create_ui_mut().create_name
}

fn set_create_name_focused<H: BotCreateHost + 'static>(host: &mut H, on: bool) {
    host.create_ui_mut().create_name_focused = on;
}

/// `submitOnEnter` on the New bot field: runs the dialog's confirm (Create or Set up…).
fn submit_create_on_enter<H: BotCreateHost + 'static>(host: &mut H, tx: &mut Tx) {
    confirm_create_dialog(host, tx);
}

/// The user-facing message for a host error, with the flow's fallback.
pub fn user_facing_error_message(error: &str, fallback: &str) -> String {
    if error.trim().is_empty() { fallback.to_owned() } else { error.to_owned() }
}

/// Confirm of New bot: Create, or Set up… when no model is configured.
pub fn confirm_create_dialog<H: BotCreateHost + 'static>(host: &mut H, tx: &mut Tx) {
    let _ignored = tx;
    let (busy, name, avatar, snapshot_catalog) = {
        let ui = host.create_ui();
        (
            ui.create_busy,
            truncate_bot_name(ui.create_name.text.as_str()),
            ui.create_avatar.clone(),
            ui.create_catalog.clone(),
        )
    };
    if busy {
        return;
    }
    let catalog = host.capability_catalog().or(snapshot_catalog);
    let no_model = catalog.as_ref().is_some_and(|c| first_available_model(c).is_none());
    if no_model {
        host.create_ui_mut().create_open = false;
        host.navigate_settings("providers");
        return;
    }
    if name.is_empty() {
        return;
    }
    host.create_ui_mut().create_busy = true;
    host.create_ui_mut().create_error = None;
    let Some(catalog) = catalog else {
        finish_create_error(host, "Aiden couldn’t create this Bot.");
        return;
    };
    if first_available_model(&catalog).is_none() {
        host.invalidate_capability_catalog();
        let ui = host.create_ui_mut();
        ui.create_busy = false;
        ui.create_error = Some(BOT_NO_MODEL_MESSAGE.to_owned());
        return;
    }
    if catalog.notice.requires_acknowledgement || catalog.notice.accepted_decision.as_deref() != Some("continue_full") {
        let ack = NoticeAcknowledgement {
            version: BOT_FULL_ACCESS_NOTICE_VERSION.to_owned(),
            decision: "continue_full".to_owned(),
            confirmed_foreground: true,
        };
        match host.acknowledge_access_notice(ack) {
            Some(Ok(())) => {
                let refreshed = host.capability_catalog().unwrap_or_else(|| catalog.clone());
                host.create_ui_mut().create_catalog = Some(refreshed.clone());
                create_bot_now(host, &refreshed, &name, &avatar);
            }
            Some(Err(error)) => finish_create_error(host, &error),
            None => {
                host.create_ui_mut().create_pending = Some(CreatePending::Acknowledge);
            }
        }
        return;
    }
    create_bot_now(host, &catalog, &name, &avatar);
}

fn create_bot_now<H: BotCreateHost + 'static>(
    host: &mut H,
    catalog: &BotCapabilityCatalog,
    name: &str,
    avatar: &BotAvatarRecipe,
) {
    let choice = recommended_bot_model_choice(catalog);
    let (access, has_model) = bot_full_access(catalog, &choice);
    let input = BotCreateInput {
        name: truncate_bot_name(name),
        description: None,
        instructions: BOT_STARTER_INSTRUCTIONS.to_owned(),
        avatar: avatar.clone(),
    };
    match host.create_bot(input, access) {
        Some(Ok(bot)) => finish_bot_created(host, &bot, has_model),
        Some(Err(error)) => finish_create_error(host, &error),
        None => {
            host.create_ui_mut().create_pending = Some(CreatePending::CreateBot { has_model });
        }
    }
}

fn finish_create_error<H: BotCreateHost + 'static>(host: &mut H, error: &str) {
    let ui = host.create_ui_mut();
    ui.create_busy = false;
    ui.create_pending = None;
    ui.create_error = Some(user_facing_error_message(error, "Aiden couldn’t create this Bot."));
}

fn finish_bot_created<H: BotCreateHost + 'static>(host: &mut H, bot: &BotDefinition, has_model: bool) {
    {
        let ui = host.create_ui_mut();
        ui.create_busy = false;
        ui.create_pending = None;
        ui.create_error = None;
        ui.create_open = false;
    }
    host.bot_created(bot);
    if has_model {
        let _ignored = host.introduce(&bot.id);
    }
    host.open_chat(&bot.id);
}

/// Settles a held `bots:acknowledgeAccessNotice` step.
pub fn complete_create_acknowledge<H: BotCreateHost + 'static>(host: &mut H, result: Result<(), String>) {
    match result {
        Err(error) => finish_create_error(host, &error),
        Ok(()) => {
            host.create_ui_mut().create_pending = None;
            let catalog = host.capability_catalog().or_else(|| host.create_ui().create_catalog.clone());
            let name = truncate_bot_name(host.create_ui().create_name.text.as_str());
            let avatar = host.create_ui().create_avatar.clone();
            let Some(catalog) = catalog else {
                finish_create_error(host, "Aiden couldn’t create this Bot.");
                return;
            };
            host.create_ui_mut().create_catalog = Some(catalog.clone());
            create_bot_now(host, &catalog, &name, &avatar);
        }
    }
}

/// Settles a held `bots:create` write.
pub fn complete_bot_create<H: BotCreateHost + 'static>(host: &mut H, result: Result<BotDefinition, String>) {
    let pending = host.create_ui_mut().create_pending.take();
    match result {
        Ok(bot) => {
            let has_model = matches!(pending, Some(CreatePending::CreateBot { has_model: true }));
            finish_bot_created(host, &bot, has_model);
        }
        Err(error) => finish_create_error(host, &error),
    }
}

/// Opens Templates: the list starts with no detail chosen and no error.
pub fn open_templates_dialog<H: BotCreateHost + 'static>(host: &mut H) {
    let ui = host.create_ui_mut();
    ui.menu_open = false;
    ui.menu_highlight = None;
    ui.templates_open = true;
    ui.templates_chosen = None;
    ui.templates_error = None;
    ui.templates_busy = false;
    ui.templates_pending = None;
    ui.template_open_rows.clear();
}

fn close_templates_dialog<H: BotCreateHost + 'static>(host: &mut H) {
    let ui = host.create_ui_mut();
    ui.templates_open = false;
    ui.templates_busy = false;
    ui.templates_pending = None;
    ui.templates_chosen = None;
    ui.templates_error = None;
}

fn choose_template<H: BotCreateHost + 'static>(host: &mut H, preset_id: String) {
    let ui = host.create_ui_mut();
    ui.templates_chosen = Some(preset_id);
    ui.templates_error = None;
    ui.template_open_rows.clear();
}

fn template_back<H: BotCreateHost + 'static>(host: &mut H) {
    let ui = host.create_ui_mut();
    ui.templates_chosen = None;
    ui.templates_error = None;
    ui.template_open_rows.clear();
}

fn toggle_template_row<H: BotCreateHost + 'static>(host: &mut H, row_key: String) {
    let ui = host.create_ui_mut();
    if let Some(index) = ui.template_open_rows.iter().position(|key| *key == row_key) {
        ui.template_open_rows.remove(index);
    } else {
        ui.template_open_rows.push(row_key);
    }
}

/// Confirm of the Templates dialog: Create bot (or Open when the template's Bot exists).
pub fn confirm_templates_dialog<H: BotCreateHost + 'static>(host: &mut H, tx: &mut Tx) {
    let _ignored = tx;
    let presets = host.template_presets();
    let chosen = host
        .create_ui()
        .templates_chosen
        .as_ref()
        .and_then(|id| presets.iter().find(|preset| &preset.id == id).cloned());
    let Some(preset) = chosen else {
        return;
    };
    let existing = host.preset_bots().get(&preset.id).cloned();
    if let Some(existing_id) = existing {
        open_existing_template(host, &existing_id);
    } else {
        create_template(host, &preset);
    }
}

fn create_template<H: BotCreateHost + 'static>(host: &mut H, preset: &BotPreset) {
    if host.create_ui().templates_busy {
        return;
    }
    {
        let ui = host.create_ui_mut();
        ui.templates_busy = true;
        ui.templates_error = None;
        ui.templates_pending = None;
    }
    let input = CreateFromPresetInput { preset_id: preset.id.clone(), version: Some(preset.version), access: None };
    match host.create_from_preset(input) {
        Some(result) => complete_create_from_preset(host, result),
        None => {
            host.create_ui_mut().templates_pending = Some(TemplatesPending::CreateFromPreset);
        }
    }
}

fn open_existing_template<H: BotCreateHost + 'static>(host: &mut H, bot_id: &str) {
    if host.create_ui().templates_pending.is_some() {
        return;
    }
    match host.get_bot(bot_id) {
        Some(result) => complete_open_existing(host, result),
        None => {
            host.create_ui_mut().templates_pending = Some(TemplatesPending::OpenExisting);
        }
    }
}

/// Settles a held `bots:createFromPreset` write.
pub fn complete_create_from_preset<H: BotCreateHost + 'static>(
    host: &mut H,
    result: Result<PresetCreateResult, String>,
) {
    host.create_ui_mut().templates_pending = None;
    match result {
        Ok(PresetCreateResult { bot, .. }) => {
            {
                let ui = host.create_ui_mut();
                ui.templates_busy = false;
                ui.templates_error = None;
                ui.templates_open = false;
                ui.templates_chosen = None;
            }
            host.bot_created(&bot);
            host.open_chat(&bot.id);
        }
        Err(error) => {
            let preset_name = host
                .create_ui()
                .templates_chosen
                .clone()
                .and_then(|id| host.template_presets().into_iter().find(|preset| preset.id == id))
                .map_or_else(String::new, |preset| preset.name);
            let ui = host.create_ui_mut();
            ui.templates_busy = false;
            ui.templates_error =
                Some(user_facing_error_message(&error, &format!("Aiden couldn’t create {preset_name}.")));
        }
    }
}

/// Settles a held `bots:get` when opening an existing template's Bot.
pub fn complete_open_existing<H: BotCreateHost + 'static>(host: &mut H, result: Result<Option<BotDefinition>, String>) {
    host.create_ui_mut().templates_pending = None;
    match result {
        Ok(Some(bot)) => {
            {
                let ui = host.create_ui_mut();
                ui.templates_open = false;
                ui.templates_busy = false;
                ui.templates_chosen = None;
                ui.templates_error = None;
            }
            host.open_chat(&bot.id);
        }
        _ => {
            host.refetch_preset_bots();
        }
    }
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

fn create_menu_trigger<H: BotCreateHost + 'static>(open: bool, p: &Pal, t: &Type) -> El {
    let trigger = Button::<H>::new(CREATE_MENU_TRIGGER_KEY, "Create")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(&lucide::PLUS)
        .expanded(open)
        .on_press(|host: &mut H, _tx| {
            let ui = host.create_ui_mut();
            ui.menu_open = !ui.menu_open;
            ui.menu_highlight = None;
        })
        .build(p, t)
        .on_key(|host: &mut H, ev: &KeyEvent, _tx: &mut Tx| {
            if matches!(ev.key, Key::Enter | Key::Down) {
                let ui = host.create_ui_mut();
                ui.menu_open = true;
                ui.menu_highlight = Some(0);
                true
            } else {
                false
            }
        });
    menu_trigger(trigger, open)
}

fn create_menu<H: BotCreateHost + 'static>(host: &H, look: &Look) -> El {
    let entries = vec![
        MenuEntry::Item(MenuItem::new("new-bot", "New bot").icon(&lucide::BOT)),
        MenuEntry::Item(MenuItem::new("templates", "Templates").icon(&lucide::LAYOUT_TEMPLATE)),
    ];
    let highlighted = host.create_ui().menu_highlight;
    menu::<H>(
        CREATE_MENU_KEY,
        CREATE_MENU_TRIGGER_KEY,
        &entries,
        highlighted,
        MenuHandlers {
            select: Rc::new(|host: &mut H, id: &str, tx: &mut Tx| {
                {
                    let ui = host.create_ui_mut();
                    ui.menu_open = false;
                    ui.menu_highlight = None;
                }
                match id {
                    "new-bot" => open_create_dialog(host, tx),
                    "templates" => open_templates_dialog(host),
                    _ => {}
                }
            }),
            highlight: Rc::new(|host: &mut H, row| host.create_ui_mut().menu_highlight = row),
            dismiss: Box::new(|host: &mut H, _tx| {
                let ui = host.create_ui_mut();
                ui.menu_open = false;
                ui.menu_highlight = None;
            }),
        },
        &look.m,
        &look.p,
        &look.t,
    )
}

/// The New bot dialog (`BotCreateFlow`).
pub fn bot_create_dialog<H: BotCreateHost + 'static>(host: &H, look: &Look, viewport: (f32, f32)) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.create_ui();
    let catalog = host.capability_catalog().or_else(|| ui.create_catalog.clone());
    let no_model = catalog.as_ref().is_some_and(|catalog| first_available_model(catalog).is_none());
    let trimmed = ui.create_name.text.trim();
    let busy = ui.create_busy;
    let confirm_label = if no_model {
        "Set up…".to_owned()
    } else if busy {
        "Creating…".to_owned()
    } else {
        "Create".to_owned()
    };
    let confirm_disabled = !no_model && trimmed.is_empty();
    let mut state = DialogState::new();
    state.open = true;
    state.busy = busy;
    state.allow_cancel_while_busy = false;

    let footer = dialog_footer(
        DialogActions::<H> {
            key: CREATE_DIALOG_KEY,
            cancel_label: Some("Cancel"),
            confirm_label: Some(&confirm_label),
            confirm_hidden: false,
            confirm_disabled,
            confirm_destructive: false,
            on_cancel: Box::new(|host: &mut H, _tx: &mut Tx| close_create_dialog(host)),
            on_confirm: Box::new(|host: &mut H, tx: &mut Tx| confirm_create_dialog(host, tx)),
        },
        &state,
        p,
        t,
    );

    let shown_name = if trimmed.is_empty() { "New Bot".to_owned() } else { trimmed.to_owned() };
    let mut body = col().key("bot-create-body").w_full().items_center().gap(16.0);
    body = body
        .child(bot_avatar(&BotAvatarProps::new(ui.create_avatar.clone(), shown_name).size(BotAvatarSize::Preview), p));
    if let Some(error) = &ui.create_error {
        body = body.child(callout(error.clone(), None, Some(Tone::Red), p, t).w_full());
    }
    if no_model {
        body = body.child(
            col()
                .key("bot-create-no-model")
                .role("status")
                .w_full()
                .radius(RADII.card)
                .fill(p.well)
                .padding(12.0)
                .child(text(BOT_NO_MODEL_MESSAGE).font(t.small).color(p.text).wrap()),
        );
    }
    body = body.child(
        input_submitting::<H>(
            CREATE_NAME_KEY,
            "Name your Bot",
            &ui.create_name,
            create_name_edit::<H>,
            "Name your Bot",
            (false, busy),
            Focus { focused: ui.create_name_focused, set: set_create_name_focused::<H> },
            Some(submit_create_on_enter::<H>),
            p,
            t,
        )
        .w_full(),
    );
    let on_change: LookChange<H> =
        Rc::new(|host: &mut H, avatar: BotAvatarRecipe| host.create_ui_mut().create_avatar = avatar);
    body = body.child(bot_look_picker(ui.create_avatar.clone(), busy, on_change, p, t));
    body = body.child(
        text("It asks what you’d like help with, then sets itself up.")
            .font(t.small)
            .color(p.text2)
            .align(rune::Align::Center)
            .wrap(),
    );

    let el = dialog::<H>(
        DialogFrame {
            key: CREATE_DIALOG_KEY,
            title: "New bot",
            description: None,
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &state,
        body,
        Some(footer),
        |host: &mut H, _tx: &mut Tx| close_create_dialog(host),
        &look.m,
        p,
        t,
    );
    live_guard_you(el)
}

fn connection_icon_tile(suggestion: &BotConnectionSuggestion, p: &Pal) -> El {
    el().key(format!("template-app-icon-{}", suggestion.plugin_id))
        .a11y_hidden()
        .size(24.0, 24.0)
        .radius(RADII.control)
        .fill(p.well)
        .items_center()
        .justify_center()
        .child(icon(&lucide::LINK, 14.0).color(p.text))
}

fn template_sample(preset: &BotPreset, fill: rune::Color, p: &Pal, t: &Type) -> El {
    let mut sample = col()
        .role("group")
        .label(format!("What {} writes", preset.name))
        .w_full()
        .radius(RADII.card)
        .fill(fill)
        .padding(12.0)
        .gap(2.0);
    for line in &preset.sample {
        sample = sample.child(text(line.clone()).font(t.small).color(p.text2).wrap());
    }
    sample
}

fn adds_row<H: BotCreateHost + 'static>(
    host: &H,
    preset_id: &str,
    row_id: &str,
    title: &str,
    body: Option<String>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let row_key = format!("{preset_id}:{row_id}");
    let open = host.create_ui().template_open_rows.contains(&row_key);
    let button_key = format!("template-adds-{preset_id}-{row_id}");
    let Some(body) = body else {
        return col()
            .key(format!("template-adds-row-{preset_id}-{row_id}"))
            .px(12.0)
            .py(10.0)
            .child(text(title.to_owned()).font(t.small).color(p.text));
    };
    let mut row_el = col().key(format!("template-adds-row-{preset_id}-{row_id}")).w_full();
    let toggle_key = row_key.clone();
    row_el = row_el.child(
        Button::<H>::new(button_key.clone(), title)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .expanded(open)
            .trailing_icon(&lucide::CHEVRON_DOWN)
            .on_press(move |host: &mut H, _tx: &mut Tx| toggle_template_row(host, toggle_key.clone()))
            .build(p, t)
            .w_full(),
    );
    if open {
        row_el = row_el.child(
            col()
                .key(format!("template-adds-{preset_id}-{row_id}-body"))
                .px(12.0)
                .pb(12.0)
                .child(text(body).font(t.small).color(p.text2).wrap()),
        );
    }
    row_el
}

fn template_detail<H: BotCreateHost + 'static>(host: &H, preset: &BotPreset, existing: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let routine = template_routine_line(preset, Some(current_year()));
    let apps: Vec<BotConnectionSuggestion> =
        preset.suggested_connections.iter().filter_map(|id| connection_suggestion_for(id)).collect();
    let mut root = col().key("template-detail").data(TemplateDetailMarker(preset.id.clone())).w_full().gap(16.0);

    let avatar_recipe = BotAvatarRecipe { version: 1, shape: preset.avatar.shape, color: preset.avatar.color };
    let mut head = row().items_center().gap(12.0);
    head =
        head.child(bot_avatar(&BotAvatarProps::new(avatar_recipe, preset.name.clone()).size(BotAvatarSize::Large), p));
    head = head.child(
        col().min_w(0.0).gap(2.0).child(text(preset.name.clone()).font(t.strong).color(p.text)).child(
            text(if existing { "You already have this Bot.".to_owned() } else { preset.subtitle.clone() })
                .font(t.small)
                .color(p.text2),
        ),
    );
    root = root.child(head);
    root = root.child(template_sample(preset, p.well, p, t));

    let mut adds = col().key("template-adds").role("region").label("Adds").w_full().gap(4.0);
    adds = adds.child(text("Adds").font(t.small_strong).color(p.text2).role("heading").level(4));
    let mut adds_list = col().key("template-adds-list").role("list").w_full().radius(RADII.card).fill(p.well);
    adds_list = adds_list.child(adds_row::<H>(
        host,
        &preset.id,
        "instructions",
        "Instructions",
        Some(preset.instructions.clone()),
        look,
    ));
    if let (Some(routine_line), Some(suggested)) = (routine, preset.suggested_routine.as_ref()) {
        adds_list = adds_list.child(adds_row::<H>(
            host,
            &preset.id,
            "routine",
            &routine_line,
            Some(format!("{}: {}", suggested.name, suggested.prompt)),
            look,
        ));
    }
    adds = adds.child(adds_list);
    root = root.child(adds);

    if !apps.is_empty() {
        let mut section = col().key("template-works-with").role("region").label("Works with").w_full().gap(4.0);
        section = section.child(text("Works with").font(t.small_strong).color(p.text2).role("heading").level(4));
        let mut app_list = col().key("template-works-with-list").role("list").w_full().gap(4.0);
        for app in &apps {
            let connected = host.connection_connected(&app.plugin_id);
            let mut app_row = row()
                .key(format!("template-app-{}", app.plugin_id))
                .data(TemplateAppMarker(app.plugin_id.clone()))
                .w_full()
                .items_center()
                .gap(8.0)
                .py(4.0);
            app_row = app_row.child(connection_icon_tile(app, p));
            app_row = app_row.child(text(app.name.clone()).font(t.small).color(p.text).grow(1.0));
            if connected {
                app_row = app_row.child(
                    row()
                        .items_center()
                        .gap(4.0)
                        .child(icon(&lucide::CHECK, 14.0).color(p.status(Tone::Green).ink))
                        .child(text("Connected").font(t.small).color(p.text2)),
                );
            } else {
                app_row = app_row.child(text("Not connected").font(t.small).color(p.text3));
            }
            app_list = app_list.child(app_row);
        }
        section = section.child(app_list);
        section = section.child(
            text("Nothing connects on its own. Connect apps in Settings when you’re ready.")
                .font(t.small)
                .color(p.text3)
                .wrap(),
        );
        root = root.child(section);
    }
    root
}

/// Marker on one "Works with" app row (`data-works-with`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateAppMarker(pub String);

/// The Templates dialog (`BotTemplatesDialog`).
pub fn bot_templates_dialog<H: BotCreateHost + 'static>(host: &H, look: &Look, viewport: (f32, f32)) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.create_ui();
    if !ui.templates_open {
        return el();
    }
    let presets = host.template_presets();
    let chosen = ui.templates_chosen.as_ref().and_then(|id| presets.iter().find(|preset| &preset.id == id));
    let made = host.preset_bots();
    let existing_id = chosen.and_then(|preset| made.get(&preset.id).cloned());
    let busy = ui.templates_busy;

    let mut state = DialogState::new();
    state.open = true;
    state.busy = busy;
    state.allow_cancel_while_busy = false;

    let title: String;
    let description: Option<String>;
    let footer: El;
    let body: El;
    let size: DialogSize;

    if let Some(preset) = chosen {
        title = preset.name.clone();
        description = None;
        size = DialogSize::Default;
        let confirm_label = if existing_id.is_some() {
            "Open".to_owned()
        } else if busy {
            "Creating…".to_owned()
        } else {
            "Create bot".to_owned()
        };
        footer = dialog_footer(
            DialogActions::<H> {
                key: TEMPLATES_DIALOG_KEY,
                cancel_label: Some("Back"),
                confirm_label: Some(&confirm_label),
                confirm_hidden: false,
                confirm_disabled: false,
                confirm_destructive: false,
                on_cancel: Box::new(|host: &mut H, _tx: &mut Tx| template_back(host)),
                on_confirm: Box::new(|host: &mut H, tx: &mut Tx| confirm_templates_dialog(host, tx)),
            },
            &state,
            p,
            t,
        );
        let mut col_body = col().key("template-dialog-body").w_full().gap(12.0);
        if let Some(error) = &ui.templates_error {
            col_body = col_body.child(callout(error.clone(), None, Some(Tone::Red), p, t).w_full());
        }
        col_body = col_body.child(template_detail::<H>(host, preset, existing_id.is_some(), look));
        body = col_body;
    } else {
        title = "Templates".to_owned();
        description = Some(
            "Ready-made Bots. Each one starts with its own instructions, and any routine stays paused until you turn it on."
                .to_owned(),
        );
        size = DialogSize::Large;
        footer = dialog_footer(
            DialogActions::<H> {
                key: TEMPLATES_DIALOG_KEY,
                cancel_label: None,
                confirm_label: None,
                confirm_hidden: true,
                confirm_disabled: false,
                confirm_destructive: false,
                on_cancel: Box::new(|host: &mut H, _tx: &mut Tx| close_templates_dialog(host)),
                on_confirm: Box::new(|_host: &mut H, _tx: &mut Tx| {}),
            },
            &state,
            p,
            t,
        );
        let mut list = col().key(TEMPLATES_LIST_KEY).role("list").label("Templates").w_full().gap(12.0);
        for candidate in &presets {
            let card_key = format!("template-card-{}", candidate.id);
            let aria_label = format!("{}: {}", candidate.name, candidate.subtitle);
            let candidate_id = candidate.id.clone();
            let avatar_recipe =
                BotAvatarRecipe { version: 1, shape: candidate.avatar.shape, color: candidate.avatar.color };
            let mut content = col().w_full().items_start().gap(12.0);
            let head = row()
                .items_center()
                .gap(12.0)
                .child(bot_avatar(
                    &BotAvatarProps::new(avatar_recipe, candidate.name.clone()).size(BotAvatarSize::Medium),
                    p,
                ))
                .child(
                    col()
                        .min_w(0.0)
                        .child(text(candidate.name.clone()).font(t.strong).color(p.text).truncate())
                        .child(text(candidate.subtitle.clone()).font(t.small).color(p.text2)),
                );
            content = content.child(head).child(template_sample(candidate, p.control, p, t));
            let card = Button::<H>::new(card_key, aria_label.clone())
                .aria_label(aria_label)
                .variant(Variant::Filled)
                .content(content)
                .on_press(move |host: &mut H, _tx: &mut Tx| choose_template(host, candidate_id.clone()))
                .build(p, t)
                .w_full();
            list = list.child(card);
        }
        body = list;
    }

    let el = dialog::<H>(
        DialogFrame {
            key: TEMPLATES_DIALOG_KEY,
            title: &title,
            description: description.as_deref(),
            size,
            layer: DialogLayer::Modal,
            viewport,
        },
        &state,
        body,
        Some(footer),
        |host: &mut H, _tx: &mut Tx| close_templates_dialog(host),
        &look.m,
        p,
        t,
    );
    live_guard_you(el)
}

/// The empty Bots page with New bot and Templates, the toolbar Create menu and both dialogs —
/// the create-flow surface of `BotsView`'s `BotsIndex`.
pub fn bots_create_page<H: BotCreateHost + 'static>(host: &H, look: &Look, viewport: (f32, f32)) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.create_ui();
    let bots = host.bots_list();
    let mut root = col().key("bots-create-page").w(viewport.0).h(viewport.1).fill(p.background).padding(24.0).gap(16.0);
    let header = row()
        .key("bots-page-header")
        .w_full()
        .items_center()
        .justify_between()
        .child(text("Bots").font(t.heading2).color(p.text))
        .child(create_menu_trigger::<H>(ui.menu_open, p, t));
    root = root.child(header);
    if bots.is_empty() {
        let actions = row()
            .gap(8.0)
            .child(
                Button::<H>::new("bots-empty-new-bot", "New bot")
                    .variant(Variant::Accent)
                    .size(Size::Medium)
                    .icon(&lucide::PLUS)
                    .on_press(|host: &mut H, tx: &mut Tx| open_create_dialog(host, tx))
                    .build(p, t),
            )
            .child(
                Button::<H>::new("bots-empty-templates", "Templates")
                    .variant(Variant::Filled)
                    .size(Size::Medium)
                    .icon(&lucide::LAYOUT_TEMPLATE)
                    .on_press(|host: &mut H, _tx: &mut Tx| open_templates_dialog(host))
                    .build(p, t),
            );
        let empty = col()
            .key("bots-empty-state")
            .role("status")
            .items_center()
            .gap(4.0)
            .px(24.0)
            .py(40.0)
            .child(text("No Bots yet").font(t.strong).color(p.text))
            .child(
                text("A Bot is a helper with its own chat, memory and routines. Name one and tell it what you need, or start from a template.")
                    .font(t.small)
                    .color(p.text2)
                    .max_w(384.0)
                    .wrap(),
            )
            .child(actions.mt(16.0));
        root = root.child(empty);
    } else {
        root = root.child(
            col().key("bots-opening").role("status").child(text("Opening your Bot").font(t.small).color(p.text2)),
        );
    }
    if ui.menu_open {
        root = root.child(create_menu::<H>(host, look));
    }
    if ui.create_open {
        root = root.child(bot_create_dialog::<H>(host, look, viewport));
    }
    if ui.templates_open {
        root = root.child(bot_templates_dialog::<H>(host, look, viewport));
    }
    root
}
