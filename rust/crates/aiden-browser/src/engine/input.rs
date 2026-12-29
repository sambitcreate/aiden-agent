//! The person's pointer and keys on a page. Nobody waits for the page to take one: the window
//! posts them in the order they came, and the page answers with its frames.
//! An agent's own click or key ([`crate::page_actions`]) waits until the page has it.

use super::{BrowserEngine as _, BrowserEngineError, SidecarBrowserEngine, is_named_key};

/// One event for a page, in the page's own points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EngineInput<'a> {
    /// `kind` is `move`, `down`, `up` or `leave`; `button` is `left`, `middle` or `right`.
    Mouse { kind: &'a str, x: f32, y: f32, button: &'a str, modifiers: u32, clicks: i32 },
    /// A wheel step.
    Wheel { x: f32, y: f32, dx: i32, dy: i32, modifiers: u32 },
    /// `kind` is `down` or `up`; `text` is what the key types.
    Key { kind: &'a str, key: &'a str, text: Option<&'a str>, modifiers: u32 },
}

impl EngineInput<'_> {
    /// The engine's method for this event on `tab_id`, and its parameters.
    fn request(&self, tab_id: &str) -> (&'static str, serde_json::Value) {
        match *self {
            Self::Mouse { kind, x, y, button, modifiers, clicks } => (
                "input_mouse",
                serde_json::json!({
                    "tabId": tab_id,
                    "kind": if kind == "leave" { "move" } else { kind },
                    "leave": kind == "leave",
                    "x": x,
                    "y": y,
                    "button": button,
                    "mods": modifiers,
                    "clicks": clicks,
                }),
            ),
            Self::Wheel { x, y, dx, dy, modifiers } => (
                "input_wheel",
                serde_json::json!({ "tabId": tab_id, "x": x, "y": y, "dx": dx, "dy": dy, "mods": modifiers }),
            ),
            Self::Key { kind, key, text, modifiers } => {
                // Named keys (`Enter`, `ArrowLeft`, …) travel as `named`; printable keys as `text`.
                let named = is_named_key(key);
                let text = if named { None } else { text.or(Some(key)) };
                (
                    "input_key",
                    serde_json::json!({
                        "tabId": tab_id,
                        "down": kind != "up",
                        "text": text,
                        "named": named.then_some(key),
                        "mods": modifiers,
                    }),
                )
            }
        }
    }
}

impl SidecarBrowserEngine {
    /// Sends `input` and waits until the page has it (an agent's own click or key).
    pub(super) fn input_and_wait(&self, tab_id: &str, input: EngineInput<'_>) -> Result<(), BrowserEngineError> {
        if !self.is_running() {
            return Ok(());
        }
        let (method, params) = input.request(tab_id);
        self.rpc(method, params).map(drop)
    }

    /// Sends `input` after everything sent before it, without waiting.
    pub(super) fn input_in_order(&self, tab_id: &str, input: EngineInput<'_>) -> Result<(), BrowserEngineError> {
        let (method, params) = input.request(tab_id);
        self.notify(method, params)
    }
}
