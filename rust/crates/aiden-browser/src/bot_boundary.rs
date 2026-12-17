//! Bot browser credential-boundary types and engine-backed CDP port
//! (`main/services/browser/service.ts` `probeAgentTarget` and the Bot browser command guards).
//!
//! Bot browser tabs are driven through Aiden's isolated world and the tab's CDP connection: a
//! snapshot masks password, one-time code and card fields in pixels and scrubs their values from
//! accessible names and element text; locators refuse tests that could tell what a secret field
//! holds; and a tab the person holds is unreadable to the Bot until released.

use std::collections::HashSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::credential_fields::{CdpPort, SensitiveFieldMemory};
use crate::engine::{BrowserEngine, BrowserEngineError};

pub use crate::credential_boundary::{
    BROWSER_BELONGS_TO_BOT, BROWSER_BOT_GRAB_REFUSED, BROWSER_BOUNDARY_ACTION_REFUSED,
    BROWSER_BOUNDARY_REFUSED_ACTIONS, BROWSER_HELD_FIELDS_UNAVAILABLE_TITLE, BROWSER_HELD_TAB_TITLE,
    BROWSER_PORT_BELONGS_TO_BOT, HELD_FIELDS_UNOBSERVED,
};

/// What `probeAgentTarget` reads about the element an agent action targets.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserFieldProbe {
    /// HTML tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// Input type.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub input_type: Option<String>,
    /// Autocomplete tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autocomplete: Option<String>,
    /// ARIA role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Accessible name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessible_name: Option<String>,
    /// Form action host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form_action_host: Option<String>,
}

impl BrowserFieldProbe {
    /// Read a probe from the isolated-world expression's JSON result. Only non-empty strings
    /// are kept, bounded to 300 characters, as TS `probeAgentTarget` does.
    pub fn from_json(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let text = |key: &str| {
            object
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(|text| text.chars().take(300).collect::<String>())
                .filter(|text| !text.is_empty())
        };
        Some(Self {
            tag: text("tag"),
            input_type: text("type"),
            autocomplete: text("autocomplete"),
            role: text("role"),
            accessible_name: text("accessibleName"),
            form_action_host: text("formActionHost"),
        })
    }
}

/// What `probeAgentTarget` reads about the element an agent action targets.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserProbeTarget {
    /// Element reference from a snapshot.
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub r#ref: Option<String>,
    /// CSS selector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    /// Playwright locator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locator: Option<String>,
    /// X coordinate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    /// Y coordinate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    /// The element that has focus (typing without a target, key presses).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused: Option<bool>,
    /// A click: read the control around the pressed element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub click: Option<bool>,
}

/// Per-tab Bot credential-boundary state: remembered sensitive fields and held-tab coverage.
#[derive(Debug, Default)]
pub struct BotTabState {
    /// Fields the tab has seen as sensitive, per renderer process.
    pub sensitive_fields: SensitiveFieldMemory,
    /// The tab's password protection could not be observed before a hold was released.
    pub held_fields_observation_lost: bool,
    /// The hold currently active on the tab (`hold(holdId)`), if any.
    pub hold_id: Option<String>,
    /// The document key observed while the tab is held.
    pub observed_document: Option<String>,
}

/// The tab's CDP connection through the engine (`interact "cdp" { method, params }`).
pub struct EngineCdpPort {
    engine: Arc<dyn BrowserEngine>,
    tab_id: String,
}

impl EngineCdpPort {
    /// A CDP port for `tab_id` backed by `engine`.
    pub fn new(engine: Arc<dyn BrowserEngine>, tab_id: &str) -> Self {
        Self { engine, tab_id: tab_id.to_owned() }
    }

    /// Send one DevTools protocol command synchronously.
    pub fn call_sync(&self, method: &str, params: Value) -> Result<Value, String> {
        self.engine.interact(&self.tab_id, "cdp", json!({ "method": method, "params": params })).map_err(engine_error)
    }
}

fn engine_error(error: BrowserEngineError) -> String {
    match error {
        BrowserEngineError::CommandFailed(message) => message,
        other => other.to_string(),
    }
}

#[async_trait::async_trait]
impl CdpPort for EngineCdpPort {
    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.call_sync(method, params)
    }
}

/// The process id key [`BotTabState::sensitive_fields`] uses for one tab: the engine does not
/// expose Electron's renderer process id, and a tab's node ids only live in its own document.
pub const BOT_TAB_PROCESS_ID: i64 = 0;

/// Remembered sensitive field backend node ids for one tab.
pub fn remembered_fields(state: Option<&BotTabState>) -> HashSet<i64> {
    state.map(|state| state.sensitive_fields.of(BOT_TAB_PROCESS_ID)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_probe_keeps_only_non_empty_strings_bounded_to_three_hundred_chars() {
        let probe = BrowserFieldProbe::from_json(&json!({
            "tag": "input",
            "type": "password",
            "autocomplete": "",
            "role": null,
            "accessibleName": "x".repeat(400),
        }))
        .expect("probe");
        assert_eq!(probe.tag.as_deref(), Some("input"));
        assert_eq!(probe.input_type.as_deref(), Some("password"));
        assert_eq!(probe.accessible_name.as_deref().map(str::len), Some(300));
        assert_eq!(probe.autocomplete, None);
        assert_eq!(probe.role, None);
        assert_eq!(BrowserFieldProbe::from_json(&Value::Null), None);
    }
}
