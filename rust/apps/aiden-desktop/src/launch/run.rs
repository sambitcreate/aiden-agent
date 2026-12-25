//! What surrounds the window's life: the state it opens with, and what is left to do once it is
//! gone. `main.rs` and the end-to-end tests both go through here.

use std::path::PathBuf;

use crate::PostExitUpdateSlot;
use crate::app::{App, AppPaths, LaunchEnv};

/// One run of the app, from its launch until its process may end.
#[derive(Clone)]
pub struct AppRun {
    /// The app's own program. Without one it has no helpers, as in most tests.
    executable: Option<PathBuf>,
    user_data: PathBuf,
    /// The update to start once the app is gone.
    pub post_exit_update: PostExitUpdateSlot,
}

impl AppRun {
    /// Call it early: an update may replace `executable` before the app is done with it.
    pub fn new(executable: Option<PathBuf>, paths: &AppPaths) -> Self {
        Self { executable, user_data: paths.user_data.clone(), post_exit_update: PostExitUpdateSlot::new() }
    }

    /// The app's state, with its terminals in the helper and the last app's taken over.
    pub fn build(&self, paths: AppPaths, launch: LaunchEnv) -> App {
        let mut app = App::new(paths, launch);
        app.attach_post_exit_update(self.post_exit_update.clone());
        if let Some(executable) = &self.executable {
            crate::terminal::start_hosting(&mut app, executable);
        }
        app
    }

    /// Call it once the window is gone and the profile is released: starts the update the app quit
    /// for, or else ends the terminals that were kept for it.
    pub fn finish(self) {
        let restarting = self.post_exit_update.run_after_lease_release();
        if let (false, Some(executable)) = (restarting, &self.executable) {
            crate::terminal::end_handed_over(&self.user_data, executable);
        }
    }
}
