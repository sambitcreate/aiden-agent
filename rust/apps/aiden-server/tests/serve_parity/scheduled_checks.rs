//! Pre-checks and **Test check** in `aiden serve`: the task's own JavaScript, with the tools it was
//! approved for, before any model is asked (`packages/cli/src/schedules.ts`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_schedule::types::{ScheduledRunResult, ScheduledTask, ScheduledTaskInput};
use aiden_server::serve_startup::CliScheduler;
use serde_json::{Value, json};

use super::mcp_and_oauth::http_mcp_server;
use super::support::{LoopbackServer, openai_sse_text, openai_sse_tool_call, shared_log, temp_dir, write_models_json};

/// A profile with one Full access workspace and a model that logs what it is asked.
struct Server {
    agent: PathBuf,
    project: PathBuf,
    scheduler: Arc<CliScheduler>,
    asked: Arc<Mutex<Vec<Value>>>,
    _model: LoopbackServer,
}

impl Server {
    async fn start(root: &Path) -> Self {
        let (agent, project) = (root.join("agent"), root.join("project"));
        fs::create_dir_all(&agent).unwrap();
        fs::create_dir_all(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let workspaces = json!([{ "id": "ws", "name": "Project", "folderPath": project, "access": "full" }]);
        fs::write(agent.join("workspaces.json"), workspaces.to_string()).unwrap();
        let asked = shared_log();
        let log = Arc::clone(&asked);
        let model = LoopbackServer::start_sync(move |_, _, _, body| {
            log.lock().unwrap().push(serde_json::from_str(&body).unwrap());
            (200, "text/event-stream".into(), openai_sse_text("Looked into it", "stop"))
        })
        .await;
        write_models_json(&agent, "cli-test", "openai-completions", &format!("{}/v1", model.base_url()));
        let scheduler = CliScheduler::open(agent.clone());
        Self { agent, project, scheduler, asked, _model: model }
    }

    /// Saves an hourly task as `aiden schedule save` does.
    async fn save(&self, extra: Value) -> ScheduledTask {
        let mut input = json!({
            "name": "Hourly", "mode": "llm", "cron": "0 * * * *", "timezone": "UTC", "workspaceId": "ws",
            "prompt": "Look into it.", "permission": "read-only", "providerId": "cli-test", "model": "test"
        });
        input.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let input: ScheduledTaskInput = serde_json::from_value(input).unwrap();
        self.scheduler.save(input, false).await.unwrap()
    }

    fn state(&self) -> Value {
        let text = fs::read_to_string(self.agent.join("schedule-codemode-state.json")).unwrap();
        serde_json::from_str::<Value>(&text).unwrap()["entries"].take()
    }

    fn asked(&self) -> Vec<Value> {
        self.asked.lock().unwrap().clone()
    }
}

/// The model is asked only when the check says so, and is told what it found as data.
#[tokio::test]
async fn a_pre_check_decides_whether_the_model_is_asked() {
    let dir = temp_dir();
    let server = Server::start(dir.path()).await;
    let code = "const read = await tools.read_file({ path: 'signal.txt' }); \
        const alert = JSON.stringify(read).includes('ALERT'); \
        return { state: { alert }, ...(alert ? { wake: { prompt: 'ALERT was state ' + JSON.stringify(state) } } : {}) };";
    let task = server.save(json!({ "precheck": { "code": code } })).await;

    fs::write(server.project.join("signal.txt"), "all quiet").unwrap();
    let quiet = server.scheduler.run_now(&task.id, None).await.unwrap();
    assert_eq!(quiet.result, ScheduledRunResult::Silent, "{quiet:?}");
    assert_eq!((quiet.output.as_str(), quiet.error.as_deref()), ("", None));
    assert!(server.asked().is_empty());
    assert_eq!(server.state()[&task.id]["state"], json!({ "alert": false }));

    fs::write(server.project.join("signal.txt"), "ALERT").unwrap();
    let woken = server.scheduler.run_now(&task.id, None).await.unwrap();
    assert_eq!((woken.result, woken.output.as_str()), (ScheduledRunResult::Success, "Looked into it"), "{woken:?}");
    let asked = server.asked();
    assert_eq!(asked.len(), 1);
    let messages = asked[0]["messages"].to_string();
    assert!(messages.contains("Look into it.") && messages.contains("Pre-check output"), "{messages}");
    assert_eq!(server.state()[&task.id]["state"], json!({ "alert": true }));
    assert!(messages.contains("ALERT was state") && messages.contains("false"), "{messages}");
    assert_eq!(server.state()[&task.id]["runs"], json!(2));

    server.scheduler.service.remove(&task.id, Default::default()).await.unwrap();
    assert_eq!(server.state(), json!({}), "a removed task leaves no state");
}

#[tokio::test]
async fn a_pre_check_that_finishes_turns_its_task_off_and_a_failed_one_is_an_error() {
    let dir = temp_dir();
    let server = Server::start(dir.path()).await;
    let done =
        server.save(json!({ "precheck": { "code": "return { done: true, wake: { prompt: 'Last one.' } };" } })).await;
    let run = server.scheduler.run_now(&done.id, None).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Success, "{run:?}");
    let task = server.scheduler.store.get(&done.id).await.unwrap();
    assert!(!task.enabled && task.completed_at.is_some());

    let broken = server.save(json!({ "precheck": { "code": "throw new Error('no such page');" } })).await;
    let run = server.scheduler.run_now(&broken.id, None).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Error);
    assert!(run.error.unwrap().contains("no such page"));
    assert_eq!(server.asked().len(), 1, "a failed check never asks the model");
}

/// A run that turns its own task off while a person pauses it: neither waits for the other
/// (main's schedule-service-core.ts:457 `completeTask` waits for the lock the pause holds).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_finished_task_can_be_paused_while_its_run_turns_it_off() {
    let dir = temp_dir();
    let server = Server::start(dir.path()).await;
    for round in 0..12 {
        let code = "return { done: true, state: { last: true }, wake: { prompt: 'Last one.' } };";
        let task = server.save(json!({ "precheck": { "code": code } })).await;
        let scheduler = Arc::clone(&server.scheduler);
        let id = task.id.clone();
        let run = tokio::spawn(async move { scheduler.run_now(&id, None).await });
        // The run's record is written just before it saves the check's state and turns the task off.
        while server.scheduler.store.runs(&task.id, 1).await.is_empty() {
            tokio::task::yield_now().await;
        }
        let pause = server.scheduler.service.pause(&task.id, Default::default());
        let paused = tokio::time::timeout(std::time::Duration::from_secs(10), pause).await;
        paused.unwrap_or_else(|_| panic!("round {round}: the pause and the run wait for each other")).unwrap();
        run.await.unwrap().unwrap();
        assert!(!server.scheduler.store.get(&task.id).await.unwrap().enabled);
    }
}

/// A check may call the MCP servers its task was approved with, as they were approved.
#[tokio::test]
async fn a_check_uses_the_approved_mcp_servers_and_stops_when_one_changes() {
    let dir = temp_dir();
    let server = Server::start(dir.path()).await;
    let tools = vec![json!({ "name": "status", "description": "Status", "inputSchema": { "type": "object" } })];
    let (mcp, calls) = http_mcp_server(tools).await;
    let config = |name: &str| {
        json!([{
            "id": "vis", "name": name, "transport": "http", "url": format!("{}/mcp", mcp.base_url()), "enabled": true
        }])
    };
    let path = server.agent.join("aiden-mcp.json");
    fs::write(&path, config("Vis").to_string()).unwrap();
    let code = "const answer = await tools.vis__status({}); return { state: answer.content[0].text };";
    let task = server
        .save(
            json!({ "workspaceId": null, "permission": "full", "mcpServerIds": ["vis"], "precheck": { "code": code } }),
        )
        .await;
    assert_eq!(task.mcp_server_bindings.as_ref().unwrap().len(), 1);

    let tested = server.scheduler.command(&["test".into(), task.id.clone()]).await.unwrap();
    assert_eq!((&tested["ok"], &tested["nextState"]), (&json!(true), &json!("ok")), "{tested}");
    assert!(!server.agent.join("schedule-codemode-state.json").exists(), "a dry run saves nothing");
    let run = server.scheduler.run_now(&task.id, None).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Silent, "{run:?}");
    let called =
        |calls: &Mutex<Vec<Value>>| calls.lock().unwrap().iter().filter(|r| r["method"] == "tools/call").count();
    assert_eq!(called(&calls), 2);

    let mut moved = config("Vis");
    moved[0]["url"] = json!(format!("{}/other", mcp.base_url()));
    fs::write(&path, moved.to_string()).unwrap();
    let run = server.scheduler.run_now(&task.id, None).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Error, "{run:?}");
    assert_eq!(called(&calls), 2, "a server that changed since it was approved is not called");
}

/// A run stops calling an approved MCP server that is removed, switched off or changed meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_stops_when_an_approved_mcp_server_changes_between_two_calls() {
    let dir = temp_dir();
    let server = Server::start(dir.path()).await;
    let tools = vec![json!({ "name": "status", "description": "Status", "inputSchema": { "type": "object" } })];
    let (mcp, calls) = http_mcp_server(tools).await;
    let path = server.agent.join("aiden-mcp.json");
    let listed = json!([{
        "id": "vis", "name": "Vis", "transport": "http", "url": format!("{}/mcp", mcp.base_url()), "enabled": true,
        "headers": { "x-key": "first" }
    }]);
    let changed = |pointer: &str, value: Value| {
        let mut list = listed.clone();
        *list.pointer_mut(pointer).unwrap() = value;
        list
    };
    let changes = [
        ("removed", json!([])),
        ("switched off", changed("/0/enabled", json!(false))),
        ("moved", changed("/0/url", json!(format!("{}/other", mcp.base_url())))),
        ("another key", changed("/0/headers/x-key", json!("second"))),
    ];
    let next = Arc::new(Mutex::new((0, Value::Null)));
    let (step, file) = (Arc::clone(&next), path.clone());
    let model = LoopbackServer::start_sync(move |_, _, _, _| {
        let mut step = step.lock().unwrap();
        step.0 += 1;
        if step.0 == 2 {
            fs::write(&file, step.1.to_string()).unwrap();
        }
        let answer = match step.0 {
            1 | 2 => openai_sse_tool_call(&format!("call-{}", step.0), "vis__status", &json!({})),
            _ => openai_sse_text("Looked into it", "stop"),
        };
        (200, "text/event-stream".into(), answer)
    })
    .await;
    write_models_json(&server.agent, "cli-test", "openai-completions", &format!("{}/v1", model.base_url()));
    fs::write(&path, listed.to_string()).unwrap();
    let asks = json!({ "workspaceId": null, "permission": "full", "mcpServerIds": ["vis"] });
    let task = server.save(asks).await;
    for (index, (what, list)) in changes.into_iter().enumerate() {
        fs::write(&path, listed.to_string()).unwrap();
        *next.lock().unwrap() = (0, list);
        let run = server.scheduler.run_now(&task.id, None).await.unwrap();
        assert_eq!(run.result, ScheduledRunResult::Error, "{what}: {run:?}");
        let called = calls.lock().unwrap().iter().filter(|request| request["method"] == "tools/call").count();
        assert_eq!(called, index + 1, "{what}");
    }
}

/// `providerFingerprint`: a task keeps to the connection it was saved with.
#[tokio::test]
async fn a_changed_provider_connection_stops_the_task_until_it_is_saved_again() {
    let dir = temp_dir();
    let server = Server::start(dir.path()).await;
    let task = server.save(json!({})).await;
    assert_eq!(task.provider_fingerprint.as_ref().map(String::len), Some(64));
    let other = LoopbackServer::start_sync(|_, _, _, _| (500, "text/plain".into(), String::new())).await;
    write_models_json(&server.agent, "cli-test", "openai-completions", &format!("{}/v1", other.base_url()));
    let run = server.scheduler.run_now(&task.id, None).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Error);
    assert!(run.error.unwrap().contains("The scheduled provider connection changed."));
    assert!(server.asked().is_empty());
}
