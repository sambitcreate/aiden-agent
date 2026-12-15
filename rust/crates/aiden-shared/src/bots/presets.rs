//! Bot Templates (plan §4.3): the four starter Bots, versioned (`renderer/shared/bot-presets.ts`).
//! Also the silent first Bot (§4.1): "Chief", with a random look and the starter instructions.

use super::util::js_trim;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::bot_types::{
    BOT_AVATAR_COLORS, BOT_AVATAR_SHAPES, BotAvatarAppearance, BotAvatarColor, BotAvatarShape, BotCreateInput,
    BotDefinition, DEFAULT_BOT_AVATAR,
};
use super::routine_schedule::BotRoutineSchedule;

/// `BotPresetCharacter`: one recipe colour and one recipe shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotPresetCharacter {
    /// Sprite body.
    pub shape: BotAvatarShape,
    /// Tint.
    pub color: BotAvatarColor,
}

/// `BotPresetRoutineSchedule`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotPresetRoutineSchedule {
    /// Daily at a `H:MM` time.
    Daily {
        /// `H:MM` or `HH:MM`.
        time: &'static str,
    },
    /// Weekdays at a `H:MM` time.
    Weekdays {
        /// `H:MM` or `HH:MM`.
        time: &'static str,
    },
    /// Chosen weekdays (0 = Sunday).
    Weekly {
        /// Days.
        days: &'static [u8],
        /// `H:MM` or `HH:MM`.
        time: &'static str,
    },
}

/// `BotPresetRoutine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPresetRoutine {
    /// Routine name.
    pub name: &'static str,
    /// Friendly schedule.
    pub schedule: BotPresetRoutineSchedule,
    /// Routine prompt.
    pub prompt: &'static str,
}

/// `BotPreset`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPreset {
    /// Template id.
    pub id: &'static str,
    /// Template version, bumped when what the template adds changes.
    pub version: u32,
    /// Bot name.
    pub name: &'static str,
    /// One-line subtitle.
    pub subtitle: &'static str,
    /// Starter character.
    pub avatar: BotPresetCharacter,
    /// Instructions.
    pub instructions: &'static str,
    /// Catalog plugin ids resolvable with `connection_suggestion_for`.
    pub suggested_connections: &'static [&'static str],
    /// Suggested routine.
    pub suggested_routine: Option<BotPresetRoutine>,
    /// Made-up sample lines.
    pub sample: &'static [&'static str],
}

/// `BOT_PRESETS`.
pub const BOT_PRESETS: &[BotPreset] = &[
    BotPreset {
        id: "chief-of-staff",
        version: 1,
        name: "Chief of Staff",
        subtitle: "Keeps your week on track",
        avatar: BotPresetCharacter { shape: BotAvatarShape::Hex, color: BotAvatarColor::Periwinkle },
        instructions: "You help me stay on top of my week.\nKeep track of what I've promised, what's coming up, and what needs a reply.\nBe brief. Lead with what matters most today, then the rest.\nWhen you need a decision from me, offer a few clear choices.",
        suggested_connections: &["gmail", "google-calendar", "notion"],
        sample: &[
            "Today: design review at 10, Priya’s draft is due at 3.",
            "Two emails still need a reply: the venue and the invoice.",
            "Want me to block an hour for the deck?",
        ],
        suggested_routine: Some(BotPresetRoutine {
            name: "Morning brief",
            schedule: BotPresetRoutineSchedule::Weekdays { time: "8:00" },
            prompt: "Give me a short brief for today: meetings, deadlines, and anything I should reply to.",
        }),
    },
    BotPreset {
        id: "meal-planner",
        version: 1,
        name: "Meal Planner",
        subtitle: "Plans meals and shopping lists",
        avatar: BotPresetCharacter { shape: BotAvatarShape::Drop, color: BotAvatarColor::Peach },
        instructions: "You plan meals for me for the week.\nAsk about tastes, allergies, and how much time I have to cook before you plan.\nGive a simple plan, a cooking order, and one shopping list grouped by aisle.\nReuse ingredients so little goes to waste.",
        suggested_connections: &["notion"],
        sample: &[
            "Mon: lemon chicken with rice. Tue: leftovers in wraps.",
            "Shopping, produce: lemons, spinach, 2 onions.",
            "Cook the rice once on Monday for both nights.",
        ],
        suggested_routine: Some(BotPresetRoutine {
            name: "Weekly meal plan",
            schedule: BotPresetRoutineSchedule::Weekly { days: &[0], time: "9:00" },
            prompt: "Plan this week's meals and the shopping list.",
        }),
    },
    BotPreset {
        id: "inbox-helper",
        version: 1,
        name: "Inbox Helper",
        subtitle: "Sorts email and drafts replies",
        avatar: BotPresetCharacter { shape: BotAvatarShape::Cloud, color: BotAvatarColor::Sky },
        instructions: "You help me get through my email.\nSort messages into: needs a reply, worth reading, and can wait.\nDraft short, friendly replies in my voice, and never send anything without asking me first.",
        suggested_connections: &["gmail", "outlook-email"],
        sample: &[
            "Needs a reply (3): the landlord, Sam, the dentist.",
            "Draft to Sam: “Thursday works, see you at 6.”",
            "Can wait: 12 newsletters and receipts.",
        ],
        suggested_routine: Some(BotPresetRoutine {
            name: "Inbox wrap-up",
            schedule: BotPresetRoutineSchedule::Weekdays { time: "17:00" },
            prompt: "Tell me which emails from today still need a reply, with a draft for each.",
        }),
    },
    BotPreset {
        id: "researcher",
        version: 1,
        name: "Researcher",
        subtitle: "Digs into topics and sums them up",
        avatar: BotPresetCharacter { shape: BotAvatarShape::Orb, color: BotAvatarColor::Mint },
        instructions: "You research topics for me.\nLook things up, compare sources, and say how sure you are.\nStart with a short answer, then the details, then links to where you found them.",
        suggested_connections: &["notion", "composio"],
        sample: &[
            "Short answer: yes, heat pumps save money in mild winters.",
            "Fairly sure. Three of four sources agree.",
            "Details and links below.",
        ],
        suggested_routine: None,
    },
];

/// `getBotPreset`.
pub fn get_bot_preset(id: &str) -> Option<&'static BotPreset> {
    BOT_PRESETS.iter().find(|preset| preset.id == id)
}

fn normalize_time(time: &str) -> String {
    let (hour, minute) = time.split_once(':').unwrap_or((time, "00"));
    format!("{:0>2}:{:0>2}", hour.trim(), minute.trim())
}

/// `botPresetRoutineSchedule`: a template routine's friendly schedule in the routines backend's
/// shape.
pub fn bot_preset_routine_schedule(schedule: &BotPresetRoutineSchedule) -> BotRoutineSchedule {
    match schedule {
        BotPresetRoutineSchedule::Daily { time } => BotRoutineSchedule::Daily { time: normalize_time(time) },
        BotPresetRoutineSchedule::Weekdays { time } => BotRoutineSchedule::Weekdays { time: normalize_time(time) },
        BotPresetRoutineSchedule::Weekly { days, time } => {
            BotRoutineSchedule::Weekly { days: days.to_vec(), time: normalize_time(time) }
        }
    }
}

/// `botPresetIdempotencyKey`.
pub fn bot_preset_idempotency_key(preset_id: &str) -> String {
    format!("preset:{preset_id}")
}

/// `botPresetAvatar`: the default recipe with the preset's shape and colour.
pub fn bot_preset_avatar(preset: &BotPreset) -> BotAvatarAppearance {
    BotAvatarAppearance { version: DEFAULT_BOT_AVATAR.version, shape: preset.avatar.shape, color: preset.avatar.color }
}

/// `botPresetCreateInput`.
pub fn bot_preset_create_input(preset: &BotPreset) -> BotCreateInput {
    BotCreateInput {
        name: preset.name.to_owned(),
        description: Some(preset.subtitle.to_owned()),
        instructions: preset.instructions.to_owned(),
        avatar: bot_preset_avatar(preset),
    }
}

/// `BOT_STARTER_INSTRUCTIONS`.
pub const BOT_STARTER_INSTRUCTIONS: &str = "You don't have a job yet.\nAsk me what I'd like you to help with.\nOnce I tell you, write yourself a short description and first instructions with update_bot, then get started.";

/// `botHasNoJobYet`.
pub fn bot_has_no_job_yet(instructions: &str) -> bool {
    js_trim(instructions) == BOT_STARTER_INSTRUCTIONS
}

/// `BOT_FIRST_BOT_NAME`.
pub const BOT_FIRST_BOT_NAME: &str = "Chief";
/// `BOT_FIRST_BOT_KEY`.
pub const BOT_FIRST_BOT_KEY: &str = "first-bot";

/// `randomBotAvatar`: a random colour and shape using `random` in `[0, 1)`.
pub fn random_bot_avatar(mut random: impl FnMut() -> f64) -> BotAvatarAppearance {
    let pick = |values: &[&'static str], roll: f64| -> &'static str {
        let index = (roll * values.len() as f64).floor() as usize;
        values[index.min(values.len().saturating_sub(1))]
    };
    let color_roll = random();
    let shape_roll = random();
    let color = BotAvatarColor::parse(pick(&BOT_AVATAR_COLORS, color_roll)).unwrap_or(DEFAULT_BOT_AVATAR.color);
    let shape = BotAvatarShape::parse(pick(&BOT_AVATAR_SHAPES, shape_roll)).unwrap_or(DEFAULT_BOT_AVATAR.shape);
    BotAvatarAppearance { version: DEFAULT_BOT_AVATAR.version, shape, color }
}

/// `botFirstCreateInput`: the silent first Bot: "Chief", a random look, no job yet.
pub fn bot_first_create_input(random: impl FnMut() -> f64) -> BotCreateInput {
    BotCreateInput {
        name: BOT_FIRST_BOT_NAME.to_owned(),
        description: None,
        instructions: BOT_STARTER_INSTRUCTIONS.to_owned(),
        avatar: random_bot_avatar(random),
    }
}

/// Persistence port for keyed creation. `create_bot` must store the creation key.
pub trait BotPresetStore: Send + Sync {
    /// Look up a Bot by its creation key.
    fn find_bot_by_creation_key(&self, key: &str) -> Option<BotDefinition>;
    /// Create a Bot and store the creation key.
    fn create_bot(&self, input: BotCreateInput, creation_key: &str) -> Result<BotDefinition, String>;
}

/// `BotPresetCreateResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPresetCreateResult {
    /// The Bot.
    pub bot: BotDefinition,
    /// True only for the call that made the Bot.
    pub created: bool,
}

/// `BOT_TEMPLATE_STALE_MESSAGE`.
pub const BOT_TEMPLATE_STALE_MESSAGE: &str = "This template changed. Close it and open it again.";

/// Keyed, idempotent creation: repeat and concurrent calls for one key return the same Bot, and
/// only one reports `created`.
pub struct KeyedBotCreator {
    store: Arc<dyn BotPresetStore>,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl KeyedBotCreator {
    /// Create a creator over `store`.
    pub fn new(store: Arc<dyn BotPresetStore>) -> Self {
        Self { store, locks: Mutex::new(HashMap::new()) }
    }

    fn key_lock(&self, key: &str) -> Arc<Mutex<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(locks.entry(key.to_owned()).or_insert_with(|| Arc::new(Mutex::new(()))))
    }

    /// Create (or find) the Bot for `key`.
    pub fn create(&self, key: &str, input: impl FnOnce() -> BotCreateInput) -> Result<BotPresetCreateResult, String> {
        let lock = self.key_lock(key);
        let _guard = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = self.store.find_bot_by_creation_key(key) {
            return Ok(BotPresetCreateResult { bot: existing, created: false });
        }
        let bot = self.store.create_bot(input(), key)?;
        Ok(BotPresetCreateResult { bot, created: true })
    }
}

/// `createKeyedBotCreator`.
pub fn create_keyed_bot_creator(store: Arc<dyn BotPresetStore>) -> KeyedBotCreator {
    KeyedBotCreator::new(store)
}

/// `CreateBotFromPreset`: `version` is the template version the person was shown; another refuses.
pub struct BotPresetCreator {
    create: KeyedBotCreator,
}

impl BotPresetCreator {
    /// Main-process handler logic for a Template's Create bot.
    pub fn create(&self, preset_id: &str, version: Option<u32>) -> Result<BotPresetCreateResult, String> {
        let Some(preset) = get_bot_preset(preset_id) else {
            return Err("That starter Bot isn't available.".to_owned());
        };
        if let Some(version) = version
            && version != preset.version
        {
            return Err(BOT_TEMPLATE_STALE_MESSAGE.to_owned());
        }
        self.create.create(&bot_preset_idempotency_key(preset.id), || bot_preset_create_input(preset))
    }
}

/// `createBotPresetCreator`.
pub fn create_bot_preset_creator(store: Arc<dyn BotPresetStore>) -> BotPresetCreator {
    BotPresetCreator { create: create_keyed_bot_creator(store) }
}
