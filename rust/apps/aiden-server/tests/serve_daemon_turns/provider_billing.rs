//! What `aiden serve` records when the provider bills a reply itself (main's #1085).

use std::io::Write as _;

use aiden_json::json;
use aiden_server::daemon_turns::{atomic_json, usage_summary};

use super::support::{BeginTurnOpts, DaemonFixture, FixtureOptions, begin_turn, read_json_file};

/// rust-only: OpenRouter's billed cost reaches the usage page in place of the catalog price.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_records_the_cost_openrouter_billed_instead_of_the_catalog_price() {
    let price = json!({ "cost": { "input": 1_000, "output": 1_000, "cacheRead": 0, "cacheWrite": 0 } });
    let f = DaemonFixture::new(FixtureOptions { model_patch: Some(price), ..FixtureOptions::default() }).await;
    // The endpoint decides, not the provider's name; the path keeps the request on loopback.
    let models = f.dir.join("models.json");
    let text = aiden_json::to_string(&read_json_file(&models));
    let endpoint = format!("{}/v1", f.server.base_url);
    assert!(text.contains(&endpoint), "{text}");
    let text = text.replace(&endpoint, &format!("{}/openrouter.ai/v1", f.server.base_url));
    atomic_json(&models, &aiden_json::parse(&text).unwrap()).unwrap();

    f.server.push_step(Box::new(|stream, _, _| {
        let chunks = [
            json!({ "id": "r", "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "Billed." } }] }),
            json!({ "id": "r", "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }] }),
            json!({ "id": "r", "choices": [], "usage": {
                "prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14, "cost": 0.0125, "is_byok": false
            } }),
        ];
        stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n").ok();
        for chunk in chunks {
            stream.write_all(format!("data: {}\n\n", aiden_json::to_string(&chunk)).as_bytes()).ok();
        }
        stream.write_all(b"data: [DONE]\n\n").ok();
        stream.flush().ok();
    }));
    let started =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "billed", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("billed").await;
    assert_eq!(started.owner.of("chat:done").len(), 1);

    let totals = usage_summary(&f.dir).unwrap().totals;
    assert!((totals.hosted_cost_usd - 0.0125).abs() < 1e-9, "billed cost, not the catalog's: {totals:?}");
    f.daemon.stop().await;
}
