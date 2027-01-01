//! The claim a run is reported with when it was stopped before it had one.

use aiden_bots::capability::bindings::BoundBotProviderModel;
use aiden_bots::capability::shared::{BotCapabilityOption, BotModelOption};
use aiden_bots::peers::authority::BotPeerRootBudget;
use aiden_bots::routine_models::{BotExecutionClaim, BotExecutionModelChoice};

use crate::harness_host::SessionSlot;

pub(super) fn empty_claim(slot: &SessionSlot) -> BotExecutionClaim {
    let bot_id = slot.bot_id();
    BotExecutionClaim {
        version: 1,
        id: String::new(),
        bot_id: bot_id.to_owned(),
        request_id: String::new(),
        bot_incarnation: String::new(),
        routine_id: slot.routine_id().map(str::to_owned),
        routine_incarnation: None,
        config_revision: None,
        primary: BotExecutionModelChoice { binding: empty_binding(), thinking_level: "off".to_owned() },
        fallback: None,
        vision: None,
        actual: "primary".to_owned(),
        fallback_reason: None,
        admitted_at: 0,
        started_at: None,
        submission_id: None,
        scheduled_for: None,
        timezone: None,
        trigger_kind: None,
        connector_server_id: None,
        connector_restriction: None,
        root: BotPeerRootBudget { bot_id: bot_id.to_owned(), request_id: String::new(), routine_run_id: None },
        peer: None,
        peer_root: None,
        delivery_quiet: None,
    }
}

fn empty_binding() -> BoundBotProviderModel {
    BoundBotProviderModel {
        provider_option: BotCapabilityOption {
            id: String::new(),
            label: String::new(),
            available: false,
            description: None,
        },
        model_option: BotModelOption {
            id: String::new(),
            label: String::new(),
            available: false,
            supports_images: None,
        },
        source_provider_id: String::new(),
        source_model_id: String::new(),
        connection_fingerprint: String::new(),
        provider_exact_fingerprint: String::new(),
        model_fingerprint: String::new(),
        model_exact_fingerprint: String::new(),
    }
}
