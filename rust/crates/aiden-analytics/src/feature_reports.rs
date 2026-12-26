//! port-of: main/services/analytics/analytics-feature-reports.test.ts
//!
//! The feature reports shared services send (`main/services/analytics/analytics-feature-reports.ts`).
//!
//! A message's metadata (workspace, origin, Agent Slider) is looked up after the turn has started,
//! so a send never waits for it; the reporter captured before the lookup keeps the consent the
//! action began under.

use aiden_design_core::comments::attached_design_comment_count;
use aiden_json::{Object, Value};

use crate::report::{capture_analytics_reporter, report_analytics_event};
use crate::sanitize::count_bucket;

/// The origin of a message: already known, or looked up after the send.
pub enum MessageOrigin {
    /// Already known.
    Known(&'static str),
    /// Looked up without blocking the send.
    Lookup(Box<dyn FnOnce() -> Option<String> + Send>),
}

/// One chat message inspected for an `<attached-design-comments>` block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesignCommentMessage<'a> {
    /// Message role (`"user"`, `"assistant"`, etc.).
    pub role: &'a str,
    /// Raw text content of the message.
    pub content: &'a str,
}

/// A desktop message that carried design-canvas comments: only how many, bucketed.
///
/// Inspects the person's latest `user` message for an `<attached-design-comments>` block via
/// [`attached_design_comment_count`] and reports only the bucketed count.
pub fn report_design_comments_sent(messages: &[DesignCommentMessage<'_>]) {
    let count = messages
        .iter()
        .rev()
        .find(|message| message.role == "user")
        .map_or(0, |message| attached_design_comment_count(message.content));
    report_design_comment_count(count);
}

/// Reports a pre-counted number of attached design-canvas comments, bucketed (0 sends nothing).
pub fn report_design_comment_count(comments: usize) {
    if comments > 0 {
        let mut props = Object::new();
        props.insert("count_bucket", count_bucket(comments as f64).into());
        report_analytics_event("design_comments_sent", Some(&props));
    }
}

/// One person's message reached a running turn. Subagent turns never come through here.
pub struct ChatMessageSent {
    /// The provider id as the app stores it.
    pub provider_id: String,
    /// The model id as the app stores it.
    pub model: String,
    /// The turn's thinking level, when set.
    pub thinking_level: Option<String>,
    /// Where the message came from.
    pub origin: MessageOrigin,
    /// Whether the chat is in a workspace; looked up after the send.
    pub in_workspace: Box<dyn FnOnce() -> bool + Send>,
    /// The Agent Slider properties, when the desktop has a readable slider.
    pub agent_slider: Option<Box<dyn FnOnce() -> Option<Object> + Send>>,
}

/// The provider and model ids an event may carry: a bundled id, otherwise `custom`.
pub fn analytics_provider_id(provider_id: &str, known: &dyn Fn(&str) -> bool) -> String {
    if provider_id.contains(':') || !known(provider_id) {
        crate::ids::CUSTOM.to_owned()
    } else {
        registry_id(provider_id)
    }
}

/// The model id for a provider, folded to the registry's lowercase.
pub fn analytics_model_id(provider_id: &str, model: &str, known: &dyn Fn(&str, &str) -> bool) -> String {
    if provider_id.contains(':') || !known(provider_id, model) {
        crate::ids::CUSTOM.to_owned()
    } else {
        registry_id(model)
    }
}

fn registry_id(value: &str) -> String {
    let folded = value.to_lowercase();
    if crate::events::is_valid_id(&folded) { folded } else { crate::ids::CUSTOM.to_owned() }
}

impl ChatMessageSent {
    fn props(self) -> Option<Object> {
        let origin = match self.origin {
            MessageOrigin::Known(origin) => origin.to_owned(),
            MessageOrigin::Lookup(lookup) => lookup()?,
        };
        // The workspace lookup never drops the message; a failed read counts as outside one.
        let in_workspace = std::panic::catch_unwind(std::panic::AssertUnwindSafe(self.in_workspace)).unwrap_or(false);
        let known_provider = aiden_pi_ai::catalog::builtin_provider_ids().iter().any(|id| *id == self.provider_id);
        let provider_id = analytics_provider_id(&self.provider_id, &|id| id == self.provider_id && known_provider);
        let model_id = analytics_model_id(&self.provider_id, &self.model, &|provider, model| {
            aiden_pi_ai::catalog::pinned_model(provider, model).is_some()
        });
        let mut props = Object::new();
        props.insert("provider_id", provider_id.into());
        props.insert("model_id", model_id.into());
        props.insert("in_workspace", in_workspace.into());
        props.insert("thinking", self.thinking_level.as_deref().unwrap_or("other").into());
        props.insert("origin", origin.as_str().into());
        if let Some(slider) = self.agent_slider {
            let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(slider)).ok().flatten();
            if let Some(read) = read {
                for (key, value) in read {
                    props.insert(key, value);
                }
            }
        }
        Some(props)
    }
}

/// `reportChatMessageSent`: hands the metadata to a worker, then reports once it is ready.
pub fn report_chat_message_sent(sent: ChatMessageSent) {
    let report = capture_analytics_reporter();
    let guard = crate::report::in_flight();
    let spawned = std::thread::Builder::new().name("aiden-analytics-message".to_owned()).spawn(move || {
        let _guard = guard;
        let Some(props) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sent.props())).ok().flatten() else {
            return;
        };
        report("chat_message_sent", Some(&props));
    });
    if spawned.is_err() {
        // A report that could not be started never breaks the action.
    }
}

/// A person's own connection is only ever counted as "custom"; its name and URL stay here.
pub fn report_custom_provider_connected(needs_key: bool, local: bool) {
    let mut props = Object::new();
    props.insert("provider_id", "custom".into());
    props.insert("auth", if !needs_key || local { "local" } else { "key" }.into());
    report_analytics_event("provider_connected", Some(&props));
}

/// A connector the person added: a preset's id, otherwise `custom`.
pub fn report_connector_added(preset_id: Option<&str>, transport: &str, known_presets: &dyn Fn(&str) -> bool) {
    let mut props = Object::new();
    props.insert("preset_id", preset_id.filter(|id| known_presets(id)).unwrap_or("custom").into());
    props.insert("transport", transport.into());
    report_analytics_event("connector_added", Some(&props));
}

/// Speech was used: `mode` is `dictation`, `live` or `read_aloud`, `engine` `local` or `cloud`.
/// Never what was said.
pub fn report_voice_used(mode: &str, engine: &str) {
    let mut props = Object::new();
    props.insert("mode", mode.into());
    props.insert("engine", engine.into());
    report_analytics_event("voice_used", Some(&props));
}

/// A profile's own kind, as `analyticsWorkspaceKind` names it.
pub fn analytics_workspace_kind(no_workspace: bool, managed_worktree: bool, scratch: bool) -> &'static str {
    if no_workspace {
        "none"
    } else if managed_worktree {
        "worktree"
    } else if scratch {
        "scratch"
    } else {
        "folder"
    }
}

/// A run's trigger, as `analyticsRunTrigger` names it.
pub fn analytics_run_trigger(kind: &str) -> &'static str {
    match kind {
        "manual" => "manual",
        "automatic" => "automatic",
        "catch_up" | "catch-up" => "catch_up",
        "retry" => "retry",
        "file_change" | "file-change" => "file_change",
        "webhook" => "webhook",
        "watch" => "watch",
        _ => "automatic",
    }
}

/// `bot_routine_ran` for a routine run that finished (scheduled-bot-routines.ts:788).
pub fn report_bot_routine_ran(trigger: &str, result: &str) {
    let mut props = Object::new();
    props.insert("trigger", analytics_run_trigger(trigger).into());
    props.insert("result", result.into());
    report_analytics_event("bot_routine_ran", Some(&props));
}

/// The count bucket as a JSON value (for callers building props).
pub fn count_bucket_value(count: f64) -> Value {
    count_bucket(count).into()
}
