//! The stores both apps write, over a profile the Electron app's own stores wrote
//! (`rust/tools/ts-fixtures/storage/shared-profile.mjs`), and the other way round.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::collections::HashSet;
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use aiden_agent_runtime::effects::{
    EffectOwner, EffectState, EffectStore, Lane, OperationState, PrepareEffect, Replay, StartOperation, terminal_digest,
};
use aiden_chats::chat_artifacts::{ChatImageArtifact, ChatImageAttachment};
use aiden_chats::display_image_store::{DisplayImageArtifactStore, DisplayImageAvailability, DisplayImageStoreOptions};
use aiden_chats::generative_ui_store::{
    ChatHtmlArtifact, GenerativeUiArtifactStore, GenerativeUiArtifactStoreOptions, StageHtmlInput, StoreAvailability,
};
use aiden_chats::image_sha256;
use aiden_core::{Clock, FakeClock, RandomIds};
use aiden_json::Value;
use aiden_schedule::store::ScheduleStore;
use aiden_schedule::types::{ScheduledRun, ScheduledTaskInput};
use aiden_testkit::{assert_json_eq, repo_file, repo_root};
use aiden_tools::tool_output_store::{TOOL_OUTPUT_FILE, ToolOutputStore};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::json;
use tempfile::TempDir;

const TOOL: &str = "bash";

struct Fixture {
    document: Value,
    now: i64,
    chat: String,
    scope: String,
}

impl Fixture {
    fn load() -> Self {
        let document = aiden_json::parse(&repo_file("rust/parity/fixtures/storage/shared-profile.json")).unwrap();
        let text = |key: &str| document.get(key).and_then(Value::as_str).unwrap().to_owned();
        let now = document.get("now").and_then(Value::as_i64).unwrap();
        Self { now, chat: text("chatId"), scope: text("scope"), document }
    }

    /// The Electron-written profile, with the private modes the app gives its files.
    fn restore(&self) -> TempDir {
        let profile = private_folder();
        for file in self.document.get("files").and_then(Value::as_array).unwrap() {
            let field = |key: &str| file.get(key).and_then(Value::as_str);
            let path = profile.path().join(field("path").unwrap());
            let folder = path.parent().unwrap();
            fs::create_dir_all(folder).unwrap();
            fs::set_permissions(folder, Permissions::from_mode(0o700)).unwrap();
            let bytes = field("text")
                .map(|text| text.as_bytes().to_vec())
                .unwrap_or_else(|| BASE64.decode(field("base64").unwrap()).unwrap());
            fs::write(&path, bytes).unwrap();
            fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
        }
        profile
    }

    fn open(&self, root: &Path) -> Stores {
        let clock: Arc<dyn Clock> = Arc::new(FakeClock::new(self.now));
        let now = self.now;
        let resolver = || {
            let root = root.to_path_buf();
            Arc::new(move || root.clone())
        };
        let stores = Stores {
            schedules: ScheduleStore::open_with_now(root, Arc::new(move || now)),
            outputs: ToolOutputStore::new(resolver(), Arc::new(move || now), None, Arc::new(RandomIds)),
            visuals: GenerativeUiArtifactStore::new(GenerativeUiArtifactStoreOptions {
                root: resolver(),
                clock: Arc::clone(&clock),
            }),
            images: DisplayImageArtifactStore::new(DisplayImageStoreOptions {
                now: Arc::new(move || now as f64),
                clock: Arc::clone(&clock),
                ..DisplayImageStoreOptions::at(root)
            }),
            effects: EffectStore::open(root, clock),
        };
        stores.visuals.initialize().unwrap();
        stores.images.initialize().unwrap();
        stores.effects.initialize().unwrap();
        stores
    }

    fn media_id(&self, id: &str) -> String {
        image_sha256(format!("{}:{id}", self.chat).as_bytes())
    }

    /// The summary `shared-profile.mjs` makes with the Electron stores, made with ours.
    async fn summarize(&self, root: &Path) -> Value {
        let stores = self.open(root);
        let mut tasks = stores.schedules.list().await;
        tasks.sort_by(|a, b| a.name.cmp(&b.name));
        let mut runs = serde_json::Map::new();
        for task in &tasks {
            let stored = stores.schedules.stored_runs(&task.id, 50).await;
            let records = stored.into_iter().map(|run| plain(&Value::Object(run.record))).collect();
            runs.insert(task.name.clone(), records);
        }
        let tasks: Vec<_> = tasks
            .iter()
            .map(|task| {
                json!({
                    "name": task.name, "mode": task.mode, "cron": task.cron, "timezone": task.timezone,
                    "workspaceId": task.workspace_id, "prompt": task.prompt, "permission": task.permission,
                })
            })
            .collect();
        let tools = HashSet::from([TOOL.to_owned()]);
        let read = |handle: &str| stores.outputs.read(&self.chat, &self.scope, &tools, handle, 0, 8_000).unwrap();
        let listed = aiden_json::parse(&fs::read_to_string(root.join(TOOL_OUTPUT_FILE)).unwrap()).unwrap();
        let handles = listed.as_array().unwrap().iter().map(|row| row.get("handle").and_then(Value::as_str).unwrap());
        let outputs: Vec<_> = handles.map(read).collect();
        let visuals: Vec<_> = stores
            .visuals
            .pending()
            .unwrap()
            .into_iter()
            .map(|visual| json!({ "title": visual.artifact.title, "html": visual.html }))
            .collect();
        let images: Vec<_> = stores
            .images
            .pending()
            .unwrap()
            .into_iter()
            .map(|image| {
                let attachment = image.artifact.attachment;
                json!({
                    "generationId": image.generation_id, "pixels": image.pixels,
                    "name": attachment.name, "data": attachment.data,
                })
            })
            .collect();
        let mut operations = stores.effects.operations_by_chat(&self.chat).unwrap();
        operations.sort_by(|a, b| a.operation_id.cmp(&b.operation_id));
        let mut effects = stores.effects.effects_by_chat(&self.chat).unwrap();
        effects.sort_by(|a, b| a.effect_id.cmp(&b.effect_id));
        let mut unrecorded: Vec<_> =
            stores.effects.effects_needing_recovery(&self.chat).unwrap().into_iter().map(|e| e.effect_id).collect();
        unrecorded.sort();
        let summary = json!({
            "available": {
                "visuals": matches!(stores.visuals.availability().unwrap(), StoreAvailability::Available),
                "images": matches!(stores.images.availability().unwrap(), DisplayImageAvailability::Available),
            },
            "tasks": tasks,
            "runs": runs,
            "toolOutputs": outputs,
            "visuals": {
                "kept": stores.visuals.html_for(&self.chat, &self.media_id("visual-kept")).unwrap(),
                "pending": visuals,
            },
            "images": images,
            "operations": operations,
            "effects": effects,
            "needsRecoveryNote": unrecorded,
        });
        aiden_json::parse(&summary.to_string()).unwrap()
    }
}

struct Stores {
    schedules: ScheduleStore,
    outputs: ToolOutputStore,
    visuals: GenerativeUiArtifactStore,
    images: DisplayImageArtifactStore,
    effects: EffectStore,
}

fn plain(value: &Value) -> serde_json::Value {
    serde_json::from_str(&aiden_json::to_string(value)).unwrap()
}

fn private_folder() -> TempDir {
    let folder = TempDir::new().unwrap();
    fs::set_permissions(folder.path(), Permissions::from_mode(0o700)).unwrap();
    folder
}

fn files_under(root: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(root).unwrap().map(|entry| entry.unwrap().path());
    entries.flat_map(|path| if path.is_dir() { files_under(&path) } else { vec![path] }).collect()
}

/// The same content `writeProfile` in `shared-profile.mjs` stores, written by our stores.
async fn write_profile(fixture: &Fixture, root: &Path) {
    let stores = fixture.open(root);
    let (now, chat) = (fixture.now, fixture.chat.as_str());
    let task: ScheduledTaskInput = serde_json::from_value(json!({
        "name": "Morning summary", "mode": "llm", "cron": "0 9 * * *", "timezone": "UTC",
        "workspaceId": "workspace-1", "prompt": "Summarize é 🌍 news", "permission": "read-only", "enabled": true,
    }))
    .unwrap();
    let task = stores.schedules.save(&task).await.unwrap();
    let run: ScheduledRun = serde_json::from_value(json!({
        "id": "run-ok", "taskId": task.id, "startedAt": now - 60_000, "finishedAt": now - 30_000,
        "result": "success", "output": "Two items", "chatId": chat,
    }))
    .unwrap();
    stores.schedules.record_run(run).await.unwrap();

    stores.outputs.put(chat, &fixture.scope, TOOL, "line one\nline é 🌍\n", &|| true).unwrap();

    for (id, title, html) in [
        ("visual-kept", "Kept chart", "<!doctype html><title>Kept</title><p>Chart é</p>"),
        ("visual-staged", "Staged chart", "<!doctype html><title>Staged</title><p>Draft</p>"),
    ] {
        let artifact = ChatHtmlArtifact {
            id: id.to_owned(),
            title: title.to_owned(),
            mime_type: "text/html".to_owned(),
            size: html.len() as u64,
            media_id: fixture.media_id(id),
        };
        let input = StageHtmlInput { chat_id: chat, generation_id: "generation-1", model: None, artifact, html };
        stores.visuals.stage(input).unwrap();
    }
    stores.visuals.commit(chat, &[&fixture.media_id("visual-kept")]).unwrap();

    let shown = fixture.document.get("expected").and_then(|e| e.get("images")).and_then(Value::as_array).unwrap();
    let shown = shown.first().unwrap();
    let data = shown.get("data").and_then(Value::as_str).unwrap().to_owned();
    let attachment = ChatImageAttachment {
        id: "image-1".to_owned(),
        name: "dot.png".to_owned(),
        mime_type: "image/png".to_owned(),
        size: BASE64.decode(&data).unwrap().len() as u64,
        data,
    };
    stores.images.stage(chat, "generation-2", None, &ChatImageArtifact { attachment }, 1).unwrap();

    let operation = |id: &str| StartOperation {
        operation_id: id.to_owned(),
        run_id: format!("run-{id}"),
        session_id: format!("session-{chat}"),
        chat_id: chat.to_owned(),
        lane: Lane::Foreground,
        contribution_revision: 3,
    };
    let prepare = |operation: &StartOperation, id: &str, tool: &str, replay: Replay, arguments: serde_json::Value| {
        let input = PrepareEffect {
            operation: operation.clone(),
            effect_id: id.to_owned(),
            turn_id: format!("turn-{id}"),
            tool_call_id: format!("call-{id}"),
            tool_name: tool.to_owned(),
            replay,
            arguments: aiden_json::parse(&arguments.to_string()).unwrap(),
        };
        EffectOwner::from(&stores.effects.prepare_effect(&input).unwrap())
    };
    let done = operation("done");
    stores.effects.start_operation(&done).unwrap();
    let write = prepare(&done, "effect-done", "write_file", Replay::Never, json!({"path": "/w/a.txt", "content": "é"}));
    stores.effects.mark_dispatch_started(&write).unwrap();
    stores.effects.finish_effect(&write, EffectState::Completed, &terminal_digest("done")).unwrap();
    stores.effects.finish_operation("done", OperationState::Completed).unwrap();
    let cut_off = operation("cut-off");
    stores.effects.start_operation(&cut_off).unwrap();
    let running = prepare(&cut_off, "effect-running", TOOL, Replay::Never, json!({"command": "make release"}));
    stores.effects.mark_dispatch_started(&running).unwrap();
    prepare(&cut_off, "effect-waiting", "read", Replay::Safe, json!({"path": "/w/a.txt"}));
}

#[tokio::test]
async fn a_profile_electron_wrote_reads_the_same_here() {
    let fixture = Fixture::load();
    let profile = fixture.restore();
    let actual = fixture.summarize(profile.path()).await;
    assert_json_eq(&actual, fixture.document.get("expected").unwrap());
}

#[tokio::test]
async fn deleting_a_chat_leaves_nothing_of_what_electron_stored_for_it() {
    let fixture = Fixture::load();
    let profile = fixture.restore();
    let private = ["line é", "Chart é", "Draft", "call-effect-running", "/w/a.txt"];
    let holding = |needle: &str| {
        let holds = |path: &PathBuf| fs::read(path).unwrap().windows(needle.len()).any(|w| w == needle.as_bytes());
        files_under(profile.path()).into_iter().filter(holds).collect::<Vec<_>>()
    };
    for needle in private {
        assert!(!holding(needle).is_empty(), "the profile holds {needle:?} to begin with");
    }

    let stores = fixture.open(profile.path());
    stores.effects.delete_chat(&fixture.chat).unwrap();
    stores.outputs.delete_by_chat(&fixture.chat).unwrap();
    stores.visuals.delete_chat(&fixture.chat).unwrap();
    stores.images.delete_chat(&fixture.chat).unwrap();
    drop(stores);

    for needle in private {
        assert_eq!(holding(needle), Vec::<PathBuf>::new(), "{needle:?} is still on disk");
    }
    let payloads: Vec<_> =
        files_under(profile.path()).into_iter().filter(|path| path.to_string_lossy().contains("-blobs/")).collect();
    assert_eq!(payloads, Vec::<PathBuf>::new());
}

/// Needs Node and the TS stores: `AIDEN_TS_ROOT=<checkout with them> cargo test … -- --ignored`.
#[tokio::test]
#[ignore = "runs Node over the Electron stores"]
async fn electron_reads_a_profile_rust_wrote() {
    let fixture = Fixture::load();
    let profile = private_folder();
    write_profile(&fixture, profile.path()).await;

    // Both apps settle the interrupted turn when they open the journal, so each reads its own copy.
    let ours = private_folder();
    for path in files_under(profile.path()) {
        let copy = ours.path().join(path.strip_prefix(profile.path()).unwrap());
        fs::create_dir_all(copy.parent().unwrap()).unwrap();
        fs::set_permissions(copy.parent().unwrap(), Permissions::from_mode(0o700)).unwrap();
        fs::copy(&path, &copy).unwrap();
    }
    let output = Command::new("node")
        .current_dir(repo_root())
        .args(["--import", "tsx", "rust/tools/ts-fixtures/storage/shared-profile.mjs", "read"])
        .arg(profile.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let theirs = aiden_json::parse(String::from_utf8(output.stdout).unwrap().trim()).unwrap();

    assert_json_eq(&theirs, &fixture.summarize(ours.path()).await);
    let interrupted = theirs.get("needsRecoveryNote").and_then(Value::as_array).unwrap();
    assert_eq!(interrupted.iter().filter_map(Value::as_str).collect::<Vec<_>>(), ["effect-done", "effect-running"]);
}
