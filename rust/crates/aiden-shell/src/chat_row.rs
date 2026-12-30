//! One chat in a sidebar list (TS `sidebar/chat-row.tsx`, `chat-row-context.tsx`): a 36 pt row,
//! button corners, title, context glyphs, status pill, ⌘-number hint, and the row's actions in a ••• menu
//! and a context menu. Draft rows read “New chat” in italics.

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_shared::chat_row_state::ChatRowState;
use aiden_shell_core::sidebar::{
    PullRequestChecksState, PullRequestState, SidebarRowPullRequest, row_pull_request_checks, row_pull_request_label,
    row_worktree_label,
};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::{CLEAR, Tone};
use aiden_ui::shape::ShapeExt;
use rune::{Color, Current, El, PointerPress, Tx, el, icon, row, text};

use crate::look::Look;
use crate::status::chat_row_status;

/// A chat row's height (`min-h-9`).
pub const ROW_HEIGHT: f32 = 36.0;
/// An indented row's left padding (`pl-8`).
pub const INDENT: f32 = 32.0;

/// Handlers a row runs.
pub type RowAction<S> = Rc<dyn Fn(&mut S, &mut Tx)>;
/// A row's menu opening: from the keyboard (`true`) or the pointer, at a window point for a
/// context menu.
pub type RowMenu<S> = Rc<dyn Fn(&mut S, bool, Option<(f32, f32)>, &mut Tx)>;
/// A row taking or losing focus.
pub type RowFocus<S> = Rc<dyn Fn(&mut S, bool, &mut Tx)>;

/// The code-context glyphs' tone (TS `pullRequestTone`): a colour only for a confirmed check
/// result.
pub fn pull_request_ink(pr: &SidebarRowPullRequest, look: &Look) -> Color {
    match row_pull_request_checks(pr) {
        Some(PullRequestChecksState::Failing) => look.p.status(Tone::Red).ink,
        Some(PullRequestChecksState::Pending) => look.p.status(Tone::Warning).ink,
        Some(PullRequestChecksState::Passing) => look.p.status(Tone::Green).ink,
        None => look.p.text3,
    }
}

fn pull_request_icon(pr: &SidebarRowPullRequest) -> &'static rune::Icon {
    match pr.state {
        PullRequestState::Merged => &lucide::GIT_MERGE,
        PullRequestState::Closed => &lucide::GIT_PULL_REQUEST_CLOSED,
        PullRequestState::Open if pr.is_draft => &lucide::GIT_PULL_REQUEST_DRAFT,
        PullRequestState::Open => &lucide::GIT_PULL_REQUEST,
    }
}

/// TS `ChatRowContext`: informational images (never controls) for the worktree and the pull
/// request, each with one accessible name and hidden icons. `None` without either.
pub fn chat_row_context(
    key: &str,
    worktree_branch: Option<&str>,
    pull_request: Option<&SidebarRowPullRequest>,
    look: &Look,
) -> Option<(El, Vec<String>)> {
    if worktree_branch.is_none() && pull_request.is_none() {
        return None;
    }
    let mut labels = Vec::new();
    let mut r = row().key(format!("{key}-context")).items_center();
    if let Some(branch) = worktree_branch {
        let label = row_worktree_label(branch);
        labels.push(label.clone());
        r = r.child(
            el().key(format!("{key}-worktree"))
                .role("image")
                .label(label.clone())
                .help(label)
                .size(20.0, 20.0)
                .items_center()
                .justify_center()
                .child(icon(&lucide::GIT_BRANCH, 14.0).color(look.p.text3).a11y_hidden()),
        );
    }
    if let Some(pr) = pull_request {
        let label = row_pull_request_label(pr);
        let tip = match &pr.title {
            Some(t) => format!("{label}\n{t}"),
            None => label.clone(),
        };
        labels.push(label.clone());
        r = r.child(
            el().key(format!("{key}-pull-request"))
                .role("image")
                .label(label)
                .help(tip)
                .size(20.0, 20.0)
                .items_center()
                .justify_center()
                .child(icon(pull_request_icon(pr), 14.0).color(pull_request_ink(pr, look)).a11y_hidden()),
        );
    }
    Some((r, labels))
}

/// A row's parts (TS `ChatRowProps`).
pub struct ChatRow<S> {
    /// The row button's element key.
    pub key: String,
    pub title: String,
    pub state: ChatRowState,
    /// Unseen output; ignored on the open chat.
    pub unread: bool,
    pub failed: bool,
    /// The open chat.
    pub selected: bool,
    pub indented: bool,
    pub busy: bool,
    pub forked_from: Option<String>,
    /// `Started by “…”`.
    pub started_by_chat: Option<String>,
    pub context: Option<(El, Vec<String>)>,
    pub shortcut_hint: Option<String>,
    pub shortcuts_revealed: bool,
    /// The row's actions open in a ••• menu and a context menu.
    pub menu: Option<RowMenu<S>>,
    pub menu_open: bool,
    /// Part of the list's multi-selection.
    pub in_selection: bool,
    /// The list's one Tab stop.
    pub tab_stop: bool,
    /// An unsent draft.
    pub draft: bool,
    pub on_open: RowAction<S>,
    pub on_focus: Option<RowFocus<S>>,
    /// The pointer is over the row, or focus is inside it (`group-hover` / `group-focus-within`):
    /// the title gives the ••• button its room and the trailing slot hides.
    pub hot: bool,
    /// Reports the pointer entering or leaving the row (`true` while over it).
    pub on_hover: Option<RowFocus<S>>,
    /// Reports focus entering or leaving the row (`true` while inside it).
    pub on_focus_within: Option<RowFocus<S>>,
    /// The activity mark's clock.
    pub mark_time: f64,
    /// A generated-title reveal playing in this row (TS `GeneratedTitleReveal`).
    pub reveal: Option<crate::top_bar_presence::TitleReveal>,
    /// A paired computer's chat: its host label and whether the host is offline (TS `remote`).
    pub remote: Option<(String, bool)>,
}

/// TS `remoteHostMarkerLabel`.
pub fn remote_host_marker_label(host_label: &str, stale: bool) -> String {
    if stale { format!("On {host_label}, offline") } else { format!("On {host_label}") }
}

impl<S: 'static> ChatRow<S> {
    pub fn new(key: impl Into<String>, title: impl Into<String>, on_open: RowAction<S>) -> Self {
        Self {
            key: key.into(),
            title: title.into(),
            state: ChatRowState::Idle,
            unread: false,
            failed: false,
            selected: false,
            indented: false,
            busy: false,
            forked_from: None,
            started_by_chat: None,
            context: None,
            shortcut_hint: None,
            shortcuts_revealed: false,
            menu: None,
            menu_open: false,
            in_selection: false,
            tab_stop: true,
            draft: false,
            on_open,
            on_focus: None,
            hot: false,
            on_hover: None,
            on_focus_within: None,
            mark_time: 0.0,
            reveal: None,
            remote: None,
        }
    }

    /// The ••• trigger's key.
    pub fn more_key(key: &str) -> String {
        format!("{key}-more")
    }

    /// Builds the row: `group/chat-row relative` holding the row button and its ••• trigger.
    pub fn build(self, look: &Look) -> El {
        let p = &look.p;
        let key = self.key.clone();
        let overflow_shown = self.menu.is_some() && !self.shortcuts_revealed;
        let busy = self.busy || self.state == ChatRowState::Working;
        let status =
            chat_row_status(&key, self.state, self.unread && !self.selected, self.failed, self.mark_time, look);
        let mut name = vec![if self.draft { "New chat".to_owned() } else { self.title.clone() }];
        let mut trailing = row().key(format!("{key}-trailing")).items_center().gap(4.0);
        if self.shortcuts_revealed
            && let Some(hint) = &self.shortcut_hint
        {
            trailing = trailing.child(
                el().key(format!("{key}-hint"))
                    .a11y_hidden()
                    .min_h(20.0)
                    .min_w(32.0)
                    .px(6.0)
                    .items_center()
                    .justify_center()
                    .radius(RADII.pill)
                    .fill(p.control)
                    .child(
                        text(hint.clone())
                            .font(
                                rune::TextStyle { weight: aiden_ui::typo::weight::MEDIUM, ..look.t.mini }
                                    .features(aiden_ui::typo::TABULAR),
                            )
                            .color(p.text3),
                    ),
            );
        }
        if let Some((ctx, labels)) = self.context {
            name.extend(labels);
            trailing = trailing.child(ctx);
        }
        if let Some((host_label, stale)) = &self.remote {
            // TS `RemoteHostMarker`: a soft globe, `role="img"` named "On {host}" (", offline").
            let label = crate::chat_row::remote_host_marker_label(host_label, *stale);
            name.push(label.clone());
            trailing = trailing.child(
                el().key(format!("{key}-remote"))
                    .role("img")
                    .label(label.clone())
                    .help(label)
                    .size(20.0, 20.0)
                    .items_center()
                    .justify_center()
                    .child(icon(&lucide::GLOBE, 14.0).color(p.text3).a11y_hidden()),
            );
        }
        if let Some((st, labels)) = status {
            name.extend(labels);
            trailing = trailing.child(st);
        }
        if overflow_shown {
            // `group-hover/chat-row:opacity-0`: the ••• button takes the trailing slot's place.
            trailing = trailing.group_opacity(1.0, 0.0);
            if self.menu_open || self.hot {
                trailing = trailing.opacity(0.0);
            }
        }
        let description: Vec<String> = [
            self.started_by_chat.clone(),
            self.forked_from.clone(),
            self.in_selection.then(|| "Selected".to_owned()),
            self.draft.then(|| "Unsent draft".to_owned()),
        ]
        .into_iter()
        .flatten()
        .collect();
        // A paired computer's chat reads secondary while its host is offline (TS `remote.stale`).
        let title_ink = if self.remote.as_ref().is_some_and(|(_, stale)| *stale) { p.text2 } else { p.text };
        let title_el = if let Some(reveal) = &self.reveal {
            // TS plays `GeneratedTitleReveal` in the renamed chat's sidebar row, not the header.
            // Skip staggered character/word fade animation on reduced motion OR settled software fallback.
            crate::top_bar_presence::title_reveal_text(
                reveal,
                look.t.regular,
                title_ink,
                look.reduced || look.p.skip_word_fade_masks(),
            )
        } else if self.draft {
            text("New chat").font(rune::TextStyle { italic: true, ..look.t.regular }).color(title_ink).truncate()
        } else {
            text(self.title.clone()).font(look.t.regular).color(title_ink).truncate()
        };
        let lead = match (&self.started_by_chat, &self.forked_from) {
            (Some(s), _) => Some((&lucide::MESSAGES_SQUARE, s.clone())),
            (None, Some(f)) => Some((&lucide::GIT_FORK, f.clone())),
            _ => None,
        };
        let title_slot = match lead {
            Some((glyph, tip)) => row()
                .key(format!("{key}-title"))
                .items_center()
                .gap(6.0)
                .min_w(0.0)
                .grow(1.0)
                .clip_rounded(0.0)
                .help(tip)
                .child(icon(glyph, 14.0).color(p.text3).a11y_hidden())
                .child(title_el.min_w(0.0)),
            None => row().key(format!("{key}-title")).min_w(0.0).grow(1.0).clip_rounded(0.0).child(title_el.min_w(0.0)),
        };
        let rest = if self.selected || self.in_selection { p.list_selection } else { CLEAR };
        let hover = if self.selected || self.in_selection { p.list_selection } else { p.list_hover };
        let mut button = row()
            .key(key.clone())
            .role("button")
            .label(name.join(" "))
            .busy(busy)
            .w_full()
            .min_h(ROW_HEIGHT)
            .items_center()
            .gap(10.0)
            .pl(if self.indented { INDENT } else { 10.0 })
            // `group-hover:pr-10 group-focus-within:pr-10`, and while the menu is open.
            .pr(if overflow_shown && (self.menu_open || self.hot) { 40.0 } else { 10.0 })
            .py(6.0)
            .button_shape()
            .fill(rest)
            .hover_fill(hover)
            .press_fill(p.list_selection)
            .focus_fill(p.list_selection)
            .no_focus_ring()
            .focusable(true)
            .press_on_return()
            .tab_index(if self.tab_stop { 0 } else { -1 })
            .child(title_slot)
            .child(trailing);
        if !description.is_empty() {
            button = button.description(description.join(". "));
        }
        if self.selected {
            button = button.current(Current::Page);
        }
        if self.shortcuts_revealed
            && let Some(hint) = &self.shortcut_hint
        {
            button = button.shortcut_hint(hint.clone());
        }
        let open = self.on_open.clone();
        button = button.on_press(move |s: &mut S, tx: &mut Tx| open(s, tx));
        if let Some(focus) = self.on_focus.clone() {
            button = button.on_focus_change(move |s: &mut S, on: bool, tx: &mut Tx| focus(s, on, tx));
        }
        if let Some(menu) = self.menu.clone() {
            button = button.on_secondary_press(move |s: &mut S, at: PointerPress, tx: &mut Tx| {
                menu(s, false, Some((at.x, at.y)), tx);
            });
        }
        // `group/chat-row`: the pointer or keyboard focus inside the row reveals the ••• button.
        let mut wrap = el().key(format!("{key}-row")).w_full().hover_group().child(button);
        if let Some(hover) = self.on_hover.clone() {
            wrap = wrap.on_hover_change(move |s: &mut S, on: bool, tx: &mut Tx| hover(s, on, tx));
        }
        if let Some(within) = self.on_focus_within.clone() {
            wrap = wrap.on_focus_within_change(move |s: &mut S, on: bool, tx: &mut Tx| within(s, on, tx));
        }
        if let (Some(menu), true) = (self.menu, overflow_shown) {
            let more_key = Self::more_key(&key);
            let label = aiden_shell_core::sidebar::chat_more_label(&self.title);
            let mut more = Button::<S>::new(more_key.clone(), label.clone())
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::ELLIPSIS)
                .icon_only()
                .expanded(self.menu_open)
                .on_press(move |s: &mut S, tx| menu(s, tx.focus_visible(), None, tx))
                .build(p, &look.t)
                .press_on_return()
                .has_popup(rune::HasPopup::Menu)
                .help(label)
                .tab_index(if self.tab_stop { 0 } else { -1 })
                .pin(None, Some(4.0), Some(6.0), None);
            more = if self.menu_open || self.hot { more.opacity(1.0) } else { more.group_opacity(0.0, 1.0) };
            wrap = wrap.child(more);
        }
        wrap
    }
}

/// A plain sidebar row (TS `SidebarListItem`): New chat, Show n more, Retry, Settings, the
/// primary nav. 36 pt, button corners, list fills, no ring. `glyph` comes with its size.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn list_item<S: 'static>(
    key: &str,
    title: &str,
    glyph: Option<(&'static rune::Icon, f32)>,
    selected: bool,
    disabled: bool,
    indent: Option<f32>,
    secondary: bool,
    press: RowAction<S>,
    look: &Look,
) -> El {
    let p = &look.p;
    let rest = if selected { p.list_selection } else { CLEAR };
    let mut item = row()
        .key(key.to_owned())
        .role("button")
        .label(title.to_owned())
        .w_full()
        .min_h(ROW_HEIGHT)
        .items_center()
        .gap(10.0)
        .pl(indent.unwrap_or(10.0))
        .pr(10.0)
        .py(6.0)
        .button_shape()
        .fill(rest)
        .hover_fill(if selected { p.list_selection } else { p.list_hover })
        .press_fill(p.list_selection)
        .focus_fill(p.list_selection)
        .no_focus_ring()
        .press_on_return()
        .focusable(!disabled);
    if selected {
        item = item.current(Current::Page);
    }
    if let Some((g, size)) = glyph {
        item = item.child(icon(g, size).color(p.text2));
    }
    item = item.child(
        text(title.to_owned())
            .font(look.t.regular)
            .color(if secondary { p.text2 } else { p.text })
            .truncate()
            .grow(1.0)
            .min_w(0.0),
    );
    if disabled { item.disabled(true) } else { item.on_press(move |s: &mut S, tx: &mut Tx| press(s, tx)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_ui::platform::Host;
    use rune::{Env, Runtime};

    #[derive(Default)]
    struct RowTestHost {
        selected: bool,
        in_selection: bool,
    }

    fn row_view(s: &RowTestHost, _cx: &mut rune::Cx<RowTestHost>) -> El {
        let look = Look::of(None, false, Host::MacOs, false, true);
        let mut r = ChatRow::<RowTestHost>::new("chat-steady", "Steady weight chat title", Rc::new(|_, _| {}));
        r.selected = s.selected;
        r.in_selection = s.in_selection;
        rune::col().w(260.0).child(r.build(&look))
    }

    #[test]
    fn active_selection_keeps_font_weight_and_text_geometry_steady() {
        let mut rt = Runtime::new(RowTestHost::default(), row_view, (260.0, 80.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let find_title = |rt: &Runtime<RowTestHost>| {
            rt.elements()
                .into_iter()
                .find(|e| e.text.as_deref() == Some("Steady weight chat title"))
                .expect("chat row title text")
        };
        let rest_rect = find_title(&rt).rect;

        rt.update(|s, _| s.selected = true);
        rt.frame(0.016);
        let selected_rect = find_title(&rt).rect;

        rt.update(|s, _| {
            s.selected = false;
            s.in_selection = true;
        });
        rt.frame(0.032);
        let multi_rect = find_title(&rt).rect;

        assert_eq!(rest_rect, selected_rect, "active selection must not shift title geometry or font weight");
        assert_eq!(rest_rect, multi_rect, "multi-selection must not shift title geometry or font weight");
    }

    #[test]
    fn settled_software_tier_skips_staggered_word_fade_title_reveal() {
        use crate::top_bar_presence::{TITLE_REVEAL_KEY, TitleReveal};

        struct RevealHost {
            tier: Option<rune::RenderTier>,
        }
        fn reveal_view(s: &RevealHost, _cx: &mut rune::Cx<RevealHost>) -> El {
            let look = Look::of(None, false, Host::MacOs, false, false).with_system_and_tier(None, s.tier);
            let mut row = ChatRow::<RevealHost>::new("chat-reveal", "Build report", Rc::new(|_, _| {}));
            row.reveal = Some(TitleReveal {
                chat_id: "c1".into(),
                previous_title: "New chat".into(),
                title: "Build report".into(),
            });
            rune::col().w(260.0).child(row.build(&look))
        }

        let gpu_char_key = format!("{TITLE_REVEAL_KEY}-0");
        let mut rt_gpu = Runtime::new(
            RevealHost { tier: Some(rune::RenderTier::HardwareGpu) },
            reveal_view,
            (260.0, 80.0),
            Env::new(false, 1.0),
        );
        rt_gpu.frame(0.0);
        assert!(
            rt_gpu.elements().iter().any(|e| e.key.as_deref() == Some(gpu_char_key.as_str())),
            "hardware GPU with motion enabled should run staggered character reveal"
        );

        let mut rt_cpu = Runtime::new(
            RevealHost { tier: Some(rune::RenderTier::SoftwareCpu) },
            reveal_view,
            (260.0, 80.0),
            Env::new(false, 1.0),
        );
        rt_cpu.frame(0.0);
        assert!(
            !rt_cpu.elements().iter().any(|e| e.key.as_deref() == Some(gpu_char_key.as_str())),
            "settled software tier must skip staggered word/character fade reveal"
        );
        assert!(
            rt_cpu.elements().iter().any(|e| e.text.as_deref() == Some("Build report")),
            "settled software tier must still render the complete title"
        );
    }
}
