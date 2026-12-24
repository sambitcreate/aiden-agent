//! The shipped `aiden serve` binary runs a JavaScript watch on its own timer.

use std::fs;
use std::time::Duration;

use aiden_server::serve_lifetime::atomic_json;
use serde_json::{Value, json};
use tokio::time::{Instant, sleep};

use crate::e2e::FakeOpenAiServer;
use crate::support::{Sandbox, parse_cli_json};

/// The watch is checked without a model until its file changes, then wakes the task once, and its
/// `done` turns it off. A task only the desktop app can start is listed as off and left as it was.
#[tokio::test(flavor = "multi_thread")]
async fn the_server_checks_a_javascript_watch_and_wakes_its_task() {
    let provider = FakeOpenAiServer::start("The build is broken.").await;
    let mut sandbox = Sandbox::new("aiden-e2e-watch-");
    sandbox.stop_server_on_drop();
    let models = json!({ "providers": { "custom-e2e": {
        "api": "openai-completions",
        "baseUrl": format!("http://127.0.0.1:{}/v1", provider.port),
        "apiKey": "test-e2e-key",
        "models": [{ "id": "e2e-model", "name": "E2E Model", "api": "openai-completions", "contextWindow": 32000, "maxTokens": 4096 }]
    } } });
    atomic_json(&sandbox.agent_dir.join("models.json"), &models).unwrap();
    let schedules = sandbox.agent_dir.join("schedules.json");
    let link = json!({
        "id": "link", "name": "Link", "mode": "llm", "cron": "", "timezone": "UTC", "permission": "read-only",
        "prompt": "Read it", "enabled": true, "createdAt": 1, "updatedAt": 1,
        "trigger": { "kind": "webhook", "gapMinutes": 5 }
    });
    atomic_json(&schedules, &json!({ "version": 1, "tasks": [link] })).unwrap();

    let mut server =
        sandbox.start_foreground(&["serve", "--no-pair", "--no-bonjour"], None, "Aiden Remote listening").await;
    let project = sandbox.root_path.join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("build.txt"), "BROKEN").unwrap();
    let ws = parse_cli_json(&sandbox.run_cli(&["workspace", "add", project.to_str().unwrap()], None));
    let ws_id = ws["id"].as_str().unwrap();
    parse_cli_json(&sandbox.run_cli(&["workspace", "access", ws_id, "full"], None));

    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
    let file = sandbox.root_path.join("watch.json");
    let code = "const build = JSON.stringify(await tools.read_file({ path: 'build.txt' })); \
        return build.includes('BROKEN') ? { state: { told: true }, done: true, wake: { prompt: 'build.txt says BROKEN' } } : null;";
    let watch = json!({
        "name": "Build watch", "mode": "llm", "cron": "", "timezone": "UTC", "workspaceId": ws_id,
        "permission": "read-only", "providerId": "custom-e2e", "model": "e2e-model", "prompt": "Explain the build.",
        "expiresAt": u64::try_from(now).unwrap() + 3_600_000,
        "trigger": {
            "kind": "watch", "source": { "type": "codemode", "code": code }, "everyMinutes": 1, "everySeconds": 15
        }
    });
    atomic_json(&file, &watch).unwrap();
    let saved = parse_cli_json(&sandbox.run_cli(&["schedule", "save", file.to_str().unwrap()], None));
    let id = saved["id"].as_str().unwrap().to_owned();
    assert!(provider.requests.lock().unwrap().is_empty());

    let deadline = Instant::now() + Duration::from_secs(60);
    let task = loop {
        let listed = parse_cli_json(&sandbox.run_cli(&["schedule", "list"], None));
        let task = listed.as_array().unwrap().iter().find(|task| task["id"] == id.as_str()).cloned().unwrap();
        if task["completedAt"].is_number() {
            break task;
        }
        assert!(Instant::now() < deadline, "the watch never woke its task: {task}; {}", server.stderr());
        sleep(Duration::from_millis(500)).await;
    };
    assert_eq!((&task["enabled"], &task["lastResult"]), (&json!(false), &json!("success")), "{task}");
    let runs = parse_cli_json(&sandbox.run_cli(&["schedule", "runs", &id], None));
    assert_eq!(runs.as_array().unwrap().len(), 1, "{runs}");
    assert_eq!(runs[0]["output"], json!("The build is broken."));
    {
        let asked = provider.requests.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].contains("build.txt says BROKEN") && asked[0].contains("Trigger event"), "{}", asked[0]);
    }

    let listed = parse_cli_json(&sandbox.run_cli(&["schedule", "list"], None));
    let shown = listed.as_array().unwrap().iter().find(|task| task["id"] == "link").unwrap();
    assert_eq!(shown["enabled"], json!(false), "{shown}");
    let stored: Value = serde_json::from_str(&fs::read_to_string(&schedules).unwrap()).unwrap();
    assert!(stored["tasks"].as_array().unwrap().contains(&link), "{stored}");

    server.send_sigterm();
    assert_eq!(server.wait_exit().await.code(), Some(0));
}
