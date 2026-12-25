//! rust-only: what follows the listeners: phone alerts, and the port they come back on.

use super::*;
use aiden_bots::delivery::log::BotDeliveryClass;

use crate::push::host::{host, message};
use crate::push::relay::Relay;

/// A computer whose Bots tell a listening phone, with a saved port.
async fn alerting(relay: &Arc<Relay>, options: FixtureOptions) -> (Fixture, impl Fn(&str)) {
    let push = host(relay);
    let build = memoize_workspace_api(Arc::new(|_| Box::pin(async { Ok(RemoteApi::default()) })));
    let app = Fixture::new(FixtureOptions { workspace_api: Some(push.while_served(build)), ..options }).await;
    let deliver = move |body: &str| {
        let mut asked = message("bot:scout", BotDeliveryClass::Issue, body);
        body.clone_into(&mut asked.body);
        push.deliver(&asked);
    };
    (app, deliver)
}

fn heard(body: &str) -> [(String, String); 1] {
    [("Scout".to_owned(), body.to_owned())]
}

/// Main settles the API whenever it was built (aiden-remote-service.ts:733, 1210-1215), also when no
/// listener could start.
#[tokio::test(flavor = "multi_thread")]
async fn phones_hear_nothing_before_the_listeners_run_or_after_they_failed_to() {
    let relay = Arc::new(Relay::default());
    let saved_port: Arc<dyn Fn(&mut StateDocument) + Send + Sync> = Arc::new(|state| state.lan_port_committed = true);
    let (app, deliver) =
        alerting(&relay, FixtureOptions { initial: Some(saved_port), ..FixtureOptions::default() }).await;
    deliver("Before the first start.");

    let taken = reserve_port(app.persisted_port(), "127.0.0.1");
    let error = app.service.set_enabled(true).await.unwrap_err();
    assert!(matches!(error, AccessError::PortInUse { .. }), "{error}");
    deliver("After a failed start.");
    drop(taken);

    app.service.set_enabled(true).await.unwrap();
    deliver("On.");
    assert_eq!(relay.next(1).await, heard("On."));
    app.cleanup().await;
    assert!(relay.next(0).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn phones_hear_nothing_after_a_turn_off_whose_tailscale_disconnect_failed() {
    let relay = Arc::new(Relay::default());
    let options = FixtureOptions {
        mode: Some(ConnectionMode::Both),
        fail_tailscale_disconnect: true,
        ..FixtureOptions::default()
    };
    let (app, deliver) = alerting(&relay, options).await;
    app.service.set_enabled(true).await.unwrap();
    app.service.connect_tailscale().await.unwrap();
    app.service.set_enabled(false).await.unwrap_err();
    assert!(!app.running().await && !app.persisted_enabled());
    deliver("Off.");
    app.service.set_enabled(true).await.unwrap();
    deliver("On again.");
    assert_eq!(relay.next(1).await, heard("On again."));
    app.cleanup().await;
}

/// A child process that is just starting holds a copy of every open socket for a few milliseconds, so
/// the port that turning off has closed can be refused a little longer. The clients still connected do
/// not matter.
#[tokio::test(flavor = "multi_thread")]
async fn turning_on_again_waits_for_a_saved_port_that_is_about_to_be_free() {
    let app = Fixture::mode(ConnectionMode::Both).await;
    let client = app.lan_client().await;
    let port = app.persisted_port();
    let held = (keep_alive_tls(&client).await, keep_alive_plain(u16::try_from(port + 1).unwrap()).await);
    app.service.set_enabled(false).await.unwrap();
    let copy = reserve_port(port, "127.0.0.1");
    let starting = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        drop(copy);
    });
    app.service.set_enabled(true).await.unwrap();
    assert_eq!(app.persisted_port(), port);
    starting.join().unwrap();
    drop(held);
    app.cleanup().await;
}
