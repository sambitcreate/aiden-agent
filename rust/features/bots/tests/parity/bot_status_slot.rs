//! port-of: renderer/main/bots/bot-status-slot.test.ts

use aiden_feature_bots::bot_status_slot::{BotStatusApplies, BotStatusKind, pick_bot_status};

/// ts: nothing applies, nothing shows
#[test]
fn nothing_applies_nothing_shows() {
    assert_eq!(pick_bot_status(&BotStatusApplies::default()), None);
    assert_eq!(pick_bot_status(&BotStatusApplies { paused: false, plan: false, ..BotStatusApplies::default() }), None);
}

/// ts: the most important status wins, case by case
#[test]
fn the_most_important_status_wins_case_by_case() {
    let cases: Vec<(BotStatusApplies, BotStatusKind)> = vec![
        // A model problem stops the Bot whatever else is true.
        (
            BotStatusApplies { model_error: true, spending_reached: true, paused: true, ..BotStatusApplies::default() },
            BotStatusKind::ModelError,
        ),
        // A spent limit outranks the person's own pause.
        (
            BotStatusApplies { paused: true, spending_reached: true, ..BotStatusApplies::default() },
            BotStatusKind::SpendingReached,
        ),
        // A paused Bot shows the pause, not an old interruption or a nearing line.
        (
            BotStatusApplies { paused: true, interrupted: true, spending_nearing: true, ..BotStatusApplies::default() },
            BotStatusKind::Paused,
        ),
        // An interrupted turn comes before a wait that clears on its own.
        (
            BotStatusApplies { interrupted: true, usage_limit: true, ..BotStatusApplies::default() },
            BotStatusKind::Interrupted,
        ),
        (
            BotStatusApplies {
                usage_limit: true,
                saved_resume: true,
                spending_nearing: true,
                ..BotStatusApplies::default()
            },
            BotStatusKind::UsageLimit,
        ),
        (
            BotStatusApplies { saved_resume: true, spending_nearing: true, plan: true, ..BotStatusApplies::default() },
            BotStatusKind::SavedResume,
        ),
        // The nearing line is only a heads-up, above an approved or ended plan.
        (
            BotStatusApplies { spending_nearing: true, plan: true, ..BotStatusApplies::default() },
            BotStatusKind::SpendingNearing,
        ),
        (BotStatusApplies { plan: true, ..BotStatusApplies::default() }, BotStatusKind::Plan),
    ];
    for (applies, expected) in cases {
        assert_eq!(pick_bot_status(&applies), Some(expected), "{applies:?}");
    }
}
