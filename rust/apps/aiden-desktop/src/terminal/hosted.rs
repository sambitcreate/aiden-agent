//! Terminals that outlive their pane: shells in the PTY helper stay when the window shows another
//! workspace or restarts for an update.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_core::{Clock, SystemClock};
use aiden_kernel::TeardownWork;
use aiden_terminal::admit_terminal_session;
use aiden_terminal::helper::{Config, HELPER_BINARY, PtyHelper, Trust};
use aiden_terminal::pty::{EndWorkspace, PtySpec};
use aiden_terminal::sessions::MAX_TERMINAL_SESSIONS;
use rune::Tx;

use super::{DrawerPhase, LocalPty, SpawnCtx, SplitDirection, TerminalPlacement, TerminalState, history_file_path};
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
        self.all_panes().map(|pane| pane.workspace_id.as_str()).chain(self.hosting.workspaces())
    }

    /// Whether the last app's terminals are still being taken over, so any workspace may have one.
    pub(crate) fn is_adopting(&self) -> bool {
        self.hosting.is_adopting()
    }

    /// `closeWorkspaceTerminals(id)`: a deleted workspace's shells end with it.
    pub fn close_workspace(&mut self, workspace_id: &str) {
        self.leave(workspace_id);
        self.hosting.close(workspace_id, &self.sessions);
    }

    /// `closeForWorkspaceAndWait(id)`: ends the workspace's shells and waits for them, refusing
    /// while one is still exiting or left a job behind.
    pub fn close_workspace_and_wait(&mut self, workspace_id: &str) -> Result<(), String> {
        self.leave(workspace_id);
        self.hosting.close_and_wait(workspace_id, &self.sessions)
    }

    /// Ends the workspace's shells. What it returns waits for them on any thread; `None` while some
    /// may still arrive (`close_from_elsewhere`).
    pub(crate) fn close_workspace_to_wait(&mut self, workspace_id: &str) -> Option<EndWorkspace> {
        self.leave(workspace_id);
        self.hosting.close_to_wait(workspace_id, &self.sessions)
    }

    fn leave(&mut self, workspace_id: &str) {
        if self.workspace_id.as_deref() == Some(workspace_id) {
            self.leave_workspace();
        }
        self.parked.retain(|pane| pane.workspace_id != workspace_id);
    }

    /// Opens a pane for each shell the workspace left running, ahead of any already there. Returns
    /// how many, and why some stay out of sight.
    pub(super) fn resume_detached(&mut self, ctx: &SpawnCtx) -> (usize, Result<(), String>) {
        let open = self.open_sessions();
        let room = MAX_TERMINAL_SESSIONS.saturating_sub(open);
        let shells = self.hosting.take(&ctx.workspace_id, room, &self.sessions);
        let resumed = shells.len();
        for shell in shells {
            let sessions = self.sessions.clone();
            self.add_pane(ctx, |spec, clock, on_wake| LocalPty::resume(spec, shell, sessions, clock, on_wake));
        }
        self.panes.rotate_right(resumed);
        if self.active_pane_id.is_none()
            && let Some(first) = self.panes.first()
        {
            self.active_pane_id = Some(first.id);
            self.layout_ids = vec![first.id];
            self.split_direction = SplitDirection::Single;
        }
        let left_out = self.hosting.workspaces().any(|workspace| workspace == ctx.workspace_id);
        (resumed, if left_out { admit_terminal_session(open + resumed) } else { Ok(()) })
    }

    /// Adds the pane `open` makes.
    pub(super) fn add_pane(
        &mut self,
        ctx: &SpawnCtx,
        open: impl FnOnce(PtySpec<'_>, Arc<dyn Clock>, Arc<dyn Fn() + Send + Sync>) -> LocalPty,
    ) -> usize {
        let pane = self.new_pane(ctx, open);
        let id = pane.id;
        self.panes.push(pane);
        id
    }

    /// The pane `open` makes, shown nowhere yet. New shells run in the helper.
    pub(super) fn new_pane(
        &mut self,
        ctx: &SpawnCtx,
        open: impl FnOnce(PtySpec<'_>, Arc<dyn Clock>, Arc<dyn Fn() + Send + Sync>) -> LocalPty,
    ) -> LocalPty {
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
        pty.set_window_active(self.window_active);
        pty
    }
}

/// Runs terminals in the helper installed beside `exe` from now on, and takes over the shells of
/// the app that restarted into this one. Only the real app does this.
pub fn start_hosting(s: &mut App, exe: &Path) {
    let Some((binary, trust)) = installed_helper(exe) else { return };
    let config = Config::new(&s.paths.user_data, binary, trust);
    let (wake, terminal) = (s.services.wake.clone(), &mut s.terminal);
    let clock = Arc::clone(&terminal.clock) as Arc<dyn Clock>;
    terminal.hosting.start(config, clock, &terminal.sessions, Arc::new(move || wake.wake()));
}

/// The quit step (`flushHistory()`, then `shutdown()` or `prepareRestartHandoff()`): every shell is
/// hung up as closing its window does, or kept for the app an update restarts into.
pub fn shutdown(s: &mut App) -> Option<TeardownWork> {
    let restarting = s.update_quit_requested && s.post_exit_update.is_armed();
    let mut panes = std::mem::take(&mut s.terminal.panes);
    panes.append(&mut s.terminal.parked);
    Some(s.terminal.hosting.shut_down(panes, restarting, &s.terminal.sessions))
}

/// Ends the shells kept for a restart that did not happen: the update's installer never started,
/// and no app is left to do it (`runShutdownAndQuit` after a failed `installDownloadedUpdateAndRestart`).
pub fn end_handed_over(user_data: &Path, exe: &Path) {
    if let Some((binary, trust)) = installed_helper(exe) {
        PtyHelper::new(Config::new(user_data, binary, trust), Arc::new(SystemClock::new())).end_handoff();
    }
}

/// The drawer belongs to the active workspace (`WorkspaceTerminalProvider`): leaving one takes its
/// terminals off screen, and coming back to one whose shells still run shows them again. Returns
/// whether anything changed.
pub(super) fn follow_workspace(s: &mut App, tx: &mut Tx) -> bool {
    s.terminal.drop_ended_parked();
    let arrived = s.terminal.hosting.take_arrived(&s.terminal.sessions);
    let active = crate::hosts::active_workspace(s).map(|workspace| workspace.id.as_str());
    let moved = active != s.terminal.followed.as_deref();
    if !moved && !arrived {
        return false;
    }
    let active = active.map(str::to_owned);
    // The first one is the app opening, not the person going somewhere.
    let went_there = moved && s.terminal.followed.is_some();
    s.terminal.followed.clone_from(&active);
    if moved && let Some(id) = &active {
        s.terminal.hosting.look(id, &s.terminal.sessions);
    }
    let mut changed = false;
    if s.terminal.workspace_id.is_some() && s.terminal.workspace_id != active {
        if s.terminal.pending_close.is_some() {
            s.terminal.close_dialog_state.close(&mut s.shell.layers);
        }
        s.terminal.find.close();
        s.terminal.hovered_link = None;
        s.terminal.leave_workspace();
        if s.terminal.is_visible() && s.terminal.placement == TerminalPlacement::Side {
            s.close_environment_terminal_tab(tx);
        }
        s.terminal.phase = DrawerPhase::Closed;
        changed = true;
    }
    if let Some(id) = &active
        && s.terminal.has_parked(id)
    {
        s.terminal.enter_workspace(id);
        changed = true;
    }
    let waiting = |s: &App, id: &str| s.terminal.hosting.workspaces().any(|workspace| workspace == id);
    let Some(ctx) = active.filter(|id| waiting(s, id) && s.workspace_permission_for(id) != "none").and_then(|id| {
        // A chat whose workspace is gone keeps the last one active but has no folder.
        super::spawn_ctx(s).filter(|ctx| ctx.workspace_id == id)
    }) else {
        return changed;
    };
    s.terminal.enter_workspace(&ctx.workspace_id);
    let was_empty = s.terminal.active_pane_id.is_none();
    let (resumed, refused) = s.terminal.resume_detached(&ctx);
    if let Err(message) = refused {
        s.toast_error_now(&message, None);
    }
    if resumed > 0 {
        s.terminal.phase = DrawerPhase::Open;
        // Shells that turn up by themselves do not take the keyboard from someone typing.
        if was_empty && (went_there || !crate::commands::is_typing(s, tx)) {
            tx.focus(super::TERMINAL_INPUT_KEY, false);
        }
    }
    true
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
