//! How the routine host ends when Aiden quits.

use std::sync::mpsc;

use aiden_bots::scheduled_routines::BotRoutineSchedule;

use super::*;

/// Never reached in a passing test.
const LONG: Duration = Duration::from_secs(20);

/// rust-only: a quit while a routine waits for its model ends the run and records it, instead of waiting for
/// the model until the Bots under it are gone (`stopAndSettle` in main/services/schedule-service-core.ts).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quit_ends_the_routine_that_runs_and_records_how_it_ended() {
    let fixture = fixture();
    let sessions = TestSession::new();
    sessions.silent.store(true, Ordering::SeqCst);
    let host = DesktopBotEventRoutinesHost::new(simple_deps(
        &fixture,
        Arc::clone(&sessions) as Arc<dyn DesktopRoutineSessionPort>,
        capability_store(&fixture.profile_dir),
        Arc::default(),
        Arc::default(),
    ))
    .expect("host");
    let routine = host.routines().create(BotRoutineCreateInput {
        bot_id: fixture.bot_id.clone(),
        name: "Night review".to_owned(),
        schedule: BotRoutineSchedule::Daily { time: "09:00".to_owned() },
        prompt: "Review the overnight updates.".to_owned(),
        timezone: Some("UTC".to_owned()),
        source_proposal_id: None,
        wake_up: None,
        enabled: Some(true),
    });
    let routine = routine.expect("create the routine").id;
    let due = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new());
    fixture.schedule_store.update_runtime(&routine, Some(Some(due)), None, None, None).expect("make it due");
    host.start();
    for _ in 0..2_000 {
        if !sessions.sent().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(sessions.sent().len(), 1, "the routine asked its model");
    assert!(fixture.schedule_store.runs(&routine).is_empty());

    let quitting = Arc::clone(&host);
    let quit = tokio::task::spawn_blocking(move || quitting.shutdown());
    tokio::time::timeout(LONG, quit).await.expect("the quit waited for the model").expect("the quit");
    let runs = fixture.schedule_store.runs(&routine);
    let ended: Vec<_> = runs.iter().map(|run| (run.result.as_str(), run.error.as_deref())).collect();
    assert_eq!(ended, [("blocked", Some("Routine was cancelled."))]);
    assert_eq!(sessions.sent().len(), 1, "nothing started after the quit");
}

/// rust-only: a routine step on a runtime that ends under it is an error its run can record, not a panic.
#[test]
fn a_step_whose_runtime_ends_says_so() {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let handle = runtime.handle().clone();
    let (started, begun) = mpsc::channel();
    let (done, ended) = mpsc::channel();
    std::thread::spawn(move || {
        let step = run_on_handle(&handle, async move {
            started.send(()).unwrap();
            for _ in 0..u64::MAX {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        });
        done.send(step).unwrap();
    });
    begun.recv_timeout(LONG).unwrap();
    runtime.shutdown_background();
    let step = ended.recv_timeout(LONG).expect("the step ended with its runtime");
    assert_eq!(step, Err("The Bot runtime ended before this was done.".to_owned()));
}
