//! rust-only: quitting waits until the host has heard how every reply ended (`llmClient.shutdown()`
//! awaits each run's `finally`, which includes saving it).

use std::time::Duration;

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
