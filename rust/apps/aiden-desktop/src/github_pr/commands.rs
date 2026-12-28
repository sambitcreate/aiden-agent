//! `finished` of `runCommandLeftovers` (`follow-through-main.ts`): a push or `gh pr comment` the
//! agent runs may change a pull request its chat follows, so the chat's follows look again soon.

use std::sync::Arc;

use aiden_github::follow_through::pull_request_follow::command_may_change_pull_request;
use aiden_github::follow_through::pull_request_follows::{FollowNudgeKind, PullRequestFollows};
use aiden_tools::bounded_shell::LeftoverOutput;
use aiden_tools::coding::{CommandLeftovers, LeftoverHandoff, LeftoverSession};

use super::FollowThroughTools;

impl FollowThroughTools {
    /// The chat's `run_command` handoff, which also asks its followed pull requests to look again.
    pub fn watch_commands(&self, chat_id: &str, leftovers: Arc<dyn CommandLeftovers>) -> Arc<dyn CommandLeftovers> {
        Arc::new(WatchedCommands { chat_id: chat_id.to_owned(), follows: self.services().pr_follows, leftovers })
    }
}

struct WatchedCommands {
    chat_id: String,
    follows: PullRequestFollows,
    leftovers: Arc<dyn CommandLeftovers>,
}

impl CommandLeftovers for WatchedCommands {
    fn begin(&self) -> Box<dyn LeftoverSession> {
        Box::new(WatchedCommand {
            chat_id: self.chat_id.clone(),
            follows: self.follows.clone(),
            session: self.leftovers.begin(),
        })
    }
}

struct WatchedCommand {
    chat_id: String,
    follows: PullRequestFollows,
    session: Box<dyn LeftoverSession>,
}

impl LeftoverSession for WatchedCommand {
    fn env(&self) -> Vec<(String, String)> {
        self.session.env()
    }

    fn adopt(
        &mut self,
        group: i32,
        command: &str,
        description: Option<&str>,
        output: Option<&LeftoverOutput>,
    ) -> Result<Option<LeftoverHandoff>, String> {
        self.session.adopt(group, command, description, output)
    }

    fn release(&mut self) {
        self.session.release();
    }

    fn finished(&mut self, command: &str) {
        self.session.finished(command);
        if command_may_change_pull_request(command) {
            self.follows.nudge(&self.chat_id, FollowNudgeKind::Action);
        }
    }
}
