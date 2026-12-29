//! The delegated-agent routes over the production port, and what the pairing exchange calls its
//! caller. The TS suite covers these through its fixture's `chatProgress`; here the port is
//! [`ServiceProgressPort`], the one both hosts serve.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_remote_host::chat_progress::{ChatProgressPorts, ChatProgressService};
use aiden_remote_host::chat_progress_agents::{AgentProgressPorts, AgentSnapshotList, PendingAgentQuestion};
use aiden_remote_host::chat_progress_authorize::AuthorizedProgressChat;
use aiden_remote_host::progress_events::ChatProgressEvents;
use aiden_remote_proto::Capability;
use aiden_remote_server::http::Reply;
use aiden_remote_server::progress_events_sse::{ServiceProgressPort, served_progress};

use crate::support::{App, Options, error_code, strings, text};

fn background_run() -> Value {
    json!({
        "version": 2,
        "runId": "private-run",
        "groupId": "private-group",
        "generationId": "generation-old",
        "childId": "private-child",
        "chatId": "chat-1",
        "workspaceId": "workspace-1",
        "revision": 2,
        "role": "implementer",
        "label": "Migrate the database",
        "taskPreview": "Private child instruction",
        "state": "running",
        "startedAt": 10,
        "updatedAt": 20,
        "modelId": "test-model",
        "turns": 1,
        "tools": 1,
        "tokens": 10,
        "warnings": [],
        "depth": 1,
        "execution": "background",
        "context": "fresh",
        "authorityRevision": 1
    })
}

fn question() -> PendingAgentQuestion {
    PendingAgentQuestion {
        escalation_id: "private-question".to_owned(),
        run_id: "private-run".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        kind: "need_decision".to_owned(),
        summary: "Which target?".to_owned(),
        options: Some(vec!["Staging".to_owned(), "Production".to_owned()]),
        created_at: 2_000.0,
        expires_at: 1_802_000.0,
    }
}

type Heard = Arc<Mutex<Vec<String>>>;

/// A host with one background run that waits on a question.
fn progress(heard: &Heard) -> Arc<ChatProgressService> {
    let pending = Arc::new(Mutex::new(vec![question()]));
    let (stops, steers, answers) = (Arc::clone(heard), Arc::clone(heard), Arc::clone(heard));
    let waiting = Arc::clone(&pending);
    Arc::new(
        ChatProgressService::from_ports(ChatProgressPorts {
            instance_id: "instance-1".to_owned(),
            authorize: Arc::new(|_, chat_id, _| {
                Box::pin(async move { Ok(AuthorizedProgressChat { id: chat_id, latest_generation_id: None }) })
            }),
            app_controls_enabled: None,
            read_todo: Arc::new(|_| Box::pin(async { Ok(Value::Null) })),
            events: Arc::new(ChatProgressEvents::new()),
            now: Arc::new(|| 1000.0),
        })
        .with_agent_ports(AgentProgressPorts {
            read_agents: Some(Arc::new(|_| {
                Box::pin(async { Ok(AgentSnapshotList::Untrusted(vec![background_run()])) })
            })),
            stop_agent: Some(Arc::new(move |chat, run| {
                stops.lock().unwrap().push(format!("stop:{chat}:{run}"));
                Box::pin(async { Ok(true) })
            })),
            steer_agent: Some(Arc::new(move |chat, run, text| {
                steers.lock().unwrap().push(format!("steer:{chat}:{run}:{text}"));
                Box::pin(async { Ok(true) })
            })),
            read_agent_questions: Some(Arc::new(move |_| {
                let waiting = waiting.lock().unwrap().clone();
                Box::pin(async move { Ok(waiting) })
            })),
            answer_agent_question: Some(Arc::new(move |chat, run, question, reply| {
                answers.lock().unwrap().push(format!("answer:{chat}:{run}:{question}:{reply}"));
                pending.lock().unwrap().clear();
                Box::pin(async { Ok(true) })
            })),
            ..Default::default()
        }),
    )
}

async fn host(service: &Arc<ChatProgressService>, granted: &[&'static str]) -> App {
    let mut capabilities = vec!["server:read", "chat:read", "chat:write"];
    capabilities.extend_from_slice(granted);
    let service = Arc::clone(service);
    App::new(Options {
        v3: true,
        accepts_progress: true,
        extend: Some(Box::new(move |extensions| {
            extensions.features = None;
            extensions.progress = served_progress(&service);
            extensions.progress_port = Some(Arc::new(ServiceProgressPort { service }));
        })),
        ..Options::with(&capabilities)
    })
    .await
}

fn first_agent(reply: &Reply) -> Value {
    let roster = reply.json().unwrap();
    roster.get("agents").and_then(Value::as_array).and_then(|agents| agents.first()).cloned().unwrap_or(Value::Null)
}

/// A device's grants reach the projection: it sees a background run and its question, answers it,
/// steers it and stops it. Without them the run is not even listed.
#[tokio::test]
async fn a_phone_answers_and_stops_a_background_agent_it_was_granted() {
    let heard = Heard::default();
    let service = progress(&heard);
    let plain = host(&service, &["agents:read"]).await;
    assert_eq!(first_agent(&plain.get("/chats/chat-1/agents").await), Value::Null);

    let app = host(
        &service,
        &["agents:read", "agents:background-v1", "agents:questions-v1", "agents:control-v1", "agents:worktrees"],
    )
    .await;
    let listed = app.get("/chats/chat-1/agents").await;
    assert_eq!(listed.status, 200, "{:?}", listed.json());
    let agent = first_agent(&listed);
    assert_eq!(text(&agent, "execution"), "background");
    let agent_id = text(&agent, "agentId").to_owned();
    let question_id = text(agent.get("pendingQuestion").unwrap(), "questionId").to_owned();
    assert!(!agent_id.contains("private") && !question_id.contains("private"));

    let answered = app
        .send(
            App::authed("POST", &format!("/chats/chat-1/agents/{agent_id}/questions/{question_id}/answer"))
                .json(&json!({"reply": "Staging"})),
        )
        .await;
    assert_eq!(answered.status, 200, "{:?}", answered.json());
    assert!(first_agent(&answered).get("pendingQuestion").is_none(), "the answered question is gone from the reply");

    let steered = app
        .send(
            App::authed("POST", &format!("/chats/chat-1/agents/{agent_id}/steer"))
                .json(&json!({"instruction": "Keep the old table"})),
        )
        .await;
    assert_eq!(steered.status, 200, "{:?}", steered.json());
    let stopped = app.send(App::authed("POST", &format!("/chats/chat-1/agents/{agent_id}/interrupt"))).await;
    assert_eq!(stopped.status, 200, "{:?}", stopped.json());
    assert_eq!(
        *heard.lock().unwrap(),
        [
            "answer:chat-1:private-run:private-question:Staging",
            "steer:chat-1:private-run:Keep the old table",
            "stop:chat-1:private-run",
        ]
    );
}

/// What a host announces follows what it can do: nothing here resumes a workflow.
#[tokio::test]
async fn a_host_announces_the_agent_grants_its_service_answers() {
    let service = progress(&Heard::default());
    let app = host(&service, &["agents:read"]).await;
    let server = app.get("/server").await.json().unwrap();
    let offered = strings(server.get("serverCapabilities"));
    for grant in [
        "agents:read",
        "agents:worktrees",
        "agents:background-v1",
        "agents:control-v1",
        "agents:questions-v1",
        "agents:acceptance-v1",
        "agents:custom-v1",
        "agents:usage-v1",
        "agents:watchdog-v1",
        "agents:workflows-v1",
    ] {
        assert!(offered.contains(&grant.to_owned()), "{grant} in {offered:?}");
    }
    assert!(!offered.contains(&"agents:workflow-resume-v1".to_owned()));
    assert!(strings(server.get("features")).contains(&"chat-agent-interrupt-v1".to_owned()));
    let resume = app.send(App::authed("POST", "/chats/chat-1/workflows/workflow-1/resume")).await;
    assert_eq!(resume.status, 404);

    let bare = ChatProgressService::from_ports(ChatProgressPorts {
        instance_id: "instance-1".to_owned(),
        authorize: Arc::new(|_, chat_id, _| {
            Box::pin(async move { Ok(AuthorizedProgressChat { id: chat_id, latest_generation_id: None }) })
        }),
        app_controls_enabled: None,
        read_todo: Arc::new(|_| Box::pin(async { Ok(Value::Null) })),
        events: Arc::new(ChatProgressEvents::new()),
        now: Arc::new(|| 1000.0),
    });
    assert_eq!(served_progress(&bare), [Capability::TasksRead]);
}

/// `parseAidenRemoteAgentSteerRequest`: 8,000 UTF-16 units after the terminal controls are gone.
#[tokio::test]
async fn agent_text_keeps_emoji_and_drops_terminal_controls() {
    let heard = Heard::default();
    let app = host(&progress(&heard), &["agents:read", "agents:background-v1", "agents:control-v1"]).await;
    let agent_id = text(&first_agent(&app.get("/chats/chat-1/agents").await), "agentId").to_owned();
    let steer = |instruction: String| {
        App::authed("POST", &format!("/chats/chat-1/agents/{agent_id}/steer"))
            .json(&json!({"instruction": instruction.as_str()}))
    };
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    let sent = app.send(steer(format!("Ask {family}\r\n\u{1b}[31mnow\u{1b}[0m\u{7}"))).await;
    assert_eq!(sent.status, 200, "{:?}", sent.json());
    assert_eq!(heard.lock().unwrap().last().unwrap(), &format!("steer:chat-1:private-run:Ask {family}\nnow "));
    assert_eq!(app.send(steer("a".repeat(8_000))).await.status, 200);
    let sent = heard.lock().unwrap().len();
    for refused in ["a".repeat(8_001), "\u{1f600}".repeat(4_001), "nul\0".to_owned(), "\u{1b}[31m \u{200b}".to_owned()]
    {
        let reply = app.send(steer(refused)).await;
        assert_eq!((reply.status, error_code(&reply).as_str()), (400, "invalid_request"));
    }
    assert_eq!(heard.lock().unwrap().len(), sent);
}

/// The Add provider button follows the wired service, not a flag beside it.
#[tokio::test]
async fn provider_creation_is_announced_while_it_is_served() {
    for providers in [true, false] {
        let app = App::new(Options {
            v3: true,
            providers,
            extend: Some(Box::new(|extensions| extensions.features = None)),
            ..Options::with(&["server:read"])
        })
        .await;
        let server = app.get("/server").await.json().unwrap();
        let announced = strings(server.get("features")).contains(&"providers-create-v1".to_owned());
        assert_eq!(announced, providers);
    }
}

async fn pair(app: &App, peer: Ipv4Addr, forwarded: &str) -> u16 {
    let mut request = App::anon("POST", "/pairing/exchange")
        .header("x-forwarded-for", forwarded)
        .json(&json!({"secret": "x".repeat(43).as_str(), "deviceName": "Phone", "deviceType": "iphone"}));
    request.peer = Some(IpAddr::V4(peer));
    request.tailscale = true;
    app.send(request).await.status
}

/// Behind Tailscale Serve every tailnet peer has its own pairing budget, and only the proxy may
/// name a peer.
#[tokio::test]
async fn the_pairing_exchange_budgets_each_tailnet_peer() {
    let app = App::new(Options::default()).await;
    app.open_pairing();
    let mut tries = 0;
    while pair(&app, Ipv4Addr::LOCALHOST, "198.51.100.7").await != 429 {
        tries += 1;
        assert!(tries < 50, "one peer reaches its own limit");
    }
    assert_ne!(pair(&app, Ipv4Addr::LOCALHOST, "198.51.100.8").await, 429, "another tailnet device can still pair");

    let app = App::new(Options::default()).await;
    app.open_pairing();
    let mut statuses = Vec::new();
    for index in 0..=tries {
        statuses.push(pair(&app, Ipv4Addr::new(192, 0, 2, 4), &format!("203.0.113.{index}")).await);
    }
    assert_eq!(statuses.last(), Some(&429), "a direct peer cannot rename itself: {statuses:?}");
}
