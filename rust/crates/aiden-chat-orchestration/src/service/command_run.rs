//! What a turn tells the app about its `run_command` calls.

/// What [`PromptSource::on_command_run`](super::PromptSource::on_command_run) hears of a turn's `run_command` calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandRunEvent<'a> {
    /// The call runs now; the timeline shows it as `tool_call_id`.
    Started { raw_tool_call_id: &'a str, tool_call_id: &'a str },
    /// The call ended, however it did. `ran` is false when its tool was never called: the person
    /// said no, a hook refused it, or its arguments were cut off.
    Finished { raw_tool_call_id: &'a str, ran: bool },
    /// The turn ended; nothing of it runs any more.
    TurnEnded,
}
