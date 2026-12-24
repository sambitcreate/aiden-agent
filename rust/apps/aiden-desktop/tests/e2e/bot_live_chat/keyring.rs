//! Bots that could not start (`bots-load-error.ts`, `bot-secret-service-errors.ts`): without the
//! desktop keyring the list says how to get it back, and any other failure can be tried again. A
//! script stands in for the Secret Service helper; `App::start` runs it like the real one.

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use aiden_e2e::{AppHarness, Options};
use aiden_shared::bots::secret_service_errors::{BOTS_LOAD_GENERIC_DETAIL, SECRET_SERVICE_LOCKED_GUIDANCE};

use super::create_bot;

const TITLE: &str = "Your Bots couldn’t be loaded";

/// Aiden with a Secret Service helper that keeps its items in `dir`, and fails while the file
/// `exit` says how.
fn launched(dir: &Path) -> AppHarness {
    let helper = dir.join("authority-helper");
    let script = format!(
        "#!/bin/sh\ncd '{}'\n[ -e exit ] && exit $(cat exit)\n\
         if [ \"$1\" = store ]; then cat > \"$2\"; else [ -e \"$2\" ] || exit 4; cat \"$2\"; fi\n",
        dir.display()
    );
    std::fs::write(&helper, script).expect("write the helper");
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).expect("make it executable");
    let options = Options::default()
        .with_workspace("Bot Keyring E2E")
        .with_env("AIDEN_BOT_CAPABILITY_TEST_HELPER", &helper.to_string_lossy());
    let mut app = AppHarness::launch(options);
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    app
}

fn helper_exits(dir: &Path, code: &str) {
    std::fs::write(dir.join("exit"), code).expect("write the exit code");
}

/// Main's list fails however many Bots there are (`list`, bot-application-service.ts:1974-1977).
#[test]
fn a_locked_keyring_shows_its_way_out_in_place_of_the_bots() {
    let dir = tempfile::tempdir().expect("temp dir");
    helper_exits(dir.path(), "3");
    let mut app = launched(dir.path());
    app.click_button("Bots");
    app.wait_until("the way out", |a| a.has_text(TITLE) && a.has_text(SECRET_SERVICE_LOCKED_GUIDANCE));
    assert!(app.button("Try again").is_none(), "only a restart helps");
    let refused = app.state().services.bots.create_first_bot().expect_err("no Bot starts without its keyring");
    assert_eq!(refused, SECRET_SERVICE_LOCKED_GUIDANCE);
}

#[test]
fn any_other_startup_failure_can_be_tried_again() {
    let dir = tempfile::tempdir().expect("temp dir");
    helper_exits(dir.path(), "9");
    let mut app = launched(dir.path());
    app.click_button("Bots");
    app.wait_until("the failure", |a| a.has_text(TITLE) && a.has_text(BOTS_LOAD_GENERIC_DETAIL));
    app.click_button("Try again");
    app.wait_until("the failure again", |a| a.button("Try again").is_some());

    std::fs::remove_file(dir.path().join("exit")).expect("the helper works again");
    app.click_button("Try again");
    app.wait_until("the list", |a| !a.has_text(TITLE));
    app.click_button("Back to Aiden");
    let bot_id = create_bot(&mut app, "Ada");
    app.wait_until("the Bot", |a| a.h.by_key(&format!("bot-row-{bot_id}")).is_some());
}
