//! rust-only: quitting waits until the host has heard how every reply ended (`llmClient.shutdown()`
//! awaits each run's `finally`, which includes saving it).

use std::time::Duration;

use aiden_agent_core::{AgentError, AgentMessage, CancelSignal, CompletedTurn, TurnAction};
use aiden_chat_orchestration::service::{TurnContinuationHook, UndeliveredSteer};

use super::stopping::SOON;
use super::*;

/// A host that is slow to take a reply's end.
struct SlowHost {
    sink: Sink,
    reached: mpsc::UnboundedSender<()>,
    go_on: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl GenerationSink for SlowHost {
    fn emit(&self, event: GenerationEvent) {
        if matches!(event.body, GenerationEventBody::Done(_) | GenerationEventBody::Error { .. }) {
            self.reached.send(()).ok();
            self.go_on.lock().unwrap().recv_timeout(Duration::from_secs(20)).ok();
        }
        self.sink.emit(event);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quitting_waits_for_a_reply_whose_end_is_still_on_its_way_to_the_window() {
    let (reached, mut at_the_end) = mpsc::unbounded_channel();
    let (go_on, gate) = std::sync::mpsc::channel();
    let mut rig = rig_into(vec![text("All of it.")], Vec::new(), None, |sink| {
        Arc::new(SlowHost { sink, reached, go_on: Mutex::new(gate) })
    });
    rig.start("s1", "chat-1", "first").await.unwrap();
    at_the_end.recv().await.expect("the reply ends");
    assert!(rig.service.live_turns().is_empty(), "the run itself is over");

    assert!(!rig.service.shutdown(Duration::from_millis(50)).await, "its end has not arrived yet");
    go_on.send(()).unwrap();
    assert!(rig.service.shutdown(Duration::from_secs(10)).await);
    let mut ended = false;
    while let Ok(event) = rig.events.try_recv() {
        ended |= matches!(event.body, GenerationEventBody::Done(_));
    }
    assert!(ended, "the window has the reply's end by the time the quit goes on");
}

/// Helpers that take until `may_stop` to stop once their run is over.
struct SlowHelpers {
    stopping: mpsc::UnboundedSender<()>,
    may_stop: tokio::sync::Semaphore,
}

#[async_trait::async_trait]
impl TurnContinuationHook for SlowHelpers {
    fn run_began(&self, _: &str, _: &GenerationOwner, _: &StartTurnParams, _: UndeliveredSteer) {}

    fn steered(&self, _: &str) {}

    async fn finish_turn(
        &self,
        _: &str,
        _: &CompletedTurn,
        _: &CancelSignal,
    ) -> Result<Option<TurnAction>, AgentError> {
        Ok(None)
    }

    fn transform_context(&self, _: &str, messages: Vec<AgentMessage>) -> Vec<AgentMessage> {
        messages
    }

    async fn run_ended(&self, _: &str) {
        self.stopping.send(()).ok();
        self.may_stop.acquire().await.unwrap().forget();
    }
}

/// `await chatBatch?.close()` before `settleRun`: a helper saves what it had done as it stops, so a
/// quit waits for it. The reply itself does not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quit_waits_for_the_helpers_of_a_reply_that_is_over() {
    let (stopping, mut stops) = mpsc::unbounded_channel();
    let helpers = Arc::new(SlowHelpers { stopping, may_stop: tokio::sync::Semaphore::new(0) });
    let mut rig = rig_into(vec![text("Done.")], Vec::new(), None, |sink| Arc::new(sink));
    drop(rig.service.clone().with_turn_continuation(helpers.clone()));
    rig.start("s-1", "chat", "hi").await.unwrap();
    rig.until_end().await;
    stops.recv().await.unwrap();
    assert!(!rig.service.is_busy("chat"), "the chat can go on");
    assert!(!rig.service.shutdown(Duration::from_millis(50)).await, "the helpers have not stopped");

    helpers.may_stop.add_permits(1);
    assert!(rig.service.shutdown(SOON).await);
}
