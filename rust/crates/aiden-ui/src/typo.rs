//! `Type`: the eight `text-*` steps at the UI font size, plus code and the Settings H1
//! (design.md 2.4). Sizes and line heights come from `aiden_theme::statics::TypeScale`.

use aiden_theme::generated::{CODE_FONT_STACKS, UI_FONT_STACKS};
use aiden_theme::statics::{TextStep, TypeScale};
use rune::{Family, TextStyle};

/// OpenType features every UI text run carries.
pub const UI_FEATURES: &str = "'liga' 1, 'calt' 1, 'kern' 1";
/// Counters, timers and sizes.
pub const TABULAR: &str = "'liga' 1, 'calt' 1, 'kern' 1, 'tnum' 1";

/// CSS `font-weight` values used by `Text` (design.md 2.4).
pub mod weight {
    pub const REGULAR: f32 = 400.0;
    pub const MEDIUM: f32 = 500.0;
    pub const SEMIBOLD: f32 = 600.0;
}

fn style(step: TextStep, w: f32) -> TextStyle {
    TextStyle::new(step.size, w).lh(step.line_height).features(UI_FEATURES)
}

/// The resolved type scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Type {
    pub ui_font_size: f32,
    pub heading1: TextStyle,
    pub heading2: TextStyle,
    pub large_strong: TextStyle,
    pub regular: TextStyle,
    pub strong: TextStyle,
    /// Text in native controls (`<button>`, `<input>`, `<textarea>`): `font: inherit`
    /// (`styles.css:673`) is unlayered, so their own `text-*` classes do nothing and they take the
    /// page's font: the UI size, line height 1.5, weight 400.
    pub button: TextStyle,
    pub semibold: TextStyle,
    /// `text-strong` as a bare utility (Field labels): the size and line height of `strong` at
    /// the inherited weight (400). The utility sets no weight.
    pub strong_plain: TextStyle,
    /// `text-large-strong` as a bare utility (SettingsDisclosure and default FieldSet titles;
    /// preflight sets headings to `font-weight: inherit`): `large_strong`'s size at 400.
    pub large_plain: TextStyle,
    pub small: TextStyle,
    pub small_strong: TextStyle,
    /// `text-small-strong` as a bare utility (the class sets size and line height only):
    /// `small_strong`'s size at 400. `<Text variant="small-strong">` is `small_strong`.
    pub small_strong_plain: TextStyle,
    pub mini: TextStyle,
    pub code: TextStyle,
    /// Settings group titles: `--text-strong` at 600.
    pub settings_group: TextStyle,
    /// Settings page H1: `clamp(20, s·1.85, 32)`, line height 1.25, tracking −0.025em, 600.
    pub settings_h1: TextStyle,
}

impl Type {
    /// The scale at a UI font size (12–18) and code font size (10–18).
    pub fn at(ui_font_size: f32, code_font_size: f32) -> Self {
        let s = TypeScale::at(ui_font_size);
        let h1 = (ui_font_size * 1.85).clamp(20.0, 32.0);
        Self {
            ui_font_size,
            heading1: style(s.heading1, weight::SEMIBOLD),
            heading2: style(s.heading2, weight::SEMIBOLD),
            large_strong: style(s.large_strong, weight::MEDIUM),
            regular: style(s.regular, weight::REGULAR),
            strong: style(s.strong, weight::MEDIUM),
            button: style(s.regular, weight::REGULAR).lh(ui_font_size * 1.5),
            semibold: style(s.strong, weight::SEMIBOLD),
            strong_plain: style(s.strong, weight::REGULAR),
            large_plain: style(s.large_strong, weight::REGULAR),
            small: style(s.small, weight::REGULAR),
            small_strong: style(s.small_strong, weight::MEDIUM),
            small_strong_plain: style(s.small_strong, weight::REGULAR),
            mini: style(s.mini, weight::REGULAR),
            code: TextStyle::new(code_font_size, weight::REGULAR).mono(),
            settings_group: style(s.strong, weight::SEMIBOLD),
            settings_h1: TextStyle::new(h1, weight::SEMIBOLD).lh(h1 * 1.25).tracking(-0.025 * h1),
        }
    }

    /// The scale of an applied appearance, in its UI and code font families.
    pub fn of(applied: &aiden_theme::AppliedAppearance) -> Self {
        Self::sized(applied, applied.ui_font_size())
    }

    /// `applied`'s fonts at another interface size, for a window that caps it.
    pub fn sized(applied: &aiden_theme::AppliedAppearance, ui_font_size: f32) -> Self {
        Self::at(ui_font_size, applied.code_font_size())
            .with_families(ui_family(applied.ui_font_family), code_family(applied.code_font_family))
    }

    /// Every UI style in `ui`, and code in `code`.
    pub fn with_families(mut self, ui: Family, code: Family) -> Self {
        for s in [
            &mut self.heading1,
            &mut self.heading2,
            &mut self.large_strong,
            &mut self.regular,
            &mut self.strong,
            &mut self.button,
            &mut self.semibold,
            &mut self.strong_plain,
            &mut self.large_plain,
            &mut self.small,
            &mut self.small_strong,
            &mut self.small_strong_plain,
            &mut self.mini,
            &mut self.settings_group,
            &mut self.settings_h1,
        ] {
            s.family = ui;
        }
        self.code.family = code;
        self
    }
}

/// `--font-ui-family` as a Rune family. The system stack (`-apple-system, …`) is the app's sans
/// slot; the rounded and humanist stacks name their faces, falling back to the sans slot as the
/// CSS stack falls back to the system font.
pub fn ui_family(stack: &str) -> Family {
    if stack == UI_FONT_STACKS[1] {
        Family::Named("SF Pro Rounded")
    } else if stack == UI_FONT_STACKS[2] {
        Family::Named("Avenir Next, Avenir")
    } else {
        Family::Sans
    }
}

/// The families behind `Family::Sans` and `Family::Mono` in every window (`AppSpec::families`).
/// Rune's own mono slot is SF Mono; the default `--font-code-family` draws in Menlo on macOS, see
/// [`code_family`], and inline code can only name the slot.
pub const FONT_SLOTS: (&str, &str) =
    if cfg!(target_os = "macos") { ("Inter", "Menlo, Monaco, Consolas") } else { ("Inter", "ui-monospace") };

/// `--font-code-family` as a Rune family.
pub fn code_family(stack: &str) -> Family {
    if stack == CODE_FONT_STACKS[0] {
        // Chromium implements neither `ui-monospace` nor macOS's hidden SF Mono, so Electron draws
        // this stack in Menlo. Rune would find SF Mono by the name `SFMono-Regular`.
        Family::Named("Menlo, Monaco, Consolas")
    } else if stack == CODE_FONT_STACKS[1] {
        Family::Named("Menlo, Monaco, Courier New")
    } else if stack == CODE_FONT_STACKS[2] {
        Family::Named("Monaco, Menlo, Courier New")
    } else {
        Family::Mono
    }
}
