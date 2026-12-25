//! Every turn checks the inputs it serves against their claims before it runs (`resolveSources`).

use aiden_bot_runtime::bot_execution::resolve_bot_execution_sources;
use aiden_bot_runtime::bot_input_entry::{BOT_PEER_INPUT_KIND, BOT_PERSON_INPUT_KIND};
use aiden_bot_runtime::durable_harness::{DurableAgentConfig, SubmitInput};
use aiden_bots::peers::authority::BotPeerExecutionBinding;

use super::*;

const MISMATCH: &str = "The source input differs from its protected submission receipt.";
const NOT_PLACED: &str = "The execution source does not match its placed input.";
const NO_CHOICE: &str = "This input's execution choice is missing. Send it again after reviewing its model.";
const LOST_PROVENANCE: &str = "The peer input lost its exact typed host provenance.";
const NO_AUTHORITY: &str = "This peer input has no protected delegation authority.";

tokio::task_local! {
    /// Held by a sender: what it records about its own submission waits for this gate.
    static LATE_RECORD: Arc<Gate>;
}

/// The port's `record_submission`, with the store's rule for an id that is already there.
pub(super) fn record_submission(
    port: &TestPort,
    claim_id: String,
    submission_id: String,
) -> BoxFuture<Result<(), String>> {
    let record = move |claims: &Mutex<HashMap<String, BotExecutionClaim>>| -> Result<(), String> {
        let mut claims = claims.lock().unwrap();
        let claim = claims.values_mut().find(|claim| claim.id == claim_id).ok_or("No such claim.")?;
        if claim.submission_id.as_ref().is_some_and(|existing| *existing != submission_id) {
            return Err("Execution submission mismatch.".to_owned());
        }
        claim.submission_id = Some(submission_id);
        Ok(())
    };
    if let Ok(gate) = LATE_RECORD.try_with(Arc::clone) {
        let claims = Arc::clone(&port.claims);
        return Box::pin(async move {
            gate.wait().await;
            record(&claims)
        });
    }
    let recorded = record(&port.claims);
    port.save_authority();
    Box::pin(async move { recorded })
}

fn one_tool(
    name: &'static str,
    run: impl Fn(BotSignal) -> BoxFuture<Result<String, String>> + Send + Sync + 'static,
) -> ToolsProvider {
    let run = Arc::new(run);
    Arc::new(move || {
        let run = Arc::clone(&run);
        let execute: Arc<dyn Fn(_, _, _) -> _ + Send + Sync> = Arc::new(move |_, _, signal| run(signal));
        Box::pin(async move { vec![BotExecutionTool { name: name.to_owned(), replay: ToolReplay::Safe, execute }] })
    })
}

/// A session whose conversation takes inputs that never went through the session service.
async fn open(dir: &Path, port: &Arc<TestPort>, tools: Option<ToolsProvider>) -> BotExecutionSession {
    let mut options = base_options(dir.join("session.sqlite"), Arc::clone(port));
    options.tools = tools;
    let session = BotExecutionSession::open(options).await.unwrap();
    let model = DurableModelRef { provider: "faux".to_owned(), model_id: "faux-1".to_owned() };
    session.conversation().configure(DurableAgentConfig { model: Some(model), system_prompt: None }).unwrap();
    session
}

fn peer_binding() -> BotPeerExecutionBinding {
    BotPeerExecutionBinding {
        version: 1,
        exchange_id: "exchange".to_owned(),
        delivery_id: "delivery".to_owned(),
        root_id: "root".to_owned(),
        pair_id: "pair".to_owned(),
        pair_generation: 1,
        kind: "request".to_owned(),
        sender_bot_id: "bot:two".to_owned(),
        recipient_bot_id: "bot:one".to_owned(),
        depth: 1,
        expires_at: 1_700_000_060_000,
        source_claim_id: "source".to_owned(),
        source_request_id: "source".to_owned(),
        branch_id: None,
        root: BotPeerRootBudget { bot_id: "bot:two".to_owned(), request_id: "source".to_owned(), routine_run_id: None },
        watch: None,
    }
}

/// The data of a peer delivery for claim A.
fn delivery(kind: &str, exchange: &str, delivery: &str, request: &str) -> Value {
    json!({
        BOT_EXECUTION_INPUT_KEY: "A",
        "peerRequestId": request,
        "peerOrigin": { "version": 1, "exchangeId": exchange, "deliveryId": delivery, "kind": kind },
    })
}

/// How a turn ends that serves one placed input, and how many model calls it made.
async fn turn(
    prepare: impl FnOnce(&mut BotExecutionClaim),
    input: SubmitInput,
) -> (BotExecutionReplyOutcome, usize, Option<String>) {
    let dir = tempfile::tempdir().unwrap();
    let transport = ScriptedTransport::new();
    transport.push_msg(make_msg("answered", 0.01, StopReason::Stop));
    let port = TestPort::new(Arc::clone(&transport), None);
    prepare(port.claims.lock().unwrap().get_mut("A").unwrap());
    let session = open(dir.path(), &port, None).await;
    let sent = session.conversation().submit(input).await.unwrap().record.id.to_string();
    let outcome = session.await_reply(&sent, BotSignal::new()).await.unwrap();
    session.shutdown().await;
    let recorded = port.claims.lock().unwrap()["A"].submission_id.clone().filter(|id| *id == sent);
    (outcome, transport.calls().len(), recorded)
}

fn refusal(text: &str) -> BotExecutionReplyOutcome {
    BotExecutionReplyOutcome::Failed { reason: "model_error".to_owned(), detail: Some(text.to_owned()) }
}

/// A tool that needs the submission id must not depend on how fast the sender gets to write it down.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_sees_the_submission_id_before_the_sender_has_recorded_it() {
    let dir = tempfile::tempdir().unwrap();
    let transport = ScriptedTransport::new();
    transport.push_msg(make_tool_msg("look", json!({})));
    transport.push_msg(make_msg("done", 0.01, StopReason::Stop));
    let port = TestPort::new(Arc::clone(&transport), None);
    let recorded = Gate::new();
    let seen = Arc::new(Mutex::new(None));
    let tools = {
        let (recorded, seen, port) = (Arc::clone(&recorded), Arc::clone(&seen), Arc::clone(&port));
        one_tool("look", move |_| {
            let of_run = bot_execution_runtime().and_then(|runtime| runtime.claim().submission_id.clone());
            let saved = port.claims.lock().unwrap()["A"].submission_id.clone();
            *seen.lock().unwrap() = Some((of_run, saved));
            recorded.release();
            Box::pin(async { Ok("looked".to_owned()) })
        })
    };
    let session = open(dir.path(), &port, Some(tools)).await;

    let send = session.send(BotExecutionSendInput::new("A", "A"));
    let sent = LATE_RECORD.scope(recorded, send).await.unwrap();
    let outcome = session.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap();

    assert_eq!(outcome, BotExecutionReplyOutcome::Completed { text: "done".to_owned() });
    let id = Some(sent.submission_id);
    assert_eq!(seen.lock().unwrap().take(), Some((id.clone(), id.clone())));
    // The sender's own record came last and changed nothing.
    assert_eq!(port.claims.lock().unwrap()["A"].submission_id, id);
    session.shutdown().await;
}

/// The id is read back with the claim when the approved fallback takes over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_claim_keeps_its_submission_id_when_the_fallback_is_chosen() {
    let dir = tempfile::tempdir().unwrap();
    let transport = ScriptedTransport::new();
    transport.push_msg(make_tool_msg("look", json!({})));
    transport.push_msg(make_msg("done", 0.01, StopReason::Stop));
    let port = TestPort::new(Arc::clone(&transport), None);
    port.claims.lock().unwrap().get_mut("A").unwrap().fallback = Some(make_claim("B", "low").primary);
    *port.resolve_override.lock().unwrap() = Some(Arc::new(|_, claim, _, runtime| {
        Box::pin(async move {
            let missing = BotExecutionErrorKind::ModelUnavailable(BotFallbackReason::ModelUnavailable);
            if claim.actual == "primary" { Err(BotExecutionError::new(missing, "gone")) } else { Ok(runtime) }
        })
    }));
    let seen = Arc::new(Mutex::new(None));
    let tools = {
        let seen = Arc::clone(&seen);
        one_tool("look", move |_| {
            *seen.lock().unwrap() = bot_execution_runtime().map(|runtime| runtime.claim().clone());
            Box::pin(async { Ok("looked".to_owned()) })
        })
    };
    let session = open(dir.path(), &port, Some(tools)).await;

    // Straight into the conversation, so the choice is made by the turn and not by the send.
    let input = SubmitInput::input("A")
        .with_request_id("A")
        .with_entry(BOT_PERSON_INPUT_KIND, Some(json!({ BOT_EXECUTION_INPUT_KEY: "A" })));
    let sent = session.conversation().submit(input).await.unwrap().record.id.to_string();
    let outcome = session.await_reply(&sent, BotSignal::new()).await.unwrap();

    assert_eq!(outcome, BotExecutionReplyOutcome::Completed { text: "done".to_owned() });
    let claim = seen.lock().unwrap().take().unwrap();
    assert_eq!((claim.actual.as_str(), claim.submission_id), ("fallback", Some(sent)));
    session.shutdown().await;
}

/// Aiden can close between the submission and the sender's record. Resume goes the same way as a new
/// turn, and so do the inputs that waited behind it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resumed_turn_and_the_input_behind_it_are_checked_and_recorded() {
    for tampered in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let transport = ScriptedTransport::new();
        transport.push_msg(make_tool_msg("hold", json!({})));
        let port = TestPort::new(transport, None);
        let entered = Gate::new();
        let tools = {
            let entered = Arc::clone(&entered);
            one_tool("hold", move |signal| {
                entered.release();
                Box::pin(async move {
                    signal.cancelled().await;
                    Err("aborted".to_owned())
                })
            })
        };
        let session = open(dir.path(), &port, Some(tools)).await;
        let a = session.send(BotExecutionSendInput::new("A", "A")).await.unwrap().submission_id;
        entered.wait().await;
        let b = session.send(BotExecutionSendInput::new("B", "B")).await.unwrap().submission_id;
        session.shutdown().await;

        // New claims, without the ids.
        let transport = ScriptedTransport::new();
        transport.push_msg(make_msg("A", 0.01, StopReason::Stop));
        transport.push_msg(make_msg("B", 0.01, StopReason::Stop));
        let reopened = TestPort::new(Arc::clone(&transport), None);
        *reopened.proofs.lock().unwrap() = port.proofs.lock().unwrap().clone();
        if tampered {
            reopened.claims.lock().unwrap().get_mut("A").unwrap().submission_id = Some("999".to_owned());
        }
        let tools = one_tool("hold", |_| Box::pin(async { Ok("held".to_owned()) }));
        let session = open(dir.path(), &reopened, Some(tools)).await;
        assert!(session.is_paused());
        session.resume("resume", BotExecutionResumeOptions::default()).await.unwrap();

        let first = session.await_reply(&a, BotSignal::new()).await.unwrap();
        if tampered {
            assert_eq!(first, refusal(MISMATCH));
        } else {
            assert_eq!(first, BotExecutionReplyOutcome::Completed { text: "A".to_owned() });
            assert_eq!(reopened.claims.lock().unwrap()["A"].submission_id, Some(a));
        }
        assert!(matches!(
            session.await_reply(&b, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(reopened.claims.lock().unwrap()["B"].submission_id, Some(b));
        assert_eq!(transport.calls().iter().filter(|call| call.model == "A").count(), usize::from(!tampered));
        session.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_input_that_does_not_fit_its_claim_never_reaches_a_model() {
    let input = |kind: &str, data: Value| SubmitInput::input("A").with_request_id("A").with_entry(kind, Some(data));
    let person = || json!({ BOT_EXECUTION_INPUT_KEY: "A" });
    let peer = |claim: &mut BotExecutionClaim| claim.peer = Some(peer_binding());

    let unnamed = SubmitInput::input("A").with_entry(BOT_PERSON_INPUT_KIND, Some(person()));
    assert_eq!(turn(|_| {}, unnamed).await, (refusal(NOT_PLACED), 0, None), "no request id");
    for data in [json!({}), json!({ BOT_EXECUTION_INPUT_KEY: 1 }), json!([person()])] {
        let outcome = turn(|_| {}, input(BOT_PERSON_INPUT_KIND, data.clone())).await;
        assert_eq!(outcome, (refusal(NO_CHOICE), 0, None), "{data}");
    }
    let other = input(BOT_PERSON_INPUT_KIND, person()).with_request_id("other");
    assert_eq!(turn(|_| {}, other).await, (refusal("Missing private claim"), 0, None), "another request");
    let taken = |claim: &mut BotExecutionClaim| claim.submission_id = Some("999".to_owned());
    assert_eq!(turn(taken, input(BOT_PERSON_INPUT_KIND, person())).await, (refusal(MISMATCH), 0, None));

    // A peer's claim needs exactly the delivery it was made for...
    for (kind, data) in [
        (BOT_PERSON_INPUT_KIND, delivery("request", "exchange", "delivery", "A")),
        (BOT_PEER_INPUT_KIND, person()),
        (BOT_PEER_INPUT_KIND, delivery("request", "exchange", "delivery", "B")),
        (BOT_PEER_INPUT_KIND, delivery("request", "another", "delivery", "A")),
        (BOT_PEER_INPUT_KIND, delivery("request", "exchange", "another", "A")),
        (BOT_PEER_INPUT_KIND, delivery("question", "exchange", "delivery", "A")),
    ] {
        let outcome = turn(peer, input(kind, data.clone())).await;
        assert_eq!(outcome, (refusal(LOST_PROVENANCE), 0, None), "{kind} {data}");
    }
    // ...and an input that says it is a peer's needs such a claim.
    let mut named = person();
    named["peerOrigin"] = Value::Null;
    for (kind, data) in [(BOT_PEER_INPUT_KIND, person()), (BOT_PERSON_INPUT_KIND, named)] {
        let outcome = turn(|_| {}, input(kind, data.clone())).await;
        assert_eq!(outcome, (refusal(NO_AUTHORITY), 0, None), "{kind} {data}");
    }

    let exact = input(BOT_PEER_INPUT_KIND, delivery("request", "exchange", "delivery", "A"));
    let (outcome, calls, recorded) = turn(peer, exact).await;
    assert_eq!((outcome, calls), (BotExecutionReplyOutcome::Completed { text: "answered".to_owned() }, 1));
    assert!(recorded.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_serves_one_claim_and_between_1_and_64_placed_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let transport = ScriptedTransport::new();
    transport.push_msg(make_tool_msg("hold", json!({})));
    let port = TestPort::new(Arc::clone(&transport), None);
    let (entered, release) = (Gate::new(), Gate::new());
    let tools = {
        let (entered, release) = (Arc::clone(&entered), Arc::clone(&release));
        one_tool("hold", move |_| {
            entered.release();
            let release = Arc::clone(&release);
            Box::pin(async move {
                release.wait().await;
                Ok("held".to_owned())
            })
        })
    };
    let session = open(dir.path(), &port, Some(tools)).await;
    let a = session.send(BotExecutionSendInput::new("A", "A")).await.unwrap().submission_id;
    entered.wait().await;
    let conversation = session.conversation();
    let resolve = |inputs: Vec<u64>| {
        let (port, conversation) = (Arc::clone(&port), conversation.clone());
        async move { resolve_bot_execution_sources(port.as_ref(), "bot:one", &conversation, &inputs).await }
    };

    let running = a.parse::<u64>().unwrap();
    let none = Err("This execution has no admitted input binding.".to_owned());
    assert_eq!(resolve(Vec::new()).await, none);
    assert_eq!(resolve(vec![running; 65]).await, none);
    assert_eq!(resolve(vec![running; 64]).await.unwrap().submission_id, Some(a.clone()));
    assert_eq!(resolve(vec![running, 9_999]).await, Err(NOT_PLACED.to_owned()), "an unknown input");
    let waiting = session.send(BotExecutionSendInput::new("D", "D")).await.unwrap().submission_id;
    assert_eq!(resolve(vec![waiting.parse().unwrap()]).await, Err(NOT_PLACED.to_owned()), "a queued input");

    // An input that joins the running turn brings a claim of its own. Straight into the conversation:
    // what the session makes of a "steer" is not the point here.
    let joining = SubmitInput::input("B")
        .with_request_id("B")
        .with_entry(BOT_PERSON_INPUT_KIND, Some(json!({ BOT_EXECUTION_INPUT_KEY: "B" })))
        .with_when_busy("steer");
    conversation.submit(joining).await.unwrap();
    release.release();
    assert_eq!(
        session.await_reply(&a, BotSignal::new()).await.unwrap(),
        refusal("Inputs with distinct execution bindings cannot share a model request.")
    );
    assert_eq!(transport.calls().iter().filter(|call| call.owner.as_deref() != Some("D")).count(), 1);
    session.shutdown().await;
}
