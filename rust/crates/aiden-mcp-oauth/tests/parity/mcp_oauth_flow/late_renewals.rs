//! rust-only: the tokens of a refresh that nobody waits for any more. The authorization server took the
//! old refresh token with the request, so they are the only sign-in left. Main drops them when the
//! connection was given up meanwhile (`assertCanMutate`, mcp-oauth-provider-core.ts:282-288).

use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

/// A signed-in app whose access token has ended, and one connection of it that is being renewed.
struct Renewing {
    h: Harness,
    held: HeldRefresh,
    rotated: crate::fake_oauth_server::FakeTokens,
}

/// Ends the wait of the connection by its time limit, and by a stop as well when `stopped`. Then its
/// runtime ends too, as a connection manager's does.
fn given_up(atomic: bool, stopped: bool) -> Renewing {
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra { atomic_store: atomic, ..Extra::default() });
    h.authorize_default().expect("authorized");
    h.fake.expire_access_tokens();
    let held = hold_next_refresh(&h.fake);
    let wanted = Arc::new(AtomicBool::new(true));
    let is_wanted = Arc::clone(&wanted);
    let is_current = Arc::new(move || is_wanted.load(Ordering::SeqCst));
    let provider = background_provider(Arc::clone(&h.runtime), &h.server, Some(is_current)).expect("a provider");
    let url = h.fake.service_url.clone();
    let policy = McpFetchPolicy::new(McpFetchPolicyOptions::new(url.clone(), SystemFetch::new())).expect("a policy");
    let transport = McpHttpTransport::with_auth(url, policy, Arc::new(McpOAuthAuthProvider::new(Arc::new(provider))));
    let client = Arc::new(McpClient::new("background-test", "1"));
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let connecting = runtime.spawn(async move { client.connect(transport).await.map(drop) });
    let rotated = held.rotated.recv_timeout(Duration::from_secs(10)).expect("the rotation happened");
    let limit = tokio::time::Duration::from_millis(50);
    let ended = runtime.block_on(async move {
        let mut connecting = connecting;
        let ended = tokio::time::timeout(limit, &mut connecting).await;
        connecting.abort();
        ended
    });
    assert!(ended.is_err(), "the connection waits for its sign-in");
    wanted.store(!stopped, Ordering::SeqCst);
    runtime.shutdown_background();
    Renewing { h, held, rotated }
}

fn finish(app: &Renewing, limit: Duration) -> bool {
    app.h.runtime.refresh_locks.renewals.finish(limit)
}

#[test]
fn tokens_that_come_after_a_stop_or_a_time_limit_are_saved() {
    let _serial = register_guard();
    for (atomic, stopped) in [(false, false), (false, true), (true, false), (true, true)] {
        let app = given_up(atomic, stopped);
        app.held.release.send(()).expect("release the held response");
        // The tokens are on their way until they are saved.
        assert!(finish(&app, Duration::from_secs(10)), "the refresh ends");
        let saved = app.h.session().tokens.expect("the sign-in");
        assert_eq!(saved.access_token, app.rotated.access_token, "atomic: {atomic}, stopped: {stopped}");
        assert_eq!(saved.refresh_token, app.rotated.refresh_token);
        assert!(app.h.sign_in_state(&app.h.server).authorized);
    }
}

#[test]
fn tokens_that_come_after_a_sign_out_are_not_saved() {
    let _serial = register_guard();
    let app = given_up(false, true);
    let suspended = app.h.runtime.gate.suspend(&app.h.server.id);
    app.h.store.clear(&app.h.server.id, &|| true).expect("signed out");
    suspended.release();
    app.held.release.send(()).expect("release the held response");
    assert!(finish(&app, Duration::from_secs(10)), "the refresh ends");
    assert!(app.h.session().tokens.is_none(), "signed in again");
}

#[test]
fn a_quit_waits_for_tokens_on_their_way_and_starts_no_other_refresh() {
    let _serial = register_guard();
    let app = given_up(false, true);
    assert!(!finish(&app, Duration::from_millis(50)), "the answer is held");
    app.held.release.send(()).expect("release the held response");
    assert!(finish(&app, Duration::from_secs(10)));
    assert_eq!(app.h.session().tokens.expect("the sign-in").refresh_token, app.rotated.refresh_token);

    app.h.fake.expire_access_tokens();
    let refused = app.h.provider(&app.h.server).refresh().expect_err("the app is quitting");
    assert_eq!(refused.to_string(), "Aiden is quitting.");
    assert_eq!(refresh_verdicts(&app.h.fake).len(), 1, "the refresh token was not used again");
    assert!(app.h.sign_in_state(&app.h.server).authorized, "the sign-in stays");
}
