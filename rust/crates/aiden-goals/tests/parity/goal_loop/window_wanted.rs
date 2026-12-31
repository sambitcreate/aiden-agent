//! A round that needs the window asks for it, and a Pause in the same moment wins; the message of a round
//! that brings news.

use super::*;

pub(super) fn bg_news() -> GoalRoundMessage {
    GoalRoundMessage {
        text: "job ended".to_owned(),
        notice: AgentNoticeV1 {
            version: 1,
            source: "background_job".to_owned(),
            tone: "success".to_owned(),
            title: "Done".to_owned(),
            summary: "x".to_owned(),
            outside: None,
        },
    }
}

/// A round asks for the window on its own thread while the person presses Pause.
#[tokio::test]
async fn a_pause_is_never_overwritten_by_a_round_that_asks_for_the_window() {
    let h = Harness::default();
    for _ in 0..3_000 {
        let input = SetGoalInput { objective: "Book the table".to_owned(), source: GoalSource::Slash, check: None };
        h.loop_inst.set(CHAT, input).await.expect("ok");
        let both = std::sync::Barrier::new(2);
        std::thread::scope(|threads| {
            threads.spawn(|| {
                both.wait();
                h.loop_inst.window_wanted(CHAT);
                h.loop_inst.window_round_started(CHAT);
            });
            both.wait();
            h.loop_inst.pause(CHAT);
        });
        assert_eq!(h.goal().expect("g").status, GoalStatus::Paused);
        h.loop_inst.clear(CHAT);
    }
}
