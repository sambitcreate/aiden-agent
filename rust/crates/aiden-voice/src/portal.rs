//! Linux XDG GlobalShortcuts portal session manager (`main/services/linux-dictation-portal.ts`).

use aiden_core::EnvSnapshot;

const DESKTOP_ENTRY: &str = "com.sambitcreate.aiden-agent.desktop";
const MAX_LINE_BUFFER_BYTES: usize = 4096;
const MAX_TRIGGER_DESC_LEN: usize = 256;

const DEFAULT_XDG_DATA_DIRS: &str = "/usr/local/share:/usr/share";

fn absolute_dir(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|dir| dir.starts_with('/'))
}

/// `linuxDictationDesktopEntryCandidates`: where the XDG base directories may hold Aiden's desktop
/// entry, first match first. Relative entries are ignored, as the specification asks.
fn linux_dictation_desktop_entry_candidates(env: &EnvSnapshot) -> Vec<String> {
    let home = absolute_dir(env.get("HOME")).map(|home| format!("{}/.local/share", home.trim_end_matches('/')));
    let mut dirs: Vec<String> =
        absolute_dir(env.get("XDG_DATA_HOME")).map(str::to_owned).or(home).into_iter().collect();
    let configured = env.get("XDG_DATA_DIRS").unwrap_or_default();
    let configured = if configured.split(':').any(|dir| absolute_dir(Some(dir)).is_some()) {
        configured
    } else {
        DEFAULT_XDG_DATA_DIRS
    };
    dirs.extend(configured.split(':').filter_map(|dir| absolute_dir(Some(dir))).map(str::to_owned));
    let mut candidates = Vec::new();
    for dir in dirs {
        let candidate = format!("{}/applications/{DESKTOP_ENTRY}", dir.trim_end_matches('/'));
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    candidates
}

/// Whether installed Linux desktop metadata is discoverable for the GlobalShortcuts portal.
#[must_use]
pub fn linux_dictation_desktop_entry_available(env: &EnvSnapshot, mut exists: impl FnMut(&str) -> bool) -> bool {
    linux_dictation_desktop_entry_candidates(env).iter().any(|candidate| exists(candidate))
}

/// Events emitted by [`LinuxDictationPortal`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortalEvent {
    /// Shortcut pressed (deduplicated).
    Activated,
    /// Shortcut released (deduplicated).
    Deactivated,
    /// Bound session was lost (fires once).
    Lost,
}

/// Kill signal requested on the helper child process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortalKillSignal {
    /// Graceful termination (`SIGTERM`).
    Default,
    /// Forced termination after grace period (`SIGKILL`).
    SigKill,
}

/// Abstract helper process handle for [`LinuxDictationPortal`].
pub trait PortalChild {
    /// Send a termination signal to the child.
    fn kill(&mut self, signal: PortalKillSignal);
    /// Whether the child has exited.
    fn has_exited(&self) -> bool;
}

/// Result of a pending `bind()` operation once settled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindOutcome {
    /// Still waiting for the `"bound"` response.
    Pending,
    /// Bound successfully with optional trigger description.
    Bound {
        /// Human-readable trigger assigned by the desktop portal, or `None` if blank.
        trigger_description: Option<String>,
    },
    /// Failed or cancelled.
    Failed(String),
}

/// State machine owning one Linux GlobalShortcuts portal helper process at a time.
pub struct LinuxDictationPortal<C: PortalChild> {
    generation: u64,
    bound: bool,
    pressed: bool,
    buffer: String,
    bind_outcome: BindOutcome,
    child: Option<C>,
    pending_escalation_generation: Option<u64>,
    events: Vec<PortalEvent>,
}

impl<C: PortalChild> Default for LinuxDictationPortal<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C: PortalChild> LinuxDictationPortal<C> {
    /// Create a fresh unbound portal controller.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            generation: 0,
            bound: false,
            pressed: false,
            buffer: String::new(),
            bind_outcome: BindOutcome::Pending,
            child: None,
            pending_escalation_generation: None,
            events: Vec::new(),
        }
    }

    /// Whether a shortcut session is currently active.
    #[must_use]
    pub const fn active(&self) -> bool {
        self.bound
    }

    /// Current generation id (passed back into `feed_stdout` / `on_exit` / `on_stdin_error` / `on_timeout`).
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Current bind outcome.
    #[must_use]
    pub const fn bind_outcome(&self) -> &BindOutcome {
        &self.bind_outcome
    }

    /// Drain emitted portal events.
    pub fn drain_events(&mut self) -> Vec<PortalEvent> {
        std::mem::take(&mut self.events)
    }

    /// Start a new explicit bind session, closing any previous one. Returns the new generation id.
    pub fn begin_bind<F>(&mut self, spawn_helper: F) -> u64
    where
        F: FnOnce() -> Result<C, String>,
    {
        self.close();
        self.generation += 1;
        let gen_id = self.generation;
        self.buffer.clear();
        self.bind_outcome = BindOutcome::Pending;
        match spawn_helper() {
            Ok(child) => {
                self.child = Some(child);
            }
            Err(_) => {
                self.fail(gen_id, "Desktop shortcuts are unavailable.");
            }
        }
        gen_id
    }

    fn fail(&mut self, gen_id: u64, message: &str) {
        if gen_id != self.generation {
            return;
        }
        let was_bound = self.bound;
        if matches!(self.bind_outcome, BindOutcome::Pending) {
            self.bind_outcome = BindOutcome::Failed(message.to_owned());
        }
        self.close_internal(false);
        if was_bound {
            self.events.push(PortalEvent::Lost);
        }
    }

    /// Feed a chunk of UTF-8 stdout data from the helper for `gen_id`.
    pub fn feed_stdout(&mut self, gen_id: u64, chunk: &str) {
        if gen_id != self.generation {
            return;
        }
        self.buffer.push_str(chunk);
        if self.buffer.len() > MAX_LINE_BUFFER_BYTES {
            self.fail(gen_id, "Invalid desktop shortcut response.");
            return;
        }
        while let Some(nl) = self.buffer.find('\n') {
            let line = self.buffer[..nl].to_owned();
            self.buffer.drain(..=nl);
            let Ok(parsed) = aiden_json::parse(&line) else {
                self.fail(gen_id, "Invalid desktop shortcut response.");
                return;
            };
            let Some(obj) = parsed.as_object() else {
                self.fail(gen_id, "Invalid desktop shortcut response.");
                return;
            };
            let kind = obj.get("type").and_then(aiden_json::Value::as_str).unwrap_or("");
            match (kind, self.bound) {
                ("bound", false) => {
                    let Some(desc) = obj.get("triggerDescription").and_then(aiden_json::Value::as_str) else {
                        self.fail(gen_id, "Desktop shortcut did not report its assigned trigger.");
                        return;
                    };
                    if desc.encode_utf16().count() > MAX_TRIGGER_DESC_LEN {
                        self.fail(gen_id, "Desktop shortcut did not report its assigned trigger.");
                        return;
                    }
                    let trimmed = desc.trim();
                    let trigger_description = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                    self.bound = true;
                    self.bind_outcome = BindOutcome::Bound { trigger_description };
                }
                ("activated", true) => {
                    if !self.pressed {
                        self.pressed = true;
                        self.events.push(PortalEvent::Activated);
                    }
                }
                ("deactivated", true) => {
                    if self.pressed {
                        self.pressed = false;
                        self.events.push(PortalEvent::Deactivated);
                    }
                }
                ("bound" | "activated" | "deactivated" | "error" | "closed", _) => {
                    self.fail(gen_id, "Desktop shortcut session ended or became unavailable.");
                    return;
                }
                _ => {
                    // Unknown informational event: ignore without dropping the shortcut.
                }
            }
        }
    }

    /// Report helper stdin error for `gen_id`.
    pub fn on_stdin_error(&mut self, gen_id: u64) {
        self.fail(gen_id, "Desktop shortcut session closed.");
    }

    /// Report helper process spawn/runtime error for `gen_id`.
    pub fn on_error(&mut self, gen_id: u64) {
        self.fail(gen_id, "Desktop shortcuts are unavailable.");
    }

    /// Report helper process exit for `gen_id`.
    pub fn on_exit(&mut self, gen_id: u64) {
        self.fail(gen_id, "Desktop shortcut session closed.");
    }

    /// Report permission-request timeout for `gen_id`.
    pub fn on_timeout(&mut self, gen_id: u64) {
        if gen_id == self.generation && matches!(self.bind_outcome, BindOutcome::Pending) {
            self.fail(gen_id, "Desktop shortcut setup timed out.");
        }
    }

    /// Close the current session, cancelling any pending bind and requesting graceful helper termination.
    pub fn close(&mut self) {
        self.close_internal(true);
    }

    fn close_internal(&mut self, mark_cancelled: bool) {
        self.generation += 1;
        self.bound = false;
        self.pressed = false;
        self.buffer.clear();
        if mark_cancelled && matches!(self.bind_outcome, BindOutcome::Pending) {
            self.bind_outcome = BindOutcome::Failed("Desktop shortcut setup was cancelled.".into());
        }
        if let Some(child) = self.child.as_mut()
            && !child.has_exited()
        {
            child.kill(PortalKillSignal::Default);
            if !child.has_exited() {
                self.pending_escalation_generation = Some(self.generation);
                return;
            }
        }
        self.child = None;
        self.pending_escalation_generation = None;
    }

    /// Escalate a still-running closed helper to `SIGKILL` after the 1-second grace period.
    pub fn escalate_kill_if_still_running(&mut self) {
        if self.pending_escalation_generation.is_some()
            && let Some(child) = self.child.as_mut()
            && !child.has_exited()
        {
            child.kill(PortalKillSignal::SigKill);
        }
        self.child = None;
        self.pending_escalation_generation = None;
    }
}
