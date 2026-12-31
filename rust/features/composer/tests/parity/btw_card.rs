//! port-of: renderer/components/btw-card.test.tsx

use aiden_extensions::btw_shared::{BtwEventPayload, BtwEventV1, BtwTerminalStatus};
use aiden_feature_composer::{
    BTW_INPUT_KEY, BtwCardHost, BtwCardStatus, BtwCardView, BtwLiveView, btw_card, btw_slash_blocked_reason,
    reduce_btw_view,
};
use aiden_kernel::composer_keys::ComposerKeys;
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::{Pal, Type};
use rune::{Cx, El, Ime, TextEdit};

use crate::{all_texts, states};

struct FakeBtwHost {
    view: BtwCardView,
    draft: TextEdit,
    asked: Vec<String>,
    refuse_with: Option<String>,
    toasts: Vec<String>,
    closed: bool,
    keys: ComposerKeys,
}

impl FakeBtwHost {
    fn answered() -> Self {
        Self {
            view: BtwCardView {
                request_id: "btw-1".into(),
                question: "Why?".into(),
                answer: "Because.".into(),
                status: BtwCardStatus::Completed,
                message: None,
                has_history: true,
                context_trimmed: false,
            },
            draft: TextEdit::new(""),
            asked: vec![],
            refuse_with: None,
            toasts: vec![],
            closed: false,
            keys: ComposerKeys::defaults(aiden_core::Platform::MacOs),
        }
    }
}

impl BtwCardHost for FakeBtwHost {
    fn btw_draft(&self) -> &TextEdit {
        &self.draft
    }
    fn btw_draft_mut(&mut self) -> &mut TextEdit {
        &mut self.draft
    }
    fn btw_ask(&mut self, question: String) -> Result<(), String> {
        if let Some(err) = &self.refuse_with {
            return Err(err.clone());
        }
        self.asked.push(question);
        Ok(())
    }
    fn btw_cancel(&mut self) {}
    fn btw_clear(&mut self) {}
    fn btw_close(&mut self) {
        self.closed = true;
    }
    fn btw_keys(&self) -> ComposerKeys {
        self.keys.clone()
    }
    fn btw_toast_error(&mut self, message: &str) {
        self.toasts.push(message.to_owned());
    }
}

fn render_btw(host: &FakeBtwHost, _cx: &mut Cx<FakeBtwHost>) -> El {
    let p = Pal::fallback(Scheme::Dark);
    let t = Type::at(14.0, 12.0);
    btw_card::<FakeBtwHost>(&host.view, &host.draft, &p, &t)
}

/// ts: BTW follow-up ignores the Enter that confirms an IME composition
#[test]
fn btw_follow_up_ignores_the_enter_that_confirms_an_ime_composition() {
    let mut h = Harness::mount(FakeBtwHost::answered(), render_btw, (720.0, 600.0), false);
    h.settle();
    assert!(h.click(BTW_INPUT_KEY));
    h.settle();
    h.update(|s, _| {
        s.draft.text = "にほんご".to_owned();
        s.draft.set_caret(s.draft.text.len());
    });
    h.rt.ime(Ime::Preedit("に".to_owned(), Some((0, 3)), Vec::new()));
    h.rt.frame(0.0);
    h.press("Enter");
    h.settle();
    assert!(h.state().asked.is_empty(), "a composing Enter sent the follow-up");
    assert!(h.state().draft.is_composing());

    h.rt.ime(Ime::Preedit(String::new(), None, Vec::new()));
    h.rt.ime(Ime::Disabled);
    h.rt.frame(0.0);
    assert!(!h.state().draft.is_composing());
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().asked, vec!["にほんご"]);
    assert_eq!(h.state().draft.text, "");
}

/// ts: BTW follow-up keeps the question and reports the error when the send is refused
#[test]
fn btw_follow_up_keeps_the_question_and_reports_the_error_when_the_send_is_refused() {
    let mut host = FakeBtwHost::answered();
    host.refuse_with = Some("Side questions are not available.".into());
    let mut h = Harness::mount(host, render_btw, (720.0, 600.0), false);
    h.settle();
    assert!(h.click(BTW_INPUT_KEY));
    h.settle();
    h.update(|s, _| {
        s.draft.text = "why?".to_owned();
        s.draft.set_caret(s.draft.text.len());
    });
    h.settle();
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().toasts, vec!["Side questions are not available."]);
    assert_eq!(h.state().draft.text, "why?", "the follow-up text was dropped after the send failed");
}

/// ts: BTW reducer orders deltas, resets overflow attempts, and settles authoritatively
#[test]
fn btw_reducer_orders_deltas_resets_overflow_attempts_and_settles_authoritatively() {
    let view = reduce_btw_view(
        None,
        &BtwEventV1 {
            version: 1,
            chat_id: "chat-1".into(),
            request_id: "btw-1".into(),
            sequence: 0,
            payload: BtwEventPayload::Started { question: "Why?".into(), has_history: false, context_trimmed: false },
        },
    );
    let view = reduce_btw_view(
        view,
        &BtwEventV1 {
            version: 1,
            chat_id: "chat-1".into(),
            request_id: "btw-1".into(),
            sequence: 1,
            payload: BtwEventPayload::Delta { delta: "draft".into() },
        },
    );
    let view = reduce_btw_view(
        view,
        &BtwEventV1 {
            version: 1,
            chat_id: "chat-1".into(),
            request_id: "btw-1".into(),
            sequence: 2,
            payload: BtwEventPayload::Reset,
        },
    );
    let view = reduce_btw_view(
        view,
        &BtwEventV1 {
            version: 1,
            chat_id: "chat-1".into(),
            request_id: "btw-1".into(),
            sequence: 3,
            payload: BtwEventPayload::Terminal {
                status: BtwTerminalStatus::Completed,
                answer: Some("final".into()),
                message: None,
                context_trimmed: true,
            },
        },
    )
    .expect("settled view");
    assert_eq!(view.view.answer, "final");
    assert_eq!(view.view.status, BtwCardStatus::Completed);
    assert!(view.view.has_history);
    assert!(view.view.context_trimmed);
}

/// ts: BTW starting card disables cancel and close until the cancellable receipt exists
#[test]
fn btw_starting_card_disables_cancel_and_close_until_the_cancellable_receipt_exists() {
    let mut host = FakeBtwHost::answered();
    let starting = BtwLiveView {
        view: BtwCardView {
            request_id: "pending".into(),
            question: "What changed?".into(),
            answer: String::new(),
            status: BtwCardStatus::Starting,
            message: None,
            has_history: false,
            context_trimmed: false,
        },
        sequence: -1,
    };
    host.view = starting.view;
    let mut h = Harness::mount(host, render_btw, (720.0, 600.0), false);
    h.settle();
    assert!(states(&h, "button", "Cancel side question").contains(&"disabled".to_owned()));
    assert!(states(&h, "button", "Close side question").contains(&"disabled".to_owned()));
    let texts = all_texts(&h).join(" ");
    assert!(texts.contains("Questions and answers are not added to the transcript"));
}

/// ts: BTW composer dispatch returns before durable chat append
#[test]
fn btw_composer_dispatch_returns_before_durable_chat_append() {
    let mut h = Harness::mount(FakeBtwHost::answered(), render_btw, (720.0, 600.0), false);
    h.settle();
    assert!(h.click(BTW_INPUT_KEY));
    h.settle();
    h.update(|s, _| {
        s.draft.text = "quick question".to_owned();
        s.draft.set_caret(s.draft.text.len());
    });
    h.settle();
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().asked, vec!["quick question"]);
}

/// ts: BTW slash eligibility is scoped to ordinary chat surfaces
#[test]
fn btw_slash_eligibility_is_scoped_to_ordinary_chat_surfaces() {
    assert_eq!(
        btw_slash_blocked_reason(true, false, false),
        Some("Send the first message before asking a side question.")
    );
    assert!(btw_slash_blocked_reason(true, true, true).is_some());
    assert!(btw_slash_blocked_reason(false, true, false).is_some());
    assert_eq!(btw_slash_blocked_reason(true, true, false), None);
}

/// ts: BTW follow-up respects rebound composer submit/newline keys and Chromium keyCode 229 IME guard
#[test]
fn btw_follow_up_follows_the_persons_own_send_and_new_line_keys() {
    let mut host = FakeBtwHost::answered();
    host.keys = crate::composer_keys::swapped();
    let mut h = Harness::mount(host, render_btw, (720.0, 600.0), false);
    h.settle();
    assert!(h.click(BTW_INPUT_KEY));
    h.type_text("Line 1");

    // The Return that confirms an input method's word stays its own.
    h.rt.ime(Ime::Preedit("に".to_owned(), Some((0, 3)), Vec::new()));
    h.rt.frame(0.0);
    h.press("Enter");
    h.press("Meta+Enter");
    h.settle();
    assert!(h.state().asked.is_empty() && h.state().draft.is_composing());
    h.rt.ime(Ime::Preedit(String::new(), None, Vec::new()));
    h.rt.ime(Ime::Disabled);
    h.settle();
    assert_eq!(h.state().draft.text, "Line 1");

    h.press("Enter");
    h.settle();
    assert_eq!(h.state().draft.text, "Line 1\n");
    assert!(h.state().asked.is_empty());
    h.press("Meta+Enter");
    h.settle();
    assert_eq!(h.state().asked, ["Line 1"]);

    // A side question has one way to send, so the other send key asks it too.
    h.click(BTW_INPUT_KEY);
    h.type_text("Again");
    h.settle();
    assert_eq!(h.state().draft.text, "Again");
    h.press("Meta+Shift+Enter");
    h.settle();
    assert_eq!(h.state().asked, ["Line 1", "Again"]);
}
