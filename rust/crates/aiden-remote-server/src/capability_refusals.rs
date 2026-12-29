//! Which negotiable grants a device may not hold here, and what it hears
//! (`POST /device/capabilities`, `main/services/aiden-remote-router.ts`).

use aiden_remote_host::HostError;
use aiden_remote_proto::tokens::{HOST_CAPABILITIES, MOBILE_SIMULATOR_CAPABILITIES};
use aiden_remote_proto::{Capability, ErrorCode};

use crate::devices::{self, Device, HostSupport};

/// `AIDEN_REMOTE_PHONE_AGENT_OPT_IN_CAPABILITIES`: the delegated-agent opt-ins only phones read.
///
/// Offering them to a paired desktop would push `/server.serverCapabilities` past
/// [`aiden_remote_proto::MAX_DESKTOP_SERVER_CAPABILITIES`], and shipped desktops refuse the reply.
pub(crate) const PHONE_AGENT_OPT_INS: [Capability; 10] = [
    Capability::AgentsWorktrees,
    Capability::AgentsBackgroundV1,
    Capability::AgentsControlV1,
    Capability::AgentsQuestionsV1,
    Capability::AgentsAcceptanceV1,
    Capability::AgentsCustomV1,
    Capability::AgentsUsageV1,
    Capability::AgentsWatchdogV1,
    Capability::AgentsWorkflowsV1,
    Capability::AgentsWorkflowResumeV1,
];

/// Whether `capability` is a phone-only opt-in and `device` is a paired desktop.
pub(crate) fn refuses_phone_opt_in(device: &Device, capability: Capability) -> bool {
    device.is_desktop()
        && (matches!(
            capability,
            Capability::InboxEvents
                | Capability::RunsPromptSnapshot
                | Capability::AppProposalsRead
                | Capability::PushAlerts
        ) || PHONE_AGENT_OPT_INS.contains(&capability))
}

/// Why a negotiable capability cannot be granted here, checked in the TS order.
pub(crate) fn negotiation_refusal(device: &Device, capability: Capability, support: HostSupport) -> Option<HostError> {
    let token = capability.as_str();
    let not_found = |message: &str| Some(HostError::service(ErrorCode::NotFound, message, 404));
    if token.starts_with("app-controls:") {
        return Some(HostError::service(
            ErrorCode::CapabilityDenied,
            "Allow paired-device chat controls in Aiden Agent on your computer first.",
            403,
        ));
    }
    if let Some(message) = opt_in_group_message(token) {
        if support.opt_ins().contains(&capability) {
            return None;
        }
        return not_found(message);
    }
    if refuses_phone_opt_in(device, capability) {
        let message = match capability {
            Capability::InboxEvents => "Inbox hint streams are for paired phones.",
            Capability::RunsPromptSnapshot => "Run prompt snapshots are for paired phones.",
            Capability::AppProposalsRead => "App proposals are for paired phones.",
            Capability::PushAlerts => "Mobile push alerts are for paired phones.",
            _ => "Delegated agent mobile opt-in capabilities are for paired phones.",
        };
        return Some(HostError::service(ErrorCode::CapabilityDenied, message, 403));
    }
    match token {
        "inbox:events" => return not_found("Inbox hints are unavailable on this Aiden installation."),
        "runs:prompt-snapshot" => {
            return not_found("Run prompt snapshots are unavailable on this Aiden installation.");
        }
        "push:alerts" => return not_found("Mobile push alerts are unavailable on this Aiden installation."),
        "live:voice" => {
            if device.is_desktop() {
                return Some(HostError::service(
                    ErrorCode::CapabilityDenied,
                    "Live voice calls are made from a paired phone.",
                    403,
                ));
            }
            return not_found("Live voice is unavailable on this Aiden installation.");
        }
        "agents:worktrees" => return not_found("Agent worktree metadata is unavailable on this Aiden installation."),
        "agents:background-v1" => {
            return not_found("Background agent progress is unavailable on this Aiden installation.");
        }
        "agents:control-v1" => {
            return not_found("Delegated agent controls are unavailable on this Aiden installation.");
        }
        "agents:questions-v1" => {
            return not_found("Delegated agent questions are unavailable on this Aiden installation.");
        }
        "agents:acceptance-v1" => {
            return not_found("Delegated agent acceptance status is unavailable on this Aiden installation.");
        }
        "agents:custom-v1" => {
            return not_found("Delegated custom agent names are unavailable on this Aiden installation.");
        }
        "agents:usage-v1" => {
            return not_found("Delegated agent usage summaries are unavailable on this Aiden installation.");
        }
        "agents:watchdog-v1" => {
            return not_found("Delegated agent watchdog status is unavailable on this Aiden installation.");
        }
        "agents:workflows-v1" => {
            return not_found("Delegated agent workflow summaries are unavailable on this Aiden installation.");
        }
        "agents:workflow-resume-v1" => {
            return not_found("Delegated workflow resume is unavailable on this Aiden installation.");
        }
        _ => {}
    }
    if capability == Capability::SimulatorsControl {
        if !device.is_desktop() {
            return Some(HostError::service(
                ErrorCode::CapabilityDenied,
                "Only paired computers may control this Mac's simulators.",
                403,
            ));
        }
        return not_found("Simulators are unavailable on this Aiden installation.");
    }
    if MOBILE_SIMULATOR_CAPABILITIES.contains(&capability) {
        if device.is_desktop() {
            return Some(HostError::service(
                ErrorCode::CapabilityDenied,
                "Paired computers control simulators with simulators:control.",
                403,
            ));
        }
        return not_found("Simulators are unavailable on this Aiden installation.");
    }
    if HOST_CAPABILITIES.contains(&capability) {
        if !device.is_desktop() && !aiden_remote_host::state::document::is_phone_run(capability) {
            return Some(HostError::service(
                ErrorCode::CapabilityDenied,
                "Only paired computers may observe or control this computer's runs.",
                403,
            ));
        }
        return not_found("Run control is not available on this computer.");
    }
    if devices::is_bot_opt_in(capability) {
        // The advertised check is the only gate: no Bot opt-in is advertised in v0.1.
        return not_found("This Bot capability is unavailable on this Aiden installation.");
    }
    // `progressCapabilitySupported`: a phone paired before it knew chat skills or questions.
    if support.progress().contains(&capability) {
        return None;
    }
    not_found("This progress capability is unavailable on this Aiden installation.")
}

/// The `unavailable` text of the opt-in group holding `token`.
fn opt_in_group_message(token: &str) -> Option<&'static str> {
    Some(match token {
        "bot:cards" | "bot:memory-text" => "Bot sessions are unavailable on this Aiden installation.",
        "bot:activity" => "Bot chat activity is unavailable on this Aiden installation.",
        "bot:messaging" => "Bot messaging is unavailable on this Aiden installation.",
        "bot:allowed" => "Bot allow lists are unavailable on this Aiden installation.",
        "bot:plans" => "Bot plans are unavailable on this Aiden installation.",
        "bot:access-requests" => "Bot access requests are unavailable on this Aiden installation.",
        "bot:handoffs" | "bot:handoff-notes" | "bot:handoff-on-mac" => {
            "Bot hand-offs are unavailable on this Aiden installation."
        }
        "bot:images" => "Bot images are unavailable on this Aiden installation.",
        "bot:needs-you" => "Bot attention is unavailable on this Aiden installation.",
        "bot:last-active" => "Bot recency is unavailable on this Aiden installation.",
        "bot:issues" => "Bot issues are unavailable on this Aiden installation.",
        "schedule:cards" => "Schedule cards are unavailable on this Aiden installation.",
        "approval:cards" | "approval:plain-words" => "Approval cards are unavailable on this Aiden installation.",
        "approvals:settings" => "Approval settings are unavailable on this Aiden installation.",
        "bot:settings-changes" => "Bot settings changes are unavailable on this Aiden installation.",
        "bot:suggestions" => "Bot suggestions are unavailable on this Aiden installation.",
        "bot:templates" => "Bot templates are unavailable on this Aiden installation.",
        "chat:jobs" => "Background jobs are unavailable on this Aiden installation.",
        "attachments:raw" => "Picture uploads are unavailable on this Aiden installation.",
        "chat:new-worktree" => "New worktrees are unavailable on this Aiden installation.",
        "chat:continue-in-new-chat" => "Continuing in a new chat is unavailable on this Aiden installation.",
        "stream:snapshot-reasons" => "Stream snapshot reasons are unavailable on this Aiden installation.",
        "chat:agent-slider" => "The Agent Slider is unavailable on this Aiden installation.",
        _ => return None,
    })
}
