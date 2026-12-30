//! Review comment chips above the message box (`renderer/components/review-comment-chip.tsx`).

use aiden_composer_core::review_comments::{ReviewComment, ReviewCommentSource, format_review_comments_for_prompt};
use aiden_icons::lucide;
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, Tx, col, icon, row, text};

use super::chip_popover::{
    CardFrame, CopyButton, OpenCard, card_frame, copy_button, hover_chip, mono, remove_button, scrolling, toggle,
};
use crate::ComposerHost;

/// Key of the `"Attached review comments"` list.
pub const REVIEW_COMMENT_CHIPS_KEY: &str = "composer-review-comments";

/// `MAX_PREVIEW_LINES`: how many of the commented lines the card shows.
const MAX_PREVIEW_LINES: usize = 14;
/// `w-[min(92vw,380px)] max-h-[min(70vh,480px)]`.
const CARD_SIZE: [f32; 2] = [380.0, 480.0];

/// A chip's key (`data-review-comment-chip={id}`).
pub fn review_comment_chip_key(id: &str) -> String {
    format!("review-comment-chip-{id}")
}

fn source_icon(comment: &ReviewComment) -> &'static rune::Icon {
    match comment.source {
        ReviewCommentSource::Diff => &lucide::GIT_COMPARE_ARROWS,
        ReviewCommentSource::File => &lucide::FILE_CODE_2,
    }
}

/// `ReviewCommentChips`: one chip for each comment. `None` when there is none.
pub fn review_comment_chips<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> Option<El> {
    let state = host.composer();
    if state.chips.review_comments.is_empty() {
        return None;
    }
    let mut list =
        row().key(REVIEW_COMMENT_CHIPS_KEY).role("list").label("Attached review comments").flex_wrap().gap(6.0);
    let mut open_card = None;
    for comment in &state.chips.review_comments {
        let chip = review_comment_chip_key(&comment.id);
        let card = state.chip_popover.card(&chip, host.now_ms());
        list = list.child(review_comment_chip::<H>(comment, &chip, card, state.sending, p, t));
        if let Some(card) = card {
            open_card = Some(review_comment_card::<H>(comment, &chip, card, m, p, t));
        }
    }
    let mut out = col().key("composer-review-comments-row").w_full().px(6.0).mb(6.0).child(list);
    if let Some(card) = open_card {
        out = out.child(card);
    }
    Some(out)
}

fn trigger_key(chip: &str) -> String {
    format!("{chip}-trigger")
}

fn review_comment_chip<H: ComposerHost + 'static>(
    comment: &ReviewComment,
    chip: &str,
    card: Option<OpenCard>,
    disabled: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let pinned = card.is_some_and(|card| card.pinned);
    let (pressed, hovered, removed) = (chip.to_owned(), chip.to_owned(), comment.id.clone());
    let trigger = row()
        .key(trigger_key(chip))
        .role("button")
        .label(format!("Inspect review comment on {} {}", comment.file_path, comment.range_label))
        .expanded(card.is_some())
        .focusable(true)
        .press_on_return()
        .items_center()
        .gap(6.0)
        .min_h(36.0)
        .min_w(0.0)
        .pl(10.0)
        .pr(6.0)
        .radius(aiden_theme::generated::RADII.control)
        .on_hover_change(move |h: &mut H, inside: bool, tx: &mut Tx| hover_chip(h, &hovered, inside, tx))
        .on_press(move |h: &mut H| toggle(h, &pressed))
        .child(icon(source_icon(comment), 14.0).color(p.accent_text).a11y_hidden())
        .child(
            text(format!("{} · {}", comment.file_name(), comment.range_label))
                .font(mono(t.small, t))
                .color(p.text)
                .truncate()
                .max_w(224.0),
        );
    row()
        .key(chip.to_owned())
        .role("listitem")
        .items_center()
        .min_h(36.0)
        .min_w(0.0)
        .pr(2.0)
        .radius(aiden_theme::generated::RADII.control)
        .fill(if pinned { p.list_selection } else { p.control })
        .hover_fill(if pinned { p.list_selection } else { p.control_hover })
        .child(trigger)
        .child(remove_button::<H>(
            format!("{chip}-remove"),
            format!("Remove {} {}", comment.file_name(), comment.range_label),
            disabled,
            move |h| {
                crate::review_comments::remove_review_comment(h.composer_mut(), &removed);
            },
            p,
        ))
}

fn review_comment_card<H: ComposerHost + 'static>(
    comment: &ReviewComment,
    chip: &str,
    card: OpenCard,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let copy = CopyButton {
        payload: format_review_comments_for_prompt(std::slice::from_ref(comment)),
        label: "Copy review comment",
        copied_label: "Copied review comment",
        help: "Copy review comment",
        failed: "Couldn't copy review comment.",
    };
    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .px(12.0)
        .py(8.0)
        .fill(p.well)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.separator)
        .child(
            row()
                .min_w(0.0)
                .shrink()
                .items_center()
                .gap(6.0)
                .child(icon(source_icon(comment), 14.0).color(p.accent_text).a11y_hidden())
                .child(
                    text(comment.file_path.clone())
                        .font(mono(t.small_strong, t))
                        .color(p.text)
                        .truncate()
                        .min_w(0.0)
                        .shrink()
                        .help(comment.file_path.clone()),
                ),
        )
        .child(
            row()
                .items_center()
                .gap(4.0)
                .child(badge(comment.range_label.clone(), BadgeColor::Blue, true, p, t))
                .child(copy_button::<H>(chip, card, copy, p, t)),
        );
    let mut content = col().w_full().min_h(0.0).clip_rounded(aiden_theme::generated::RADII.popover).child(header);
    if !comment.comment.is_empty() {
        let note = text(comment.comment.clone()).font(t.small).color(p.text).wrap();
        content = content
            .child(scrolling(208.0).px(12.0).py(8.0).border_sides([0.0, 0.0, 1.0, 0.0], p.separator).child(note));
    }
    if !comment.excerpt.is_empty() {
        content = content.child(excerpt(comment, p, t));
    }
    let frame = CardFrame {
        chip,
        trigger: trigger_key(chip),
        label: comment.file_path.clone(),
        width: CARD_SIZE[0],
        max_height: CARD_SIZE[1],
    };
    card_frame::<H>(frame, card.pinned, m, p)(content)
}

/// The first commented lines, with the added and removed ones of a diff tinted.
fn excerpt(comment: &ReviewComment, p: &Pal, t: &Type) -> El {
    let mut lines = col().min_w(CARD_SIZE[0]);
    for line in comment.excerpt.split('\n').take(MAX_PREVIEW_LINES) {
        let mut shown = row().w_full().px(12.0).py(2.0);
        if comment.source == ReviewCommentSource::Diff {
            if line.starts_with('+') {
                shown = shown.fill(p.status(Tone::Green).surface);
            } else if line.starts_with('-') {
                shown = shown.fill(p.status(Tone::Red).surface);
            }
        }
        let line = if line.is_empty() { " " } else { line };
        lines = lines.child(shown.child(text(line).font(mono(t.mini, t)).color(p.text).nowrap()));
    }
    let mut out = scrolling(208.0).py(6.0).fill(p.background).child(row().w_full().scroll_x().child(lines));
    let omitted = comment.excerpt.split('\n').count().saturating_sub(MAX_PREVIEW_LINES);
    if omitted > 0 {
        let noun = if omitted == 1 { "line" } else { "lines" };
        out = out.child(text(format!("+{omitted} more {noun}")).font(t.mini).color(p.text3).px(12.0).pt(4.0));
    }
    out
}
