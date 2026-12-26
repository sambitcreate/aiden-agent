//! The host's clock, for the parts of a Bot's turn built around its assembly.

use std::sync::Arc;

use super::BotToolAssembly;

impl BotToolAssembly {
    /// The clock the host gave this assembly.
    pub(crate) fn clock(&self) -> Option<Arc<dyn Fn() -> i64 + Send + Sync>> {
        self.inner.ports.now.clone()
    }
}
