//! Phone notification feed over the per-Bot delivery log:
//! `main/services/bot-routine-notifications.ts`.

#![allow(clippy::type_complexity)]

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use aiden_shared::js::trim as js_trim;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::delivery::{BotDeliveryClass, BotDeliveryLog};
use crate::inbox_projection::iso_date_time;
use crate::js_regex::js_regex;

/// Maximum preview characters for routine notifications.
pub const BOT_ROUTINE_NOTIFICATION_PREVIEW_MAX_CHARS: usize = 160;
/// Maximum notifications returned per feed call.
pub const BOT_ROUTINE_NOTIFICATIONS_MAX: usize = 100;
/// Fixed preview line for failed routine runs (`BOT_ROUTINE_FAILED_PREVIEW`).
pub const BOT_ROUTINE_FAILED_PREVIEW: &str = "I couldn't finish this routine.";

/// Feed filter capabilities (`options`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BotNotificationFeedOptions {
    /// Device negotiated `bot:issues`.
    pub issues: bool,
    /// Device negotiated `bot:peers`.
    pub peers: bool,
    /// Device negotiated `bot:messaging`.
    pub messaging: bool,
    /// Device negotiated `bot:access-requests`.
    pub access_requests: bool,
}

/// One projected notification row (`AidenRemoteBotRoutineNotification`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineNotification {
    /// Notification id.
    pub id: String,
    /// Optional non-routine kind (`"issue" | "peer" | "message"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Bot id.
    pub bot_id: String,
    /// Bot display name.
    pub bot_name: String,
    /// Optional routine id (omitted for non-routine kinds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_id: Option<String>,
    /// Routine name or card title.
    pub routine_name: String,
    /// Optional status (omitted for non-routine kinds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// ISO-8601 UTC timestamp.
    pub finished_at: String,
    /// Bounded redacted preview.
    pub preview: String,
}

/// Projected notification feed response (`AidenRemoteBotRoutineNotificationList`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineNotificationList {
    /// Notifications, newest first.
    pub notifications: Vec<BotRoutineNotification>,
    /// Exclusive cursor timestamp for the next poll.
    pub now: String,
}

/// Dependencies for `BotNotificationFeed`.
pub struct BotNotificationFeedDeps {
    /// Durable delivery log.
    pub log: BotDeliveryLog,
    /// Resolve a Bot's display name (`None` if Bot was deleted).
    pub bot_name: Arc<dyn Fn(&str) -> Result<Option<String>, String> + Send + Sync>,
    /// Optional historical issue kind lookup `(bot_id, issue_id) -> Option<kind>`.
    pub issue_kind: Option<Arc<dyn Fn(&str, &str) -> Result<Option<String>, String> + Send + Sync>>,
    /// Clock (ms).
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

/// `redactRemoteText` (`main/services/aiden-remote-bot-session.ts`): local paths and key-shaped tokens
/// never reach a phone, and the text is cut by code point.
pub fn redact_remote_text(text: &str, max_chars: usize) -> String {
    static PATTERNS: OnceLock<[(Regex, &'static str); 3]> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        [
            (
                js_regex(
                    r#"(?:file://)?(?:~|/(?:Users|home|private|var|tmp|Volumes|Library|opt))(?:/[^\s'"`)\]]*)+"#,
                    false,
                ),
                "[path]",
            ),
            (js_regex(r#"\b[A-Za-z]:\\[^\s'"`)\]]+"#, false), "[path]"),
            (js_regex(r"\b(?:sk|pk|rk|xox[abpr]|gh[pousr]|AIza)[-_A-Za-z0-9]{12,}", false), "[redacted]"),
        ]
    });
    let mut redacted = text.to_owned();
    for (pattern, label) in patterns {
        redacted = pattern.replace_all(&redacted, *label).into_owned();
    }
    let cut: String = js_trim(&redacted).chars().take(max_chars).collect();
    js_trim(&cut).to_owned()
}

/// Phone notification feed (`createBotNotificationFeed`).
pub struct BotNotificationFeed {
    deps: BotNotificationFeedDeps,
}

impl BotNotificationFeed {
    /// Create a new notification feed over `log`.
    pub fn new(deps: BotNotificationFeedDeps) -> Self {
        Self { deps }
    }

    /// List due notifications after `since` (exclusive), newest first, at most 100.
    pub fn list(
        &self,
        since: Option<i64>,
        options: BotNotificationFeedOptions,
    ) -> Result<BotRoutineNotificationList, String> {
        let through = (self.deps.now)() - 1;
        let mut names: HashMap<String, Option<String>> = HashMap::new();
        let due_rows = self.deps.log.due(since, through).map_err(|e| e.to_string())?;
        let mut notifications = Vec::new();

        for row in due_rows {
            let is_issue = row.class == BotDeliveryClass::Issue && options.issues;
            if is_issue && !options.access_requests && row.required_capability.as_deref() == Some("bot:access-requests")
            {
                continue;
            }
            if is_issue
                && !options.access_requests
                && row.required_capability.is_none()
                && let Some(ref lookup) = self.deps.issue_kind
                && let Some(issue_id) = row.dedupe_key.strip_prefix("issue:")
                && lookup(&row.bot_id, issue_id)?.as_deref() == Some("access_needed")
            {
                continue;
            }
            let is_peer = row.class == BotDeliveryClass::PeerResult && options.peers;
            let is_message = row.class == BotDeliveryClass::BotMessage && options.messaging;
            if !is_issue
                && !is_peer
                && !is_message
                && (row.class != BotDeliveryClass::RoutineResult || row.routine_id.is_none())
            {
                continue;
            }
            if row.quiet {
                continue;
            }
            let bot_name = if let Some(cached) = names.get(&row.bot_id) {
                cached.clone()
            } else {
                let fetched = (self.deps.bot_name)(&row.bot_id).ok().flatten();
                names.insert(row.bot_id.clone(), fetched.clone());
                fetched
            };
            let Some(bot_name) = bot_name else { continue };

            if is_issue || is_message || is_peer {
                let kind = if is_peer {
                    "peer"
                } else if is_message {
                    "message"
                } else {
                    "issue"
                };
                let raw_title: String = js_trim(&row.title).chars().take(120).collect();
                let routine_name = if is_message && row.title == row.body {
                    "Bot message".to_owned()
                } else if !raw_title.is_empty() {
                    raw_title
                } else if is_peer {
                    "Bot update".to_owned()
                } else if is_message {
                    "Bot message".to_owned()
                } else {
                    "Needs you".to_owned()
                };
                let redacted = redact_remote_text(&row.body, BOT_ROUTINE_NOTIFICATION_PREVIEW_MAX_CHARS);
                let preview = if !redacted.is_empty() {
                    redacted
                } else if is_peer {
                    "Bot update ready.".to_owned()
                } else {
                    "Needs your attention.".to_owned()
                };
                notifications.push(BotRoutineNotification {
                    id: row.request_id.clone().unwrap_or(row.id),
                    kind: Some(kind.to_owned()),
                    bot_id: row.bot_id,
                    bot_name,
                    routine_id: None,
                    routine_name,
                    status: None,
                    finished_at: iso_date_time(row.created_at),
                    preview,
                });
                continue;
            }

            let status = if row.status == "failed" { "failed" } else { "succeeded" };
            let preview = if status == "failed" {
                BOT_ROUTINE_FAILED_PREVIEW.to_owned()
            } else {
                let redacted = redact_remote_text(&row.body, BOT_ROUTINE_NOTIFICATION_PREVIEW_MAX_CHARS);
                if redacted.is_empty() { BOT_ROUTINE_FAILED_PREVIEW.to_owned() } else { redacted }
            };
            let raw_title: String = js_trim(&row.title).chars().take(120).collect();
            let routine_name = if raw_title.is_empty() { "Routine".to_owned() } else { raw_title };
            notifications.push(BotRoutineNotification {
                id: row.request_id.clone().unwrap_or(row.id),
                kind: None,
                bot_id: row.bot_id,
                bot_name,
                routine_id: row.routine_id,
                routine_name,
                status: Some(status.to_owned()),
                finished_at: iso_date_time(row.created_at),
                preview,
            });
        }

        notifications.truncate(BOT_ROUTINE_NOTIFICATIONS_MAX);
        Ok(BotRoutineNotificationList { notifications, now: iso_date_time(through) })
    }
}
