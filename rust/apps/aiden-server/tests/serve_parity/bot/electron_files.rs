//! rust-only: a fire whose request Electron v0.75.0 sent in the routine's own conversation file
//! (`openRoutine` in main/services/bot-runtime/harness-host.ts), on `aiden serve`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use aiden_schedule::types::{ScheduledRun, ScheduledRunResult};
use aiden_server::serve_parity::state::{atomic_json, read_json_value};
use serde_json::{Value, json};

use crate::serve_parity::bot::routine_turns::{Host, Reply, TASK};
use crate::serve_parity::bot::setup::bot_folder;
use crate::serve_parity::support::temp_dir;

/// A session of the Electron app: `desk-1` was answered, `desk-2` was cut off in a tool call and `desk-3`
/// waits.
const ELECTRON: &str =
    include_str!("../../../../../crates/aiden-bot-runtime/tests/fixtures/electron-session-pi110.sql");

pub fn routine_file(dir: &Path, bot_id: &str) -> PathBuf {
    let folder = bot_folder(dir, bot_id).join("routines").join(TASK);
    std::fs::create_dir_all(&folder).unwrap();
    folder.join("session.sqlite")
}

/// Starts the server with a fire it had claimed, and returns the run that came of it and how often the
/// model was asked meanwhile.
async fn recovered(host: &Host, fire: &str) -> (ScheduledRun, usize) {
    let schedules = host.dir.join("schedules.json");
    let mut saved = read_json_value(&schedules, Value::Null).unwrap();
    let fire_time: i64 = fire.rsplit(':').next().unwrap().parse().unwrap();
    saved["tasks"][0]["pendingRoutineFires"] =
        json!([{ "requestId": fire, "fireTime": fire_time, "prompt": "Write the digest.", "name": "Digest" }]);
    atomic_json(&schedules, &saved).unwrap();
    let before = host.asked();
    let serve = host.serve().await;
    let settled = async {
        loop {
            let run = serve.scheduler.store.runs(TASK, 9).await.into_iter().find(|run| run.id == fire);
            let task = serve.scheduler.store.get(TASK).await.unwrap();
            if let Some(run) = run
                && task.pending_routine_fires.is_none_or(|fires| fires.is_empty())
            {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let run = tokio::time::timeout(Duration::from_secs(20), settled).await.expect("the fire is settled");
    serve.stop().await;
    (run, host.asked() - before)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_routines_own_file_from_electron_is_continued_and_no_fire_repeated() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let _scheduler = host.scheduler();
    host.bots.stop().await;
    let file = routine_file(&host.dir, &host.bot_id);
    let session = ELECTRON.replace("desk-", &format!("routine:{TASK}:"));
    rusqlite::Connection::open(&file).unwrap().execute_batch(&session).unwrap();

    let (answered, asked) = recovered(&host, "routine:r-turn:1").await;
    assert_eq!((answered.result, answered.output.as_str(), asked), (ScheduledRunResult::Success, "hi there", 0));
    let (cut_off, asked) = recovered(&host, "routine:r-turn:2").await;
    assert_eq!((cut_off.result, asked), (ScheduledRunResult::Error, 0));
    assert!(cut_off.error.unwrap().contains("was not run again"));

    // The next fire goes on in the same conversation.
    host.script([Reply::Say("Digest.")]);
    let (next, asked) = recovered(&host, "routine:r-turn:13").await;
    assert_eq!((next.result, next.output.as_str(), asked), (ScheduledRunResult::Success, "Digest.", 1), "{next:?}");
    assert!(host.last_asked().contains("hi there"), "{}", host.last_asked());

    // A damaged file may hold the fire. It is put aside, and the fire after it runs in a new one.
    std::fs::write(&file, "not a database, and long enough to be read as one of them").unwrap();
    let (unreadable, asked) = recovered(&host, "routine:r-turn:14").await;
    assert_eq!((unreadable.result, asked), (ScheduledRunResult::Error, 0));
    assert!(unreadable.error.unwrap().contains("could not read"));
    host.script([Reply::Say("Fresh.")]);
    let (next, _) = recovered(&host, "routine:r-turn:15").await;
    assert_eq!((next.result, next.output.as_str()), (ScheduledRunResult::Success, "Fresh."));
    let kept = std::fs::read_dir(file.parent().unwrap()).unwrap();
    let kept = kept.filter(|entry| entry.as_ref().unwrap().file_name().to_string_lossy().contains(".corrupt-"));
    assert_eq!(kept.count(), 1);
    host.close().await;
}
