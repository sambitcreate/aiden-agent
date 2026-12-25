//! The durable Bots of `aiden serve`. Their conversations run in the shared `BotSessionService` and
//! their memory is in `MEMORY.md` and `USER.md`, as in the desktop app and the npm CLI
//! (`packages/cli/src/bot-durable.ts:178-860`).

pub(super) mod access;
mod hooks;
pub(super) mod host;
pub(super) mod phone;
pub(super) mod snapshot;
pub(super) mod tools;
pub(super) mod turns;
