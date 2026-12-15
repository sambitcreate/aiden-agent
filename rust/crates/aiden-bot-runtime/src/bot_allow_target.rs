//! Exact approval-rule classes for existing baseline approvals (`bot-allow-target.ts`).

use aiden_bots::rules::classify::BotClassifiableAction;
use aiden_bots::rules::words::is_payment_host;
use aiden_shared::tool_approval_scope::{BotApprovalRuleTarget, BotApprovalSiteAction};
use regex::Regex;
use std::sync::LazyLock;
use url::Url;

use crate::contracts::without_bot_handoff_controls;

const EXCLUDED: [&str; 5] = ["computer_use", "computer", "computer_shell", "run_command", "share_image"];

static CONTROL_CHARS: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[\p{Cc}\p{Cf}]").ok());
static HOST_PATTERN: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[a-z0-9.-]+$").ok());

fn valid_identity(value: &str) -> bool {
    let length = value.chars().count();
    length > 0 && length <= 256 && CONTROL_CHARS.as_ref().is_some_and(|pattern| !pattern.is_match(value))
}

/// `botApprovalTargetOf`: exact classes for existing baseline approvals only. This grants no
/// authority.
pub fn bot_approval_target_of(
    tool_name: &str,
    action: Option<&BotClassifiableAction>,
) -> Option<(BotApprovalRuleTarget, String)> {
    if EXCLUDED.contains(&tool_name) {
        return None;
    }
    let action = action?;
    match action {
        BotClassifiableAction::Mcp { server_id, remote_name, annotations, never_remembered, .. } => {
            if *never_remembered == Some(true) {
                return None;
            }
            if !valid_identity(server_id) || !valid_identity(remote_name) {
                return None;
            }
            let title_raw = annotations.as_ref().and_then(|annotations| annotations.title.as_deref()).unwrap_or("");
            let mut clean = title_raw.split_whitespace().collect::<Vec<_>>().join(" ");
            if let Some(pattern) = CONTROL_CHARS.as_ref() {
                clean = pattern.replace_all(&clean, "").into_owned();
            }
            let title_trimmed = clean.trim();
            let title: String = title_trimmed.chars().take(200).collect();
            let title = if title.is_empty() { remote_name.clone() } else { title };
            Some((BotApprovalRuleTarget::Connection { server_id: server_id.clone(), tool: remote_name.clone() }, title))
        }
        BotClassifiableAction::Browser { tool, url, .. } => {
            if tool != tool_name {
                return None;
            }
            let url = url.as_deref()?;
            let parsed = Url::parse(url).ok()?;
            if parsed.scheme() != "http" && parsed.scheme() != "https" {
                return None;
            }
            let raw_host = parsed.host_str()?;
            if is_payment_host(raw_host) {
                return None;
            }
            let lower = raw_host.to_lowercase();
            let host = lower.strip_prefix("www.").unwrap_or(&lower);
            if host.is_empty()
                || host.chars().count() > 253
                || !HOST_PATTERN.as_ref().is_some_and(|pattern| pattern.is_match(host))
            {
                return None;
            }
            let action = match tool_name {
                "browser_click" => BotApprovalSiteAction::Click,
                "browser_type" => BotApprovalSiteAction::Type,
                "browser_press" => BotApprovalSiteAction::Press,
                _ => return None,
            };
            Some((BotApprovalRuleTarget::Site { host: host.to_owned(), action }, host.to_owned()))
        }
        BotClassifiableAction::ComputerUse { .. } | BotClassifiableAction::Computer { .. } => None,
    }
}

/// `withoutBotHandoffControls` is re-exported for the allow-list display cleaning.
pub fn display_without_controls(value: &str) -> String {
    without_bot_handoff_controls(value)
}
