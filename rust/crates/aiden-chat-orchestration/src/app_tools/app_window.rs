//! `aiden_window` (`aiden-utility-tools.ts`): the window's size, Quick Chat and Bot Bubbles. It never
//! closes or quits the app.

use std::sync::Arc;

use aiden_json::Value;
use aiden_tools::seam::ToolSpec;

use super::{Declaration, Record, answer, schema, tool};

/// Its name.
pub const TOOL_NAME: &str = "aiden_window";
/// Its `load_tools` line.
pub const SUMMARY: &str =
    "Inspect or minimize/maximize/restore Aiden's window, open Quick Chat, or toggle Bot Bubbles.";

/// What the tool does to the window. A state is `null` when there is no window it can act on.
pub trait WindowPort: Send + Sync {
    /// Refuses a change the person's Controls in chat setting does not allow.
    fn check_change_allowed(&self) -> Result<(), String>;
    /// `{ maximized, fullScreen, minimized }`.
    fn state(&self) -> Result<Value, String>;
    /// Whether it was minimized.
    fn minimize(&self) -> Result<bool, String>;
    /// The state afterwards.
    fn maximize(&self) -> Result<Value, String>;
    /// The state afterwards.
    fn restore(&self) -> Result<Value, String>;
    /// Whether Quick Chat is showing.
    fn open_quick_chat(&self) -> Result<bool, String>;
    /// The Bot Bubbles.
    fn bot_bubbles(&self) -> Result<Value, String>;
    /// Opens or closes one Bot's bubble; the bubbles afterwards.
    fn toggle_bot_bubble(&self, bot_id: &str, open: bool) -> Result<Value, String>;
}

/// `createAidenWindowTool`.
pub fn aiden_window_tool(port: Arc<dyn WindowPort>) -> ToolSpec {
    let actions =
        ["get_state", "minimize", "maximize", "restore", "open_quick_chat", "list_bot_bubbles", "toggle_bot_bubble"];
    let declaration = Declaration {
        name: TOOL_NAME,
        label: "Aiden window controls",
        description: "Control Aiden's desktop window chrome (get_state, minimize, maximize, restore), open Quick Chat, or list/toggle Bot Bubbles. Never closes or quits the app.".to_owned(),
        parameters: schema::exact(
            &[("action", schema::one_of(&actions))],
            &[("botId", schema::text(1, 128)), ("open", schema::flag())],
        ),
        cancelled: "Window action cancelled.",
    };
    tool(declaration, move |call| {
        let action = call.text("action").unwrap_or_default();
        if actions.contains(&action) && !matches!(action, "get_state" | "list_bot_bubbles") {
            port.check_change_allowed()?;
            call.check()?;
        }
        let one = |name: &str, value: Value| Ok(answer(&Record::default().with(name, value).build()));
        match action {
            "get_state" => one("state", port.state()?),
            "minimize" => one("minimized", port.minimize()?.into()),
            "maximize" => one("state", port.maximize()?),
            "restore" => one("state", port.restore()?),
            "open_quick_chat" => one("opened", port.open_quick_chat()?.into()),
            "list_bot_bubbles" => one("bubbles", port.bot_bubbles()?),
            "toggle_bot_bubble" => {
                let bot_id = call.need("botId", "Provide botId to toggle a Bot Bubble.")?;
                let open = call.flag("open").ok_or("Provide open (true or false) to toggle a Bot Bubble.")?;
                one("bubbles", port.toggle_bot_bubble(bot_id, open)?)
            }
            _ => Err("Unsupported aiden_window action.".to_owned()),
        }
    })
}
