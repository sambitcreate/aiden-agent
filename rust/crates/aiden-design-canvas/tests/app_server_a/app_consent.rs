//! port-of: main/services/design-canvas/app-server/app-consent.test.ts

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_design_canvas::app_server_a::app_consent::{
    AbortController, AttachConsentCard, BoardConsentCard, CONSENT_CHANNEL, CONSENT_CLOSED_CHANNEL, ConsentAnswerOwner,
    ConsentCard, ConsentPackageEntry, ConsentRequestInput, ConsentScriptEntry, DesignAppConsent, DesignAppConsentBy,
    DesignAppConsentOwner, DesignAppConsentResult, LaunchConsentCard, ScaffoldConsentCard, UnsubscribeFn,
    attach_consent_key, board_consent_key, scaffold_consent_key,
};
use aiden_design_canvas::app_server_a::app_records::DesignBoardRuntime;
use serde_json::Value;

#[derive(Debug, Clone)]
struct Sent {
    channel: String,
    payload: Value,
}

struct FakeOwnerInner {
    destroyed: bool,
    sent: Vec<Sent>,
    listeners: Vec<(usize, Box<dyn Fn() + Send + Sync>)>,
    next_listener_id: usize,
}

struct FakeOwner {
    kind: Option<String>,
    id: u64,
    document_id: String,
    inner: Arc<Mutex<FakeOwnerInner>>,
}

impl FakeOwner {
    fn new(id: u64) -> Arc<Self> {
        Self::with_options(id, None, format!("doc-{id}"))
    }

    fn with_options(id: u64, kind: Option<&str>, document_id: String) -> Arc<Self> {
        Arc::new(Self {
            kind: kind.map(str::to_owned),
            id,
            document_id,
            inner: Arc::new(Mutex::new(FakeOwnerInner {
                destroyed: false,
                sent: Vec::new(),
                listeners: Vec::new(),
                next_listener_id: 0,
            })),
        })
    }

    fn destroy(&self) {
        let listeners: Vec<Box<dyn Fn() + Send + Sync>> = {
            let mut guard = self.inner.lock().unwrap();
            guard.destroyed = true;
            std::mem::take(&mut guard.listeners).into_iter().map(|(_, cb)| cb).collect()
        };
        for cb in listeners {
            cb();
        }
    }

    fn sent(&self) -> Vec<Sent> {
        self.inner.lock().unwrap().sent.clone()
    }

    fn shown(&self) -> Vec<Sent> {
        self.sent().into_iter().filter(|s| s.channel == CONSENT_CHANNEL).collect()
    }

    fn closed(&self) -> Vec<Sent> {
        self.sent().into_iter().filter(|s| s.channel == CONSENT_CLOSED_CHANNEL).collect()
    }

    fn answer_owner(&self) -> ConsentAnswerOwner {
        ConsentAnswerOwner::from_owner(self)
    }
}

impl DesignAppConsentOwner for FakeOwner {
    fn kind(&self) -> Option<&str> {
        self.kind.as_deref()
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn document_id(&self) -> &str {
        &self.document_id
    }

    fn is_destroyed(&self) -> bool {
        self.inner.lock().unwrap().destroyed
    }

    fn send(&self, channel: &str, payload: Value) -> Result<(), String> {
        self.inner.lock().unwrap().sent.push(Sent { channel: channel.to_owned(), payload });
        Ok(())
    }

    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> UnsubscribeFn {
        let mut guard = self.inner.lock().unwrap();
        let lid = guard.next_listener_id;
        guard.next_listener_id += 1;
        guard.listeners.push((lid, listener));
        let inner = Arc::clone(&self.inner);
        Box::new(move || {
            let mut g = inner.lock().unwrap();
            g.listeners.retain(|(id, _)| *id != lid);
        })
    }
}

fn launch_card() -> LaunchConsentCard {
    LaunchConsentCard {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws".to_owned(),
        app_root: ".".to_owned(),
        package_name: None,
        framework_label: "Vite".to_owned(),
        reason: "first".to_owned(),
        run_command: "npm run dev".to_owned(),
        install_command: None,
        scripts: vec![ConsentScriptEntry { name: "dev".to_owned(), text: "vite".to_owned() }],
        launch_files: Vec::new(),
        saves_choice: false,
    }
}

fn attach_card() -> AttachConsentCard {
    AttachConsentCard {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws".to_owned(),
        app_root: "docs".to_owned(),
        url: "http://127.0.0.1:4321".to_owned(),
        config_url: "http://localhost:4321".to_owned(),
        process_name: "astro".to_owned(),
        folder: "docs".to_owned(),
    }
}

fn scaffold_card() -> ScaffoldConsentCard {
    ScaffoldConsentCard {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws".to_owned(),
        folder: "design-app".to_owned(),
        mock_kind: "starter".to_owned(),
        shell_label: None,
        install_command: "npm ci".to_owned(),
        run_command: "npm run dev".to_owned(),
        scripts: vec![ConsentScriptEntry { name: "dev".to_owned(), text: "vite".to_owned() }],
        packages: vec![ConsentPackageEntry { name: "vite".to_owned(), version: "8.3.5".to_owned() }],
        files: vec!["package.json".to_owned()],
    }
}

fn board_card() -> BoardConsentCard {
    BoardConsentCard {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws".to_owned(),
        app_root: ".".to_owned(),
        package_name: None,
        framework_label: "Vite".to_owned(),
        reason: "first".to_owned(),
        runtime: DesignBoardRuntime::AppVite,
        run_command: "node design-board-runner.mjs (app's Vite 8)".to_owned(),
        install_command: None,
        packages: None,
        launch_files: vec!["vite.config.ts".to_owned()],
    }
}

/// ts: a card goes to the owner's window and an answer from another window is refused
#[tokio::test]
async fn a_card_goes_to_the_owners_window_and_an_answer_from_another_window_is_refused() {
    let consent = DesignAppConsent::default();
    let owner = FakeOwner::new(7);
    let answer = consent.request(ConsentRequestInput {
        key: "ws\0.".to_owned(),
        by: DesignAppConsentBy::Person,
        request: ConsentCard::Launch(launch_card()),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    assert_eq!(owner.shown().len(), 1);
    let request_id = owner.shown()[0].payload["requestId"].as_str().unwrap().to_owned();
    assert_eq!(owner.shown()[0].payload["appRoot"], ".");
    assert!(!consent.answer(&request_id, "allow", &FakeOwner::new(8).answer_owner()));
    assert!(!consent.answer(
        &request_id,
        "allow",
        &FakeOwner::with_options(7, None, "reloaded".to_owned()).answer_owner()
    ));
    assert!(!consent.answer(&request_id, "maybe", &owner.answer_owner()));
    assert!(consent.answer(&request_id, "allow", &owner.answer_owner()));
    assert_eq!(answer.await, DesignAppConsentResult::Allow);
    assert_eq!(owner.closed().len(), 1);
    assert!(!consent.answer(&request_id, "allow", &owner.answer_owner()));
}

/// ts: a second request for a pending key joins it: one card, both callers get the answer
#[tokio::test]
async fn a_second_request_for_a_pending_key_joins_it() {
    let consent = DesignAppConsent::default();
    let owner = FakeOwner::new(7);
    let first = consent.request(ConsentRequestInput {
        key: "ws\0.".to_owned(),
        by: DesignAppConsentBy::Aiden,
        request: ConsentCard::Launch(launch_card()),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    let mut second_card = launch_card();
    second_card.chat_id = "chat-2".to_owned();
    let second = consent.request(ConsentRequestInput {
        key: "ws\0.".to_owned(),
        by: DesignAppConsentBy::Person,
        request: ConsentCard::Launch(second_card),
        owner: Some(FakeOwner::new(9) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    assert_eq!(owner.shown().len(), 1);
    let id = owner.shown()[0].payload["requestId"].as_str().unwrap().to_owned();
    consent.answer(&id, "decline", &owner.answer_owner());
    let (a, b) = tokio::join!(first, second);
    assert_eq!((a, b), (DesignAppConsentResult::Decline, DesignAppConsentResult::Decline));
}

/// ts: no answer in 2 minutes gives unanswered and closes the card
#[tokio::test]
async fn no_answer_in_2_minutes_gives_unanswered_and_closes_the_card() {
    assert_eq!(aiden_design_canvas::app_server_a::app_consent::DESIGN_APP_CONSENT_TIMEOUT_MS, 2 * 60_000);
    let consent = DesignAppConsent::new(80);
    let owner = FakeOwner::new(7);
    let answer = consent.request(ConsentRequestInput {
        key: "ws\0.".to_owned(),
        by: DesignAppConsentBy::Aiden,
        request: ConsentCard::Launch(launch_card()),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(owner.closed().len(), 0);
    assert_eq!(answer.await, DesignAppConsentResult::Unanswered);
    assert_eq!(owner.closed().len(), 1);
}

/// ts: a Remote or destroyed owner gives unavailable without sending
#[tokio::test]
async fn a_remote_or_destroyed_owner_gives_unavailable_without_sending() {
    let consent = DesignAppConsent::default();
    let remote = FakeOwner::with_options(0, Some("remote"), "doc-0".to_owned());
    assert_eq!(
        consent
            .request(ConsentRequestInput {
                key: "k".to_owned(),
                by: DesignAppConsentBy::Aiden,
                request: ConsentCard::Launch(launch_card()),
                owner: Some(Arc::clone(&remote) as Arc<dyn DesignAppConsentOwner>),
                signal: None,
            })
            .await,
        DesignAppConsentResult::Unavailable
    );
    let headless = FakeOwner::new(0);
    assert_eq!(
        consent
            .request(ConsentRequestInput {
                key: "k".to_owned(),
                by: DesignAppConsentBy::Aiden,
                request: ConsentCard::Launch(launch_card()),
                owner: Some(Arc::clone(&headless) as Arc<dyn DesignAppConsentOwner>),
                signal: None,
            })
            .await,
        DesignAppConsentResult::Unavailable
    );
    let gone = FakeOwner::new(3);
    gone.destroy();
    assert_eq!(
        consent
            .request(ConsentRequestInput {
                key: "k".to_owned(),
                by: DesignAppConsentBy::Person,
                request: ConsentCard::Launch(launch_card()),
                owner: Some(Arc::clone(&gone) as Arc<dyn DesignAppConsentOwner>),
                signal: None,
            })
            .await,
        DesignAppConsentResult::Unavailable
    );
    assert_eq!(
        consent
            .request(ConsentRequestInput {
                key: "k".to_owned(),
                by: DesignAppConsentBy::Person,
                request: ConsentCard::Launch(launch_card()),
                owner: None,
                signal: None,
            })
            .await,
        DesignAppConsentResult::Unavailable
    );
    assert_eq!(remote.sent().len() + headless.sent().len() + gone.sent().len(), 0);

    let leaving = FakeOwner::new(4);
    let answer = consent.request(ConsentRequestInput {
        key: "k".to_owned(),
        by: DesignAppConsentBy::Person,
        request: ConsentCard::Launch(launch_card()),
        owner: Some(Arc::clone(&leaving) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    leaving.destroy();
    assert_eq!(answer.await, DesignAppConsentResult::Unavailable);
}

/// ts: after Not now, Aiden's requests give declined without a card until forgetDecline
#[tokio::test]
async fn after_not_now_aidens_requests_give_declined_without_a_card_until_forget_decline() {
    let consent = DesignAppConsent::default();
    let owner = FakeOwner::new(7);
    let first = consent.request(ConsentRequestInput {
        key: "ws\0.".to_owned(),
        by: DesignAppConsentBy::Aiden,
        request: ConsentCard::Launch(launch_card()),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    let id0 = owner.shown()[0].payload["requestId"].as_str().unwrap().to_owned();
    consent.answer(&id0, "decline", &owner.answer_owner());
    assert_eq!(first.await, DesignAppConsentResult::Decline);
    assert!(consent.is_declined("ws\0."));
    assert_eq!(
        consent
            .request(ConsentRequestInput {
                key: "ws\0.".to_owned(),
                by: DesignAppConsentBy::Aiden,
                request: ConsentCard::Launch(launch_card()),
                owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
                signal: None,
            })
            .await,
        DesignAppConsentResult::Decline
    );
    assert_eq!(owner.shown().len(), 1);
    assert!(!consent.is_declined("ws\0.other"));

    let person = consent.request(ConsentRequestInput {
        key: "ws\0.".to_owned(),
        by: DesignAppConsentBy::Person,
        request: ConsentCard::Launch(launch_card()),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    assert_eq!(owner.shown().len(), 2);
    let id1 = owner.shown()[1].payload["requestId"].as_str().unwrap().to_owned();
    consent.answer(&id1, "allow", &owner.answer_owner());
    assert_eq!(person.await, DesignAppConsentResult::Allow);
    assert!(!consent.is_declined("ws\0."));

    consent.answer("nothing", "decline", &owner.answer_owner());
    let again = consent.request(ConsentRequestInput {
        key: "ws\0.".to_owned(),
        by: DesignAppConsentBy::Aiden,
        request: ConsentCard::Launch(launch_card()),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    let id2 = owner.shown()[2].payload["requestId"].as_str().unwrap().to_owned();
    consent.answer(&id2, "decline", &owner.answer_owner());
    let _ = again.await;
    consent.forget_decline("ws\0.");
    let _fourth = consent.request(ConsentRequestInput {
        key: "ws\0.".to_owned(),
        by: DesignAppConsentBy::Aiden,
        request: ConsentCard::Launch(launch_card()),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    assert_eq!(owner.shown().len(), 4);
}

/// ts: the abort signal closes the card
#[tokio::test]
async fn the_abort_signal_closes_the_card() {
    let consent = DesignAppConsent::default();
    let owner = FakeOwner::new(7);
    let controller = AbortController::new();
    let answer = consent.request(ConsentRequestInput {
        key: "k".to_owned(),
        by: DesignAppConsentBy::Person,
        request: ConsentCard::Launch(launch_card()),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: Some(controller.signal()),
    });
    assert_eq!(owner.shown().len(), 1);
    controller.abort();
    assert_eq!(answer.await, DesignAppConsentResult::Unavailable);
    assert_eq!(owner.closed().len(), 1);
    let id = owner.shown()[0].payload["requestId"].as_str().unwrap().to_owned();
    assert!(!consent.answer(&id, "allow", &owner.answer_owner()));

    assert_eq!(
        consent
            .request(ConsentRequestInput {
                key: "k".to_owned(),
                by: DesignAppConsentBy::Person,
                request: ConsentCard::Launch(launch_card()),
                owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
                signal: Some(AbortController::aborted_signal()),
            })
            .await,
        DesignAppConsentResult::Unavailable
    );
    assert_eq!(owner.shown().len(), 1);
}

/// ts: at most 16 cards wait at once
#[tokio::test]
async fn at_most_16_cards_wait_at_once() {
    let consent = DesignAppConsent::default();
    let owner = FakeOwner::new(7);
    let mut pending = Vec::new();
    for index in 0..16 {
        pending.push(consent.request(ConsentRequestInput {
            key: format!("k{index}"),
            by: DesignAppConsentBy::Person,
            request: ConsentCard::Launch(launch_card()),
            owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
            signal: None,
        }));
    }
    assert_eq!(
        consent
            .request(ConsentRequestInput {
                key: "k16".to_owned(),
                by: DesignAppConsentBy::Person,
                request: ConsentCard::Launch(launch_card()),
                owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
                signal: None,
            })
            .await,
        DesignAppConsentResult::Unavailable
    );
    assert_eq!(owner.shown().len(), 16);
    consent.close_all("k");
    drop(pending);
}

/// ts: an attach card is sent with kind attach and its display fields
#[tokio::test]
async fn an_attach_card_is_sent_with_kind_attach_and_its_display_fields() {
    let consent = DesignAppConsent::default();
    let owner = FakeOwner::new(7);
    let ac = attach_card();
    let answer = consent.request(ConsentRequestInput {
        key: attach_consent_key("ws", "docs"),
        by: DesignAppConsentBy::Person,
        request: ConsentCard::Attach(ac.clone()),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    let sent_card = &owner.shown()[0];
    assert_eq!(sent_card.payload["kind"], "attach");
    let mut got = sent_card.payload.clone();
    let request_id = got.as_object_mut().unwrap().remove("requestId").unwrap();
    let expected = serde_json::to_value(ConsentCard::Attach(ac)).unwrap();
    assert_eq!(got, expected);
    assert!(consent.answer(request_id.as_str().unwrap(), "allow", &owner.answer_owner()));
    assert_eq!(answer.await, DesignAppConsentResult::Allow);
}

/// ts: a launch and an attach for one root are two cards
#[tokio::test]
async fn a_launch_and_an_attach_for_one_root_are_two_cards() {
    let consent = DesignAppConsent::default();
    let owner = FakeOwner::new(7);
    let launch_key = "ws\0docs";
    assert_ne!(attach_consent_key("ws", "docs"), launch_key);
    let mut lc = launch_card();
    lc.app_root = "docs".to_owned();
    let launch = consent.request(ConsentRequestInput {
        key: launch_key.to_owned(),
        by: DesignAppConsentBy::Person,
        request: ConsentCard::Launch(lc),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    let attach = consent.request(ConsentRequestInput {
        key: attach_consent_key("ws", "docs"),
        by: DesignAppConsentBy::Person,
        request: ConsentCard::Attach(attach_card()),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    assert_eq!(owner.shown().len(), 2);
    let shown = owner.shown();
    let launch_id = shown[0].payload["requestId"].as_str().unwrap().to_owned();
    let attach_id = shown[1].payload["requestId"].as_str().unwrap().to_owned();
    consent.answer(&attach_id, "decline", &owner.answer_owner());
    assert_eq!(attach.await, DesignAppConsentResult::Decline);
    consent.answer(&launch_id, "allow", &owner.answer_owner());
    assert_eq!(launch.await, DesignAppConsentResult::Allow);
}

/// ts: Not now on an attach card silences Aiden's next attach for that root, not a launch
#[tokio::test]
async fn not_now_on_an_attach_card_silences_aidens_next_attach_for_that_root_not_a_launch() {
    let consent = DesignAppConsent::default();
    let owner = FakeOwner::new(7);
    let first = consent.request(ConsentRequestInput {
        key: attach_consent_key("ws", "docs"),
        by: DesignAppConsentBy::Person,
        request: ConsentCard::Attach(attach_card()),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    let id0 = owner.shown()[0].payload["requestId"].as_str().unwrap().to_owned();
    consent.answer(&id0, "decline", &owner.answer_owner());
    assert_eq!(first.await, DesignAppConsentResult::Decline);
    assert_eq!(
        consent
            .request(ConsentRequestInput {
                key: attach_consent_key("ws", "docs"),
                by: DesignAppConsentBy::Aiden,
                request: ConsentCard::Attach(attach_card()),
                owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
                signal: None,
            })
            .await,
        DesignAppConsentResult::Decline
    );
    assert_eq!(owner.shown().len(), 1);
    let mut lc = launch_card();
    lc.app_root = "docs".to_owned();
    let launch = consent.request(ConsentRequestInput {
        key: "ws\0docs".to_owned(),
        by: DesignAppConsentBy::Aiden,
        request: ConsentCard::Launch(lc),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    assert_eq!(owner.shown().len(), 2);
    let id1 = owner.shown()[1].payload["requestId"].as_str().unwrap().to_owned();
    consent.answer(&id1, "allow", &owner.answer_owner());
    assert_eq!(launch.await, DesignAppConsentResult::Allow);
}

/// ts: closeAll for the workspace closes attach cards too
#[tokio::test]
async fn close_all_for_the_workspace_closes_attach_cards_too() {
    let consent = DesignAppConsent::default();
    let owner = FakeOwner::new(7);
    let attach = consent.request(ConsentRequestInput {
        key: attach_consent_key("ws", "docs"),
        by: DesignAppConsentBy::Person,
        request: ConsentCard::Attach(attach_card()),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    consent.close_all("ws\0");
    assert_eq!(attach.await, DesignAppConsentResult::Unavailable);
    assert_eq!(owner.closed().len(), 1);
}

/// ts: 3d: the scaffold card has one key per workspace, apart from every app's, and closeAll closes it and its decline
#[tokio::test]
async fn scaffold_card_has_one_key_per_workspace_and_close_all_closes_it_and_its_decline() {
    let consent = DesignAppConsent::default();
    let owner = FakeOwner::new(7);
    let key = scaffold_consent_key("ws");
    for app_root in [".", "design-app", "a"] {
        assert_ne!(key, format!("ws\0{app_root}"));
        assert_ne!(key, attach_consent_key("ws", app_root));
    }
    let first = consent.request(ConsentRequestInput {
        key: key.clone(),
        by: DesignAppConsentBy::Aiden,
        request: ConsentCard::Scaffold(scaffold_card()),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    let mut lc = launch_card();
    lc.app_root = "design-app".to_owned();
    let launch = consent.request(ConsentRequestInput {
        key: "ws\0design-app".to_owned(),
        by: DesignAppConsentBy::Aiden,
        request: ConsentCard::Launch(lc),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    assert_eq!(owner.shown().len(), 2);
    assert_eq!(owner.shown()[0].payload["kind"], "scaffold");
    let id0 = owner.shown()[0].payload["requestId"].as_str().unwrap().to_owned();
    consent.answer(&id0, "decline", &owner.answer_owner());
    assert_eq!(first.await, DesignAppConsentResult::Decline);
    assert_eq!(
        consent
            .request(ConsentRequestInput {
                key: key.clone(),
                by: DesignAppConsentBy::Aiden,
                request: ConsentCard::Scaffold(scaffold_card()),
                owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
                signal: None,
            })
            .await,
        DesignAppConsentResult::Decline
    );
    consent.close_all("ws\0");
    assert_eq!(launch.await, DesignAppConsentResult::Unavailable);
    let again = consent.request(ConsentRequestInput {
        key,
        by: DesignAppConsentBy::Aiden,
        request: ConsentCard::Scaffold(scaffold_card()),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    assert_eq!(owner.shown().len(), 3);
    consent.close_all("other\0");
    consent.close_all("ws\0");
    assert_eq!(again.await, DesignAppConsentResult::Unavailable);
}

/// ts: 6a: the board card key is distinct from launch, attach, and scaffold keys, and closeAll closes it
#[tokio::test]
async fn board_card_key_is_distinct_from_launch_attach_and_scaffold_keys_and_close_all_closes_it() {
    let consent = DesignAppConsent::default();
    let owner = FakeOwner::new(7);
    let key = board_consent_key("ws", ".");
    assert_ne!(key, "ws\0.");
    assert_ne!(key, attach_consent_key("ws", "."));
    assert_ne!(key, scaffold_consent_key("ws"));
    let pending = consent.request(ConsentRequestInput {
        key,
        by: DesignAppConsentBy::Person,
        request: ConsentCard::Board(board_card()),
        owner: Some(Arc::clone(&owner) as Arc<dyn DesignAppConsentOwner>),
        signal: None,
    });
    assert_eq!(owner.shown().len(), 1);
    assert_eq!(owner.shown()[0].payload["kind"], "board");
    consent.close_all("ws\0");
    assert_eq!(pending.await, DesignAppConsentResult::Unavailable);
    assert_eq!(owner.closed().len(), 1);
}
