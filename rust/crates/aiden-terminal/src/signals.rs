//! Gives programs the usual reaction to signals, whatever Aiden was started with.
//!
//! A signal that is ignored stays ignored in every program a process starts, and a shell passes
//! that on to its own commands. Started with `nohup`, or as a script's background job, Aiden
//! would open terminals in which Ctrl+C does nothing. A signal that is caught, even to do
//! nothing, goes back to its usual reaction in the programs started afterwards.

use std::process::{Command, Stdio};
use std::sync::Once;

use tokio::signal::unix::{SignalKind, signal};

/// Those a terminal, or whoever ends a program, sends.
const SIGNALS: [fn() -> SignalKind; 7] = [
    SignalKind::hangup,
    SignalKind::interrupt,
    SignalKind::quit,
    SignalKind::terminate,
    SignalKind::child,
    SignalKind::user_defined1,
    SignalKind::user_defined2,
];
/// `SIGTSTP`, `SIGTTIN` and `SIGTTOU`, which stop a job.
const JOB_CONTROL: [i32; 3] = [
    rustix::process::Signal::TSTP.as_raw(),
    rustix::process::Signal::TTIN.as_raw(),
    rustix::process::Signal::TTOU.as_raw(),
];

/// Catches `kinds` from now on, to do nothing.
fn catch(kinds: impl IntoIterator<Item = SignalKind>) -> std::io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_io().build()?;
    let _context = runtime.enter();
    kinds.into_iter().try_for_each(|kind| signal(kind).map(drop))
}

/// For a process about to become a shell.
pub fn restore_for_exec() -> std::io::Result<()> {
    catch(SIGNALS.map(|kind| kind()).into_iter().chain(JOB_CONTROL.map(SignalKind::from_raw)))
}

/// For the app, before it starts a shell of its own: programs started from now on react as usual to
/// what this app ignores. The app goes on ignoring it.
pub(crate) fn restore_for_children() {
    static RESTORED: Once = Once::new();
    RESTORED.call_once(|| {
        let ignored =
            [("HUP", SignalKind::hangup()), ("INT", SignalKind::interrupt()), ("TERM", SignalKind::terminate())]
                .into_iter()
                .filter(|(name, _)| is_ignored(name))
                .map(|(_, kind)| kind)
                // A shell ignores the two together. Asking about this one would leave crash reports.
                .flat_map(|kind| [Some(kind), (kind == SignalKind::interrupt()).then(SignalKind::quit)])
                .flatten();
        if let Err(error) = catch(ignored) {
            eprintln!("aiden: programs in terminals may ignore Ctrl+C: {error}");
        }
    });
}

/// Whether this process ignores the signal, which only a program it starts can tell safely: one
/// that sends it to itself and lives inherited that.
fn is_ignored(name: &str) -> bool {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", &format!("kill -s {name} $$")]).env_clear();
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let status = aiden_core::spawn_lock::spawn(&mut command).and_then(|mut child| child.wait());
    status.is_ok_and(|status| status.success())
}
