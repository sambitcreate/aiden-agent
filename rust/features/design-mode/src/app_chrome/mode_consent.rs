//! Aiden's "Open design mode?" consent card (`renderer/design/design-mode-consent.tsx`).

use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::toast::{ToastKind, ToastSpec};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, icon, row, text};

use crate::app_chrome::design_mode::{DesignModeSource, DesignModeStore};

/// Fallback error toast when answering the consent card fails.
pub const MODE_CONSENT_ANSWER_FAILED: &str = "Design mode could not be turned on.";

/// Info toast when Aiden is no longer waiting for the consent answer.
pub const CONSENT_EXPIRED_NOTICE: &str = "Aiden is no longer waiting for this answer.";

/// A pending request from main asking the user to enter design mode (`DesignModeConsentRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignModeConsentRequest {
    pub request_id: String,
    pub chat_id: String,
    pub reason: String,
}

/// User choice on the design-mode consent card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DesignModeConsentChoice {
    Enter,
    Decline,
}

impl DesignModeConsentChoice {
    /// Wire string (`"enter"` or `"decline"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enter => "enter",
            Self::Decline => "decline",
        }
    }
}

/// Window-wide store for pending design-mode consent cards, one per chat.
#[derive(Debug, Clone, Default)]
pub struct DesignModeConsentStore {
    waiting: BTreeMap<String, DesignModeConsentRequest>,
    answering: BTreeMap<String, DesignModeConsentChoice>,
    pub answer_calls: Vec<(String, DesignModeConsentChoice)>,
    now_ms: f64,
}

impl DesignModeConsentStore {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets every waiting card and recorded call (for test isolation).
    pub fn reset(&mut self) {
        self.waiting.clear();
        self.answering.clear();
        self.answer_calls.clear();
    }

    /// Receives a `designCanvas:consent` notification.
    pub fn receive_request(&mut self, request: DesignModeConsentRequest) {
        if request.request_id.is_empty() || request.chat_id.is_empty() {
            return;
        }
        self.waiting.insert(request.chat_id.clone(), request);
    }

    /// Receives a `designCanvas:consentClosed` notification.
    pub fn receive_closed(&mut self, request_id: &str) {
        self.waiting.retain(|_, req| req.request_id != request_id);
        self.answering.remove(request_id);
    }

    /// The card currently waiting for `chat_id`, if any.
    pub fn waiting_for(&self, chat_id: Option<&str>) -> Option<&DesignModeConsentRequest> {
        let chat_id = chat_id?;
        self.waiting.get(chat_id)
    }

    /// Whether an answer is currently in flight for `request_id`.
    pub fn answering(&self, request_id: &str) -> Option<DesignModeConsentChoice> {
        self.answering.get(request_id).copied()
    }

    /// Starts answering `request_id` with `choice`, noting the pending layout entry when entering.
    /// Returns `true` when the answer started (false if already answering or unknown).
    pub fn begin_answer(
        &mut self,
        request_id: &str,
        choice: DesignModeConsentChoice,
        design_mode: &mut DesignModeStore,
    ) -> bool {
        if self.answering.contains_key(request_id) {
            return false;
        }
        let Some(chat_id) = self.waiting.values().find(|r| r.request_id == request_id).map(|r| r.chat_id.clone())
        else {
            return false;
        };
        self.answering.insert(request_id.to_owned(), choice);
        self.answer_calls.push((request_id.to_owned(), choice));
        if choice == DesignModeConsentChoice::Enter {
            design_mode.note_pending_design_entry(&chat_id, DesignModeSource::Card);
        }
        true
    }

    /// Settles an in-flight answer with `Ok(accepted)` or `Err(message)`.
    pub fn finish_answer(&mut self, request_id: &str, result: Result<bool, String>, design_mode: &mut DesignModeStore) {
        let choice = self.answering.remove(request_id);
        let chat_id = self.waiting.values().find(|r| r.request_id == request_id).map(|r| r.chat_id.clone());
        match result {
            Ok(true) => {}
            Ok(false) => {
                if choice == Some(DesignModeConsentChoice::Enter)
                    && let Some(ref cid) = chat_id
                {
                    design_mode.forget_pending_design_entry(cid);
                }
                self.now_ms += 1.0;
                design_mode.toasts.push(
                    ToastSpec {
                        kind: ToastKind::Info,
                        title: CONSENT_EXPIRED_NOTICE.to_owned(),
                        ..ToastSpec::default()
                    },
                    48.0,
                    self.now_ms,
                );
            }
            Err(message) => {
                if choice == Some(DesignModeConsentChoice::Enter)
                    && let Some(ref cid) = chat_id
                {
                    design_mode.forget_pending_design_entry(cid);
                }
                self.now_ms += 1.0;
                let title = if message.is_empty() { MODE_CONSENT_ANSWER_FAILED.to_owned() } else { message };
                design_mode.toasts.push(
                    ToastSpec { kind: ToastKind::Error, title, ..ToastSpec::default() },
                    48.0,
                    self.now_ms,
                );
            }
        }
        if let Some(cid) = chat_id
            && self.waiting.get(&cid).is_some_and(|r| r.request_id == request_id)
        {
            self.waiting.remove(&cid);
        }
    }
}

/// Callback invoked when the user presses `Not now` or `Enter design mode`.
pub type ModeConsentAnswerHandler<S> = Rc<dyn Fn(&mut S, &str, DesignModeConsentChoice, &mut Tx)>;

/// Builds the Rune `DesignModeConsentCard` view (`renderer/design/design-mode-consent.tsx`).
pub fn design_mode_consent_card_view<S: 'static>(
    request: &DesignModeConsentRequest,
    answering: Option<DesignModeConsentChoice>,
    on_answer: ModeConsentAnswerHandler<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let req_id_decline = request.request_id.clone();
    let req_id_enter = request.request_id.clone();
    let on_decline = on_answer.clone();
    let on_enter = on_answer;
    let disabled = answering.is_some();

    let mut copy =
        col().min_w(0.0).grow(1.0).gap(2.0).child(text("Open design mode?").font(t.small_strong).color(p.text));
    if !request.reason.is_empty() {
        copy = copy.child(text(request.reason.clone()).font(t.small).color(p.text2).wrap());
    }
    copy = copy.child(
        text("A design canvas opens beside this chat. You can leave it any time.").font(t.small).color(p.text3).wrap(),
    );

    let enter_label =
        if answering == Some(DesignModeConsentChoice::Enter) { "Opening…" } else { "Enter design mode" };

    col()
        .key(format!("design-mode-consent-{}", request.request_id))
        .role("group")
        .label("Aiden asks to open design mode")
        .radius(RADII.card)
        .fill(p.well)
        .padding(12.0)
        .gap(8.0)
        .child(
            row()
                .items_start()
                .gap(8.0)
                .child(icon(&lucide::PENCIL_RULER, 14.0).color(p.text2).a11y_hidden().mt(2.0))
                .child(copy),
        )
        .child(
            row()
                .justify_end()
                .items_center()
                .gap(6.0)
                .child(
                    Button::<S>::new(format!("design-mode-consent-decline-{}", request.request_id), "Not now")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .disabled(disabled)
                        .on_press(move |s, tx| on_decline(s, &req_id_decline, DesignModeConsentChoice::Decline, tx))
                        .build(p, t),
                )
                .child(
                    Button::<S>::new(format!("design-mode-consent-enter-{}", request.request_id), enter_label)
                        .variant(Variant::Accent)
                        .size(Size::Small)
                        .disabled(disabled)
                        .on_press(move |s, tx| on_enter(s, &req_id_enter, DesignModeConsentChoice::Enter, tx))
                        .build(p, t),
                ),
        )
}
