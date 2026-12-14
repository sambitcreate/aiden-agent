//! port-of: main/services/form-fill/helper-client.test.ts

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value, json};
use regex::Regex;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use aiden_computer_use::form_fill::helper_client::{
    FormFillHelperClient, FormFillHelperError, FormFillHelperErrorCode, FormFillHelperPaths, FormFillScoreResult,
    HelperProcess, HelperProcessEvents, HelperSpawner, form_fill_helper_paths,
};

fn make_helper_bundle() -> (TempDir, PathBuf) {
    let root = tempfile::Builder::new().prefix("form-fill-helper-").tempdir().unwrap();
    let executable = root
        .path()
        .join("Aiden CUA-S1 Forms Helper.app")
        .join("Contents")
        .join("MacOS")
        .join("aiden-cua-s1-forms-helper");
    std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
    std::fs::write(&executable, "#!/bin/true\n").unwrap();
    (root, executable)
}

/// A scripted child: captures requests, lets the test drive responses.
struct FakeChild {
    events: Arc<dyn HelperProcessEvents>,
    requests: Arc<Mutex<Vec<Object>>>,
    buffer: Mutex<String>,
}

impl FakeChild {
    fn stdout_write(&self, chunk: &str) {
        self.events.on_stdout(chunk);
    }

    fn requests(&self) -> Vec<Object> {
        self.requests.lock().unwrap().clone()
    }
}

/// `Arc` adapter so the client and the test share one fake child.
struct ChildHandle(Arc<FakeChild>);

impl HelperProcess for ChildHandle {
    fn write_line(&self, line: &str) -> Result<(), String> {
        let mut buffer = self.0.buffer.lock().unwrap();
        buffer.push_str(line);
        while let Some(index) = buffer.find('\n') {
            let line = buffer[..index].to_owned();
            buffer.drain(..=index);
            if !line.is_empty() {
                let parsed = aiden_json::parse(&line).unwrap();
                self.0.requests.lock().unwrap().push(parsed.as_object().unwrap().clone());
            }
        }
        Ok(())
    }

    fn kill(&self) {}
}

struct FakeSpawner {
    executable: PathBuf,
    spawned: Mutex<Vec<Arc<FakeChild>>>,
}

impl HelperSpawner for FakeSpawner {
    fn spawn(&self, executable: &Path, events: Arc<dyn HelperProcessEvents>) -> Result<Arc<dyn HelperProcess>, String> {
        assert_eq!(executable, self.executable);
        let child = Arc::new(FakeChild {
            events,
            requests: Arc::new(Mutex::new(Vec::new())),
            buffer: Mutex::new(String::new()),
        });
        self.spawned.lock().unwrap().push(Arc::clone(&child));
        Ok(Arc::new(ChildHandle(child)))
    }
}

impl FakeSpawner {
    fn spawned(&self) -> Vec<Arc<FakeChild>> {
        self.spawned.lock().unwrap().clone()
    }
}

struct Harness {
    client: Arc<FormFillHelperClient>,
    spawner: Arc<FakeSpawner>,
    _root: TempDir,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.client.dispose();
    }
}

fn make_client() -> Harness {
    let (root, executable) = make_helper_bundle();
    let spawner = Arc::new(FakeSpawner { executable: executable.clone(), spawned: Mutex::new(Vec::new()) });
    let client = Arc::new(FormFillHelperClient::new(
        Some(FormFillHelperPaths {
            app_bundle: executable.parent().unwrap().parent().unwrap().parent().unwrap().to_path_buf(),
            executable,
        }),
        Arc::clone(&spawner) as Arc<dyn HelperSpawner>,
    ));
    Harness { client, spawner, _root: root }
}

fn respond(child: &FakeChild, id: &str, result: Value) {
    let line = aiden_json::to_string(&json!({ "version": 1, "id": id, "ok": true, "result": result }));
    child.stdout_write(&format!("{line}\n"));
}

fn options(list: &[&str]) -> Vec<String> {
    list.iter().map(|o| (*o).to_owned()).collect()
}

type ScoreTask = tokio::task::JoinHandle<Result<FormFillScoreResult, FormFillHelperError>>;

/// Starts `client.score(...)`; TS writes the request synchronously, so the
/// port waits until the spawned call has written `expected_requests` lines.
async fn start_score(
    harness: &Harness,
    context: &str,
    opts: &[&str],
    cancel: Option<CancellationToken>,
    expected_requests: (usize, usize),
) -> ScoreTask {
    let client = Arc::clone(&harness.client);
    let context = context.to_owned();
    let opts = options(opts);
    let task = tokio::spawn(async move { client.score(&context, &opts, cancel).await });
    let (child_index, count) = expected_requests;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if harness.spawner.spawned().get(child_index).is_some_and(|child| child.requests().len() >= count) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the score request was written");
    task
}

fn id_of(request: &Object) -> String {
    request.get("id").and_then(Value::as_str).unwrap().to_owned()
}

fn score_payload(selected: f64, probabilities: Vec<Value>, raw: Vec<Value>, logits: Vec<Value>) -> Value {
    json!({
        "score": {
            "selectedIndex": selected,
            "probabilities": probabilities,
            "rawProbabilities": raw,
            "logits": logits,
            "contextWasTruncated": false,
            "truncatedOptionIndices": [],
        }
    })
}

fn nums(list: &[f64]) -> Vec<Value> {
    list.iter().map(|n| Value::from(*n)).collect()
}

/// ts: helper resolves bundled paths for packaged and dev layouts
#[test]
fn helper_resolves_bundled_paths_for_packaged_and_dev_layouts() {
    let paths = form_fill_helper_paths(Path::new("/tmp/base"));
    assert_eq!(paths.app_bundle, PathBuf::from("/tmp/base/Aiden CUA-S1 Forms Helper.app"));
    assert_eq!(
        paths.executable,
        PathBuf::from("/tmp/base/Aiden CUA-S1 Forms Helper.app/Contents/MacOS/aiden-cua-s1-forms-helper")
    );
}

/// ts: score sends a versioned request and validates the response
#[tokio::test]
async fn score_sends_a_versioned_request_and_validates_the_response() {
    let harness = make_client();
    let promise = start_score(&harness, "context", &["a", "b"], None, (0, 1)).await;
    let child = &harness.spawner.spawned()[0];
    assert_eq!(child.requests().len(), 1);
    let request = &child.requests()[0];
    assert_eq!(request.get("version").and_then(Value::as_f64), Some(1.0));
    assert_eq!(request.get("method").and_then(Value::as_str), Some("score"));
    assert_eq!(request.get("options"), Some(&json!(["a", "b"])));
    respond(
        child,
        &id_of(request),
        json!({
            "score": {
                "selectedIndex": 1,
                "probabilities": [0.2, 0.8],
                "rawProbabilities": [0.2, 0.8],
                "logits": [0.0, 1.0],
                "contextWasTruncated": false,
                "truncatedOptionIndices": [],
            }
        }),
    );
    let result = promise.await.unwrap().unwrap();
    assert_eq!(result.selected_index, 1);
    assert_eq!(result.probabilities, vec![0.2, 0.8]);
}

/// ts: score rejects option counts below 2 and above 32 without spawning
#[tokio::test]
async fn score_rejects_option_counts_below_2_and_above_32_without_spawning() {
    let harness = make_client();
    let mentions_32 = Regex::new("32").unwrap();
    let only = harness.client.score("c", &options(&["only"]), None).await.unwrap_err();
    assert!(mentions_32.is_match(&only.message), "{}", only.message);
    let many: Vec<String> = (0..33).map(|i| format!("o{i}")).collect();
    let too_many = harness.client.score("c", &many, None).await.unwrap_err();
    assert!(mentions_32.is_match(&too_many.message), "{}", too_many.message);
    let none = harness.client.score("c", &[], None).await.unwrap_err();
    assert!(mentions_32.is_match(&none.message), "{}", none.message);
    assert_eq!(harness.spawner.spawned().len(), 0);
}

/// ts: malformed helper output poisons the transport and fails in-flight work
#[tokio::test]
async fn malformed_helper_output_poisons_the_transport_and_fails_in_flight_work() {
    let harness = make_client();
    let promise = start_score(&harness, "c", &["a", "b"], None, (0, 1)).await;
    let request = harness.spawner.spawned()[0].requests()[0].clone();
    harness.spawner.spawned()[0].stdout_write("not-json\n");
    let error = promise.await.unwrap().unwrap_err();
    assert_eq!(error.code, FormFillHelperErrorCode::Transport);
    assert!(!id_of(&request).is_empty());
    assert!(harness.client.is_poisoned());
    // Next request spawns a fresh process (one-restart behavior lives in runtime).
    let second = start_score(&harness, "c", &["a", "b"], None, (1, 1)).await;
    assert_eq!(harness.spawner.spawned().len(), 2);
    let second_request = harness.spawner.spawned()[1].requests()[0].clone();
    respond(
        &harness.spawner.spawned()[1],
        &id_of(&second_request),
        json!({
            "score": {
                "selectedIndex": 0,
                "probabilities": [1, 0],
                "rawProbabilities": [1, 0],
                "logits": [10, 0],
                "contextWasTruncated": true,
                "truncatedOptionIndices": [1],
            }
        }),
    );
    let result = second.await.unwrap().unwrap();
    assert_eq!(result.selected_index, 0);
    assert!(result.context_was_truncated);
}

/// ts: helper crash rejects in-flight requests
#[tokio::test]
async fn helper_crash_rejects_in_flight_requests() {
    let harness = make_client();
    let promise = start_score(&harness, "c", &["a", "b"], None, (0, 1)).await;
    harness.spawner.spawned()[0].events.on_exit();
    let error = promise.await.unwrap().unwrap_err();
    assert_eq!(error.code, FormFillHelperErrorCode::Transport);
}

/// ts: a stdin EPIPE after the helper dies fails in-flight work instead of crashing main
#[tokio::test]
async fn a_stdin_epipe_after_the_helper_dies_fails_in_flight_work_instead_of_crashing_main() {
    let harness = make_client();
    let promise = start_score(&harness, "c", &["a", "b"], None, (0, 1)).await;
    // The helper died and the next write hit a closed pipe before its exit
    // event arrived.
    harness.spawner.spawned()[0].events.on_stdin_error();
    // A panic would surface as a `JoinError` (the Rust analogue of an uncaught exception).
    let error = promise.await.expect("no uncaught panic").unwrap_err();
    assert_eq!(error.code, FormFillHelperErrorCode::Transport);
    tokio::task::yield_now().await;
    assert!(harness.client.is_poisoned());
}

/// ts: an unattributable helper failure fails in-flight work without waiting for the timeout
#[tokio::test]
async fn an_unattributable_helper_failure_fails_in_flight_work_without_waiting_for_the_timeout() {
    let harness = make_client();
    let promise = start_score(&harness, "c", &["a", "b"], None, (0, 1)).await;
    // The helper could not parse a line, so it cannot name the request.
    let line = aiden_json::to_string(&json!({
        "version": 1,
        "id": "",
        "ok": false,
        "error": { "code": "invalid_request", "message": "Malformed form-fill request." },
    }));
    harness.spawner.spawned()[0].stdout_write(&format!("{line}\n"));
    let settled =
        tokio::time::timeout(Duration::from_millis(1_000), promise).await.expect("still waiting").unwrap().unwrap_err();
    assert_eq!(settled.code, FormFillHelperErrorCode::Transport);
    assert!(harness.client.is_poisoned());
}

/// ts: helper error responses map to typed codes
#[tokio::test]
async fn helper_error_responses_map_to_typed_codes() {
    let harness = make_client();
    let promise = start_score(&harness, "c", &["a", "b"], None, (0, 1)).await;
    let request = harness.spawner.spawned()[0].requests()[0].clone();
    let line = aiden_json::to_string(&json!({
        "version": 1,
        "id": id_of(&request),
        "ok": false,
        "error": { "code": "model_not_loaded", "message": "no model" },
    }));
    harness.spawner.spawned()[0].stdout_write(&format!("{line}\n"));
    let error = promise.await.unwrap().unwrap_err();
    assert_eq!(error.code, FormFillHelperErrorCode::ModelNotLoaded);
    assert_eq!(error.message, "no model");
}

/// ts: score rejects malformed score payloads
#[tokio::test]
async fn score_rejects_malformed_score_payloads() {
    let harness = make_client();
    let bad_payloads = vec![
        score_payload(0.0, nums(&[0.01, 0.99]), nums(&[0.01, 0.99]), nums(&[0.0, 1.0])),
        score_payload(0.0, nums(&[1.0]), nums(&[1.0]), nums(&[1.0])),
        score_payload(5.0, nums(&[0.5, 0.5]), nums(&[0.5, 0.5]), nums(&[0.0, 0.0])),
        // `JSON.stringify` writes `Number.NaN` as `null`.
        score_payload(0.0, vec![Value::from(0.5), Value::Null], nums(&[0.5, 0.5]), nums(&[0.0, 0.0])),
        score_payload(0.0, nums(&[1.5, 0.5]), nums(&[0.5, 0.5]), nums(&[0.0, 0.0])),
        score_payload(0.0, nums(&[0.5]), nums(&[0.5, 0.5]), nums(&[0.0, 0.0])),
    ];
    for (round, bad) in bad_payloads.into_iter().enumerate() {
        let promise = start_score(&harness, "c", &["a", "b"], None, (0, round + 1)).await;
        let requests = harness.spawner.spawned()[0].requests();
        let request = requests.last().unwrap();
        respond(&harness.spawner.spawned()[0], &id_of(request), bad);
        let error = promise.await.unwrap().unwrap_err();
        assert_eq!(error.code, FormFillHelperErrorCode::InvalidOutput, "payload {round}");
    }
}

/// ts: abort signal cancels a pending request
#[tokio::test]
async fn abort_signal_cancels_a_pending_request() {
    let harness = make_client();
    let controller = CancellationToken::new();
    let promise = start_score(&harness, "c", &["a", "b"], Some(controller.clone()), (0, 1)).await;
    controller.cancel();
    let error = promise.await.unwrap().unwrap_err();
    assert_eq!(error.code, FormFillHelperErrorCode::Cancelled);
}

struct MustNotSpawn;

impl HelperSpawner for MustNotSpawn {
    fn spawn(
        &self,
        _executable: &Path,
        _events: Arc<dyn HelperProcessEvents>,
    ) -> Result<Arc<dyn HelperProcess>, String> {
        panic!("must not spawn");
    }
}

/// ts: missing helper executable fails closed as unavailable
#[tokio::test]
async fn missing_helper_executable_fails_closed_as_unavailable() {
    let root = tempfile::Builder::new().prefix("form-fill-helper-missing-").tempdir().unwrap();
    let app_bundle = root.path().join("Aiden CUA-S1 Forms Helper.app");
    let client = FormFillHelperClient::new(
        Some(FormFillHelperPaths {
            executable: app_bundle.join("Contents").join("MacOS").join("aiden-cua-s1-forms-helper"),
            app_bundle,
        }),
        Arc::new(MustNotSpawn),
    );
    let error = client.score("c", &options(&["a", "b"]), None).await.unwrap_err();
    assert_eq!(error.code, FormFillHelperErrorCode::Unavailable);
    client.dispose();
}
