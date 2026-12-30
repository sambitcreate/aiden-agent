//! Records what each turn changed in its workspace folder (`git-turn-checkpoints.ts`): the window's
//! [`TurnCheckpoints`], for every turn the desktop runs, a paired phone's included.
//!
//! Git runs on blocking threads and has a time limit: a turn in a folder that is too large to
//! record starts and ends without a checkpoint, and the folder is left alone for a while.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_chat_orchestration::service::{OpenTurnCheckpoint, TurnCheckpoints};
use aiden_chats::ChatStore;
use aiden_core::Clock;
use aiden_git::{CancelToken, GitError, GitService, TurnCheckpointCapture};
use aiden_json::{Object, Value};
use aiden_shared::turn_checkpoints::DEFAULT_TURN_CHECKPOINT_RETENTION;

use crate::app::Services;

/// How long a turn waits for the state before it.
const BEFORE_LIMIT: Duration = Duration::from_secs(5);
/// How long the end of a turn waits for the state after it.
const AFTER_LIMIT: Duration = Duration::from_secs(10);
/// How long it then waits for the refs of old turns to go.
const PRUNE_LIMIT: Duration = Duration::from_secs(2);
/// How long a folder that ran out of time is not tried again.
const PAUSE_MS: i64 = 10 * 60 * 1_000;

type ChatFolders = Arc<Mutex<HashMap<String, (String, PathBuf)>>>;

struct Recorder {
    git: Arc<GitService>,
    chats: Arc<ChatStore>,
    /// The folder each chat's turn works in.
    folders: ChatFolders,
    clock: Arc<dyn Clock>,
    /// Folders that ran out of time, and until when they are left alone.
    paused: Mutex<HashMap<PathBuf, i64>>,
}

/// The recorder of this app's turns.
pub(crate) fn recorder(services: &Services, clock: &Arc<dyn Clock>) -> Arc<dyn TurnCheckpoints> {
    Arc::new(DesktopTurnCheckpoints(Arc::new(Recorder {
        git: Arc::clone(&services.git),
        chats: Arc::clone(&services.chats),
        folders: Arc::clone(&services.chat_workspaces),
        clock: Arc::clone(clock),
        paused: Mutex::default(),
    })))
}

struct DesktopTurnCheckpoints(Arc<Recorder>);

/// Stops the Git work of a future nobody waits for any more.
struct StopOnDrop(CancelToken);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// `work` on a blocking thread, or none when `limit` is over first; it is stopped then.
async fn within<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce(&CancelToken) -> T + Send + 'static,
) -> Option<T> {
    let stop = StopOnDrop(CancelToken::new());
    let token = stop.0.clone();
    tokio::time::timeout(limit, tokio::task::spawn_blocking(move || work(&token))).await.ok()?.ok()
}

fn warn(message: &str, detail: &str) {
    eprintln!("aiden: git: {message} ({})", aiden_shared::redaction::redact_diagnostic_text(detail));
}

impl Recorder {
    fn is_paused(&self, folder: &Path) -> bool {
        let mut paused = self.paused.lock().unwrap_or_else(PoisonError::into_inner);
        let now = self.clock.now_ms();
        paused.retain(|_, until| *until > now);
        paused.contains_key(folder)
    }

    /// The result of recording a state, with the reason logged when there is none.
    fn settled<T>(&self, stage: &str, turn: &Turn, result: Option<Result<T, GitError>>) -> Option<T> {
        let reason = match result {
            Some(Ok(recorded)) => return Some(recorded),
            Some(Err(error)) => error.message,
            None => {
                let until = self.clock.now_ms() + PAUSE_MS;
                self.paused.lock().unwrap_or_else(PoisonError::into_inner).insert(turn.folder.clone(), until);
                "it took too long".to_owned()
            }
        };
        let (chat, id) = (&turn.chat_id, &turn.turn_id);
        warn(&format!("Could not capture {stage}-turn Git checkpoint for chat {chat} turn {id}."), &reason);
        None
    }

    /// The chat's newest turns with a checkpoint, `current` first: the ones that keep their refs.
    fn kept_turns(&self, chat_id: &str, current: &str) -> Option<Vec<String>> {
        let chat = self.chats.get_shared(chat_id).ok().flatten()?;
        let recorded = chat.get("messages").and_then(Value::as_array).into_iter().flatten().rev();
        let recorded = recorded.filter_map(|message| message.get("turnCheckpoint")?.get("turnId")?.as_str());
        let mut kept = vec![current.to_owned()];
        kept.extend(recorded.filter(|id| *id != current).map(str::to_owned));
        kept.truncate(DEFAULT_TURN_CHECKPOINT_RETENTION);
        Some(kept)
    }

    fn prune(&self, turn: &Turn, stop: &CancelToken) {
        // Without its chat the commit dates have to do.
        let (kept, newest) = match self.kept_turns(&turn.chat_id, &turn.turn_id) {
            Some(kept) => (kept, 0),
            None => (vec![turn.turn_id.clone()], DEFAULT_TURN_CHECKPOINT_RETENTION - 1),
        };
        if let Err(error) = self.git.prune_turn_checkpoints(&turn.folder, &turn.chat_id, &kept, newest, Some(stop)) {
            warn(&format!("Could not prune old turn checkpoints for chat {}.", turn.chat_id), &error.message);
        }
    }
}

#[derive(Clone)]
struct Turn {
    chat_id: String,
    turn_id: String,
    folder: PathBuf,
}

struct OpenTurn {
    recorder: Arc<Recorder>,
    turn: Turn,
    before: TurnCheckpointCapture,
}

#[async_trait::async_trait]
impl TurnCheckpoints for DesktopTurnCheckpoints {
    async fn before_turn(&self, chat_id: &str, turn_id: &str) -> Option<Box<dyn OpenTurnCheckpoint>> {
        let recorder = Arc::clone(&self.0);
        let folder = recorder
            .folders
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(chat_id)
            .map(|(_, path)| path.clone())?;
        if recorder.is_paused(&folder) {
            return None;
        }
        let turn = Turn { chat_id: chat_id.to_owned(), turn_id: turn_id.to_owned(), folder };
        let (git, asked) = (Arc::clone(&recorder.git), turn.clone());
        let captured = within(BEFORE_LIMIT, move |stop| {
            git.capture_pre_turn_checkpoint(&asked.folder, &asked.chat_id, &asked.turn_id, Some(stop))
        })
        .await;
        let before = recorder.settled("pre", &turn, captured)??;
        Some(Box::new(OpenTurn { recorder, turn, before }))
    }
}

#[async_trait::async_trait]
impl OpenTurnCheckpoint for OpenTurn {
    async fn after_turn(self: Box<Self>) -> Option<Value> {
        let Self { recorder, turn, before } = *self;
        let (git, asked) = (Arc::clone(&recorder.git), turn.clone());
        let captured = within(AFTER_LIMIT, move |stop| {
            git.capture_post_turn_checkpoint(&asked.folder, &asked.chat_id, &asked.turn_id, &before, Some(stop))
        })
        .await;
        let summary = recorder.settled("post", &turn, captured)?;
        // Before the turn settles: the next one's first ref is not among the ones to keep.
        let pruning = Arc::clone(&recorder);
        within(PRUNE_LIMIT, move |stop| pruning.prune(&turn, stop)).await;
        Some(summary.to_value())
    }
}

/// `pruneDeletedChatCheckpoints`: deletes a deleted chat's refs, off the calling thread. The refs of
/// a managed worktree are in its repository, which still has them when the worktree's folder is
/// gone; main looks in the folder only and leaves them.
pub(crate) fn forget_chat(git: &Arc<GitService>, runtime: &tokio::runtime::Handle, chat_id: &str, workspace: &Object) {
    let path = |record: Option<&Object>, key: &str| {
        record.and_then(|record| record.get(key)).and_then(Value::as_str).map(PathBuf::from)
    };
    let managed = workspace.get("managedWorktree").and_then(Value::as_object);
    let folders: Vec<PathBuf> =
        path(managed, "repositoryPath").into_iter().chain(path(Some(workspace), "folderPath")).collect();
    let (git, chat_id) = (Arc::clone(git), chat_id.to_owned());
    drop(runtime.spawn_blocking(move || {
        for folder in folders {
            if let Err(error) = git.prune_turn_checkpoints(&folder, &chat_id, &[], 0, None) {
                warn(&format!("Could not prune Git turn checkpoints for deleted chat {chat_id}."), &error.message);
            }
        }
    }));
}
