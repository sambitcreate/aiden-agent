//! What a Bot routine's run on `aiden serve` sets off besides its result: the person's hooks and the
//! usage count (`main/services/scheduled-bot-routines.ts:214`, `:788`).

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_hooks::{HookOrigin, HookProposalInput, HookScope, HookService, HookServiceDeps};
use aiden_schedule::types::ScheduledRunResult;
use serde_json::{Value, json};

use crate::serve_parity::bot::routine_turns::{Host, Reply, TASK};
use crate::serve_parity::bot::setup::managed_home;
use crate::serve_parity::support::{ANALYTICS_REPORTER, temp_dir};

/// Saves an owner's hook that writes what it is told to `<event>.json` in the folder it runs in.
pub async fn hook(service: &HookService, event: &str, scope: HookScope) {
    let saved = service.save_hook(HookProposalInput {
        scope,
        event: event.to_owned(),
        matcher: None,
        handler: Some(
            json!({ "type": "command", "command": format!("cat > {event}.tmp && mv {event}.tmp {event}.json") }),
        ),
        name: None,
        existing_id: None,
        delete: false,
        origin: HookOrigin::Owner,
    });
    assert!(saved.await.unwrap().is_some(), "the {event} hook is saved");
}

pub async fn told(file: &Path) -> Value {
    let read = async {
        loop {
            if let Ok(text) = std::fs::read_to_string(file) {
                return serde_json::from_str(&text).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), read).await.expect("the hook ran")
}

/// rust-only: a routine's end runs the person's hooks in the Bot's folder with what happened, and is
/// counted without its words (scheduled-bot-routines.ts:214-259, :788)
#[tokio::test(flavor = "multi_thread")]
async fn a_routines_end_runs_the_persons_hooks_in_the_bots_folder_and_is_counted() {
    let _listening = ANALYTICS_REPORTER.lock().await;
    let counted: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let sink = Arc::clone(&counted);
    aiden_analytics::report::set_analytics_reporter(
        Some(Arc::new(move |event, props| {
            let props = props.map(|props| aiden_json::to_string(&props.clone().into()));
            sink.lock().unwrap().push((event.to_owned(), props.unwrap_or_default()));
        })),
        None,
    );
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let service = HookService::new(HookServiceDeps::new(tmp.path().join("hooks"), tmp.path().to_owned()));
    let ada = HookScope::Bot { bot_id: host.bot_id.clone() };
    hook(&service, "RoutineRun", ada.clone()).await;
    hook(&service, "RoutineFailed", HookScope::Global).await;
    host.daemon.set_hook_service(Arc::new(service));
    let folder = managed_home(tmp.path(), &host.bot_id);
    let scheduler = host.scheduler();

    host.script([Reply::Say("Digest.")]);
    let run = scheduler.run_now(TASK, None).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Success, "{run:?}");
    let ran = told(&folder.join("RoutineRun.json")).await;
    assert_eq!(
        (&ran["hook_event_name"], &ran["bot_id"], &ran["routine_id"], &ran["routine_name"], &ran["run_id"]),
        (&json!("RoutineRun"), &json!(host.bot_id), &json!(TASK), &json!("Digest"), &json!(run.id))
    );
    assert_eq!((&ran["result"], &ran["trigger"]), (&json!("success"), &json!("manual")));

    // No reply is left, so the model answers with an error.
    let run = scheduler.run_now(TASK, None).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Error, "{run:?}");
    let failed = told(&folder.join("RoutineFailed.json")).await;
    assert_eq!((&failed["run_id"], &failed["error"]), (&json!(run.id), &json!(run.error.unwrap())));
    assert_eq!(failed["will_retry"], json!(false));

    let counted = counted.lock().unwrap().clone();
    for props in [r#"{"trigger":"manual","result":"success"}"#, r#"{"trigger":"manual","result":"failed"}"#] {
        assert!(counted.contains(&("bot_routine_ran".to_owned(), props.to_owned())), "{props}: {counted:?}");
    }
    host.close().await;
}
