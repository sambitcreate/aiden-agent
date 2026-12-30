//! Settings shell and the ported pages (Appearance, Approvals, Keyboard shortcuts, About);
//! `SettingsHost`.
//!
//! Tier 2 Rune feature crate (docs/plans/rust-rune-port/settings.md §2–§3, §5): the two-pane
//! shell of `settings-view.tsx` (Back to app, All settings, search, grouped nav, page heading and
//! tab strip) and the v0.1 pages. State lives in the host (`SettingsHost::settings_ui`); views
//! are `fn(&H, &Look) -> El`, and [`view`] is the shell's `fn(&H, &Cx<H>) -> El` edge. Pages
//! other features draw (Providers) are mounted through [`registry::PageRegistry`].
//!
//! Electron has no General page; the v0.1 pages are the ported sections of `V0_1_PORTED`.

#![forbid(unsafe_code)]

pub mod about;
pub mod app_controls;
pub mod appearance;
pub mod approval_rules;
pub mod approvals;
pub mod bot_bubbles;
pub mod bot_computers;
pub mod computer_use;
pub mod experiments;
pub mod fake;
pub mod folds;
pub mod hooks;
pub mod host;
pub mod image_generation;
mod leave;
pub mod limits;
pub mod mcp;
pub mod memory;
pub mod notifications;
pub mod profile;
pub mod quick_chat;
pub mod registry;
pub mod remote_access;
pub mod reveal;
pub mod save_banner;
pub mod search;
pub mod shell;
pub mod shortcuts;
pub mod skills;
pub mod subagents;
mod subagents_watchdog;
// NOTE(S-final3): the sidebar update banner.
pub mod update_banner;
pub mod web_search;
pub mod whats_new_dialog;
mod widgets;
pub mod workspace_settings;

pub use host::{
    AboutUi, AppInfo, AppInfoState, DiagnosticsAction, DiagnosticsStatusView, GlobalShortcutState, MemoryDeleteTarget,
    MemoryFactView, MemoryWorkspaceSwitchView, MemoryWorkspaceView, OpenSelect, SettingsHost, SettingsUi,
    ShortcutEditorUi, ShortcutMutation, SidebarView, UsageDataStatus,
};
pub use leave::leave_section;
pub use registry::PageRegistry;
pub use shell::view;
pub use skills::{ConfiguredSkillView, DiscoveredSkillView, SkillEditorUi, SkillsUi};
pub use widgets::{SelectSection, SelectValue};
/// The Settings `Field` row and `FieldSet` group, for pages the app draws (Context & Limits).
pub use widgets::{field, settings_group};

/// The palette, type scale and motion one view renders with.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub p: aiden_ui::Pal,
    pub t: aiden_ui::Type,
    pub m: aiden_ui::Motion,
}

impl Look {
    /// The fallback look for a scheme at the default 14 pt UI size (tests and goldens).
    pub fn fallback(dark: bool) -> Self {
        let scheme = if dark { aiden_theme::Scheme::Dark } else { aiden_theme::Scheme::Light };
        Self { p: aiden_ui::Pal::fallback(scheme), t: aiden_ui::Type::at(14.0, 12.0), m: aiden_ui::Motion::new(true) }
    }

    /// The look of an applied appearance.
    pub fn applied(applied: &aiden_theme::AppliedAppearance, reduced_motion: bool) -> Self {
        Self {
            p: aiden_ui::Pal::cached(applied),
            t: aiden_ui::Type::of(applied),
            m: aiden_ui::Motion::new(reduced_motion),
        }
    }

    /// Adapts this look for an OS forced-colors palette (`Cx::system_contrast()`) and settled
    /// rendering tier (`Cx::render_tier()`).
    #[must_use]
    pub fn with_system_and_tier(
        mut self,
        system_contrast: Option<rune::SystemContrast>,
        render_tier: Option<rune::RenderTier>,
    ) -> Self {
        self.p = self.p.with_system_contrast(system_contrast).with_render_tier(render_tier);
        self
    }
}
