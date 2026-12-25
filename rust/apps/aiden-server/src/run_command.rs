//! Port of `packages/cli/src/run-command.ts`: `aiden run`, one task from standard input, one turn in
//! the current folder with Full access, and an exit code a script can trust. The turn itself is
//! [`crate::one_shot`]; this owns the flags, the output and how the process ends.

use std::io::{IsTerminal as _, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::exit;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use aiden_core::EnvSnapshot;
use aiden_json::{Object, Value};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::daemon_turns::TurnEvent;
use crate::one_shot::{OneShotOutcome, OneShotRequest, OneShotResult, TemporaryState, run_one_shot};

/// Usage text, and the error for flags that do not fit it.
pub const RUN_USAGE: &str = "Usage: aiden run --provider <id> --model <id> [--thinking <level>] [--json] [--command-timeout <seconds>] [--state-dir <folder>] < task.md";

const RUN_HELP: &str = "
Does one task in the current folder, then exits. The task is read from standard input.
The agent has Full access: it edits files and runs commands without asking.
Memory is off, no usage or crash data is sent, and the chat isn't saved to your Aiden profile.

  --provider, --model    Which model to use; see `aiden provider list`
  --thinking             A thinking level the model supports (default: your profile's)
  --json                 Print the session as JSON lines, ending with an \"aiden_result\" line
  --command-timeout      Stop a shell command after this many seconds (default 120, at most 21600)
  --state-dir            Keep the run's files, such as its session journal, in this new or empty folder

Exit codes: 0 finished, 1 failed, 129, 130 or 143 stopped by SIGHUP, SIGINT or SIGTERM.
";

const DEFAULT_COMMAND_TIMEOUT_SECONDS: u64 = 120;
/// A turn ends after six hours, so a longer command limit could never be reached.
const MAX_COMMAND_TIMEOUT_SECONDS: u64 = 6 * 60 * 60;
/// How long the first signal may take to stop everything before the process exits anyway.
const STOP_GRACE: Duration = Duration::from_secs(10);
const MISSING_TASK: &str = "aiden run reads its task from standard input: aiden run … < task.md";

/// The flags of `aiden run`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunFlags {
    /// `--provider`.
    pub provider: String,
    /// `--model`.
    pub model: String,
    /// `--thinking`.
    pub thinking: Option<String>,
    /// `--json`.
    pub json: bool,
    /// `--command-timeout`.
    pub command_timeout: Duration,
    /// `--state-dir`.
    pub state_dir: Option<PathBuf>,
}

/// Reads the flags: `--flag value` or `--flag=value`, each at most once.
pub fn parse_run_flags(args: &[String]) -> Result<RunFlags, String> {
    let usage = || RUN_USAGE.to_owned();
    let (mut provider, mut model, mut thinking, mut limit, mut state_dir) = (None, None, None, None, None);
    let mut json = false;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--json" && !json {
            json = true;
            continue;
        }
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (arg.as_str(), None),
        };
        let slot = match name {
            "--provider" => &mut provider,
            "--model" => &mut model,
            "--thinking" => &mut thinking,
            "--command-timeout" => &mut limit,
            "--state-dir" => &mut state_dir,
            _ => return Err(usage()),
        };
        let value = inline.or_else(|| rest.next().cloned()).filter(|value| !value.trim().is_empty());
        if value.is_none() || slot.is_some() {
            return Err(usage());
        }
        *slot = value;
    }
    let seconds = match &limit {
        None => DEFAULT_COMMAND_TIMEOUT_SECONDS,
        Some(text) if text.bytes().all(|b| b.is_ascii_digit()) => text.parse().unwrap_or(0),
        Some(_) => 0,
    };
    let (Some(provider), Some(model)) = (provider, model) else { return Err(usage()) };
    if !(1..=MAX_COMMAND_TIMEOUT_SECONDS).contains(&seconds) {
        return Err(format!("--command-timeout takes whole seconds from 1 to {MAX_COMMAND_TIMEOUT_SECONDS}."));
    }
    Ok(RunFlags {
        provider,
        model,
        thinking,
        json,
        command_timeout: Duration::from_secs(seconds),
        state_dir: state_dir.map(PathBuf::from),
    })
}

fn note(line: &str) {
    // Nobody may be reading: the exit code still tells.
    writeln!(std::io::stderr(), "aiden: {line}").ok();
}

/// How the process ends: the first stop is orderly, the second is not.
struct Ending {
    /// The exit code of the first stop; 0 before it.
    code: AtomicI32,
    cancel: CancellationToken,
    temporary_state: TemporaryState,
}

impl Ending {
    fn code(&self) -> Option<i32> {
        Some(self.code.load(Ordering::SeqCst)).filter(|code| *code != 0)
    }

    /// Ends the process now. Everything a normal end would do is skipped, and still no command, hook
    /// or temporary state may be left behind. The commands go last: a run whose command has ended goes
    /// on, and would write its state again.
    fn force(&self, code: i32) -> ! {
        self.temporary_state.remove().ok();
        aiden_tools::running_groups::kill_running_groups();
        exit(code)
    }

    /// The first call stops the run in order, within [`STOP_GRACE`]. Returns whether it was the first.
    fn stop(self: &Arc<Self>, code: i32) -> bool {
        if self.code.compare_exchange(0, code, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return false;
        }
        self.cancel.cancel();
        let ending = Arc::clone(self);
        std::thread::spawn(move || {
            // Nothing is ever sent: this only waits, off the runtime that is being stopped.
            let (_kept, never) = mpsc::channel::<()>();
            never.recv_timeout(STOP_GRACE).ok();
            ending.force(code);
        });
        true
    }

    fn listen(self: &Arc<Self>) -> Result<(), String> {
        for (kind, code) in
            [(SignalKind::hangup(), 129), (SignalKind::interrupt(), 130), (SignalKind::terminate(), 143)]
        {
            let mut signals = signal(kind).map_err(|e| format!("Could not listen for signals: {e}"))?;
            let ending = Arc::clone(self);
            tokio::spawn(async move {
                while signals.recv().await.is_some() {
                    if !ending.stop(code) {
                        ending.force(ending.code().unwrap_or(code));
                    }
                }
            });
        }
        Ok(())
    }
}

/// All of standard input. `None` when a stop ended the wait.
async fn read_task(cancel: &CancellationToken) -> Result<Option<String>, String> {
    if std::io::stdin().is_terminal() {
        return Err(MISSING_TASK.to_owned());
    }
    let (sender, received) = oneshot::channel();
    // Its own thread: a read nobody answers must not hold the runtime's shutdown.
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = std::io::stdin().read_to_end(&mut bytes);
        sender.send(read.map(|_| bytes)).ok();
    });
    let bytes = tokio::select! {
        () = cancel.cancelled() => return Ok(None),
        read = received => read.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?,
    };
    let task = String::from_utf8_lossy(&bytes).into_owned();
    if task.trim().is_empty() { Err(MISSING_TASK.to_owned()) } else { Ok(Some(task)) }
}

/// One write, and who waits for it to be taken.
type Write = (String, Option<oneshot::Sender<bool>>);

/// Writes all of `text` to standard output, however slowly it is read. The pipe may not wait for its
/// reader by itself: whoever started the run can have made it non-blocking.
fn write_out(mut text: &[u8]) -> rustix::io::Result<()> {
    let stdout = std::io::stdout();
    while !text.is_empty() {
        match rustix::io::write(&stdout, text) {
            Ok(written) => text = &text[written..],
            Err(Errno::INTR) => {}
            Err(Errno::AGAIN) => {
                rustix::io::retry_on_intr(|| poll(&mut [PollFd::new(&stdout, PollFlags::OUT)], None))?;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Standard output on a thread of its own, so a slow reader never holds up the turn or a signal.
struct Output(mpsc::Sender<Write>);

impl Output {
    /// `closed` runs once, when the reader is gone or the output cannot be written.
    fn start(closed: impl FnOnce() + Send + 'static) -> Self {
        let (sender, writes) = mpsc::channel::<Write>();
        std::thread::spawn(move || {
            let mut closed = Some(closed);
            for (text, taken) in writes {
                if closed.is_some()
                    && let Err(error) = write_out(text.as_bytes())
                    && let Some(closed) = closed.take()
                {
                    // A reader that left needs no message.
                    if error != Errno::PIPE {
                        note(&format!("The output could not be written: {error}"));
                    }
                    closed();
                }
                if let Some(taken) = taken {
                    taken.send(closed.is_some()).ok();
                }
            }
        });
        Self(sender)
    }

    fn line(&self, value: &Value) {
        self.0.send((json_line(value), None)).ok();
    }

    /// Writes `text` and waits until the reader took it. `false` when nobody did.
    async fn taken(&self, text: String) -> bool {
        let (sender, taken) = oneshot::channel();
        self.0.send((text, Some(sender))).ok();
        taken.await.unwrap_or(false)
    }
}

fn json_line(value: &Value) -> String {
    format!("{}\n", aiden_json::to_string(value))
}

/// The last `--json` record.
fn result_record(status: &str, exit_code: i32, result: Option<&OneShotResult>) -> Value {
    let mut record = Object::new();
    record.insert("type", Value::from("aiden_result"));
    record.insert("status", Value::from(status));
    record.insert("exitCode", Value::from(exit_code));
    record.insert("text", Value::from(result.map_or("", |result| result.text.as_str())));
    if let Some(result) = result {
        if let (OneShotOutcome::Failed(error), "failed") = (&result.outcome, status) {
            record.insert("error", Value::from(error.as_str()));
        }
        record.insert("usage", result.usage.to_value());
    }
    Value::Object(record)
}

/// `aiden run`. Returns the exit code; `Err` is a refusal before the run began.
pub async fn run_command(agent_dir: &Path, cwd: &Path, args: &[String], env: &EnvSnapshot) -> Result<i32, String> {
    if let [flag] = args
        && matches!(flag.as_str(), "--help" | "-h")
    {
        write!(std::io::stdout(), "{RUN_USAGE}\n{RUN_HELP}").ok();
        return Ok(0);
    }
    let flags = parse_run_flags(args)?;
    let ending = Arc::new(Ending {
        code: AtomicI32::new(0),
        cancel: CancellationToken::new(),
        temporary_state: TemporaryState::default(),
    });
    ending.listen()?;
    let ending_closed = Arc::clone(&ending);
    let output = Arc::new(Output::start(move || {
        ending_closed.stop(1);
    }));

    let result = match read_task(&ending.cancel).await? {
        None => None,
        Some(task) => {
            let events = Arc::clone(&output);
            let request = OneShotRequest {
                agent_dir: agent_dir.to_path_buf(),
                cwd: cwd.to_path_buf(),
                task,
                provider_id: flags.provider,
                model: flags.model,
                thinking: flags.thinking,
                command_timeout: flags.command_timeout,
                state_dir: flags.state_dir,
                env: env.clone(),
                cancel: ending.cancel.clone(),
                temporary_state: ending.temporary_state.clone(),
                on_event: flags
                    .json
                    .then(|| Arc::new(move |event: &TurnEvent| events.line(&event.to_value())) as Arc<_>),
                on_notice: Arc::new(note),
            };
            Some(run_one_shot(request).await)
        }
    };
    if let Some(OneShotResult { outcome: OneShotOutcome::Failed(error), .. }) = &result
        && ending.code().is_none()
    {
        note(error);
    }
    // A signal that lands once the turn is over still ends the run as that signal. One that lands
    // while a slow reader takes the result is reported after it, so the last line matches the exit.
    let code = loop {
        let reported = ending.code();
        let status = match (reported, result.as_ref().map(|result| &result.outcome)) {
            (None, Some(OneShotOutcome::Completed)) => "completed",
            (None, Some(OneShotOutcome::Failed(_))) => "failed",
            _ => "cancelled",
        };
        let code = reported.unwrap_or(if status == "completed" { 0 } else { 1 });
        let text = match &result {
            _ if flags.json => json_line(&result_record(status, code, result.as_ref())),
            Some(result) if status == "completed" => format!("{}\n", result.text),
            _ => String::new(),
        };
        // The result only counts once it was taken: a reader that left early makes the run a failure.
        if !output.taken(text).await {
            break if code == 0 { 1 } else { code };
        }
        if ending.code() == reported {
            break code;
        }
    };
    aiden_tools::running_groups::kill_running_groups();
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<RunFlags, String> {
        parse_run_flags(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn flags_take_a_value_after_a_space_or_an_equals_sign() {
        let spaced =
            parse(&["--provider", "p", "--model", "m", "--json", "--command-timeout", "21600", "--state-dir", "s"]);
        let joined = parse(&["--state-dir=s", "--command-timeout=21600", "--json", "--model=m", "--provider=p"]);
        assert_eq!(spaced, joined);
        let flags = spaced.unwrap();
        assert_eq!((flags.json, flags.command_timeout), (true, Duration::from_secs(21_600)));
        assert_eq!(flags.state_dir, Some(PathBuf::from("s")));
        let defaults = parse(&["--provider", "p", "--model", "a=b"]).unwrap();
        assert_eq!((defaults.model.as_str(), defaults.command_timeout), ("a=b", Duration::from_secs(120)));
        assert_eq!((defaults.json, defaults.thinking, defaults.state_dir), (false, None, None));
    }

    #[test]
    fn flags_that_do_not_fit_are_refused() {
        let base = ["--provider", "p", "--model", "m"];
        for extra in [
            &["--json", "--json"][..],
            &["--thinking"],
            &["--thinking", " "],
            &["--model", "n"],
            &["--json=1"],
            &["-h"],
        ] {
            assert_eq!(parse(&[&base[..], extra].concat()).unwrap_err(), RUN_USAGE, "{extra:?}");
        }
        for limit in ["0", "21601", "1.5", "-1", "+1", "99999999999999999999999"] {
            let refused = parse(&[&base[..], &["--command-timeout", limit]].concat()).unwrap_err();
            assert_eq!(refused, "--command-timeout takes whole seconds from 1 to 21600.", "{limit}");
        }
    }
}
