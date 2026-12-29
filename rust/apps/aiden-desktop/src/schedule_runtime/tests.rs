use super::*;

/// rust-only: a failed turn's error is kept with the run, goes into the card of a task paused after
/// three of them, and from there to the model. Main keeps it as it is (schedule-service.ts:51-58,
/// .orch/ELECTRON-DEFECTS.md).
#[test]
fn a_failed_turns_error_is_recorded_without_its_credentials() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let ended = |error: &str| {
        let (tx, rx) = oneshot::channel();
        let finish = TurnFinish { content: String::new(), error: Some(error.to_owned()), cancelled: false };
        tx.send(finish).unwrap();
        runtime.block_on(finish_llm(&ScheduledTask::default(), rx, None)).unwrap()
    };
    let failed = ended("The host answered: Authorization: Bearer zq7Wm-invented-41xK");
    assert_eq!(failed.error.as_deref(), Some("The host answered: Authorization: Bearer [redacted]"));
    assert_eq!(failed.result, ScheduledRunResult::Error);
    // What decides "blocked" is the error itself, not what is left of it.
    let refused = ended("password=denied");
    assert_eq!((refused.error.as_deref(), refused.result), (Some("password=[redacted]"), ScheduledRunResult::Blocked));
    let plain = ended("The model reached its output limit.");
    assert_eq!(plain.error.as_deref(), Some("The model reached its output limit."));
}
