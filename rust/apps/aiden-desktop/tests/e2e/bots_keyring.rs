//! Bots without the desktop keyring (`bots-load-error.ts`, `bot-secret-service-errors.ts`): the
//! list says how to get it back instead of offering a retry that can't help.

use aiden_e2e::{AppHarness, Options};
use aiden_shared::bots::secret_service_errors::SECRET_SERVICE_LOCKED_GUIDANCE;

use crate::bot_live_chat::create_bot;

const TITLE: &str = "Your Bots couldn’t be loaded";

#[test]
fn a_locked_keyring_shows_its_way_out_in_place_of_the_bots() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Bot Keyring E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    let bots = app.state().services.bots.clone();
    // With no Bot there is nothing to lock out.
    bots.note_startup(Err(SECRET_SERVICE_LOCKED_GUIDANCE.to_owned()));
    assert_eq!(bots.list_bots().expect("no Bots yet"), Vec::new());
    bots.note_startup(Ok(()));
    let bot_id = create_bot(&mut app, "Ada");

    bots.note_startup(Err("/home/me/.local/share/keyrings: denied".to_owned()));
    assert_eq!(bots.list_bots().expect("only the keyring's own guidance hides Bots").len(), 1);

    bots.note_startup(Err(SECRET_SERVICE_LOCKED_GUIDANCE.to_owned()));
    app.wait_until("the way out", |a| a.has_text(TITLE) && a.has_text(SECRET_SERVICE_LOCKED_GUIDANCE));
    assert!(app.button("Try again").is_none(), "only a restart helps");
    assert!(app.h.by_key(&format!("bot-row-{bot_id}")).is_none());
}
