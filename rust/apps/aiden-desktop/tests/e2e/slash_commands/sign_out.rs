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
