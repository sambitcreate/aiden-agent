//! `/logout` (`logoutProvider` in `chat-pane.tsx`, `providerRegistry.logoutBackend`).

use aiden_e2e::AppHarness;

use super::{draft, started, submit};

/// A chat whose app holds an Anthropic key.
fn signed_in() -> AppHarness {
    let mut app = started();
    app.with_app(|s| {
        s.services
            .provider_services
            .store_pi_api_key("anthropic", "sk-ant-fixture", false)
            .expect("the credential saves");
        s.reload_providers();
    });
    app.pump();
    app
}

fn has_credential(app: &AppHarness) -> bool {
    let credentials = &app.state().services.provider_services.pi_credentials;
    credentials.read("anthropic", None).expect("read the credential store").is_some()
}

#[test]
fn logout_asks_which_provider_and_then_removes_its_credential() {
    let mut app = signed_in();
    submit(&mut app, "/logout");
    assert!(app.role("dialog", "Sign out of a provider").is_some());
    app.click_key("sign-out-anthropic");
    app.pump();
    assert!(app.role("alertdialog", "Sign out of Anthropic?").is_some());
    assert!(has_credential(&app), "nothing is removed before the answer");
    app.click_button("Sign out");
    app.wait_until("the credential is removed", |a| !has_credential(a));
    app.wait_until("the dialog closes", |a| a.role("alertdialog", "Sign out of Anthropic?").is_none());
    assert!(app.has_text("Signed out of Anthropic on this device."));
    let row = app.state().providers.list.iter().find(|p| p.id == "anthropic").expect("the Anthropic row");
    assert_eq!(row.can_logout, Some(false));
}

#[test]
fn cancelling_keeps_the_credential() {
    let mut app = signed_in();
    submit(&mut app, "/logout");
    app.click_key("sign-out-anthropic");
    app.pump();
    app.press("Escape");
    app.pump();
    assert!(app.role("alertdialog", "Sign out of Anthropic?").is_none());
    assert!(has_credential(&app));
}

#[test]
fn logout_says_when_no_provider_is_signed_in() {
    let mut app = started();
    submit(&mut app, "/logout");
    assert!(app.role("dialog", "Sign out of a provider").is_none());
    assert_eq!(draft(&app), "/logout", "the command stays with its reason");
    assert!(app.has_text_containing("There is no authenticated provider to sign out."));
}

/// Pressing `/logout`'s answer for Anthropic.
fn answer_sign_out(app: &mut AppHarness) {
    submit(app, "/logout");
    app.click_key("sign-out-anthropic");
    app.pump();
    app.click_button("Sign out");
}

/// `provider-auth-flow-core.ts`: what the store failed with is for the diagnostics, not the person.
#[test]
fn a_sign_out_that_fails_says_so_plainly_and_can_be_tried_again() {
    let mut app = signed_in();
    let credentials = app.paths().user_data.join("pi-provider-credentials.json");
    let readable = std::fs::read(&credentials).expect("the credential store");
    std::fs::write(&credentials, "{ broken").expect("break the store");
    answer_sign_out(&mut app);
    app.wait_until("the failure", |a| !a.state().live_toasts().is_empty());
    assert_eq!(app.state().live_toasts(), ["Provider sign-out did not complete. Try again."]);
    assert!(app.role("alertdialog", "Sign out of Anthropic?").is_some(), "the question stays");

    std::fs::write(&credentials, &readable).expect("repair the store");
    app.click_button("Sign out");
    app.wait_until("the credential is removed", |a| !has_credential(a));
}

/// The app has one sign-in or sign-out at a time (`providerAuthFlow`).
#[test]
fn nothing_signs_out_during_a_sign_in() {
    let mut app = signed_in();
    let codex = app.state().services.provider_services.codex.clone().expect("the ChatGPT service");
    let session = codex.session("5f0f6a52-7a0e-4b57-9c1f-2d3a1c0b9e8d".to_owned()).expect("a sign-in");
    let (answer, started) = std::sync::mpsc::channel();
    session.start(Box::new(move |result| drop(answer.send(result))));
    assert_eq!(started.recv().expect("an answer"), Ok(()));
    answer_sign_out(&mut app);
    app.wait_until("the refusal", |a| !a.state().live_toasts().is_empty());
    assert_eq!(app.state().live_toasts(), ["Finish or cancel the active provider sign-in before signing out."]);
    assert!(has_credential(&app));
    session.dispose();
}
