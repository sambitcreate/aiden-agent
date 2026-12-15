//! Bot Open Work subsystem:
//! `renderer/shared/bot-open-work.ts`,
//! `main/services/bot-open-work/{store,service,stop,provenance,tool,prompt}.ts`,
//! `main/services/bot-open-work-host-origin.ts`.

pub mod host_origin;
pub mod parse;
pub mod prompt;
pub mod provenance;
pub mod service;
pub mod stop;
pub mod store;
pub mod tool;
pub mod types;

pub use host_origin::{BotRoutineOriginSender, create_bot_open_work_routine_origin, create_bot_routine_origin_sender};
pub use parse::{parse_bot_open_work_evidence, parse_bot_open_work_mutation, parse_bot_open_work_snapshot};
pub use prompt::{BOT_OPEN_WORK_UNREADABLE, bot_open_work_prompt_tail, render_bot_open_work};
pub use provenance::{
    BotOpenWorkRoutineOriginFn, BotRoutineInputOrigin, BotToolCallEntry, BotToolCallSubmission,
    IssuedBotRoutineInputOrigin, is_issued_bot_routine_input_origin, issue_bot_routine_input_origin,
    parse_bot_routine_input_origin, resolve_bot_open_work_origin,
};
pub use service::{BotOpenWorkPeerPort, BotOpenWorkService, BotOpenWorkServiceOptions};
pub use stop::{
    BotLinkedWorkEvidence, BotLinkedWorkExecutionPort, BotLinkedWorkInspection, BotLinkedWorkStopOptions,
    BotLinkedWorkStopOutcome, LinkedWorkHarness, inspect_linked_bot_work, read_linked_bot_work_evidence,
    stop_linked_bot_work,
};
pub use store::{
    BOT_OPEN_WORK_FILE, BOT_OPEN_WORK_STORE_LIMITS, BotOpenWorkOrigin, BotOpenWorkStore, BotOpenWorkStoreOptions,
    PeerReservation, PeerReservationInput, PublicationGuard,
};
pub use tool::{BOT_OPEN_WORK_TOOL, BotOpenWorkTool, BotOpenWorkToolArgs, BotOpenWorkToolPorts};
pub use types::*;
