//! A paired phone works in a project's files and Git through the real serve host
//! (`packages/cli/src/remote.ts:742-790`, `remote-worktrees.ts`): every route over loopback TLS.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use aiden_core::EnvSnapshot;
use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_fake_provider::{E2E_MODEL_ID, LM_STUDIO_PROVIDER_ID};
use aiden_json::{Value, json};
use aiden_remote_host::state::DeviceType;
use aiden_remote_proto::Capability;

use crate::client::Client;
use crate::support::{ServeFixture, TestServeHost, WORKSPACE_ID, issue_input, start_host};

#[path = "workspace_services/files.rs"]
mod files;

#[path = "workspace_services/git.rs"]
mod git;

#[path = "workspace_services/managed_worktrees.rs"]
mod managed_worktrees;

#[path = "workspace_services/changes.rs"]
mod changes;

#[path = "workspace_services/chats.rs"]
mod chats;

#[path = "workspace_services/speech.rs"]
mod speech;

/// Runs Git the way a person in a terminal would, without this Mac's own settings.
fn git(folder: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(folder)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_locked()
        .and_then(std::process::Child::wait_with_output)
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn text<'a>(value: &'a Value, path: &[&str]) -> &'a str {
    let found = path.iter().try_fold(value, |value, key| value.get(key));
    found.and_then(Value::as_str).unwrap_or_else(|| panic!("no {path:?} in {}", aiden_json::to_string(value)))
}

/// A project with one commit, and the local bare repository it pushes to.
struct Project {
    serve: ServeFixture,
    origin: PathBuf,
}

impl Project {
    fn new() -> Self {
        Self::answered_by(None)
    }

    /// A project whose chats are answered by the model provider at `provider`.
    fn answered_by(provider: Option<&str>) -> Self {
        let serve = ServeFixture::new(provider);
        let (folder, origin) = (serve.workspace.clone(), serve.root.path().join("origin.git"));
        git(serve.root.path(), &["init", "--bare", "--initial-branch=main", "origin.git"]);
        git(&folder, &["init", "--initial-branch=main"]);
        git(&folder, &["config", "user.name", "Test"]);
        git(&folder, &["config", "user.email", "test@example.invalid"]);
        git(&folder, &["remote", "add", "origin", &origin.to_string_lossy()]);
        std::fs::write(folder.join("notes.md"), "first\n").unwrap();
        git(&folder, &["add", "."]);
        git(&folder, &["commit", "-m", "First"]);
        git(&folder, &["push", "-u", "origin", "main"]);
        Self { serve, origin }
    }

    fn folder(&self) -> &Path {
        &self.serve.workspace
    }

    async fn start(&self) -> Serving {
        let (host, client) = start_host(&self.serve, false, EnvSnapshot::default()).await;
        Serving { host, client: client.unwrap() }
    }
}

struct Serving {
    host: TestServeHost,
    client: Client,
}

impl Serving {
    /// Pairs a phone; `None` gives it what every phone gets.
    async fn pair(&self, name: &str, capabilities: Option<Vec<Capability>>) -> Phone {
        let mut input = issue_input(name, DeviceType::Iphone, "test");
        input.capabilities = capabilities;
        let issued = self.host.registry().issue_device(input).await.unwrap();
        Phone { credential: issued.credential, device_id: issued.device.id }
    }

    async fn send(
        &self,
        phone: &Phone,
        method: &str,
        path: &str,
        extra: &[(&str, &str)],
        body: Option<&Value>,
    ) -> (u16, Value) {
        let auth = format!("Bearer {}", phone.credential);
        let mut headers = vec![("authorization", auth.as_str()), ("aiden-protocol-version", "1")];
        headers.extend_from_slice(extra);
        let body = body.map(aiden_json::to_string);
        if body.is_some() {
            headers.push(("content-type", "application/json"));
        }
        let path = format!("/api/aiden/v1{path}");
        let answer = self.client.send(method, &path, &headers, body.as_deref().map(str::as_bytes)).await;
        let value = if answer.decoded().is_empty() { Value::Null } else { answer.json() };
        (answer.status, value)
    }

    async fn get(&self, phone: &Phone, path: &str) -> Value {
        let (status, value) = self.send(phone, "GET", path, &[], None).await;
        assert_eq!(status, 200, "{path}: {}", aiden_json::to_string(&value));
        value
    }

    /// A read that takes a body (`diff`, `compare`).
    async fn read(&self, phone: &Phone, path: &str, body: &Value) -> Value {
        let (status, value) = self.send(phone, "POST", path, &[], Some(body)).await;
        assert_eq!(status, 200, "{path}: {}", aiden_json::to_string(&value));
        value
    }

    /// A new chat in workspace `id` that is answering `prompt`; its run's stream.
    async fn answering(&self, phone: &Phone, id: &str, key: &str, prompt: &str) -> String {
        let chat = json!({ "workspaceId": id, "providerId": LM_STUDIO_PROVIDER_ID, "modelId": E2E_MODEL_ID });
        let (status, chat) = self.change(phone, "/chats", &format!("chat-{key}"), &chat).await;
        assert_eq!(status, 201, "{}", aiden_json::to_string(&chat));
        let turns = format!("/chats/{}/turns", text(&chat, &["id"]));
        let (status, turn) = self.change(phone, &turns, &format!("turn-{key}"), &json!({ "text": prompt })).await;
        assert_eq!(status, 202, "{}", aiden_json::to_string(&turn));
        text(&turn, &["streamId"]).to_owned()
    }

    /// A scheduled task that sends `prompt` in workspace `id`; its id.
    async fn add_task(&self, phone: &Phone, id: &str, prompt: &str) -> String {
        let task = json!({
            "name": "Summary", "schedule": "0 8 1 1 *", "timezone": "UTC", "mode": "llm", "permission": "read-only",
            "prompt": prompt, "workspaceId": id, "providerId": LM_STUDIO_PROVIDER_ID, "modelId": E2E_MODEL_ID,
            "confirmedForeground": true,
        });
        let (status, task) = self.change(phone, "/scheduled-tasks", "task-000000000000001", &task).await;
        assert_eq!(status, 201, "{}", aiden_json::to_string(&task));
        text(&task, &["id"]).to_owned()
    }

    /// Runs the phone's one scheduled task `id` now.
    async fn run_task(&self, phone: &Phone, id: &str, key: &str) -> (u16, Value) {
        let listed = self.get(phone, "/scheduled-tasks").await;
        let revision = text(&listed.get("tasks").and_then(Value::as_array).unwrap()[0], &["revision"]).to_owned();
        let headers = [("if-match", revision.as_str()), ("idempotency-key", key)];
        self.send(phone, "POST", &format!("/scheduled-tasks/{id}/run"), &headers, Some(&confirmed(&[]))).await
    }

    /// `aiden workspace …`, over the running server's control socket.
    async fn workspace(&self, project: &Project, args: &[&str]) -> Result<serde_json::Value, String> {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let env = EnvSnapshot::default().with("HOME", project.serve.home.to_string_lossy().as_ref());
        aiden_server::serve_startup::workspace_admin_command(&project.serve.agent_dir, &args, &env).await
    }

    /// The workspace `id` as `GET /workspaces` lists it.
    async fn listed(&self, phone: &Phone, id: &str) -> Option<Value> {
        let listed = self.get(phone, "/workspaces").await;
        let rows = listed.get("workspaces").and_then(Value::as_array).unwrap();
        rows.iter().find(|row| text(row, &["id"]) == id).cloned()
    }

    async fn change(&self, phone: &Phone, path: &str, key: &str, body: &Value) -> (u16, Value) {
        self.send(phone, "POST", path, &[("idempotency-key", key)], Some(body)).await
    }
}

struct Phone {
    credential: String,
    device_id: String,
}

fn refused(answer: (u16, Value), status: u16, code: &str) {
    assert_eq!((answer.0, text(&answer.1, &["error", "code"])), (status, code), "{}", aiden_json::to_string(&answer.1));
}

/// `/workspaces/{id}/…` of the fixture's project.
fn route(rest: &str) -> String {
    format!("/workspaces/{WORKSPACE_ID}/{rest}")
}

/// A confirmed change (`confirmedForeground`).
fn confirmed(fields: &[(&str, &str)]) -> Value {
    let mut body = json!({ "confirmedForeground": true });
    for (key, value) in fields {
        body.as_object_mut().unwrap().insert(*key, (*value).into());
    }
    body
}
