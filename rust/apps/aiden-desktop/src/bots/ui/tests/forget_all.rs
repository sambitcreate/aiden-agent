//! "Forget all" while another change of the memories is on its way.

use serde_json::json;

use super::*;
use crate::bots::live::BotUiOutcome;

const EDIT: &str = "bots:memory:edit";

/// rust-only: a memory was being saved when the person left the Bot and came back. Its answer closed the
/// question of a "Forget all" that was not done yet, and said "Memory cleared"
#[test]
fn the_answer_to_an_earlier_edit_never_reads_as_forget_all() {
    let (_dir, app) = test_app();
    let mut h = Harness::mount(app, |_, _| rune::col(), (1280.0, 800.0), true);
    let answer = |h: &mut Harness<App>, bot: &str, sent: u64| {
        h.update(|s, tx| {
            let (bot_id, result) = (bot.to_owned(), Ok(json!({ "ok": true })));
            let part = BotPanelPart::Memory;
            s.services.bots.live.report(BotUiOutcome::Change { bot_id, channel: EDIT, sent, part, at: 90, result });
            crate::app::poll(s, 0.0, tx);
        });
    };
    let shown = |h: &Harness<App>| {
        let said = h.state().live_toasts().iter().any(|toast| toast.contains("Memory cleared"));
        (h.state().bots_ui.memory_page.confirm_forget_all, h.state().bots_ui.saving.is_some(), said)
    };
    h.update(|s, _| {
        s.open_bot_route("bot-ui-test");
        s.bots_ui.memory_page.confirm_forget_all = true;
        (s.bots_ui.saving, s.bots_ui.memory_clearing) = (Some(82), Some(82));
        s.sync();
    });
    // Another Bot's, and this one's own from before it was left.
    for (bot, sent) in [("bot-other", 80), ("bot-ui-test", 81)] {
        answer(&mut h, bot, sent);
        assert_eq!(shown(&h), (true, true, false), "{bot}");
        h.update(|s, _| handle_bot_memory_action(s, BotMemoryAction::CancelForgetAll));
        assert_eq!(shown(&h), (true, true, false), "the question waits for its own answer");
    }
    answer(&mut h, "bot-ui-test", 82);
    assert_eq!(shown(&h), (false, false, true));
}
