//! A Bot whose own folder is gone says so in its chat, and the other Bots work on.

use aiden_e2e::Options;

use super::outside_content::{ask, create_bot, launch, open};

const LOST: &str = "bot-lost";
const KEPT: &str = "bot-kept";

#[test]
fn a_bot_whose_folder_is_gone_says_so_and_the_others_work() {
    let app = launch(Options::default().empty());
    create_bot(&app, LOST);
    create_bot(&app, KEPT);
    let home = app.state().services.bots.runtime.managed_workspace.resolve(LOST).expect("its folder").home_path;

    let mut app = app.relaunch_with(|profile| {
        std::fs::rename(&home, profile.paths.user_data.join("aside")).expect("the folder goes");
    });
    open(&mut app, LOST);
    app.wait_until("what is wrong", |a| a.h.by_key("bcp-folder-error").is_some());
    assert!(app.has_text("bot-lost can’t find its folder"), "{}", app.h.tree());

    open(&mut app, KEPT);
    assert!(app.h.by_key("bcp-folder-error").is_none());
    ask(&mut app, "How are you?", Vec::new());
}
