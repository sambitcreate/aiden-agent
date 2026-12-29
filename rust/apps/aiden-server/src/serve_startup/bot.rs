//! The durable Bots of `aiden serve`. Their conversations run in the shared `BotSessionService` and
//! their memory is in `MEMORY.md` and `USER.md`, as in the desktop app and the npm CLI
//! (`packages/cli/src/bot-durable.ts:178-783`).

pub(super) mod access;
pub(super) mod authority;
pub(super) mod command;
mod connections;
pub(super) mod erase;
pub(super) mod helper;
mod hooks;
pub(super) mod host;
pub(super) mod inventory;
pub(super) mod messages;
mod old_chats;
mod old_folder;
pub(super) mod open;
mod presets;
pub(super) mod remote;
mod sessions;
pub(super) mod signals;
pub(super) mod snapshot;
pub(super) mod tools;
pub(super) mod turns;
