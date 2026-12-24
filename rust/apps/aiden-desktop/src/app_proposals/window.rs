//! Work a tool or a card's commit runs on the window's own thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use crate::app::{App, AppEvent, UiEvent, UiSender};

const CLOSING: &str = "Aiden is closing. Try again after it restarts.";
const BUSY: &str = "Aiden is busy right now. Try again in a moment.";
/// How long a task may wait for the window to reach it.
const START_TIMEOUT: Duration = Duration::from_secs(30);

const WAITING: u8 = 0;
const STARTED: u8 = 1;
const ABANDONED: u8 = 2;

/// A closure on its way to the window (`AppEvent::WindowTask`).
pub struct WindowTask(Box<dyn FnOnce(&mut App) + Send>);

impl WindowTask {
    /// Wraps a one-shot callback to run on the window's UI thread (`AppEvent::WindowTask`).
    pub fn from_fn(f: impl FnOnce(&mut App) + Send + 'static) -> Self {
        Self(Box::new(f))
    }

    /// Runs it.
    pub fn run(self, s: &mut App) {
        (self.0)(s);
    }
}

impl std::fmt::Debug for WindowTask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WindowTask")
    }
}

/// A worker's way to the window. Never call it from the window's own thread: it waits.
#[derive(Clone)]
pub struct Window(UiSender);

impl Window {
    /// The window behind `ui`.
    pub fn new(ui: UiSender) -> Self {
        Self(ui)
    }

    /// Queues `task` without waiting for it.
    pub fn post(&self, task: impl FnOnce(&mut App) + Send + 'static) {
        self.0.send(UiEvent::App(AppEvent::WindowTask(WindowTask(Box::new(task)))));
    }

    /// Runs `task` on the window and waits for its answer. A task the window never reached is
    /// dropped, so it cannot run after its caller was told it failed.
    pub fn call<T: Send + 'static>(
        &self,
        task: impl FnOnce(&mut App) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        self.call_within(START_TIMEOUT, task)
    }

    fn call_within<T: Send + 'static>(
        &self,
        timeout: Duration,
        task: impl FnOnce(&mut App) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let state = Arc::new(AtomicU8::new(WAITING));
        let (reply, answer) = std::sync::mpsc::channel();
        let mine = Arc::clone(&state);
        let task = WindowTask(Box::new(move |s| {
            if mine.compare_exchange(WAITING, STARTED, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                drop(reply.send(task(s)));
            }
        }));
        if !self.0.try_send(UiEvent::App(AppEvent::WindowTask(task))) {
            return Err(CLOSING.to_owned());
        }
        match answer.recv_timeout(timeout) {
            Ok(answer) => answer,
            Err(RecvTimeoutError::Disconnected) => Err(CLOSING.to_owned()),
            Err(RecvTimeoutError::Timeout) => {
                if state.compare_exchange(WAITING, ABANDONED, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                    return Err(BUSY.to_owned());
                }
                // It started: its real outcome matters more than the wait.
                answer.recv().unwrap_or_else(|_| Err(CLOSING.to_owned()))
            }
        }
    }
}

impl std::fmt::Debug for Window {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Window")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_the_window_never_reached_is_dropped() {
        let (ui, events) = UiSender::channel(crate::app::WakeSlot::default());
        let window = Window::new(ui);
        let refused: Result<(), String> = window.call_within(Duration::from_millis(10), |_| Ok(()));
        assert_eq!(refused, Err(BUSY.to_owned()));
        drop(events);
        assert_eq!(window.call(|_| Ok(())), Err(CLOSING.to_owned()));
    }
}
