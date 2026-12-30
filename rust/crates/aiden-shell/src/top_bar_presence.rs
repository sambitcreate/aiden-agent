//! The chat top bar's presence behaviour and the `Open` in editor control.
//!
//! Ports the parts of `renderer/components/chat-top-bar.tsx` and
//! `renderer/components/toolbar-presence.tsx` that the v0.1 header ships: the `Open` control and
//! its divider. The workspace tool buttons (Terminal, Files, Git) arrive with their panels in
//! later milestones and are listed as excluded cases in the parity ledger.
//!
//! It also holds the generated-title reveal's view (`GeneratedTitleReveal` over
//! `createChatTitleReveal`), which TS draws in the renamed chat's sidebar row, not the header.

use aiden_icons::{Icon, lucide};
use aiden_shell_core::title_reveal::{
    CHAT_TITLE_CHARACTER_DURATION_MS, CHAT_TITLE_FADE_OUT_MS, create_chat_title_reveal,
};
use aiden_theme::generated::{MOTION, RADII};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::motion::STANDARD;
use aiden_ui::{Motion, Pal, Type};
use rune::{Beat, Color, El, Sequence, TextStyle, Transition, el, row, text};

/// The presence span's key (TS `.toolbar-presence`).
pub const OPEN_IN_EDITOR_PRESENCE_KEY: &str = "open-in-editor-presence";
/// The `Open workspace in editor` group.
pub const OPEN_IN_EDITOR_GROUP_KEY: &str = "open-in-editor";
/// The picker's leading divider, drawn only with the group.
pub const OPEN_IN_EDITOR_DIVIDER_KEY: &str = "open-in-editor-divider";
/// `Open`.
pub const OPEN_IN_EDITOR_BUTTON_KEY: &str = "open-in-editor-open";
/// `Choose editor`.
pub const CHOOSE_EDITOR_KEY: &str = "open-in-editor-choose";
/// The generated title's per-character spans' key prefix.
pub const TITLE_REVEAL_KEY: &str = "chat-title-reveal";
/// How long a Git operation runs before header workspace tool buttons visually dim
/// (`GIT_BUSY_DIM_DELAY_MS` in `renderer/components/environment-panel.tsx`).
pub const GIT_BUSY_DIM_DELAY_MS: u64 = 300;

/// Pure state machine equivalent of `useDelayedFlag(busy, delayMs)`: stays false while `busy` is
/// shorter than `delay_ms`, turns true once `busy` has held for at least `delay_ms`, and clears
/// immediately when `busy` becomes false.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DelayedFlag {
    delay_ms: u64,
    busy_since_ms: Option<u64>,
    active: bool,
}

impl DelayedFlag {
    #[must_use]
    pub const fn new(delay_ms: u64) -> Self {
        Self { delay_ms, busy_since_ms: None, active: false }
    }

    /// Update the busy input at `now_ms` and return whether the delayed flag is now active.
    pub fn set_busy(&mut self, busy: bool, now_ms: u64) -> bool {
        if !busy {
            self.busy_since_ms = None;
            self.active = false;
            return false;
        }
        let started = *self.busy_since_ms.get_or_insert(now_ms);
        if now_ms.saturating_sub(started) >= self.delay_ms {
            self.active = true;
        }
        self.active
    }

    /// Advance time to `now_ms` without changing `busy` and return whether the flag is active.
    pub fn tick(&mut self, now_ms: u64) -> bool {
        if let Some(started) = self.busy_since_ms
            && now_ms.saturating_sub(started) >= self.delay_ms
        {
            self.active = true;
        }
        self.active
    }

    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.active
    }
}

/// `ExternalEditor` as the header's picker reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Editor {
    pub id: String,
    pub label: String,
}

impl Editor {
    pub fn new(id: &str, label: &str) -> Self {
        Self { id: id.to_owned(), label: label.to_owned() }
    }

    /// The icon of an editor without artwork of its own (`EditorIcon`).
    #[must_use]
    pub fn glyph(&self) -> &'static Icon {
        match self.id.as_str() {
            "finder" | "file-manager" => &lucide::FOLDER,
            "terminal" | "foot" | "ghostty" | "alacritty" | "kitty" | "wezterm" => &lucide::TERMINAL,
            _ => &lucide::APP_WINDOW,
        }
    }
}

/// `usePreferredEditor`'s data: the folder `Open` opens, the discovered editors and the
/// remembered choice. The app owns it (discovery is `workspaces:externalEditors`); empty until
/// the first list arrives, which keeps `Open` and its divider out of the header.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditorAccess {
    pub workspace_id: Option<String>,
    pub folder_path: Option<String>,
    pub editors: Vec<Editor>,
    /// `readPreferredEditorId` resolved against `editors`.
    pub preferred: Option<String>,
    /// `prettyAccelerator` for `workspace.openPreferredEditor`, when it has one.
    pub shortcut: Option<String>,
}

impl EditorAccess {
    /// The resolved preferred editor (`resolvePreferredEditorId`).
    pub fn preferred_editor(&self) -> Option<&Editor> {
        let id = self.preferred.as_deref().or_else(|| self.editors.first().map(|e| e.id.as_str()))?;
        self.editors.iter().find(|e| e.id == id)
    }

    /// `ready`: a folder and an editor to open it in.
    pub fn ready(&self) -> bool {
        self.workspace_id.is_some() && self.folder_path.is_some() && self.preferred_editor().is_some()
    }
}

/// The `Open workspace in editor` control, or `None` while there is no folder or no editor yet
/// (the divider is part of the control, so it leaves with it).
///
/// `open_preferred` runs `workspace.openPreferredEditor`; `choose` opens the editor menu
/// (`Choose editor`), which wave 2 draws. This form animates at the default motion; pass
/// [`open_in_editor_with_motion`] for the app's Reduce Motion setting.
pub fn open_in_editor<S: 'static>(
    access: &EditorAccess,
    open_preferred: impl Fn(&mut S, &mut rune::Tx) + 'static,
    choose: impl Fn(&mut S, &mut rune::Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    open_in_editor_with_motion(access, open_preferred, choose, &Motion::new(false), p, t)
}

/// [`open_in_editor`] under a [`Motion`]: Reduce Motion mounts the control whole.
pub fn open_in_editor_with_motion<S: 'static>(
    access: &EditorAccess,
    open_preferred: impl Fn(&mut S, &mut rune::Tx) + 'static,
    choose: impl Fn(&mut S, &mut rune::Tx) + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    if !access.ready() {
        return None;
    }
    let preferred = access.preferred_editor()?;
    let glyph = preferred.glyph();
    let name = format!("Open workspace in {}", preferred.label);
    let open = Button::new(OPEN_IN_EDITOR_BUTTON_KEY, "Open")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(glyph)
        .aria_label(name.clone())
        .on_press(open_preferred)
        .build(p, t)
        .press_on_return()
        .nowrap()
        // Joined halves share one silhouette: the Open half rounds its leading corners.
        .corners([RADII.button, 0.0, 0.0, RADII.button]);
    let choose = Button::new(CHOOSE_EDITOR_KEY, "Choose editor")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon_only()
        .icon(&lucide::CHEVRON_DOWN)
        .on_press(choose)
        .build(p, t)
        .press_on_return()
        .has_popup(rune::HasPopup::Menu)
        .expanded(false)
        .corners([0.0, RADII.button, RADII.button, 0.0]);
    Some(
        row()
            .key(OPEN_IN_EDITOR_PRESENCE_KEY)
            .items_center()
            // `.toolbar-presence`: scale from `--motion-popup-scale` with a fade. Rune plays an
            // entrance only for a control that mounts after the first frame, so a fresh header
            // shows `Open` at once and one that appears mid-chat slides in.
            .transition(Transition::scale(MOTION.popup_scale).combined(Transition::opacity()))
            .transition_motion(m.small(), m.small())
            .child(el().key(OPEN_IN_EDITOR_DIVIDER_KEY).role("separator").mx(4.0).w(1.0).h(16.0).fill(p.separator))
            .child(
                row()
                    .key(OPEN_IN_EDITOR_GROUP_KEY)
                    .role("group")
                    .label("Open workspace in editor")
                    .h(28.0)
                    .items_center()
                    // `rounded-[16px] overflow-visible`: the halves' keyboard rings are not clipped.
                    .radius(RADII.button)
                    .child(open)
                    .child(
                        el().key(format!("{OPEN_IN_EDITOR_GROUP_KEY}-separator"))
                            .role("separator")
                            .w(1.0)
                            .h(12.0)
                            .fill(p.separator.alpha(p.separator.a * 0.7)),
                    )
                    .child(choose),
            ),
    )
}

/// `ChatTitleRevealEvent`: the chat whose title was generated, the title it replaced and the new
/// one. Its sidebar row fades between them (`titleReveal?.chatId === chat.id`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleReveal {
    pub chat_id: String,
    pub previous_title: String,
    pub title: String,
}

impl TitleReveal {
    pub fn new(chat_id: &str, previous_title: &str, title: &str) -> Self {
        Self { chat_id: chat_id.to_owned(), previous_title: previous_title.to_owned(), title: title.to_owned() }
    }
}

/// `aiden-chat-title-previous-out`: `from { opacity: 1 } to { opacity: 0 }`, 200 ms ease-out.
const PREVIOUS_OUT: &[Beat] = &[
    Beat::new(0.0).opacity(1.0),
    Beat::new(CHAT_TITLE_FADE_OUT_MS as f64 / 1000.0).opacity(0.0).easing(aiden_ui::motion::EASE_OUT),
];

/// `aiden-chat-title-character-in`: `from { opacity: 0; transform: translateY(2px) }`,
/// `to { opacity: 1; transform: translateY(0) }`, 160 ms `--motion-easing`.
const CHARACTER_IN: &[Beat] = &[
    Beat::new(0.0).opacity(0.0).translate(0.0, 2.0),
    Beat::new(CHAT_TITLE_CHARACTER_DURATION_MS as f64 / 1000.0).opacity(1.0).translate(0.0, 0.0).easing(STANDARD),
];

/// The generated title's reveal: the previous title fades out first, then each character fades
/// in from 2 pt below, staggered by [`create_chat_title_reveal`]. Both texts share one grid cell
/// (`col-start-1 row-start-1` in `GeneratedTitleReveal`), and the words stay out of the
/// accessibility tree: the row's label carries the name (TS's `sr-only` copy).
pub fn title_reveal_text(reveal: &TitleReveal, font: TextStyle, ink: Color, reduced: bool) -> El {
    // `data-reduce-motion="true"` drops both keyframes: the generated title shows whole.
    if reduced {
        return row()
            .key(TITLE_REVEAL_KEY)
            .a11y_hidden()
            .grow(1.0)
            .min_w(0.0)
            .clip_rounded(0.0)
            .child(text(reveal.title.clone()).font(font).color(ink).truncate());
    }
    let characters = create_chat_title_reveal(&reveal.title);
    let mut line = row().min_w(0.0).nowrap().clip_rounded(0.0);
    for (index, character) in characters.iter().enumerate() {
        // A space renders as `\u{a0}`, as `GeneratedTitleReveal` does.
        let value = if character.value == " " { "\u{a0}".to_owned() } else { character.value.clone() };
        line =
            line.child(text(value).key(format!("{TITLE_REVEAL_KEY}-{index}")).font(font).color(ink).nowrap().sequence(
                Sequence::new(CHARACTER_IN).delay(f64::from(CHAT_TITLE_FADE_OUT_MS + character.delay_ms) / 1000.0),
            ));
    }
    row()
        .key(TITLE_REVEAL_KEY)
        .a11y_hidden()
        .equal_columns(1)
        .grow(1.0)
        .min_w(0.0)
        .clip_rounded(0.0)
        .child(
            text(reveal.previous_title.clone())
                .key(format!("{TITLE_REVEAL_KEY}-previous"))
                .grid_cell(0)
                .font(font)
                .color(ink)
                .truncate()
                .sequence(Sequence::new(PREVIOUS_OUT)),
        )
        .child(line.grid_cell(0))
}
