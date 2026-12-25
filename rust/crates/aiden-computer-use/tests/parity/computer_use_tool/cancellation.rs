//! rust-only: what a stopped or finished call leaves behind in the controller.

use super::*;

/// `controller.ts` `execute`: its one `catch` poisons after any aborted action, `wait` included.
#[tokio::test]
async fn a_cancelled_wait_stops_the_controller_and_its_unused_approvals() {
    let h = harness(true, 0);
    capture(&h.controller, "som").await;
    let click = json!({ "action": "click", "element": 0 });
    let approval = h.controller.approval_for(&click, None).await.unwrap().expect("a click needs approval");
    h.controller.authorize("later-click", &click, &approval).unwrap();

    let cancel = CancellationToken::new();
    let wait = json!({ "action": "wait", "seconds": 5 });
    let (result, ()) = tokio::join!(h.controller.execute("wait", &wait, Some(cancel.clone())), async {
        tokio::task::yield_now().await;
        cancel.cancel();
    });
    assert!(result.unwrap_err().to_string().to_ascii_lowercase().contains("cancel"));
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Poisoned);

    let refused = h.controller.execute("later-click", &click, None).await.unwrap_err();
    assert!(refused.to_string().contains("stopped after an earlier failure"), "{refused}");
    assert!(h.session.calls_named("click").is_empty(), "the unused approval never reaches the driver");
    h.controller.close().await;
}

/// `signalFor` is `AbortSignal.any`, which leaves nothing running once the call is over.
#[tokio::test]
async fn finished_calls_leave_no_task_waiting_on_their_stop_signal() {
    let h = harness(true, 0);
    capture(&h.controller, "som").await;
    let settle = || async {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        tokio::runtime::Handle::current().metrics().num_alive_tasks()
    };
    let before = settle().await;
    let mut callers = Vec::new();
    for turn in 0..5 {
        // As the chat tool does: a new signal per call, which nothing ever cancels afterwards.
        let caller = CancellationToken::new();
        let id = format!("click-{turn}");
        let shot = json!({ "action": "capture", "mode": "som", "app": "Safari" });
        h.controller.execute("shot", &shot, Some(caller.clone())).await.unwrap();
        let click = json!({ "action": "click", "element": 0 });
        let approval = h.controller.approval_for(&click, Some(caller.clone())).await.unwrap().expect("approval");
        h.controller.authorize(&id, &click, &approval).unwrap();
        h.controller.execute(&id, &click, Some(caller.clone())).await.unwrap();
        let focus = json!({ "action": "focus_app", "app": "Safari" });
        h.controller.approval_for(&focus, Some(caller.clone())).await.unwrap();
        callers.push(caller);
    }
    assert_eq!(settle().await, before);
    h.controller.close().await;
}

/// Closing Computer Use ends a call that carries its own stop signal.
#[tokio::test]
async fn closing_ends_a_wait_that_has_its_own_stop_signal() {
    let h = harness(false, 0);
    let wait = json!({ "action": "wait", "seconds": 5 });
    let both = async {
        tokio::join!(h.controller.execute("wait", &wait, Some(CancellationToken::new())), async {
            tokio::task::yield_now().await;
            h.controller.close().await;
        })
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(4), both).await.expect("the close ended the wait");
    assert!(result.unwrap_err().to_string().to_ascii_lowercase().contains("cancel"));
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Closed);
}
