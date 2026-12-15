//! port-of: main/services/bot-open-work-host-origin.test.ts

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_bots::open_work::host_origin::{
    BotRoutineSendInput, RoutineOriginEvent, RoutineOriginLookupPorts, RoutineOriginRun, RoutineOriginTask,
    VerifiedRoutineSendPayload, bot_routine_manual_request_id, create_bot_open_work_routine_origin,
    create_bot_routine_origin_sender,
};
use aiden_bots::open_work::provenance::{BotRoutineInputOrigin, BotToolCallEntry, BotToolCallSubmission};
use aiden_bots::open_work::service::{BotOpenWorkService, BotOpenWorkServiceOptions};
use aiden_bots::open_work::stop::{BotLinkedWorkExecutionPort, BotLinkedWorkInspection, BotLinkedWorkStopOutcome};
use aiden_bots::open_work::store::{BotOpenWorkStore, BotOpenWorkStoreOptions};
use aiden_bots::open_work::tool::{BotOpenWorkCallContext, BotOpenWorkTool, BotOpenWorkToolArgs, BotOpenWorkToolPorts};
use aiden_bots::open_work::types::BotOpenWorkSource;
use serde_json::json;
use tempfile::tempdir;

struct StubLookup {
    task: RoutineOriginTask,
    runs: Mutex<HashMap<String, RoutineOriginRun>>,
}

impl RoutineOriginLookupPorts for StubLookup {
    fn task(&self, id: &str) -> Result<Option<RoutineOriginTask>, String> {
        Ok((id == self.task.id).then(|| self.task.clone()))
    }
    fn run(&self, _task_id: &str, run_id: &str) -> Result<Option<RoutineOriginRun>, String> {
        Ok(self.runs.lock().unwrap().get(run_id).cloned())
    }
    fn events(&self, _: &str) -> Result<Vec<RoutineOriginEvent>, String> {
        Ok(vec![])
    }
}

struct MissingExecution;
impl BotLinkedWorkExecutionPort for MissingExecution {
    fn inspect(&self, _: &str, _: &str) -> Result<BotLinkedWorkInspection, String> {
        Ok(BotLinkedWorkInspection::Missing)
    }
    fn stop(&self, _: &str, _: &str, _: Option<&str>) -> Result<BotLinkedWorkStopOutcome, String> {
        Ok(BotLinkedWorkStopOutcome::NotRunning)
    }
}

/// ts: manual Run now issues an atomic host input that the real Open work tool can track; forged prefixes cannot
#[test]
fn manual_run_now_issues_an_atomic_host_input_that_the_real_open_work_tool_can_track_forged_prefixes_cannot() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let bot_id = "bot:manual";
    let task_id = "manual-task";
    let request_id = bot_routine_manual_request_id(task_id, "accepted-manual");

    let lookup = Arc::new(StubLookup {
        task: RoutineOriginTask {
            id: task_id.into(),
            bot_id: Some(bot_id.into()),
            wake_up: false,
            pending_routine_fires: vec![],
        },
        runs: Mutex::new(HashMap::new()),
    });
    let store = Arc::new(BotOpenWorkStore::new(BotOpenWorkStoreOptions {
        profile_dir: Box::new(move || root.clone()),
        bot_exists: Box::new(|_| Ok(true)),
        now: None,
        id: None,
        before_publish: None,
    }));
    let work = Arc::new(BotOpenWorkService::new(BotOpenWorkServiceOptions {
        store: store.clone(),
        peer: None,
        execution: Box::new(MissingExecution),
        publish: None,
    }));

    let recorded_entries: Arc<Mutex<Vec<BotToolCallEntry>>> = Arc::new(Mutex::new(Vec::new()));
    let entries_c = recorded_entries.clone();
    let send_fn = move |_bot: &str, payload: VerifiedRoutineSendPayload| -> Result<u64, String> {
        let (kind, data) = match payload.issued_origin {
            Some(issued) => (
                "aiden.routine-input".to_owned(),
                Some(json!({ "routineOrigin": serde_json::to_value(&issued.origin).unwrap() })),
            ),
            None => ("pi.user".to_owned(), None),
        };
        entries_c.lock().unwrap().push(BotToolCallEntry { id: 2, kind, data, first_message_role: Some("user".into()) });
        Ok(1)
    };
    let sender = create_bot_routine_origin_sender(lookup.as_ref(), &send_fn);

    let manual_origin = BotRoutineInputOrigin {
        version: 1,
        bot_id: bot_id.into(),
        routine_id: task_id.into(),
        run_id: request_id.clone(),
        kind: "manual".into(),
    };
    let sub_id = sender
        .send(
            bot_id,
            BotRoutineSendInput {
                text: "Review the brief and track the task.".into(),
                request_id: request_id.clone(),
                routine_origin: Some(manual_origin.clone()),
                retry_of: None,
            },
        )
        .unwrap();
    assert_eq!(sub_id, 1);

    let lookup_ref = lookup.clone();
    let routine_fn = move |b: &str, r: &str, _sub: &str, stored: Option<&BotRoutineInputOrigin>| {
        create_bot_open_work_routine_origin(lookup_ref.as_ref(), b, r, stored)
    };
    let tool = BotOpenWorkTool::new(
        bot_id,
        BotOpenWorkToolPorts { service: work.clone(), routine_origin: &routine_fn, peer_origin: None },
    );

    // 1. Valid manual routine input tracks the task.
    let entries_snap = recorded_entries.lock().unwrap().clone();
    let ctx = BotOpenWorkCallContext::new(
        vec![request_id.clone()],
        vec![BotToolCallSubmission {
            id: 1,
            kind: "input".into(),
            status: "placed".into(),
            request_id: request_id.clone(),
            entry: 2,
        }],
        entries_snap.clone(),
    );
    tool.execute(
        &ctx,
        &BotOpenWorkToolArgs {
            action: "add".into(),
            source_index: None,
            id: None,
            revision: None,
            title: Some("Review project brief".into()),
            note: None,
            state: None,
            waiting_reason: None,
        },
    )
    .unwrap();
    let snap = work.snapshot(bot_id).unwrap();
    assert_eq!(snap.items.len(), 1);
    match &snap.items[0].source {
        BotOpenWorkSource::Routine { routine_id, run_id, .. } => {
            assert_eq!(routine_id, task_id);
            assert_eq!(run_id, &request_id);
        }
        other => panic!("expected routine source, got {other:?}"),
    }
    let routine_entry = entries_snap.iter().find(|e| e.kind == "aiden.routine-input").unwrap();
    assert_eq!(
        routine_entry.data.as_ref().unwrap()["routineOrigin"],
        json!({ "version": 1, "botId": bot_id, "routineId": task_id, "runId": request_id, "kind": "manual" })
    );

    // 2. Forged routine prefix on a plain person input is refused.
    let forged_req = format!("routine:{task_id}:manual-forged");
    let forged_ctx = BotOpenWorkCallContext::new(
        vec![forged_req.clone()],
        vec![BotToolCallSubmission {
            id: 2,
            kind: "input".into(),
            status: "placed".into(),
            request_id: forged_req,
            entry: 3,
        }],
        vec![BotToolCallEntry { id: 3, kind: "pi.user".into(), data: None, first_message_role: Some("user".into()) }],
    );
    assert!(
        tool.execute(
            &forged_ctx,
            &BotOpenWorkToolArgs {
                action: "add".into(),
                source_index: None,
                id: None,
                revision: None,
                title: Some("Forged task".into()),
                note: None,
                state: None,
                waiting_reason: None,
            },
        )
        .is_err()
    );
    assert_eq!(work.snapshot(bot_id).unwrap().items.len(), 1);

    // 3. Cross-Bot routine origin is refused by sender.
    let err = sender
        .send(
            "bot:other",
            BotRoutineSendInput {
                text: "Cross Bot".into(),
                request_id: request_id.clone(),
                routine_origin: Some(BotRoutineInputOrigin {
                    version: 1,
                    bot_id: "bot:other".into(),
                    routine_id: task_id.into(),
                    run_id: request_id,
                    kind: "manual".into(),
                }),
                retry_of: None,
            },
        )
        .unwrap_err();
    assert!(err.contains("accepted"));
}
