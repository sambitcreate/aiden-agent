//! What a failed run or check says. A script's stderr, a provider's or a connector's answer can hold a
//! credential, and the text reaches the run history, the task, a chat card and the model. Main stores
//! it as it came (.orch/ELECTRON-DEFECTS.md).

/// The most of one error that is read.
const MAX_BYTES: usize = 64 * 1024;

/// `text` without the credentials in it. Mask before anything shortens the text: half a secret no
/// longer looks like one.
pub fn mask_failure_text(text: &str) -> String {
    aiden_shared::redaction::redact_untrusted_error(text, MAX_BYTES)
}
