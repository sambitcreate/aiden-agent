//! `main/services/app-proposals/service.test.ts`.
//!
//! port-of: main/services/app-proposals/service.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_app_proposals::*;
use aiden_core::{Clock, FakeClock, RandomIds};
use aiden_json::{Value, json};
use pretty_assertions::assert_eq;

#[derive(Default)]
struct MemoryStore {
    items: Mutex<Vec<StoredAppProposal>>,
    fail_saves: AtomicBool,
}

impl MemoryStore {
    fn items(&self) -> Vec<StoredAppProposal> {
        self.items.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl ProposalStore for MemoryStore {
    fn load(&self) -> Result<Vec<StoredAppProposal>, String> {
        Ok(self.items())
    }
    fn save(&self, items: &[StoredAppProposal]) -> Result<(), String> {
        if self.fail_saves.load(Ordering::SeqCst) {
            return Err("disk full".to_owned());
        }
        *self.items.lock().unwrap_or_else(PoisonError::into_inner) = items.to_vec();
        Ok(())
    }
}

#[derive(Default)]
struct Events {
    changed: Mutex<Vec<ProposalChanged>>,
    save_failures: AtomicUsize,
}

impl ProposalEvents for Events {
    fn changed(&self, event: &ProposalChanged) {
        self.changed.lock().unwrap().push(event.clone());
    }
    fn save_failed(&self, _error: &str) {
        self.save_failures.fetch_add(1, Ordering::SeqCst);
    }
}

struct Fixture {
    service: AppProposalService,
    store: Arc<MemoryStore>,
    events: Arc<Events>,
    clock: Arc<FakeClock>,
}

fn fixture_with(store: Arc<MemoryStore>) -> Fixture {
    let events = Arc::new(Events::default());
    let clock = Arc::new(FakeClock::new(1_760_000_000_000));
    let service = AppProposalService::new(
        store.clone(),
        events.clone(),
        Arc::clone(&clock) as Arc<dyn Clock>,
        Arc::new(RandomIds),
    );
    Fixture { service, store, events, clock }
}

fn fixture() -> Fixture {
    fixture_with(Arc::new(MemoryStore::default()))
}

fn add_input(title: &str) -> CreateProposal {
    CreateProposal::new("chat-1", ProposalKind::WorkspaceAdd, title, "Add.", json!({}))
}

fn local() -> RespondOptions<'static> {
    RespondOptions::local(|| true)
}

fn secrets(pairs: &[(&str, &str)]) -> Secrets {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

/// ts: an applied proposal cannot be applied again when its receipt fails to save
#[test]
fn an_applied_proposal_cannot_be_applied_again_when_its_receipt_fails_to_save() {
    let f = fixture();
    let applied = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&applied);
    f.service.register(
        ProposalKind::WorkspaceAdd,
        Arc::new(move |_| {
            seen.fetch_add(1, Ordering::SeqCst);
            Ok(CommitResult::new("x".repeat(5000)))
        }),
    );
    let view = f.service.create(add_input("Add")).unwrap().view;
    f.store.fail_saves.store(true, Ordering::SeqCst);
    let settled = f.service.respond(Decision::approve(&view.id, &view.digest), local()).unwrap();
    assert_eq!(settled.status, ProposalStatus::Approved);
    // Phones refuse a longer outcome.
    assert_eq!(settled.outcome_message.unwrap().len(), 1000);
    let again = f.service.respond(Decision::approve(&view.id, &view.digest), local()).unwrap();
    assert_eq!(again.status, ProposalStatus::Approved);
    assert_eq!(applied.load(Ordering::SeqCst), 1);
    assert_eq!(f.events.save_failures.load(Ordering::SeqCst), 1);
}

/// ts: a full store drops settled proposals first and keeps the new one
#[test]
fn a_full_store_drops_settled_proposals_first_and_keeps_the_new_one() {
    let f = fixture();
    let add = |index: usize| {
        let mut input = add_input(&format!("Add {index}"));
        input.details = vec![DetailRow::new("Text", "x".repeat(200_000))];
        f.service.create(input).unwrap().view
    };
    let views: Vec<ProposalView> = (0..9).map(add).collect();
    f.service.respond(Decision::decline(&views[4].id, &views[4].digest), local()).unwrap();
    let tenth = add(9);
    let bytes = aiden_json::to_string(&aiden_json::to_value(&f.store.items()).unwrap()).len();
    assert!(bytes <= 1800 * 1024, "{bytes}");
    assert!(f.service.get(&views[4].id).unwrap().is_none());
    assert_eq!(f.service.get(&views[0].id).unwrap().unwrap().id, views[0].id);
    assert_eq!(f.service.get(&tenth.id).unwrap().unwrap().id, tenth.id);
}

/// ts: a chat's missing workspace is the default workspace
#[test]
fn a_chats_missing_workspace_is_the_default_workspace() {
    let f = fixture();
    let view = f.service.create(add_input("Add")).unwrap().view;
    let decline = |workspace: &str| {
        f.service.respond(Decision::decline(&view.id, &view.digest), local().in_chat("chat-1", Some(workspace)))
    };
    let refused = decline("ws-2").unwrap_err();
    assert_eq!(refused.kind, ProposalErrorKind::WorkspaceChanged);
    assert!(refused.message.contains("workspace no longer matches"));
    assert_eq!(decline("default").unwrap().status, ProposalStatus::Declined);
}

type Committed = Arc<Mutex<Vec<(Option<String>, Option<String>, Value)>>>;

/// ts: digest-pinned proposals support scope narrowing, zero-leak secrets, and scrub errors
#[test]
fn digest_pinned_proposals_support_scope_narrowing_zero_leak_secrets_and_scrub_errors() {
    let f = fixture();
    let committed: Committed = Arc::default();
    let log = Arc::clone(&committed);
    f.service.register(
        ProposalKind::McpSave,
        Arc::new(move |context| {
            let key = context.secrets.get("apiKey").unwrap_or_default().to_owned();
            if key == "sk-fail-9999" {
                return Err(format!("Upstream rejected key {key}"));
            }
            log.lock().unwrap().push((context.scope_id.map(str::to_owned), Some(key.clone()), context.payload.clone()));
            Ok(CommitResult::new(format!("Saved MCP with key {key}")))
        }),
    );
    let mut input = CreateProposal::new(
        "chat-1",
        ProposalKind::McpSave,
        "Add Linear MCP",
        "Connect Linear HTTP MCP server.",
        json!({ "id": "linear", "scope": "global" }),
    );
    input.workspace_id = Some("ws-1".to_owned());
    input.details = vec![DetailRow::mono("URL", "https://mcp.linear.app/mcp")];
    input.scope_options = vec![
        ScopeInput::new("global", "All workspaces", json!({ "id": "linear", "scope": "global" })),
        ScopeInput::new("workspace", "This workspace only", json!({ "id": "linear", "scope": "ws-1" })),
    ];
    input.default_scope_id = Some("global".to_owned());
    input.secret_fields = vec![SecretField::required("apiKey", "API Key")];
    let created = f.service.create(input).unwrap();
    let view = created.view;

    let refs = parse_proposal_refs(&json!([aiden_json::to_value(&created.reference).unwrap()])).unwrap();
    assert_eq!(refs[0].id, view.id);
    assert_eq!(view.scope_options.len(), 2);
    // Remote approval is off until a tool opts in.
    assert_eq!(view.remote_supported, Some(false));

    let approve = |digest: &str, values: &[(&str, &str)]| {
        let mut decision = Decision::approve(&view.id, digest);
        decision.scope_id = Some("workspace".to_owned());
        decision.secrets = secrets(values);
        f.service.respond(decision, local())
    };
    // A tampered digest is refused.
    let bad = approve("bad-digest", &[("apiKey", "sk-secret-1234")]).unwrap_err();
    assert_eq!(bad.kind, ProposalErrorKind::DigestMismatch);
    // A missing required secret is refused.
    let scope = view.scope_options.iter().find(|o| o.id == "workspace").unwrap().clone();
    assert!(approve(&scope.digest, &[]).unwrap_err().message.contains("API Key is required"));
    // The default scope's digest never approves another scope.
    assert_eq!(
        approve(&view.digest, &[("apiKey", "sk-secret-1234")]).unwrap_err().kind,
        ProposalErrorKind::DigestMismatch
    );
    // A failed commit scrubs the secret and leaves the card pending.
    let failed = approve(&scope.digest, &[("apiKey", "sk-fail-9999")]).unwrap_err();
    assert_eq!(failed.kind, ProposalErrorKind::Commit);
    assert!(!failed.message.contains("sk-fail-9999") && failed.message.contains("[redacted]"));
    assert_eq!(f.service.get(&view.id).unwrap().unwrap().status, ProposalStatus::Pending);

    let approved = approve(&scope.digest, &[("apiKey", "sk-secret-1234")]).unwrap();
    assert_eq!(approved.status, ProposalStatus::Approved);
    assert!(!approved.outcome_message.unwrap().contains("sk-secret-1234"));
    let on_disk = aiden_json::to_string(&aiden_json::to_value(&f.store.items()).unwrap());
    assert!(!on_disk.contains("sk-secret-1234"));
    assert_eq!(
        *committed.lock().unwrap(),
        vec![(
            Some("workspace".to_owned()),
            Some("sk-secret-1234".to_owned()),
            json!({ "id": "linear", "scope": "ws-1" })
        )]
    );
    assert_eq!(
        compute_proposal_digest(ProposalKind::McpSave, &json!({ "id": "linear", "scope": "ws-1" })),
        scope.digest
    );
    assert_eq!(f.events.changed.lock().unwrap().last().unwrap().status, ProposalStatus::Approved);
}

#[test]
fn a_payload_changed_on_disk_is_never_applied() {
    let f = fixture();
    let view = f
        .service
        .create(CreateProposal::new("chat-1", ProposalKind::McpSave, "T", "S", json!({ "scope": "safe" })))
        .unwrap()
        .view;
    f.store.items.lock().unwrap()[0].payload = json!({ "scope": "hijacked" });
    let reloaded = fixture_with(Arc::clone(&f.store));
    reloaded.service.register(ProposalKind::McpSave, Arc::new(|_| panic!("must never run")));
    let error = reloaded.service.respond(Decision::approve(&view.id, &view.digest), local()).unwrap_err();
    assert_eq!(error.kind, ProposalErrorKind::DigestMismatch);
}

#[test]
fn secret_field_limits_hold_when_a_card_is_created() {
    let f = fixture();
    let mut many = add_input("Too many");
    many.secret_fields = (0..9).map(|i| SecretField::required(&format!("k{i}"), "K")).collect();
    assert!(f.service.create(many).unwrap_err().message.contains("at most 8 secret fields"));
    for keys in [vec!["__proto__"], vec!["same", "same"], vec!["has space"]] {
        let mut bad = add_input("Bad key");
        bad.secret_fields = keys.into_iter().map(|key| SecretField::required(key, "Bad")).collect();
        let error = f.service.create(bad).unwrap_err();
        assert!(error.message.contains("Invalid or duplicate proposal secret field key"), "{error}");
    }
}

#[test]
fn cards_expire_after_thirty_days_and_never_pass_five_hundred() {
    let f = fixture();
    let old = f.service.create(add_input("Old")).unwrap().view;
    f.clock.advance(30 * 24 * 60 * 60 * 1000);
    let first = f.service.create(add_input("First")).unwrap().view;
    assert!(f.service.get(&old.id).unwrap().is_none(), "an abandoned pending card expires too");
    let second = f.service.create(add_input("Second")).unwrap().view;
    f.service.respond(Decision::decline(&second.id, &second.digest), local()).unwrap();
    for index in 0..499 {
        f.service.create(add_input(&format!("Card {index}"))).unwrap();
    }
    assert_eq!(f.store.items().len(), 500);
    assert!(f.service.get(&second.id).unwrap().is_none(), "the settled card goes first");
    assert!(f.service.get(&first.id).unwrap().is_some());
}

/// Main checks the 30 days only when it writes a card (service.ts `prune`), so there an old card can
/// still be approved.
#[test]
fn a_card_nobody_answered_in_thirty_days_is_neither_shown_nor_applied() {
    let f = fixture();
    let applied = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&applied);
    let apply = move |_: &CommitContext<'_>| {
        count.fetch_add(1, Ordering::SeqCst);
        Ok(CommitResult::new("Added."))
    };
    f.service.register(ProposalKind::WorkspaceAdd, Arc::new(apply));
    let answered = f.service.create(add_input("Answered")).unwrap().view;
    let old = f.service.create(add_input("Old")).unwrap().view;
    f.service.respond(Decision::approve(&answered.id, &answered.digest), local()).unwrap();
    f.clock.advance(30 * 24 * 60 * 60 * 1000 - 1);
    assert_eq!(f.service.list(&old.chat_id).unwrap().len(), 2);
    f.clock.advance(1);
    assert!(f.service.get(&old.id).unwrap().is_none());
    assert!(f.service.payload(&old.id).unwrap().is_none());
    let left: Vec<String> = f.service.list(&old.chat_id).unwrap().into_iter().map(|view| view.id).collect();
    assert_eq!(left, [answered.id], "a receipt stays until it is pruned");
    for decision in [Decision::approve(&old.id, &old.digest), Decision::decline(&old.id, &old.digest)] {
        let error = f.service.respond(decision, local()).unwrap_err();
        assert_eq!(error.kind, ProposalErrorKind::NotFound);
    }
    assert_eq!(applied.load(Ordering::SeqCst), 1);
}

#[test]
fn a_proposal_runs_once_even_when_it_is_approved_twice_at_the_same_time() {
    let f = fixture();
    let service = Arc::new(f.service);
    let applied = Arc::new(AtomicUsize::new(0));
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let (release, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Mutex::new(release_rx);
    let count = Arc::clone(&applied);
    service.register(
        ProposalKind::WorkspaceAdd,
        Arc::new(move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            entered_tx.send(()).unwrap();
            release_rx.lock().unwrap().recv().unwrap();
            Ok(CommitResult::new("Added."))
        }),
    );
    let view = service.create(add_input("Add")).unwrap().view;
    let (first, id, digest) = (Arc::clone(&service), view.id.clone(), view.digest.clone());
    let running = std::thread::spawn(move || first.respond(Decision::approve(&id, &digest), local()));
    entered.recv().unwrap();
    // Another card is not blocked by the running commit.
    let other = service.create(add_input("Other")).unwrap().view;
    assert_eq!(
        service.respond(Decision::decline(&other.id, &other.digest), local()).unwrap().status,
        ProposalStatus::Declined
    );
    for decision in [Decision::approve(&view.id, &view.digest), Decision::decline(&view.id, &view.digest)] {
        assert_eq!(service.respond(decision, local()).unwrap_err().kind, ProposalErrorKind::InFlight);
    }
    release.send(()).unwrap();
    assert_eq!(running.join().unwrap().unwrap().status, ProposalStatus::Approved);
    assert_eq!(applied.load(Ordering::SeqCst), 1);
}

#[test]
fn a_commit_that_panics_never_leaves_the_card_locked() {
    let f = fixture();
    f.service.register(ProposalKind::WorkspaceAdd, Arc::new(|_| panic!("boom")));
    let view = f.service.create(add_input("Add")).unwrap().view;
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        f.service.respond(Decision::approve(&view.id, &view.digest), local())
    }));
    assert!(run.is_err());
    f.service.register(ProposalKind::WorkspaceAdd, Arc::new(|_| Ok(CommitResult::new("Added."))));
    let settled = f.service.respond(Decision::approve(&view.id, &view.digest), local()).unwrap();
    assert_eq!(settled.status, ProposalStatus::Approved);
}

#[test]
fn only_three_kinds_are_ever_applied_from_a_phone_and_never_a_custom_search_address() {
    let f = fixture();
    for kind in ProposalKind::ALL {
        f.service.register(*kind, Arc::new(|_| Ok(CommitResult::new("Done."))));
        let mut input = CreateProposal::new("chat-1", *kind, "T", "S", json!({ "providerId": "exa" }));
        input.remote_supported = true;
        let view = f.service.create(input).unwrap().view;
        let expected = matches!(
            kind,
            ProposalKind::ProviderSettings | ProposalKind::SystemSpending | ProposalKind::SystemWebSearch
        );
        assert_eq!(view.remote_supported, Some(expected), "{kind:?}");
        let answer = f.service.respond(Decision::approve(&view.id, &view.digest), local().remote());
        if expected {
            assert_eq!(answer.unwrap().status, ProposalStatus::Approved);
        } else {
            assert_eq!(answer.unwrap_err().kind, ProposalErrorKind::DesktopOnly);
        }
    }
    for payload in [json!({ "providerId": "searxng" }), json!({ "endpoint": "http://127.0.0.1:1" }), json!([])] {
        assert!(!is_remotely_eligible(ProposalKind::SystemWebSearch, &payload), "{payload:?}");
    }
    // The stored bit alone is never trusted.
    let mut input =
        CreateProposal::new("chat-1", ProposalKind::SystemWebSearch, "T", "S", json!({ "providerId": "exa" }));
    input.remote_supported = true;
    let view = f.service.create(input).unwrap().view;
    {
        let mut items = f.store.items.lock().unwrap();
        let item = items.iter_mut().find(|item| item.id == view.id).unwrap();
        item.payload = json!({ "endpoint": "http://127.0.0.1:9" });
        item.digest = compute_proposal_digest(item.kind, &item.payload);
    }
    let reloaded = fixture_with(Arc::clone(&f.store));
    let tampered = reloaded.service.get(&view.id).unwrap().unwrap();
    assert_eq!(tampered.remote_supported, Some(false));
    reloaded.service.register(ProposalKind::SystemWebSearch, Arc::new(|_| panic!("must never run")));
    let error =
        reloaded.service.respond(Decision::approve(&tampered.id, &tampered.digest), local().remote()).unwrap_err();
    assert_eq!(error.kind, ProposalErrorKind::DesktopOnly);
}

#[test]
fn an_owner_that_is_gone_applies_nothing() {
    let f = fixture();
    f.service.register(ProposalKind::WorkspaceAdd, Arc::new(|_| panic!("must never run")));
    let view = f.service.create(add_input("Add")).unwrap().view;
    let error =
        f.service.respond(Decision::approve(&view.id, &view.digest), RespondOptions::local(|| false)).unwrap_err();
    assert_eq!(error.kind, ProposalErrorKind::OwnerGone);
    let missing = f.service.respond(Decision::approve("prop_none", &view.digest), local()).unwrap_err();
    assert_eq!(missing.kind, ProposalErrorKind::NotFound);
    let elsewhere =
        f.service.respond(Decision::approve(&view.id, &view.digest), local().in_chat("chat-2", None)).unwrap_err();
    assert_eq!(elsewhere.kind, ProposalErrorKind::WrongChat);
}
