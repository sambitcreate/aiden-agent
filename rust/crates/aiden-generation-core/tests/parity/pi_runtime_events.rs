//! port-of: main/services/pi-runtime-events.test.ts

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_generation_core::runtime_events::{
    ObserverError, PiRuntimeAgentEvent, PiRuntimeEventChannel, PiRuntimeEventEnvelope, PiRuntimeEventObserver,
    PiRuntimeEventPayload, PiRuntimeEventState, PiRuntimeIdentity, PiRuntimeLane, RetryReason, RunEnd, RunInput,
    RunOutcome, RuntimeEventError, RuntimePhase, initial_pi_runtime_event_state, project_pi_runtime_agent_event,
    reduce_pi_runtime_event_state, sync_observer,
};
use aiden_json::{Value, json};

use crate::support::Executor;

fn identity() -> PiRuntimeIdentity {
    PiRuntimeIdentity {
        run_id: "run-one".into(),
        session_id: "chat-one".into(),
        lane: PiRuntimeLane::Foreground,
        parent_run_id: None,
    }
}

fn channel(executor: &Executor, errors: Option<Arc<Mutex<Vec<String>>>>, mut clock: f64) -> PiRuntimeEventChannel {
    PiRuntimeEventChannel::new(
        &identity(),
        Arc::new(move |error: &ObserverError| {
            if let Some(errors) = &errors {
                errors.lock().unwrap().push(error.to_string());
            }
        }),
        Box::new(move || {
            clock += 1.0;
            clock
        }),
        Arc::new(executor.clone()),
    )
}

/// ts: canonical Pi runtime events keep monotonic run, attempt, and turn identity
#[test]
fn canonical_pi_runtime_events_keep_monotonic_run_attempt_and_turn_identity() {
    let executor = Executor::new();
    let observed: Arc<Mutex<Vec<PiRuntimeEventEnvelope>>> = Arc::default();
    let observer_errors: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut source = identity();
    let mut channel = channel(&executor, Some(observer_errors.clone()), 100.0);
    source.run_id = "MUTATED_AFTER_CONSTRUCTION".into();
    assert_ne!(channel.identity().run_id, source.run_id);
    let sink = observed.clone();
    let observer: PiRuntimeEventObserver = Arc::new(move |event, _signal| {
        let sink = sink.clone();
        Box::pin(async move {
            let sequence = event.sequence;
            sink.lock().unwrap().push(event);
            if sequence == 2 {
                return Err::<(), ObserverError>("projection failed".into());
            }
            Ok(())
        })
    });
    channel.observe(observer);

    channel.emit(PiRuntimeEventPayload::RunStart { input: RunInput::AppendAndRun }).unwrap();
    channel.set_attempt(1);
    channel.emit(PiRuntimeEventPayload::AgentEvent { event: PiRuntimeAgentEvent::TurnStart, durable: false }).unwrap();
    channel
        .emit(PiRuntimeEventPayload::AgentEvent {
            event: PiRuntimeAgentEvent::MessageEnd { message_role: "user".into(), stop_reason: None },
            durable: true,
        })
        .unwrap();
    channel
        .emit(PiRuntimeEventPayload::Retry {
            attempt: 2,
            max_attempts: 6,
            reason: RetryReason::Provider,
            delay_ms: 5.0,
        })
        .unwrap();
    channel.set_attempt(2);
    let end = RunEnd { outcome: RunOutcome::Completed, attempts: 2, reason: None };
    channel.emit(PiRuntimeEventPayload::RunEnd(end.clone())).unwrap();
    executor.block_on(channel.settle_observers());

    let observed = observed.lock().unwrap();
    assert_eq!(observed.iter().map(|event| event.sequence).collect::<Vec<_>>(), vec![1, 2, 3, 4, 5]);
    assert_eq!(observed[1].turn.as_ref().map(|turn| turn.id.as_str()), Some("run-one:turn:0"));
    assert_eq!(observed[1].identity.run_id, "run-one");
    assert_eq!(observed[4].attempt, 2);
    assert_eq!(*observer_errors.lock().unwrap(), vec!["projection failed".to_owned()]);
    assert_eq!(
        channel.snapshot(),
        PiRuntimeEventState {
            last_sequence: 5,
            phase: RuntimePhase::Settled,
            attempt: 2,
            turn_index: 0,
            durable_message_count: 1,
            active_tool_calls: BTreeSet::new(),
            outcome: Some(end),
        }
    );
}

fn zero_usage() -> Value {
    json!({
        "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
        "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 }
    })
}

/// ts: canonical Pi events omit private reasoning, tool payloads, and provider errors
#[test]
fn canonical_pi_events_omit_private_reasoning_tool_payloads_and_provider_errors() {
    let reasoning = project_pi_runtime_agent_event(&json!({
        "type": "message_update",
        "message": {
            "role": "assistant",
            "content": [{ "type": "thinking", "thinking": "PRIVATE_REASONING" }],
            "api": "openai-responses", "provider": "openai", "model": "test",
            "usage": zero_usage(), "stopReason": "stop", "timestamp": 1
        },
        "assistantMessageEvent": {
            "type": "thinking_delta",
            "contentIndex": 0,
            "delta": "PRIVATE_REASONING",
            "partial": {
                "role": "assistant", "content": [],
                "api": "openai-responses", "provider": "openai", "model": "test",
                "usage": zero_usage(), "stopReason": "stop", "timestamp": 1
            }
        }
    }))
    .unwrap();
    let tool = project_pi_runtime_agent_event(&json!({
        "type": "tool_execution_end",
        "toolCallId": "call-1",
        "toolName": "read_file",
        "result": { "content": [{ "type": "text", "text": "PRIVATE_TOOL_RESULT" }] },
        "isError": true
    }))
    .unwrap();
    let both = aiden_json::to_string(&json!({ "reasoning": reasoning.to_value(), "tool": tool.to_value() }));
    assert!(!both.contains("PRIVATE_"));
    assert_eq!(
        reasoning.to_value(),
        json!({ "type": "message_update", "update": "thinking_delta", "contentIndex": 0 })
    );
    assert_eq!(
        tool.to_value(),
        json!({ "type": "tool_execution_end", "toolCallId": "call-1", "toolName": "read_file", "isError": true })
    );
}

/// ts: the critical canonical reducer rejects sequence gaps before projection
#[test]
fn the_critical_canonical_reducer_rejects_sequence_gaps_before_projection() {
    let error = reduce_pi_runtime_event_state(
        &initial_pi_runtime_event_state(),
        &PiRuntimeEventEnvelope {
            version: 1,
            identity: identity(),
            sequence: 2,
            attempt: 0,
            turn: None,
            timestamp: 1.0,
            payload: PiRuntimeEventPayload::RunStart { input: RunInput::ContinueDurableTail },
        },
    )
    .unwrap_err();
    assert!(matches!(error, RuntimeEventError::NotContiguous));
    assert!(error.to_string().contains("not contiguous"));
}

/// ts: closing the canonical channel aborts passive observer work
#[test]
fn closing_the_canonical_channel_aborts_passive_observer_work() {
    let executor = Executor::new();
    let mut channel = channel(&executor, None, 0.0);
    let observer_aborted = Arc::new(AtomicBool::new(false));
    let flag = observer_aborted.clone();
    let observer: PiRuntimeEventObserver = Arc::new(move |_event, signal| {
        let flag = flag.clone();
        Box::pin(async move {
            if !signal.aborted() {
                signal.cancelled().await;
            }
            flag.store(true, Ordering::SeqCst);
            Ok(())
        })
    });
    channel.observe(observer);
    channel.emit(PiRuntimeEventPayload::RunStart { input: RunInput::ContinueDurableTail }).unwrap();
    executor.run_until_stalled();
    assert!(!observer_aborted.load(Ordering::SeqCst));
    channel.close();
    executor.block_on(channel.settle_observers());
    assert!(observer_aborted.load(Ordering::SeqCst));
}

/// ts: observers each receive a private event copy that cannot leak into others
#[test]
fn observers_each_receive_a_private_event_copy_that_cannot_leak_into_others() {
    let executor = Executor::new();
    let mut channel = channel(&executor, None, 0.0);
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    channel.observe(sync_observer(|mut event, _signal| {
        if let PiRuntimeEventPayload::RunStart { input } = &mut event.payload {
            *input = RunInput::ContinueDurableTail;
        }
        event.sequence = 99;
        Ok(())
    }));
    let sink = seen.clone();
    channel.observe(sync_observer(move |event, _signal| {
        if let PiRuntimeEventPayload::RunStart { input } = event.payload {
            sink.lock().unwrap().push(format!("{}:{input:?}", event.sequence));
        }
        Ok(())
    }));
    let emitted = channel.emit(PiRuntimeEventPayload::RunStart { input: RunInput::AppendAndRun }).unwrap();
    executor.block_on(channel.settle_observers());
    assert_eq!(*seen.lock().unwrap(), vec!["1:AppendAndRun".to_owned()]);
    assert_eq!(emitted.sequence, 1);
    assert_eq!(emitted.payload, PiRuntimeEventPayload::RunStart { input: RunInput::AppendAndRun });
}
