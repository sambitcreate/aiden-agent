//! Remote Access away from the window's thread: its start at launch, the page's own refresh and
//! everything a button asks. Listeners take up to 3.5 s to drain and each question to Tailscale's
//! command line up to 15 s; the window draws what is under way meanwhile.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use aiden_feature_settings::remote_access::work::finish;
use aiden_feature_settings::remote_access::{RemoteAnswer, RemoteWork, sync_remote_snapshot};
use aiden_remote_host::pairing_requests::PairingRequestState;

use super::{DesktopRemoteHost, persisted_enabled};
use crate::app::App;

const UNAVAILABLE: &str = "Remote Access is unavailable.";

/// What runs this host's work: the app's runtime, or its handle on another thread.
pub trait RemoteRuntime {
    fn handle(&self) -> &tokio::runtime::Handle;

    fn block_on<F: Future>(&self, work: F) -> F::Output {
        self.handle().block_on(work)
    }
}

impl RemoteRuntime for tokio::runtime::Runtime {
    fn handle(&self) -> &tokio::runtime::Handle {
        self.handle()
    }
}

impl RemoteRuntime for tokio::runtime::Handle {
    fn handle(&self) -> &tokio::runtime::Handle {
        self
    }
}

/// Ends a read of the settings, also one that gave up.
struct Reading(Arc<DesktopRemoteHost>);

impl Drop for Reading {
    fn drop(&mut self) {
        self.0.reading.store(false, Ordering::SeqCst);
    }
}

impl DesktopRemoteHost {
    /// The first read of the settings is still on its way.
    pub fn loading(&self) -> bool {
        self.reading.load(Ordering::SeqCst) && self.cached.lock().unwrap_or_else(PoisonError::into_inner).is_none()
    }

    /// Does `work`, waiting for as long as it takes. What it changed, or why it was refused, is in
    /// the next [`Self::snapshot`].
    fn answer(&self, runtime: &impl RemoteRuntime, home: &Path, work: &RemoteWork) -> Result<RemoteAnswer, String> {
        let answer = match work {
            RemoteWork::SetEnabled(enabled) => self.set_enabled(runtime, *enabled).map(drop),
            RemoteWork::SetConnectionMode(mode) => self.set_connection_mode(runtime, *mode).map(drop),
            RemoteWork::SetAcceptRequests(accept) => self.set_accept_pairing_requests(*accept),
            RemoteWork::SetDisplayName(name) => self.set_display_name(runtime, name).map(drop),
            RemoteWork::ConnectTailscale => self.connect_tailscale(runtime).map(drop),
            RemoteWork::DisconnectTailscale => self.disconnect_tailscale(runtime).map(drop),
            RemoteWork::ReconcileTailscale => self.reconcile_tailscale(runtime).map(drop),
            RemoteWork::TakeOver(token) => self.take_over_tailscale(runtime, token).map(drop),
            RemoteWork::MovePort => self.move_to_available_port(runtime).map(drop),
            RemoteWork::AddRoot(folder) => self.add_approved_root(runtime, folder, home).map(drop),
            RemoteWork::RemoveRoot(id) => self.remove_approved_root(runtime, id).map(drop),
            RemoteWork::RevokeDevice(id) => self.revoke_device(runtime, id).map(drop),
            RemoteWork::ClosePairing { session, .. } => self.close_pairing(runtime, session).map(drop),
            RemoteWork::ReviewTakeover => return self.review_tailscale_takeover(runtime).map(RemoteAnswer::Takeover),
            RemoteWork::Pair { transport, review } => {
                return match review {
                    Some(review) => self.setup_pairing(runtime, *transport, review),
                    None => self.begin_pairing(runtime, *transport),
                }
                .map(RemoteAnswer::Pairing);
            }
            RemoteWork::AnswerRequest { id, allow, .. } => {
                let settled = self.respond_pairing_request(runtime, id, *allow)?;
                return Ok(RemoteAnswer::Request {
                    approved: settled.as_ref().is_some_and(|settled| settled.state == PairingRequestState::Approved),
                    failed: settled.is_some_and(|settled| settled.failed),
                });
            }
        };
        answer.map(|()| RemoteAnswer::Done)
    }
}

/// `SettingsHost::remote_start`.
pub(crate) fn start(app: &App, work: RemoteWork) -> Result<(), String> {
    let background = app.services.background.as_ref().ok_or(UNAVAILABLE)?;
    let (runtime, remote) = (background.runtime.handle().clone(), Arc::clone(&app.services.remote));
    let (home, asked) = (app.paths.home.clone(), work.clone());
    app.run_apart(
        move || {
            let answer = remote.answer(&runtime, &home, &asked);
            if answer.is_err() {
                // `invalidateQueries`: the page shows how things stand after the refusal.
                remote.refresh(&runtime);
            }
            answer
        },
        move |app, answer| {
            finish(app, work, answer);
            app.sync();
        },
    )
}

/// `SettingsHost::remote_refresh`: one read at a time.
pub(crate) fn refresh(app: &App) {
    let Some(background) = &app.services.background else { return };
    let runtime = background.runtime.handle().clone();
    read(app, move |remote| remote.refresh(&runtime));
}

/// At launch: serves again when Remote Access was left on.
pub(crate) fn start_if_enabled(app: &App, runtime: &tokio::runtime::Runtime) {
    if !persisted_enabled(&app.services.remote.config.user_data) {
        return;
    }
    let runtime = runtime.handle().clone();
    read(app, move |remote| remote.start_enabled(&runtime));
}

fn read(app: &App, work: impl FnOnce(&DesktopRemoteHost) + Send + 'static) {
    if app.services.remote.reading.swap(true, Ordering::SeqCst) {
        return;
    }
    let reading = Reading(Arc::clone(&app.services.remote));
    let started = app.run_apart(
        move || {
            work(&reading.0);
            Ok(())
        },
        |app, _: Result<(), String>| {
            sync_remote_snapshot(app);
            app.sync();
        },
    );
    if let Err(error) = started {
        eprintln!("aiden: Remote Access could not be read: {error}");
    }
}
