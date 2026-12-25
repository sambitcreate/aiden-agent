//! The open chat's current pull request (`useChatCurrentPullRequest`, `queries.ts`): asked for when
//! the chat opens and when its links change, and again when a place that shows it opens on an old
//! answer or the folder moved to another branch.

use super::*;

/// `staleTime: 30_000`: an answer this old is asked for again when Review or the Environment
/// overview opens.
const STALE_MS: i64 = 30_000;

/// What was asked last, and where.
#[derive(Debug, Clone, Default)]
pub(super) struct CurrentRead {
    /// Numbers the questions: only the last one's answer counts.
    asked: u64,
    /// When it was asked; none after a failure.
    at: Option<i64>,
    /// The folder and its branch, once Git answered.
    place: Option<(String, String)>,
    /// Whether Review, and the Environment overview, were open at the last poll.
    shown: [bool; 2],
}

impl CurrentRead {
    /// For the next chat: an answer still on its way for this one must not count there.
    pub(super) fn for_next_chat(&self) -> Self {
        Self { asked: self.asked, ..Self::default() }
    }
}

/// Asks GitHub for the chat's current pull request off the UI thread.
pub(super) fn request(app: &mut App, chat_id: &str) {
    let now = app.now();
    let read = &mut app.github_pr.current_read;
    (read.asked, read.at) = (read.asked + 1, Some(now));
    let asked = read.asked;
    let (service, ui, chat_id) =
        (Arc::clone(&app.services.github.pr_service), app.services.ui.clone(), chat_id.to_owned());
    drop(std::thread::Builder::new().name("aiden-pr-current".into()).spawn(move || {
        let result = service.current(&chat_id);
        ui.send(UiEvent::App(AppEvent::GitHub(GitHubEvent::Current { chat_id, asked, result })));
    }));
}

/// Lands an answer; `false` when nothing drawn changed.
pub(super) fn land(app: &mut App, asked: u64, result: Result<ChatPullRequestCurrentResult, String>) -> bool {
    let ui = &mut app.github_pr;
    if ui.current_read.asked != asked {
        return false;
    }
    ui.current_loaded = true;
    let moved = match result {
        Ok(answer) => {
            let moved = ui.current != answer.pull_request || ui.current_rate_limited_until != answer.rate_limited_until;
            (ui.current, ui.current_rate_limited_until) = (answer.pull_request, answer.rate_limited_until);
            moved
        }
        Err(_) => {
            ui.current_read.at = None;
            false
        }
    };
    note_chip(app) || moved
}

/// Asks again when Review or the overview opens on an old answer, or the branch changed since.
/// While GitHub has paused reads the last answer stays.
pub(crate) fn poll(app: &mut App) {
    let shown = [crate::git_review_ui::review_visible(app), app.environment_ui.quick_view_open];
    let now = app.now();
    let probe = &app.environment_ui.git_probe;
    let read = &mut app.github_pr.current_read;
    let before = std::mem::replace(&mut read.shown, shown);
    let opened = shown.iter().zip(before).any(|(now, before)| *now && !before);
    let mut switched = false;
    if let (true, Some(folder)) = (probe.is_repo && (probe.branch.is_some() || probe.detached), &probe.folder) {
        let branch = probe.branch.as_deref().unwrap_or_default();
        match &read.place {
            Some((at, on)) if at == folder && on == branch => {}
            // The first look at a folder is no switch: the answer on its way is about this branch.
            before => {
                switched = before.as_ref().is_some_and(|(at, _)| at == folder);
                read.place = Some((folder.clone(), branch.to_owned()));
            }
        }
    }
    if switched {
        // Old from now on, so a pause only puts the question off to the next opening.
        read.at = None;
    }
    let old = read.at.is_none_or(|at| now.saturating_sub(at) >= STALE_MS);
    if !(opened && old || switched) || app.github_pr.current_rate_limited_until.is_some_and(|until| until > now) {
        return;
    }
    if let Some(chat_id) = app.github_pr.chat_id.clone() {
        request(app, &chat_id);
    }
}
