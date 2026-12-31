//! One row of a shared menu: its words, icon, colour and state.

use rune::{El, Icon, el};

use crate::pal::Pal;

/// A menu row's colour (`DropdownMenuItem color`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MenuTone {
    #[default]
    Default,
    /// `color="red"`: `--support-red` ink, danger highlight.
    Red,
    /// `color="status-red"`: `--status-red` ink, danger highlight.
    StatusRed,
}

/// A colour shown as a dot (`size-3.5 rounded-full`): in a menu's row and on the select it opens.
pub fn color_swatch(color: rune::Color, p: &Pal) -> El {
    let dot = crate::ShapeExt::circle(el().size(14.0, 14.0)).fill(color).a11y_hidden();
    // The popover's own colour, for "no colour", shows by its edge only.
    if color == p.popover { p.apply_shadows(dot, p.elevation.control) } else { dot }
}

/// One menu item.
#[derive(Clone, Debug)]
pub struct MenuItem {
    pub id: String,
    pub label: String,
    /// Optional trailing detail span (`ml-4 shrink-0 text-small text-tertiary`), e.g. Snooze times.
    pub detail: Option<String>,
    /// Optional second line under the label (`mt-0.5 block text-small text-tertiary`).
    pub sublabel: Option<String>,
    pub icon: Option<&'static Icon>,
    /// The icon's own colour at rest (`<Clock className="text-status-warning" />`); lit rows use
    /// the row's ink.
    pub icon_ink: Option<rune::Color>,
    pub tone: MenuTone,
    pub disabled: bool,
    pub help: Option<String>,
    /// The words on the row and the pill after them, where the name says both: "Inbox" + "Beta".
    pub chip: Option<(&'static str, &'static str)>,
    /// A round sample of the colour the row picks, before its words.
    pub swatch: Option<rune::Color>,
    /// The row's key where it isn't `<menu key>-<id>`.
    pub key: Option<String>,
    /// The row's accessible name where it says more than its label.
    pub spoken: Option<String>,
    /// A disabled row the keyboard still reaches (`aria-disabled`), to say why it is off.
    pub reachable: bool,
}

impl MenuItem {
    pub fn new(id: &str, label: &str) -> Self {
        Self {
            id: id.to_owned(),
            label: label.to_owned(),
            detail: None,
            sublabel: None,
            icon: None,
            icon_ink: None,
            tone: MenuTone::Default,
            disabled: false,
            help: None,
            chip: None,
            swatch: None,
            key: None,
            spoken: None,
            reachable: false,
        }
    }

    /// Shows `label` with a quiet pill (`rounded-pill bg-control text-mini text-tertiary`) at the
    /// row's end; the item keeps its own accessible name.
    pub fn chip(mut self, label: &'static str, chip: &'static str) -> Self {
        self.chip = Some((label, chip));
        self
    }

    pub fn keyed(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }

    pub fn spoken(mut self, name: impl Into<String>) -> Self {
        self.spoken = Some(name.into());
        self
    }

    /// Turns the row off and leaves it in reach of the keyboard.
    pub fn off_but_reachable(mut self) -> Self {
        self.disabled = true;
        self.reachable = true;
        self
    }

    /// The key of this row in the menu `menu`.
    pub(super) fn row_key(&self, menu: &str) -> String {
        self.key.clone().unwrap_or_else(|| format!("{menu}-{}", self.id))
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Adds the second line; it wraps, and the icon stays with the first line (`items-start`).
    pub fn sublabel(mut self, sublabel: impl Into<String>) -> Self {
        self.sublabel = Some(sublabel.into());
        self
    }

    pub fn icon(mut self, icon: &'static Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Draws the icon in `ink` while the row is not lit.
    pub fn icon_ink(mut self, ink: rune::Color) -> Self {
        self.icon_ink = Some(ink);
        self
    }

    pub fn tone(mut self, tone: MenuTone) -> Self {
        self.tone = tone;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }
}
