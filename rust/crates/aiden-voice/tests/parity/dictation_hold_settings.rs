//! port-of: main/services/dictation-hold-settings.test.ts

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use aiden_voice::hold_settings::{DictationHoldSettingsTransaction, HoldPortal};

fn poll_once<F: Future>(fut: &mut Pin<Box<F>>) -> Poll<F::Output> {
    let mut cx = Context::from_waker(Waker::noop());
    fut.as_mut().poll(&mut cx)
}

#[derive(Clone, Default)]
struct Gate {
    ready: Rc<Cell<bool>>,
    on_open: Rc<RefCell<Option<Box<dyn FnOnce()>>>>,
}

impl Gate {
    fn open(&self) {
        self.ready.set(true);
        if let Some(cb) = self.on_open.borrow_mut().take() {
            cb();
        }
    }

    async fn wait(&self) {
        struct Wait<'a>(&'a Gate);
        impl Future for Wait<'_> {
            type Output = ();
            fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<()> {
                if self.0.ready.get() { Poll::Ready(()) } else { Poll::Pending }
            }
        }
        Wait(self).await;
    }
}

struct FakePortal {
    active: Rc<Cell<bool>>,
    cancelled: Rc<Cell<bool>>,
    disables: Rc<Cell<usize>>,
    bind_gate: Option<Gate>,
    bind_respects_cancel: bool,
}

impl HoldPortal for FakePortal {
    fn active(&self) -> bool {
        self.active.get()
    }
    async fn bind(&self) -> Result<(), String> {
        if let Some(gate) = &self.bind_gate {
            gate.wait().await;
            if !self.bind_respects_cancel || !self.cancelled.get() {
                self.active.set(true);
            }
        } else {
            self.active.set(true);
        }
        Ok(())
    }
    async fn disable(&self) {
        self.disables.set(self.disables.get() + 1);
        self.cancelled.set(true);
        self.active.set(false);
    }
}

/// ts: a newer toggle choice prevents delayed portal approval from persisting hold
#[test]
fn newer_toggle_choice_prevents_delayed_portal_approval_from_persisting_hold() {
    let active = Rc::new(Cell::new(false));
    let cancelled = Rc::new(Cell::new(false));
    let saved = Rc::new(Cell::new(false));
    let gate = Gate::default();
    let tx = DictationHoldSettingsTransaction::new(FakePortal {
        active: Rc::clone(&active),
        cancelled: Rc::clone(&cancelled),
        disables: Rc::new(Cell::new(0)),
        bind_gate: Some(gate.clone()),
        bind_respects_cancel: true,
    });

    let s1 = Rc::clone(&saved);
    let mut hold = Box::pin(tx.apply(true, move |_| async move {
        s1.set(true);
        Ok(())
    }));
    assert!(matches!(poll_once(&mut hold), Poll::Pending));

    let s2 = Rc::clone(&saved);
    let mut toggle = Box::pin(tx.apply(false, move |_| async move {
        s2.set(false);
        Ok(())
    }));
    assert!(matches!(poll_once(&mut toggle), Poll::Ready(Ok(()))));

    gate.open();
    let Poll::Ready(Err(err)) = poll_once(&mut hold) else { panic!("expected rejection") };
    assert!(err.contains("changed during setup"));
    assert!(!saved.get());
    assert!(!active.get());
}

/// ts: a superseded bind that becomes active after toggle cleanup is disabled
#[test]
fn superseded_bind_that_becomes_active_after_toggle_cleanup_is_disabled() {
    let active = Rc::new(Cell::new(false));
    let disables = Rc::new(Cell::new(0));
    let gate = Gate::default();
    let tx = DictationHoldSettingsTransaction::new(FakePortal {
        active: Rc::clone(&active),
        cancelled: Rc::new(Cell::new(false)),
        disables: Rc::clone(&disables),
        bind_gate: Some(gate.clone()),
        bind_respects_cancel: false,
    });

    let mut hold = Box::pin(tx.apply(true, |_| async { Ok(()) }));
    assert!(matches!(poll_once(&mut hold), Poll::Pending));

    let mut toggle = Box::pin(tx.apply(false, |_| async { Ok(()) }));
    assert!(matches!(poll_once(&mut toggle), Poll::Ready(Ok(()))));

    gate.open();
    let Poll::Ready(Err(err)) = poll_once(&mut hold) else { panic!("expected rejection") };
    assert!(err.contains("changed during setup"));
    assert!(!active.get());
    assert_eq!(disables.get(), 2);
}

/// ts: failed persistence closes newly acquired portal authority
#[test]
fn failed_persistence_closes_newly_acquired_portal_authority() {
    let active = Rc::new(Cell::new(false));
    let tx = DictationHoldSettingsTransaction::new(FakePortal {
        active: Rc::clone(&active),
        cancelled: Rc::new(Cell::new(false)),
        disables: Rc::new(Cell::new(0)),
        bind_gate: None,
        bind_respects_cancel: false,
    });
    let mut fut = Box::pin(tx.apply(true, |_| async { Err::<(), _>("disk error".into()) }));
    let Poll::Ready(Err(err)) = poll_once(&mut fut) else { panic!("expected disk error") };
    assert!(err.contains("disk error"));
    assert!(!active.get());
}

/// ts: an older toggle save cannot close a newer hold session
#[test]
fn older_toggle_save_cannot_close_newer_hold_session() {
    let active = Rc::new(Cell::new(false));
    let gate = Gate::default();
    let tx = DictationHoldSettingsTransaction::new(FakePortal {
        active: Rc::clone(&active),
        cancelled: Rc::new(Cell::new(false)),
        disables: Rc::new(Cell::new(0)),
        bind_gate: None,
        bind_respects_cancel: false,
    });

    let g = gate.clone();
    let mut toggle = Box::pin(tx.apply(false, move |_| async move {
        g.wait().await;
        Ok(())
    }));
    assert!(matches!(poll_once(&mut toggle), Poll::Pending));

    let mut hold = Box::pin(tx.apply(true, |_| async { Ok(()) }));
    assert!(matches!(poll_once(&mut hold), Poll::Ready(Ok(()))));

    gate.open();
    assert!(matches!(poll_once(&mut toggle), Poll::Ready(Ok(()))));
    assert!(active.get());
}

/// ts: a stale request delayed inside persistence cannot overwrite the newer preference
#[test]
fn stale_request_delayed_inside_persistence_cannot_overwrite_newer_preference() {
    let active = Rc::new(Cell::new(true));
    let saved = Rc::new(Cell::new(true));
    let gate = Gate::default();
    let tx = DictationHoldSettingsTransaction::new(FakePortal {
        active: Rc::clone(&active),
        cancelled: Rc::new(Cell::new(false)),
        disables: Rc::new(Cell::new(0)),
        bind_gate: None,
        bind_respects_cancel: false,
    });

    let g = gate.clone();
    let s1 = Rc::clone(&saved);
    let mut old = Box::pin(tx.apply(false, move |is_current| async move {
        g.wait().await;
        if is_current() {
            s1.set(false);
        }
        Ok(())
    }));
    assert!(matches!(poll_once(&mut old), Poll::Pending));

    let s2 = Rc::clone(&saved);
    let mut newer = Box::pin(tx.apply(true, move |is_current| async move {
        if is_current() {
            s2.set(true);
        }
        Ok(())
    }));
    assert!(matches!(poll_once(&mut newer), Poll::Ready(Ok(()))));

    gate.open();
    assert!(matches!(poll_once(&mut old), Poll::Ready(Ok(()))));
    assert!(saved.get());
    assert!(active.get());
}
