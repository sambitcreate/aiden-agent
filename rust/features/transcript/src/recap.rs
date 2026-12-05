//! `AskUserQuestionRecap` (`renderer/components/ask-user-question-recap.tsx`): the settled
//! questionnaire, each question with the owner's choice beneath it, right-aligned like the
//! owner's own messages.

use aiden_composer_core::ask_user_question::{AskUserQuestionRecap, AskUserRecapKind, AskUserRecapOutcome};
use aiden_markdown::MarkdownTheme;
use rune::{El, col, row, text};

use crate::strings::{DISMISSED, NO_ANSWER, SKIPPED, YOUR_ANSWERS};

/// What an unanswered question says.
pub fn unanswered_label(outcome: AskUserRecapOutcome) -> &'static str {
    match outcome {
        AskUserRecapOutcome::Expired => NO_ANSWER,
        AskUserRecapOutcome::Dismissed => DISMISSED,
        AskUserRecapOutcome::Answered => SKIPPED,
    }
}

/// `max-w-[min(80%,35rem)]`.
const RECAP_MAX_W: f32 = 560.0;

/// The recap list, keyed `key`.
pub fn view(key: &str, recap: &AskUserQuestionRecap, theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let mut list = col().key(key.to_owned()).role("list").label(YOUR_ANSWERS).items_end().gap(8.0).max_w(RECAP_MAX_W);
    for (i, item) in recap.items.iter().enumerate() {
        let answer = match item.kind {
            AskUserRecapKind::Skipped => text(unanswered_label(recap.outcome)).font(t.regular).color(p.text3),
            AskUserRecapKind::Custom => text(format!("“{}”", item.answers.first().map_or("", String::as_str)))
                .font(t.regular)
                .color(p.text)
                .wrap(),
            AskUserRecapKind::Option | AskUserRecapKind::Multi => {
                text(item.answers.join(", ")).font(rune::TextStyle { weight: 500.0, ..t.regular }).color(p.text).wrap()
            }
        };
        list = list.child(
            col()
                .key(format!("{key}-{i}"))
                .role("listitem")
                .radius(aiden_theme::generated::RADII.card)
                .fill(p.well)
                .px(14.0)
                .py(10.0)
                .child(text(item.question.clone()).font(t.small).color(p.text2).wrap().selectable(true))
                .child(answer.mt(4.0).selectable(true)),
        );
    }
    row().w_full().justify_end().child(list)
}
