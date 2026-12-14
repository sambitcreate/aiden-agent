//! Rust-only: the host's `POST /workspaces` clone body applies TS `parsePeerProjectClone`
//! (`renderer/shared/peer-project-clone.ts`, used by `main/services/aiden-remote-workspaces.ts`
//! `parseCreate`). The TS twin tests cover the client-side parser; these pin that the Rust host
//! refuses the same names and sizes with the route's one invalid-clone error.

use aiden_json::{Value, json};
use aiden_remote_host::error::HostError;
use aiden_remote_host::workspaces::{CreateWorkspace, parse_create};
use aiden_remote_proto::ErrorCode;

const INVALID: &str = "The project clone or environment file selection is invalid.";

fn selection() -> String {
    format!("sel_{}", "a".repeat(43))
}

fn body(files: Value) -> Value {
    json!({ "mode": "clone", "selection": selection(), "url": "https://example.com/acme/widget.git", "files": files })
}

fn file(name: &str, content: &str) -> Value {
    json!({ "name": name, "content": content })
}

fn assert_invalid(value: &Value, case: &str) {
    match parse_create(value) {
        Err(HostError::Service(error)) => {
            assert_eq!(error.code, ErrorCode::InvalidRequest, "{case}");
            assert_eq!(error.status, 400, "{case}");
            assert_eq!(error.message, INVALID, "{case}");
        }
        other => panic!("{case}: expected the invalid-clone error, got {other:?}"),
    }
}

fn accepted_names(value: &Value) -> Vec<String> {
    match parse_create(value) {
        Ok(CreateWorkspace::Clone { files, .. }) => files.into_iter().map(|f| f.name).collect(),
        other => panic!("expected a clone, got {other:?}"),
    }
}

#[test]
fn host_clone_accepts_only_root_environment_file_names() {
    assert_eq!(
        accepted_names(&body(json!([file(".env", "A=1"), file(".env.local", "B=2"), file(".dev.vars", "C=3")]))),
        vec![".env", ".env.local", ".dev.vars"],
    );
    let too_long = format!(".env.{}", "x".repeat(76));
    assert_eq!(too_long.len(), 81);
    for name in
        [".envrc", ".npmrc", ".pypirc", "env", ".env.", ".env..x", "sub/.env", ".env/x", "..", ".git", &too_long]
    {
        assert_invalid(&body(json!([file(name, "X=1")])), name);
    }
}

#[test]
fn host_clone_refuses_case_insensitive_duplicates_and_nul_content() {
    assert_invalid(&body(json!([file(".env.local", "A=1"), file(".ENV.LOCAL", "B=2")])), "duplicate");
    assert_invalid(&body(json!([file(".env", "A=\u{0}1")])), "nul");
    assert_invalid(&body(json!([{ "name": ".env", "content": "A", "mode": 420 }])), "extra key");
}

#[test]
fn host_clone_enforces_the_count_and_byte_limits() {
    let sixteen: Vec<Value> = (0..16).map(|i| file(&format!(".env.f{i}"), "A=1")).collect();
    assert_eq!(accepted_names(&body(Value::Array(sixteen.clone()))).len(), 16);
    let mut seventeen = sixteen;
    seventeen.push(file(".env.f16", "A=1"));
    assert_invalid(&body(Value::Array(seventeen)), "17 files");

    let max = "x".repeat(128 * 1024);
    let four: Vec<Value> = (0..4).map(|i| file(&format!(".env.m{i}"), &max)).collect();
    assert_eq!(accepted_names(&body(Value::Array(four.clone()))).len(), 4, "exactly 512 KiB in total is allowed");
    assert_invalid(&body(json!([file(".env", &format!("{max}x"))])), "one file over 128 KiB");
    let mut five = four;
    five.push(file(".env.m4", "x"));
    assert_invalid(&body(Value::Array(five)), "over 512 KiB in total");
}

#[test]
fn host_clone_requires_files_and_a_credential_free_remote() {
    assert_invalid(
        &json!({ "mode": "clone", "selection": selection(), "url": "https://example.com/acme/widget.git" }),
        "files missing",
    );
    assert_invalid(&body(Value::Null).clone(), "files null");
    let mut with_credentials = body(json!([]));
    if let Value::Object(record) = &mut with_credentials {
        record.insert("url", "https://user:secret@example.com/acme/widget.git".into());
    }
    assert_invalid(&with_credentials, "credentialed url");
}
