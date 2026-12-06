//! port-of: scripts/update-model-capabilities.test.mjs

#![allow(clippy::expect_used, reason = "test helpers fail the test loudly")]
//!
//! The models.dev release refresh: the fixed endpoint, the deadline, the atomic replacement and
//! the bounded snapshot, all with an injected fetch (no network).

use std::sync::{Arc, Mutex};

use aiden_xtask::update_model_capabilities::{
    Credentials, DEFAULT_TIMEOUT_MS, Fetch, FetchError, FetchRequest, FetchResponse, Redirect, ReferrerPolicy,
    UpdateOptions, update_model_capabilities, write_snapshot,
};
use serde_json::{Value, json};

fn capability_snapshot() -> Value {
    json!({
        "openai": {
            "models": {
                "openai/example": {
                    "name": "Example",
                    "canonical_model_id": "openai/example",
                    "cost": { "input": 1.25, "output": 10, "cache_read": 0.125, "cache_write": 0 },
                    "limit": { "context": 128_000, "output": 16_000 },
                },
            },
        },
    })
}

struct FakeFetch {
    requests: Arc<Mutex<Vec<FetchRequest>>>,
    respond: Box<dyn Fn() -> Result<FetchResponse, FetchError> + Send + Sync>,
}

impl Fetch for FakeFetch {
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, FetchError> {
        self.requests.lock().expect("requests").push(request.clone());
        (self.respond)()
    }
}

/// A transport that never answers, so the deadline has to.
struct NeverFetch;

impl Fetch for NeverFetch {
    fn fetch(&self, _request: &FetchRequest) -> Result<FetchResponse, FetchError> {
        let (_sender, receiver) = std::sync::mpsc::channel::<()>();
        let received = receiver.recv();
        assert!(received.is_err(), "the transport never answers");
        unreachable!("a never-answering transport only returns when the test process exits")
    }
}

fn options(destination: &std::path::Path, fetch: Arc<dyn Fetch>, timeout_ms: u64) -> UpdateOptions {
    UpdateOptions { destination: destination.to_path_buf(), fetch, timeout_ms, log: Box::new(|_| {}) }
}

fn read_directory(path: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(path)
        .expect("read dir")
        .map(|entry| entry.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// ts: the models.dev updater uses the fixed endpoint and atomically replaces the snapshot
#[test]
fn the_models_dev_updater_uses_the_fixed_endpoint_and_atomically_replaces_the_snapshot() {
    let root = tempfile::tempdir().expect("temp root");
    let destination = root.path().join("resources").join("model-capabilities.json");
    let requests: Arc<Mutex<Vec<FetchRequest>>> = Arc::default();
    let logs: Arc<Mutex<Vec<String>>> = Arc::default();
    let snapshot = capability_snapshot();
    let body = serde_json::to_string(&snapshot).expect("serialize");
    let fetch =
        FakeFetch { requests: requests.clone(), respond: Box::new(move || Ok(FetchResponse::ok(body.clone()))) };
    let mut update = options(&destination, Arc::new(fetch), DEFAULT_TIMEOUT_MS);
    update.log = {
        let logs = logs.clone();
        Box::new(move |message: &str| logs.lock().expect("logs").push(message.to_owned()))
    };
    let result = update_model_capabilities(&update).expect("update");

    assert_eq!(result, snapshot);
    let requests = requests.lock().expect("requests");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url, "https://models.dev/api.json");
    assert_eq!(requests[0].headers, vec![("accept".to_owned(), "application/json".to_owned())]);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].redirect, Redirect::Error);
    assert_eq!(requests[0].credentials, Credentials::Omit);
    assert_eq!(requests[0].referrer_policy, ReferrerPolicy::NoReferrer);
    assert!(!requests[0].signal.is_aborted());
    let written: Value =
        serde_json::from_str(&std::fs::read_to_string(&destination).expect("read snapshot")).expect("parse snapshot");
    assert_eq!(written, snapshot);
    assert_eq!(read_directory(&root.path().join("resources")), vec!["model-capabilities.json".to_owned()]);
    assert!(logs.lock().expect("logs")[0].contains("1 providers"));
}

/// ts: a refresh deadline preserves the prior snapshot
#[test]
fn a_refresh_deadline_preserves_the_prior_snapshot() {
    let root = tempfile::tempdir().expect("temp root");
    let destination = root.path().join("model-capabilities.json");
    std::fs::write(&destination, "prior snapshot\n").expect("write prior");
    let error =
        update_model_capabilities(&options(&destination, Arc::new(NeverFetch), 10)).expect_err("deadline must fail");
    assert!(error.contains("release refresh deadline"), "{error}");
    assert_eq!(std::fs::read_to_string(&destination).expect("read prior"), "prior snapshot\n");
    assert_eq!(read_directory(root.path()), vec!["model-capabilities.json".to_owned()]);
}

/// ts: malformed model fields cannot replace a known-good snapshot
#[test]
fn malformed_model_fields_cannot_replace_a_known_good_snapshot() {
    let root = tempfile::tempdir().expect("temp root");
    let destination = root.path().join("model-capabilities.json");
    std::fs::write(&destination, "prior snapshot\n").expect("write prior");
    let body = r#"{"openai":{"models":{"broken":{"name":"Broken","modalities":{"input":{"length":1}}}}}}"#;
    let fetch = FakeFetch { requests: Arc::default(), respond: Box::new(move || Ok(FetchResponse::ok(body))) };
    let error = update_model_capabilities(&options(&destination, Arc::new(fetch), DEFAULT_TIMEOUT_MS))
        .expect_err("invalid payload must fail");
    assert!(error.contains("modalities.input must be a string array"), "{error}");
    assert_eq!(std::fs::read_to_string(&destination).expect("read prior"), "prior snapshot\n");
}

/// ts: pretty-print expansion cannot replace a bounded known-good snapshot
#[test]
fn pretty_print_expansion_cannot_replace_a_bounded_known_good_snapshot() {
    let root = tempfile::tempdir().expect("temp root");
    let destination = root.path().join("model-capabilities.json");
    std::fs::write(&destination, "prior snapshot\n").expect("write prior");
    let mut snapshot = capability_snapshot();
    let rows: Vec<Value> = (0..20).map(|_| json!({ "nested": { "value": "x" } })).collect();
    snapshot["openai"]["unknown"] = json!({ "rows": rows });
    let compact_bytes = serde_json::to_string(&snapshot).expect("compact").len();
    let pretty_bytes = format!("{}\n", serde_json::to_string_pretty(&snapshot).expect("pretty")).len();
    assert!(pretty_bytes > compact_bytes);

    let error = write_snapshot(&snapshot, &destination, compact_bytes).expect_err("bounded write must fail");
    assert!(error.contains("exceeds the packaged snapshot byte limit"), "{error}");
    assert_eq!(std::fs::read_to_string(&destination).expect("read prior"), "prior snapshot\n");
    assert_eq!(read_directory(root.path()), vec!["model-capabilities.json".to_owned()]);
}

/// ts: a throwing diagnostic cannot report a committed snapshot as failed
#[test]
fn a_throwing_diagnostic_cannot_report_a_committed_snapshot_as_failed() {
    let root = tempfile::tempdir().expect("temp root");
    let destination = root.path().join("model-capabilities.json");
    let snapshot = capability_snapshot();
    let body = serde_json::to_string(&snapshot).expect("serialize");
    let fetch = FakeFetch { requests: Arc::default(), respond: Box::new(move || Ok(FetchResponse::ok(body.clone()))) };
    let mut update = options(&destination, Arc::new(fetch), DEFAULT_TIMEOUT_MS);
    update.log = Box::new(|_message: &str| panic!("stdout closed"));
    update_model_capabilities(&update).expect("committed snapshot must stay committed");
    let written: Value =
        serde_json::from_str(&std::fs::read_to_string(&destination).expect("read snapshot")).expect("parse snapshot");
    assert_eq!(written, snapshot);
}

/// ts: a failed atomic rename removes its temporary snapshot
#[test]
fn a_failed_atomic_rename_removes_its_temporary_snapshot() {
    let root = tempfile::tempdir().expect("temp root");
    let destination = root.path().join("model-capabilities.json");
    std::fs::create_dir_all(&destination).expect("destination as a directory");
    let body = serde_json::to_string(&capability_snapshot()).expect("serialize");
    let fetch = FakeFetch { requests: Arc::default(), respond: Box::new(move || Ok(FetchResponse::ok(body.clone()))) };
    assert!(update_model_capabilities(&options(&destination, Arc::new(fetch), DEFAULT_TIMEOUT_MS)).is_err());
    assert_eq!(read_directory(root.path()), vec!["model-capabilities.json".to_owned()]);
}
