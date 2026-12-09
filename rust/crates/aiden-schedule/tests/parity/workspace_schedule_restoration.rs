//! port-of: main/services/workspace-schedule-restoration.test.ts

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aiden_schedule::with_workspace_schedule_restoration;

/// ts: workspace schedules resume when ${failure} fails before persistence
#[tokio::test]
async fn schedules_resume_when_enumeration_fails() {
    let blocked = Arc::new(Mutex::new(HashSet::new()));
    let resumed = Arc::new(AtomicUsize::new(0));
    let b1 = Arc::clone(&blocked);
    let b2 = Arc::clone(&blocked);
    let r1 = Arc::clone(&resumed);

    let err = with_workspace_schedule_restoration(
        true,
        move || {
            let b = Arc::clone(&b1);
            let r = Arc::clone(&r1);
            async move {
                b.lock().unwrap().remove("workspace-1");
                r.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        },
        |_| {},
        move |_| {
            let b = Arc::clone(&b2);
            async move {
                b.lock().unwrap().insert("workspace-1".to_owned());
                Err::<(), String>("schedule enumeration failed".to_owned())
            }
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains("schedule enumeration failed"));
    assert_eq!(resumed.load(Ordering::SeqCst), 1);
    assert!(!blocked.lock().unwrap().contains("workspace-1"));
}

/// rust-only: the second `${failure}` iteration (generation settlement) of the same template case
#[tokio::test]
async fn schedules_resume_when_generation_settlement_fails() {
    let blocked = Arc::new(Mutex::new(HashSet::new()));
    let resumed = Arc::new(AtomicUsize::new(0));
    let b1 = Arc::clone(&blocked);
    let b2 = Arc::clone(&blocked);
    let r1 = Arc::clone(&resumed);

    let err = with_workspace_schedule_restoration(
        true,
        move || {
            let b = Arc::clone(&b1);
            let r = Arc::clone(&r1);
            async move {
                b.lock().unwrap().remove("workspace-1");
                r.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        },
        |_| {},
        move |_| {
            let b = Arc::clone(&b2);
            async move {
                b.lock().unwrap().insert("workspace-1".to_owned());
                Err::<(), String>("generation settlement failed".to_owned())
            }
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains("generation settlement failed"));
    assert_eq!(resumed.load(Ordering::SeqCst), 1);
    assert!(!blocked.lock().unwrap().contains("workspace-1"));
}

/// ts: a destructive workspace mutation explicitly keeps scheduled work paused
#[tokio::test]
async fn destructive_workspace_mutation_keeps_paused() {
    let resumed = Arc::new(AtomicUsize::new(0));
    let r1 = Arc::clone(&resumed);
    let res = with_workspace_schedule_restoration(
        true,
        move || {
            let r = Arc::clone(&r1);
            async move {
                r.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        },
        |_| {},
        |ctrl| async move {
            ctrl.keep_paused();
            Ok::<&str, String>("removed")
        },
    )
    .await
    .unwrap();
    assert_eq!(res, "removed");
    assert_eq!(resumed.load(Ordering::SeqCst), 0);
}

/// ts: a restoration failure is reported without replacing the mutation error
#[tokio::test]
async fn restoration_failure_reported_without_replacing_mutation_error() {
    let resume_errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let re = Arc::clone(&resume_errors);
    let err = with_workspace_schedule_restoration(
        true,
        || async { Err("resume failed".to_owned()) },
        move |e| re.lock().unwrap().push(e),
        |_| async { Err::<(), String>("mutation failed".to_owned()) },
    )
    .await
    .unwrap_err();
    assert!(err.contains("mutation failed"));
    let errs = resume_errors.lock().unwrap();
    assert_eq!(errs.len(), 1);
    assert!(errs[0].contains("resume failed"));
}

/// ts: an enabled permission persisted from none retries failed schedule activation
#[tokio::test]
async fn enabled_permission_retries_failed_schedule_activation() {
    let persisted = Arc::new(Mutex::new("none".to_owned()));
    let resumed = Arc::new(AtomicUsize::new(0));
    let scheduled = Arc::new(AtomicBool::new(false));
    let r1 = Arc::clone(&resumed);
    let s1 = Arc::clone(&scheduled);
    let r2 = Arc::clone(&resumed);
    let s2 = Arc::clone(&scheduled);
    let p2 = Arc::clone(&persisted);

    let err = with_workspace_schedule_restoration(
        false,
        move || {
            let r = Arc::clone(&r1);
            let s = Arc::clone(&s1);
            async move {
                let n = r.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    return Err("schedule enumeration failed".to_owned());
                }
                s.store(true, Ordering::SeqCst);
                Ok(())
            }
        },
        |_| {},
        move |ctrl| {
            let r = Arc::clone(&r2);
            let s = Arc::clone(&s2);
            let p = Arc::clone(&p2);
            async move {
                *p.lock().unwrap() = "ask".to_owned();
                ctrl.ensure_resumed_on_exit();
                let n = r.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    return Err::<(), String>("schedule enumeration failed".to_owned());
                }
                s.store(true, Ordering::SeqCst);
                Ok(())
            }
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains("schedule enumeration failed"));
    assert_eq!(*persisted.lock().unwrap(), "ask");
    assert_eq!(resumed.load(Ordering::SeqCst), 2);
    assert!(scheduled.load(Ordering::SeqCst));
}
