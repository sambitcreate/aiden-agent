//! `aiden serve` masks a configured MCP secret in what it reports about that server (main's #1149).

use aiden_server::serve_parity::mcp_and_oauth::start_mcp_extension;
use aiden_server::serve_parity::state::atomic_json;
use serde_json::json;

use crate::serve_parity::support::{LoopbackServer, temp_dir};

/// rust-only: the secret has no known token shape, so only the connection's registered group can
/// mask it.
#[tokio::test]
async fn a_refused_mcp_connection_is_reported_without_the_header_secret_it_echoes() {
    let tmp = temp_dir();
    let secret = "opaque-serve-mcp-header-7731";
    let server = LoopbackServer::start_sync(|_method, _path, headers, _body| {
        let sent = headers.get("x-api-key").cloned().unwrap_or_default();
        (403, "text/plain".to_owned(), format!("team refused {sent}"))
    })
    .await;
    atomic_json(
        &tmp.path().join("aiden-mcp.json"),
        &json!([{
            "id": "team", "name": "Team", "transport": "http", "url": format!("{}/mcp", server.base_url()),
            "headers": { "x-api-key": secret }, "enabled": true
        }]),
    )
    .unwrap();

    let (pool, tools, report) = start_mcp_extension(tmp.path(), 5_000).await;
    assert!(tools.is_empty());
    // Diagnostics use the lower-case placeholder (main/shared/stderr-diagnostics.ts:35).
    assert!(report.contains("team refused [redacted]"), "the cause stays readable: {report}");
    assert!(!report.contains(secret), "{report}");
    pool.close().await;
    server.close();
}

/// rust-only: a hand-edited connector whose URL holds a login and cannot be used.
#[test]
fn a_refused_url_is_not_repeated() {
    for url in [
        "https://bob:q7Zp0xW3vN8@bad host/mcp",
        "http://bob:q7Zp0xW3vN8@example.test/mcp",
        "ftp://bob:q7Zp0xW3vN8@example.test/mcp",
    ] {
        let error = aiden_server::serve_parity::state::assert_outbound_url_allowed(url).expect_err("refused");
        assert!(!error.contains("bob") && !error.contains("q7Zp"), "{error}");
    }
}
