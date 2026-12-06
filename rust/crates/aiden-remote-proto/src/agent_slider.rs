//! Contract revision 70: the Agent Slider on `GET /models` (`parseAidenRemoteAgentSlider`).
//!
//! Strict host-side reading of the slider a host sends: 3 to 7 stops with unique ids, a home
//! naming one of them, provider and model ids together and a level only on a `ready` stop.
//! Labels name what a stop is set to in words: never on an `unassigned` or `computer-only`
//! stop, no provider label when the provider is missing, and a model label only on a ready,
//! not-signed-in or hidden stop. The label rules are the composer's
//! [`aiden_composer_core::agent_slider::agent_slider_label_problem`].

use std::collections::BTreeSet;

use aiden_composer_core::agent_slider::{
    AGENT_SLIDER_LABEL_MAX, AGENT_SLIDER_MAX_STOPS, AGENT_SLIDER_MIN_STOPS, agent_slider_label_problem,
};
use aiden_json::Object;
use aiden_shared::generation_thinking::is_generation_thinking_level;
use aiden_shared::js::trim;
use serde::{Deserialize, Serialize};

use crate::error::{ProtoError, fail};
use crate::fixture::fixture_record;
use crate::text::bounded_js_text;

/// `AIDEN_REMOTE_AGENT_SLIDER_AVAILABILITIES`.
pub const AGENT_SLIDER_AVAILABILITIES: [&str; 7] =
    ["ready", "unassigned", "provider-missing", "not-signed-in", "model-missing", "hidden", "computer-only"];

/// `AIDEN_REMOTE_AGENT_SLIDER_STOP_ID`.
fn valid_stop_id(value: &str) -> bool {
    (1..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// One stop of the slider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSliderStop {
    /// UI identity only.
    pub id: String,
    /// Trimmed label.
    pub label: String,
    /// Present together with `modelId` on a ready stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// Present together with `providerId` on a ready stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// A configured provider's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_label: Option<String>,
    /// A configured model's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_label: Option<String>,
    /// Only on a ready stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    /// One of [`AGENT_SLIDER_AVAILABILITIES`].
    pub availability: String,
}

/// The `agentSlider` of `GET /models`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSlider {
    /// Left to right.
    pub stops: Vec<AgentSliderStop>,
    /// One of `stops`.
    pub home_stop_id: String,
}

fn text(record: &Object, key: &str, label: &str, maximum: usize) -> Result<String, ProtoError> {
    bounded_js_text(record.get(key), &format!("{label} {key}"), maximum, false).map(|text| text.to_owned())
}

/// `parseAidenRemoteAgentSlider`.
pub fn parse_agent_slider(value: &aiden_json::Value, label: &str) -> Result<AgentSlider, ProtoError> {
    let record = fixture_record(Some(value), label, &["stops", "homeStopId"], &[])?;
    let Some(entries) = record.get("stops").and_then(aiden_json::Value::as_array) else {
        return fail(format!("{label} must hold {AGENT_SLIDER_MIN_STOPS} to {AGENT_SLIDER_MAX_STOPS} stops."));
    };
    if !(AGENT_SLIDER_MIN_STOPS..=AGENT_SLIDER_MAX_STOPS).contains(&entries.len()) {
        return fail(format!("{label} must hold {AGENT_SLIDER_MIN_STOPS} to {AGENT_SLIDER_MAX_STOPS} stops."));
    }
    let mut ids = BTreeSet::new();
    let mut stops = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let stop_label = format!("{label} stop {index}");
        let stop = fixture_record(
            Some(entry),
            &stop_label,
            &["id", "label", "availability"],
            &["providerId", "modelId", "providerLabel", "modelLabel", "thinkingLevel"],
        )?;
        let id = stop
            .get("id")
            .and_then(aiden_json::Value::as_str)
            .filter(|id| valid_stop_id(id))
            .ok_or_else(|| ProtoError::new(format!("{stop_label} id is invalid or repeated.")))?;
        if !ids.insert(id.to_owned()) {
            return fail(format!("{stop_label} id is invalid or repeated."));
        }
        let label_text = stop.get("label").and_then(aiden_json::Value::as_str).unwrap_or_default();
        if trim(label_text) != label_text || agent_slider_label_problem(label_text).is_some() {
            return fail(format!(
                "{stop_label} label must be 1 to {AGENT_SLIDER_LABEL_MAX} characters without controls."
            ));
        }
        let has_provider_id = stop.contains_key("providerId");
        let has_model_id = stop.contains_key("modelId");
        if has_provider_id != has_model_id {
            return fail(format!("{stop_label} providerId and modelId must be supplied together."));
        }
        let availability = stop.get("availability").and_then(aiden_json::Value::as_str).unwrap_or_default();
        if !AGENT_SLIDER_AVAILABILITIES.contains(&availability) {
            return fail(format!("{stop_label} availability is invalid."));
        }
        if has_model_id != (availability == "ready") {
            return fail(format!("{stop_label} names its provider and model exactly when it is ready."));
        }
        if stop.contains_key("thinkingLevel") && availability != "ready" {
            return fail(format!("{stop_label} thinkingLevel goes only with a ready stop."));
        }
        let unnamed = availability == "unassigned" || availability == "computer-only";
        if stop.contains_key("providerLabel") && (unnamed || availability == "provider-missing") {
            return fail(format!("{stop_label} providerLabel names only a configured provider."));
        }
        if stop.contains_key("modelLabel") && !["ready", "not-signed-in", "hidden"].contains(&availability) {
            return fail(format!("{stop_label} modelLabel names only a ready, not-signed-in or hidden model."));
        }
        let provider_id = if has_provider_id { Some(text(stop, "providerId", &stop_label, 256)?) } else { None };
        let model_id = if has_model_id { Some(text(stop, "modelId", &stop_label, 512)?) } else { None };
        let provider_label = if stop.contains_key("providerLabel") {
            Some(text(stop, "providerLabel", &stop_label, 256)?)
        } else {
            None
        };
        let model_label =
            if stop.contains_key("modelLabel") { Some(text(stop, "modelLabel", &stop_label, 256)?) } else { None };
        let thinking_level = match stop.get("thinkingLevel") {
            Some(level) => {
                let level = level.as_str().unwrap_or_default();
                if !is_generation_thinking_level(level) {
                    return fail(format!("{stop_label} thinkingLevel is invalid."));
                }
                Some(level.to_owned())
            }
            None => None,
        };
        stops.push(AgentSliderStop {
            id: id.to_owned(),
            label: label_text.to_owned(),
            provider_id,
            model_id,
            provider_label,
            model_label,
            thinking_level,
            availability: availability.to_owned(),
        });
    }
    let home = record.get("homeStopId").and_then(aiden_json::Value::as_str).unwrap_or_default();
    if !ids.contains(home) {
        return fail(format!("{label} homeStopId must name one of its stops."));
    }
    Ok(AgentSlider { stops, home_stop_id: home.to_owned() })
}
