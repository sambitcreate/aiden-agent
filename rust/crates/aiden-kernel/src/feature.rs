//! The feature registration contract.

use crate::{KernelBuilder, KernelError};

/// A self-contained feature that registers its slots, commands and overlays into a
/// [`KernelBuilder`] without editing a central switchboard.
pub trait Feature<S> {
    /// Stable identifier (deduplication and diagnostics).
    fn id(&self) -> &'static str;

    /// Register this feature's slots, commands and overlays.
    ///
    /// # Errors
    /// A registration conflict ([`KernelError`]).
    fn register(&self, builder: &mut KernelBuilder<S>) -> Result<(), KernelError>;
}
