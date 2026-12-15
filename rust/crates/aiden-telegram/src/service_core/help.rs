//! `/help` copy for the Telegram operator commands.

/// Help text for ordinary Telegram chats.
pub const TELEGRAM_HELP_TEXT: &str = "\
🤖 Aiden Telegram Agent

Send any message and I'll respond as Aiden.

Commands:
/start — open the operator menu
/compact — compact the current session
/next — stop this turn and run the next queued prompt
/continue — queue a continuation prompt
/abort — abort the active turn
/stop — abort the turn and clear the queue
/status — show runtime status and controls
/model — choose the Telegram model
/thinking — choose reasoning effort
/steer <guidance> — add guidance to the running response without stopping it
/queue [prompt] — inspect the queue or add a follow-up
/interrupt <prompt> — stop this turn and run your replacement next
/new — compact a bound Bot conversation without replacing it
/workspace — list and choose a workspace
/settings — open Telegram agent settings

A true same-thread /new session is not exposed because Aiden does not yet have a safe remote session-replacement API.";

/// Help text for durable Bot-bound Telegram chats.
pub const TELEGRAM_DURABLE_BOT_HELP_TEXT: &str = "\
🤖 Aiden Telegram Agent (Bot conversation)

Messages sent here go to this Bot's permanent durable session.

Commands:
/start — open the Bot status and control menu
/status — show Bot runtime status and controls
/queue [prompt] — inspect follow-up behavior or add a durable follow-up
/continue [prompt] — add a continuation follow-up to this Bot's session
/stop — stop the active Bot reply and withdraw queued follow-ups
/abort — stop the active Bot reply and withdraw queued follow-ups
/new — compact this Bot's conversation while keeping its identity
/compact — compact this Bot's conversation
/workspace — inspect this Bot's fixed workspace
/settings — open Telegram rendering and voice settings

Unavailable on durable Bot chats: /interrupt, /next, /steer, per-item queue editing, and explicit /skill commands.";
