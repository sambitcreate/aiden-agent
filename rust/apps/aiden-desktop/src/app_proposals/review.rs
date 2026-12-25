//! What an approval card says about a call of the app's own tools, read from the running app as the
//! card is made, and pinned so that only what the card named can run.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};

use aiden_chat_orchestration::app_tools::{git, studio, terminal_panel};
use aiden_git::GitService;
use aiden_json::{Object, Value};

use super::ports::{StudioRuns, approve_git};
use super::turn::AppTurn;
use super::window::Window;

type ChatWorkspaces = Mutex<HashMap<String, (String, PathBuf)>>;

/// One app's repositories, image runs and terminals, and the turns whose tools reach them.
pub struct ToolReviews {
    pub git: Arc<GitService>,
    pub studio: StudioRuns,
    window: Window,
    /// Each chat's latest turn, for as long as its tools live.
    turns: Mutex<HashMap<String, Weak<AppTurn>>>,
}

/// One app's reviews, and the address of its chat-workspace map.
type AppReviews = (usize, Weak<ToolReviews>);

/// Each app's reviews by its chat-workspace map, which is all an approval is given.
static REVIEWS: LazyLock<Mutex<Vec<AppReviews>>> = LazyLock::new(Default::default);

fn key(workspaces: &ChatWorkspaces) -> usize {
    std::ptr::from_ref(workspaces) as usize
}

impl ToolReviews {
    /// For the app whose chats `workspaces` names.
    pub fn open(git: Arc<GitService>, window: Window, workspaces: &ChatWorkspaces) -> Arc<Self> {
        let reviews = Arc::new(Self { git, studio: StudioRuns::new(window.clone()), window, turns: Mutex::default() });
        let key = key(workspaces);
        let mut all = REVIEWS.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|(other, reviews)| *other != key && reviews.strong_count() > 0);
        all.push((key, Arc::downgrade(&reviews)));
        reviews
    }

    fn of(workspaces: &ChatWorkspaces) -> Option<Arc<Self>> {
        let all = REVIEWS.lock().unwrap_or_else(PoisonError::into_inner);
        all.iter().find(|(other, _)| *other == key(workspaces)).and_then(|(_, reviews)| reviews.upgrade())
    }

    /// `chat_id`'s turn now starting, in place of the one before it.
    pub fn begin_turn(&self, chat_id: &str, turn: &Arc<AppTurn>) {
        let mut turns = self.turns.lock().unwrap_or_else(PoisonError::into_inner);
        turns.retain(|_, running| running.strong_count() > 0);
        turns.insert(chat_id.to_owned(), Arc::downgrade(turn));
    }

    /// `chat_id`'s running turn.
    pub fn turn(&self, chat_id: &str) -> Option<Arc<AppTurn>> {
        self.turns.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id)?.upgrade()
    }

    /// The open terminal the call names.
    fn terminal(&self, workspace_id: String, args: &Object) -> Option<String> {
        let id = args.get("sessionId").and_then(Value::as_str)?.to_owned();
        let open = self.window.call(move |s| Ok(s.terminal.sessions_in(&workspace_id))).ok()?;
        open.iter().find(|session| session.id == id)?.approval_summary(args)
    }
}

/// A call of `chat_id`'s turn is about to be reviewed: what an earlier call with the same id had
/// pinned is no longer approved.
pub fn start_tool_review(workspaces: &ChatWorkspaces, chat_id: &str, call_id: &str, tool_name: &str) {
    if [git::TOOL_NAME, studio::TOOL_NAME].contains(&tool_name)
        && let Some(turn) = ToolReviews::of(workspaces).and_then(|reviews| reviews.turn(chat_id))
    {
        turn.git.forget(call_id);
        turn.studio.forget(call_id);
    }
}

/// Pins the commit, push or image run a card asks about, or reads the terminal it names, and answers
/// what the card says; `None` for another call. An error blocks the call: there is nothing safe to
/// approve.
pub fn app_tool_approval(
    workspaces: &ChatWorkspaces,
    chat_id: &str,
    call_id: &str,
    tool_name: &str,
    args: &Object,
) -> Result<Option<String>, String> {
    if ![git::TOOL_NAME, studio::TOOL_NAME, terminal_panel::TOOL_NAME].contains(&tool_name) {
        return Ok(None);
    }
    let workspace = workspaces.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned();
    let running = ToolReviews::of(workspaces).and_then(|reviews| {
        let turn = reviews.turn(chat_id)?;
        Some((reviews, turn))
    });
    match tool_name {
        git::TOOL_NAME => {
            let ((reviews, turn), (_, folder)) =
                running.zip(workspace).ok_or("The repository to approve is unavailable.")?;
            approve_git(&reviews.git, &turn, &folder, call_id, args)
        }
        studio::TOOL_NAME => {
            let (reviews, turn) = running.ok_or("Create Images Studio workflow could not be prepared.")?;
            reviews.studio.approve(&turn, chat_id, call_id, args)
        }
        _ => Ok(running.zip(workspace).and_then(|((reviews, _), (id, _))| reviews.terminal(id, args))),
    }
}
