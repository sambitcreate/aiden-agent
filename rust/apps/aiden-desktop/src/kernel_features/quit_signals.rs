//! SIGTERM, SIGINT and SIGHUP quit Aiden the way the menu does (a logout, `kill`, or the terminal
//! that started it going away). Electron answers them the same way: Chromium turns each into an
//! ordinary quit, so main's `before-quit` saves the replies (main/index.ts:3048).
//!
//! A second signal ends Aiden at once, for a quit that hangs or that waits for an answer nobody is
//! there to give.

use std::time::Duration;

use tokio::signal::unix::{Signal, SignalKind, signal};

use crate::app::{AppEvent, UiEvent, UiSender};

/// Signals this close together are one request: a session that ends may send SIGTERM and SIGHUP at
/// once.
const ONE_REQUEST: Duration = Duration::from_secs(1);

/// Listens for as long as the process runs, which includes the whole quit. Returns once the signals
/// are heard.
pub fn watch(ui: UiSender) {
    let (listening, ready) = std::sync::mpsc::channel();
    let listener = std::thread::Builder::new().name("aiden-quit-signals".to_owned()).spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(runtime) => runtime,
            Err(error) => return eprintln!("aiden: a signal ends Aiden without saving first: {error}"),
        };
        runtime.block_on(async move {
            let mut signals =
                [SignalKind::terminate(), SignalKind::interrupt(), SignalKind::hangup()].map(|kind| signal(kind).ok());
            listening.send(()).ok();
            let ask = || ui.send(UiEvent::App(AppEvent::QuitRequested));
            quit_then_end(async || next(&mut signals).await, ask).await;
        });
        eprintln!("aiden: told to end again; ending without finishing the quit");
        aiden_tools::running_groups::kill_running_groups();
        std::process::exit(130);
    });
    match listener {
        // An error only says that the listener could not start, which it reported.
        Ok(_) => drop(ready.recv()),
        Err(error) => eprintln!("aiden: a signal ends Aiden without saving first: {error}"),
    }
}

/// Asks for the quit at the first signal, and returns at the next one that is a request of its own.
async fn quit_then_end(mut heard: impl AsyncFnMut(), ask: impl FnOnce()) {
    heard().await;
    ask();
    let same_request = async {
        loop {
            heard().await;
        }
    };
    // Never `Ok`: the loop does not end.
    drop(tokio::time::timeout(ONE_REQUEST, same_request).await);
    heard().await;
}

async fn next(signals: &mut [Option<Signal>; 3]) {
    async fn heard(signal: &mut Option<Signal>) {
        match signal {
            Some(signal) => drop(signal.recv().await),
            None => std::future::pending().await,
        }
    }
    let [terminate, interrupt, hangup] = signals;
    tokio::select! {
        () = heard(terminate) => {}
        () = heard(interrupt) => {}
        () = heard(hangup) => {}
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn signals_sent_together_ask_once_and_a_later_one_ends_the_app() {
        let (signal, mut signals) = tokio::sync::mpsc::unbounded_channel();
        let asked = Cell::new(0);
        let heard = async || signals.recv().await.expect("the test still sends");
        let mut quit = std::pin::pin!(quit_then_end(heard, || asked.set(asked.get() + 1)));

        signal.send(()).unwrap();
        signal.send(()).unwrap();
        let ended = tokio::time::timeout(ONE_REQUEST * 2, &mut quit).await;
        assert!(ended.is_err(), "a session that ends may send more than one");
        assert_eq!(asked.get(), 1);

        signal.send(()).unwrap();
        quit.await;
        assert_eq!(asked.get(), 1);
    }
}
