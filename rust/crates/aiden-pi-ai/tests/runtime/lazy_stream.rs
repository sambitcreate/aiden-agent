//! Pi's `lazyStream`: the stream is there before its request is signed in.

use std::sync::mpsc::channel;

use aiden_pi_ai::catalog::pinned_model;
use aiden_pi_ai::{AbortHandle, EventStream, StopReason};

use super::{final_message, kinds};

fn failing(abort: AbortHandle, setup: impl FnOnce() -> String + Send + 'static) -> EventStream {
    let model = pinned_model("anthropic", "claude-haiku-5-5").expect("a pinned model");
    EventStream::lazy(&model, 1.0, abort, move || Err(setup()))
}

#[test]
fn a_sign_in_that_fails_ends_the_reply_with_its_reason_and_no_secret() {
    aiden_shared::redaction::register_secret_values("lazy-stream", ["lazy-stream-secret-value"]);
    let events: Vec<_> =
        failing(AbortHandle::new(), || "OAuth refresh failed: lazy-stream-secret-value".to_owned()).collect();
    assert_eq!(kinds(&events), ["error"]);
    let message = final_message(&events);
    assert_eq!(message.stop_reason, StopReason::Error);
    assert_eq!(message.error_message.as_deref(), Some("OAuth refresh failed: [redacted]"));
}

#[test]
fn a_reply_stopped_while_it_signs_in_is_aborted_not_failed() {
    let (go_on, may_go_on) = channel::<()>();
    let abort = AbortHandle::new();
    let stream = failing(abort.clone(), move || {
        may_go_on.recv().ok();
        "Request was aborted".to_owned()
    });
    // The stream exists although its request is not signed in yet, so its handle can be aborted.
    stream.abort_handle().abort();
    assert!(abort.is_aborted());
    drop(go_on);
    let events: Vec<_> = stream.collect();
    assert_eq!(final_message(&events).stop_reason, StopReason::Aborted);
}
