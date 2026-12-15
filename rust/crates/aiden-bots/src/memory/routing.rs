//! Which store a fact belongs in, shared by the tool, the prompt guidance and the background
//! review: `main/services/bot-memory/routing.ts`.

/// `BOT_MEMORY_USER_ROUTE`.
pub const BOT_MEMORY_USER_ROUTE: &str =
    "the person's profile: who they are, how they like to be helped and spoken to, standing preferences, daily rhythm";

/// `BOT_MEMORY_NOTES_ROUTE`.
pub const BOT_MEMORY_NOTES_ROUTE: &str = "your working notes: their projects, work and the people and places in their life, background you looked up for them, promises and follow-ups you made, and what you learned about helping them well";
