//! What Pi Durable accepts as a request id.

use serde_json::Value;

use super::DurableError;

/// Pi Durable's `checkIdentity("Request ID", ..)`: an empty id would match every other empty one,
/// and one with a NUL is refused by the Electron app's storage. Rust strings hold no lone surrogate.
pub(super) fn check_request_id(request_id: &str) -> Result<(), DurableError> {
    if request_id.is_empty() {
        return Err(DurableError::Other("Request ID must not be empty".to_owned()));
    }
    if request_id.contains('\0') {
        return Err(DurableError::Other(format!(
            "Request ID {} contains a lone surrogate or NUL",
            Value::from(request_id)
        )));
    }
    Ok(())
}
