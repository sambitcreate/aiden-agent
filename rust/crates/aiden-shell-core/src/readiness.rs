//! Renderer readiness across reloads (TS `main/services/renderer-readiness-core.ts`).
//!
//! A reload replaces the document while callers may be waiting for its command listener. A
//! waiter follows the generation change and is released only once the newest document is ready
//! (or the gate is disposed).

/// TS `createRendererReadinessGate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RendererReadinessGate {
    generation: u64,
    released: bool,
}

impl Default for RendererReadinessGate {
    fn default() -> Self {
        Self { generation: 0, released: true }
    }
}

impl RendererReadinessGate {
    /// A gate whose (initial) document counts as ready.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A new document is loading: waiters keep waiting for it.
    pub fn reset(&mut self) {
        self.generation += 1;
        self.released = false;
    }

    /// The current document's listener is ready.
    pub fn mark_ready(&mut self) {
        self.released = true;
    }

    /// Teardown: release every waiter.
    pub fn dispose(&mut self) {
        self.released = true;
    }

    /// The current generation.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// TS `wait()` resolution: whether a waiter is released now.
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        self.released
    }
}
