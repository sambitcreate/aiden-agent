//! Native adapters for Aiden's live `renderer/styles.css` tokens.
use rune::{Color, TextStyle};
use rune_kit::{Elevation, Kit, Radius, StateColors};
use std::sync::OnceLock;

pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const SPACE_XL: f32 = 24.0;
pub const RADIUS_CARD: f32 = 12.0;
pub const RADIUS_BUTTON: f32 = 16.0;
pub const RADIUS_COMPOSER: f32 = 40.0;
pub const CHAT_WIDTH: f32 = 832.0;
// Aiden's 52rem outer chat column contains the paired 6rem dock gutters.
pub const CHAT_GUTTER: f32 = 96.0;
pub const SIDEBAR_WIDTH: f32 = 272.0;
pub const COMPOSER_PADDING: f32 = 10.0;
pub const COMPOSER_INPUT_HEIGHT: f32 = 64.0;
pub const COMPOSER_ACTION_HEIGHT: f32 = 32.0;
pub const CHAT_FOOTER_INSET: f32 = 20.0;
pub const CHAT_HEADER_HEIGHT: f32 = 52.0;
pub const CHAT_HEADER_INSET: f32 = 28.0;
pub const CHAT_MODEL_WIDTH: f32 = 240.0;
pub const RADIUS_MESSAGE: f32 = 16.0;
pub const EDITOR: TextStyle = TextStyle::new(14.0, 400.0).lh(21.0);
// renderer/components/markdown.tsx: UI base + 1px, line-height 1.56.
pub const TRANSCRIPT: TextStyle = TextStyle::new(15.0, 400.0).lh(23.4);
pub const BODY: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);
pub const CAPTION: TextStyle = TextStyle::new(12.0, 400.0).lh(16.0);
pub const HEADING: TextStyle = TextStyle::new(24.0, 500.0).lh(32.0);
pub const SUBHEADING: TextStyle = TextStyle::new(18.0, 500.0).lh(24.0);
// Frozen onboarding headings resolve text-heading2 to 18px semibold with a24px line box.
pub const ONBOARDING_HEADING: TextStyle = TextStyle::new(18.0, 600.0).lh(24.0);
pub const ONBOARDING_PROGRESS: TextStyle = TextStyle::new(12.0, 600.0).lh(16.0);
pub const ONBOARDING_STEP_NUMBER: TextStyle = TextStyle::new(10.0, 600.0).lh(14.0);
pub const ONBOARDING_SIDE_COPY: TextStyle = TextStyle::new(12.0, 400.0).lh(20.0);
pub const ONBOARDING_ACTION: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);
pub const ONBOARDING_ACTION_HEIGHT: f32 = 32.0;
pub const ONBOARDING_LABEL_HEIGHT: f32 = 21.0;
pub const ONBOARDING_INPUT_HEIGHT: f32 = 40.0;
pub const ONBOARDING_SIDE_INSET: f32 = 20.0;
pub const ONBOARDING_SIDE_TOP: f32 = 28.0;

fn hex(value: &str) -> Color {
    rune::color::hex(value).expect("valid Aiden theme token")
}

pub fn kit(dark: bool) -> &'static Kit {
    static LIGHT: OnceLock<Kit> = OnceLock::new();
    static DARK: OnceLock<Kit> = OnceLock::new();
    (if dark { &DARK } else { &LIGHT }).get_or_init(|| build(dark))
}

fn build(dark: bool) -> Kit {
    let mut k = Kit::neutral(dark);
    let bg = hex(if dark { "#181B21" } else { "#F6F7F9" });
    let sidebar = hex(if dark { "#20242C" } else { "#EEF0F3" });
    let raised = hex(if dark { "#292E37" } else { "#FFFFFF" });
    let ink = hex(if dark { "#D1D4DA" } else { "#3D3F41" });
    let muted = hex(if dark { "#B0B7C0" } else { "#535862" });
    let faint = hex(if dark { "#A9B2BB" } else { "#585D69" });
    let accent = hex(if dark { "#3E97F6" } else { "#006AD6" });
    let accent_text = hex(if dark { "#6AAFF8" } else { "#0060C3" });
    let control = ink.alpha(if dark { 0.094 } else { 0.084 });
    let input = ink.alpha(if dark { 0.056 } else { 0.051 });
    let separator = ink.alpha(if dark { 0.097 } else { 0.087 });
    let field = ink.alpha(if dark { 0.162 } else { 0.144 });
    let c = &mut k.c;
    c.page = bg;
    c.bg_base = raised;
    c.bg_deep = sidebar;
    c.layer_01 = sidebar;
    c.layer_02 = input;
    c.layer_03 = control;
    c.layer_04 = control;
    c.bg_button_neutral = control;
    c.bg_accent = accent;
    c.bg_contrast = ink;
    c.bg_icon_button_contrast = hex(if dark { "#3177C2" } else { "#006AD6" });
    c.text_base = ink;
    c.text_strong = ink;
    c.std_text = ink;
    c.text_muted = muted;
    c.text_weak = muted;
    c.text_faint = faint;
    c.text_accent = accent_text;
    c.icon_accent = accent_text;
    c.icon_base = ink;
    c.icon_muted = muted;
    c.icon_faint = faint;
    c.icon_weaker = faint;
    c.text_contrast = bg;
    c.text_inverse = bg;
    c.icon_contrast = bg;
    c.submit_fg = Color::WHITE;
    c.submit_icon = Color::WHITE;
    c.border_muted = separator;
    c.border_base = field;
    c.border_strong = field;
    c.border_focus = ink;
    c.border_active = ink;
    c.std_border = field;
    c.border_weak = separator;
    c.border_hover = field;
    c.hover = ink.alpha(if dark { 0.059 } else { 0.053 });
    c.pressed = ink.alpha(if dark { 0.139 } else { 0.129 });
    c.surface_base = input;
    c.surface_weak = input;
    c.surface_hover = c.hover;
    c.surface_raised = raised;
    c.surface_raised_base = raised;
    c.surface_float = raised;
    let status = |fg: &str, tint: Color| StateColors {
        bg: tint.alpha(0.08),
        fg: hex(fg),
        border: Color::TRANSPARENT,
        icon: hex(fg),
    };
    c.success = status(
        if dark { "#6AD29C" } else { "#266036" },
        hex(if dark { "#32D17A" } else { "#1A7130" }),
    );
    c.warning = status(
        if dark { "#EFBD61" } else { "#704F1A" },
        hex(if dark { "#FFB020" } else { "#8B5705" }),
    );
    c.danger = status(
        if dark { "#EFA3A1" } else { "#8C3631" },
        hex(if dark { "#FF8883" } else { "#B63129" }),
    );
    c.info = status(if dark { "#71ACEC" } else { "#155BA2" }, accent);
    k.ty.ui = BODY;
    k.ty.ui_medium = TextStyle {
        weight: 500.0,
        ..BODY
    };
    k.ty.ui_compact = BODY;
    k.ty.body = BODY;
    k.ty.body_medium = k.ty.ui_medium;
    k.ty.small = CAPTION;
    k.ty.small_medium = TextStyle {
        weight: 500.0,
        ..CAPTION
    };
    k.ty.text_small = BODY;
    k.ty.text_small_medium = k.ty.ui_medium;
    k.ty.text_xsmall = CAPTION;
    k.ty.text_xsmall_medium = k.ty.small_medium;
    k.ty.mono = TextStyle::new(12.0, 400.0).mono().lh(18.0);
    k.radius = Radius {
        xs: 4.0,
        sm: 8.0,
        md: RADIUS_BUTTON,
        lg: RADIUS_BUTTON,
        xl: RADIUS_BUTTON,
    };
    // Aiden's navigation/actions are flat. Native fields use the separate input adapter.
    k.elevation = Elevation::default();
    k.blend_over = None;
    k
}

/// Focused text entry keeps the same edge and uses its caret/selection for focus.
pub fn input_kit(base: &Kit) -> Kit {
    let mut k = base.clone();
    k.c.bg_base = base.c.layer_02;
    k.c.border_focus = Color::TRANSPARENT;
    k.c.white = Color::TRANSPARENT;
    k.elevation = Elevation::default();
    k.radius.md = RADIUS_CARD;
    k
}

pub fn selection(k: &Kit) -> Color {
    k.c.bg_accent.alpha(if k.dark { 0.18 } else { 0.12 })
}

/// The chat action uses Aiden's solid accent pairs, without Rune's native sheen.
pub fn chat_action_kit(base: &Kit) -> Kit {
    let mut k = base.clone();
    k.c.bg_icon_button_contrast = hex(if k.dark { "#3177C2" } else { "#006AD6" });
    k.c.submit_highlight = Color::TRANSPARENT;
    k.c.submit_hover = hex(if k.dark { "#2C6BAF" } else { "#0063C7" });
    k.c.contrast_pressed = hex(if k.dark { "#28629F" } else { "#005BB8" });
    k
}

pub fn composer_surface(e: rune::El, k: &Kit) -> rune::El {
    e.fill(k.c.bg_base)
        .radius(RADIUS_COMPOSER)
        .continuous_corners()
        .shadow(
            2.0,
            8.0,
            Color::BLACK.alpha(if k.dark { 0.45 } else { 0.12 }),
        )
}

pub fn action_surface(e: rune::El) -> rune::El {
    e.radius(RADIUS_BUTTON).continuous_corners()
}

pub fn onboarding_surface(e: rune::El, k: &Kit) -> rune::El {
    e.box_shadow(rune::Shadow {
        y: if k.dark { 22.0 } else { 20.0 },
        blur: if k.dark { 48.0 } else { 44.0 },
        spread: -10.0,
        color: Color::BLACK.alpha(if k.dark { 0.78 } else { 0.38 }),
        ..Default::default()
    })
}

/// Preserve the TextArea wrapper's theme mapping when composing the native editor.
pub fn editor_rich_style(k: &Kit) -> rune::RichStyle {
    rune::RichStyle {
        link: k.c.text_accent,
        code_fg: None,
        code_bg: k.c.layer_03,
        code_block_bg: k.c.layer_02,
        quote_bar: k.c.border_strong,
        marker: Some(k.c.text_muted),
    }
}
