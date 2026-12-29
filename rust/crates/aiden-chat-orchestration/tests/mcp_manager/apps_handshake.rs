//! port-of: main/services/mcp-apps-core.test.ts
//!
//! The case that needs a real client handshake; the rest are in `tests/parity/mcp/apps_core.rs`.

use aiden_shared::mcp_apps::{MCP_APP_EXTENSION_ID, MCP_APP_MIME_TYPE};

use super::connector_apps::desktop;
use super::*;

/// ts: Aiden advertises the MCP Apps extension to servers
///
/// And only where Aiden shows apps: a server that hears it may answer with an app instead of text.
#[test]
fn aiden_advertises_the_mcp_apps_extension_only_where_it_shows_apps() {
    for apps in [true, false] {
        let (service, mcp, _dir) = desktop(Arc::new(Mutex::new(vec![server()])), apps);
        mcp.turn_tools(None, None, false);
        let hello = serde_json::Value::from(&service.seen("initialize")[0]);
        let offered = &hello["capabilities"]["extensions"][MCP_APP_EXTENSION_ID];
        let expected =
            if apps { serde_json::json!({ "mimeTypes": [MCP_APP_MIME_TYPE] }) } else { serde_json::Value::Null };
        assert_eq!(*offered, expected, "apps: {apps}");
        mcp.disconnect(SERVER_ID);
    }
}
