//! Canonical JSON with sorted keys, and the digest that pins a card to its exact change.

use aiden_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::kinds::ProposalKind;

/// `canonicalProposalJson`: objects with their keys in UTF-16 order, no spaces.
pub fn canonical_json(value: &Value) -> String {
    match value {
        Value::Array(items) => format!("[{}]", items.iter().map(canonical_json).collect::<Vec<_>>().join(",")),
        Value::Object(object) => {
            let mut entries: Vec<(&String, &Value)> = object.iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            let fields: Vec<String> = entries
                .into_iter()
                .map(|(key, value)| {
                    format!("{}:{}", aiden_json::to_string(&Value::from(key.as_str())), canonical_json(value))
                })
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        other => aiden_json::to_string(other),
    }
}

/// `computeProposalDigest`: lowercase hex SHA-256 of `{ kind, payload }`.
pub fn compute_proposal_digest(kind: ProposalKind, payload: &Value) -> String {
    let text = format!("{{\"kind\":\"{}\",\"payload\":{}}}", kind.as_str(), canonical_json(payload));
    Sha256::digest(text.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `providerEditDigest`: pins the connection fields a provider edit replaces; model discovery may
/// move the rest.
pub fn provider_edit_digest(provider: &Value) -> String {
    let field = |name: &str| provider.get(name).cloned();
    let mut pinned = json!({});
    if let Some(object) = pinned.as_object_mut() {
        for name in ["id", "label", "kind", "baseUrl", "needsKey"] {
            if let Some(value) = field(name) {
                object.insert(name, value);
            }
        }
        object.insert("defaultModel", field("defaultModel").unwrap_or(Value::Null));
    }
    compute_proposal_digest(ProposalKind::ProviderSave, &pinned)
}
