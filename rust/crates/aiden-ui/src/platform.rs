//! Platform rendering rules (D24) and Wave 5B (`W5B-4`) render-tier / experimental text-renderer
//! configuration:
//! - Linux draws text like Chromium on Linux (`FontSmoothing::WindfoilChromium`);
//! - macOS maps the `fontSmoothing` setting to CoreText's `Off`/`On` by default;
//! - an opt-in dev/experimental selector ([`TextRendererPref`]) allows testing Rune's Windfoil
//!   text rasterizers without changing any default behavior or making network requests;
//! - [`settled_software`] identifies settled CPU/software-GPU fallback tiers so views skip
//!   blurred shadows and word/edge fade masks on CPU fallback.

use rune::RenderTier;
use rune::text::FontSmoothing;

/// Opt-in environment variable selecting an experimental Windfoil text renderer (`W5B-4`).
///
/// Unset or `"default"` preserves exact platform defaults.
pub const EXPERIMENTAL_TEXT_RENDERER_ENV: &str = "AIDEN_EXPERIMENTAL_TEXT_RENDERER";

/// Opt-in environment variable exposing the experimental text-renderer selector in Settings →
/// Appearance (`"1"` or `"true"`). Hidden by default so production and parity UI are unchanged.
pub const DEV_TEXT_RENDERER_UI_ENV: &str = "AIDEN_DEV_TEXT_RENDERER";

/// A desktop host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    MacOs,
    Linux,
    Windows,
}

impl Host {
    /// The host this binary was built for.
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Host::MacOs
        } else if cfg!(target_os = "windows") {
            Host::Windows
        } else {
            Host::Linux
        }
    }
}

/// Returns `true` when `Cx::render_tier()` has settled on a software-backed tier
/// ([`RenderTier::SoftwareCpu`] or [`RenderTier::SoftwareGpu`]).
///
/// Returns `false` while probing / during unresolved CPU-first startup (`None`) and on
/// [`RenderTier::HardwareGpu`], so hardware-accelerated and headless frames keep full visual
/// fidelity.
#[inline]
#[must_use]
pub const fn settled_software(tier: Option<RenderTier>) -> bool {
    matches!(tier, Some(RenderTier::SoftwareCpu | RenderTier::SoftwareGpu))
}

/// Optional dev/experimental text renderer selector (`W5B-4`).
///
/// Defaults to [`Self::Default`], which delegates verbatim to [`font_smoothing`]. Opting into a
/// Windfoil variant routes through `Tx::set_font_smoothing` with zero network activity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextRendererPref {
    /// Platform default (`CoreText` on macOS, `WindfoilChromium` on Linux, `DirectWrite` on Windows).
    #[default]
    Default,
    /// Experimental Windfoil outline/GPU-mask rasterizer with CoreText weight.
    Windfoil,
    /// Experimental Windfoil outline/GPU-mask rasterizer with Chromium weight.
    WindfoilChromium,
    /// Experimental Windfoil subpixel RGB coverage.
    WindfoilRgb,
}

impl TextRendererPref {
    /// All choices in display order.
    pub const ALL: [Self; 4] = [Self::Default, Self::Windfoil, Self::WindfoilChromium, Self::WindfoilRgb];

    /// Stable string value for env vars and Settings radio keys.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Windfoil => "windfoil",
            Self::WindfoilChromium => "windfoil-chromium",
            Self::WindfoilRgb => "windfoil-rgb",
        }
    }

    /// Human-readable label for the optional dev/experimental selector.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Windfoil => "Windfoil",
            Self::WindfoilChromium => "Windfoil Chromium",
            Self::WindfoilRgb => "Windfoil RGB",
        }
    }

    /// Parses a string selector (case-insensitive). Returns `None` for unrecognized values.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "default" | "system" | "off" | "platform" => Some(Self::Default),
            "windfoil" => Some(Self::Windfoil),
            "windfoil-chromium" | "windfoil_chromium" | "windfoilchromium" => Some(Self::WindfoilChromium),
            "windfoil-rgb" | "windfoil_rgb" | "windfoilrgb" => Some(Self::WindfoilRgb),
            _ => None,
        }
    }

    /// Resolves an optional environment-variable value (`EnvSnapshot::get(EXPERIMENTAL_TEXT_RENDERER_ENV)`),
    /// defaulting to [`Self::Default`] when unset or invalid.
    #[must_use]
    pub fn from_env_value(value: Option<&str>) -> Self {
        value.and_then(Self::parse).unwrap_or(Self::Default)
    }
}

/// Whether the optional dev/experimental Windfoil text-renderer UI should be shown in Settings →
/// Appearance. Always `false` unless explicitly opted into via [`DEV_TEXT_RENDERER_UI_ENV`] or
/// a non-default [`EXPERIMENTAL_TEXT_RENDERER_ENV`] in the launch `EnvSnapshot`.
///
/// Intentionally env-gated rather than `cfg!(debug_assertions)`-only so local Windfoil evaluation
/// works on release binaries as well while staying hidden, default-off, and zero-network unless
/// explicitly opted in at launch.
#[must_use]
pub fn experimental_text_renderer_ui_enabled(renderer_env: Option<&str>, ui_flag_env: Option<&str>) -> bool {
    if TextRendererPref::from_env_value(renderer_env) != TextRendererPref::Default {
        return true;
    }
    ui_flag_env.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}

/// The text smoothing for a host and the `fontSmoothing` appearance setting.
///
/// On macOS `fontSmoothing: true` is Chromium's `-webkit-font-smoothing: antialiased` (Rune `Off`)
/// and `false` is subpixel-style smoothing (Rune `On`). Elsewhere the setting has no effect.
pub fn font_smoothing(host: Host, setting: bool) -> FontSmoothing {
    match host {
        Host::MacOs if setting => FontSmoothing::Off,
        Host::MacOs => FontSmoothing::On,
        Host::Linux => FontSmoothing::WindfoilChromium,
        Host::Windows => FontSmoothing::DirectWrite,
    }
}

/// What every window of the app launches with: the host's text at the default `fontSmoothing: true`.
/// Rune's own default on macOS is the heavier `On`, so each `rune::App` and overlay asks for this.
#[must_use]
pub fn launch_font_smoothing() -> FontSmoothing {
    font_smoothing(Host::current(), true)
}

/// Resolves [`FontSmoothing`] with an optional dev/experimental [`TextRendererPref`] override.
///
/// [`TextRendererPref::Default`] returns the exact output of [`font_smoothing`].
#[must_use]
pub fn font_smoothing_with_override(host: Host, setting: bool, override_pref: TextRendererPref) -> FontSmoothing {
    match override_pref {
        TextRendererPref::Default => font_smoothing(host, setting),
        TextRendererPref::Windfoil => FontSmoothing::Windfoil,
        TextRendererPref::WindfoilChromium => FontSmoothing::WindfoilChromium,
        TextRendererPref::WindfoilRgb => FontSmoothing::WindfoilRgb,
    }
}

/// Whether the sidebar draws the system sidebar material.
pub fn sidebar_material(host: Host, translucent_sidebar: bool) -> Option<rune::SystemMaterial> {
    (host == Host::MacOs && translucent_sidebar).then_some(rune::SystemMaterial::Sidebar)
}

#[cfg(test)]
mod tests {
    use rune::RenderTier;
    use rune::text::FontSmoothing;

    use super::{
        Host, TextRendererPref, experimental_text_renderer_ui_enabled, font_smoothing, font_smoothing_with_override,
        settled_software,
    };

    #[test]
    fn settled_software_triggers_only_on_settled_cpu_or_software_gpu() {
        assert!(!settled_software(None), "probing/pending must not trigger software fallback");
        assert!(!settled_software(Some(RenderTier::HardwareGpu)));
        assert!(settled_software(Some(RenderTier::SoftwareCpu)));
        assert!(settled_software(Some(RenderTier::SoftwareGpu)));
    }

    #[test]
    fn windfoil_selector_defaults_to_platform_behavior_and_maps_opt_in_variants() {
        assert_eq!(TextRendererPref::default(), TextRendererPref::Default);
        assert_eq!(
            font_smoothing_with_override(Host::MacOs, true, TextRendererPref::Default),
            font_smoothing(Host::MacOs, true)
        );
        assert_eq!(
            font_smoothing_with_override(Host::MacOs, false, TextRendererPref::Default),
            font_smoothing(Host::MacOs, false)
        );
        assert_eq!(
            font_smoothing_with_override(Host::Linux, true, TextRendererPref::Default),
            FontSmoothing::WindfoilChromium
        );
        assert_eq!(
            font_smoothing_with_override(Host::MacOs, true, TextRendererPref::Windfoil),
            FontSmoothing::Windfoil
        );
        assert_eq!(
            font_smoothing_with_override(Host::MacOs, true, TextRendererPref::WindfoilChromium),
            FontSmoothing::WindfoilChromium
        );
        assert_eq!(
            font_smoothing_with_override(Host::MacOs, true, TextRendererPref::WindfoilRgb),
            FontSmoothing::WindfoilRgb
        );

        for pref in TextRendererPref::ALL {
            assert_eq!(TextRendererPref::parse(pref.as_str()), Some(pref));
        }
        assert_eq!(TextRendererPref::parse("WINDFOIL-CHROMIUM"), Some(TextRendererPref::WindfoilChromium));
        assert_eq!(TextRendererPref::parse("unknown-mode"), None);
        assert_eq!(TextRendererPref::from_env_value(None), TextRendererPref::Default);
        assert_eq!(TextRendererPref::from_env_value(Some("windfoil")), TextRendererPref::Windfoil);
        assert!(!experimental_text_renderer_ui_enabled(None, None));
        assert!(!experimental_text_renderer_ui_enabled(Some("default"), Some("0")));
        assert!(experimental_text_renderer_ui_enabled(None, Some("1")));
        assert!(experimental_text_renderer_ui_enabled(Some("windfoil-rgb"), None));
    }
}
