//! port-of: main/services/aiden-remote-router.test.ts
//!
//! The revision 75 case of main #1129, against the real card service and commit handler.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_app_proposals::{
    AppProposalService, CommitResult, CreateProposal, CreatedProposal, DetailRow, NoProposalEvents, ProposalKind,
    ProposalStore, StoredAppProposal,
};
use aiden_json::{Object, Value, json};
use aiden_remote_host::HostResult;
use aiden_remote_host::app_proposals::{ProposalHost, RemoteAppProposals};
use aiden_remote_host::state::DeviceType;
use pretty_assertions::assert_eq;

use crate::support::{App, FakeAppControls, Options, error_code};

const PHONE: &[&str] = &[
    "server:read",
    "chat:read",
    "chat:write",
    "workspace:manage",
    "app-controls:read",
    "app-proposals:read",
    "app-controls:respond",
];

#[derive(Default)]
struct MemoryStore(Mutex<Vec<StoredAppProposal>>);

impl ProposalStore for MemoryStore {
    fn load(&self) -> Result<Vec<StoredAppProposal>, String> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn save(&self, items: &[StoredAppProposal]) -> Result<(), String> {
        *self.0.lock().unwrap() = items.to_vec();
        Ok(())
    }
}

/// `chat-1` as the computer stores it.
struct Host(Object);

impl ProposalHost for Host {
    fn remote_controls_enabled(&self) -> bool {
        true
    }
    fn app_control_enabled(&self) -> bool {
        true
    }
    fn chat(&self, chat_id: &str) -> HostResult<Option<Object>> {
        Ok((chat_id == "chat-1").then(|| self.0.clone()))
    }
    fn eligible_now(&self, _kind: ProposalKind, _payload: &Value) -> bool {
        true
    }
}

pub(crate) struct Cards {
    pub(crate) remote: Arc<RemoteAppProposals>,
    card: CreatedProposal,
    commits: Arc<AtomicUsize>,
}

pub(crate) fn spending_card() -> Cards {
    let service = Arc::new(AppProposalService::new(
        Arc::new(MemoryStore::default()),
        Arc::new(NoProposalEvents),
        Arc::new(aiden_core::FakeClock::new(5_000)),
        Arc::new(aiden_core::RandomIds),
    ));
    let commits = Arc::<AtomicUsize>::default();
    let counted = Arc::clone(&commits);
    service.register(
        ProposalKind::SystemSpending,
        Arc::new(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(CommitResult::new("Saved."))
        }),
    );
    let mut input = CreateProposal::new(
        "chat-1",
        ProposalKind::SystemSpending,
        "Update Spending Limits",
        "Save limits.",
        json!({ "dailyUsd": 10 }),
    );
    input.workspace_id = Some("workspace-1".to_owned());
    input.details = vec![DetailRow::new("Cap", "$10")];
    input.remote_supported = true;
    let card = service.create(input).unwrap();
    let chat = json!({ "id": "chat-1", "workspaceId": "workspace-1", "messages": [message(&card)] });
    let remote = RemoteAppProposals::new(service, Arc::new(Host(chat.as_object().unwrap().clone())));
    Cards { remote, card, commits }
}

fn message(card: &CreatedProposal) -> Value {
    json!({
        "id": "message-card", "role": "assistant", "content": "Review below.", "createdAt": 4_000.0,
        "appProposals": [card.reference.to_value()],
    })
}

/// A device on a computer that serves `cards`, whose person allowed chat controls or not.
async fn app(device_type: DeviceType, grants: &[&'static str], cards: Option<&Cards>, allowed: bool) -> App {
    let controls = Arc::new(FakeAppControls::default());
    controls.enabled.store(allowed, Ordering::SeqCst);
    let remote = cards.map(|cards| Arc::clone(&cards.remote));
    let app = App::new(Options {
        device_type,
        accepts_progress: true,
        extend: Some(Box::new(move |extensions| {
            extensions.app_controls = Some(controls);
            extensions.app_controls_enabled = allowed;
            extensions.app_proposals = remote;
        })),
        ..Options::with(grants)
    })
    .await;
    if let Some(cards) = cards {
        let meta = aiden_chats::AppendMeta { auto_title: false, ..Default::default() };
        app.store.append_message("chat-1", &message(&cards.card), meta).unwrap();
    }
    app
}

fn last_message(chat: &Value) -> &Value {
    chat.get("messages").and_then(Value::as_array).unwrap().last().unwrap()
}

/// ts: revision 75: /chats/{chatId}/proposals/{proposalId} gates app-proposals:read and preserves rev 32–74 plain-text fallback
#[tokio::test]
async fn older_phones_read_a_proposal_as_text_and_phones_that_asked_for_cards_open_and_answer_it() {
    let cards = spending_card();
    let path = format!("/chats/chat-1/proposals/{}", cards.card.view.id);
    let approve = || {
        let body = json!({ "decision": "approve", "digest": cards.card.view.digest.as_str() });
        App::authed("POST", &path).json(&body)
    };
    let older = ["server:read", "chat:read", "app-controls:read", "app-controls:respond"];
    let phone = app(DeviceType::Iphone, &older, Some(&cards), true).await;
    let chat = phone.get("/chats/chat-1").await;
    assert_eq!(chat.status, 200);
    let chat = chat.json().unwrap();
    assert!(last_message(&chat).get("appProposals").is_none());
    let text = last_message(&chat).get("text").and_then(Value::as_str).unwrap();
    assert!(text.starts_with("Review below.") && text.contains(&cards.card.reference.fallback), "{text}");
    for refused in [phone.get(&path).await, phone.send(approve()).await] {
        assert_eq!((refused.status, error_code(&refused).as_str()), (403, "capability_denied"));
    }

    let phone = app(DeviceType::Android, PHONE, Some(&cards), true).await;
    let chat = phone.get("/chats/chat-1").await.json().unwrap();
    assert_eq!(last_message(&chat).get("text").and_then(Value::as_str), Some("Review below."));
    let listed = last_message(&chat).get("appProposals").and_then(Value::as_array).unwrap();
    assert_eq!(listed, &vec![cards.card.reference.to_value()]);
    let read = phone.get(&path).await;
    assert_eq!(read.status, 200);
    assert_eq!(read.json().unwrap().get("remoteSupported"), Some(&Value::Bool(true)));
    assert_eq!(phone.get(&format!("{path}?full=1")).await.status, 400);
    assert_eq!(phone.get("/chats/chat-1/proposals/prop_missing").await.status, 404);
    assert_eq!(cards.commits.load(Ordering::SeqCst), 0);
    let settled = phone.send(approve()).await;
    assert_eq!(settled.status, 200);
    assert_eq!(settled.json().unwrap().get("status").and_then(Value::as_str), Some("approved"));
    assert_eq!(cards.commits.load(Ordering::SeqCst), 1);

    let desktop = app(DeviceType::Mac, &["server:read", "chat:read", "app-controls:read"], Some(&cards), true).await;
    let ask = App::authed("POST", "/device/capabilities").json(&json!({ "accepts": ["app-proposals:read"] }));
    assert_eq!(desktop.send(ask).await.status, 403);
}

/// rust-only: a card needs every read grant and the grant to answer
#[tokio::test]
async fn a_card_needs_every_read_grant_and_the_grant_to_answer() {
    let cards = spending_card();
    let path = format!("/chats/chat-1/proposals/{}", cards.card.view.id);
    for (missing, read) in [
        ("chat:read", 403),
        ("app-controls:read", 403),
        ("app-proposals:read", 403),
        ("app-controls:respond", 200),
        ("workspace:manage", 200),
    ] {
        let grants: Vec<_> = PHONE.iter().copied().filter(|grant| *grant != missing).collect();
        let phone = app(DeviceType::Iphone, &grants, Some(&cards), true).await;
        assert_eq!(phone.get(&path).await.status, read, "{missing}");
        let body = json!({ "decision": "approve", "digest": cards.card.view.digest.as_str() });
        assert_eq!(phone.send(App::authed("POST", &path).json(&body)).await.status, 403, "{missing}");
    }
    assert_eq!(cards.commits.load(Ordering::SeqCst), 0);
}

/// rust-only: only a phone may ask for cards and only while the computer allows chat controls
#[tokio::test]
async fn only_a_phone_may_ask_for_cards_and_only_while_the_computer_allows_chat_controls() {
    let cards = spending_card();
    for (device_type, wired, allowed, status, message) in [
        (DeviceType::Iphone, true, true, 200, ""),
        (DeviceType::Android, true, true, 200, ""),
        (DeviceType::Mac, true, true, 403, "App proposals are for paired phones."),
        (DeviceType::Linux, true, true, 403, "App proposals are for paired phones."),
        (DeviceType::Iphone, false, true, 404, "Chat proposals are unavailable on this Aiden installation."),
        (
            DeviceType::Iphone,
            true,
            false,
            403,
            "Allow paired-device chat controls in Aiden Agent on your computer first.",
        ),
    ] {
        let case = format!("{device_type:?} wired={wired} allowed={allowed}");
        let app = app(device_type, &["server:read", "chat:read"], wired.then_some(&cards), allowed).await;
        let server = app.get("/server").await.json().unwrap();
        let offered = server.get("serverCapabilities").and_then(Value::as_array).unwrap();
        // As on main, a phone hears of the grant while cards are served; asking for it is what is refused.
        let phone = !matches!(device_type, DeviceType::Mac | DeviceType::Linux);
        assert_eq!(offered.contains(&"app-proposals:read".into()), wired && phone, "{case}");
        // Phones ask for it on purpose: the features list never names it.
        assert!(!server.get("features").and_then(Value::as_array).unwrap().contains(&"app-proposals:read".into()));
        let ask = App::authed("POST", "/device/capabilities").json(&json!({ "accepts": ["app-proposals:read"] }));
        let reply = app.send(ask).await;
        assert_eq!(reply.status, status, "{case}");
        if status != 200 {
            let body = aiden_json::to_string(&reply.json().unwrap());
            assert!(body.contains(message), "{case}: {body}");
        }
    }
}
