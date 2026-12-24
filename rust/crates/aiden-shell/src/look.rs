//! The shell's look: palette, type, motion and the host's chrome rules (D23, D24).

use aiden_shared::window_chrome::WindowChrome;
use aiden_theme::Scheme;
use aiden_ui::platform::{self, Host};
use aiden_ui::{Motion, Pal, Type};
use rune::El;

/// The top band every column shares (`h-13`): the window drag region, the sidebar's toggle row
/// and the chat header.
pub const HEADER_BAND: f32 = 52.0;
/// Room for the leading cluster's buttons (toggle, back, forward).
pub const LEADING_CLUSTER_WIDTH: f32 = 88.0;
/// Extra width for the Linux Aiden-drawn main menu button (28 pt button + 2 pt gap).
pub const MAIN_MENU_WIDTH: f32 = 30.0;
/// Width reserved at the right edge of the 52 pt header band for Aiden-drawn Linux window controls.
pub const WINDOW_CONTROLS_RESERVE: f32 = 120.0;
/// The Linux sidebar's backdrop blur (`.glass-surface`), drawn over an opaque fill.
pub const SIDEBAR_BLUR: f32 = 12.0;

/// TS `leadingClusterOffset`: past the macOS traffic lights, or the window edge elsewhere.
pub fn leading_cluster_offset(host: Host) -> f32 {
    if host == Host::MacOs { 90.0 } else { 12.0 }
}

/// Leading cluster offset for a resolved [`WindowChrome`].
pub fn leading_cluster_offset_for(chrome: WindowChrome) -> f32 {
    if chrome == WindowChrome::Mac { 90.0 } else { 12.0 }
}

/// TS `collapsedHeaderInset`: the header's left padding while the sidebar is collapsed, clear of
/// the traffic lights and the leading cluster.
pub fn collapsed_header_inset(host: Host) -> f32 {
    leading_cluster_offset(host) + LEADING_CLUSTER_WIDTH + 12.0
}

/// Collapsed header left inset for a resolved [`WindowChrome`], accounting for the Linux `Main menu`
/// button when `chrome == WindowChrome::Aiden`.
pub fn collapsed_header_inset_for(chrome: WindowChrome) -> f32 {
    collapsed_header_inset_with_menu(chrome, chrome == WindowChrome::Aiden)
}

/// Collapsed header left inset for `chrome` with an explicit `has_menu_button` flag (`#1079`,
/// e.g. tiling window managers such as Hyprland with system chrome + in-bar ☰ menu button).
pub fn collapsed_header_inset_with_menu(chrome: WindowChrome, has_menu_button: bool) -> f32 {
    let extra = if has_menu_button { MAIN_MENU_WIDTH } else { 0.0 };
    leading_cluster_offset_for(chrome) + LEADING_CLUSTER_WIDTH + extra + 12.0
}

/// Extra right padding for the top-right header when Aiden draws its own Linux window controls.
pub fn window_controls_inset(chrome: WindowChrome, full_screen: bool) -> f32 {
    if chrome == WindowChrome::Aiden && !full_screen { WINDOW_CONTROLS_RESERVE } else { 0.0 }
}

/// Everything a shell view needs to draw.
#[derive(Clone, Copy)]
pub struct Look {
    pub p: Pal,
    pub t: Type,
    pub m: Motion,
    pub host: Host,
    /// The `translucentSidebar` appearance setting (macOS only).
    pub translucent_sidebar: bool,
    pub reduced: bool,
}

impl Look {
    /// The fallback palette for `dark` at the default 14 pt UI font.
    pub fn new(dark: bool, host: Host, translucent_sidebar: bool, reduced: bool) -> Self {
        let scheme = if dark { Scheme::Dark } else { Scheme::Light };
        Self {
            p: Pal::fallback(scheme),
            t: Type::at(14.0, 12.0),
            m: Motion::new(reduced),
            host,
            translucent_sidebar,
            reduced,
        }
    }

    /// The look of the person's applied appearance (theme preset, accent, contrast, UI and code
    /// font sizes).
    pub fn applied(
        applied: &aiden_theme::AppliedAppearance,
        host: Host,
        translucent_sidebar: bool,
        reduced: bool,
    ) -> Self {
        Self { p: Pal::new(applied), t: Type::of(applied), m: Motion::new(reduced), host, translucent_sidebar, reduced }
    }

    /// The applied look when the shell has an appearance, else the fallback for `dark`.
    pub fn of(
        appearance: Option<&aiden_theme::AppliedAppearance>,
        dark: bool,
        host: Host,
        translucent_sidebar: bool,
        reduced: bool,
    ) -> Self {
        match appearance {
            Some(applied) => Self::applied(applied, host, translucent_sidebar, reduced),
            None => Self::new(dark, host, translucent_sidebar, reduced),
        }
    }

    /// Adapts this shell look for an OS forced-colors palette (`Cx::system_contrast()`) and
    /// settled rendering tier (`Cx::render_tier()`).
    #[must_use]
    pub fn with_system_and_tier(
        mut self,
        system_contrast: Option<rune::SystemContrast>,
        render_tier: Option<rune::RenderTier>,
    ) -> Self {
        self.p = self.p.with_system_contrast(system_contrast).with_render_tier(render_tier);
        self
    }

    pub fn mac(&self) -> bool {
        self.host == Host::MacOs
    }
}

/// The sidebar's surface: the system sidebar material only on macOS with `translucentSidebar`;
/// otherwise an opaque semantic sidebar fill (no persistent `.backdrop_blur` on Linux/macOS).
pub fn sidebar_surface(e: El, look: &Look) -> El {
    let e = e.role("group").description_static(crate::focus_regions::AREA_HINT);
    match platform::sidebar_material(look.host, look.translucent_sidebar) {
        Some(material) => e.system_material(material),
        None => e.fill(aiden_ui::components::button::opaque_over(look.p.sidebar, look.p.window_base)),
    }
}
