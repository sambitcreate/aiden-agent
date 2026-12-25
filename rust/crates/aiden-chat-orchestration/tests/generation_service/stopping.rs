//! rust-only: a Stop that arrives while the turn is still being prepared (`initializing`,
//! `initialization.controller.signal` in `llm-client.ts`).

use std::time::Duration;

use aiden_generation_core::contracts::CancelOrigin;

use super::*;

/// How long the slow parts below take when nothing stops them.
const SLOW: Duration = Duration::from_secs(20);
/// How soon a Stop must be over.
const SOON: Duration = Duration::from_secs(5);

/// One chat's MCP server that does not answer; every other chat has none.
struct SilentServer {
    chat_id: &'static str,
    connecting: mpsc::UnboundedSender<()>,
}

impl ToolCatalog for SilentServer {
    fn tools(&self, _chat_id: &str) -> Vec<Arc<dyn AgentTool>> {
        Vec::new()
    }

    fn mcp_turn(&self, chat_id: &str, turn: &TurnToolContext<'_>) -> Result<McpTurnTools, String> {
        if chat_id == self.chat_id {
            self.connecting.send(()).ok();
            let wait = Duration::from_millis(5);
            for _ in 0..SLOW.as_millis() / wait.as_millis() {
                if turn.stop.is_some_and(|stop| stop.is_cancelled()) {
                    break;
                }
                std::thread::park_timeout(wait);
            }
        }
        Ok(McpTurnTools::default())
    }
}

fn silent_rig(steps: Vec<FauxStep>) -> (Rig, mpsc::UnboundedReceiver<()>) {
    let (connecting, connects) = mpsc::unbounded_channel();
    let rig = rig_over(steps, Arc::new(SilentServer { chat_id: "slow", connecting }), None, |sink| Arc::new(sink));
    (rig, connects)
}

impl Rig {
    /// Sends `StartTurn` without waiting for its answer.
    fn send_start(
        &self,
        stream_id: &str,
        chat_id: &str,
        extra: Object,
    ) -> oneshot::Receiver<Result<StartReceipt, AgentCommandError>> {
        let (tx, rx) = oneshot::channel();
        assert!(self.commands.send(AgentCommand::StartTurn {
            stream_id: stream_id.to_owned(),
            owner: owner("doc-1"),
            params: Box::new(StartTurnParams {
                chat_id: chat_id.to_owned(),
                provider_id: "faux".to_owned(),
                model: "faux".to_owned(),
                thinking_level: None,
                content: JsString::from("hello"),
                attachments: Vec::new(),
                turn_id: None,
                visible_message_id: None,
                extra,
            }),
            reply: Box::new(move |result| {
                tx.send(result).ok();
            }),
        }));
        rx
    }

    fn stop(&self, stream_id: &str, owner_id: &str, origin: CancelOrigin) {
        assert!(self.commands.send(AgentCommand::Cancel {
            stream_id: stream_id.to_owned(),
            owner: owner(owner_id),
            origin,
        }));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_waiting_for_its_servers_holds_up_no_other_chat_and_stops_at_once() {
    let (mut rig, mut connects) = silent_rig(vec![text("From the other chat.")]);
    let mut slow = rig.send_start("s-slow", "slow", Object::new());
    connects.recv().await.unwrap();
    assert!(rig.service.is_busy("slow"));
    assert_eq!(rig.service.stream_id_for_chat("slow").as_deref(), Some("s-slow"));

    // Another chat starts and answers while the first still waits for its server.
    tokio::time::timeout(SOON, rig.start("s-quick", "quick", "hi")).await.expect("the other chat starts").unwrap();
    let (_, quick) = tokio::time::timeout(SOON, rig.until_end()).await.expect("and answers");
    assert_eq!(content(&quick), "From the other chat.");
    assert!(slow.try_recv().is_err(), "the first chat is still starting");

    // Someone else's Stop is not this window's.
    rig.stop("s-slow", "doc-2", CancelOrigin::UserStop);
    rig.stop("s-slow", "doc-1", CancelOrigin::UserStopTakeBack);
    assert_eq!(tokio::time::timeout(SOON, slow).await.expect("the Stop is read").unwrap().unwrap().stream_id, "s-slow");
    let (_, end) = tokio::time::timeout(SOON, rig.until_end()).await.expect("the turn ends");
    assert!(end.cancelled);
    assert_eq!(end.cancellation_origin, Some(GenerationCancellationOrigin::UserStop));
    assert!(end.empty_output, "nothing was answered, so the composer gets its prompt back");
    assert_eq!(rig.model.requests().len(), 1, "the stopped turn never reached the model");
    assert!(!rig.service.is_busy("slow"));
    assert!(!rig.service.has_unsettled_runs());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quitting_ends_a_turn_that_is_still_starting() {
    let (rig, mut connects) = silent_rig(Vec::new());
    let slow = rig.send_start("s-slow", "slow", Object::new());
    connects.recv().await.unwrap();
    assert!(rig.service.has_unsettled_runs());

    assert!(rig.service.shutdown(SOON).await, "the quit does not wait for the server");
    assert_eq!(slow.await.unwrap(), Err(AgentCommandError::Failed(QUITTING.to_owned())));
}
