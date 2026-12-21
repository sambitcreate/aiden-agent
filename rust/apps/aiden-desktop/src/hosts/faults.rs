//! The recovery card on faults whose feature crate cannot draw it (it does not depend on
//! `aiden-shell`).

use aiden_feature_browser::fault::{BrowserFault, run_fault_action};
use aiden_shell::recovery::{RecoveryAction, RecoveryNotice, RecoveryStep, recovery_card};
use rune::El;

use crate::app::App;

/// A browser fault: its cause, what is kept, its step, and Copy details for an engine failure.
pub(crate) fn browser_fault_card(app: &App, fault: &BrowserFault) -> El {
    let (p, t, _) = super::kit(app);
    let step = RecoveryStep::new(RecoveryAction::Retry).label(fault.action_label).key(fault.action_key);
    let mut notice =
        RecoveryNotice::new(fault.key, fault.title.clone(), fault.cause.clone(), fault.preserved.clone(), step)
            .blocked();
    if fault.details.is_some() {
        notice = notice.also(RecoveryStep::new(RecoveryAction::CopyDetails));
    }
    let fault = fault.clone();
    recovery_card::<App>(
        &notice,
        move |s, action, tx| match (action, &fault.details) {
            (RecoveryAction::CopyDetails, Some(details)) => tx.copy(details.clone()),
            _ => run_fault_action(s, &fault, tx),
        },
        &p,
        &t,
    )
}
