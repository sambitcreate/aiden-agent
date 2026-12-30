//! The Connectors overview's heading, and whether a connector's own page is open in its place.

use aiden_mcp::server::McpServer;
use rune::{El, col, row, text};

use crate::widgets::info_hint;
use crate::{Look, SettingsHost};

/// The overview's heading, which takes focus when the open connector is gone.
pub const MCP_HEADING_KEY: &str = "connectors-heading";
pub const MCP_HEADING_HINT_KEY: &str = "mcp-heading-hint";

/// The saved connector whose own page is open.
pub(crate) fn open_connector(host: &dyn SettingsHost) -> Option<McpServer> {
    let id = host.settings_ui().mcp.detail_id.as_deref()?;
    host.mcp_servers().ok()?.into_iter().find(|server| server.id == id)
}

/// `SettingsPageHeading` with its `InfoHint` and actions (`.settings-page-heading.flex`:
/// margin 0 4 26, `items-start justify-between gap-4`, wrapping at a content width of 540 or
/// less); the title block takes the free width.
pub(super) fn heading<H: SettingsHost + 'static>(host: &H, actions: El, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let title_row = row()
        .items_center()
        .gap(6.0)
        .child(
            text("Connectors")
                .key(MCP_HEADING_KEY)
                .role("heading")
                .level(2)
                .label("Connectors")
                .focusable(true)
                .tab_index(-1)
                .no_focus_ring()
                .font(t.heading2)
                .color(p.text),
        )
        .child(info_hint(
            host,
            MCP_HEADING_HINT_KEY,
            "connectors",
            "Enabled connectors give the assistant their tools. Tool inputs are sent to that service.\n\nFolder access in a workspace is a separate permission.",
            look,
        ));
    let title_block = col().grow(1.0).min_w(0.0).child(title_row).child(
        text("Connect apps and tool servers the assistant can use.")
            .font(t.small.lh(t.small.size * 1.5))
            .color(p.text2)
            .mt(6.0)
            .wrap(),
    );
    let mut heading = row()
        .key("settings-page-heading")
        .mx(4.0)
        .mb(26.0)
        .min_w(0.0)
        .items_start()
        .justify_between()
        .gap(16.0)
        .child(title_block)
        .child(actions);
    if crate::host::is_narrow_content(host) {
        heading = heading.flex_wrap();
    }
    heading
}
