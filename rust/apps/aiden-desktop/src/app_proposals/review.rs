//! What an approval card says about a call of the app's own tools, read from the running app as the
//! card is made, and pinned so that only what the card named can run.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};

use aiden_chat_orchestration::app_tools::{git, studio, terminal_panel};
use aiden_json::{Object, Value};

use super::ports::{GitPins, StudioRuns};
use super::window::Window;

type ChatWorkspaces = Mutex<HashMap<String, (String, PathBuf)>>;

/// One app's repositories, image runs and terminals.
pub struct ToolReviews {
    pub git: GitPins,
    pub studio: StudioRuns,
    window: Window,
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
    pub fn open(git: GitPins, window: Window, workspaces: &ChatWorkspaces) -> Arc<Self> {
        let reviews = Arc::new(Self { git, studio: StudioRuns::new(window.clone()), window });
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

    /// The open terminal the call names.
    fn terminal(&self, workspace_id: String, args: &Object) -> Option<String> {
        let id = args.get("sessionId").and_then(Value::as_str)?.to_owned();
        let open = self.window.call(move |s| Ok(s.terminal.sessions_in(&workspace_id))).ok()?;
        open.iter().find(|session| session.id == id)?.approval_summary(args)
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
    let reviews = ToolReviews::of(workspaces);
    match tool_name {
        git::TOOL_NAME => {
            let (reviews, (_, folder)) = reviews.zip(workspace).ok_or("The repository to approve is unavailable.")?;
            reviews.git.approve(&folder, call_id, args)
        }
        studio::TOOL_NAME => reviews
            .ok_or("Create Images Studio workflow could not be prepared.")?
            .studio
            .approve(chat_id, call_id, args),
        _ => Ok(reviews.zip(workspace).and_then(|(reviews, (id, _))| reviews.terminal(id, args))),
    }
}
