//! The ChatGPT / Codex card (`renderer/components/settings/codex-provider-settings.tsx`).
//! Rust-only: no TS test renders the card.

use aiden_feature_providers::codex::{
    CANCEL_KEY, CARD_KEY, CONTINUE_KEY, CodexAction, CodexAuthUi, CodexChoice, CodexPhase, CodexPrompt, CodexQuestion,
    CodexStatus, CodexStep, DEVICE_CODE_KEY, OPEN_PAGE_KEY, PROMPT_KEY, RETRY_STATUS_KEY, SIGN_IN_KEY, SIGN_OUT_KEY,
    TRY_AGAIN_KEY, option_key, refresh_status, show_auth,
};
use aiden_feature_providers::fake::{FakeProvidersHost, FakeToast};
use aiden_feature_providers::{ProvidersReply, ProvidersRequest};
use aiden_rune_test::Harness;

use super::{click, dialog_open, has_text, mount, states};

const CODEX: &str = "ChatGPT / Codex";

fn status(configured: bool, needs_attention: bool) -> CodexStatus {
    CodexStatus { configured, needs_attention }
}

fn with_status(value: CodexStatus) -> Harness<FakeProvidersHost> {
    let mut host = FakeProvidersHost::default();
    host.ui.codex.chosen = true;
    host.ui.codex.status = Some(value);
    mount(host)
}

fn show(h: &mut Harness<FakeProvidersHost>, auth: CodexAuthUi) {
    h.update(|s, tx| show_auth(s, auth, tx));
    h.settle();
}

fn step(phase: CodexPhase, prompt: Option<CodexPrompt>, action: Option<CodexAction>) -> Option<CodexStep> {
    Some(CodexStep { phase, message: "What to do next.".to_owned(), prompt, action })
}

fn ask(question: CodexQuestion, generation: u64) -> CodexAuthUi {
    let prompt = CodexPrompt { question, message: "Your answer".to_owned(), placeholder: None };
    CodexAuthUi { step: step(CodexPhase::Waiting, Some(prompt), None), generation, ..CodexAuthUi::default() }
}

fn answers(h: &Harness<FakeProvidersHost>) -> Vec<String> {
    let requests = h.state().requests.iter();
    requests
        .filter_map(|(_, request)| match request {
            ProvidersRequest::RespondBuiltinAuth { provider_id, value } if provider_id == "openai-codex" => {
                Some(value.clone())
            }
            _ => None,
        })
        .collect()
}

fn logouts(h: &Harness<FakeProvidersHost>) -> usize {
    h.state().count(|request| matches!(request, ProvidersRequest::CodexLogout))
}

fn focused_on(h: &Harness<FakeProvidersHost>, key: &str) -> bool {
    h.focused().is_some_and(|focused| focused == key || focused.ends_with(&format!("/{key}")))
}

/// rust-only: the badge, the explanation and the actions follow the stored sign-in.
#[test]
fn the_card_says_what_the_stored_sign_in_needs() {
    for (value, badge, action, signs_out) in [
        (status(false, false), "Sign in needed", "Sign in", false),
        (status(true, false), "Configured", "Sign in again", true),
        (status(true, true), "Needs attention", "Sign in again", true),
    ] {
        let h = with_status(value);
        assert!(h.by_role("group", CODEX).is_some(), "{badge}: the card");
        assert!(has_text(&h, badge), "{badge}");
        assert!(h.by_role("button", action).is_some(), "{badge}: {action}");
        assert_eq!(h.by_role("button", "Sign out").is_some(), signs_out, "{badge}");
        assert!(h.state().requests.is_empty(), "drawing the card asks nothing");
    }
}

/// rust-only: a healthy profile without ChatGPT does not advertise a card.
#[test]
fn a_profile_without_chatgpt_shows_no_card_until_it_is_chosen() {
    let mut host = FakeProvidersHost::default();
    host.ui.codex.status = Some(status(false, false));
    assert!(mount(host).by_role("group", CODEX).is_none());
}

/// rust-only: an unreadable sign-in can be checked again or cleared.
#[test]
fn an_unreadable_sign_in_can_be_retried_and_cleared() {
    let mut h = mount(FakeProvidersHost::default());
    h.update(|s, tx| {
        refresh_status(s);
        s.respond(ProvidersReply::CodexStatus(Err("locked".to_owned())), tx);
    });
    h.settle();
    assert!(has_text(&h, "Needs attention"));
    assert!(h.by_role("button", "Clear sign-in").is_some());
    assert!(!has_text(&h, "locked"), "the reason is not shown");

    click(&mut h, RETRY_STATUS_KEY);
    assert!(has_text(&h, "Checking"));
    h.update(|s, tx| s.respond(ProvidersReply::CodexStatus(Ok(status(true, false))), tx));
    h.settle();
    assert!(has_text(&h, "Configured"));
    assert!(has_text(&h, "ChatGPT sign-in status refreshed."));
    assert!(h.by_key(RETRY_STATUS_KEY).is_none());
}

/// rust-only: a late answer to an older check does not replace the newest one.
#[test]
fn only_the_newest_check_counts() {
    let mut h = with_status(status(false, false));
    h.update(|s, _| refresh_status(s));
    let old = h.state().last_request().map(|(id, _)| *id).unwrap();
    h.update(|s, tx| {
        refresh_status(s);
        aiden_feature_providers::deliver(s, old, ProvidersReply::CodexStatus(Ok(status(true, false))), tx);
    });
    h.settle();
    assert!(has_text(&h, "Checking"));
    h.update(|s, tx| s.respond(ProvidersReply::CodexStatus(Ok(status(false, false))), tx));
    h.settle();
    assert!(has_text(&h, "Sign in needed"));
}

/// rust-only: choosing a method answers with its id, and nothing is sent twice.
#[test]
fn signing_in_asks_for_a_method_and_sends_the_choice() {
    let mut h = with_status(status(false, false));
    click(&mut h, SIGN_IN_KEY);
    assert!(matches!(
        h.state().last_request(),
        Some((_, ProvidersRequest::StartBuiltinAuth { provider_id, method })) if provider_id == "openai-codex" && method == "oauth"
    ));
    let choice = |id: &str, label: &str| CodexChoice { id: id.into(), label: label.into(), description: None };
    show(&mut h, ask(CodexQuestion::Select(vec![choice("browser", "Browser"), choice("device_code", "Code")]), 1));
    assert!(focused_on(&h, &option_key(0)), "the first choice is focused");
    assert!(states(&h, SIGN_IN_KEY).iter().any(|state| state == "disabled"), "one sign-in at a time");
    click(&mut h, &option_key(1));
    assert_eq!(answers(&h), ["device_code"]);

    show(
        &mut h,
        CodexAuthUi { step: step(CodexPhase::Responding, None, None), generation: 1, ..CodexAuthUi::default() },
    );
    assert!(h.by_key(&option_key(1)).is_none(), "an answered question is gone");
    assert!(focused_on(&h, CANCEL_KEY));
}

/// rust-only: a typed answer is sent with Enter or Continue, and never survives its question.
#[test]
fn a_typed_answer_is_cleared_with_its_question() {
    let mut h = with_status(status(false, false));
    show(&mut h, ask(CodexQuestion::Secret, 1));
    assert!(focused_on(&h, PROMPT_KEY));
    assert!(states(&h, CONTINUE_KEY).iter().any(|state| state == "disabled"), "nothing to send yet");
    h.type_text("hunter2");
    h.settle();
    assert!(!has_text(&h, "hunter2"), "a secret is not readable");
    h.press("Enter");
    h.settle();
    assert_eq!(answers(&h), ["hunter2"]);

    show(&mut h, ask(CodexQuestion::Text, 2));
    assert_eq!(h.state().ui.codex.draft.text, "");
    h.type_text("wrong");
    let refused = CodexAuthUi { prompt_failure: Some("Not accepted.".to_owned()), ..ask(CodexQuestion::Text, 2) };
    show(&mut h, refused);
    assert!(has_text(&h, "Not accepted."));
    assert_eq!(h.state().ui.codex.draft.text, "", "a refused answer is typed again");
}

/// rust-only: both kinds of sign-in page open the address the sign-in gave.
#[test]
fn the_browser_page_and_the_device_code_are_offered() {
    let mut h = with_status(status(false, false));
    let url = "https://auth.openai.com/codex/device".to_owned();
    let code =
        CodexAction::DeviceCode { user_code: "ABCD-EFGH".into(), url: url.clone(), expires_in_minutes: Some(15) };
    show(&mut h, CodexAuthUi { step: step(CodexPhase::Waiting, None, Some(code)), ..CodexAuthUi::default() });
    assert!(has_text(&h, "ABCD-EFGH"));
    assert!(has_text(&h, "Expires in about 15 minutes."));
    assert!(focused_on(&h, DEVICE_CODE_KEY));
    assert!(h.by_role("link", "Open verification page").is_some());

    let page = CodexAction::SignInPage { url, failure: Some("The browser did not open.".to_owned()) };
    show(&mut h, CodexAuthUi { step: step(CodexPhase::Waiting, None, Some(page)), ..CodexAuthUi::default() });
    assert!(has_text(&h, "The browser did not open."));
    assert!(focused_on(&h, OPEN_PAGE_KEY));
}

/// rust-only: cancelling asks once, can be retried when refused, and returns focus to the card.
#[test]
fn cancelling_can_be_retried_and_returns_to_the_card() {
    let mut h = with_status(status(false, false));
    show(&mut h, ask(CodexQuestion::Text, 1));
    click(&mut h, CANCEL_KEY);
    let cancels = |h: &Harness<FakeProvidersHost>| {
        h.state().count(|request| matches!(request, ProvidersRequest::CancelBuiltinAuth { .. }))
    };
    assert_eq!(cancels(&h), 1);
    show(&mut h, CodexAuthUi { step: step(CodexPhase::Cancelling, None, None), ..CodexAuthUi::default() });
    h.click(CANCEL_KEY);
    h.settle();
    assert_eq!(cancels(&h), 1, "a cancellation under way is not asked for twice");
    show(&mut h, CodexAuthUi { step: step(CodexPhase::CancelFailed, None, None), ..CodexAuthUi::default() });
    assert!(h.by_role("button", "Retry cancel").is_some());
    show(&mut h, CodexAuthUi::default());
    assert!(focused_on(&h, CARD_KEY));
}

/// rust-only: a failed sign-in says why and can be started again.
#[test]
fn a_failed_sign_in_can_be_tried_again() {
    let mut h = with_status(status(false, false));
    show(&mut h, CodexAuthUi { auth_failure: Some("Sign-in failed.".to_owned()), ..CodexAuthUi::default() });
    assert!(has_text(&h, "Sign-in failed."));
    click(&mut h, TRY_AGAIN_KEY);
    assert_eq!(h.state().count(|request| matches!(request, ProvidersRequest::StartBuiltinAuth { .. })), 1);
    assert!(!has_text(&h, "Sign-in failed."));
}

/// rust-only: signing out asks first, then reports the outcome and rereads what is stored.
#[test]
fn signing_out_is_confirmed_and_reported() {
    for (reply, toast) in [
        (Ok(()), FakeToast::Success("Signed out of ChatGPT on this device.".to_owned())),
        (
            Err("keychain said no".to_owned()),
            FakeToast::Error("ChatGPT sign-out did not complete. Try again.".to_owned()),
        ),
    ] {
        let mut h = with_status(status(true, false));
        click(&mut h, SIGN_OUT_KEY);
        assert!(h.by_role("alertdialog", "Sign out of ChatGPT?").is_some());
        h.press("Escape");
        h.settle();
        assert!(!dialog_open(&h));
        assert_eq!(logouts(&h), 0);
        assert!(focused_on(&h, SIGN_OUT_KEY), "focus returns to the button");

        click(&mut h, SIGN_OUT_KEY);
        let dialog = h.by_role("alertdialog", "Sign out of ChatGPT?").unwrap();
        let inside = format!("{}/", dialog.info.path);
        let confirm = h
            .elements()
            .into_iter()
            .find(|e| e.role == "button" && e.path.starts_with(&inside) && e.label.as_deref() == Some("Sign out"))
            .expect("the confirm button");
        assert!(h.click(&confirm.path), "confirm is clickable");
        h.settle();
        assert_eq!(logouts(&h), 1);
        assert!(has_text(&h, "Signing out"));
        h.update(|s, tx| s.respond(ProvidersReply::CodexLogout(reply), tx));
        h.settle();
        assert_eq!(h.state().toasts, [toast]);
        assert_eq!(h.state().refetches, 1);
        assert!(matches!(h.state().last_request(), Some((_, ProvidersRequest::CodexStatus))));
    }
}
