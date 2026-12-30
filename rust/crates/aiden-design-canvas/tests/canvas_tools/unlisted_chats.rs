//! rust-only: the canvas tools when the workspace's chats cannot be listed.

use std::sync::Arc;

use aiden_design_canvas::canvas_store::DesignLiveChats;
use aiden_design_core::pages::add_page;
use indexmap::IndexMap;
use serde_json::json;

use crate::canvas_tools_harness::{ExtraDeps, Harness};

/// rust-only: when the chats cannot be listed, the call fails and the page another chat uses stays
/// (`livenessOf` awaits `deps.isLive` outside any catch, main/services/design-canvas/canvas-tools.ts:1575)
#[tokio::test]
async fn canvas_page_deletes_nothing_when_the_chats_cannot_be_listed() {
    let unreadable: DesignLiveChats =
        Arc::new(|_ids: Vec<String>, _ws: String| Box::pin(async { Err("index.json: Permission denied".to_owned()) }));
    let h = Harness::new(ExtraDeps { is_live: Some(unreadable), ..Default::default() }).await;
    h.update("chat-1", |doc| {
        let mut next = add_page(doc, "p2", Some("Pricing"), None);
        next.chat_pages = IndexMap::from([("chat-2".to_owned(), "p2".to_owned())]);
        next
    })
    .await;
    let before = h.get("chat-1").await;
    for action in ["delete", "use", "show"] {
        let answer = h.call_raw("canvas_page", json!({ "action": action, "page": "Pricing" }), None).await;
        let error = answer.expect_err("the call fails").to_string();
        assert_eq!(error, "index.json: Permission denied", "{action}");
    }
    assert_eq!(h.get("chat-1").await, before);
}
