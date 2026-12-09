//! Wire DTOs for the v0.1 routes.
//!
//! Field order is the host's emission order (checked byte-for-byte against
//! `protocol/aiden-remote/v1/fixtures/contract.json`), optional fields are omitted when absent
//! and never written as `null`, and request bodies reject unknown fields. Nested shapes owned by
//! later milestones (generation timelines, app-control panels, fork lineage, peer routes, Agent
//! Slider, usage rows) are kept as [`Value`] so they round-trip untouched.

mod chat;
mod common;
mod context;
mod device;
mod error;
mod stream;
mod workspace;

pub use chat::*;
pub use common::*;
pub use context::*;
pub use device::*;
pub use error::*;
pub use stream::*;
pub use workspace::*;

pub use aiden_json::Value;

/// `serde` helper: decode a DTO from a JSON value (integral numbers read as integers).
pub fn from_value<T: serde::de::DeserializeOwned>(value: &Value) -> Result<T, crate::ProtoError> {
    aiden_json::from_value_ref(value).map_err(|error| crate::ProtoError::new(error.to_string()))
}

/// `serde` helper: encode a DTO as a JSON value.
pub fn to_value<T: serde::Serialize>(dto: &T) -> Result<Value, crate::ProtoError> {
    aiden_json::to_value(dto).map_err(|error| crate::ProtoError::new(error.to_string()))
}

/// `JSON.stringify(dto)`.
pub fn to_json<T: serde::Serialize>(dto: &T) -> Result<String, crate::ProtoError> {
    to_value(dto).map(|value| aiden_json::to_string(&value))
}
