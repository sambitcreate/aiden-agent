//! Startup admission (TS `main/services/startup-ipc-admission.ts`; spec `StartupGate`).
//!
//! Backend commands may be submitted while persisted state is still reconciling. Until the gate
//! opens they are held, then run in arrival order; after it opens they run at once. A failed
//! reconciliation fails every held and later command with the same error.

use std::collections::{BTreeMap, VecDeque};

use aiden_json::Value;

/// A command handler.
pub type CommandHandler = Box<dyn FnMut(&[Value]) -> Result<Value, String>>;

/// Ticket for a held invoke.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InvokeId(u64);

/// Gate states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateState {
    /// Reconciliation is running; invokes are held.
    Holding,
    /// Reconciliation finished; invokes run.
    Open,
    /// Reconciliation failed; invokes fail with this error.
    Failed(String),
}

/// The result of an invoke.
#[derive(Debug, Clone, PartialEq)]
pub enum InvokeOutcome {
    /// Ran now.
    Done(Result<Value, String>),
    /// Held until the gate opens.
    Held(InvokeId),
}

/// Startup errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StartupGateError {
    /// TS ipcMain's duplicate registration error.
    #[error("Attempted to register a second handler for '{0}'")]
    DuplicateHandler(String),
    /// No handler for the channel.
    #[error("No handler registered for '{0}'")]
    NoHandler(String),
}

/// TS `installStartupIpcAdmission` with the handler table it wraps.
pub struct StartupGate {
    state: GateState,
    handlers: BTreeMap<String, CommandHandler>,
    held: VecDeque<(InvokeId, String, Vec<Value>)>,
    next_id: u64,
}

impl std::fmt::Debug for StartupGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartupGate")
            .field("state", &self.state)
            .field("held", &self.held.len())
            .finish_non_exhaustive()
    }
}

impl Default for StartupGate {
    fn default() -> Self {
        Self { state: GateState::Holding, handlers: BTreeMap::new(), held: VecDeque::new(), next_id: 0 }
    }
}

impl StartupGate {
    /// A holding gate.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The state.
    #[must_use]
    pub const fn state(&self) -> &GateState {
        &self.state
    }

    /// TS `isOpen`.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.state == GateState::Open
    }

    /// TS `handle`.
    ///
    /// # Errors
    /// A second handler for the same channel.
    pub fn handle(
        &mut self,
        channel: &str,
        handler: impl FnMut(&[Value]) -> Result<Value, String> + 'static,
    ) -> Result<(), StartupGateError> {
        if self.handlers.contains_key(channel) {
            return Err(StartupGateError::DuplicateHandler(channel.to_owned()));
        }
        self.handlers.insert(channel.to_owned(), Box::new(handler));
        Ok(())
    }

    fn run(&mut self, channel: &str, args: &[Value]) -> Result<Value, String> {
        match &self.state {
            GateState::Failed(error) => Err(error.clone()),
            _ => match self.handlers.get_mut(channel) {
                Some(handler) => handler(args),
                None => Err(StartupGateError::NoHandler(channel.to_owned()).to_string()),
            },
        }
    }

    /// An invoke from the view.
    pub fn invoke(&mut self, channel: &str, args: Vec<Value>) -> InvokeOutcome {
        if self.state == GateState::Holding {
            self.next_id += 1;
            let id = InvokeId(self.next_id);
            self.held.push_back((id, channel.to_owned(), args));
            return InvokeOutcome::Held(id);
        }
        InvokeOutcome::Done(self.run(channel, &args))
    }

    /// TS `open()`: admit every held and future invoke (idempotent). Returns held results in
    /// arrival order.
    pub fn open(&mut self) -> Vec<(InvokeId, Result<Value, String>)> {
        if self.state != GateState::Holding {
            return Vec::new();
        }
        self.state = GateState::Open;
        self.drain()
    }

    /// Reconciliation failed: held invokes fail with `error`, and so do later ones.
    pub fn fail(&mut self, error: &str) -> Vec<(InvokeId, Result<Value, String>)> {
        if self.state != GateState::Holding {
            return Vec::new();
        }
        self.state = GateState::Failed(error.to_owned());
        self.drain()
    }

    fn drain(&mut self) -> Vec<(InvokeId, Result<Value, String>)> {
        let held: Vec<_> = self.held.drain(..).collect();
        held.into_iter().map(|(id, channel, args)| (id, self.run(&channel, &args))).collect()
    }
}
