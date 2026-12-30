//! Rust-only: a phone's chat whose provider the real `aiden serve` can't send to.

use std::fs;

use aiden_server::serve_lifetime::atomic_json;
use serde_json::{Value, json};

use crate::e2e::{FakeOpenAiServer, pair_phone, remote_https_post_with_headers};
use crate::support::{Sandbox, parse_cli_json};

const WHY: &str = "odd-gateway doesn't work in this version of Aiden yet. Choose another provider.";

/// `models.json` can name a protocol that this app doesn't speak.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_is_told_that_the_provider_of_its_chat_does_not_work_here() {
    let model = FakeOpenAiServer::start("Through a gateway.").await;
    let mut sandbox = Sandbox::new("aiden-serve-unsupported-");
    sandbox.stop_server_on_drop();
    let save = |providers: Value| {
        atomic_json(&sandbox.agent_dir.join("models.json"), &json!({ "providers": providers })).unwrap();
    };
    let gateway = json!({
        "api": "openai-completions", "baseUrl": format!("http://127.0.0.1:{}/v1", model.port), "apiKey": "gateway-key",
        "models": [{ "id": "house-model" }]
    });
    save(json!({ "odd-gateway": gateway }));
    let _server =
        sandbox.start_foreground(&["serve", "--no-pair", "--no-bonjour"], None, "Aiden Remote listening").await;
    let project = sandbox.root_path.join("project");
    fs::create_dir_all(&project).unwrap();
    let workspace = parse_cli_json(&sandbox.run_cli(&["workspace", "add", project.to_str().unwrap()], None));
    let status = parse_cli_json(&sandbox.run_cli(&["remote", "status"], None));
    let port = u16::try_from(status["lanPort"].as_u64().unwrap()).unwrap();
    let phone = pair_phone(&sandbox, port).await;
    let post = async |path: &str, key: &str, body: Value| {
        let headers = [("Idempotency-Key", key)];
        let path = format!("/api/aiden/v1{path}");
        let body = body.to_string();
        let (status, answer) =
            remote_https_post_with_headers(&sandbox.agent_dir, port, &path, Some(&phone), &headers, &body).await;
        (status, serde_json::from_str::<Value>(&answer).unwrap())
    };
    let new_chat = json!({ "workspaceId": workspace["id"], "providerId": "odd-gateway", "modelId": "house-model" });
    let (status, chat) = post("/chats", "unsupported-chat-0001", new_chat).await;
    assert_eq!(status, 201, "{chat}");
    let turns = format!("/chats/{}/turns", chat["id"].as_str().unwrap());

    let mut odd = gateway.clone();
    odd["api"] = json!("some-other-protocol");
    save(json!({ "odd-gateway": odd }));
    let (status, refused) = post(&turns, "unsupported-turn-0001", json!({ "text": "Hello" })).await;
    assert_eq!(status, 400, "{refused}");
    assert!(refused.to_string().contains(WHY), "{refused}");

    // Beside a model that works it is the chat's model that doesn't. One that nobody knows is only missing.
    let mut mixed = gateway.clone();
    mixed["models"] = json!([{ "id": "another-model" }, { "id": "house-model", "api": "some-other-protocol" }]);
    save(json!({ "odd-gateway": mixed }));
    let unknown = json!({ "text": "Hello", "providerId": "odd-gateway", "modelId": "no-such-model" });
    for (key, body, why) in [
        (
            "unsupported-turn-0002",
            json!({ "text": "Hello" }),
            "from odd-gateway doesn't work in this version of Aiden yet.",
        ),
        ("unsupported-turn-0003", unknown, "Choose a configured Aiden provider and model"),
    ] {
        let (status, refused) = post(&turns, key, body).await;
        assert_eq!(status, 400, "{refused}");
        assert!(refused.to_string().contains(why), "{refused}");
    }

    save(json!({ "odd-gateway": gateway }));
    let (status, started) = post(&turns, "unsupported-turn-0004", json!({ "text": "Hello" })).await;
    assert_eq!(status, 202, "{started}");
}
