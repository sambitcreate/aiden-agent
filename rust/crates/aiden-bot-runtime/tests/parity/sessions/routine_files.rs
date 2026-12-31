//! rust-only: what Electron v0.75.0 left in a routine's own conversation file (`openRoutine` in
//! `main/services/bot-runtime/harness-host.ts`) is found there and never sent again. The files are dumps
//! of real sessions, with the requests of a routine.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_routine_sessions::BotRoutineSessionHooks;
use aiden_bot_runtime::harness_host::{BOT_ROUTINES_DIR, BOT_SESSION_FILE, bot_directory_name};
use aiden_bots::scheduled_routines::{
    BotRoutineFiled, BotRoutineFiledRequest, BotRoutineSubmissionOutcome, ScheduledRun, ScheduledRunTrigger,
    ScheduledTask,
};
use pretty_assertions::assert_eq;
use rusqlite::Connection;

use crate::bot_session_service::{Routines, Script, Setup, input, say};

const BOT: &str = "bot:a";
/// `-1` was answered, `-2` was cut off in a tool call, `-3` and `-4` wait behind it.
const SESSIONS: [&str; 3] = [
    include_str!("../../fixtures/electron-session.sql"),
    include_str!("../../fixtures/electron-session-v3.sql"),
    include_str!("../../fixtures/electron-session-pi110.sql"),
];

fn routine_file(profile: &Path, routine: &str) -> PathBuf {
    let dir = profile.join("bots").join(bot_directory_name(BOT).unwrap()).join(BOT_ROUTINES_DIR);
    dir.join(bot_directory_name(routine).unwrap()).join(BOT_SESSION_FILE)
}

/// The file a killed Electron app leaves: everything is still in the write-ahead log. `desk-1` is
/// `<prefix>1` there, and so on.
fn left_by_electron(profile: &Path, routine: &str, session: &str, prefix: &str, changes: &str) -> PathBuf {
    let path = routine_file(profile, routine);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let live = profile.join("live.sqlite");
    let conn = Connection::open(&live).unwrap();
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;").unwrap();
    conn.execute_batch(&session.replace("desk-", prefix)).unwrap();
    conn.execute_batch(changes).unwrap();
    for suffix in ["", "-wal"] {
        std::fs::copy(format!("{}{suffix}", live.display()), format!("{}{suffix}", path.display())).unwrap();
    }
    drop(conn);
    std::fs::remove_file(live).unwrap();
    path
}

/// Every session and log under `dir`. SQLite's index of the log holds nothing of its own.
fn bytes(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(bytes(&path));
        } else if !path.to_string_lossy().ends_with("-shm") {
            found.insert(path.clone(), std::fs::read(&path).unwrap());
        }
    }
    found
}

fn answered(text: &str) -> BotRoutineFiled {
    let outcome = BotRoutineSubmissionOutcome::Completed { text: text.to_owned() };
    BotRoutineFiled::Request(BotRoutineFiledRequest { outcome, no_update: false, claims: None })
}

fn cut_off() -> BotRoutineFiled {
    let outcome = BotRoutineSubmissionOutcome::Interrupted { settled: false };
    BotRoutineFiled::Request(BotRoutineFiledRequest { outcome, no_update: false, claims: None })
}

#[tokio::test]
async fn every_request_in_any_of_a_bots_routine_files_is_found_and_the_files_stay_as_they_are() {
    for session in SESSIONS {
        let profile = tempfile::tempdir().unwrap();
        left_by_electron(profile.path(), "mail", session, "routine:mail:", "");
        left_by_electron(profile.path(), "news", session, "routine:news:", "");
        let before = bytes(profile.path());
        let service = Setup::new(&Script::new(Vec::new())).open(profile.path());
        let look = async |request: &str| service.filed_routine_request(BOT, request).await.unwrap();
        assert_eq!(look("routine:mail:1").await, answered("hi there"));
        assert_eq!(look("routine:news:1").await, answered("hi there"));
        assert_eq!(look("routine:mail:2").await, cut_off());
        assert_eq!(look("routine:news:3").await, cut_off());
        assert_eq!(look("routine:mail:9").await, BotRoutineFiled::Nowhere);
        assert_eq!(look("%").await, BotRoutineFiled::Nowhere);
        assert!(!service.can_retry_routine_request(BOT, "routine:mail:1").await);
        assert!(!service.can_retry_routine_request(BOT, "routine:mail:2").await);
        service.shutdown().await.unwrap();
        let mut after = bytes(profile.path());
        after.retain(|path, _| before.contains_key(path));
        assert!(after == before, "a routine's file changed");
    }
}

#[tokio::test]
async fn what_a_routine_said_about_its_run_counts() {
    let profile = tempfile::tempdir().unwrap();
    let mark = |id: u32, kind: &str, request: &str| {
        format!(
            r#"INSERT INTO entries VALUES({id},1,NULL,{id},'{{"kind":"{kind}","data":{{"requestId":"{request}"}},"id":{id},"conversationId":1}}');"#
        )
    };
    let unanswered = |id: u32, more: &str| {
        format!(
            r#"INSERT INTO submissions VALUES({id},1,'routine:mail:{id}','unanswered','{{"conversationId":1,"requestId":"routine:mail:{id}","type":"input","status":"unanswered","entry":14,"id":{id}{more}}}');"#
        )
    };
    let changes = [
        mark(900, "aiden.routine-no-update", "routine:mail:1"),
        unanswered(901, r#","reason":"model_error","detail":"529 overloaded","toolsStarted":false"#),
        unanswered(902, r#","reason":"model_error","toolsStarted":true"#),
        unanswered(903, r#","reason":"aborted""#),
    ];
    left_by_electron(profile.path(), "mail", SESSIONS[2], "routine:mail:", &changes.concat());
    let service = Setup::new(&Script::new(Vec::new())).open(profile.path());
    let look = async |request: &str| match service.filed_routine_request(BOT, request).await.unwrap() {
        BotRoutineFiled::Request(filed) => filed,
        other => panic!("{request}: {other:?}"),
    };
    assert!(look("routine:mail:1").await.no_update);
    let failed = |detail: Option<&str>| BotRoutineSubmissionOutcome::Failed {
        error: "model_error".to_owned(),
        reason: Some("model_error".to_owned()),
        detail: detail.map(str::to_owned),
    };
    assert_eq!(look("routine:mail:901").await.outcome, failed(Some("529 overloaded")));
    assert_eq!(look("routine:mail:902").await.outcome, failed(None));
    assert_eq!(look("routine:mail:903").await.outcome, BotRoutineSubmissionOutcome::Interrupted { settled: true });
    assert!(service.can_retry_routine_request(BOT, "routine:mail:901").await);
    assert!(!service.can_retry_routine_request(BOT, "routine:mail:902").await);
    service.shutdown().await.unwrap();
}

/// `botTurnClaims` in `main/services/scheduled-bot-routines.ts:630`, for an answer that was found again.
#[tokio::test]
async fn an_answer_that_says_a_failed_step_worked_is_marked() {
    let profile = tempfile::tempdir().unwrap();
    let claims = |worked: bool| {
        format!(
            r#"UPDATE entries SET record = replace(record, 'hi there', 'All tests passed.') WHERE id = 11;
               INSERT INTO entries VALUES(9,1,NULL,4,'{{"model":[{{"role":"toolResult","toolCallId":"call-0","toolName":"run_command","content":[{{"type":"text","text":"exit 1"}}],"isError":{},"timestamp":1}}],"kind":"pi.tool-result","id":9,"conversationId":1}}');"#,
            !worked
        )
    };
    left_by_electron(profile.path(), "mail", SESSIONS[2], "routine:mail:", &claims(false));
    left_by_electron(profile.path(), "news", SESSIONS[2], "routine:news:", &claims(true));
    let service = Setup::new(&Script::new(Vec::new())).open(profile.path());
    let look = async |request: &str| match service.filed_routine_request(BOT, request).await.unwrap() {
        BotRoutineFiled::Request(filed) => filed.claims.map(|claims| claims.tool_names),
        other => panic!("{request}: {other:?}"),
    };
    assert_eq!(look("routine:mail:1").await, Some(vec!["run_command".to_owned()]));
    assert_eq!(look("routine:news:1").await, None);
    service.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_routine_file_that_cannot_be_read_is_an_error_and_is_reported() {
    let profile = tempfile::tempdir().unwrap();
    left_by_electron(profile.path(), "mail", SESSIONS[2], "routine:mail:", "");
    let broken = routine_file(profile.path(), "news");
    let newer = left_by_electron(
        profile.path(),
        "next",
        SESSIONS[2],
        "routine:next:",
        "UPDATE durable_schema SET version = 99;",
    );
    std::fs::create_dir_all(broken.parent().unwrap()).unwrap();
    let reports: Arc<Mutex<Vec<String>>> = Arc::default();
    let told = Arc::clone(&reports);
    let service = Setup::new(&Script::new(Vec::new()))
        .hooks(|hooks| hooks.on_report = Some(Arc::new(move |_, report| told.lock().unwrap().push(report.to_owned()))))
        .open(profile.path());
    let look = async |request: &str| service.filed_routine_request(BOT, request).await.unwrap();
    assert_eq!(look("routine:next:9").await, BotRoutineFiled::Unreadable, "a newer Aiden's file");
    std::fs::remove_dir_all(newer.parent().unwrap()).unwrap();
    assert_eq!(look("routine:next:9").await, BotRoutineFiled::Nowhere);
    std::fs::write(&broken, "not a database, and long enough to be read as one of them").unwrap();
    assert!(!service.can_retry_routine_request(BOT, "routine:news:event-9").await);
    assert_eq!(look("no-routine-is-named").await, BotRoutineFiled::Unreadable);
    assert_eq!(look("routine:news:event-9").await, BotRoutineFiled::Unreadable);
    // It was put aside as a Bot's own damaged conversation is, so the routine goes on from now on.
    assert_eq!(look("routine:news:event-9").await, BotRoutineFiled::Nowhere);
    let kept = std::fs::read_dir(broken.parent().unwrap()).unwrap();
    let kept: Vec<_> = kept.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    assert!(kept.iter().any(|name| name.starts_with("session.sqlite.corrupt-")), "{kept:?}");
    // The Bot's other routines go on: their requests were never sent in that file.
    assert_eq!(look("routine:mail:9").await, BotRoutineFiled::Nowhere);
    // What another file has is known all the same.
    assert_eq!(look("routine:mail:1").await, answered("hi there"));
    let reports = reports.lock().unwrap().clone();
    assert!(reports.iter().filter(|report| report.contains("could not be read")).count() >= 2, "{reports:?}");
    service.shutdown().await.unwrap();
}

async fn recover(routines: &Routines, task: &ScheduledTask, request: &str) -> ScheduledRun {
    let fire_time = request.rsplit(':').next().unwrap().parse().unwrap();
    let trigger = ScheduledRunTrigger::Automatic { fire_time, routine_timing: None };
    routines.run(task, Some(request), trigger).await
}

/// Through the executor and the ports both hosts use: the model is asked for neither the request the main
/// conversation has nor one a routine's file has, and it is asked for one nobody has.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_in_either_place_never_reaches_the_model_again() {
    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(vec![say("Sent from the main conversation."), say("New.")]);
    let service = Setup::new(&models).open(profile.path());
    let routines = Routines::new(&service, BotRoutineSessionHooks::default());
    let task = routines.task("Mail", "Check the mail.");
    let request = |at: u32| format!("routine:{}:{at}", task.id);
    left_by_electron(profile.path(), &task.id, SESSIONS[2], &format!("routine:{}:", task.id), "");
    service.send(BOT, input("Check the mail.", &request(7))).await.unwrap();

    assert_eq!(recover(&routines, &task, &request(7)).await.output, "Sent from the main conversation.");
    assert_eq!(recover(&routines, &task, &request(1)).await.output, "hi there");
    let cut_off = recover(&routines, &task, &request(2)).await;
    assert_eq!((cut_off.result.as_str(), cut_off.failure.unwrap().code.as_str()), ("error", "retry_effect_unknown"));
    assert_eq!(models.calls(), 1);

    assert_eq!(recover(&routines, &task, &request(8)).await.output, "New.");
    assert_eq!(models.calls(), 2);
    service.shutdown().await.unwrap();
}

/// A Bot of v0.75.0 may have nothing but its routines' folders.
#[tokio::test]
async fn deleting_a_bot_removes_its_routines_folders() {
    for own_session in [true, false] {
        let profile = tempfile::tempdir().unwrap();
        let service = Setup::new(&Script::new(vec![say("Hello.")])).open(profile.path());
        if own_session {
            service.send(BOT, input("Hi.", "desktop-1")).await.unwrap();
        }
        left_by_electron(profile.path(), "mail", SESSIONS[2], "routine:mail:", "");
        std::fs::create_dir_all(routine_file(profile.path(), "never-ran").parent().unwrap()).unwrap();
        service.delete_bot(BOT).await.unwrap();
        assert!(!profile.path().join("bots").join(bot_directory_name(BOT).unwrap()).exists());
        service.shutdown().await.unwrap();
    }
}
