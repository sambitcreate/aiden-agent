//! Every feature's host trait, implemented once over [`App`] and the headless services.
//!
//! The shared state accessors ([`kit`], [`active_workspace`]) live here; each host group has its
//! own file under this module.

/// Thin adapter: a kernel feature that only registers slots starting at their default.
macro_rules! slot_feature {
    ($(#[$doc:meta])* $name:ident, $id:literal, [$($slot:path),+ $(,)?]) => {
        $(#[$doc])*
        pub struct $name;

        impl aiden_kernel::Feature<crate::app::App> for $name {
            fn id(&self) -> &'static str {
                $id
            }
            fn register(
                &self,
                builder: &mut aiden_kernel::KernelBuilder<crate::app::App>,
            ) -> Result<(), aiden_kernel::KernelError> {
                $(builder.register_slot(&$slot)?;)+
                Ok(())
            }
        }
    };
}

pub(crate) mod approval_rules;
mod approvals;
pub(crate) mod apps_mcp; // NOTE R-sched: split from scheduled.rs
pub(crate) mod bots;
pub(crate) mod composer;
pub(crate) mod faults;
pub(crate) mod mcp_controls;
pub(crate) mod models;
pub(crate) mod onboarding;
mod providers;
pub(crate) mod scheduled;
pub(crate) mod settings;
mod settings_hooks;
pub(crate) mod shell;
pub(crate) mod slash_commands;
pub(crate) mod storage; // NOTE R-sched: split from scheduled.rs
pub(crate) mod transcript;
pub(crate) mod voice;
pub mod web_search;
pub(crate) mod web_search_existing_auth;

use aiden_core::Platform;
use aiden_feature_composer::WorkspaceEntry;
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_shell::host::ShellUi;
use aiden_shell::host::ShellUiAccess;
use aiden_ui::{Motion, Pal, Type};

use crate::app::{App, ToastKind};

pub(crate) use settings::settings_capabilities;

/// The palette, type and motion of the applied appearance.
pub fn kit(s: &App) -> (Pal, Type, Motion) {
    let pal =
        Pal::cached_for(&s.applied, crate::kernel_features::system_contrast(s), crate::kernel_features::render_tier(s));
    (pal, Type::of(&s.applied), Motion::new(AppEnv::reduced_motion(s)))
}

impl AppEnv for App {
    fn now_ms(&self) -> i64 {
        self.now()
    }
    fn platform(&self) -> Platform {
        self.env.platform
    }
    fn reduced_motion(&self) -> bool {
        self.applied.reduce_motion
    }
}

impl AppFeedback for App {
    fn toast(&mut self, title: &str, description: Option<&str>) {
        self.toast_now(ToastKind::Normal, title, description);
    }
    fn toast_success(&mut self, title: &str, description: Option<&str>) {
        self.toast_now(ToastKind::Success, title, description);
    }
    fn toast_error(&mut self, title: &str, description: Option<&str>) {
        self.toast_now(ToastKind::Error, title, description);
    }
}

impl AppOverlays for App {}

impl ShellUiAccess for App {
    fn ui(&self) -> &ShellUi {
        &self.shell
    }
    fn ui_mut(&mut self) -> &mut ShellUi {
        &mut self.shell
    }
}

/// The composer's draft workspace, for tests.
pub fn active_workspace(s: &App) -> Option<&WorkspaceEntry> {
    let id = s.composer_snap.active_workspace_id.as_deref()?;
    s.workspace_by_id(id)
}
