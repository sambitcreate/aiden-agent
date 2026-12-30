//! `@` workspace file mention picker (`composer-mention-picker.tsx`) and mention chips.

use aiden_composer_core::mentions::{
    MentionCandidate, MentionKind, MentionTrigger, add_mention, find_mention_trigger, rank_mention_matches,
    remove_mention_trigger,
};
use aiden_icons::lucide;
use aiden_shared::text_match::{MatchRange, match_segments};
use aiden_ui::components::overlay::{PopupMotion, popup_motion};
use aiden_ui::components::shell::SCROLLBAR_GUTTER;
use aiden_ui::{Motion, Pal, Type};
use rune::{Align, El, LiveRegion, ScrollSpec, Side, Tx, col, el, icon, row, text};

use super::commands::{slash_session, submits_slash_command};
use super::shadows;
use super::shell::{COMPOSER_INPUT_KEY, COMPOSER_KEY};
use crate::{ComposerHost, MentionFiles};

/// Key of the `"Workspace files"` listbox inside the `@` mention picker.
pub const MENTION_LIST_KEY: &str = "composer-mention-list";
/// Key of the `@` mention picker popover overlay.
pub const MENTION_PICKER_KEY: &str = "composer-mention-picker";
/// Key of the `"Mentioned files"` chip strip.
pub const MENTION_CHIPS_KEY: &str = "composer-mentions";

/// `MAX_CANDIDATES` in `composer-mentions.ts`.
const MAX_CANDIDATES: usize = 50;

/// Forgets an Escape dismissal once the `@` it dismissed is gone (`mentionDismissedAt`).
pub(crate) fn refresh_mention_dismissal(h: &mut dyn ComposerHost) {
    let state = h.composer_mut();
    if let Some(start) = state.mention_dismissed_trigger {
        let still = find_mention_trigger(&state.edit.text, start + 1, false).map(|t| t.start) == Some(start);
        if !still {
            state.mention_dismissed_trigger = None;
        }
    }
}

/// Key of one candidate option in the mention picker.
pub fn mention_option_key(path: &str) -> String {
    format!("composer-mention-option-{path}")
}

/// Key of one staged mention chip.
pub fn mention_chip_key(path: &str) -> String {
    format!("composer-mention-chip-{path}")
}

fn has_workspace_context(host: &dyn ComposerHost) -> bool {
    let snap = host.snapshot();
    snap.active_workspace_id
        .as_deref()
        .and_then(|id| snap.workspaces.iter().find(|w| w.id == id))
        .is_some_and(|w| !w.no_workspace)
}

/// An open `@` picker: the mention being typed and the files that match it.
pub(crate) struct MentionSession {
    pub trigger: MentionTrigger,
    /// Best first, each with what to mark in its name.
    pub candidates: Vec<(MentionCandidate, Vec<MatchRange>)>,
    pub files: MentionFiles,
}

impl MentionSession {
    /// The highlighted row; the first one until another is chosen.
    pub fn active_index(&self, selected: Option<&str>) -> usize {
        selected.and_then(|path| self.candidates.iter().position(|(c, _)| c.path == path)).unwrap_or(0)
    }
}

/// The active `@` trigger and ranked candidates if the picker should be open. The host's files are
/// asked for only once a mention is being typed.
pub(crate) fn mention_session(host: &dyn ComposerHost) -> Option<MentionSession> {
    let state = host.composer();
    let edit = &state.edit;
    let snap = host.snapshot();
    let blocked = state.history.open
        || state.history_palette_suppress.as_deref() == Some(edit.text.as_str())
        || state.sending
        || edit.is_composing()
        || edit.anchor != edit.focus
        || host.composer_history_blocked()
        || host.voice_input().is_some_and(|voice| voice.previewing)
        || snap.question.is_some()
        || !has_workspace_context(host)
        || !host.has_folder_access()
        || slash_session(host).is_some()
        // A slash command (/btw, /visualize, …) is sent without the chips, so `@` stays text there.
        || submits_slash_command(host);
    let trigger = find_mention_trigger(&edit.text, edit.focus, blocked)?;
    if state.mention_dismissed_trigger == Some(trigger.start) {
        return None;
    }
    let files = host.mention_files();
    let candidates = match &files {
        MentionFiles::Unavailable => return None,
        MentionFiles::Loading | MentionFiles::Failed => Vec::new(),
        MentionFiles::Ready(entries) => {
            let open: Vec<MentionCandidate> =
                entries.iter().filter(|f| !state.mentions.iter().any(|m| m.path == f.path)).cloned().collect();
            rank_mention_matches(&open, &trigger.query, MAX_CANDIDATES)
        }
    };
    Some(MentionSession { trigger, candidates, files })
}

/// Says what changed in the chips to a screen reader (`mentionAnnouncement`).
pub(crate) fn announce_mention(h: &mut dyn ComposerHost, message: String) {
    h.composer_mut().mention_announcement = message;
}

/// Whether the chips point into a workspace that is no longer the composer's.
pub(crate) fn mentions_are_foreign(h: &dyn ComposerHost) -> bool {
    h.composer()
        .mentions_workspace
        .as_ref()
        .is_some_and(|picked_in| h.snapshot().active_workspace_id.as_ref() != Some(picked_in) || !h.has_folder_access())
}

/// Drops chips picked in another workspace.
pub(crate) fn drop_foreign_mentions(h: &mut dyn ComposerHost) {
    if mentions_are_foreign(h) {
        let state = h.composer_mut();
        state.mentions.clear();
        state.mentions_workspace = None;
    }
}

/// `MatchText`: a name with its matched letters marked.
fn match_text(name: &str, ranges: &[MatchRange], font: rune::TextStyle, p: &Pal) -> El {
    let mut line = row().min_w(0.0);
    for segment in match_segments(name, ranges) {
        let piece = text(segment.text).font(font).nowrap();
        line = line.child(if segment.matched { piece.role("mark").color(p.match_text) } else { piece.color(p.text) });
    }
    line
}

/// Picks `candidate`, replacing `@query` with a staged mention chip while keeping composer focus.
pub fn pick_mention(h: &mut dyn ComposerHost, trigger: &MentionTrigger, candidate: &MentionCandidate, tx: &mut Tx) {
    let current = h.composer().edit.text.clone();
    let (cleaned, caret) = remove_mention_trigger(&current, trigger);
    drop_foreign_mentions(h);
    let next_mentions = add_mention(&h.composer().mentions, candidate);
    let workspace = h.snapshot().active_workspace_id.clone();
    {
        let state = h.composer_mut();
        state.mentions = next_mentions;
        state.mentions_workspace = workspace;
        let typed = state.is_typed() && !state.driven;
        state.put_back(&cleaned, typed);
        state.edit.set_caret(caret);
        state.mention_selected = None;
        state.mention_dismissed_trigger = None;
        state.history_palette_suppress = None;
        state.send_error = None;
    }
    announce_mention(h, format!("Mentioned {}.", candidate.path));
    h.persist_draft(&cleaned);
    tx.focus(COMPOSER_INPUT_KEY, false);
}

/// Renders the staged `"Mentioned files"` chip strip above attachments/editor.
pub fn mention_chips<H: ComposerHost + 'static>(host: &H, p: &Pal, t: &Type) -> El {
    let mentions = &host.composer().mentions;
    if mentions.is_empty() {
        return el();
    }
    let radius = aiden_theme::generated::RADII.control;
    let mut chips = row()
        .key(MENTION_CHIPS_KEY)
        .role("list")
        .label("Mentioned files")
        .w_full()
        .flex_wrap()
        .gap(8.0)
        .px(6.0)
        .mb(6.0);
    for (index, mention) in mentions.iter().enumerate() {
        let glyph = if mention.kind == MentionKind::Directory { &lucide::FOLDER } else { &lucide::FILE_TEXT };
        let path = mention.path.clone();
        let name = path.split('/').rfind(|part| !part.is_empty()).unwrap_or(path.as_str()).to_owned();
        let disabled = host.composer().sending;
        // `min-h-10 gap-1.5 rounded-control bg-status-accent-surface pl-2 pr-0 text-small`.
        chips = chips.child(
            row()
                .key(mention_chip_key(&path))
                .role("listitem")
                .help(path.clone())
                .items_center()
                .gap(6.0)
                .min_h(40.0)
                .min_w(0.0)
                .pl(8.0)
                .radius(radius)
                .fill(p.status[0].surface)
                .child(icon(glyph, 14.0).color(p.accent_text).a11y_hidden())
                .child(
                    text(format!("@{name}"))
                        .font(rune::TextStyle { weight: 500.0, ..t.small })
                        .color(p.text)
                        .truncate()
                        .max_w(224.0),
                )
                .child(
                    row()
                        .key(format!("mention-remove-{path}"))
                        .role("button")
                        .label(format!("Remove mention {path}"))
                        .focusable(!disabled)
                        .aria_disabled(disabled)
                        .w(40.0)
                        .h(40.0)
                        .items_center()
                        .justify_center()
                        .radius(radius)
                        .hover_fill(p.list_hover)
                        .press_fill(p.list_selection)
                        .focus_fill(p.list_selection)
                        .no_focus_ring()
                        .child(icon(&lucide::X, 14.0).color(p.text3).a11y_hidden())
                        .on_press(move |h: &mut H, tx: &mut Tx| {
                            if h.composer().sending {
                                return;
                            }
                            let list = &mut h.composer_mut().mentions;
                            if index < list.len() {
                                let removed = list.remove(index);
                                announce_mention(h, format!("Removed {}.", removed.path));
                            }
                            tx.focus(COMPOSER_INPUT_KEY, false);
                        }),
                ),
        );
    }
    chips
}

/// Renders the `@` mention `"Workspace files"` listbox above the composer.
pub fn mention_picker<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> El {
    let Some(session) = mention_session(host) else {
        return el();
    };
    let state = host.composer();
    let selected_idx = session.active_index(state.mention_selected.as_deref());
    let MentionSession { trigger, candidates, files } = session;
    let count = candidates.len();
    let (status, announcement) = match files {
        MentionFiles::Failed => (Some("Files couldn't be listed."), "Files couldn't be listed.".to_owned()),
        MentionFiles::Loading => (Some("Loading files…"), "Loading files.".to_owned()),
        _ if count == 0 => (Some("No files match."), "No matching files.".to_owned()),
        _ => (None, format!("{count} file{}.", if count == 1 { "" } else { "s" })),
    };

    // `max-h-[min(20rem,48vh)] overflow-y-auto`: the list is its own scroller, as in `history.rs`.
    let mut list = col()
        .key(MENTION_LIST_KEY)
        .role("listbox")
        .label("Workspace files")
        .w_full()
        .padding(8.0)
        .pr(8.0 + SCROLLBAR_GUTTER)
        .max_h(320.0)
        .scroll(ScrollSpec::default());
    if let Some(status) = status {
        list = list.child(text(status).role("status").font(t.small).color(p.text2).min_h(36.0).px(10.0).py(8.0));
    }
    for (idx, (candidate, ranges)) in candidates.iter().enumerate() {
        let on = idx == selected_idx;
        let glyph = if candidate.kind == MentionKind::Directory { &lucide::FOLDER } else { &lucide::FILE_TEXT };
        let candidate_clone = candidate.clone();
        let trigger_clone = trigger.clone();
        let hover_path = candidate.path.clone();
        let parent = candidate
            .path
            .strip_suffix(candidate.name.as_str())
            .map(|p| p.trim_end_matches('/'))
            .filter(|p| !p.is_empty())
            .map(str::to_owned);
        // `flex min-h-9 items-center gap-2 rounded-menu px-2.5 py-1`, `bg-control` when selected.
        let mut option = row()
            .key(mention_option_key(&candidate.path))
            .role("option")
            .label(candidate.path.clone())
            .focus_selected(on)
            .items_center()
            .gap(8.0)
            .min_h(36.0)
            .px(10.0)
            .py(4.0)
            .radius(aiden_theme::generated::RADII.menu)
            .fill(if on { p.control } else { aiden_ui::pal::CLEAR })
            .hover_fill(if on { p.control } else { p.list_hover })
            .on_pointer_move_local(move |h: &mut H, _ev, _tx| {
                if h.composer().mention_selected.as_deref() != Some(hover_path.as_str()) {
                    h.composer_mut().mention_selected = Some(hover_path.clone());
                }
            })
            .on_press(move |h: &mut H, tx: &mut Tx| pick_mention(h, &trigger_clone, &candidate_clone, tx))
            .child(icon(glyph, 16.0).color(if on { p.text2 } else { p.text3 }).a11y_hidden())
            .child(match_text(&candidate.name, ranges, t.regular, p));
        if let Some(parent) = parent {
            option = option.child(text(parent).font(t.small).color(p.text3).truncate().min_w(0.0));
        }
        list = list.child(option);
    }

    let mut panel = col()
        .key(MENTION_PICKER_KEY)
        .radius(aiden_theme::generated::RADII.dialog)
        .fill(p.popover)
        .anchored_fit(COMPOSER_KEY.to_owned(), Side::Top, Align::Center, 8.0)
        // Keeps focus (and the caret) in the message box.
        .preserve_focus_on_press(true)
        // The corners clip inside the surface: Rune clips an element's own shadow with it.
        .child(col().w_full().min_h(0.0).shrink().clip_rounded(aiden_theme::generated::RADII.dialog).child(list))
        .child(super::sr_only(text(announcement).role("status").live_region(LiveRegion::Polite)));
    let width = state.shell_width - 24.0;
    if width > 0.0 {
        panel = panel.w(width);
    }
    popup_motion(shadows(panel, p.elevation.popover), PopupMotion::Popover(Side::Top), m)
}
