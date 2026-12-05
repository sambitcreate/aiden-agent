//! The golden variants: {aiden light, aiden dark, monochrome dark} × UI font {12, 14, 18}, under
//! the render contract (`rust/parity/reference/RENDER_CONTRACT.json`): reduced motion on,
//! translucent sidebar off.

use aiden_theme::config::{AppearanceMode, PresetId, ReduceMotionPref, preset_variant};
use aiden_theme::{AppearanceConfig, AppliedAppearance, Scheme, SystemAppearance, apply};
use aiden_ui::{Pal, Type};

/// The theme half of a variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    AidenLight,
    AidenDark,
    MonochromeDark,
}

impl Theme {
    pub const ALL: [Theme; 3] = [Theme::AidenLight, Theme::AidenDark, Theme::MonochromeDark];

    /// The name used in reference paths.
    pub const fn as_str(self) -> &'static str {
        match self {
            Theme::AidenLight => "aiden-light",
            Theme::AidenDark => "aiden-dark",
            Theme::MonochromeDark => "monochrome-dark",
        }
    }

    pub const fn scheme(self) -> Scheme {
        match self {
            Theme::AidenLight => Scheme::Light,
            Theme::AidenDark | Theme::MonochromeDark => Scheme::Dark,
        }
    }

    pub const fn preset(self) -> PresetId {
        match self {
            Theme::AidenLight | Theme::AidenDark => PresetId::Aiden,
            Theme::MonochromeDark => PresetId::Monochrome,
        }
    }
}

/// One golden variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Variant {
    pub theme: Theme,
    pub ui_font_size: u8,
}

/// The UI font sizes the goldens cover.
pub const UI_FONT_SIZES: [u8; 3] = [12, 14, 18];

impl Variant {
    /// The default: aiden light at 14.
    pub const DEFAULT: Variant = Variant { theme: Theme::AidenLight, ui_font_size: 14 };

    /// All nine variants, theme-major.
    pub fn all() -> Vec<Variant> {
        Theme::ALL
            .iter()
            .flat_map(|&theme| UI_FONT_SIZES.iter().map(move |&ui_font_size| Variant { theme, ui_font_size }))
            .collect()
    }

    /// `aiden-light-14`.
    pub fn name(self) -> String {
        format!("{}-{}", self.theme.as_str(), self.ui_font_size)
    }

    /// Parses [`Self::name`].
    pub fn parse(name: &str) -> Option<Variant> {
        let (theme, size) = name.rsplit_once('-')?;
        let theme = Theme::ALL.into_iter().find(|t| t.as_str() == theme)?;
        let ui_font_size = size.parse().ok().filter(|s| UI_FONT_SIZES.contains(s))?;
        Some(Variant { theme, ui_font_size })
    }

    /// The appearance config the reference shots seed into `localStorage`.
    pub fn config(self) -> AppearanceConfig {
        let scheme = self.theme.scheme();
        let mut config = AppearanceConfig {
            mode: match scheme {
                Scheme::Light => AppearanceMode::Light,
                Scheme::Dark => AppearanceMode::Dark,
            },
            reduce_motion: ReduceMotionPref::On,
            ui_font_size: f64::from(self.ui_font_size),
            ..AppearanceConfig::default()
        };
        let mut variant = preset_variant(self.theme.preset(), scheme);
        variant.translucent_sidebar = false;
        match scheme {
            Scheme::Light => config.light = variant,
            Scheme::Dark => config.dark = variant,
        }
        config
    }

    /// The applied appearance.
    pub fn applied(self) -> AppliedAppearance {
        let dark = self.theme.scheme() == Scheme::Dark;
        apply(&self.config(), SystemAppearance { dark, high_contrast: false, reduced_motion: true })
    }

    /// Whether the window is dark.
    pub fn dark(self) -> bool {
        self.theme.scheme() == Scheme::Dark
    }

    /// The palette and type scale.
    pub fn kit(self) -> (Pal, Type) {
        let applied = self.applied();
        (Pal::new(&applied), Type::of(&applied))
    }
}
