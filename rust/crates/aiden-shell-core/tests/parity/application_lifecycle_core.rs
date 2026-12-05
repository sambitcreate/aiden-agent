//! port-of: main/application-lifecycle-core.test.ts

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use aiden_core::Platform;
use aiden_shell_core::lifecycle::{
    LifecycleCheck, UpdateInstallIntent, settle_update_install_quit, should_quit_after_all_windows_close,
    should_release_auxiliary_windows, when_lifecycle_check_free,
};

/// ts: macOS retains its conventional last-window behavior
#[test]
fn macos_last_window() {
    assert!(!should_quit_after_all_windows_close(Platform::MacOs, false));
}

/// ts: Linux quits without background ownership and stays alive for Remote Access
#[test]
fn linux_quits_without_background() {
    assert!(should_quit_after_all_windows_close(Platform::Linux, false));
    assert!(!should_quit_after_all_windows_close(Platform::Linux, true));
}

/// ts: a hidden helper window never keeps a closing app alive on Linux and Windows
#[test]
fn helper_window_never_keeps_app_alive() {
    let (helper, app) = (true, false);
    assert!(should_release_auxiliary_windows(Platform::Linux, false, &[helper]));
    assert!(should_release_auxiliary_windows(Platform::Other, false, &[helper, helper]));
    assert!(!should_release_auxiliary_windows(Platform::Linux, false, &[helper, app]));
    assert!(!should_release_auxiliary_windows(Platform::MacOs, false, &[helper]));
    assert!(!should_release_auxiliary_windows(Platform::Linux, true, &[helper]));
    assert!(!should_release_auxiliary_windows(Platform::Linux, false, &[]));
}

fn failing_check() -> LifecycleCheck {
    LifecycleCheck::new(|error| panic!("no action should throw: {error}"))
}

/// ts: a forced close of the last window still quits the app
#[test]
fn forced_close_still_quits() {
    let check = failing_check();
    let quits: Rc<RefCell<Vec<&str>>> = Rc::default();
    // Electron's order on Linux: destroying the last window reaches before-quit, which ignores a
    // quit while a lifecycle check is in flight.
    let destroy_window = {
        let check = check.clone();
        let quits = quits.clone();
        move || {
            if !check.in_flight() {
                quits.borrow_mut().push("shutdown");
            }
            Ok(())
        }
    };
    assert!(check.try_begin());
    check.after_release(destroy_window);
    assert!(quits.borrow().is_empty(), "the window is not destroyed while the check is held");
    check.release();
    assert_eq!(*quits.borrow(), ["shutdown"]);
}

/// ts: only one lifecycle action holds the check, and queued work runs once
#[test]
fn one_action_holds_check() {
    let errors: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = errors.clone();
    let check = LifecycleCheck::new(move |error| sink.borrow_mut().push(error));
    let runs = Rc::new(Cell::new(0));
    assert!(check.try_begin());
    assert!(!check.try_begin());
    let r = runs.clone();
    check.after_release(move || {
        r.set(r.get() + 1);
        Ok(())
    });
    check.after_release(|| Err("window already gone".into()));
    let r = runs.clone();
    check.after_release(move || {
        r.set(r.get() + 1);
        Ok(())
    });
    check.release();
    check.release();
    assert_eq!(runs.get(), 2);
    assert_eq!(errors.borrow().len(), 1);
    assert!(!check.in_flight());
    assert!(check.try_begin());
}

/// ts: an accepted update install that never reaches the quit is withdrawn
#[test]
fn unreached_install_withdrawn() {
    let outcomes: [(&str, Result<bool, String>, u32); 3] = [
        ("the quit began", Ok(true), 0),
        ("another lifecycle action held the check", Ok(false), 1),
        ("the quit failed", Err("window gone".into()), 1),
    ];
    for (name, quit, expected) in outcomes {
        let withdrawn = Cell::new(0);
        let errors = RefCell::new(Vec::new());
        settle_update_install_quit(
            quit,
            || withdrawn.set(withdrawn.get() + 1),
            |error| errors.borrow_mut().push(error),
        );
        assert_eq!(withdrawn.get(), expected, "{name}");
        assert_eq!(errors.borrow().len(), usize::from(name == "the quit failed"), "{name}");
    }
}

type Ran = Rc<RefCell<Vec<&'static str>>>;

fn recorder() -> (Ran, impl Fn(&'static str) -> Box<dyn FnOnce()>) {
    let ran: Rc<RefCell<Vec<&'static str>>> = Rc::default();
    let sink = ran.clone();
    (ran, move |name| {
        let sink = sink.clone();
        Box::new(move || sink.borrow_mut().push(name))
    })
}

/// ts: deferred quit work waits for the action holding the check, whoever that is
#[test]
fn deferred_work_waits_for_holder() {
    let check = failing_check();
    let (ran, push) = recorder();
    assert!(check.try_begin());
    when_lifecycle_check_free(&check, push("install quit"));
    assert!(ran.borrow().is_empty(), "a quit already deciding owns the outcome until it releases");
    when_lifecycle_check_free(&check, push("second"));
    check.release();
    assert_eq!(*ran.borrow(), ["install quit", "second"]);
    when_lifecycle_check_free(&check, push("free"));
    assert_eq!(*ran.borrow(), ["install quit", "second", "free"], "a free check runs at once");
}

/// ts: work queued behind a check retaken during release runs after that release
#[test]
fn work_behind_retaken_check() {
    let check = failing_check();
    let ran: Rc<RefCell<Vec<&str>>> = Rc::default();
    assert!(check.try_begin());
    {
        let ran = ran.clone();
        let again = check.clone();
        when_lifecycle_check_free(&check, move || {
            ran.borrow_mut().push("takes the check");
            assert!(again.try_begin());
        });
    }
    {
        let ran = ran.clone();
        when_lifecycle_check_free(&check, move || ran.borrow_mut().push("waits for it"));
    }
    check.release();
    assert_eq!(*ran.borrow(), ["takes the check"]);
    check.release();
    assert_eq!(*ran.borrow(), ["takes the check", "waits for it"]);
}

fn install_intent() -> (Rc<Cell<bool>>, Rc<Cell<u32>>, UpdateInstallIntent) {
    let shutdown = Rc::new(Cell::new(false));
    let announced = Rc::new(Cell::new(0));
    let (s, a) = (shutdown.clone(), announced.clone());
    let intent = UpdateInstallIntent::new(move || s.get(), move || a.set(a.get() + 1));
    (shutdown, announced, intent)
}

/// ts: a renderer veto keeps the install for its retry, however many callers withdraw
#[test]
fn veto_keeps_install_for_retry() {
    let (_, announced, mut intent) = install_intent();
    intent.arm();
    intent.retry_scheduled();
    intent.withdraw();
    intent.withdraw();
    assert!(intent.armed());
    assert_eq!(announced.get(), 0);
    intent.retry_began();
    assert!(intent.take(), "the retried quit installs the update");
    assert!(!intent.armed());
}

/// ts: a retry the person then declines withdraws the install once
#[test]
fn declined_retry_withdraws_once() {
    let (_, announced, mut intent) = install_intent();
    intent.arm();
    intent.retry_scheduled();
    intent.retry_began();
    intent.withdraw();
    intent.withdraw();
    assert!(!intent.armed());
    assert_eq!(announced.get(), 1);
    assert!(!intent.take(), "a later ordinary quit installs nothing");
}

/// ts: a shutdown under way keeps the install, and failing it lets the withdrawal through
#[test]
fn shutdown_keeps_install() {
    let (shutdown, _, mut intent) = install_intent();
    intent.arm();
    shutdown.set(true);
    intent.withdraw();
    assert!(intent.armed());
    shutdown.set(false);
    intent.withdraw();
    assert!(!intent.armed());
}
