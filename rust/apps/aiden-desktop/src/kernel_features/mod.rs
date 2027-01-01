//! The features the window's [`Kernel`] is assembled from. Each owns its state in
//! `kernel.slots`, its overlays in `kernel.overlays` and its poll work in `kernel.lifecycle`,
//! so new window state never adds a field to [`App`]. A feature that belongs to one module
//! declares itself there (`crate::workspace_remove::WorkspaceRemove`); this module holds the
//! list, the layers and the window-wide ones.

#[cfg(unix)]
pub mod quit_signals;
mod stages;
pub mod teardown;

use std::cell::Cell;

use aiden_kernel::{
    Feature, Kernel, KernelBuilder, KernelError, KernelHost, LayerId, OverlayRegistration, Slot, StateSlots,
};
use aiden_keymap::CommandSurface;

use crate::app::App;

pub use stages::{Stages, TITLE_REVEAL_UNTIL};
pub use teardown::{QUIT_CEILING, QuitCeiling, Teardown};

/// Modal confirmations and dialogs.
pub const DIALOG_LAYER: LayerId = LayerId("dialog");
/// In-window menus drawn above every dialog.
pub const MENU_LAYER: LayerId = LayerId("menu");

/// The in-window fallback popup menu's overlay id (platforms without native popups).
pub const POPUP_MENU_OVERLAY: &str = "app-popup-menu";
/// Its pending request (`App::on_popup_menu`).
pub static POPUP_MENU: Slot<Option<rune::PopupMenuRequest>> = Slot::new();

/// What the last frame saw of the system and the window. The view records it from `&App`
/// (cells, never a tracked read) and `poll` applies a change.
#[derive(Debug, Default)]
pub struct FrameSeen {
    /// The system appearance (`nativeTheme.shouldUseDarkColors`).
    pub dark: Cell<Option<bool>>,
    /// The system's `prefers-reduced-motion`, so a "System" Reduce Motion preference follows the
    /// OS as the TS appearance engine does.
    pub reduced_motion: Cell<Option<bool>>,
    /// Whether the window is full screen.
    pub full_screen: Cell<Option<bool>>,
    /// OS Increase Contrast (`Cx::system_increased_contrast`) or Forced Colors
    /// (`Cx::system_contrast().is_some()`).
    pub high_contrast: Cell<Option<bool>>,
    /// OS Forced Colors palette (`Cx::system_contrast`), when active.
    pub system_contrast: Cell<Option<rune::SystemContrast>>,
    /// Settled window rendering tier (`Cx::render_tier`), `None` while probing or pending.
    pub render_tier: Cell<Option<rune::RenderTier>>,
    /// The root's size the frame laid out at.
    pub viewport: Cell<Option<(f32, f32)>>,
}

/// See [`FrameSeen`].
pub static FRAME_SEEN: Slot<FrameSeen> = Slot::new_untracked_mut();

/// Window-scoped OS accessibility, render-tier, and optional dev/experimental Windfoil text
/// renderer state (`W5B-4`), kept in `kernel.slots` so `struct App` gains zero fields.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RenderAccessibilityState {
    /// Applied OS high-contrast flag (`system_increased_contrast || system_contrast.is_some()`).
    pub system_high_contrast: bool,
    /// Applied OS forced-colors palette (`Cx::system_contrast`), if active.
    pub system_contrast: Option<rune::SystemContrast>,
    /// Applied settled rendering tier (`Cx::render_tier`).
    pub render_tier: Option<rune::RenderTier>,
    /// Explicit runtime override from the optional dev/experimental Windfoil selector (`None`
    /// falls back to the launch `EnvSnapshot` `AIDEN_EXPERIMENTAL_TEXT_RENDERER`, then `Default`).
    pub text_renderer_override: Option<aiden_ui::platform::TextRendererPref>,
    /// Last `FontSmoothing` pushed via `Tx::set_font_smoothing` (prevents redundant pushes and
    /// guarantees zero `set_font_smoothing` calls when staying at `Default`).
    pub applied_font_smoothing: Option<rune::text::FontSmoothing>,
}

/// See [`RenderAccessibilityState`].
pub static RENDER_A11Y: Slot<RenderAccessibilityState> = Slot::new_untracked_mut();

/// Poll bookkeeping for the open transcript. Only `poll` and `sync` read it, on every pass, so
/// writing it never rebuilds a region.
#[derive(Debug, Default)]
pub struct TranscriptPoll {
    /// The deadline `poll` last asked a frame for (a reveal release, a fold landing, Copied
    /// expiring, the jump button showing): reaching it redraws even when no state changed.
    pub due: Option<f64>,
    /// Last O(1) digest of the non-`messages` live/overlay transcript fields, used to bump
    /// `App::transcript_find_rev` only when those fields change.
    pub live_digest: u64,
}

/// See [`TranscriptPoll`].
pub static TRANSCRIPT_POLL: Slot<TranscriptPoll> = Slot::new_untracked_mut();

/// The window-wide slots and overlays.
struct Window;

impl Feature<App> for Window {
    fn id(&self) -> &'static str {
        "window"
    }
    fn register(&self, builder: &mut KernelBuilder<App>) -> Result<(), KernelError> {
        builder.add_overlay_layers(&[DIALOG_LAYER, MENU_LAYER])?;
        builder
            .register_slot(&FRAME_SEEN)?
            .register_slot(&RENDER_A11Y)?
            .register_slot(&TRANSCRIPT_POLL)?
            .register_slot(&POPUP_MENU)?;
        // The Rune menu element hears its own keys, Escape included.
        builder.register_overlay(OverlayRegistration::new(POPUP_MENU_OVERLAY, MENU_LAYER).ignore_escape())?;
        Ok(())
    }
}

/// Every feature, in registration order. [`Window`] comes first: it declares the layers.
pub const FEATURES: &[&dyn Feature<App>] = &[
    &Window,
    &crate::environment_ui::files::open::DiscardFileEdits,
    &crate::workspace_remove::WorkspaceRemove,
    &crate::composer::session_dialogs::SessionDialogs,
    &crate::composer::drafts::ComposerDrafts,
    &crate::updates_ui::UpdatesUi,
    &crate::hosts::models::AgentSliderToast,
    &crate::hosts::voice::VoiceDownloads,
    &crate::hosts::transcript::OpenedTranscripts,
    &crate::hosts::transcript::PricedContext,
    &crate::subagent_refinements::RefinementRunCounts,
    &crate::shell_wiring::WritesApart,
    &Stages,
    &Teardown,
];

/// A builder over the desktop command surface with every feature registered.
///
/// # Errors
/// The first registration conflict.
pub fn builder() -> Result<KernelBuilder<App>, KernelError> {
    let mut builder = Kernel::builder(CommandSurface::full());
    for feature in FEATURES {
        builder.with_feature(*feature)?;
    }
    Ok(builder)
}

impl KernelHost for App {
    fn kernel(&self) -> &Kernel<Self> {
        &self.kernel
    }
    fn kernel_mut(&mut self) -> &mut Kernel<Self> {
        &mut self.kernel
    }
}

/// The window's feature state.
pub(crate) fn slots(s: &App) -> &StateSlots {
    &s.kernel.slots
}

/// What the last frame recorded, if any.
pub(crate) fn seen<T>(s: &App, read: fn(&FrameSeen) -> Option<T>) -> Option<T> {
    slots(s).peek(&FRAME_SEEN).and_then(read)
}

/// Applied OS high-contrast state (`Cx::system_increased_contrast || Cx::system_contrast.is_some()`).
pub(crate) fn system_high_contrast(s: &App) -> bool {
    slots(s).peek(&RENDER_A11Y).is_some_and(|st| st.system_high_contrast)
}

/// Applied OS forced-colors palette (`Cx::system_contrast`), when active.
pub(crate) fn system_contrast(s: &App) -> Option<rune::SystemContrast> {
    slots(s).peek(&RENDER_A11Y).and_then(|st| st.system_contrast)
}

/// Applied settled rendering tier (`Cx::render_tier`).
pub(crate) fn render_tier(s: &App) -> Option<rune::RenderTier> {
    slots(s).peek(&RENDER_A11Y).and_then(|st| st.render_tier)
}

/// Active optional dev/experimental text renderer selector (`W5B-4`), resolved from any live
/// selector override or the launch `EnvSnapshot` (`AIDEN_EXPERIMENTAL_TEXT_RENDERER`).
pub(crate) fn text_renderer_pref(s: &App) -> aiden_ui::platform::TextRendererPref {
    if let Some(override_pref) = slots(s).peek(&RENDER_A11Y).and_then(|st| st.text_renderer_override) {
        return override_pref;
    }
    aiden_ui::platform::TextRendererPref::from_env_value(
        s.env.env_snapshot.get(aiden_ui::platform::EXPERIMENTAL_TEXT_RENDERER_ENV),
    )
}

/// Whether the optional dev/experimental text renderer UI is enabled for this launch.
pub(crate) fn experimental_text_renderer_ui_enabled(s: &App) -> bool {
    aiden_ui::platform::experimental_text_renderer_ui_enabled(
        s.env.env_snapshot.get(aiden_ui::platform::EXPERIMENTAL_TEXT_RENDERER_ENV),
        s.env.env_snapshot.get(aiden_ui::platform::DEV_TEXT_RENDERER_UI_ENV),
    )
}

/// Settings sections ported in desktop Settings (`hosts::settings::settings_capabilities_for`).
pub(crate) const PORTED_SETTINGS_SECTIONS: &[aiden_settings_core::SettingsSection] = {
    use aiden_settings_core::SettingsSection as S;
    &[
        S::Providers,
        S::AgentSlider,
        S::SubagentModels,
        S::Subagents,
        S::SubagentWatchdog,
        S::Limits,
        S::Skills,
        S::Mcp,
        S::Hooks,
        S::Websearch,
        S::ImageGeneration,
        S::RemoteAccess,
        S::PeerHosts,
        S::Approvals,
        S::AppControls,
        S::Bots,
        S::BotBubbles,
        S::Appearance,
        S::Links,
        S::Shortcut,
        S::Notifications,
        S::Experiments,
        S::About,
        S::Memory,
        S::Voice,
        S::Tts,
        S::GeminiLive,
        S::ScheduledTasks,
        S::ComputerUse,
        S::BotComputers,
        S::Simulator,
        S::Storage,
        S::OtherApps,
    ]
};

/// Settings look adapted for OS forced colors and settled render tier from the applied slot.
pub(crate) fn settings_look(s: &App) -> aiden_feature_settings::Look {
    settings_look_for(s, system_contrast(s), render_tier(s))
}

/// Settings look built directly from `s.applied` with the active frame's `Cx` contrast/tier, so
/// forced-colors `Some(sc) -> None` transitions clear on the same frame without waiting for `poll`.
pub(crate) fn settings_look_for(
    s: &App,
    contrast: Option<rune::SystemContrast>,
    tier: Option<rune::RenderTier>,
) -> aiden_feature_settings::Look {
    aiden_feature_settings::Look::applied(&s.applied, s.applied.reduce_motion).with_system_and_tier(contrast, tier)
}

/// Optional dev/experimental text renderer selector value exposed to Settings → Appearance.
pub(crate) fn settings_experimental_text_renderer(s: &App) -> Option<aiden_ui::platform::TextRendererPref> {
    let pref = text_renderer_pref(s);
    (experimental_text_renderer_ui_enabled(s) || pref != aiden_ui::platform::TextRendererPref::Default).then_some(pref)
}

/// Updates the optional dev/experimental text renderer selector and wakes `poll` to apply it.
pub(crate) fn set_text_renderer_pref(s: &mut App, pref: aiden_ui::platform::TextRendererPref) {
    let current = text_renderer_pref(s);
    if let Some(st) = s.kernel.slots.get_mut(&RENDER_A11Y)
        && current != pref
    {
        st.text_renderer_override = Some(pref);
        s.services.wake.wake();
    }
}

/// Pure helper resolving whether `Tx::set_font_smoothing` should be invoked for `effective_pref`.
///
/// Returns `None` when the target mode is already applied, and while nothing was applied and the
/// saved look asks for nothing but the mode every window launches with
/// (`aiden_ui::platform::launch_font_smoothing`). Only
/// `appearance.fontSmoothing: false` on macOS asks for more
/// (`renderer/styles.css` `:root[data-font-smoothing="false"]`).
pub(crate) fn next_font_smoothing_push(
    effective_pref: aiden_ui::platform::TextRendererPref,
    applied_font_smoothing: Option<rune::text::FontSmoothing>,
    host: aiden_ui::platform::Host,
    font_smoothing_setting: bool,
) -> Option<rune::text::FontSmoothing> {
    let asks_for_smoothing = host == aiden_ui::platform::Host::MacOs && !font_smoothing_setting;
    if effective_pref == aiden_ui::platform::TextRendererPref::Default
        && applied_font_smoothing.is_none()
        && !asks_for_smoothing
    {
        return None;
    }
    let target = aiden_ui::platform::font_smoothing_with_override(host, font_smoothing_setting, effective_pref);
    (applied_font_smoothing != Some(target)).then_some(target)
}

/// The frame saw the system's appearance, accessibility, and render tier; a change wakes `poll`
/// to apply it.
pub(crate) fn observe_system(
    s: &App,
    dark: bool,
    reduced: bool,
    increased_contrast: bool,
    contrast: Option<rune::SystemContrast>,
    tier: Option<rune::RenderTier>,
) {
    let Some(seen) = slots(s).peek(&FRAME_SEEN) else { return };
    let applied = slots(s).peek(&RENDER_A11Y).copied().unwrap_or_default();
    let high_contrast = increased_contrast || contrast.is_some();

    let dark_changed = seen.dark.replace(Some(dark)) != Some(dark) && dark != s.env.dark;
    let motion_changed =
        seen.reduced_motion.replace(Some(reduced)) != Some(reduced) && reduced != s.system_reduced_motion;
    let hc_changed = seen.high_contrast.replace(Some(high_contrast)) != Some(high_contrast)
        && high_contrast != applied.system_high_contrast;
    let sc_changed = seen.system_contrast.replace(contrast) != contrast && contrast != applied.system_contrast;
    let tier_changed = seen.render_tier.replace(tier) != tier && tier != applied.render_tier;
    if dark_changed || motion_changed || hc_changed || sc_changed || tier_changed {
        s.services.wake.wake();
    }
}

/// The frame saw whether the window is full screen; a change wakes `poll` to apply it.
pub(crate) fn observe_full_screen(s: &App, full_screen: bool) {
    let Some(seen) = slots(s).peek(&FRAME_SEEN) else { return };
    if seen.full_screen.replace(Some(full_screen)) != Some(full_screen)
        && full_screen != s.shell_cores.native_full_screen_seen
    {
        s.services.wake.wake();
    }
}

/// Applies a full-screen change the frame saw, during `poll`. Returns `true` when it did.
pub(crate) fn apply_full_screen(s: &mut App) -> bool {
    let observed = seen(s, |frame| frame.full_screen.get());
    let Some(full) = observed.filter(|full| *full != s.shell_cores.native_full_screen_seen) else { return false };
    s.shell_cores.native_full_screen_seen = full;
    s.set_window_state(s.shell_cores.window.maximized, full);
    true
}

/// Applies observed OS contrast / render-tier updates and optional Windfoil text-renderer changes
/// during `poll`. Returns `true` when view state changed.
pub(crate) fn sync_observed_system_and_renderer(s: &mut App, tx: &mut rune::Tx) -> bool {
    let mut changed = false;
    let mut appearance_dirty = false;

    let observed_hc = seen(s, |frame| frame.high_contrast.get());
    let observed_sc = seen(s, |frame| frame.system_contrast.get());
    let observed_tier = seen(s, |frame| frame.render_tier.get());
    let effective_pref = text_renderer_pref(s);
    let font_smoothing_setting = s.appearance.font_smoothing;

    if let Some(st) = s.kernel.slots.get_mut(&RENDER_A11Y) {
        if let Some(hc) = observed_hc
            && hc != st.system_high_contrast
        {
            st.system_high_contrast = hc;
            appearance_dirty = true;
            changed = true;
        }
        if observed_sc != st.system_contrast {
            st.system_contrast = observed_sc;
            changed = true;
        }
        if observed_tier != st.render_tier {
            st.render_tier = observed_tier;
            changed = true;
        }
        if let Some(mode) = next_font_smoothing_push(
            effective_pref,
            st.applied_font_smoothing,
            aiden_ui::platform::Host::current(),
            font_smoothing_setting,
        ) {
            tx.set_font_smoothing(mode);
            st.applied_font_smoothing = Some(mode);
            changed = true;
        }
    }

    if appearance_dirty {
        s.apply_appearance();
        s.sync();
    }
    changed
}

/// Opens overlay `id` with its state in `slot`. Both change together, so an overlay the kernel
/// says is open always has something to show.
pub(crate) fn open<T: 'static>(s: &mut App, id: &'static str, slot: &'static Slot<Option<T>>, value: T) {
    if let Err(error) = s.kernel.open_with(id, slot, value, None) {
        // Only a feature missing from `FEATURES` gets here; the startup test covers the list.
        debug_assert!(false, "overlay `{id}` did not open: {error}");
        eprintln!("aiden: overlay `{id}` did not open: {error}");
    }
}

/// Closes overlay `id` and takes its state.
pub(crate) fn close<T: 'static>(s: &mut App, id: &'static str, slot: &'static Slot<Option<T>>) -> Option<T> {
    s.kernel.close_with(id, slot)
}

#[cfg(test)]
mod tests {
    use aiden_kernel::Phase;

    use super::*;

    /// Everything registered resolves: no conflict, unknown layer or stage, and no cycle.
    #[test]
    fn every_registered_feature_resolves_into_the_startup_kernel() {
        let kernel = builder().and_then(KernelBuilder::build).unwrap();
        let ids: Vec<&str> = FEATURES.iter().map(|feature| feature.id()).collect();
        assert_eq!(kernel.features(), ids, "each feature registers once, under its own id");

        // The slots each feature declares are there with their first value.
        assert!(kernel.slots.peek(&POPUP_MENU).is_some_and(Option::is_none));
        assert!(kernel.slots.peek(&FRAME_SEEN).is_some_and(|seen| seen.dark.get().is_none()));
        assert!(kernel.slots.peek(&RENDER_A11Y).is_some_and(|st| !st.system_high_contrast && st.render_tier.is_none()));
        assert!(kernel.slots.peek(&TRANSCRIPT_POLL).is_some_and(|poll| poll.due.is_none() && poll.live_digest == 0));
        assert!(kernel.slots.peek(&TITLE_REVEAL_UNTIL).is_some_and(Option::is_none));
        assert!(kernel.slots.peek(&crate::workspace_remove::REMOVE_TARGET).is_some_and(Option::is_none));
        assert!(kernel.slots.peek(&crate::hosts::models::SLIDER_ACTION_TOAST).is_some_and(Option::is_none));
        assert!(kernel.slots.peek(&crate::hosts::voice::VOICE_DOWNLOADS).is_some_and(Vec::is_empty));

        // The order the view paints them in, bottom to top.
        assert_eq!(
            kernel.overlays.stacking_order(),
            [
                "discard-file-edits",
                "remove-workspace",
                "session-details",
                "sign-out-provider",
                "confirm-provider-sign-out",
                "whats-new",
                "app-popup-menu"
            ]
        );

        let order = kernel.lifecycle.order();
        assert_eq!(
            order,
            [
                "foundation-models.recheck",
                "window.render-a11y",
                "sidebar.title-reveal",
                "composer.question-countdown",
                "sidebar.update-banner",
                "updates.toast-pulse",
                "composer.save-drafts",
                "shell.hover-preview",
                "environment.quick-view",
                "palette.result-count",
            ]
        );
        let phases: Vec<Phase> = order.iter().filter_map(|id| kernel.lifecycle.phase_of(id)).collect();
        assert!(phases.is_sorted(), "phases run in order: {phases:?}");
    }

    /// The kernel the app launches with is this one, with the command table on top.
    #[test]
    fn the_launch_kernel_carries_the_features_and_the_commands() {
        let kernel = crate::commands::kernel();
        assert_eq!(kernel.features().len(), FEATURES.len(), "the features registered (no fallback kernel)");
        assert!(kernel.commands.is_available(aiden_keymap::CommandId::SettingsOpen));
    }

    #[test]
    fn windfoil_text_renderer_push_is_noop_by_default_and_switches_when_opted_in() {
        use aiden_ui::platform::{Host, TextRendererPref};
        use rune::text::FontSmoothing;

        assert_eq!(
            next_font_smoothing_push(TextRendererPref::Default, None, Host::MacOs, true),
            None,
            "default must not push override"
        );

        let first = next_font_smoothing_push(TextRendererPref::Windfoil, None, Host::MacOs, true);
        assert_eq!(first, Some(FontSmoothing::Windfoil));
        assert_eq!(
            next_font_smoothing_push(TextRendererPref::Windfoil, first, Host::MacOs, true),
            None,
            "idempotent once applied"
        );

        let back = next_font_smoothing_push(TextRendererPref::Default, first, Host::MacOs, true);
        assert_eq!(back, Some(FontSmoothing::Off), "reverting to Default restores platform mode");
    }

    /// rust-only: the saved `fontSmoothing: false` had no effect until an experimental renderer
    /// had been chosen once.
    #[test]
    fn turning_font_smoothing_off_in_the_look_is_applied() {
        use aiden_ui::platform::{Host, TextRendererPref};
        use rune::text::FontSmoothing;

        let off = next_font_smoothing_push(TextRendererPref::Default, None, Host::MacOs, false);
        assert_eq!(off, Some(FontSmoothing::On));
        assert_eq!(next_font_smoothing_push(TextRendererPref::Default, off, Host::MacOs, false), None);
        assert_eq!(
            next_font_smoothing_push(TextRendererPref::Default, off, Host::MacOs, true),
            Some(FontSmoothing::Off),
            "and back"
        );
        assert_eq!(next_font_smoothing_push(TextRendererPref::Default, None, Host::Linux, false), None);
    }

    #[test]
    fn settings_look_for_clears_forced_colors_on_same_frame_without_waiting_for_poll() {
        let applied = aiden_theme::apply(
            &aiden_theme::AppearanceConfig::default(),
            aiden_theme::SystemAppearance { dark: true, reduced_motion: false, high_contrast: false },
        );
        let base = aiden_feature_settings::Look::applied(&applied, applied.reduce_motion);
        let sc = rune::SystemContrast {
            window: rune::Color::BLACK,
            text: rune::Color::WHITE,
            highlight: rune::Color { r: 0.0, g: 1.0, b: 1.0, a: 1.0 },
            highlight_text: rune::Color::BLACK,
            disabled: rune::Color { r: 0.5, g: 0.5, b: 0.5, a: 1.0 },
            button: rune::Color::BLACK,
            button_text: rune::Color::WHITE,
            link: rune::Color { r: 1.0, g: 1.0, b: 0.0, a: 1.0 },
        };
        // Building from `applied` directly with `None` restores the base palette immediately,
        // whereas calling `.with_system_and_tier(None, None)` on an already forced-colors Look
        // would have stayed stale for one frame.
        let forced = base.with_system_and_tier(Some(sc), Some(rune::RenderTier::SoftwareCpu));
        assert_eq!(forced.p.background, sc.window);
        assert!(forced.p.settled_software);
        let cleared = aiden_feature_settings::Look::applied(&applied, applied.reduce_motion)
            .with_system_and_tier(None, Some(rune::RenderTier::HardwareGpu));
        assert_eq!(cleared.p.background, base.p.background);
        assert!(!cleared.p.settled_software);
    }
}
