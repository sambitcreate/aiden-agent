//! Capability checkpoint/authority contracts from
//! `main/services/bot-capability-state-checkpoint.ts` and `main/services/bot-capability-authority-item.ts`.

use crate::capability::errors::BotCapabilityUnavailableError;

/// Independently persisted authority anchor (`BotCapabilityRollbackAnchor`), synchronous Rust
/// form of the TS async interface.
pub trait BotCapabilityRollbackAnchor: Send + Sync {
    /// Load the stored authority value, or `None` when absent.
    fn load(&self) -> Result<Option<String>, BotCapabilityUnavailableError>;
    /// Compare-before-store: store `value` only when the current value equals `expected`.
    fn store(&self, value: &str, expected: Option<&str>) -> Result<(), BotCapabilityUnavailableError>;
}

/// `BotCapabilityBootstrapMarkerState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCapabilityBootstrapMarkerState {
    /// `pending` or `consumed`.
    pub phase: BootstrapMarkerPhase,
    /// 64-character hex key proof.
    pub key_proof: String,
}

/// The two phases of a one-way bootstrap marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootstrapMarkerPhase {
    /// Pending bootstrap.
    Pending,
    /// Consumed bootstrap.
    Consumed,
}

impl BootstrapMarkerPhase {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Consumed => "consumed",
        }
    }
}

/// One-way marker stored independently from the Bot service directory.
pub trait BotCapabilityBootstrapMarker: Send + Sync {
    /// Load the marker, or `None` when absent.
    fn load(&self) -> Result<Option<BotCapabilityBootstrapMarkerState>, BotCapabilityUnavailableError>;
    /// Store the next marker state after validating the expected transition.
    fn store(
        &self,
        next: &BotCapabilityBootstrapMarkerState,
        expected: Option<&BotCapabilityBootstrapMarkerState>,
    ) -> Result<(), BotCapabilityUnavailableError>;
}
