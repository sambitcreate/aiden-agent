//! What a newer Aiden on the same profile saved about a device and this build doesn't serve.
//!
//! Electron and this app share `aiden-remote-v1.json`. A phone paired with a newer Electron can
//! hold capabilities from a later contract revision and a push registration. Rejecting them would
//! reject the whole document and refuse every paired device, and dropping them would undo the
//! phone's choice on the next save. So they are kept exactly as saved and never grant anything:
//! only [`aiden_remote_proto::Capability`] values authorize a request.

use aiden_json::Value;
use aiden_remote_proto::Capability;

/// Capabilities this build doesn't know that one device may hold.
pub const MAX_UNSERVED_CAPABILITIES: usize = 64;
const MAX_CAPABILITY_LENGTH: usize = 64;

/// Whether `text` is shaped like a capability: lowercase words joined by `:`, such as
/// `runs:prompt-snapshot`. Anything else in the list is damage, not a newer contract.
fn is_capability_token(text: &str) -> bool {
    text.len() <= MAX_CAPABILITY_LENGTH
        && text.contains(':')
        && text.split(':').all(|part| {
            part.starts_with(|c: char| c.is_ascii_lowercase())
                && !part.ends_with('-')
                && part.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// The entries of a saved capability list this build doesn't serve, in saved order. `None` when an
/// entry isn't a capability at all, is repeated, or there are too many.
pub(super) fn unserved_capabilities(entries: &[Value]) -> Option<Vec<String>> {
    let mut unserved: Vec<String> = Vec::new();
    for entry in entries {
        let text = entry.as_str()?;
        if Capability::parse(text).is_some() {
            continue;
        }
        if !is_capability_token(text)
            || unserved.len() >= MAX_UNSERVED_CAPABILITIES
            || unserved.iter().any(|known| known == text)
        {
            return None;
        }
        unserved.push(text.to_owned());
    }
    Some(unserved)
}
