//! Bot delivery domain (`main/services/bot-delivery/*`).

pub mod funnel;
pub mod gate;
pub mod log;

pub use funnel::{
    AlwaysNowGate, BOT_DELIVERY_LIMIT_NOTE, BOT_DELIVERY_REQUEST_PREFIX, BotDeliveryFunnel, BotDeliveryFunnelDeps,
    BotDeliveryFunnelGate, BotDeliveryInput, BotDeliveryOutcome, BotDeliveryRoutineTask, away_digest_body,
};
pub use gate::{
    BOT_DELIVERY_COUNTED_CLASSES, BotDeliveryDecision, BotDeliveryGateDeps, BotDeliveryGateInput, counted_today,
    create_bot_delivery_gate, decide_bot_delivery, in_quiet_hours, local_day, quiet_hours_end, zoned_instant,
};
pub use log::{
    BOT_DELIVERIES_DUE_MAX, BOT_DELIVERIES_FILE, BOT_DELIVERIES_MAX, BotDeliveryAppendInput, BotDeliveryChannel,
    BotDeliveryClass, BotDeliveryHistoryFullError, BotDeliveryLog, BotDeliveryLogError, BotDeliveryPeerSettlementFacts,
    BotDeliveryPublication, BotDeliveryRow, FnPublication, delivery_visible_at,
};
