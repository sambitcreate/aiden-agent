//! Authoritative settled-question presentation. No response, timeout or replay synthesis.
use crate::theme::{BODY, CAPTION, COMPOSER_PADDING, RADIUS_CARD, SPACE_LG, SPACE_SM, SPACE_XS};
use rune::{El, Shadow, col, text};
use rune_kit::Kit;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuestionRecapOutcome {
    Answered,
    Dismissed,
    Expired,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuestionRecapAnswer {
    Option(String),
    Multi(Vec<String>),
    Custom(String),
    Skipped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionRecapItem {
    pub question: String,
    pub header: String,
    pub answer: QuestionRecapAnswer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionRecap {
    /// Supplied by the authoritative timeline, never derived from local answer drafts.
    pub outcome: QuestionRecapOutcome,
    pub items: Vec<QuestionRecapItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionRecapRow {
    /// Stable timeline step identity. Root owns scope and replay replacement.
    pub id: String,
    /// Bounded presentation anchor, not an intra-prose timeline offset.
    pub after_message_id: String,
    pub recap: QuestionRecap,
}

fn safe_text(value: &str, maximum: usize) -> bool {
    !value.trim().is_empty()
        && value.chars().count() <= maximum
        && !value
            .chars()
            .any(|c| (c < '\u{20}' && c != '\n' && c != '\t') || c == '\u{7f}')
}

impl QuestionRecapRow {
    pub fn validate(&self) -> Result<(), String> {
        if !safe_text(&self.id, 1024) || !safe_text(&self.after_message_id, 1024) {
            return Err("Question recaps need bounded stable IDs and message anchors.".into());
        }
        self.recap.validate()
    }
}

impl QuestionRecap {
    /// Mirrors the frozen V1 recap bounds. The controller validates wire version/provenance.
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=4).contains(&self.items.len()) {
            return Err("Question recaps contain one to four items.".into());
        }
        for item in &self.items {
            if !safe_text(&item.question, 1000) || !safe_text(&item.header, 16) {
                return Err("Question recap text is invalid.".into());
            }
            let valid = match &item.answer {
                QuestionRecapAnswer::Skipped => true,
                QuestionRecapAnswer::Option(answer) => {
                    self.outcome == QuestionRecapOutcome::Answered && safe_text(answer, 60)
                }
                QuestionRecapAnswer::Multi(answers) => {
                    self.outcome == QuestionRecapOutcome::Answered
                        && (1..=5).contains(&answers.len())
                        && answers
                            .iter()
                            .collect::<std::collections::HashSet<_>>()
                            .len()
                            == answers.len()
                        && answers.iter().all(|answer| safe_text(answer, 60))
                }
                QuestionRecapAnswer::Custom(answer) => {
                    self.outcome == QuestionRecapOutcome::Answered && safe_text(answer, 1000)
                }
            };
            if !valid {
                return Err(
                    "Question recap answers do not match the authoritative outcome.".into(),
                );
            }
        }
        Ok(())
    }
}

fn answer_text(item: &QuestionRecapItem, outcome: QuestionRecapOutcome) -> String {
    match &item.answer {
        QuestionRecapAnswer::Option(answer) => answer.clone(),
        QuestionRecapAnswer::Multi(answers) => answers.join(", "),
        QuestionRecapAnswer::Custom(answer) => format!("“{answer}”"),
        QuestionRecapAnswer::Skipped => match outcome {
            QuestionRecapOutcome::Answered => "Skipped",
            QuestionRecapOutcome::Dismissed => "Dismissed",
            QuestionRecapOutcome::Expired => "No answer",
        }
        .into(),
    }
}

pub(super) fn view(row: &QuestionRecapRow, k: &Kit) -> El {
    // The full-snapshot setter is the entry boundary. Also fail closed if a caller bypasses it.
    if row.validate().is_err() {
        return col();
    }
    let mut cards = col()
        .key(format!("question-recap-{}", row.id))
        .role("list")
        .label("Your answers")
        .w_frac(0.8)
        .max_w(560.0)
        .self_end()
        .items_end()
        .gap(SPACE_SM);
    for (index, item) in row.recap.items.iter().enumerate() {
        let answer = answer_text(item, row.recap.outcome);
        let choice = matches!(
            item.answer,
            QuestionRecapAnswer::Option(_) | QuestionRecapAnswer::Multi(_)
        );
        let skipped = matches!(item.answer, QuestionRecapAnswer::Skipped);
        let card = col()
            .key(format!("question-recap-{}-item-{index}", row.id))
            .role("listitem")
            .label(&item.question)
            .description(&answer)
            .position_in_set(index + 1, row.recap.items.len())
            .w_full()
            .max_w(560.0)
            .shrink()
            .gap(SPACE_XS)
            .px(SPACE_LG)
            .py(COMPOSER_PADDING)
            .radius(RADIUS_CARD)
            .fill(k.c.layer_02)
            .box_shadow(Shadow {
                spread: 1.0,
                color: k.c.border_muted,
                inset: true,
                ..Default::default()
            })
            .child(
                text(&item.question)
                    .font(CAPTION)
                    .color(k.c.text_muted)
                    .wrap()
                    .selectable(true)
                    .a11y_hidden(),
            )
            .child(
                text(answer)
                    .font(if choice { k.ty.ui_medium } else { BODY })
                    .color(if skipped {
                        k.c.text_faint
                    } else {
                        k.c.text_base
                    })
                    .wrap()
                    .selectable(true)
                    .a11y_hidden(),
            );
        cards = cards.child(card);
    }
    cards
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{self, HostMode, MessageRow, UiState};
    use rune::{Env, Runtime};

    fn answered(id: &str, anchor: &str) -> QuestionRecapRow {
        QuestionRecapRow {
            id: id.into(),
            after_message_id: anchor.into(),
            recap: QuestionRecap {
                outcome: QuestionRecapOutcome::Answered,
                items: vec![
                    QuestionRecapItem {
                        question: "Which format should we use?".into(),
                        header: "Format".into(),
                        answer: QuestionRecapAnswer::Option("Plain text".into()),
                    },
                    QuestionRecapItem {
                        question: "Which checks should run?".into(),
                        header: "Checks".into(),
                        answer: QuestionRecapAnswer::Multi(vec![
                            "Keyboard".into(),
                            "Layout".into(),
                        ]),
                    },
                    QuestionRecapItem {
                        question: "Any extra guidance?".into(),
                        header: "Guidance".into(),
                        answer: QuestionRecapAnswer::Custom(
                            "Keep it small.\nPreserve the existing flow.".into(),
                        ),
                    },
                    QuestionRecapItem {
                        question: "Anything else?".into(),
                        header: "Optional".into(),
                        answer: QuestionRecapAnswer::Skipped,
                    },
                ],
            },
        }
    }
    fn terminal(outcome: QuestionRecapOutcome) -> QuestionRecapRow {
        let mut row = answered("terminal", "assistant");
        row.recap.outcome = outcome;
        for item in &mut row.recap.items {
            item.answer = QuestionRecapAnswer::Skipped;
        }
        row
    }
    fn state() -> UiState {
        let mut state = UiState::default();
        state.host_mode = Some(HostMode::Remote);
        state.connected = true;
        state.messages = vec![
            MessageRow {
                id: "user".into(),
                role: "user".into(),
                text: "Help me choose the next step.".into(),
                streaming: false,
            },
            MessageRow {
                id: "assistant".into(),
                role: "assistant".into(),
                text: "I have a few questions.".into(),
                streaming: false,
            },
        ];
        state
    }
    fn runtime(rows: Vec<QuestionRecapRow>, size: (f32, f32)) -> Runtime<UiState> {
        let mut state = state();
        state.reduced_motion = true;
        state.set_question_recaps(rows).unwrap();
        let mut runtime = Runtime::new(state, ui::view, size, Env::new(false, 1.0));
        runtime.frame(0.0);
        runtime
    }
    fn visible_text(rt: &Runtime<UiState>) -> Vec<String> {
        rt.elements().into_iter().filter_map(|e| e.text).collect()
    }
    fn recap_nodes(rt: &Runtime<UiState>) -> Vec<rune::ElementInfo> {
        rt.elements()
            .into_iter()
            .filter(|e| e.role == "list" && e.label.as_deref() == Some("Your answers"))
            .collect()
    }
    fn find_name<'a>(node: &'a serde_json::Value, name: &str) -> Option<&'a serde_json::Value> {
        if node["name"] == name {
            return Some(node);
        }
        node["children"]
            .as_array()?
            .iter()
            .find_map(|child| find_name(child, name))
    }
    #[test]
    fn renders_authoritative_option_multi_custom_and_skipped_as_plain_read_only_text() {
        let row = answered("step-1", "assistant");
        let mut rt = runtime(vec![row.clone()], (1200.0, 800.0));
        let strings = visible_text(&rt);
        for expected in [
            "Plain text",
            "Keyboard, Layout",
            "“Keep it small.\nPreserve the existing flow.”",
            "Skipped",
        ] {
            assert!(strings.iter().any(|s| s == expected), "missing {expected}");
        }
        assert_eq!(rt.state.question_recaps, vec![row]);
        let card = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("question-recap-step-1-item-0"))
            .unwrap();
        assert!(!card.focusable);
        let (x, y) = rt.find("question-recap-step-1-item-0").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(
            rt.state.pending_actions.is_empty(),
            "recaps emit no response intent"
        );
    }
    #[test]
    fn dismissed_and_expired_are_distinct_authoritative_unanswered_labels() {
        let dismissed = runtime(
            vec![terminal(QuestionRecapOutcome::Dismissed)],
            (1200.0, 800.0),
        );
        assert!(visible_text(&dismissed).iter().any(|s| s == "Dismissed"));
        assert!(
            !visible_text(&dismissed)
                .iter()
                .any(|s| s == "No answer" || s == "Skipped")
        );
        let expired = runtime(
            vec![terminal(QuestionRecapOutcome::Expired)],
            (1200.0, 800.0),
        );
        assert!(visible_text(&expired).iter().any(|s| s == "No answer"));
        assert!(
            !visible_text(&expired)
                .iter()
                .any(|s| s == "Dismissed" || s == "Skipped")
        );
    }
    #[test]
    fn snapshot_replacement_replay_and_anchor_order_never_append_local_recaps() {
        let first = answered("step-a", "assistant");
        let mut second = answered("step-b", "assistant");
        second.recap.items.truncate(1);
        second.recap.items[0].question = "Second snapshot entry".into();
        let mut rt = runtime(vec![second.clone(), first.clone()], (1200.0, 800.0));
        let ids: Vec<_> = recap_nodes(&rt)
            .into_iter()
            .map(|n| n.key.unwrap())
            .collect();
        assert_eq!(ids, ["question-recap-step-b", "question-recap-step-a"]);
        rt.state
            .set_question_recaps(vec![second.clone(), first.clone()])
            .unwrap();
        rt.invalidate();
        rt.frame(0.0);
        assert_eq!(
            recap_nodes(&rt).len(),
            2,
            "replay replaces a snapshot, not extends it"
        );
        rt.state.set_question_recaps(vec![first]).unwrap();
        rt.invalidate();
        rt.frame(0.0);
        fn count(node: &serde_json::Value) -> usize {
            usize::from(node["role"] == "list" && node["name"] == "Your answers")
                + node["children"]
                    .as_array()
                    .map_or(0, |kids| kids.iter().map(count).sum())
        }
        assert_eq!(
            count(&rt.accessibility_json()),
            1,
            "the active accessibility tree must withdraw the removed recap immediately"
        );
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(recap_nodes(&rt).len(), 1);
        assert!(
            !visible_text(&rt)
                .iter()
                .any(|s| s == "Second snapshot entry")
        );
        rt.state.set_question_recaps(vec![]).unwrap();
        rt.invalidate();
        rt.frame(0.0);
        assert_eq!(count(&rt.accessibility_json()), 0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(recap_nodes(&rt).is_empty());
    }
    #[test]
    fn orphans_stay_hidden_until_their_message_anchor_exists() {
        let mut rt = runtime(vec![answered("orphan", "later")], (1200.0, 800.0));
        assert!(recap_nodes(&rt).is_empty());
        assert_eq!(rt.state.question_recaps.len(), 1);
        rt.state.messages.push(MessageRow {
            id: "later".into(),
            role: "assistant".into(),
            text: "The authoritative anchor arrives.".into(),
            streaming: false,
        });
        rt.invalidate();
        rt.frame(0.0);
        assert_eq!(recap_nodes(&rt).len(), 1);
        let nodes = rt.elements();
        let anchor = nodes
            .iter()
            .position(|n| n.key.as_deref() == Some("message-later"))
            .unwrap();
        let recap = nodes
            .iter()
            .position(|n| n.key.as_deref() == Some("question-recap-orphan"))
            .unwrap();
        assert!(anchor < recap);
    }
    #[test]
    fn duplicate_ids_and_invalid_snapshots_reject_atomically() {
        let original = answered("kept", "assistant");
        let mut state = state();
        state.set_question_recaps(vec![original.clone()]).unwrap();
        assert!(
            state
                .set_question_recaps(vec![answered("dup", "user"), answered("dup", "assistant")])
                .is_err()
        );
        assert_eq!(state.question_recaps, vec![original.clone()]);
        let mut malformed = answered("bad", "assistant");
        malformed.recap.outcome = QuestionRecapOutcome::Expired;
        assert!(
            state
                .set_question_recaps(vec![answered("valid", "assistant"), malformed])
                .is_err()
        );
        assert_eq!(state.question_recaps, vec![original.clone()]);
        let mut malformed = answered("bad", "assistant");
        malformed.recap.items[1].answer =
            QuestionRecapAnswer::Multi(vec!["Same".into(), "Same".into()]);
        assert!(state.set_question_recaps(vec![malformed]).is_err());
        assert_eq!(state.question_recaps, vec![original]);
    }
    #[test]
    fn provided_strings_order_and_unicode_are_preserved_without_reconstruction() {
        let mut row = answered("literal", "assistant");
        row.recap.items.truncate(3);
        row.recap.items[0].answer = QuestionRecapAnswer::Option("*Literal* (Recommended)".into());
        row.recap.items[1].answer =
            QuestionRecapAnswer::Multi(vec!["Zebra".into(), "Alpha".into()]);
        row.recap.items[2].answer = QuestionRecapAnswer::Custom("  Line one\n\t🦀 日本語  ".into());
        let rt = runtime(vec![row.clone()], (1200.0, 800.0));
        let text = visible_text(&rt);
        assert!(text.iter().any(|s| s == "*Literal* (Recommended)"));
        assert!(text.iter().any(|s| s == "Zebra, Alpha"));
        assert!(text.iter().any(|s| s == "“  Line one\n\t🦀 日本語  ”"));
        assert_eq!(rt.state.question_recaps, vec![row]);
    }
    #[test]
    fn recap_bounds_follow_v1_codepoints_and_reject_unsafe_controls() {
        let mut row = answered("bounds", "assistant");
        row.recap.items[2].answer = QuestionRecapAnswer::Custom("🦀".repeat(1000));
        assert!(row.validate().is_ok());
        row.recap.items[2].answer = QuestionRecapAnswer::Custom("🦀".repeat(1001));
        assert!(row.validate().is_err());
        row = answered("bounds", "assistant");
        row.recap.items[0].question = "Line\u{0}with control".into();
        assert!(row.validate().is_err());
        row = answered("bounds", "assistant");
        row.recap.items[0].answer = QuestionRecapAnswer::Option("bad\u{7f}".into());
        assert!(row.validate().is_err());
        row = answered("bounds", "assistant");
        row.recap.items[1].answer = QuestionRecapAnswer::Multi(vec![]);
        assert!(row.validate().is_err());
        row = answered("bounds", "assistant");
        row.recap.items.clear();
        assert!(row.validate().is_err());
        row = answered("bounds", "assistant");
        row.recap.items.push(row.recap.items[0].clone());
        assert!(row.validate().is_err());
    }
    #[test]
    fn accessibility_exposes_ordered_read_only_answers_with_no_action_controls() {
        let rt = runtime(vec![answered("a11y", "assistant")], (1200.0, 800.0));
        let tree = rt.accessibility_json();
        let group = find_name(&tree, "Your answers").unwrap();
        assert_eq!(group["role"], "list");
        let item = find_name(group, "Any extra guidance?").unwrap();
        assert_eq!(item["role"], "list-item");
        assert_eq!(
            item["description"],
            "“Keep it small.\nPreserve the existing flow.”"
        );
        assert_eq!(item["position"], 3);
        assert_eq!(group["setSize"], 4);
        assert!(
            !item["actions"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == "click"))
        );
    }
    #[test]
    fn long_recap_wraps_in_the_trailing_fraction_without_hiding_composer_actions() {
        for size in [(680.0, 560.0), (1200.0, 800.0)] {
            let mut row = answered("long", "assistant");
            row.recap.items.truncate(1);
            row.recap.items[0].question = "A long wrapping question. ".repeat(35);
            row.recap.items[0].answer =
                QuestionRecapAnswer::Custom("A long answer with 日本語 and 🦀. ".repeat(30));
            let rt = runtime(vec![row], size);
            let nodes = rt.elements();
            let group = recap_nodes(&rt).pop().unwrap();
            let transcript = nodes
                .iter()
                .find(|n| n.key.as_deref() == Some("transcript-content"))
                .unwrap();
            let card = nodes
                .iter()
                .find(|n| n.key.as_deref() == Some("question-recap-long-item-0"))
                .unwrap();
            assert!(
                group.rect[0] >= transcript.rect[0]
                    && group.rect[0] + group.rect[2] <= transcript.rect[0] + transcript.rect[2]
            );
            assert!(
                card.rect[2] <= group.rect[2] + 0.1,
                "card width {:?} exceeds group {:?}",
                card.rect,
                group.rect
            );
            assert!(card.rect[3] > 100.0, "long text must wrap");
            let action = nodes
                .iter()
                .find(|n| n.key.as_deref() == Some("send"))
                .unwrap();
            assert!(action.rect[1] >= 0.0 && action.rect[1] + action.rect[3] <= size.1);
        }
    }
    #[test]
    fn a_question_submission_cannot_manufacture_a_settled_recap() {
        use crate::ui::{
            QuestionAnswer, QuestionDisplayState, QuestionOption, QuestionPrompt, QuestionSpec,
            UiAction,
        };
        let mut s = state();
        s.set_pending_question(
            Some(QuestionPrompt {
                binding: "owned-ui".into(),
                prompt_id: "q-pending".into(),
                expires_at: None,
                questions: vec![QuestionSpec {
                    header: "Pick".into(),
                    question: "Which option?".into(),
                    multi_select: false,
                    options: vec![
                        QuestionOption {
                            label: "One".into(),
                            description: "First".into(),
                        },
                        QuestionOption {
                            label: "Two".into(),
                            description: "Second".into(),
                        },
                    ],
                }],
            }),
            QuestionDisplayState::Ready,
        )
        .unwrap();
        s.dispatch(UiAction::SubmitQuestion {
            binding: "owned-ui".into(),
            prompt_id: "q-pending".into(),
            cancelled: false,
            answers: vec![QuestionAnswer::Option {
                question_index: 0,
                answer: "One".into(),
            }],
        });
        assert_eq!(s.pending_actions.len(), 1);
        assert!(
            s.question_recaps.is_empty(),
            "only authoritative timeline snapshots supply recaps"
        );
        s.pending_question.as_mut().unwrap().display = QuestionDisplayState::Unknown;
        s.set_question_recaps(vec![answered("authoritative-step", "assistant")])
            .unwrap();
        assert_eq!(
            s.pending_question.as_ref().unwrap().display,
            QuestionDisplayState::Unknown,
            "a read-only recap cannot settle an unresolved response receipt/presentation"
        );
        assert_eq!(
            s.pending_actions.len(),
            1,
            "a recap neither resends nor clears the existing intent"
        );
    }
}
