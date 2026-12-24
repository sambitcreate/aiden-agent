//! rust-only: the cases of `main/services/aiden-remote-app-proposals.test.ts` as of main #1129.
//!
//! App Proposal cards as a paired phone reaches them: chat ownership, grants, what a phone may see,
//! and that it can never approve more than the computer lets it, whatever the stored card says.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_app_proposals::{
    AppProposalService, CommitResult, CreateProposal, CreatedProposal, Decision, DetailRow, NoProposalEvents,
    ProposalKind, ProposalStore, ProposalView, RespondOptions, ScopeInput, SecretField, StoredAppProposal,
};
use aiden_core::{FakeClock, RandomIds};
use aiden_json::{Object, Value, json};
use aiden_remote_host::app_proposals::{
    CardAccess, CardAuthority, ProposalHost, RemoteAppProposals, approval_capabilities, parse_remote_decision,
    sanitize_for_remote,
};
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::Capability;
use pretty_assertions::assert_eq;

const SECRET: &str = "bsa_live_secret_1234567890";
const PHONE: &[Capability] = &[
    Capability::ChatRead,
    Capability::ChatWrite,
    Capability::WorkspaceManage,
    Capability::AppControlsRead,
    Capability::AppProposalsRead,
    Capability::AppControlsRespond,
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

type Eligible = Box<dyn Fn() -> bool + Send + Sync>;

/// The app behind the cards: `chat-1` shows the cards the test put in it.
struct Host {
    remote: AtomicBool,
    policy: AtomicBool,
    chats: Mutex<Vec<(String, Value)>>,
    eligible: Mutex<Eligible>,
}

impl ProposalHost for Host {
    fn remote_controls_enabled(&self) -> bool {
        self.remote.load(Ordering::SeqCst)
    }
    fn app_control_enabled(&self) -> bool {
        self.policy.load(Ordering::SeqCst)
    }
    fn chat(&self, chat_id: &str) -> HostResult<Option<Object>> {
        let chats = self.chats.lock().unwrap();
        Ok(chats.iter().find(|(id, _)| id == chat_id).and_then(|(_, chat)| chat.as_object().cloned()))
    }
    fn eligible_now(&self, _kind: ProposalKind, _payload: &Value) -> bool {
        (self.eligible.lock().unwrap())()
    }
}

struct Fixture {
    store: Arc<MemoryStore>,
    service: Arc<AppProposalService>,
    host: Arc<Host>,
    remote: Arc<RemoteAppProposals>,
    /// Commits that ran.
    commits: Arc<AtomicUsize>,
    /// The key the last commit was given.
    typed: Arc<Mutex<Option<String>>>,
    /// The next commit fails with the typed key and a path in its error.
    leaks: Arc<AtomicBool>,
}

impl Fixture {
    fn new(store: Arc<MemoryStore>) -> Self {
        let service = Arc::new(AppProposalService::new(
            Arc::clone(&store) as Arc<dyn ProposalStore>,
            Arc::new(NoProposalEvents),
            Arc::new(FakeClock::new(1_760_000_000_000)),
            Arc::new(RandomIds),
        ));
        let commits = Arc::<AtomicUsize>::default();
        let typed = Arc::<Mutex<Option<String>>>::default();
        let leaks = Arc::<AtomicBool>::default();
        for kind in [ProposalKind::SystemWebSearch, ProposalKind::WorkspaceAdd, ProposalKind::HookPropose] {
            let (commits, typed, leaks) = (Arc::clone(&commits), Arc::clone(&typed), Arc::clone(&leaks));
            service.register(
                kind,
                Arc::new(move |context| {
                    let key = context.secrets.filled("apiKey").map(str::to_owned);
                    if leaks.load(Ordering::SeqCst) {
                        let key = key.unwrap_or_default();
                        return Err(format!("Upstream rejected {key} at /Users/alice/secret.json"));
                    }
                    commits.fetch_add(1, Ordering::SeqCst);
                    *typed.lock().unwrap() = key;
                    Ok(CommitResult::new("Saved Web Search key."))
                }),
            );
        }
        let host = Arc::new(Host {
            remote: AtomicBool::new(true),
            policy: AtomicBool::new(true),
            chats: Mutex::default(),
            eligible: Mutex::new(Box::new(|| true)),
        });
        let remote = RemoteAppProposals::new(Arc::clone(&service), Arc::clone(&host) as Arc<dyn ProposalHost>);
        Self { store, service, host, remote, commits, typed, leaks }
    }

    fn eligible(&self, rule: impl Fn() -> bool + Send + Sync + 'static) {
        *self.host.eligible.lock().unwrap() = Box::new(rule);
    }

    fn commits(&self) -> usize {
        self.commits.load(Ordering::SeqCst)
    }

    /// Puts `chat` in place of the chat with its id.
    fn chat(&self, chat: Value) {
        let id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();
        let mut chats = self.host.chats.lock().unwrap();
        chats.retain(|(known, _)| *known != id);
        chats.push((id, chat));
    }

    fn create(&self, kind: ProposalKind, payload: Value, change: impl FnOnce(&mut CreateProposal)) -> CreatedProposal {
        let mut input = CreateProposal::new("chat-1", kind, "Configure", "Change it.", payload);
        input.workspace_id = Some("ws-1".to_owned());
        input.remote_supported = true;
        change(&mut input);
        self.service.create(input).unwrap()
    }

    /// A card `chat-1` shows.
    fn shown(&self, kind: ProposalKind, payload: Value, change: impl FnOnce(&mut CreateProposal)) -> CreatedProposal {
        let card = self.create(kind, payload, change);
        self.chat(chat_showing("chat-1", Some("ws-1"), &[&card]));
        card
    }

    async fn get(&self, authority: &CardAuthority, chat: &str, card: &CreatedProposal) -> HostResult<Value> {
        self.remote.get(authority, chat, &card.view.id).await
    }

    async fn answer(&self, authority: &CardAuthority, card: &CreatedProposal, body: Value) -> HostResult<Value> {
        self.remote.respond(authority, "chat-1", &card.view.id, body).await
    }
}

fn fixture() -> Fixture {
    Fixture::new(Arc::default())
}

fn chat_showing(id: &str, workspace: Option<&str>, cards: &[&CreatedProposal]) -> Value {
    let cards: Vec<Value> = cards.iter().map(|card| card.reference.to_value()).collect();
    let mut chat = json!({ "id": id, "messages": [{ "role": "assistant", "appProposals": cards }] });
    if let Some(workspace) = workspace {
        chat.as_object_mut().unwrap().insert("workspaceId", workspace.into());
    }
    chat
}

fn device(capabilities: &[Capability]) -> CardAuthority {
    CardAuthority {
        device_id: "iphone-1".to_owned(),
        capabilities: capabilities.to_vec(),
        current: Arc::new(|| true),
        authorize: Arc::new(|_| Box::pin(async { Ok(()) })),
    }
}

fn without(missing: Capability) -> CardAuthority {
    device(&PHONE.iter().copied().filter(|held| *held != missing).collect::<Vec<_>>())
}

fn answer(card: &CreatedProposal, decision: &str) -> Value {
    json!({ "decision": decision, "digest": card.view.digest.as_str() })
}

fn approve_with_key(card: &CreatedProposal) -> Value {
    json!({ "decision": "approve", "digest": card.view.digest.as_str(), "secrets": { "apiKey": SECRET } })
}

fn brave_key(input: &mut CreateProposal) {
    input.details = vec![DetailRow::new("Provider", "Brave")];
    input.secret_fields = vec![SecretField::required("apiKey", "Brave API Key")];
}

fn refused(result: HostResult<Value>, status: u16, text: &str) {
    let error = result.expect_err(text).as_service_error();
    assert_eq!(error.status, status, "{}", error.message);
    assert!(error.message.contains(text), "{}", error.message);
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn on_computer_only(view: &Value) {
    assert_eq!(view.get("remoteSupported"), Some(&Value::Bool(false)));
    assert!(view.get("secretFields").is_none());
}

/// rust-only: a card is reached only through the ordinary chat and workspace that show it
#[tokio::test]
async fn a_card_is_reached_only_through_the_ordinary_chat_and_workspace_that_show_it() {
    let f = fixture();
    let phone = device(PHONE);
    let card = f.shown(ProposalKind::SystemWebSearch, json!({ "providerId": "brave" }), brave_key);
    let unshown = f.create(ProposalKind::SystemWebSearch, json!({ "providerId": "exa" }), brave_key);
    let mut bot = chat_showing("bot-chat", Some("ws-1"), &[&card]);
    bot.as_object_mut().unwrap().insert("botId", "bot-1".into());
    f.chat(bot);
    f.chat(chat_showing("chat-other", Some("ws-1"), &[&card]));

    assert_eq!(text(&f.get(&phone, "chat-1", &card).await.unwrap(), "status"), Some("pending"));
    for chat in ["chat-other", "bot-chat", "chat-missing"] {
        refused(f.get(&phone, chat, &card).await, 404, "unavailable");
    }
    refused(f.get(&phone, "chat-1", &unshown).await, 404, "unavailable");
    // A chat that lost or changed its workspace no longer owns the card.
    for workspace in [None, Some("ws-2")] {
        f.chat(chat_showing("chat-1", workspace, &[&card]));
        refused(f.get(&phone, "chat-1", &card).await, 404, "unavailable");
        refused(f.answer(&phone, &card, approve_with_key(&card)).await, 404, "unavailable");
    }
    assert_eq!(f.commits(), 0);
}

/// rust-only: reading and answering each need their own grants
#[tokio::test]
async fn reading_and_answering_each_need_their_own_grants() {
    let f = fixture();
    let card = f.shown(ProposalKind::SystemWebSearch, json!({ "providerId": "brave" }), brave_key);
    for missing in [Capability::AppControlsRead, Capability::AppProposalsRead] {
        refused(f.get(&without(missing), "chat-1", &card).await, 403, "permission to read");
        refused(f.answer(&without(missing), &card, approve_with_key(&card)).await, 403, "permission to read");
    }
    let reader = without(Capability::AppControlsRespond);
    f.get(&reader, "chat-1", &card).await.unwrap();
    refused(f.answer(&reader, &card, approve_with_key(&card)).await, 403, "permission to respond");
    for missing in [Capability::WorkspaceManage, Capability::ChatWrite] {
        refused(f.answer(&without(missing), &card, approve_with_key(&card)).await, 403, missing.as_str());
    }
    // The chat's own rules still apply: losing write access after the card was read stops the change.
    let read_only = CardAuthority {
        authorize: Arc::new(|access| {
            Box::pin(async move {
                if access == CardAccess::Write { Err(HostError::msg("no write access")) } else { Ok(()) }
            })
        }),
        ..device(PHONE)
    };
    assert!(f.answer(&read_only, &card, approve_with_key(&card)).await.is_err());
    // As does a device removed meanwhile.
    let removed = CardAuthority { current: Arc::new(|| false), ..device(PHONE) };
    assert!(f.answer(&removed, &card, approve_with_key(&card)).await.is_err());
    assert_eq!(f.commits(), 0);
}

/// rust-only: a phone never sees this computers paths commands or addresses
#[tokio::test]
async fn a_phone_never_sees_this_computers_paths_commands_or_addresses() {
    let f = fixture();
    let phone = device(PHONE);
    // Stored as if phones could approve it: the kind decides, not the file.
    let card = f.shown(ProposalKind::WorkspaceAdd, json!({ "folderPath": "/Users/alice/private/repo" }), |input| {
        input.details = vec![
            DetailRow::new("Name", "SecretRepo"),
            DetailRow::new("Folder", "/Users/alice/private/repo"),
            DetailRow::new("Note", "copied from /Users/alice/private"),
        ];
    });
    f.store.0.lock().unwrap()[0].remote_supported = Some(true);
    let reopened = Fixture::new(Arc::clone(&f.store));
    reopened.chat(chat_showing("chat-1", Some("ws-1"), &[&card]));
    let view = reopened.get(&phone, "chat-1", &card).await.unwrap();
    on_computer_only(&view);
    let shown = aiden_json::to_string(&view);
    assert!(shown.contains("SecretRepo") && !shown.contains("/Users/alice"), "{shown}");
    refused(
        reopened.answer(&phone, &card, answer(&card, "approve")).await,
        403,
        "Finish this approval on your computer",
    );

    // A card it may approve still hides a path and a credential in an address.
    let search = f.shown(ProposalKind::SystemWebSearch, json!({ "providerId": "brave" }), |input| {
        input.details = vec![
            DetailRow::new("Docs", "https://alice:hunter2@example.com/help"),
            DetailRow::new("From", "read /Users/alice/notes.txt"),
        ];
    });
    let shown = aiden_json::to_string(&f.get(&phone, "chat-1", &search).await.unwrap());
    assert!(!shown.contains("hunter2") && !shown.contains("/Users/alice"), "{shown}");
}

/// rust-only: turning off paired controls or app control closes every card
#[tokio::test]
async fn turning_off_paired_controls_or_app_control_closes_every_card() {
    let f = fixture();
    let phone = device(PHONE);
    let card = f.shown(ProposalKind::SystemWebSearch, json!({ "providerId": "brave" }), brave_key);
    for (switch, message) in
        [(&f.host.policy, "App control is turned off"), (&f.host.remote, "Allow paired-device chat controls")]
    {
        switch.store(false, Ordering::SeqCst);
        refused(f.get(&phone, "chat-1", &card).await, 403, message);
        refused(f.answer(&phone, &card, approve_with_key(&card)).await, 403, message);
        refused(f.answer(&phone, &card, answer(&card, "decline")).await, 403, message);
        switch.store(true, Ordering::SeqCst);
    }
    assert_eq!(f.commits(), 0);
}

/// rust-only: a decision with anything unexpected in it is refused without repeating it
#[tokio::test]
async fn a_decision_with_anything_unexpected_in_it_is_refused_without_repeating_it() {
    let f = fixture();
    let phone = device(PHONE);
    let card = f.shown(ProposalKind::SystemWebSearch, json!({ "providerId": "brave" }), brave_key);
    let digest = card.view.digest.as_str();
    let with = |key: &str, value: Value| {
        let mut body = answer(&card, "approve");
        body.as_object_mut().unwrap().insert(key, value);
        body
    };
    let many: Vec<String> = (0..64).map(|index| format!("\"key{index}\":\"v\"")).collect();
    let many = aiden_json::parse(&format!("{{{}}}", many.join(","))).unwrap();
    for (body, message) in [
        (with("extra", true.into()), "Unsupported decision field"),
        (with("secrets", json!({ "__proto__": "evil-value" })), "Invalid secret field"),
        (with("secrets", json!({ "constructor": "evil-value" })), "Invalid secret field"),
        (with("secrets", json!({ "apiKey": 7 })), "Invalid secret field"),
        (with("secrets", json!(["evil-value"])), "Invalid secrets"),
        (with("secrets", many), "Too many secret fields"),
        (with("scopeId", "../evil-value".into()), "Invalid proposal scope"),
        (with("digest", digest.to_uppercase().into()), "Invalid proposal digest"),
        (with("digest", "0".into()), "Invalid proposal digest"),
        (with("decision", "maybe".into()), "Invalid proposal decision"),
        (json!("approve"), "Invalid proposal decision"),
    ] {
        let error = f.answer(&phone, &card, body).await.unwrap_err().as_service_error();
        assert_eq!(error.status, 400, "{}", error.message);
        assert!(error.message.contains(message) && !error.message.contains("evil"), "{}", error.message);
    }
    // A well-formed digest of something else approves nothing.
    refused(
        f.answer(&phone, &card, with("digest", "0".repeat(64).into())).await,
        409,
        "changed or was already settled",
    );
    assert_eq!(f.commits(), 0);
}

/// rust-only: a phone declines any card but approves only what it may
#[tokio::test]
async fn a_phone_declines_any_card_but_approves_only_what_it_may() {
    let f = fixture();
    let phone = device(PHONE);
    let hook = f.shown(ProposalKind::HookPropose, json!({ "command": "echo hi" }), |input| {
        input.details = vec![DetailRow::new("Command", "echo hi")];
    });
    refused(f.answer(&phone, &hook, answer(&hook, "approve")).await, 403, "Finish this approval on your computer");
    let declined = f.answer(&phone, &hook, answer(&hook, "decline")).await.unwrap();
    assert_eq!(text(&declined, "status"), Some("declined"));

    let card = f.shown(ProposalKind::SystemWebSearch, json!({ "providerId": "brave" }), brave_key);
    f.leaks.store(true, Ordering::SeqCst);
    let error = f.answer(&phone, &card, approve_with_key(&card)).await.unwrap_err().as_service_error();
    assert!(error.message.contains("Upstream rejected"), "{}", error.message);
    assert!(!error.message.contains("bsa_live_secret") && !error.message.contains("/Users/alice"), "{}", error.message);
    f.leaks.store(false, Ordering::SeqCst);

    let approved = f.answer(&phone, &card, approve_with_key(&card)).await.unwrap();
    assert_eq!(text(&approved, "status"), Some("approved"));
    assert_eq!(f.typed.lock().unwrap().as_deref(), Some(SECRET));
    let stored = aiden_json::to_string(&aiden_json::to_value(&f.store.load().unwrap()).unwrap());
    assert!(!stored.contains("bsa_live_secret"));
    assert_eq!(f.commits(), 1);
}

/// rust-only: a custom search address is approved only on the computer however the card is stored
#[tokio::test]
async fn a_custom_search_address_is_approved_only_on_the_computer_however_the_card_is_stored() {
    let f = fixture();
    let phone = device(PHONE);
    let payload = json!({ "providerId": "searxng", "endpoint": "http://127.0.0.1:8888", "setActiveProvider": true });
    // No "Endpoint" row: the pinned change decides, not the rows.
    let card = f.create(ProposalKind::SystemWebSearch, payload, |input| {
        input.details = vec![DetailRow::new("Provider", "SearXNG (searxng)")];
        input.secret_fields = vec![SecretField::optional("apiKey", "SearXNG API Key")];
    });
    assert_eq!(card.view.remote_supported, Some(false));

    f.store.0.lock().unwrap()[0].remote_supported = Some(true);
    let reopened = Fixture::new(Arc::clone(&f.store));
    reopened.chat(chat_showing("chat-1", Some("ws-1"), &[&card]));
    on_computer_only(&reopened.get(&phone, "chat-1", &card).await.unwrap());
    refused(
        reopened.answer(&phone, &card, answer(&card, "approve")).await,
        403,
        "Finish this approval on your computer",
    );
    // The service refuses it too, whoever asks on a phone's behalf.
    let here = || true;
    let approve = || Decision::approve(&card.view.id, &card.view.digest);
    let remote = RespondOptions::local(here).remote().in_chat("chat-1", Some("ws-1"));
    let error = reopened.service.respond(approve(), remote).unwrap_err();
    assert!(error.message.contains("must be confirmed on your desktop"), "{}", error.message);
    assert_eq!(reopened.commits(), 0);
    reopened.service.respond(approve(), RespondOptions::local(here).in_chat("chat-1", Some("ws-1"))).unwrap();
    assert_eq!(reopened.commits(), 1);
}

/// rust-only: a phones approval follows the settings as they are now and a retry gets the receipt
#[tokio::test]
async fn a_phones_approval_follows_the_settings_as_they_are_now_and_a_retry_gets_the_receipt() {
    let f = fixture();
    let phone = device(PHONE);
    let card = f.shown(ProposalKind::SystemWebSearch, json!({ "providerId": "firecrawl" }), brave_key);
    f.eligible(|| false);
    on_computer_only(&f.get(&phone, "chat-1", &card).await.unwrap());
    refused(f.answer(&phone, &card, approve_with_key(&card)).await, 403, "Finish this approval on your computer");
    assert_eq!(f.commits(), 0);

    f.eligible(|| true);
    let view = f.get(&phone, "chat-1", &card).await.unwrap();
    assert_eq!(view.get("remoteSupported"), Some(&Value::Bool(true)));
    let first = f.answer(&phone, &card, approve_with_key(&card)).await.unwrap();
    assert_eq!(text(&first, "status"), Some("approved"));
    f.eligible(|| false);
    let retried = f.answer(&phone, &card, approve_with_key(&card)).await.unwrap();
    assert_eq!(
        (text(&retried, "status"), text(&retried, "outcomeMessage")),
        (Some("approved"), text(&first, "outcomeMessage"))
    );
    assert_eq!(f.commits(), 1);

    // The computer answers while the phone's approval is checked: the phone gets that receipt.
    let raced = f.shown(ProposalKind::SystemWebSearch, json!({ "providerId": "brave", "enabled": true }), |_| {});
    let (service, id, digest) = (Arc::clone(&f.service), raced.view.id.clone(), raced.view.digest.clone());
    f.eligible(move || {
        let here = || true;
        let options = RespondOptions::local(here).in_chat("chat-1", Some("ws-1"));
        service.respond(Decision::approve(&id, &digest), options).unwrap();
        false
    });
    let receipt = f.answer(&phone, &raced, answer(&raced, "approve")).await.unwrap();
    assert_eq!(text(&receipt, "status"), Some("approved"));
    assert_eq!(f.commits(), 2);
}

/// rust-only: a phone approves the narrower scope it picked by that scopes digest
#[tokio::test]
async fn a_phone_approves_the_narrower_scope_it_picked_by_that_scopes_digest() {
    let f = fixture();
    let phone = device(PHONE);
    let card = f.shown(ProposalKind::SystemWebSearch, json!({ "providerId": "brave" }), |input| {
        input.scope_options = vec![
            ScopeInput::new("all", "Everywhere", json!({ "providerId": "brave" })),
            ScopeInput::new("off", "Only save it", json!({ "providerId": "brave", "enabled": false })),
        ];
    });
    let scope = card.view.scope_options.iter().find(|scope| scope.id == "off").unwrap();
    let body = |digest: &str| json!({ "decision": "approve", "digest": digest, "scopeId": "off" });
    if scope.digest != card.view.digest {
        refused(f.answer(&phone, &card, body(&card.view.digest)).await, 409, "changed or was already settled");
    }
    let approved = f.answer(&phone, &card, body(&scope.digest)).await.unwrap();
    assert_eq!(text(&approved, "status"), Some("approved"));
    assert_eq!(f.commits(), 1);
}

/// rust-only: a phone sees a messages cards in an ordinary chat even when it is stored with an empty bot
#[tokio::test]
async fn a_phone_sees_a_messages_cards_in_an_ordinary_chat_even_when_it_is_stored_with_an_empty_bot() {
    let f = fixture();
    let card = f.shown(ProposalKind::SystemSpending, json!({ "chatUsd": 5 }), |_| {});
    for (bot, shown) in
        [(None, true), (Some(json!("")), true), (Some(json!(null)), true), (Some(json!("bot-1")), false)]
    {
        let mut chat = chat_showing("chat-1", Some("ws-1"), &[&card]).as_object().cloned().unwrap();
        if let Some(bot) = bot.clone() {
            chat.insert("botId", bot);
        }
        let message = chat.get("messages").and_then(|all| all.as_array()?.first()?.as_object().cloned()).unwrap();
        let projected = aiden_remote_host::chats::project_message(&chat, &message);
        assert_eq!(projected.contains_key("appProposals"), shown, "{bot:?}");
    }
}

/// rust-only: the shared fixture and schema name the cards this app makes
#[test]
fn the_shared_fixture_and_schema_name_the_cards_this_app_makes() {
    let file = |relative: &str| {
        aiden_json::parse(&aiden_testkit::repo_file(&format!("protocol/aiden-remote/v1/{relative}"))).unwrap()
    };
    let at = |value: &Value, path: &[&str]| {
        path.iter().fold(value.clone(), |value, key| value.get(key).cloned().expect("the path"))
    };
    let fixture = at(&file("fixtures/contract.json"), &["appProposals"]);
    for (key, approvable) in [("view", true), ("settledView", true), ("hostOnlyView", false)] {
        let shared = at(&fixture, &[key]);
        let view: ProposalView = aiden_json::from_value(shared.clone()).unwrap();
        let shown = aiden_json::to_value(&sanitize_for_remote(view)).unwrap();
        assert_eq!(shown.get("remoteSupported"), Some(&Value::Bool(approvable)), "{key}");
        if approvable {
            assert_eq!(shown, shared, "{key}");
        } else {
            assert!(!aiden_json::to_string(&shown).contains("echo ok"), "the command stays on the computer");
        }
    }
    let decision = parse_remote_decision("proposal_fixture_01", &at(&fixture, &["decision"])).unwrap();
    assert!(decision.approve);
    assert!(aiden_app_proposals::parse_proposal_refs(&json!([at(&fixture, &["ref"])])).is_some());

    let kinds = at(&file("openapi.json"), &["components", "schemas", "AppProposalRef", "properties", "kind", "enum"]);
    let listed: Vec<&str> = kinds.as_array().unwrap().iter().filter_map(Value::as_str).collect();
    let ours: Vec<&str> = ProposalKind::ALL.iter().map(|kind| kind.as_str()).collect();
    assert_eq!(listed, ours);
    let on_a_phone: Vec<&str> = ProposalKind::ALL
        .iter()
        .filter(|kind| approval_capabilities(**kind).is_some())
        .map(|kind| kind.as_str())
        .collect();
    assert_eq!(on_a_phone, ["provider.settings", "system.spending", "system.web_search"]);
}
