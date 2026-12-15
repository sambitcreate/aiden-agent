//! Watch text bounds and source labels (`main/services/bot-routine-events/connector-text.ts`).

use aiden_json::JsString;
use aiden_schedule::trigger::ScheduledTaskConnectorSourceLabels;

use crate::util::js_trim;

/// `connectorTextIsWellFormed` over exact UTF-16 text.
pub fn connector_text_is_well_formed(value: &JsString) -> bool {
    !value.has_lone_surrogates()
}

/// `boundedConnectorText`: repair lone surrogates, cut to `maximum` UTF-16 units and never leave
/// a dangling high surrogate.
pub fn bounded_connector_text(value: &str, maximum: usize) -> String {
    bounded_connector_text_js(&JsString::from(value), maximum)
}

/// `boundedConnectorText` over exact UTF-16 text.
pub fn bounded_connector_text_js(value: &JsString, maximum: usize) -> String {
    let mut units: Vec<u16> = Vec::new();
    for item in char::decode_utf16(value.to_utf16()) {
        match item {
            Ok(ch) => {
                let mut buf = [0u16; 2];
                units.extend_from_slice(ch.encode_utf16(&mut buf));
            }
            Err(_) => units.push(0xFFFD),
        }
    }
    units.truncate(maximum);
    if units.last().is_some_and(|unit| (0xD800..=0xDBFF).contains(unit)) {
        units.pop();
    }
    String::from_utf16_lossy(&units)
}

/// `connectorSourceLabels`: trimmed, bounded labels with the Mail defaults.
pub fn connector_source_labels(labels: &ScheduledTaskConnectorSourceLabels) -> ScheduledTaskConnectorSourceLabels {
    let value = |raw: &str, fallback: &str| {
        let trimmed = js_trim(raw);
        let bounded = bounded_connector_text(trimmed, 500);
        if bounded.is_empty() { fallback.to_owned() } else { bounded }
    };
    ScheduledTaskConnectorSourceLabels {
        provider_label: value(&labels.provider_label, "Mail"),
        account_label: value(&labels.account_label, "Selected Mail account"),
        resource_label: value(&labels.resource_label, "Mail mailbox"),
    }
}
