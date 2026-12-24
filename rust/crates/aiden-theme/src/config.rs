//! Ports renderer/shared/appearance.ts (types, label maps, defaults, `getPresetVariant`).
//!
//! The appearance model, 1:1 with `AppearanceConfig` / `ThemeVariantConfig`. Values keep the TS
//! wire spellings through `as_str`/`parse`, and `to_value` writes the TS key order so
//! `JSON.stringify` output (through `aiden-json`) is byte-identical.

use aiden_json::{Object, Value};

use crate::generated::{CHAT_WIDTHS, PRESETS};
use crate::tokens::Preset;

macro_rules! wire_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident = $wire:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name { $($(#[$vmeta])* $variant),+ }

        impl $name {
            /// Every value, in the TS union's order.
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            /// The TS string.
            pub const fn as_str(self) -> &'static str {
                match self { $($name::$variant => $wire),+ }
            }

            /// The value a TS string names (`isX(value)` in the TS source).
            pub fn parse(value: &str) -> Option<Self> {
                match value { $($wire => Some($name::$variant),)+ _ => None }
            }

            /// [`Self::parse`] over a JSON value: `None` unless it is one of the strings.
            pub fn from_value(value: Option<&Value>) -> Option<Self> {
                value.and_then(Value::as_str).and_then(Self::parse)
            }
        }
    };
}

wire_enum!(
    /// `AppearanceMode`.
    AppearanceMode { System = "system", Light = "light", Dark = "dark" }
);
wire_enum!(
    /// `AppearanceScheme`.
    Scheme { Light = "light", Dark = "dark" }
);
wire_enum!(
    /// `ThemePresetId`.
    PresetId {
        Aiden = "aiden",
        Slate = "slate",
        Berry = "berry",
        Moss = "moss",
        Paper = "paper",
        Calm = "calm",
        Graphite = "graphite",
        Dusk = "dusk",
        Midnight = "midnight",
        Monochrome = "monochrome",
    }
);
wire_enum!(
    /// `UiFontId`.
    UiFont { System = "system", Rounded = "rounded", Humanist = "humanist" }
);
wire_enum!(
    /// `CodeFontId`.
    CodeFont { SfMono = "sf-mono", Menlo = "menlo", Monaco = "monaco" }
);
wire_enum!(
    /// `ReduceMotionPreference`.
    ReduceMotionPref { System = "system", On = "on", Off = "off" }
);
wire_enum!(
    /// `DiffMarkerPreference`.
    DiffMarkers { Color = "color", Symbols = "symbols" }
);
wire_enum!(
    /// `DockIconPreference`.
    DockIcon { Aiden = "aiden", Monochrome = "monochrome" }
);
wire_enum!(
    /// `ChatWidthPreference`.
    ChatWidth { Narrow = "narrow", Default = "default", Wide = "wide", Full = "full" }
);
wire_enum!(
    /// `ChatViewStyle`: classic continuous transcript scroll (default) or opt-in magnetic turn-by-turn card deck.
    #[derive(Default)]
    ChatViewStyle { Cards = "cards", #[default] Classic = "classic" }
);
wire_enum!(
    /// `InlineVisualsMode`.
    InlineVisuals { Automatic = "automatic", OnRequest = "on_request", Off = "off" }
);
wire_enum!(
    /// `WorkDetailsMode`.
    WorkDetails { Compact = "compact", Standard = "standard", Detailed = "detailed", Verbose = "verbose" }
);
wire_enum!(
    /// `WorkDetailsCollapseTiming`.
    CollapseTiming { Completion = "completion", NextInput = "next-input" }
);
wire_enum!(
    /// `BusySendPreference`.
    BusySend { Queue = "queue", Steer = "steer" }
);
wire_enum!(
    /// `workspacePathFormat`.
    WorkspacePathFormat { Middle = "middle", End = "end", Start = "start" }
);
wire_enum!(
    /// `LinuxTitleBarPreference` (window-chrome.ts).
    LinuxTitleBar { Auto = "auto", Aiden = "aiden", System = "system" }
);

impl Scheme {
    /// `"Light"`/`"Dark"`, as error copy spells the scheme.
    pub const fn label(self) -> &'static str {
        match self {
            Scheme::Light => "Light",
            Scheme::Dark => "Dark",
        }
    }
}

impl PresetId {
    /// The preset's row in [`PRESETS`].
    pub fn preset(self) -> &'static Preset {
        &PRESETS[self as usize]
    }
}

impl WorkDetails {
    /// `WORK_DETAILS_LABELS`.
    pub const fn label(self) -> &'static str {
        match self {
            WorkDetails::Compact => "Compact",
            WorkDetails::Standard => "Standard",
            WorkDetails::Detailed => "Detailed",
            WorkDetails::Verbose => "Verbose",
        }
    }
}

impl CollapseTiming {
    /// `COLLAPSE_TIMING_LABELS`.
    pub const fn label(self) -> &'static str {
        match self {
            CollapseTiming::Completion => "On completion",
            CollapseTiming::NextInput => "On next message",
        }
    }
}

impl BusySend {
    /// `BUSY_SEND_LABELS`.
    pub const fn label(self) -> &'static str {
        match self {
            BusySend::Queue => "Queue",
            BusySend::Steer => "Steer",
        }
    }
}

impl ChatViewStyle {
    /// `CHAT_VIEW_STYLE_LABELS`.
    pub const fn label(self) -> &'static str {
        match self {
            ChatViewStyle::Cards => "Magnetic cards",
            ChatViewStyle::Classic => "Classic scroll",
        }
    }
}

impl ChatWidth {
    /// `CHAT_WIDTH_OPTIONS[..].label`.
    pub fn label(self) -> &'static str {
        CHAT_WIDTHS[self as usize].1
    }

    /// `chatContentMaxWidth`: `"44rem"`, `"52rem"`, `"64rem"` or `"none"`.
    pub fn max_width(self) -> &'static str {
        CHAT_WIDTHS[self as usize].2
    }

    /// The max width in px (16 px per rem; `None` for Full).
    pub fn max_width_px(self) -> Option<f32> {
        self.max_width().strip_suffix("rem").and_then(|rem| rem.parse::<f32>().ok()).map(|rem| rem * 16.0)
    }
}

/// `ThemeSelection`: a named preset or `"custom"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThemeSelection {
    /// A named preset.
    Preset(PresetId),
    /// `"custom"`.
    Custom,
}

impl ThemeSelection {
    /// The TS string.
    pub const fn as_str(self) -> &'static str {
        match self {
            ThemeSelection::Preset(id) => id.as_str(),
            ThemeSelection::Custom => "custom",
        }
    }

    /// `value === "custom" || isThemePresetId(value)`.
    pub fn parse(value: &str) -> Option<Self> {
        if value == "custom" {
            Some(ThemeSelection::Custom)
        } else {
            PresetId::parse(value).map(ThemeSelection::Preset)
        }
    }
}

/// `ThemeVariantConfig`. Colours keep the string the person chose (normalized to upper case by
/// `normalize`); `contrast` is a JS number.
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeVariant {
    pub preset: ThemeSelection,
    pub accent: String,
    pub background: String,
    pub foreground: String,
    pub ui_font: UiFont,
    pub code_font: CodeFont,
    pub translucent_sidebar: bool,
    pub contrast: f64,
}

impl ThemeVariant {
    /// The variant as JSON, in the TS key order.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("preset", Value::from(self.preset.as_str()));
        o.insert("accent", Value::from(self.accent.as_str()));
        o.insert("background", Value::from(self.background.as_str()));
        o.insert("foreground", Value::from(self.foreground.as_str()));
        o.insert("uiFont", Value::from(self.ui_font.as_str()));
        o.insert("codeFont", Value::from(self.code_font.as_str()));
        o.insert("translucentSidebar", Value::Bool(self.translucent_sidebar));
        o.insert("contrast", Value::Number(self.contrast));
        Value::Object(o)
    }
}

/// `getPresetVariant`.
pub fn preset_variant(id: PresetId, scheme: Scheme) -> ThemeVariant {
    let palette = id.preset().palette(scheme);
    ThemeVariant {
        preset: ThemeSelection::Preset(id),
        accent: palette.accent.to_owned(),
        background: palette.canvas.to_owned(),
        foreground: palette.foreground.to_owned(),
        ui_font: UiFont::System,
        code_font: CodeFont::SfMono,
        translucent_sidebar: true,
        contrast: match scheme {
            Scheme::Light => 45.0,
            Scheme::Dark => 60.0,
        },
    }
}

/// `AppearanceConfig` (`version: 1`).
#[derive(Clone, Debug, PartialEq)]
pub struct AppearanceConfig {
    pub mode: AppearanceMode,
    pub light: ThemeVariant,
    pub dark: ThemeVariant,
    pub pointer_cursors: bool,
    pub auto_hide_composer_context: bool,
    pub show_composer_context_usage: bool,
    pub show_workspace_paths: bool,
    pub workspace_path_format: WorkspacePathFormat,
    pub dock_icon: DockIcon,
    pub reduce_motion: ReduceMotionPref,
    pub ui_font_size: f64,
    pub code_font_size: f64,
    pub diff_markers: DiffMarkers,
    pub font_smoothing: bool,
    pub chat_width: ChatWidth,
    pub chat_view_style: ChatViewStyle,
    pub inline_visuals: InlineVisuals,
    pub work_details: WorkDetails,
    pub work_details_collapse_timing: CollapseTiming,
    /// Unset until the person chooses (`showsBotToolActivity`).
    pub show_tool_activity: Option<bool>,
    pub busy_send_behavior: BusySend,
    pub linux_title_bar: LinuxTitleBar,
}

/// `APPEARANCE_VERSION`.
pub const APPEARANCE_VERSION: f64 = 1.0;

impl Default for AppearanceConfig {
    /// `createDefaultAppearanceConfig()`.
    fn default() -> Self {
        Self {
            mode: AppearanceMode::System,
            light: preset_variant(PresetId::Aiden, Scheme::Light),
            dark: preset_variant(PresetId::Aiden, Scheme::Dark),
            pointer_cursors: false,
            auto_hide_composer_context: true,
            show_composer_context_usage: true,
            show_workspace_paths: false,
            workspace_path_format: WorkspacePathFormat::Middle,
            dock_icon: DockIcon::Aiden,
            reduce_motion: ReduceMotionPref::System,
            ui_font_size: 14.0,
            code_font_size: 12.0,
            diff_markers: DiffMarkers::Symbols,
            font_smoothing: true,
            chat_width: ChatWidth::Default,
            chat_view_style: ChatViewStyle::Classic,
            inline_visuals: InlineVisuals::Automatic,
            work_details: WorkDetails::Standard,
            work_details_collapse_timing: CollapseTiming::Completion,
            show_tool_activity: None,
            busy_send_behavior: BusySend::Queue,
            linux_title_bar: LinuxTitleBar::Auto,
        }
    }
}

impl AppearanceConfig {
    /// The variant for `scheme` (`config[scheme]`).
    pub fn variant(&self, scheme: Scheme) -> &ThemeVariant {
        match scheme {
            Scheme::Light => &self.light,
            Scheme::Dark => &self.dark,
        }
    }

    /// The variant for `scheme`, mutably.
    pub fn variant_mut(&mut self, scheme: Scheme) -> &mut ThemeVariant {
        match scheme {
            Scheme::Light => &mut self.light,
            Scheme::Dark => &mut self.dark,
        }
    }

    /// The config as JSON, in the TS key order (`normalizeAppearanceConfig`'s object literal).
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("version", Value::Number(APPEARANCE_VERSION));
        o.insert("mode", Value::from(self.mode.as_str()));
        o.insert("light", self.light.to_value());
        o.insert("dark", self.dark.to_value());
        o.insert("pointerCursors", Value::Bool(self.pointer_cursors));
        o.insert("autoHideComposerContext", Value::Bool(self.auto_hide_composer_context));
        o.insert("showComposerContextUsage", Value::Bool(self.show_composer_context_usage));
        o.insert("showWorkspacePaths", Value::Bool(self.show_workspace_paths));
        o.insert("workspacePathFormat", Value::from(self.workspace_path_format.as_str()));
        o.insert("dockIcon", Value::from(self.dock_icon.as_str()));
        o.insert("reduceMotion", Value::from(self.reduce_motion.as_str()));
        o.insert("uiFontSize", Value::Number(self.ui_font_size));
        o.insert("codeFontSize", Value::Number(self.code_font_size));
        o.insert("diffMarkers", Value::from(self.diff_markers.as_str()));
        o.insert("fontSmoothing", Value::Bool(self.font_smoothing));
        o.insert("chatWidth", Value::from(self.chat_width.as_str()));
        if self.chat_view_style != ChatViewStyle::Classic {
            o.insert("chatViewStyle", Value::from(self.chat_view_style.as_str()));
        }
        o.insert("inlineVisuals", Value::from(self.inline_visuals.as_str()));
        o.insert("workDetails", Value::from(self.work_details.as_str()));
        o.insert("workDetailsCollapseTiming", Value::from(self.work_details_collapse_timing.as_str()));
        if let Some(show) = self.show_tool_activity {
            o.insert("showToolActivity", Value::Bool(show));
        }
        o.insert("busySendBehavior", Value::from(self.busy_send_behavior.as_str()));
        o.insert("linuxTitleBar", Value::from(self.linux_title_bar.as_str()));
        Value::Object(o)
    }
}

/// Keys owned by [`ThemeVariant::to_value`]; everything else is preserved across shared-profile saves.
const THEME_VARIANT_KNOWN_KEYS: &[&str] =
    &["preset", "accent", "background", "foreground", "uiFont", "codeFont", "translucentSidebar", "contrast"];

/// Keys owned by [`AppearanceConfig::to_value`] (including optional `showToolActivity` and
/// default-omitted `chatViewStyle`); everything else is preserved when Rust saves Appearance.
const APPEARANCE_KNOWN_KEYS: &[&str] = &[
    "version",
    "mode",
    "light",
    "dark",
    "pointerCursors",
    "autoHideComposerContext",
    "showComposerContextUsage",
    "showWorkspacePaths",
    "workspacePathFormat",
    "dockIcon",
    "reduceMotion",
    "uiFontSize",
    "codeFontSize",
    "diffMarkers",
    "fontSmoothing",
    "chatWidth",
    "chatViewStyle",
    "inlineVisuals",
    "workDetails",
    "workDetailsCollapseTiming",
    "showToolActivity",
    "busySendBehavior",
    "linuxTitleBar",
];

/// Copies unknown fields from `previous` (top-level keys like `chatViewStyle` and unknown keys
/// inside `light`/`dark`) into `next` without overwriting keys already present in `next` or
/// resurrecting intentionally omitted known optional keys (such as `showToolActivity`).
#[must_use]
pub fn preserve_unknown_appearance_fields(previous: Option<&Value>, mut next: Value) -> Value {
    let (Some(prev), Some(dest)) = (previous.and_then(Value::as_object), next.as_object_mut()) else {
        return next;
    };
    for (key, value) in prev {
        if !APPEARANCE_KNOWN_KEYS.contains(&key.as_str()) && !dest.contains_key(key) {
            dest.insert(key.clone(), value.clone());
        }
    }
    for scheme in ["light", "dark"] {
        let Some(prev_variant) = prev.get(scheme).and_then(Value::as_object) else { continue };
        let Some(dest_variant) = dest.get_mut(scheme).and_then(Value::as_object_mut) else { continue };
        for (key, value) in prev_variant {
            if !THEME_VARIANT_KNOWN_KEYS.contains(&key.as_str()) && !dest_variant.contains_key(key) {
                dest_variant.insert(key.clone(), value.clone());
            }
        }
    }
    next
}
