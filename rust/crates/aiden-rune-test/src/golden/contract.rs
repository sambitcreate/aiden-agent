//! The golden render contract (master plan 5.4): `rust/parity/reference/RENDER_CONTRACT.json`,
//! read by both `rust/tools/reference-shots` and this crate, and the variant directory names the
//! reference shots write.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;

use crate::RENDER_SCALE;

/// The contract's path.
pub fn contract_path() -> PathBuf {
    crate::repo_root().join("rust/parity/reference/RENDER_CONTRACT.json")
}

/// A colour scheme. Monochrome dark shares the dark base, so two schemes cover every theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    Light,
    Dark,
}

impl Scheme {
    /// Whether this is the dark scheme.
    pub fn dark(self) -> bool {
        self == Self::Dark
    }

    /// The Aiden theme of this scheme in the contract (`aiden-light`, `aiden-dark`).
    pub fn aiden_theme(self) -> &'static str {
        if self.dark() { "aiden-dark" } else { "aiden-light" }
    }
}

impl From<bool> for Scheme {
    /// `true` is dark, as `Harness::mount`'s `dark` argument.
    fn from(dark: bool) -> Self {
        if dark { Self::Dark } else { Self::Light }
    }
}

/// One theme the reference shots capture.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct ContractTheme {
    /// `aiden-light`, `aiden-dark`, `monochrome-dark`.
    pub name: String,
    /// `light` or `dark`.
    pub mode: String,
    /// The appearance preset.
    pub preset: String,
}

/// The contract viewport, in CSS px (Rune points).
#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize)]
pub struct ContractViewport {
    pub width: f32,
    pub height: f32,
}

/// The reference file names.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct ContractFiles {
    pub png: String,
    pub rects: String,
    pub tree: String,
}

/// `RENDER_CONTRACT.json`.
#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderContract {
    pub version: u32,
    /// Playwright's `deviceScaleFactor`; equals [`RENDER_SCALE`].
    pub device_scale_factor: f32,
    /// Opaque base per theme (`#rrggbb`), painted under every story on both sides.
    pub base: BTreeMap<String, String>,
    pub translucent_sidebar: bool,
    pub reduced_motion: bool,
    pub settled: bool,
    pub viewport: ContractViewport,
    /// The width every sink case is pinned to.
    pub case_width: f32,
    pub themes: Vec<ContractTheme>,
    pub ui_font_sizes: Vec<u32>,
    pub files: ContractFiles,
}

impl RenderContract {
    /// Parses and validates a contract: the scale is [`RENDER_SCALE`], every theme has a base
    /// that parses as a colour, the sidebar is opaque and motion is reduced and settled.
    pub fn parse(text: &str) -> Result<Self, String> {
        let contract: Self = serde_json::from_str(text).map_err(|e| format!("render contract: {e}"))?;
        if contract.version != 1 {
            return Err(format!("render contract: version {} (expected 1)", contract.version));
        }
        if (contract.device_scale_factor - RENDER_SCALE).abs() > f32::EPSILON {
            return Err(format!(
                "render contract: deviceScaleFactor {} differs from the harness RENDER_SCALE {RENDER_SCALE}",
                contract.device_scale_factor
            ));
        }
        if contract.translucent_sidebar || !contract.reduced_motion || !contract.settled {
            return Err("render contract: goldens need an opaque sidebar and settled, reduced motion".to_owned());
        }
        for theme in &contract.themes {
            let base =
                contract.base.get(&theme.name).ok_or_else(|| format!("render contract: no base for {}", theme.name))?;
            if rune::color::hex(base).is_none_or(|c| c.a < 1.0) {
                return Err(format!("render contract: base {base} of {} is not an opaque #rrggbb", theme.name));
            }
        }
        for scheme in [Scheme::Light, Scheme::Dark] {
            if !contract.base.contains_key(scheme.aiden_theme()) {
                return Err(format!("render contract: no base for {}", scheme.aiden_theme()));
            }
        }
        Ok(contract)
    }

    /// Reads and validates the checked-in contract.
    pub fn load() -> Result<Self, String> {
        let path = contract_path();
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::parse(&text)
    }

    /// The opaque base of a theme as `#rrggbb`.
    pub fn base_hex(&self, theme: &str) -> Option<&str> {
        self.base.get(theme).map(String::as_str)
    }

    /// The opaque base of a scheme's Aiden theme (`#f6f7f9` light, `#181b21` dark).
    pub fn base_color(&self, scheme: Scheme) -> rune::Color {
        // `parse` proved both Aiden bases exist and parse.
        self.base_hex(scheme.aiden_theme()).and_then(rune::color::hex).unwrap_or(rune::Color::TRANSPARENT)
    }
}

/// The checked-in contract, read once. Panics with the reason when it is missing or invalid:
/// every golden depends on it.
pub fn contract() -> &'static RenderContract {
    static CONTRACT: OnceLock<RenderContract> = OnceLock::new();
    CONTRACT.get_or_init(|| RenderContract::load().unwrap_or_else(|e| panic!("{e}")))
}

/// The scheme's opaque base (`#f6f7f9` light, `#181b21` dark, also monochrome dark). Golden views
/// fill their root with it: Rune's offscreen clear colour is the app root's fill
/// ([`rune::Runtime::clear_color`]), so the contract base reaches every render through
/// [`crate::Harness::mount_golden`].
pub fn base(dark: bool) -> rune::Color {
    contract().base_color(dark.into())
}

/// A reference variant directory name for an Aiden theme: `aiden-light-14`, or with a window
/// size `aiden-dark-14-1280x800` (the names `rust/tools/reference-shots` writes).
pub fn variant_name(dark: bool, font: u32, size: Option<(u32, u32)>) -> String {
    variant_for(Scheme::from(dark).aiden_theme(), font, size)
}

/// A reference variant directory name for any contract theme (`monochrome-dark-12`, …).
pub fn variant_for(theme: &str, font: u32, size: Option<(u32, u32)>) -> String {
    match size {
        Some((w, h)) => format!("{theme}-{font}-{w}x{h}"),
        None => format!("{theme}-{font}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checked_in_contract_parses_at_the_harness_scale() {
        let c = RenderContract::load().unwrap();
        assert_eq!(c.device_scale_factor, RENDER_SCALE);
        assert_eq!(c.base_hex("aiden-light"), Some("#f6f7f9"));
        assert_eq!(c.base_hex("aiden-dark"), Some("#181b21"));
        assert_eq!(c.base_hex("monochrome-dark"), Some("#181b21"));
        assert_eq!(c.base_color(Scheme::Light).hex(), "#f6f7f9ff");
        assert_eq!(c.base_color(Scheme::Dark).hex(), "#181b21ff");
        assert_eq!(c.ui_font_sizes, [12, 14, 18]);
        assert_eq!(c.files.png, "reference.png");
        assert_eq!(contract().case_width, c.case_width);
    }

    fn with(field: &str, value: &str) -> String {
        let mut v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(contract_path()).unwrap()).unwrap();
        let mut target = &mut v;
        let mut parts = field.split('.').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                target[part] = serde_json::from_str(value).unwrap();
                break;
            }
            target = &mut target[part];
        }
        v.to_string()
    }

    #[test]
    fn a_contract_at_another_scale_or_with_a_translucent_base_is_rejected() {
        let err = RenderContract::parse(&with("deviceScaleFactor", "1")).unwrap_err();
        assert!(err.contains("RENDER_SCALE"), "{err}");
        let err = RenderContract::parse(&with("base.aiden-dark", "\"#181b2180\"")).unwrap_err();
        assert!(err.contains("not an opaque"), "{err}");
        let err = RenderContract::parse(&with("translucentSidebar", "true")).unwrap_err();
        assert!(err.contains("opaque sidebar"), "{err}");
        assert!(RenderContract::parse("{}").is_err());
    }

    #[test]
    fn variant_names_match_the_reference_shot_directories() {
        assert_eq!(variant_name(false, 14, None), "aiden-light-14");
        assert_eq!(variant_name(true, 14, Some((1280, 800))), "aiden-dark-14-1280x800");
        assert_eq!(variant_name(false, 12, Some((600, 800))), "aiden-light-12-600x800");
        assert_eq!(variant_for("monochrome-dark", 18, None), "monochrome-dark-18");
        assert_eq!(base(true).hex(), "#181b21ff");
        assert_eq!(base(false).hex(), "#f6f7f9ff");
        // Every name the contract implies exists for a captured design story.
        let c = RenderContract::load().unwrap();
        for theme in &c.themes {
            for font in &c.ui_font_sizes {
                let dir = crate::golden::reference_dir("design", "badge", &variant_for(&theme.name, *font, None));
                assert!(dir.join(&c.files.png).is_file(), "{} has no reference.png", dir.display());
            }
        }
    }

    #[test]
    fn a_bool_is_a_scheme() {
        assert_eq!(Scheme::from(true), Scheme::Dark);
        assert_eq!(Scheme::from(false).aiden_theme(), "aiden-light");
    }
}
