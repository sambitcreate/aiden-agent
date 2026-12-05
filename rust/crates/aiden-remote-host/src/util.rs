//! Small shared helpers mirroring JS semantics.

use std::future::Future;
use std::pin::Pin;

use aiden_json::Value;

/// A boxed, sendable future (port traits stay object safe).
pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// `Number.MAX_SAFE_INTEGER`.
pub const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// `boundedString`: a non-empty string of at most `maximum` code points.
pub fn bounded_str(value: &str, maximum: usize) -> bool {
    !value.is_empty() && value.chars().count() <= maximum
}

/// `boundedString` over a JSON value.
pub fn bounded_value(value: Option<&Value>, maximum: usize) -> bool {
    value.and_then(Value::as_str).is_some_and(|text| bounded_str(text, maximum))
}

/// `Number.isSafeInteger(value) && value >= 0`.
pub fn safe_timestamp(value: Option<&Value>) -> Option<i64> {
    let number = value?.as_f64()?;
    if number.fract() != 0.0 || !(0.0..=MAX_SAFE_INTEGER).contains(&number) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, reason = "checked to be a safe integer above")]
    Some(number as i64)
}

/// `Number.isInteger(value)` returning the integer.
pub fn integer(value: Option<&Value>) -> Option<i64> {
    let number = value?.as_f64()?;
    if !number.is_finite() || number.fract() != 0.0 || number.abs() > MAX_SAFE_INTEGER {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, reason = "checked to be a safe integer above")]
    Some(number as i64)
}

/// `Buffer.toString("base64url")`.
pub fn b64url(bytes: &[u8]) -> String {
    aiden_remote_crypto::encode_base64url(bytes)
}

/// `createHash("sha256").update(text).digest()`.
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).into()
}
