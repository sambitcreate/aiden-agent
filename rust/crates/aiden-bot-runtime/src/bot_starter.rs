//! Idempotent Bot creation from Templates and the silent first Bot ("Chief")
//! (`main/services/bot-runtime/bot-starter.ts` + `renderer/shared/bot-presets.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_bots::application_service::AppBotAccessUpdate;
pub use aiden_bots::types::BotCreateInput as BotStarterCreateInput;
use aiden_bots::types::{
    BOT_AVATAR_COLORS, BOT_AVATAR_SHAPES, BOT_STARTER_INSTRUCTIONS, BotAvatarAppearance, BotAvatarColor,
    BotAvatarShape, DEFAULT_BOT_AVATAR,
};
use aiden_schedule::types::BotRoutineSchedule;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;

use crate::bot_intro::send_bot_intro;
use crate::bot_session_service::BotSessionService;

pub mod creation_keys;

/// Idempotency key for the silent first Bot.
pub const BOT_FIRST_BOT_KEY: &str = "first-bot";

/// `BOT_TEMPLATE_STALE_MESSAGE` (`renderer/shared/bot-presets.ts`).
pub const BOT_TEMPLATE_STALE_MESSAGE: &str = "This template changed. Close it and open it again.";

/// The first Bot's name (`BOT_FIRST_BOT_NAME`).
pub const BOT_FIRST_BOT_NAME: &str = "Chief";

/// Idempotency key for a preset template (`preset:<id>`).
pub fn bot_preset_idempotency_key(preset_id: &str) -> String {
    format!("preset:{preset_id}")
}

/// Suggested routine attached (paused) to a Bot template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotPresetRoutine {
    pub name: String,
    pub schedule: BotRoutineSchedule,
    pub prompt: String,
}

/// When a template's routine runs (`BotPresetRoutineSchedule`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotPresetSchedule {
    Weekdays {
        time: &'static str,
    },
    /// Days count from Sunday (0).
    Weekly {
        days: &'static [u8],
        time: &'static str,
    },
}

/// A template's routine, before it is added to a Bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotPresetRoutineTemplate {
    pub name: &'static str,
    pub schedule: BotPresetSchedule,
    pub prompt: &'static str,
}

impl BotPresetRoutineTemplate {
    /// The routine in the routines backend's shape (`botPresetRoutineSchedule`).
    pub fn routine(&self) -> BotPresetRoutine {
        let schedule = match self.schedule {
            BotPresetSchedule::Weekdays { time } => BotRoutineSchedule::Weekdays { time: time.to_owned() },
            BotPresetSchedule::Weekly { days, time } => {
                BotRoutineSchedule::Weekly { days: days.to_vec(), time: time.to_owned() }
            }
        };
        BotPresetRoutine { name: self.name.to_owned(), schedule, prompt: self.prompt.to_owned() }
    }
}

/// Static Bot template definition (`BotPreset`).
#[derive(Debug, Clone)]
pub struct BotPreset {
    pub id: &'static str,
    pub version: u32,
    pub name: &'static str,
    pub subtitle: &'static str,
    pub avatar: BotAvatarAppearance,
    pub instructions: &'static str,
    /// Catalog plugin ids.
    pub suggested_connections: &'static [&'static str],
    pub suggested_routine: Option<BotPresetRoutineTemplate>,
    /// A short made-up sample of what this Bot writes.
    pub sample: &'static [&'static str],
}

const fn avatar(shape: BotAvatarShape, color: BotAvatarColor) -> BotAvatarAppearance {
    BotAvatarAppearance { shape, color, ..DEFAULT_BOT_AVATAR }
}

impl BotPreset {
    /// `botPresetCreateInput`.
    pub fn create_input(&self) -> BotStarterCreateInput {
        BotStarterCreateInput {
            name: self.name.to_owned(),
            description: Some(self.subtitle.to_owned()),
            instructions: self.instructions.to_owned(),
            avatar: self.avatar,
        }
    }
}

/// Built-in starter Bot templates (`BOT_PRESETS`).
pub const BOT_PRESETS: &[BotPreset] = &[
    BotPreset {
        id: "chief-of-staff",
        version: 1,
        name: "Chief of Staff",
        subtitle: "Keeps your week on track",
        avatar: avatar(BotAvatarShape::Hex, BotAvatarColor::Periwinkle),
        instructions: "You help me stay on top of my week.\nKeep track of what I've promised, what's coming up, and what needs a reply.\nBe brief. Lead with what matters most today, then the rest.\nWhen you need a decision from me, offer a few clear choices.",
        suggested_connections: &["gmail", "google-calendar", "notion"],
        sample: &[
            "Today: design review at 10, Priya’s draft is due at 3.",
            "Two emails still need a reply: the venue and the invoice.",
            "Want me to block an hour for the deck?",
        ],
        suggested_routine: Some(BotPresetRoutineTemplate {
            name: "Morning brief",
            schedule: BotPresetSchedule::Weekdays { time: "08:00" },
            prompt: "Give me a short brief for today: meetings, deadlines, and anything I should reply to.",
        }),
    },
    BotPreset {
        id: "meal-planner",
        version: 1,
        name: "Meal Planner",
        subtitle: "Plans meals and shopping lists",
        avatar: avatar(BotAvatarShape::Drop, BotAvatarColor::Peach),
        instructions: "You plan meals for me for the week.\nAsk about tastes, allergies, and how much time I have to cook before you plan.\nGive a simple plan, a cooking order, and one shopping list grouped by aisle.\nReuse ingredients so little goes to waste.",
        suggested_connections: &["notion"],
        sample: &[
            "Mon: lemon chicken with rice. Tue: leftovers in wraps.",
            "Shopping, produce: lemons, spinach, 2 onions.",
            "Cook the rice once on Monday for both nights.",
        ],
        suggested_routine: Some(BotPresetRoutineTemplate {
            name: "Weekly meal plan",
            schedule: BotPresetSchedule::Weekly { days: &[0], time: "09:00" },
            prompt: "Plan this week's meals and the shopping list.",
        }),
    },
    BotPreset {
        id: "inbox-helper",
        version: 1,
        name: "Inbox Helper",
        subtitle: "Sorts email and drafts replies",
        avatar: avatar(BotAvatarShape::Cloud, BotAvatarColor::Sky),
        instructions: "You help me get through my email.\nSort messages into: needs a reply, worth reading, and can wait.\nDraft short, friendly replies in my voice, and never send anything without asking me first.",
        suggested_connections: &["gmail", "outlook-email"],
        sample: &[
            "Needs a reply (3): the landlord, Sam, the dentist.",
            "Draft to Sam: “Thursday works, see you at 6.”",
            "Can wait: 12 newsletters and receipts.",
        ],
        suggested_routine: Some(BotPresetRoutineTemplate {
            name: "Inbox wrap-up",
            schedule: BotPresetSchedule::Weekdays { time: "17:00" },
            prompt: "Tell me which emails from today still need a reply, with a draft for each.",
        }),
    },
    BotPreset {
        id: "researcher",
        version: 1,
        name: "Researcher",
        subtitle: "Digs into topics and sums them up",
        avatar: avatar(BotAvatarShape::Orb, BotAvatarColor::Mint),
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

/// Lookup a built-in Bot template by id.
pub fn get_bot_preset(id: &str) -> Option<&'static BotPreset> {
    BOT_PRESETS.iter().find(|p| p.id == id)
}

/// The silent first Bot: "Chief", a random look, no job yet (`botFirstCreateInput`).
pub fn bot_first_create_input() -> BotStarterCreateInput {
    let random = uuid::Uuid::new_v4().into_bytes();
    BotStarterCreateInput {
        name: BOT_FIRST_BOT_NAME.to_owned(),
        description: None,
        instructions: BOT_STARTER_INSTRUCTIONS.to_owned(),
        avatar: BotAvatarAppearance {
            shape: BotAvatarShape::parse(BOT_AVATAR_SHAPES[usize::from(random[0]) % BOT_AVATAR_SHAPES.len()])
                .unwrap_or(DEFAULT_BOT_AVATAR.shape),
            color: BotAvatarColor::parse(BOT_AVATAR_COLORS[usize::from(random[1]) % BOT_AVATAR_COLORS.len()])
                .unwrap_or(DEFAULT_BOT_AVATAR.color),
            ..DEFAULT_BOT_AVATAR
        },
    }
}

/// Minimal Bot record returned by starter creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotStarterBot {
    pub id: String,
    pub name: String,
    pub instructions: String,
}

/// Result of [`BotStarter::start_from_preset`] or [`BotStarter::start_first`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotStartResult {
    pub bot: BotStarterBot,
    pub created: bool,
    pub introduced: bool,
}

/// Custom create callback (e.g. for a paired phone audience).
pub type BotStarterCustomCreate = Arc<
    dyn Fn(BotStarterCreateInput, String, String) -> Pin<Box<dyn Future<Output = Result<BotStarterBot, String>> + Send>>
        + Send
        + Sync,
>;

/// Options for [`BotStarter::start_from_preset`] / [`BotStarter::start_first`].
#[derive(Clone)]
pub struct BotStartOptions {
    /// The access the person confirmed.
    pub access: Option<AppBotAccessUpdate>,
    /// The template version the person was shown; another version refuses.
    pub version: Option<u32>,
    pub introduce: bool,
    pub create_bot: Option<BotStarterCustomCreate>,
}

impl Default for BotStartOptions {
    fn default() -> Self {
        Self { access: None, version: None, introduce: true, create_bot: None }
    }
}

/// Dependencies for [`BotStarter`].
pub struct BotStarterDeps {
    pub find_bot_by_creation_key: Arc<
        dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<Option<BotStarterBot>, String>> + Send>> + Send + Sync,
    >,
    pub mint_bot_id: Arc<dyn Fn() -> String + Send + Sync>,
    pub reserve_creation:
        Arc<dyn Fn(String, String) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>,
    /// Creates the Bot with the confirmed access, exactly this id, and its template id.
    pub create_bot: Arc<
        dyn Fn(
                BotStarterCreateInput,
                Option<AppBotAccessUpdate>,
                String,
                Option<String>,
            ) -> Pin<Box<dyn Future<Output = Result<BotStarterBot, String>> + Send>>
            + Send
            + Sync,
    >,
    pub add_paused_routine: Option<
        Arc<dyn Fn(String, BotPresetRoutine) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>,
    >,
    pub session: BotSessionService,
    pub on_intro_error: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
    pub on_routine_error: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
}

/// Crash-safe, idempotent starter Bot creator.
#[derive(Clone)]
pub struct BotStarter {
    deps: Arc<BotStarterDeps>,
    key_locks: Arc<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>>,
}

impl BotStarter {
    /// Construct a [`BotStarter`].
    pub fn new(deps: BotStarterDeps) -> Self {
        Self { deps: Arc::new(deps), key_locks: Arc::new(Mutex::new(HashMap::new())) }
    }

    fn key_lock(&self, key: &str) -> Arc<AsyncMutex<()>> {
        let mut map = self.key_locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(key.to_owned()).or_insert_with(|| Arc::new(AsyncMutex::new(()))).clone()
    }

    /// Trigger the one-time self-intro for `bot_id`.
    pub async fn introduce(&self, bot_id: &str) -> bool {
        match send_bot_intro(&self.deps.session, bot_id).await {
            Ok(sent) => sent,
            Err(err) => {
                if let Some(ref cb) = self.deps.on_intro_error {
                    cb(bot_id, &err);
                }
                false
            }
        }
    }

    async fn create_keyed(
        &self,
        key: String,
        preset_id: Option<String>,
        input: BotStarterCreateInput,
        options: BotStartOptions,
    ) -> Result<BotStartResult, String> {
        let lock = self.key_lock(&key);
        let _guard = lock.lock().await;
        if let Some(existing) = (self.deps.find_bot_by_creation_key)(key.clone()).await? {
            return Ok(BotStartResult { bot: existing, created: false, introduced: false });
        }
        let bot_id = (self.deps.mint_bot_id)();
        (self.deps.reserve_creation)(key.clone(), bot_id.clone()).await?;
        let bot = if let (Some(custom), Some(pid)) = (&options.create_bot, &preset_id) {
            custom(input, bot_id, pid.clone()).await?
        } else {
            (self.deps.create_bot)(input, options.access.clone(), bot_id, preset_id.clone()).await?
        };
        if let Some(ref pid) = preset_id
            && let Some(preset) = get_bot_preset(pid)
            && let Some(routine) = preset.suggested_routine
            && let Some(ref add_routine) = self.deps.add_paused_routine
        {
            if let Err(err) = add_routine(bot.id.clone(), routine.routine()).await
                && let Some(ref cb) = self.deps.on_routine_error
            {
                cb(&bot.id, &err);
            }
        }
        let introduced = if options.introduce { self.introduce(&bot.id).await } else { false };
        Ok(BotStartResult { bot, created: true, introduced })
    }

    /// Create (or return existing) Bot for `preset_id`.
    pub async fn start_from_preset(&self, preset_id: &str, options: BotStartOptions) -> Result<BotStartResult, String> {
        let preset = get_bot_preset(preset_id).ok_or("That starter Bot isn't available.")?;
        if let Some(expected_version) = options.version
            && expected_version != preset.version
        {
            return Err(BOT_TEMPLATE_STALE_MESSAGE.to_owned());
        }
        let input = preset.create_input();
        self.create_keyed(bot_preset_idempotency_key(preset_id), Some(preset_id.to_owned()), input, options).await
    }

    /// Create (or return existing) silent first Bot ("Chief").
    pub async fn start_first(&self, options: BotStartOptions) -> Result<BotStartResult, String> {
        self.create_keyed(BOT_FIRST_BOT_KEY.to_owned(), None, bot_first_create_input(), options).await
    }

    /// Map of `preset_id -> bot_id` for all live template Bots.
    pub async fn preset_bots(&self) -> Result<HashMap<String, String>, String> {
        let mut found = HashMap::new();
        for preset in BOT_PRESETS {
            if let Some(bot) = (self.deps.find_bot_by_creation_key)(bot_preset_idempotency_key(preset.id)).await? {
                found.insert(preset.id.to_owned(), bot.id);
            }
        }
        Ok(found)
    }
}

/// Construct a [`BotStarter`].
pub fn create_bot_starter(deps: BotStarterDeps) -> BotStarter {
    BotStarter::new(deps)
}
