//! OS notification controller for background subagents
//! (1:1 port of `main/services/subagents/subagent-notifications.ts`).

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::safe_text::{
    collapse_subagent_text_to_single_line, is_safe_subagent_identifier, sanitize_subagent_snapshot_text,
};
use crate::wire::{SubagentExecutionModeV2, SubagentRunSnapshotV2, SubagentRunStateV2};

pub const SUBAGENT_NOTIFICATION_MAX_LABEL_CHARS: usize = 80;
const MAX_SEEN_NOTIFICATION_KEYS: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentNotificationPayload {
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentNotificationErrorStage {
    Delivery,
    Navigation,
}

/// Abstract OS notification handle (`SubagentOsNotification`).
pub trait SubagentOsNotification: Send + Sync {
    fn on_click(&self, handler: Box<dyn Fn() + Send + Sync>);
    fn show(&self) -> Result<(), String>;
}

/// Dependencies for [`SubagentNotificationService`].
pub trait SubagentNotificationDependencies: Send + Sync {
    fn is_supported(&self) -> bool;
    fn is_app_focused(&self) -> bool;
    fn chat_exists(&self, chat_id: String) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send>>;
    fn create(&self, payload: SubagentNotificationPayload) -> Result<Arc<dyn SubagentOsNotification>, String>;
    fn open_path(&self, path: String) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;
    fn on_error(&self, _stage: SubagentNotificationErrorStage, _error: &str) {}
}

fn fixed_body_for_state(state: SubagentRunStateV2) -> Option<&'static str> {
    match state {
        SubagentRunStateV2::NeedsAttention => Some("Needs your input"),
        SubagentRunStateV2::Failed => Some("Stopped with an error"),
        SubagentRunStateV2::TimedOut => Some("Timed out"),
        _ => None,
    }
}

fn sanitize_notification_label(label: &str) -> String {
    let single = sanitize_subagent_snapshot_text(&collapse_subagent_text_to_single_line(label));
    let trimmed = single.trim();
    if trimmed.is_empty() {
        return "Background helper".to_owned();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= SUBAGENT_NOTIFICATION_MAX_LABEL_CHARS {
        return trimmed.to_owned();
    }
    let prefix: String = chars[..SUBAGENT_NOTIFICATION_MAX_LABEL_CHARS - 1].iter().collect();
    format!("{}…", prefix.trim_end())
}

fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let keep = byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')');
        if keep {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{byte:02X}").ok();
        }
    }
    out
}

/// Builds a strictly sanitized single-line notification payload (`buildSubagentNotificationPayload`).
pub fn build_subagent_notification_payload(snapshot: &SubagentRunSnapshotV2) -> Option<SubagentNotificationPayload> {
    if snapshot.execution != SubagentExecutionModeV2::Background {
        return None;
    }
    let body = fixed_body_for_state(snapshot.state)?;
    Some(SubagentNotificationPayload { title: sanitize_notification_label(&snapshot.label), body: body.to_owned() })
}

/// Builds a validated deep-link path (`buildSubagentDeepLinkPath`).
pub fn build_subagent_deep_link_path(chat_id: &str, run_id: &str) -> Option<String> {
    if !is_safe_subagent_identifier(chat_id) || !is_safe_subagent_identifier(run_id) {
        return None;
    }
    Some(format!("/chat/{}?subagentRunId={}", encode_uri_component(chat_id), encode_uri_component(run_id)))
}

/// OS notification controller for background subagents (`createSubagentNotificationService`).
pub struct SubagentNotificationService {
    deps: Arc<dyn SubagentNotificationDependencies>,
    seen_keys: Mutex<VecDeque<String>>,
}

impl SubagentNotificationService {
    pub fn new(deps: Arc<dyn SubagentNotificationDependencies>) -> Self {
        Self { deps, seen_keys: Mutex::new(VecDeque::new()) }
    }

    fn remember_key(&self, key: String) -> bool {
        let mut seen = self.seen_keys.lock().unwrap_or_else(|e| e.into_inner());
        if seen.iter().any(|k| k == &key) {
            return false;
        }
        if seen.len() >= MAX_SEEN_NOTIFICATION_KEYS {
            seen.pop_front();
        }
        seen.push_back(key);
        true
    }

    /// Evaluates whether a snapshot should trigger an OS notification.
    pub fn notify(&self, snapshot: &SubagentRunSnapshotV2) -> bool {
        let Some(payload) = build_subagent_notification_payload(snapshot) else {
            return false;
        };
        let Some(_deep_link) = build_subagent_deep_link_path(&snapshot.chat_id, &snapshot.run_id) else {
            return false;
        };
        if self.deps.is_app_focused() || !self.deps.is_supported() {
            return false;
        }
        let state_str = serde_json::to_string(&snapshot.state).unwrap_or_default().trim_matches('"').to_owned();
        let dedupe_key = format!("{}:{}:{}", snapshot.run_id, snapshot.revision, state_str);
        if !self.remember_key(dedupe_key) {
            return false;
        }
        let notification = match self.deps.create(payload) {
            Ok(n) => n,
            Err(err) => {
                self.deps.on_error(SubagentNotificationErrorStage::Delivery, &err);
                return false;
            }
        };
        let deps = Arc::clone(&self.deps);
        let target_chat_id = snapshot.chat_id.clone();
        let target_run_id = snapshot.run_id.clone();
        notification.on_click(Box::new(move || {
            let deps = Arc::clone(&deps);
            let chat_id = target_chat_id.clone();
            let run_id = target_run_id.clone();
            let fut = async move {
                let Some(verified_path) = build_subagent_deep_link_path(&chat_id, &run_id) else {
                    return;
                };
                match deps.chat_exists(chat_id).await {
                    Ok(true) => {
                        if let Err(err) = deps.open_path(verified_path).await {
                            deps.on_error(SubagentNotificationErrorStage::Navigation, &err);
                        }
                    }
                    Ok(false) => {}
                    Err(err) => {
                        deps.on_error(SubagentNotificationErrorStage::Navigation, &err);
                    }
                }
            };
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(fut);
            }
        }));
        if let Err(err) = notification.show() {
            self.deps.on_error(SubagentNotificationErrorStage::Delivery, &err);
            return false;
        }
        true
    }
}
