//! port-of: main/services/provider-registry.test.ts

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use aiden_providers::registry::{CatalogHydration, HydrationOutcome};

#[derive(Clone, Copy)]
enum Outcome {
    ProviderError,
    Throw,
    Ok,
}

/// ts: a failed offline catalog hydration is retried by the next caller while concurrent callers share one attempt
#[test]
fn a_failed_offline_catalog_hydration_is_retried_by_the_next_caller_while_concurrent_callers_share_one_attempt() {
    // Provider failures are reported in an outcome's `errors`; an unexpected fault is an `Err`.
    // Neither may be remembered as a completed hydration.
    let outcomes = [Outcome::ProviderError, Outcome::Throw, Outcome::Ok];
    let calls = Arc::new(Mutex::new(0usize));
    let (started_tx, started): (Sender<()>, Receiver<()>) = channel();
    let (release, release_rx): (Sender<()>, Receiver<()>) = channel();
    let release_rx = Mutex::new(release_rx);
    let counter = calls.clone();
    let registry = Arc::new(CatalogHydration::new(Box::new(move || {
        let outcome = {
            let mut calls = counter.lock().unwrap();
            *calls += 1;
            outcomes[*calls - 1]
        };
        started_tx.send(()).unwrap();
        release_rx.lock().unwrap().recv().unwrap();
        match outcome {
            Outcome::Throw => Err("transient catalog read failure".into()),
            Outcome::ProviderError => Ok(HydrationOutcome {
                aborted: false,
                errors: vec![("openrouter".into(), "offline cache unreadable".into())],
            }),
            Outcome::Ok => Ok(HydrationOutcome::default()),
        }
    })));
    let ensure = || {
        let registry = registry.clone();
        std::thread::spawn(move || registry.ensure())
    };

    let first = ensure();
    started.recv().unwrap();
    let second = ensure();
    while registry.waiting() < 1 {
        std::thread::yield_now();
    }
    assert_eq!(*calls.lock().unwrap(), 1, "concurrent callers join the in-flight hydration");
    release.send(()).unwrap();
    first.join().unwrap();
    second.join().unwrap();

    let after_provider_error = ensure();
    started.recv().unwrap();
    assert_eq!(*calls.lock().unwrap(), 2, "a provider error reported in the result is retried");
    release.send(()).unwrap();
    after_provider_error.join().unwrap();

    let after_throw = ensure();
    started.recv().unwrap();
    assert_eq!(*calls.lock().unwrap(), 3, "a rejected hydration is retried");
    release.send(()).unwrap();
    after_throw.join().unwrap();

    registry.ensure();
    assert_eq!(*calls.lock().unwrap(), 3, "a successful hydration is not repeated");
    assert!(registry.is_hydrated());
}
