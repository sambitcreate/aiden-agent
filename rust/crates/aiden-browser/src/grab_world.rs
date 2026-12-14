//! Element Grab isolated-world constants, bootstrap script wrappers, and session budget
//! (`main/services/browser/grab-world.ts`).

/// Dedicated Chromium isolated world id for Element Grab (`BROWSER_GRAB_WORLD_ID`).
pub const BROWSER_GRAB_WORLD_ID: u32 = 1_039;
/// Idle timeout for an open grab session (`BROWSER_GRAB_IDLE_TIMEOUT_MS`).
pub const BROWSER_GRAB_IDLE_TIMEOUT_MS: u64 = 10 * 60_000;
/// Timeout for each individual call into the grab runtime (`BROWSER_GRAB_CALL_TIMEOUT_MS`).
pub const BROWSER_GRAB_CALL_TIMEOUT_MS: u64 = 5_000;
/// Maximum elements grabbed in a single session (`BROWSER_GRAB_MAX_PER_SESSION`).
pub const BROWSER_GRAB_MAX_PER_SESSION: usize = 50;

fn wrapped(source: &str, boot: &serde_json::Value) -> String {
    format!("((__aidenGrabBoot) => {{{source}\n}})({});", serde_json::to_string(boot).unwrap_or_default())
}

/// Installs the runtime in Grab's isolated world unless already installed (`browserGrabRuntimeScript`).
pub fn browser_grab_runtime_script(source: &str) -> String {
    let body = wrapped(source, &serde_json::json!({ "role": "runtime" }));
    format!(r#"if (typeof globalThis.__aidenGrabStart !== "function") {{{body}}}"#)
}

/// Framework inspector script for the page's own world (`browserGrabInspectorScript`).
pub fn browser_grab_inspector_script(source: &str, channel: &str) -> String {
    wrapped(source, &serde_json::json!({ "role": "inspector", "channel": channel }))
}

/// Accent colors for grab highlight overlay.
#[derive(Debug, Clone, serde::Serialize)]
pub struct GrabAccent {
    /// Background color.
    pub bg: String,
    /// Foreground color.
    pub fg: String,
}

/// Options for starting a grab session (`browserGrabStartScript`).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrabStartOptions {
    /// Accent color pair.
    pub accent: GrabAccent,
    /// Per-session inspector channel name.
    pub inspector_channel: String,
}

/// Start script invoking `globalThis.__aidenGrabStart(options)`.
pub fn browser_grab_start_script(options: &GrabStartOptions) -> String {
    format!("globalThis.__aidenGrabStart({})", serde_json::to_string(options).unwrap_or_default())
}

/// Admission decision for one grabbed element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrabBudgetDecision {
    /// Deliver the grab and keep the session active.
    Send,
    /// Deliver the grab and end the session (limit reached).
    End,
}

/// Per-session grab count budget (`BrowserGrabBudget`).
#[derive(Debug, Clone)]
pub struct BrowserGrabBudget {
    count: usize,
    max: usize,
}

impl Default for BrowserGrabBudget {
    fn default() -> Self {
        Self::new(BROWSER_GRAB_MAX_PER_SESSION)
    }
}

impl BrowserGrabBudget {
    /// Create a budget allowing up to `max` grabs.
    pub fn new(max: usize) -> Self {
        Self { count: 0, max }
    }

    /// Admit one grab; returns `Send` while below `max` and `End` when reaching `max`.
    pub fn admit(&mut self) -> GrabBudgetDecision {
        self.count += 1;
        if self.count >= self.max { GrabBudgetDecision::End } else { GrabBudgetDecision::Send }
    }
}
