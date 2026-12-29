//! The person's MCP connectors in `aiden run` when they do not work.

use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_server::serve_parity::credentials::InsightCredentials;

use super::super::connector_changes::{Watched, changed_lists, echo_after};
use super::super::connector_sign_ins::sign_in;
use super::super::http_mcp::{HttpMcp, Mcp};
use super::super::turn_content::unreconciled_servers;
use super::*;

/// rust-only: a connector that can't start and a list that can't be read are reported, and the run
/// goes on without them (packages/cli/src/mcp.ts:952, 973-977)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connectors_that_do_not_work_are_reported() {
    let sandbox = Sandbox::new(Vec::new());
    let file = sandbox.agent_dir.join("aiden-mcp.json");
    let one = |id: &str, more: Value| {
        let mut server = json!({ "id": id, "name": id, "enabled": true }).as_object().unwrap().clone();
        for (key, value) in more.as_object().unwrap().iter() {
            server.insert(key.as_str(), value.clone());
        }
        json!([Value::Object(server)])
    };
    let gone = one("gone", json!({ "transport": "stdio", "command": "/no/such/tool" }));
    let signed_out = one("cal", json!({ "transport": "http", "url": "http://127.0.0.1:9/mcp", "oauth": true }));
    for (servers, reason) in [
        (gone, "aiden: MCP gone unavailable ("),
        (signed_out, "aiden: MCP cal unavailable (Sign in with aiden mcp login cal.)"),
    ] {
        atomic_json(&file, &servers).unwrap();
        let ended = sandbox.run(&MODEL).await;
        assert_eq!(ended.code, Some(0), "{}", ended.stderr);
        let [line] = &ended.stderr.lines().collect::<Vec<_>>()[..] else { panic!("one line: {}", ended.stderr) };
        assert!(line.starts_with(reason), "{line}");
        assert!(line.ends_with("). Check its configuration or sign in."), "{line}");
    }

    for unreadable in ["{ not json", r#"{"mcpServers":5}"#, r#""text""#, "{}"] {
        fs::write(&file, unreadable).unwrap();
        let ended = sandbox.run(&MODEL).await;
        assert_eq!(ended.code, Some(0), "{}", ended.stderr);
        assert!(ended.stderr.contains("aiden: MCP servers unavailable ("), "{unreadable}: {}", ended.stderr);
    }
}

/// rust-only: a connector that is removed, switched off or changed between two calls of a run takes no
/// more of them (packages/cli/src/mcp.ts, `connection`)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connector_changed_during_a_run_takes_no_more_calls() {
    let mcp = Watched::start();
    let (listed, changes) = changed_lists(&mcp);
    for (index, (what, list)) in changes.into_iter().enumerate() {
        let sandbox = Sandbox::new(vec![echo_after(|| {})]);
        let file = sandbox.agent_dir.join("aiden-mcp.json");
        atomic_json(&file, &listed).unwrap();
        sandbox.provider.push_step(echo_after(move || atomic_json(&file, &list).unwrap()));
        sandbox.provider.push_step(reply("Done."));
        let ended = sandbox.run(&MODEL).await;
        assert_eq!((ended.code, ended.stdout.as_str()), (Some(0), "Done.\n"), "{what}: {}", ended.stderr);
        let last = aiden_json::to_string(&sandbox.request(2));
        assert!(last.contains("echoed") && last.contains("MCP connection changed or was disabled."), "{what}: {last}");
        assert_eq!(mcp.calls(), vec!["/mcp Bearer first"; index + 1], "{what}");
    }
}

/// rust-only: with an old `mcp.json` that can't be moved over, a run starts no server and says why
/// (packages/cli/src/mcp.ts, `storeFor`)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_server_starts_while_two_lists_are_not_reconciled() {
    let sandbox = Sandbox::new(Vec::new());
    let started = unreconciled_servers(&sandbox.agent_dir);
    let ended = sandbox.run(&MODEL).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    let reason = "aiden: MCP servers unavailable (Both mcp.json and aiden-mcp.json contain Aiden servers.";
    assert!(ended.stderr.contains(reason), "{}", ended.stderr);
    assert!(!started.exists(), "half of the servers were used");

    fs::remove_file(sandbox.agent_dir.join("mcp.json")).unwrap();
    let ended = sandbox.run(&MODEL).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    assert!(started.exists(), "{}", ended.stderr);
}

/// rust-only: a run with a remote connector prints its answer and ends, although the connector keeps
/// its event stream open (mcp.ts:947: the pool closes with the session, and the process ends)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_ends_although_a_connector_keeps_its_stream_open() {
    let mcp = HttpMcp::start(Mcp::KeepsItsStreamOpen);
    let (waits, answer) = (mcp.clone(), reply("ok"));
    // Without a stream the test proves nothing, so there is no answer then.
    let step: StepFn = Box::new(move |stream, request, headers| {
        if waits.wait_for_a_stream() {
            answer(stream, request, headers);
        }
    });
    let sandbox = Sandbox::new(vec![step]);
    mcp.connect(&sandbox.agent_dir);
    let child = sandbox.start(&MODEL).await;
    let ended = tokio::time::timeout(CLOSES, finish(child)).await.expect("the run ends");
    assert_eq!((ended.code, ended.stdout.as_str(), ended.stderr.as_str()), (Some(0), "ok\n", ""));
    assert!(sandbox.tool_names().iter().any(|name| name.contains("echo")), "{:?}", sandbox.tool_names());
    until(|| mcp.open_streams() == 0, "the stream to close").await;
    sandbox.assert_nothing_left();

    // Nor does it hold up a stop.
    let sandbox = Sandbox::new(vec![hang_after("Half an answer")]);
    mcp.connect(&sandbox.agent_dir);
    let child = sandbox.start(&JSON).await;
    assert!(mcp.wait_for_a_stream());
    send(&child, Signal::TERM);
    let ended = tokio::time::timeout(CLOSES, finish(child)).await.expect("the run ends");
    assert_eq!((ended.code, ended.last()), (Some(143), cancelled(143)), "{}", ended.stderr);
    sandbox.assert_nothing_left();
}

/// rust-only: a remote connector that never answers costs its 10 s to connect (mcp.ts, `connection`)
/// and nothing more
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_goes_on_without_a_connector_that_never_answers() {
    let sandbox = Sandbox::new(vec![reply("ok")]);
    HttpMcp::start(Mcp::NeverAnswers).connect(&sandbox.agent_dir);
    let child = sandbox.start(&MODEL).await;
    let limit = Duration::from_secs(10) + CLOSES;
    let ended = tokio::time::timeout(limit, finish(child)).await.expect("the run ends");
    assert_eq!((ended.code, ended.stdout.as_str()), (Some(0), "ok\n"), "{}", ended.stderr);
    assert_eq!(ended.stderr, "aiden: MCP web unavailable (timed out). Check its configuration or sign in.\n");
}

/// rust-only: a run that gave up on a connector whose sign-in is renewed waits, before its process ends,
/// for the tokens on their way: the authorization server took the old refresh token already. Main's
/// process ends without them
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_ends_while_a_sign_in_is_renewed_keeps_the_new_one() {
    let mcp = Watched::start();
    let asked = Arc::new(AtomicUsize::new(0));
    let ask = Arc::clone(&asked);
    let (answer, answered) = std::sync::mpsc::channel::<()>();
    let answered = std::sync::Mutex::new(answered);
    mcp.authority().waits_before_it_renews(move || {
        ask.fetch_add(1, Ordering::SeqCst);
        answered.lock().unwrap().recv().ok();
    });
    let renewed = json!({ "access_token": "renewed", "refresh_token": "two-refresh", "token_type": "Bearer" });
    mcp.authority().renews_with(200, renewed);
    mcp.accept(&["renewed"]);
    // The first run ends after the connector's 10 s, the second by a stop.
    for (run, stopped) in [false, true].into_iter().enumerate() {
        let sandbox = Sandbox::new(vec![reply("ok")]);
        let id = sign_in(&sandbox.agent_dir, &mcp, "one", "refused", None).await;
        let mut child = sandbox.start(&MODEL).await;
        until(|| asked.load(Ordering::SeqCst) > run, "the refresh").await;
        if stopped {
            send(&child, Signal::TERM);
        } else {
            until(|| sandbox.provider.request_count() > 0, "the run to go on without the connector").await;
        }
        let waits = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
        assert!(waits.is_err(), "stopped: {stopped}: the run ended without the new sign-in");
        answer.send(()).unwrap();
        let ended = tokio::time::timeout(CLOSES, finish(child)).await.expect("the run ends");
        assert_eq!(ended.code, Some(if stopped { 143 } else { 0 }), "{}", ended.stderr);
        let saved = InsightCredentials::new(&sandbox.agent_dir).read(&id).await.unwrap().unwrap();
        assert!(saved.contains("two-refresh"), "stopped: {stopped}: {saved}");
    }
    assert_eq!(mcp.authority().refreshes(), ["one-refresh", "one-refresh"]);
}

/// rust-only: a stop does not wait for a local connector that never answers, and none is left running
/// (mcp.ts:947: the pool closes with the session)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_takes_a_silent_local_connector_along() {
    let sandbox = Sandbox::new(Vec::new());
    let script = "trap '' TERM; echo $$ > pid; sleep 60";
    let silent = json!([{
        "id": "silent", "name": "Silent", "enabled": true, "transport": "stdio", "command": "/bin/sh", "args": ["-c", script],
        "cwd": sandbox.work.to_str().unwrap(),
    }]);
    atomic_json(&sandbox.agent_dir.join("aiden-mcp.json"), &silent).unwrap();
    let child = sandbox.start(&JSON).await;
    let server = sandbox.pid("the connector").await;
    let _cleanup = KillGroup(server);
    send(&child, Signal::TERM);
    let ended = tokio::time::timeout(CLOSES, finish(child)).await.expect("the run waits for no connector");
    assert_eq!((ended.code, ended.last()), (Some(143), cancelled(143)), "{}", ended.stderr);
    assert_eq!(ended.stderr, "");
    until(|| !alive(server), "the connector to be gone").await;
    sandbox.assert_nothing_left();
}
