//! A chat row's trailing status (TS `chat-row-status.tsx`): attention states as soft semantic
//! pills (no borders), Working as the helix-twist mark, Idle as nothing. Unread is independent of
//! the state; an unseen failed turn says Failed in place of the dot.

use aiden_icons::lucide;
use aiden_shared::chat_row_state::{CHAT_ROW_FAILED_LABEL, ChatRowState};
use aiden_theme::generated::RADII;
use aiden_ui::activity_mark::{self, ActivityMark, MarkProps};
use aiden_ui::pal::Tone;
use rune::{Color, El, el, icon, row, text};

use crate::look::Look;

/// The mark the Working status shows.
pub const WORKING_MARK: &str = "helix-twist";

/// A soft pill: `h-5 rounded-pill px-1.5 text-mini font-medium`, an icon and a visible word,
/// both hidden from assistive tech under the pill's one label.
#[allow(clippy::too_many_arguments, reason = "a pill's parts")]
fn pill(
    key: String,
    label: &str,
    tooltip: &str,
    glyph: &'static rune::Icon,
    word: &str,
    ink: Color,
    surface: Color,
    look: &Look,
) -> El {
    row()
        .key(key)
        .role("image")
        .label(label.to_owned())
        .help(tooltip.to_owned())
        .items_center()
        .gap(4.0)
        .h(20.0)
        .px(6.0)
        .radius(RADII.pill)
        .fill(surface)
        .child(icon(glyph, 14.0).color(ink).a11y_hidden())
        .child(
            text(word.to_owned())
                .font(rune::TextStyle { weight: aiden_ui::typo::weight::MEDIUM, ..look.t.mini })
                .color(ink)
                .a11y_hidden(),
        )
}

/// The trailing status, keyed under `key`, and the labels it adds to the row's name. `None` for
/// an idle read row.
pub fn chat_row_status(
    key: &str,
    state: ChatRowState,
    unread: bool,
    failed: bool,
    mark_time: f64,
    look: &Look,
) -> Option<(El, Vec<String>)> {
    if state == ChatRowState::Idle && !unread {
        return None;
    }
    let p = &look.p;
    let mut labels = Vec::new();
    let mut c = row().key(format!("{key}-status")).items_center().gap(4.0);
    match state {
        ChatRowState::NeedsApproval => {
            let ink = p.status(Tone::Warning);
            labels.push(state.label().to_owned());
            c = c.child(pill(
                format!("{key}-approval"),
                state.label(),
                state.label(),
                &lucide::SHIELD_ALERT,
                "Approve",
                ink.ink,
                ink.surface,
                look,
            ));
        }
        ChatRowState::NeedsInput => {
            let ink = p.status(Tone::Accent);
            labels.push(state.label().to_owned());
            c = c.child(pill(
                format!("{key}-input"),
                state.label(),
                state.label(),
                &lucide::MESSAGE_CIRCLE_QUESTION_MARK,
                "Reply",
                ink.ink,
                ink.surface,
                look,
            ));
        }
        ChatRowState::Working => {
            labels.push(state.label().to_owned());
            let mark = ActivityMark::parse(WORKING_MARK).map(|mark| {
                activity_mark::view(
                    MarkProps { mark, size: 14.0, active: true, level: None },
                    p.accent_text,
                    look.reduced,
                    mark_time,
                )
            });
            let mut w = el()
                .key(format!("{key}-working"))
                .role("image")
                .label(state.label().to_owned())
                .help(state.label().to_owned())
                .size(20.0, 20.0)
                .items_center()
                .justify_center();
            if let Some(mark) = mark {
                w = w.child(mark);
            }
            c = c.child(w);
        }
        ChatRowState::Idle => {}
    }
    if unread && failed {
        let ink = p.status(Tone::Red);
        labels.push(CHAT_ROW_FAILED_LABEL.to_owned());
        c = c.child(pill(
            format!("{key}-failed"),
            CHAT_ROW_FAILED_LABEL,
            "The last run failed",
            &lucide::CIRCLE_ALERT,
            CHAT_ROW_FAILED_LABEL,
            ink.ink,
            ink.surface,
            look,
        ));
    } else if unread {
        labels.push("Unread".to_owned());
        c = c.child(
            el().key(format!("{key}-unread"))
                .role("image")
                .label("Unread")
                .help("New reply")
                .size(20.0, 20.0)
                .items_center()
                .justify_center()
                .child(el().size(8.0, 8.0).radius(RADII.pill).fill(p.fill_accent.rest).a11y_hidden()),
        );
    }
    Some((c, labels))
}
