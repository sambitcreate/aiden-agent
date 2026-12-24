//! Terminals that outlive their pane: shells in the PTY helper stay when the window shows another
//! workspace or restarts for an update.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_core::Clock;
use aiden_kernel::TeardownWork;
use aiden_terminal::helper::{Config, HELPER_BINARY, Trust};
use aiden_terminal::pty::PtySpec;

use super::{LocalPty, SpawnCtx, SplitDirection, TerminalState, history_file_path};
use crate::app::App;

/// The helper that came with the app at `exe`, or `None` in a build without one.
fn installed_helper(exe: &Path) -> Option<(PathBuf, Trust)> {
    let folder = exe.parent()?;
    let in_bundle = folder.ends_with("Contents/MacOS");
    let packaged = if in_bundle { folder.parent()? } else { folder }.join("Helpers").join(HELPER_BINARY);
    if packaged.is_file() {
        return Some((packaged, Trust::Packaged));
    }
    let built = folder.join(HELPER_BINARY);
    (!in_bundle && built.is_file()).then_some((built, Trust::Development))
}

impl TerminalState {
    /// The workspaces with a terminal, shown or not.
    pub(crate) fn workspaces(&self) -> impl Iterator<Item = &str> {
        self.panes.iter().map(|pane| pane.workspace_id.as_str()).chain(self.hosting.workspaces())
    }

    /// Opens a pane for each shell the workspace left running.
    pub(super) fn resume_detached(&mut self, ctx: &SpawnCtx) {
        for shell in self.hosting.take(&ctx.workspace_id) {
            let id = self.add_pane(ctx, |spec, clock, on_wake| LocalPty::resume_deferred(spec, shell, clock, on_wake));
            if self.active_pane_id.is_none() {
                self.active_pane_id = Some(id);
                self.layout_ids = vec![id];
                self.split_direction = SplitDirection::Single;
            }
        }
    }

    /// Adds a pane whose shell starts at its first layout, at the size it is shown at.
    pub(super) fn add_pane(
        &mut self,
        ctx: &SpawnCtx,
        open: impl FnOnce(PtySpec<'_>, Arc<dyn Clock>, Arc<dyn Fn() + Send + Sync>) -> LocalPty,
    ) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        let wake = ctx.wake.clone();
        let spec = PtySpec {
            id,
            workspace_id: ctx.workspace_id.clone(),
            cwd: &ctx.cwd,
            platform: ctx.platform,
            shell_env: ctx.shell_env.as_deref(),
            env: Some(&ctx.env),
            cols: super::INITIAL_COLS,
            rows: super::INITIAL_ROWS,
            history_path: history_file_path(&ctx.user_data, &ctx.workspace_id),
        };
        let mut pty = open(spec, Arc::clone(&self.clock) as Arc<dyn Clock>, Arc::new(move || wake.wake()));
        pty.track_in(self.sessions.clone());
        if let Some(helper) = self.hosting.helper() {
            pty.use_helper(Arc::clone(helper));
        }
        self.panes.push(pty);
        id
    }
}

/// Runs terminals in the helper installed beside `exe` from now on, and takes over the shells of
/// the app that restarted into this one. Only the real app does this.
pub fn start_hosting(s: &mut App, exe: &Path) {
    let Some((binary, trust)) = installed_helper(exe) else { return };
    let config = Config::new(&s.paths.user_data, binary, trust);
    let (wake, terminal) = (s.services.wake.clone(), &mut s.terminal);
    let clock = Arc::clone(&terminal.clock) as Arc<dyn Clock>;
    terminal.hosting.start(config, clock, terminal.sessions.clone(), move || wake.wake());
}

/// The quit step: ends the terminals, or keeps their shells for the app an update restarts into.
pub fn shutdown(s: &mut App) -> Option<TeardownWork> {
    let restarting = s.update_quit_requested && s.post_exit_update.is_armed();
    let panes = std::mem::take(&mut s.terminal.panes);
    s.terminal.hosting.shut_down(panes, restarting)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
        std::fs::write(path, "").expect("file");
    }

    /// rust-only: a packaged app uses only the helper it was signed with; a build uses its own.
    #[test]
    fn the_helper_is_the_one_installed_with_the_app() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bundle = dir.path().join("Aiden.app/Contents");
        let app = bundle.join("MacOS/Aiden");
        touch(&bundle.join("MacOS").join(HELPER_BINARY));
        assert!(installed_helper(&app).is_none(), "nothing outside Helpers is packaged");
        let helper = bundle.join("Helpers").join(HELPER_BINARY);
        touch(&helper);
        assert_eq!(installed_helper(&app), Some((helper, Trust::Packaged)));

        let linux = dir.path().join("opt/aiden");
        let helper = linux.join("Helpers").join(HELPER_BINARY);
        touch(&helper);
        assert_eq!(installed_helper(&linux.join("aiden")), Some((helper, Trust::Packaged)));

        let target = dir.path().join("target/debug");
        assert_eq!(installed_helper(&target.join("aiden")), None);
        touch(&target.join(HELPER_BINARY));
        let built = target.join(HELPER_BINARY);
        assert_eq!(installed_helper(&target.join("aiden")), Some((built, Trust::Development)));
    }
}
