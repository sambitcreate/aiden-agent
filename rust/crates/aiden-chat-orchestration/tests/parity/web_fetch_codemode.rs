//! port-of: main/services/web-fetch.test.ts

use std::sync::Arc;

use aiden_agent_runtime::codemode::codemode_result_schema;
use aiden_tools::web::{WebFetchSettings, web_fetch_tool};

/// ts: scripts see the declared result type, not unknown
#[test]
fn scripts_see_the_declared_result_type_not_unknown() {
    let fetch: aiden_tools::web::FetchPage = Arc::new(|_url, _cancelled| unreachable!("schema check only"));
    let tool = web_fetch_tool(WebFetchSettings { enabled: true }, true, fetch).expect("web_fetch enabled");
    let schema = codemode_result_schema(tool.output_schema.as_ref());
    let declared = schema
        .get("properties")
        .and_then(|p| p.get("structuredContent"))
        .and_then(|sc| sc.get("properties"))
        .and_then(aiden_json::Value::as_object)
        .expect("structuredContent properties should survive codemode size budget");
    assert!(declared.get("fields").is_some());
    assert!(declared.get("mode").is_some());
    assert!(declared.get("text").is_some());
}
