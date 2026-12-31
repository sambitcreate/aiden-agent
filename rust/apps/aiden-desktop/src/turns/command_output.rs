//! Live output of running commands, from the shell tool to an open transcript panel
//! (`chat:command-output`, `main/services/llm-client.ts`).
//!
//! The turn says which `run_command` calls run ([`LiveCommandOutput::on_command_run`]), the shell
//! tool hands over what they print ([`LiveCommandOutput::observer`]), and
//! [`CommandOutputHub`] redacts, bounds and joins it. Nothing here is saved, and nothing goes to
//! Aiden Remote: the frames only reach this window's event queue.
//!
//! port-of: main/services/coding-tools.test.ts

use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use aiden_chat_orchestration::service::CommandRunEvent;
use aiden_core::{Clock, SystemClock};
use aiden_feature_transcript::command_output_panel::CommandOutputSubscription;
use aiden_generation_core::command_output_hub::{CommandOutputHub, CommandOutputStream, CommandOutputSubscriber};
use aiden_shared::command_output::is_valid_command_tool_call_id;
use aiden_tools::bounded_shell::ShellOutputStream;
use aiden_tools::coding::CommandOutputObserver;

use crate::app::{AppEvent, UiEvent, UiSender};

/// Ended turns remembered, so that a panel opened before the window hears of the end does not wait
/// for a command that can no longer start.
const MAX_ENDED_TURNS: usize = 64;

/// A running call as the timeline names it.
#[derive(Clone)]
struct Call {
    stream_id: String,
    tool_call_id: String,
}

#[derive(Default)]
struct State {
    /// (chat, the provider's call id) of every running command.
    calls: HashMap<(String, String), Call>,
    ended: VecDeque<String>,
}

/// The app's one [`CommandOutputHub`], with its clock, its timer and the way to the window.
pub struct LiveCommandOutput {
    hub: Arc<CommandOutputHub>,
    /// Real time, as the timer thread really sleeps.
    clock: Arc<SystemClock>,
    ui: UiSender,
    state: Mutex<State>,
    /// Wakes the frame timer, which starts with the first frame that waits.
    timer: OnceLock<Sender<u64>>,
    next_subscription: AtomicU64,
}

/// Ends one panel's subscription.
struct Unsubscribe {
    hub: Arc<CommandOutputHub>,
    call: Call,
    subscriber: String,
}

impl Drop for Unsubscribe {
    fn drop(&mut self) {
        self.hub.unsubscribe(&self.call.stream_id, &self.call.tool_call_id, &self.subscriber);
    }
}

impl LiveCommandOutput {
    pub fn new(ui: UiSender) -> Self {
        Self {
            hub: Arc::new(CommandOutputHub::default()),
            clock: Arc::new(SystemClock::new()),
            ui,
            state: Mutex::default(),
            timer: OnceLock::new(),
            next_subscription: AtomicU64::new(1),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A `run_command` call of a turn started or ended, or the turn did.
    pub fn on_command_run(&self, chat_id: &str, stream_id: &str, event: CommandRunEvent<'_>) {
        let mut state = self.state();
        match event {
            CommandRunEvent::Started { raw_tool_call_id, tool_call_id } => {
                let call = Call { stream_id: stream_id.to_owned(), tool_call_id: tool_call_id.to_owned() };
                state.calls.insert((chat_id.to_owned(), raw_tool_call_id.to_owned()), call);
                self.hub.begin(stream_id, tool_call_id);
            }
            CommandRunEvent::Finished { raw_tool_call_id, ran } => {
                if let Some(call) = state.calls.remove(&(chat_id.to_owned(), raw_tool_call_id.to_owned())) {
                    let end = if ran { CommandOutputHub::finish } else { CommandOutputHub::never_ran };
                    end(&self.hub, &call.stream_id, &call.tool_call_id);
                }
            }
            CommandRunEvent::TurnEnded => {
                state.calls.retain(|_, call| call.stream_id != stream_id);
                state.ended.push_back(stream_id.to_owned());
                while state.ended.len() > MAX_ENDED_TURNS {
                    state.ended.pop_front();
                }
                self.hub.release_stream(stream_id);
            }
        }
    }

    /// What `chat_id`'s shell tool reports its output to.
    pub fn observer(self: &Arc<Self>, chat_id: &str) -> CommandOutputObserver {
        let (live, chat_id) = (Arc::clone(self), chat_id.to_owned());
        Arc::new(move |raw_tool_call_id, stream, text| live.append(&chat_id, raw_tool_call_id, stream, text))
    }

    fn append(&self, chat_id: &str, raw_tool_call_id: &str, stream: ShellOutputStream, text: &str) {
        let call = self.state().calls.get(&(chat_id.to_owned(), raw_tool_call_id.to_owned())).cloned();
        let Some(call) = call else { return };
        let stream = match stream {
            ShellOutputStream::Stdout => CommandOutputStream::Stdout,
            ShellOutputStream::Stderr => CommandOutputStream::Stderr,
        };
        let now = elapsed_ms(&self.clock);
        if let Some(delay) = self.hub.append(&call.stream_id, &call.tool_call_id, stream, text, now) {
            let timer = self.timer.get_or_init(|| start_timer(Arc::clone(&self.hub), Arc::clone(&self.clock)));
            // Without its thread (it says so itself), frames wait for the command's next output.
            timer.send(now + delay).ok();
        }
    }

    /// Opens a panel on a command. `turn_shown` is whether the window still shows its turn as
    /// running, so that the command may yet start.
    pub fn subscribe(&self, stream_id: &str, tool_call_id: &str, turn_shown: bool) -> CommandOutputSubscription {
        if stream_id.is_empty() || !is_valid_command_tool_call_id(tool_call_id) {
            return CommandOutputSubscription::unavailable();
        }
        let id = self.next_subscription.fetch_add(1, Ordering::Relaxed);
        let ui = self.ui.clone();
        let subscriber = CommandOutputSubscriber {
            id: id.to_string(),
            send: Arc::new(move |frame| {
                ui.send(UiEvent::App(AppEvent::CommandOutput { subscription: id, frame }));
            }),
        };
        // With the state locked, a turn cannot end between the look at `ended` and the subscription.
        let state = self.state();
        let may_begin = turn_shown && !state.ended.iter().any(|ended| ended == stream_id);
        let snapshot = self.hub.subscribe(stream_id, tool_call_id, subscriber, may_begin);
        drop(state);
        let guard = Unsubscribe {
            hub: Arc::clone(&self.hub),
            call: Call { stream_id: stream_id.to_owned(), tool_call_id: tool_call_id.to_owned() },
            subscriber: id.to_string(),
        };
        CommandOutputSubscription { id, snapshot, guard: Some(Rc::new(guard)) }
    }
}

fn elapsed_ms(clock: &SystemClock) -> u64 {
    u64::try_from(clock.monotonic().as_millis()).unwrap_or(u64::MAX)
}

/// One thread sends the frames that waited. It sleeps while none waits, and ends with the app's
/// [`LiveCommandOutput`].
fn start_timer(hub: Arc<CommandOutputHub>, clock: Arc<SystemClock>) -> Sender<u64> {
    let (tx, rx) = channel();
    let run = move || run_timer(&hub, &clock, &rx);
    if let Err(error) = std::thread::Builder::new().name("command-output".to_owned()).spawn(run) {
        eprintln!("aiden command output: no timer thread: {error}");
    }
    tx
}

fn run_timer(hub: &CommandOutputHub, clock: &SystemClock, wakes: &Receiver<u64>) {
    let mut due: Option<u64> = None;
    loop {
        let wake = match due {
            None => wakes.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(due) => wakes.recv_timeout(Duration::from_millis(due.saturating_sub(elapsed_ms(clock)))),
        };
        match wake {
            Ok(at) => due = Some(due.map_or(at, |due| due.min(at))),
            Err(RecvTimeoutError::Timeout) => {
                let now = elapsed_ms(clock);
                due = hub.flush_due(now).map(|delay| now + delay);
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use aiden_shared::command_output::{CommandOutputFrame, CommandOutputFrameKind, CommandOutputStatus};

    use aiden_tools::coding::{CodingToolsOptions, build_coding_tools};
    use aiden_tools::seam::ToolCall;

    use super::*;
    use crate::app::WakeSlot;

    fn live() -> (Arc<LiveCommandOutput>, Receiver<UiEvent>) {
        let (ui, events) = UiSender::channel(WakeSlot::default());
        (Arc::new(LiveCommandOutput::new(ui)), events)
    }

    fn start(live: &LiveCommandOutput, chat: &str, stream: &str, raw: &str, public: &str) {
        live.on_command_run(chat, stream, CommandRunEvent::Started { raw_tool_call_id: raw, tool_call_id: public });
    }

    fn frame(events: &Receiver<UiEvent>, id: u64) -> CommandOutputFrame {
        match events.recv_timeout(Duration::from_secs(10)).expect("a frame") {
            UiEvent::App(AppEvent::CommandOutput { subscription, frame }) if subscription == id => frame,
            other => panic!("unexpected {other:?}"),
        }
    }

    // rust-only: a call belongs to its chat, because providers number their calls from the start
    // in every reply; other calls (a helper agent's) are not shown.
    #[test]
    fn output_reaches_the_panel_of_its_own_chat_only() {
        let (live, events) = live();
        start(&live, "a", "stream-a", "call_0", "call-1");
        start(&live, "b", "stream-b", "call_0", "call-2");
        let panel = live.subscribe("stream-a", "call-1", true);
        assert_eq!(panel.snapshot.status, CommandOutputStatus::Live);

        live.observer("b")("call_0", ShellOutputStream::Stdout, "not here\n");
        live.observer("a")("helper-call", ShellOutputStream::Stdout, "not here\n");
        live.observer("a")("call_0", ShellOutputStream::Stdout, "DB_PASSWORD=q7Zp0xW3\n");
        let shown = frame(&events, panel.id);
        assert_eq!((shown.kind, shown.text.as_str()), (CommandOutputFrameKind::Append, "DB_PASSWORD=[REDACTED]\n"));

        live.on_command_run("a", "stream-a", CommandRunEvent::Finished { raw_tool_call_id: "call_0", ran: true });
        assert!(frame(&events, panel.id).finished);
        assert_eq!(live.subscribe("stream-a", "call-1", false).snapshot.text, "DB_PASSWORD=[REDACTED]\n");
        assert!(events.try_recv().is_err());
    }

    /// ts: run_command redacts secrets and multiline PEM blocks from streaming onUpdate deltas
    #[test]
    fn a_commands_secrets_are_masked_before_the_panel_sees_them() {
        let (live, _events) = live();
        let dir = tempfile::tempdir().expect("a folder");
        let env = vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())];
        let mut options = CodingToolsOptions::new(env, Arc::new(aiden_core::SystemClock::new()));
        options.on_command_output = Some(live.observer("a"));
        let tools = build_coding_tools(dir.path(), options);
        let tool = tools.iter().find(|tool| tool.name == "run_command").expect("run_command");
        start(&live, "a", "stream-a", "raw", "call-1");
        let command = "printf '%s\\n' OPENAI_API_KEY=sk-proj-SECRET1234567890 \
            '-----BEGIN OPENSSH PRIVATE KEY-----' secretKeyBodyLine '-----END OPENSSH PRIVATE KEY-----' visible-line";
        tool.call(&ToolCall::new("raw", aiden_json::json!({ "command": command, "description": "Prints text" })), None)
            .expect("the command ran");
        let shown = live.subscribe("stream-a", "call-1", true).snapshot.text;
        assert_eq!(shown, "OPENAI_API_KEY=[REDACTED]\n[REDACTED PRIVATE KEY]\nvisible-line\n");
    }

    // rust-only: closing the panel ends its frames.
    #[test]
    fn a_closed_panel_gets_nothing_more() {
        let (live, events) = live();
        start(&live, "a", "stream-a", "raw", "call-1");
        let panel = live.subscribe("stream-a", "call-1", true);
        assert_eq!(live.hub.stats().subscribers, 1);
        drop(panel);
        assert_eq!(live.hub.stats().subscribers, 0);
        live.observer("a")("raw", ShellOutputStream::Stderr, "late\n");
        live.on_command_run("a", "stream-a", CommandRunEvent::Finished { raw_tool_call_id: "raw", ran: true });
        assert!(events.try_recv().is_err());
    }

    // rust-only: a panel waits for a command that has not started, until its turn ends; the window
    // may still show the turn as running then.
    #[test]
    fn a_waiting_panel_ends_with_the_turn() {
        let (live, events) = live();
        let waiting = live.subscribe("stream-a", "call-1", true);
        assert_eq!(waiting.snapshot.status, CommandOutputStatus::Live);
        live.on_command_run("a", "stream-a", CommandRunEvent::TurnEnded);
        assert_eq!(frame(&events, waiting.id).kind, CommandOutputFrameKind::Unavailable);
        let late = live.subscribe("stream-a", "call-1", true);
        assert_eq!(late.snapshot.status, CommandOutputStatus::Unavailable);
    }
}
