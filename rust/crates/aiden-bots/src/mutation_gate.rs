//! Serialize bot lifecycle mutations with operations that mint bot-bound chats.
//!
//! Port of `main/services/bot-mutation-gate.ts`. The TS class chains promises per Bot id; in
//! headless Rust callers run synchronously, so one mutex per Bot id gives the same ordering: a
//! second operation on the same Bot waits until the first returns.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Per-Bot mutation serializer (`BotMutationGate`). A clone is the same gate, so a host can hand
/// one to the Bot application service and to everything else that changes a Bot.
#[derive(Clone, Default)]
pub struct BotMutationGate {
    tails: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
}

impl BotMutationGate {
    /// A new gate with no held Bot ids.
    pub fn new() -> Self {
        Self::default()
    }

    /// Run `operation` after every earlier operation for `bot_id` has finished.
    pub fn run<T>(&self, bot_id: &str, operation: impl FnOnce() -> T) -> T {
        let lock = {
            let mut tails = self.tails.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            tails.entry(bot_id.to_owned()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
        };
        let guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let result = operation();
        drop(guard);
        result
    }
}

/// Shared process-wide gate (`botMutationGate`).
pub fn bot_mutation_gate() -> &'static BotMutationGate {
    static GATE: std::sync::OnceLock<BotMutationGate> = std::sync::OnceLock::new();
    GATE.get_or_init(BotMutationGate::new)
}
