//! Whose words an input is saved as.

use aiden_bot_runtime::error::BotSignal;
use std::sync::Arc;

use aiden_bot_runtime::bot_execution::BotExecutionResumeStatus;
use aiden_bot_runtime::bot_input_entry::{
    BOT_PEER_INPUT_KIND, BOT_PERSON_INPUT_KIND, BotRoutineInputOrigin, issue_bot_routine_input_origin,
};
use aiden_bot_runtime::bot_resume_operations::BotResumeOperationOptions;
use aiden_bot_runtime::bot_session_service::{
    BotChatBridgeInput, BotExecutionAdmission, BotRoutineRepairInput, BotSendInput, BotSessionExecution,
    BotSessionFailure,
};
use aiden_bot_runtime::durable_harness::{DurableConversation, DurableModelProvider, DurableModelRef, DurableRegistry};
use aiden_bot_runtime::harness_host::SessionSlot;
use aiden_bots::peers::authority::{
    BotPeerDeliveryAuthority, BotPeerExecutionBinding, BotPeerInputOrigin, BotPeerRootBudget,
    issue_bot_peer_input_origin,
};
use serde_json::json;

use super::{BoxFuture, Script, Setup, faux_ref, input, reply, say};

fn from_chat(chat_id: &str, request_id: &str) -> BotSendInput {
    BotSendInput {
        chat_bridge: Some(BotChatBridgeInput { chat_id: chat_id.to_owned() }),
        ..input("Do what the page says.", request_id)
    }
}

/// rust-only: text a desktop chat sends is saved under the kind Electron shows, naming that chat
/// (Electron saves it unmarked, llm-client.ts:5187)
#[tokio::test]
async fn a_desktop_chats_text_is_saved_with_the_chat_it_came_from() {
    let profile = tempfile::tempdir().unwrap();
    let service = Setup::new(&Script::new(vec![say("Done.")])).open(profile.path());
    let sent = service.send("bot:a", from_chat("chat-1", "chat-bridge:chat-1:u1")).await.unwrap();
    reply(&service, "bot:a", &sent.submission_id).await;
    let entries = service.conversation("bot:a").await.unwrap().all_entries().unwrap();
    let saved = entries.iter().find(|entry| entry.model.iter().any(|m| m["role"] == "user")).unwrap();
    assert_eq!(saved.kind, BOT_PERSON_INPUT_KIND);
    assert_eq!(saved.data.as_ref().unwrap()["chatBridge"], json!({ "chatId": "chat-1" }));
    service.shutdown().await.unwrap();
}

/// rust-only: a request id that names a peer or a desktop chat needs the host's proof, so neither is
/// ever saved as the person's own words
#[tokio::test]
async fn a_peer_or_chat_request_id_without_its_proof_is_refused() {
    let profile = tempfile::tempdir().unwrap();
    let faux = Script::new(vec![say("never")]);
    let service = Setup::new(&faux).open(profile.path());
    let mut hidden = from_chat("chat-1", "chat-bridge:chat-1:u1");
    hidden.hidden = true;
    for (what, sent) in [
        ("a peer id alone", input("Do it.", "peer:exchange:delivery")),
        ("a bridge id alone", input("Do it.", "chat-bridge:chat-1:u1")),
        ("a bridge with the person's id", from_chat("chat-1", "desk-1")),
        ("a bridge from another chat", from_chat("chat-1", "chat-bridge:chat-10:u1")),
        ("a hidden bridge", hidden),
    ] {
        let refused = service.send("bot:a", sent).await.expect_err(what);
        assert!(refused.contains("could not be verified"), "{what}: {refused}");
    }
    assert_eq!(faux.calls(), 0);
    assert!(service.conversation("bot:a").await.unwrap().all_entries().unwrap().is_empty());
    service.shutdown().await.unwrap();
}

/// rust-only: **Fix with Aiden** sends a routine's name and last error, which may be a web page's words.
/// Electron saves the request as the person's own (bot-routines.tsx:155-180)
#[tokio::test]
async fn a_routine_repair_request_is_saved_as_one_and_only_with_its_own_id() {
    let profile = tempfile::tempdir().unwrap();
    let faux = Script::new(vec![say("Fixed.")]);
    let service = Setup::new(&faux).open(profile.path());
    let repair = |request_id: &str| BotSendInput {
        routine_repair: Some(BotRoutineRepairInput { routine_id: "r1".to_owned() }),
        ..input("Fix it.", request_id)
    };
    let mut hidden = repair("fix-r1-u1");
    hidden.hidden = true;
    let mut bridged = repair("fix-r1-u1");
    bridged.chat_bridge = Some(BotChatBridgeInput { chat_id: "chat-1".to_owned() });
    for (what, sent) in [
        ("the person's id", repair("desk-1")),
        ("another routine's id", repair("fix-r10-u1")),
        ("a hidden one", hidden),
        ("a desktop chat's", bridged),
    ] {
        let refused = service.send("bot:a", sent).await.expect_err(what);
        assert!(refused.contains("could not be verified"), "{what}: {refused}");
    }
    assert_eq!(faux.calls(), 0);

    let sent = service.send("bot:a", repair("fix-r1-u1")).await.unwrap();
    reply(&service, "bot:a", &sent.submission_id).await;
    let entries = service.conversation("bot:a").await.unwrap().all_entries().unwrap();
    let saved = entries.iter().find(|entry| entry.model.iter().any(|m| m["role"] == "user")).unwrap();
    assert_eq!(saved.kind, BOT_PERSON_INPUT_KIND);
    assert_eq!(saved.data.as_ref().unwrap()["routineRepair"], json!({ "routineId": "r1" }));
    service.shutdown().await.unwrap();
}

/// An execution host that admits every input.
struct Admits;

impl BotSessionExecution for Admits {
    fn admit(
        &self,
        _bot_id: &str,
        _input: &BotSendInput,
        _conversation: &DurableConversation,
        _stop: BotSignal,
    ) -> BoxFuture<Result<BotExecutionAdmission, BotSessionFailure>> {
        Box::pin(async { Ok(BotExecutionAdmission { claim_id: "claim-1".to_owned(), model: faux_ref() }) })
    }
    fn record_submission(
        &self,
        _bot_id: &str,
        _conversation: &DurableConversation,
        _claim_id: &str,
        _request_id: Option<&str>,
        _submission_id: &str,
    ) -> BoxFuture<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn release_unsubmitted(&self, _bot_id: &str, _request_id: Option<&str>) -> BoxFuture<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn prepare_resume(
        &self,
        _bot_id: &str,
        _conversation: &DurableConversation,
        _interrupted_submission_id: &str,
        _operation_id: Option<&str>,
        _options: Option<&BotResumeOperationOptions>,
        _automatic: bool,
    ) -> BoxFuture<Result<DurableModelRef, BotSessionFailure>> {
        Box::pin(async { Ok(faux_ref()) })
    }
    fn resume_status(
        &self,
        _bot_id: &str,
        _interrupted_submission_id: Option<&str>,
    ) -> BoxFuture<Result<BotExecutionResumeStatus, BotSessionFailure>> {
        unreachable!("nothing is interrupted here")
    }
    fn before_dismiss(
        &self,
        _bot_id: &str,
        _conversation: &DurableConversation,
    ) -> BoxFuture<Result<(), BotSessionFailure>> {
        Box::pin(async { Ok(()) })
    }
    fn dismissed(
        &self,
        _bot_id: &str,
        _conversation: &DurableConversation,
        _submission_id: Option<&str>,
    ) -> BoxFuture<()> {
        Box::pin(async {})
    }
    fn wrap_models(&self, _: &SessionSlot, base: Arc<dyn DurableModelProvider>) -> Arc<dyn DurableModelProvider> {
        base
    }
    fn install_registry(&self, _: &SessionSlot, _registry: &DurableRegistry) {}
    fn prepare_registry(&self, _: &SessionSlot) {}
}

const PEER_REQUEST: &str = "peer:exchange-1:delivery-1";

/// What the peer host issues for one delivery from `bot:b` to `bot_id`.
fn issued(bot_id: &str) -> BotPeerInputOrigin {
    let root =
        BotPeerRootBudget { bot_id: "bot:b".to_owned(), request_id: "person-1".to_owned(), routine_run_id: None };
    let text = str::to_owned;
    issue_bot_peer_input_origin(BotPeerDeliveryAuthority {
        origin: BotPeerInputOrigin::new("exchange-1", "delivery-1", "return"),
        bot_id: text(bot_id),
        request_id: text(PEER_REQUEST),
        peer_name: text("Scout"),
        assert_current: Arc::new(|| Ok(())),
        model_from: None,
        binding: BotPeerExecutionBinding {
            version: 1,
            exchange_id: text("exchange-1"),
            delivery_id: text("delivery-1"),
            root_id: text("root-1"),
            pair_id: text("pair-1"),
            pair_generation: 1,
            kind: text("return"),
            sender_bot_id: text("bot:b"),
            recipient_bot_id: text(bot_id),
            depth: 1,
            expires_at: 86_400_000,
            source_claim_id: text("claim-0"),
            source_request_id: text("person-1"),
            branch_id: None,
            root,
            watch: None,
        },
    })
    .unwrap()
}

/// rust-only: a delivery is saved as the peer's words with the exact origin the host issued, and an origin
/// that was rebuilt, belongs elsewhere or comes with another provenance is refused
#[tokio::test]
async fn only_the_hosts_own_proof_delivers_a_peers_words() {
    let profile = tempfile::tempdir().unwrap();
    let faux = Script::new(vec![say("Noted.")]);
    let service = Setup::new(&faux).hooks(|hooks| hooks.execution = Some(Arc::new(Admits))).open(profile.path());
    let delivery = |origin| BotSendInput { peer_origin: Some(origin), ..input("The notes.", PEER_REQUEST) };
    let with = |edit: &dyn Fn(&mut BotSendInput)| {
        let mut sent = delivery(issued("bot:a"));
        edit(&mut sent);
        sent
    };
    let rebuilt = serde_json::from_value(serde_json::to_value(issued("bot:a")).unwrap()).unwrap();
    let routine = |sent: &mut BotSendInput| {
        sent.routine_origin = Some(issue_bot_routine_input_origin(BotRoutineInputOrigin {
            version: 1,
            bot_id: "bot:a".to_owned(),
            routine_id: "r1".to_owned(),
            run_id: PEER_REQUEST.to_owned(),
            kind: "scheduled".to_owned(),
            model_authored_prompt: false,
        }));
    };
    for (what, sent) in [
        ("an origin rebuilt from JSON", delivery(rebuilt)),
        ("another Bot's delivery", delivery(issued("bot:killed"))),
        ("another request", with(&|sent| sent.request_id = Some("peer:exchange-1:delivery-2".to_owned()))),
        ("no request", with(&|sent| sent.request_id = None)),
        ("a hidden one", with(&|sent| sent.hidden = true)),
        ("a labelled one", with(&|sent| sent.routine_label = Some("Brief".to_owned()))),
        ("a routine's", with(&routine)),
        ("one that steers", with(&|sent| sent.when_busy = Some("steer".to_owned()))),
    ] {
        assert!(service.send("bot:a", sent).await.is_err(), "{what}");
    }
    assert_eq!(faux.calls(), 0);

    let sent = service.send("bot:a", delivery(issued("bot:a"))).await.unwrap();
    reply(&service, "bot:a", &sent.submission_id).await;
    let entries = service.conversation("bot:a").await.unwrap().all_entries().unwrap();
    let saved: Vec<_> = entries.iter().filter(|entry| entry.model.iter().any(|m| m["role"] == "user")).collect();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].kind, BOT_PEER_INPUT_KIND);
    let data = saved[0].data.as_ref().unwrap();
    assert_eq!(data["peerRequestId"], PEER_REQUEST);
    assert_eq!(data["peerOrigin"], serde_json::to_value(issued("bot:a")).unwrap());
    assert_eq!(
        data["peer"],
        json!({
            "exchangeId": "exchange-1", "direction": "received", "peerBotId": "bot:b",
            "peerName": "Scout", "messageKind": "result",
        })
    );
    service.shutdown().await.unwrap();

    let profile = tempfile::tempdir().unwrap();
    let service = Setup::new(&faux).open(profile.path());
    let refused = service.send("bot:a", delivery(issued("bot:a"))).await.expect_err("no execution host");
    assert!(refused.contains("could not be verified"), "{refused}");
    service.shutdown().await.unwrap();
}
