//! App Proposals in the desktop app (main #1129): the tools that let a chat manage Aiden itself,
//! the cards they make, and what approving one does.
//!
//! - [`tools`]: which tools a turn gets;
//! - [`ports`]: what they read and run;
//! - [`commit`]: applying an approved card;
//! - [`card`]: the cards and their answers;
//! - [`remote`]: the cards on paired phones;
//! - [`review`]: what an approval card for one of them says, and holds the call to;
//! - [`turn`]: what one turn refuses, and what its cards pinned;
//! - [`window`]: how a worker reaches the window.

mod card;
mod commit;
mod host;
pub(crate) mod pins;
mod ports;
mod remote;
mod review;
mod tools;
mod turn;
mod window;

#[cfg(test)]
pub(crate) mod tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_app_proposals::{
    AppProposalService, CommitContext, CommitResult, FileProposalStore, MAX_PROPOSALS_PER_MESSAGE, OWNER_GONE,
    ProposalChanged, ProposalEvents, ProposalKind, ProposalRef,
};
use aiden_json::Value;
use aiden_remote_host::progress_events::ChatProgressEvents;

use crate::app::App;
use commit::Approved;
use host::Host;
use review::ToolReviews;

pub use card::{AppProposalsUi, message_cards, sign_in_finished};
pub use remote::{RemoteCards, controls_enabled};
pub use review::{app_tool_approval, start_tool_review};
pub use tools::{AppToolsTurn, build_app_tools};
pub use turn::DESKTOP_ONLY_TOOL_NAMES;
pub use window::{Window, WindowTask};

/// The app's one proposal service and what its tools and commits run through.
pub struct DesktopAppProposals {
    pub service: Arc<AppProposalService>,
    host: Arc<Host>,
    reviews: Arc<ToolReviews>,
    /// The cards each chat's running reply has shown, until its message is saved.
    shown: Mutex<HashMap<String, Vec<ProposalRef>>>,
}

impl std::fmt::Debug for DesktopAppProposals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopAppProposals").finish_non_exhaustive()
    }
}

/// Has the window and paired phones read the cards again.
struct RefreshCards {
    window: Window,
    phones: Arc<ChatProgressEvents>,
}

impl ProposalEvents for RefreshCards {
    fn changed(&self, _event: &ProposalChanged) {
        self.window.post(|s| s.app_controls.proposals.refresh());
        self.phones.app_controls_changed();
    }

    fn save_failed(&self, error: &str) {
        eprintln!("aiden: could not save an answered proposal card: {error}");
    }
}

impl DesktopAppProposals {
    fn open(s: &App) -> Self {
        let host = Arc::new(Host::open(s));
        let service = Arc::new(AppProposalService::new(
            Arc::new(FileProposalStore::open(&s.paths.user_data)),
            Arc::new(RefreshCards { window: host.window.clone(), phones: Arc::clone(&s.services.progress_events) }),
            Arc::clone(&s.env.clock),
            Arc::clone(&s.env.ids),
        ));
        for &kind in ProposalKind::ALL {
            let host = Arc::clone(&host);
            service.register(kind, Arc::new(move |context| commit_with(&host, kind, context)));
        }
        let git = Arc::clone(&s.services.git);
        let reviews = ToolReviews::open(git, host.window.clone(), &s.services.chat_workspaces);
        Self { service, host, reviews, shown: Mutex::default() }
    }

    /// The window, for work that runs beside it.
    pub fn window(&self) -> Window {
        self.host.window.clone()
    }

    /// Why `chat_id`'s running turn cannot run `tool_name`, though it declares it.
    pub fn turn_refusal(&self, chat_id: &str, tool_name: &str) -> Option<String> {
        self.reviews.turn(chat_id)?.refusal(tool_name)
    }

    fn lock_shown(&self) -> std::sync::MutexGuard<'_, HashMap<String, Vec<ProposalRef>>> {
        self.shown.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn note_shown(&self, chat_id: &str, refs: &[ProposalRef]) {
        let mut shown = self.lock_shown();
        let kept = shown.entry(chat_id.to_owned()).or_default();
        for reference in refs {
            if kept.len() < MAX_PROPOSALS_PER_MESSAGE && !kept.iter().any(|known| known.id == reference.id) {
                kept.push(reference.clone());
            }
        }
    }

    /// `appProposals` for the reply just finished in `chat_id`, when it showed cards.
    pub fn take_shown(&self, chat_id: &str) -> Option<Value> {
        let refs = self.lock_shown().remove(chat_id).filter(|refs| !refs.is_empty())?;
        Some(Value::Array(refs.iter().map(ProposalRef::to_value).collect()))
    }
}

/// Runs one approved change on the window, where the person's own clicks run. A change that waits for
/// Git or for a package installer runs on this thread, so the window stays usable.
fn commit_with(host: &Host, kind: ProposalKind, context: &CommitContext<'_>) -> Result<CommitResult, String> {
    context.assert_current()?;
    let change =
        Approved { kind, payload: context.payload.clone(), secrets: context.secrets.clone(), remote: context.remote };
    if let Some(committed) = commit::apply_here(host, &change, &context.is_current) {
        return committed;
    }
    let is_current = Arc::clone(&context.is_current);
    host.window.call(move |s| {
        // The answer can wait for the window, and its device can be unpaired meanwhile.
        if !is_current() {
            return Err(OWNER_GONE.to_owned());
        }
        commit::apply(s, &change)
    })
}

/// What happens once a card's answer is on disk.
fn after_approval(s: &mut App, kind: ProposalKind) {
    use aiden_feature_settings::SettingsHost as _;
    // A package that `commit` already installed only needs Aiden to leave.
    if kind == ProposalKind::SystemUpdateRestart && s.post_exit_update.is_armed() {
        s.services.ui.send(crate::app::UiEvent::App(crate::app::AppEvent::UpdaterQuitForUpdate));
    } else if kind == ProposalKind::SystemUpdateRestart {
        s.settings_ui.update_watch.restarting = true;
        if let Some(result) = s.start_restart_to_update() {
            crate::updates_ui::on_restart_finished(s, &result);
        }
    }
}
