//! port-of: renderer/design/design-mode-consent.test.tsx

use std::rc::Rc;

use aiden_feature_design_mode::app_chrome::design_mode::{DesignModeSource, DesignModeStore};
use aiden_feature_design_mode::app_chrome::mode_consent::{
    DesignModeConsentChoice, DesignModeConsentRequest, DesignModeConsentStore, design_mode_consent_card_view,
};
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::{Pal, Type};
use rune::{Cx, El, col, text};

struct ModeConsentHarnessState {
    design_mode: DesignModeStore,
    consent: DesignModeConsentStore,
    chats: Vec<String>,
    answer_result: Result<bool, String>,
}

impl ModeConsentHarnessState {
    fn new(chats: &[&str], answer_result: Result<bool, String>) -> Self {
        Self {
            design_mode: DesignModeStore::new(true),
            consent: DesignModeConsentStore::new(),
            chats: chats.iter().map(|s| (*s).to_owned()).collect(),
            answer_result,
        }
    }

    fn ask(&mut self, request_id: &str, chat_id: &str, reason: &str) {
        self.consent.receive_request(DesignModeConsentRequest {
            request_id: request_id.to_owned(),
            chat_id: chat_id.to_owned(),
            reason: reason.to_owned(),
        });
    }
}

fn consent_slots_view(s: &ModeConsentHarnessState, _cx: &mut Cx<ModeConsentHarnessState>) -> El {
    let p = Pal::fallback(Scheme::Light);
    let t = Type::at(14.0, 13.0);
    let on_answer =
        Rc::new(|st: &mut ModeConsentHarnessState, req_id: &str, choice: DesignModeConsentChoice, _: &mut rune::Tx| {
            if st.consent.begin_answer(req_id, choice, &mut st.design_mode) {
                let outcome = st.answer_result.clone();
                st.consent.finish_answer(req_id, outcome, &mut st.design_mode);
            }
        });
    let mut root = col().w_full().h_full().fill(p.window_base).gap(8.0);
    for chat_id in &s.chats {
        if let Some(req) = s.consent.waiting_for(Some(chat_id)) {
            root = root.child(design_mode_consent_card_view(
                req,
                s.consent.answering(&req.request_id),
                on_answer.clone(),
                &p,
                &t,
            ));
        } else {
            root = root.child(text("No card").key(format!("no-card-{chat_id}")).font(t.regular).color(p.text2));
        }
    }
    root
}

fn all_text(h: &Harness<ModeConsentHarnessState>) -> String {
    h.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join("\n")
}

/// ts: Aiden's card shows its reason in the chat it asked about, and nowhere else
#[test]
fn card_shows_reason_in_asked_chat_and_nowhere_else() {
    let mut h = Harness::mount(
        ModeConsentHarnessState::new(&["chat-1", "chat-2"], Ok(true)),
        consent_slots_view,
        (600.0, 400.0),
        false,
    );
    h.update(|s, _| s.ask("r1", "chat-1", "Comparing three directions is easier side by side."));
    assert!(h.by_role("group", "Aiden asks to open design mode").is_some());
    assert!(all_text(&h).contains("Comparing three directions is easier side by side."));
    assert!(h.by_key("no-card-chat-1").is_none(), "chat-1 shows the card, not No card");
    let chat2 = h.by_key("no-card-chat-2").expect("the other chat shows no card");
    assert_eq!(chat2.info.text.as_deref(), Some("No card"));
}

/// ts: Enter design mode answers enter and makes room for the canvas; the card goes away
#[test]
fn enter_design_mode_answers_enter_and_makes_room_for_canvas() {
    let mut h =
        Harness::mount(ModeConsentHarnessState::new(&["chat-1"], Ok(true)), consent_slots_view, (600.0, 400.0), false);
    h.update(|s, _| s.ask("r1", "chat-1", "Comparing three directions is easier side by side."));
    let enter = h.by_role("button", "Enter design mode").expect("Enter design mode button");
    h.click_node(&enter);
    assert!(h.by_label("No card").is_some());
    assert_eq!(h.state().consent.answer_calls, vec![("r1".to_owned(), DesignModeConsentChoice::Enter)]);
    let mut entry = None;
    h.update(|s, _| entry = s.design_mode.consume_pending_design_entry("chat-1"));
    assert_eq!(entry, Some(DesignModeSource::Card));
}

/// ts: Not now answers decline and leaves the layout alone
#[test]
fn not_now_answers_decline_and_leaves_layout_alone() {
    let mut h =
        Harness::mount(ModeConsentHarnessState::new(&["chat-1"], Ok(true)), consent_slots_view, (600.0, 400.0), false);
    h.update(|s, _| s.ask("r1", "chat-1", "Comparing three directions is easier side by side."));
    let not_now = h.by_role("button", "Not now").expect("Not now button");
    h.click_node(&not_now);
    assert!(h.by_label("No card").is_some());
    assert_eq!(h.state().consent.answer_calls, vec![("r1".to_owned(), DesignModeConsentChoice::Decline)]);
    let mut entry = Some(DesignModeSource::Card);
    h.update(|s, _| entry = s.design_mode.consume_pending_design_entry("chat-1"));
    assert_eq!(entry, None);
}

/// ts: the card closes when Aiden stops waiting, and a late Enter does not make room
#[test]
fn card_closes_when_aiden_stops_waiting_and_late_enter_does_not_make_room() {
    let mut h =
        Harness::mount(ModeConsentHarnessState::new(&["chat-1"], Ok(false)), consent_slots_view, (600.0, 400.0), false);
    h.update(|s, _| s.ask("r1", "chat-1", "Comparing three directions is easier side by side."));
    assert!(h.by_role("group", "Aiden asks to open design mode").is_some());
    h.update(|s, _| s.consent.receive_closed("other"));
    assert!(h.by_role("group", "Aiden asks to open design mode").is_some(), "another card's close is not ours");
    h.update(|s, _| s.consent.receive_closed("r1"));
    assert!(h.by_label("No card").is_some());

    h.update(|s, _| s.ask("r2", "chat-1", "Comparing three directions is easier side by side."));
    let enter = h.by_role("button", "Enter design mode").expect("Enter design mode button");
    h.click_node(&enter);
    assert!(h.by_label("No card").is_some());
    let mut entry = Some(DesignModeSource::Card);
    h.update(|s, _| entry = s.design_mode.consume_pending_design_entry("chat-1"));
    assert_eq!(entry, None, "a late Enter does not make room");
}
