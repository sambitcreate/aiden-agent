//! Port of `renderer/shared/advisor.ts`: strict one-call advisor selection parser.

use aiden_json::Value;
use serde::{Deserialize, Serialize};

/// Non-off thinking levels allowed for advisor effort (`Exclude<GenerationThinkingLevel, "off">`).
pub const ADVISOR_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// `AdvisorSelectionV1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdvisorSelectionV1 {
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model_id: String,
    /// Optional non-off thinking effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

fn is_disallowed_id_char(c: char) -> bool {
    let cp = c as u32;
    // Cc (control characters)
    c.is_control()
        // Zl (U+2028) and Zp (U+2029)
        || matches!(cp, 0x2028 | 0x2029)
        // Cf (format characters, including bidi overrides like U+202E, ZWJ/ZWNJ, BOM, etc.)
        || matches!(
            cp,
            0x00AD
                | 0x0600..=0x0605
                | 0x061C
                | 0x06DD
                | 0x070F
                | 0x0890..=0x0891
                | 0x08E2
                | 0x180E
                | 0x200B..=0x200F
                | 0x202A..=0x202E
                | 0x2060..=0x2064
                | 0x2066..=0x206F
                | 0xFEFF
                | 0xFFF9..=0xFFFB
                | 0x110BD
                | 0x110CD
                | 0x13430..=0x1343F
                | 0x1BCA0..=0x1BCA3
                | 0x1D173..=0x1D17A
                | 0xE0001
                | 0xE0020..=0xE007F
        )
}

fn safe_id(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    let len = s.chars().count();
    if len == 0 || len > 256 || s.trim() != s || s.chars().any(is_disallowed_id_char) {
        return None;
    }
    Some(s.to_owned())
}

/// `parseAdvisorSelection`: strict one-consultation selection; never persisted or reused.
pub fn parse_advisor_selection(value: &Value) -> Option<AdvisorSelectionV1> {
    let obj = value.as_object()?;
    if !obj.keys().all(|k| matches!(k.as_str(), "providerId" | "modelId" | "effort")) {
        return None;
    }
    let provider_id = safe_id(obj.get("providerId"))?;
    let model_id = safe_id(obj.get("modelId"))?;
    let effort = match obj.get("effort") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let s = v.as_str()?;
            if !ADVISOR_EFFORTS.contains(&s) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    Some(AdvisorSelectionV1 { provider_id, model_id, effort })
}
