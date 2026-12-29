//! `DesktopBackgroundDriver` with a loopback model service.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use aiden_chat_orchestration::background_jobs::BackgroundJobs;
use aiden_chat_orchestration::child_chats::work_ledger::ChildChatWorkLedger;
use aiden_chat_orchestration::host_runs::HostRunRegistry;
use aiden_chats::{ChatStore, ChatStoreOptions, NewChat};
use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};
use aiden_core::{EnvSnapshot, RandomIds, SystemClock};
use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};
use aiden_subagent_tools::file_mutation::workspace_write::WorkspacePermission;
use aiden_subagents::contracts::{SubagentRequestedCapabilities, SubagentTaskRequest};
use aiden_subagents::wire::{SubagentRole, SubagentRunStateV2};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use super::{
    ChildSteerSlot, DesktopBackgroundDriver, DesktopBackgroundHost, LaunchScope, ResolvedTaskLaunch, host_for,
};
use crate::app::{UiEvent, UiSender, WakeSlot};
use crate::child_chats::work::DesktopChildWork;
use crate::generation::ProviderBook;
use crate::subagent_tools::DesktopSubagentTools;
use crate::subagents_core::DesktopSubagentCore;
use crate::subagents_ui::DesktopSubagentRuntime;
use crate::turns::acp::DesktopAcpApprovals;
use crate::turns::generation::PiRuntime;

/// Answers the first request only once `released`; then asks for a command and a file, one after the
/// other, and ends.
async fn serve_model(released: Arc<tokio::sync::Notify>, asked: Arc<std::sync::Mutex<Vec<String>>>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for number in 0.. {
            let Ok((mut stream, _)) = listener.accept().await else { break };
            let (released, asked) = (Arc::clone(&released), Arc::clone(&asked));
            tokio::spawn(async move {
                let body = read_body(&mut stream).await;
                asked.lock().unwrap().push(body);
                if number == 0 {
                    released.notified().await;
                }
                let call = |name: &str, arguments: serde_json::Value| {
                    serde_json::json!({ "role": "assistant", "tool_calls": [{
                        "index": 0, "id": format!("call_{number}"), "type": "function",
                        "function": { "name": name, "arguments": arguments.to_string() }
                    }] })
                };
                let (delta, finish) = match number {
                    1 => (call("run_command", serde_json::json!({ "command": "echo ran > ran.txt" })), "tool_calls"),
                    2 => (
                        call("write_file", serde_json::json!({ "path": "wrote.txt", "content": "wrote" })),
                        "tool_calls",
                    ),
                    _ => (serde_json::json!({ "role": "assistant", "content": "That is all." }), "stop"),
                };
                let chunk = |delta: serde_json::Value, finish: serde_json::Value| {
                    let choice = serde_json::json!({ "index": 0, "delta": delta, "finish_reason": finish });
                    let chunk = serde_json::json!({
                        "id": "chatcmpl", "object": "chat.completion.chunk", "created": 1, "model": "small",
                        "choices": [choice]
                    });
                    format!("data: {chunk}\n\n")
                };
                let reply = format!(
                    "{}{}data: [DONE]\n\n",
                    chunk(delta, serde_json::Value::Null),
                    chunk(serde_json::json!({}), finish.into())
                );
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close";
                let reply = format!("{head}\r\nContent-Length: {}\r\n\r\n{reply}", reply.len());
                drop(stream.write_all(reply.as_bytes()).await);
                drop(stream.shutdown().await);
            });
        }
    });
    format!("http://{address}/v1")
}

async fn read_body(stream: &mut tokio::net::TcpStream) -> String {
    let mut bytes = Vec::new();
    let mut part = vec![0u8; 16 * 1024];
    loop {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length").then(|| value.trim().parse::<usize>().ok())?
            });
            if body.len() >= length.unwrap_or_default() {
                return body.to_owned();
            }
        }
        match stream.read(&mut part).await {
            Ok(read) if read > 0 => bytes.extend_from_slice(&part[..read]),
            _ => return String::new(),
        }
    }
}

/// The run `run` in the chat `chat`, waiting for its model's first answer.
struct LiveRun {
    dir: tempfile::TempDir,
    ui: UiSender,
    events: std::sync::mpsc::Receiver<UiEvent>,
    runtime: Arc<DesktopSubagentRuntime>,
    host: Arc<DesktopBackgroundHost>,
    released: Arc<tokio::sync::Notify>,
    asked: Arc<std::sync::Mutex<Vec<String>>>,
}

async fn live_run() -> LiveRun {
    let (released, asked) = (Arc::new(tokio::sync::Notify::new()), Arc::default());
    let base_url = serve_model(Arc::clone(&released), Arc::clone(&asked)).await;
    let dir = tempfile::tempdir().unwrap();
    let (user_data, workspace) = (dir.path().join("userData"), dir.path().join("workspace"));
    let config = dir.path().join("config");
    for folder in [&user_data, &workspace, &config] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let (ui, events) = UiSender::channel(WakeSlot::default());
    let roots = ConfigRoots { portable: config, user_data: user_data.clone(), home: dir.path().to_path_buf() };
    let stores = Arc::new(PortableConfigStores::new(roots, StoreHooks::default()));
    let folder = std::fs::canonicalize(&workspace).unwrap().to_string_lossy().into_owned();
    let saved = aiden_json::json!([
        { "id": "ws-full", "name": "Full", "folderPath": folder, "permission": "full", "createdAt": 1, "updatedAt": 1 }
    ]);
    stores
        .local
        .mutate(|config| {
            config.as_object_mut().expect("config").insert("workspaces", saved);
            Ok(())
        })
        .expect("save the workspace");
    let chats = Arc::new(ChatStore::new(&user_data, ChatStoreOptions::default()));
    let clock: Arc<dyn aiden_core::Clock> = Arc::new(SystemClock::new());
    let ids: Arc<dyn aiden_core::IdSource> = Arc::new(RandomIds);
    let env = EnvSnapshot::empty();
    let core = DesktopSubagentCore::open(&user_data, &env, Arc::clone(&clock));
    let dispatcher = core.run_store.as_ref().expect("v2 dispatcher");
    dispatcher.initialize().await.unwrap();
    let tools = Arc::new(DesktopSubagentTools::open(
        &user_data,
        &env,
        stores,
        Arc::clone(&clock),
        ui.clone(),
        Arc::clone(&ids),
        Arc::new(DesktopAcpApprovals::default()),
        dispatcher.v2_store().cloned(),
    ));
    let runtime = Arc::new(DesktopSubagentRuntime::new(ui.clone(), Arc::clone(&chats), ids, tools));
    let metadata = ProviderModelMetadata {
        overrides: Some(aiden_json::json!({ "contextLength": 100_000 })),
        ..ProviderModelMetadata::new("provider")
    };
    let book = ProviderBook::default();
    book.set(vec![Provider {
        id: "custom:small".to_owned(),
        kind: "openai".to_owned(),
        label: "Small".to_owned(),
        base_url,
        models: vec!["small".to_owned()],
        model_metadata: Some(BTreeMap::from([("small".to_owned(), metadata)])),
        needs_key: false,
        ..Provider::default()
    }]);
    runtime.set_pi_runtime(PiRuntime::new(clock, book, Arc::new(|_| Ok(None)), None));
    chats
        .create(NewChat {
            id: Some("chat".to_owned()),
            workspace_id: Some("ws-full".to_owned()),
            provider_id: Some("custom:small".to_owned()),
            model: Some("small".to_owned()),
            ..NewChat::default()
        })
        .unwrap();

    assert_eq!(runtime.chat_permission("chat", "ws-full"), WorkspacePermission::Full);

    // A live run whose own child waits for its first answer, so its authority holds.
    let host = host_for(&runtime);
    let scope = LaunchScope {
        runtime: Arc::clone(&runtime),
        chat_id: "chat".to_owned(),
        workspace_id: "ws-full".to_owned(),
        workspace_root: Some(workspace.clone()),
        generation_id: "gen".to_owned(),
    };
    let task = SubagentTaskRequest {
        previous_run_id: None,
        role: SubagentRole::Scout,
        label: "Run again".to_owned(),
        task: "Run a command and write a file.".to_owned(),
        max_turns: None,
        capabilities: Some(SubagentRequestedCapabilities {
            workspace_read: true,
            workspace_write: true,
            shell: Some(true),
            delegate: None,
            web: false,
            mcp: Vec::new(),
            mcp_mutations: None,
        }),
        model: None,
        effort: None,
        worktree: None,
        output_schema: None,
        acceptance: None,
        agent: None,
    };
    let launching = host.launch_resolved_tasks(
        &scope,
        ResolvedTaskLaunch {
            group_id: "group".to_owned(),
            request_capabilities: None,
            tasks: vec![task],
            identities: vec![("run".to_owned(), "child".to_owned())],
            retry_of_run_id: None,
            resumed_from_run_id: None,
            expected_custom_agent_digest: None,
        },
    );
    tokio::time::timeout(Duration::from_secs(20), launching)
        .await
        .expect("a Full workspace asks for no grant")
        .expect("the run starts");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !host.live_authorities().is_live("run") || asked.lock().unwrap().is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "the run never asked its model");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    LiveRun { dir, ui, events, runtime, host, released, asked }
}

/// TS `failClosedRequestApproval` (`background-retry-resume-v2.ts:384-387`): a helper run again on
/// its own has no one to ask. What its grants do not cover is refused at once, with no card.
#[tokio::test]
async fn a_run_whose_approvals_fail_closed_is_refused_without_a_card() {
    let LiveRun { dir, ui: _ui, events, runtime, host, released, asked } = live_run().await;
    let workspace = dir.path().join("workspace");
    let mut launch = host.launches.lock().unwrap().get("run").cloned().expect("a live launch");
    for plan in [&mut launch.execution.workspace_write_approval, &mut launch.execution.shell_approval] {
        let plan = plan.as_mut().expect("an approval plan");
        plan.fail_closed_approvals = true;
        // The rights it had are gone: only an answered card could let it act now.
        "ask".clone_into(&mut plan.parent_permission);
        (plan.write_run_grant, plan.shell_run_grant) = (None, None);
    }
    "ask".clone_into(&mut launch.execution.permission);
    let run = host.lifecycle.get("run").await.expect("the run store").expect("the run");
    // The waiting child makes room for the one under test.
    runtime.runtime_registry().release("group/child").await;

    let child = DesktopBackgroundDriver::run_child(
        Arc::clone(&runtime),
        run,
        "Run a command and write a file.".to_owned(),
        launch,
        CancellationToken::new(),
        ChildSteerSlot::default(),
        Weak::new(),
        Arc::clone(&host.notices),
    );
    let result = tokio::time::timeout(Duration::from_secs(20), child).await.expect("nothing waits for a person");
    assert!(result.is_ok(), "{result:?}");
    assert!(!workspace.join("ran.txt").exists() && !workspace.join("wrote.txt").exists(), "nothing was done");
    let told = asked.lock().unwrap().last().cloned().unwrap_or_default();
    assert_eq!(told.matches("denied").count(), 2, "the helper hears it was refused, twice: {told}");
    while let Ok(event) = events.try_recv() {
        let card = matches!(&event, UiEvent::Turns(crate::turns::Event::Generation(event))
            if matches!(event.body, aiden_generation_core::contracts::GenerationEventBody::Approval(_)));
        assert!(!card, "no card is shown: {event:?}");
        assert!(!matches!(event, UiEvent::Turns(crate::turns::Event::BackgroundCard { .. })), "no card is shown");
    }
    released.notify_one();
}

/// rust-only: main covers the order over fakes (`child-chat-work-ledger`); here the ledger reads
/// and stops a real helper.
#[tokio::test]
async fn a_started_chat_works_until_its_helper_ended_and_stop_ends_it_untold() {
    let run = live_run().await;
    let work = DesktopChildWork::new(Arc::new(HostRunRegistry::new(Arc::new(|| 0.0))), run.ui.clone());
    let jobs = Arc::new(BackgroundJobs::new(run.dir.path().join("userData")));
    work.connect(&jobs, &run.runtime);
    let ledger = ChildChatWorkLedger::new(work);
    assert!(ledger.has_blocking_work("chat").await, "its helper runs");
    assert!(!ledger.has_blocking_work("another chat").await);

    let stopping = ledger.stop_chat_work("chat", None);
    tokio::time::timeout(Duration::from_secs(20), stopping).await.expect("the stop ends");
    let ended = run.host.lifecycle.get("run").await.expect("the run store").expect("the run");
    assert_eq!(ended.snapshot.state, SubagentRunStateV2::Stopped);
    assert_eq!(ended.notice_delivered, Some(true), "the next launch has nothing to tell");
    assert!(!ledger.has_blocking_work("chat").await);
    run.released.notify_one();
}
