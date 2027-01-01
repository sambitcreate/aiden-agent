//! What a chat does to the window itself (`aiden_window`'s port in `llm-client.ts`). The answer comes
//! at once; the window changes as the same event ends.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use aiden_core::{Clock as _, SystemClock};
use aiden_json::{Value, json};
use aiden_kernel::Slot;
use aiden_shell::window_controls::WindowAction;

use super::WindowStateSnapshot;
use crate::app::App;
use crate::app_proposals::{Window, WindowTask};

/// The files being written beside the window. Each channel closes when its file is done.
static WRITES: Slot<Mutex<Vec<Receiver<()>>>> = Slot::new_untracked_mut();

slot_feature!(
    /// The owner of the files being written.
    WritesApart,
    "writes-apart",
    [WRITES]
);

fn shown(state: WindowStateSnapshot) -> Value {
    json!({ "maximized": state.maximized, "fullScreen": state.full_screen })
}

impl App {
    /// The open window's state, or `None` while it is closed.
    pub(crate) fn window_now(&self) -> Option<WindowStateSnapshot> {
        let window = &self.navigation.main_window;
        let state = self.shell_cores.window;
        (!state.destroyed && !window.closed())
            .then(|| WindowStateSnapshot { minimized: window.minimized().unwrap_or(state.minimized), ..state })
    }

    /// Minimizes the window. A full-screen one stays.
    pub(crate) fn ask_minimize(&mut self) -> bool {
        let can = self.window_now().is_some_and(|state| !state.full_screen);
        if can {
            self.shell_cores.window_asks.push(WindowAction::Minimize);
        }
        can
    }

    /// Maximizes the window; its state afterwards, or null when there is none to maximize.
    pub(crate) fn ask_maximize(&mut self) -> Value {
        let Some(state) = self.window_now().filter(|state| !state.full_screen) else { return Value::Null };
        if state.minimized {
            self.bring_window_back();
        }
        if !state.maximized {
            self.shell_cores.window_asks.push(WindowAction::ToggleMaximize);
        }
        shown(WindowStateSnapshot { maximized: true, ..state })
    }

    /// Takes the window out of the Dock, or back to its size; its state afterwards.
    pub(crate) fn ask_restore(&mut self) -> Value {
        let Some(mut state) = self.window_now() else { return Value::Null };
        if state.minimized {
            self.bring_window_back();
        } else if state.maximized && !state.full_screen {
            self.shell_cores.window_asks.push(WindowAction::ToggleMaximize);
            state.maximized = false;
        }
        shown(state)
    }

    fn bring_window_back(&mut self) {
        self.shell_cores.window.minimized = false;
        self.navigation.main_window.bring_forward();
    }

    /// Runs a chat's work on the window, then carries out what it asked of the window itself.
    pub(crate) fn run_window_task(&mut self, task: WindowTask, tx: &mut rune::Tx) {
        task.run(self);
        for action in std::mem::take(&mut self.shell_cores.window_asks) {
            self.run_window_control_action(action, tx);
        }
        for step in std::mem::take(&mut self.shell_cores.after_window_task) {
            step(self, tx);
        }
        if std::mem::take(&mut self.shell_cores.focus_composer_asked) {
            tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
        }
    }

    /// Runs `step` once the window task that asks for it is done.
    pub(crate) fn after_window_task(&mut self, step: impl FnOnce(&mut App, &mut rune::Tx) + 'static) {
        self.shell_cores.after_window_task.push(Box::new(step));
    }

    /// [`Self::run_apart`] for a file the person asked for: quitting waits until it is written.
    pub(crate) fn write_apart<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut App, Result<T, String>) + Send + 'static,
    ) -> Result<(), String> {
        let (under_way, written) = std::sync::mpsc::channel::<()>();
        if let Some(writes) = self.kernel.slots.peek(&WRITES) {
            let mut writes = writes.lock().unwrap_or_else(PoisonError::into_inner);
            writes.retain(|write| write.try_recv() == Err(TryRecvError::Empty));
            writes.push(written);
        }
        self.run_apart(
            move || {
                // Let go when the work is over, however it ends.
                let _under_way = under_way;
                work()
            },
            done,
        )
    }

    /// Before the process ends: waits for [`Self::write_apart`], for `within` at most.
    pub(crate) fn writes_on_their_way(&self, within: Duration) -> Option<impl FnOnce() + Send + 'static> {
        let writes =
            std::mem::take(&mut *self.kernel.slots.peek(&WRITES)?.lock().unwrap_or_else(PoisonError::into_inner));
        (!writes.is_empty()).then_some(move || {
            let clock = SystemClock::new();
            let until = clock.monotonic() + within;
            for write in writes {
                _ = write.recv_timeout(until.saturating_sub(clock.monotonic()));
            }
        })
    }

    /// Runs `work` on a thread of its own, then `done` on the window with its answer.
    ///
    /// # Errors
    /// The thread could not be started; `done` does not run.
    pub(crate) fn run_apart<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut App, Result<T, String>) + Send + 'static,
    ) -> Result<(), String> {
        let window = Window::new(self.services.ui.clone());
        std::thread::Builder::new()
            .name("aiden-window-work".into())
            .spawn(move || {
                let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
                    .unwrap_or_else(|_| Err("Aiden could not finish that. Try again.".to_owned()));
                window.post(move |app| done(app, answer));
            })
            .map(drop)
            .map_err(|_| "Aiden could not start that. Try again.".to_owned())
    }
}
