//! What a Bot brings to one turn in a chat that is not durable (`packages/cli/src/daemon-chats.ts:539-569`).

use std::path::PathBuf;
use std::sync::Arc;

use aiden_json::Value;
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use tokio_util::task::AbortOnDropHandle;

use super::DaemonGenerationRun;

/// Async execution callback for [`DaemonCustomTool`].
pub type DaemonToolExecutor =
    Arc<dyn Fn(String, Value, CancellationToken) -> BoxFuture<'static, Result<String, String>> + Send + Sync>;

/// A tool of a Bot.
#[derive(Clone)]
pub struct DaemonCustomTool {
    /// Tool name.
    pub name: String,
    /// What the chat calls it instead of its name.
    pub label: Option<String>,
    /// Tool description.
    pub description: String,
    /// JSON schema parameters.
    pub parameters: Value,
    /// Whether calls in a batch execute sequentially.
    pub sequential: bool,
    /// Async tool execution callback.
    pub execute: DaemonToolExecutor,
}

type Asked<T> = Arc<dyn Fn() -> BoxFuture<'static, T> + Send + Sync>;

/// A Bot admitted to one turn. Everything here belongs to that one admission.
#[derive(Clone)]
pub struct DaemonBotTurn {
    /// What the Bot is told, appended to the system prompt.
    pub instructions: String,
    /// The folder the Bot works in. Its hooks run there.
    pub working_directory: PathBuf,
    /// The tools the Bot may use.
    pub tools: Asked<Result<Vec<DaemonCustomTool>, String>>,
    /// Whether the Bot may still act. Asked before effects and provider calls.
    pub revalidate_before_effect: Asked<Result<(), String>>,
    /// Returns once the admission ended, as the person changed what the Bot may do. The turn ends then.
    pub ended: Asked<()>,
}

/// The turn a Bot asks to work in.
pub struct DaemonBotTurnRequest {
    /// The chat of the turn.
    pub chat_id: String,
    /// The provider it asks.
    pub provider_id: String,
    /// The model it asks.
    pub model: String,
}

/// Admits the Bot of a chat to a turn, or says why it may not work.
pub type DaemonBotAdmission = Arc<dyn Fn(DaemonBotTurnRequest) -> Result<DaemonBotTurn, String> + Send + Sync>;

/// Stops `run` when what the Bot may do changes. Ends when it is let go.
pub(super) fn stop_when_access_ends(bot: &DaemonBotTurn, run: &Arc<DaemonGenerationRun>) -> AbortOnDropHandle<()> {
    let (ended, run) = ((bot.ended)(), Arc::clone(run));
    AbortOnDropHandle::new(tokio::spawn(async move {
        ended.await;
        run.request_stop(None);
    }))
}
