//! Rust-only tests of the test support itself (tests.md 4.4).

use aiden_testkit::git::Repo;
use aiden_testkit::net::{FakeHttp, Response};
use aiden_testkit::{FakeClock, Recorder, TempRoot, repo_file};
use std::io::{Read, Write};

#[test]
fn temp_roots_are_isolated_and_removed() {
    let a = TempRoot::new();
    let b = TempRoot::new();
    assert_ne!(a.path(), b.path());
    let path = a.write("x/y.txt", "hi");
    assert_eq!(a.read("x/y.txt"), "hi");
    assert!(a.user_data().starts_with(a.path()));
    let root = a.path().to_path_buf();
    drop(a);
    assert!(!path.exists() && !root.exists());
}

#[test]
fn fake_clock_and_recorder_are_shared_by_clones() {
    let clock = FakeClock::new(5);
    clock.clone().advance(10);
    assert_eq!(aiden_core::Clock::now_ms(&clock), 15);
    let rec = Recorder::new();
    rec.clone().record("a");
    assert_eq!(rec.calls(), ["a"]);
}

#[test]
fn fake_http_serves_loopback_and_records_requests() {
    let server = FakeHttp::start(|req| Response::json(&format!("{{\"path\":\"{}\"}}", req.path)));
    assert!(server.url().starts_with("http://127.0.0.1:"));
    let mut stream = std::net::TcpStream::connect(server.addr()).unwrap();
    stream.write_all(b"POST /v1/x HTTP/1.1\r\nHost: a\r\nContent-Length: 2\r\n\r\nhi").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200 OK"));
    assert!(response.ends_with("{\"path\":\"/v1/x\"}"));
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].body_text(), "hi");
    assert_eq!(requests[0].header("HOST"), Some("a"));
}

#[test]
fn git_repo_runs_with_an_isolated_environment() {
    let repo = Repo::init();
    repo.write("a.txt", "one\n");
    let sha = repo.commit_all("first");
    assert_eq!(sha.len(), 40);
    let author = repo.git(&["log", "-1", "--format=%an <%ae> %aI"]);
    assert_eq!(author.trim(), "Aiden Test <aiden-test@example.invalid> 2026-01-01T00:00:00Z");
    assert!(!repo.git(&["config", "--list"]).contains("user.name"), "no global config leaks in");
}

#[test]
fn repo_file_reads_tracked_sources() {
    assert!(repo_file("main/shared/guards.ts").contains("export function isRecord"));
}

#[test]
#[should_panic(expected = "does not exist")]
fn repo_file_refuses_missing_files() {
    let _ = repo_file("main/shared/no-such-file.ts");
}
