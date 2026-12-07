//! Ports main/handlers/approval-rules.ts
//!
//! Settings → Approvals, the rules page, over the desktop host's register-and-invoke seam
//! (plan §3.5):
//!
//! - `chat:approvalRules:list` → every rule and Mac grant, in one list.
//! - `chat:approvalRules:picker` → Add rule's searchable options.
//! - `chat:approvalRules:add` / `change` / `remove`, strictly parsed.
//! - `chat:approvalRules:refresh` reads an unreadable rules file again;
//!   `chat:approvalRules:setAside` keeps its bytes beside it and starts over.
//! - `chat:approvalRules:changed` tells every window to read the list again.
//!
//! Only the desktop answers these; the Remote API is unchanged.

use std::collections::HashMap;
use std::sync::Arc;

use aiden_json::{Object, Value};

use crate::approval_rules::{
    parse_approval_rule_add_input, parse_approval_rule_change_input, parse_approval_rule_row_ref,
};
use crate::rules_page::{ApprovalRulesPage, RuleBookError};

/// `APPROVAL_RULE_CHANNELS`.
pub const LIST_CHANNEL: &str = "chat:approvalRules:list";
/// `picker`.
pub const PICKER_CHANNEL: &str = "chat:approvalRules:picker";
/// `add`.
pub const ADD_CHANNEL: &str = "chat:approvalRules:add";
/// `change`.
pub const CHANGE_CHANNEL: &str = "chat:approvalRules:change";
/// `remove`.
pub const REMOVE_CHANNEL: &str = "chat:approvalRules:remove";
/// `refresh`.
pub const REFRESH_CHANNEL: &str = "chat:approvalRules:refresh";
/// `setAside`.
pub const SET_ASIDE_CHANNEL: &str = "chat:approvalRules:setAside";
/// `changed`: broadcast to every window.
pub const CHANGED_CHANNEL: &str = "chat:approvalRules:changed";

/// One channel's handler.
pub type RuleHandler = Arc<dyn Fn(Value) -> Result<Value, String> + Send + Sync>;

/// The register-and-invoke seam's rules page.
pub struct ApprovalRulesHost {
    handlers: HashMap<&'static str, RuleHandler>,
    broadcasts: Vec<&'static str>,
    _unsubscribe: Option<Box<dyn FnOnce() + Send>>,
}

impl ApprovalRulesHost {
    /// Register the handlers over `page`. Every change broadcasts [`CHANGED_CHANNEL`] through
    /// `broadcast`; `on_change` subscribes to the page's own book and any other source.
    pub fn register(
        page: Arc<ApprovalRulesPage>,
        on_change: impl Fn(Arc<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send>,
        broadcast: Arc<dyn Fn(&'static str) + Send + Sync>,
    ) -> Self {
        let mut handlers: HashMap<&'static str, RuleHandler> = HashMap::new();
        let list = page.clone();
        handlers.insert(LIST_CHANNEL, Arc::new(move |_| Ok(list.list().to_value())));
        let pick = page.clone();
        handlers.insert(
            PICKER_CHANNEL,
            Arc::new(move |_| Ok(Value::Array(pick.picker().iter().map(|option| option.to_value()).collect()))),
        );
        let add = page.clone();
        handlers.insert(
            ADD_CHANNEL,
            Arc::new(move |input| {
                let parsed = parse_approval_rule_add_input(&input)?;
                add.add(&parsed).map(|rule| rule.to_value()).map_err(|error| error.message())
            }),
        );
        let change = page.clone();
        handlers.insert(
            CHANGE_CHANNEL,
            Arc::new(move |input| {
                let parsed = parse_approval_rule_change_input(&input)?;
                let result = change.change(&parsed).map_err(|error| error.message())?;
                let mut out = Object::new();
                out.insert("changed", Value::Bool(result.changed));
                Ok(Value::Object(out))
            }),
        );
        let remove = page.clone();
        handlers.insert(
            REMOVE_CHANNEL,
            Arc::new(move |input| {
                let record = input.as_object().ok_or_else(|| "Invalid rule.".to_owned())?;
                if record.keys().any(|key| key != "ref") {
                    return Err("Invalid rule.".to_owned());
                }
                let row_ref = parse_approval_rule_row_ref(record.get("ref").unwrap_or(&Value::Null))?;
                let result = remove.remove(&row_ref).map_err(|error| error.message())?;
                let mut out = Object::new();
                out.insert("removed", Value::Bool(result.removed));
                Ok(Value::Object(out))
            }),
        );
        let refresh = page.clone();
        handlers.insert(
            REFRESH_CHANNEL,
            Arc::new(move |_| refresh.refresh().map(|view| view.to_value()).map_err(|error| error.message())),
        );
        let aside = page.clone();
        handlers.insert(
            SET_ASIDE_CHANNEL,
            Arc::new(move |_| aside.set_aside().map(|view| view.to_value()).map_err(|error| error.message())),
        );
        let broadcast_for_change = broadcast;
        let unsubscribe = on_change(Arc::new(move || broadcast_for_change(CHANGED_CHANNEL)));
        // The host lives as long as the subscription; dropping it unsubscribes.
        Self { handlers, broadcasts: vec![CHANGED_CHANNEL], _unsubscribe: Some(unsubscribe) }
    }

    /// Invoke one channel, as the renderer does.
    pub fn invoke(&self, channel: &str, input: Value) -> Result<Value, String> {
        let handler = self.handlers.get(channel).ok_or_else(|| format!("No handler for {channel}."))?;
        handler(input)
    }

    /// The channels this host answers.
    pub fn channels(&self) -> Vec<&'static str> {
        let mut channels: Vec<&'static str> = self.handlers.keys().copied().collect();
        channels.sort_unstable();
        channels
    }

    /// The channels a change broadcasts.
    pub fn broadcasts(&self) -> &[&'static str] {
        &self.broadcasts
    }

    /// Map a book error to the renderer's failure.
    pub fn failure(error: RuleBookError) -> String {
        error.message()
    }
}

impl Drop for ApprovalRulesHost {
    /// TS returns the subscription's dispose; dropping the host runs it (a `FnOnce` is not run by
    /// being dropped).
    fn drop(&mut self) {
        if let Some(unsubscribe) = self._unsubscribe.take() {
            unsubscribe();
        }
    }
}

/// The unreadable-rules failure text callers show.
pub fn unreadable_rules_message() -> String {
    RuleBookError::Unreadable.message()
}
