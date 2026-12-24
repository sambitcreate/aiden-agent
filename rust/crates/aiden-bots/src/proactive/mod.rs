//! Proactive Bot primitives (`#1130` / B-20):
//! - Per-Bot persistent async continuation waits (`waits.json` / `await_event`)
//! - Tool-first routine silence tracker (`routine_no_update`)
//! - Per-routine pre-approved read-only connector action scope (`approvedReadActions`)

pub mod direct_routines;
pub mod no_update;
pub mod planning_answers;
pub mod read_scope;
pub mod waits;

pub use direct_routines::{BotRoutineDirectCreateInput, BotRoutineDirectPatchInput, parse_approved_reads_field};

pub use no_update::{
    BOT_ROUTINE_NO_UPDATE_CONSUMED_ENTRY_KIND, BOT_ROUTINE_NO_UPDATE_ENTRY_KIND, BOT_ROUTINE_NO_UPDATE_TOOL_NAME,
    RoutineNoUpdateTracker,
};
pub use planning_answers::routines_answer_brings_outside_words;
pub use read_scope::{
    BOT_ROUTINE_APPROVED_READ_ACTIONS_MAX, RoutineApprovedReadContext, is_safe_read_only_action_slug,
    parse_bot_routine_approved_read_action_slice, parse_bot_routine_approved_read_actions,
    routine_approved_read_call_allowed,
};
pub use waits::{
    BOT_AWAIT_EVENT_TOOL_NAME, BOT_OPEN_WAITS_HEADER, BOT_WAIT_DEFAULT_TTL_HOURS, BOT_WAIT_MAX_TTL_HOURS,
    BOT_WAIT_NOTE_MAX_CHARS, BOT_WAITS_FILE, BOT_WAITS_MAX_PER_BOT, BotWaitRecord, BotWaitStore, BotWaitStoreOptions,
    CreateBotWaitInput, render_active_bot_waits,
};
