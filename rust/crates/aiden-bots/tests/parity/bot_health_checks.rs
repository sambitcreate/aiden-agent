//! port-of: main/services/bot-health/checks.test.ts

use std::cell::RefCell;
use std::rc::Rc;

use aiden_bots::health::{
    BotComputerCheck, BotHealthCheckDeps, BotHealthCheckId, BotHealthCheckResult, BotHealthCheckStatus,
    BotHealthReport, BotHealthStatus, BotHealthTrigger, DegradedConnection, ModelBindingCheck, ProviderAuthCheck,
    bot_health_status, run_bot_health_checks,
};

struct Deps {
    session_state: Box<dyn Fn(&str) -> Result<String, String>>,
    refresh_model_binding: Box<dyn Fn(&str) -> Result<ModelBindingCheck, String>>,
    provider_auth: Box<dyn Fn(&str) -> Result<ProviderAuthCheck, String>>,
    connections: Box<dyn Fn(&str) -> Result<Vec<DegradedConnection>, String>>,
    computer: Box<dyn Fn(&str) -> Result<BotComputerCheck, String>>,
}

impl BotHealthCheckDeps for Deps {
    fn session_state(&self, bot_id: &str) -> Result<String, String> {
        (self.session_state)(bot_id)
    }
    fn refresh_model_binding(&self, bot_id: &str) -> Result<ModelBindingCheck, String> {
        (self.refresh_model_binding)(bot_id)
    }
    fn provider_auth(&self, bot_id: &str) -> Result<ProviderAuthCheck, String> {
        (self.provider_auth)(bot_id)
    }
    fn connections(&self, bot_id: &str) -> Result<Vec<DegradedConnection>, String> {
        (self.connections)(bot_id)
    }
    fn computer(&self, bot_id: &str) -> Result<BotComputerCheck, String> {
        (self.computer)(bot_id)
    }
}

fn base_deps() -> (Rc<RefCell<Vec<String>>>, Deps) {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let deps = Deps {
        session_state: {
            let calls = calls.clone();
            Box::new(move |_| {
                calls.borrow_mut().push("state".to_owned());
                Ok("idle".to_owned())
            })
        },
        refresh_model_binding: {
            let calls = calls.clone();
            Box::new(move |_| {
                calls.borrow_mut().push("model".to_owned());
                Ok(ModelBindingCheck::Current)
            })
        },
        provider_auth: {
            let calls = calls.clone();
            Box::new(move |_| {
                calls.borrow_mut().push("auth".to_owned());
                Ok(ProviderAuthCheck::Ok)
            })
        },
        connections: {
            let calls = calls.clone();
            Box::new(move |_| {
                calls.borrow_mut().push("connections".to_owned());
                Ok(Vec::new())
            })
        },
        computer: {
            let calls = calls.clone();
            Box::new(move |_| {
                calls.borrow_mut().push("computer".to_owned());
                Ok(BotComputerCheck::None)
            })
        },
    };
    (calls, deps)
}

fn status_of(report: &BotHealthReport, id: BotHealthCheckId) -> Option<BotHealthCheckStatus> {
    report.results.iter().find(|result| result.id == id).map(|result| result.status)
}

fn run(deps: &Deps) -> BotHealthReport {
    run_bot_health_checks("bot-1", deps, BotHealthTrigger::Manual, None, 1)
}

/// ts: a stale model fingerprint is repaired, not reported
#[test]
fn a_stale_model_fingerprint_is_repaired_not_reported() {
    let (_calls, mut d) = base_deps();
    d.refresh_model_binding = Box::new(|_| Ok(ModelBindingCheck::Repaired));
    let report = run(&d);
    assert_eq!(status_of(&report, BotHealthCheckId::Model), Some(BotHealthCheckStatus::Repaired));
    assert_eq!(report.results.iter().any(|r| r.status == BotHealthCheckStatus::NeedsYou), false);
}

/// ts: a signed-out provider stops the network checks after it
#[test]
fn a_signed_out_provider_stops_the_network_checks_after_it() {
    let (calls, mut d) = base_deps();
    let calls_for_auth = calls.clone();
    d.provider_auth = Box::new(move |_| {
        calls_for_auth.borrow_mut().push("auth".to_owned());
        Ok(ProviderAuthCheck::SignedOut)
    });
    let report = run(&d);
    assert_eq!(status_of(&report, BotHealthCheckId::ProviderAuth), Some(BotHealthCheckStatus::NeedsYou));
    let auth = report.results.iter().find(|r| r.id == BotHealthCheckId::ProviderAuth).unwrap();
    assert_eq!(auth.failure.as_ref().map(|f| f.kind.as_str()), Some("sign_in"));
    assert_eq!(*calls.borrow(), vec!["state", "model", "auth"]);
    assert_eq!(status_of(&report, BotHealthCheckId::Connections), Some(BotHealthCheckStatus::Skipped));
}

/// ts: a degraded connection names the connection
#[test]
fn a_degraded_connection_names_the_connection() {
    let (_calls, mut d) = base_deps();
    d.connections = Box::new(|_| Ok(vec![DegradedConnection { id: "c1".to_owned(), label: "Gmail".to_owned() }]));
    let report = run(&d);
    let result = report.results.iter().find(|entry| entry.id == BotHealthCheckId::Connections).unwrap();
    assert_eq!(result.status, BotHealthCheckStatus::NeedsYou);
    assert_eq!(result.label, "Gmail needs reconnecting");
}

/// ts: the computer check only reads, and a stale computer needs the person
#[test]
fn the_computer_check_only_reads_and_a_stale_computer_needs_the_person() {
    let (calls, mut d) = base_deps();
    let calls_for_computer = calls.clone();
    d.computer = Box::new(move |_| {
        calls_for_computer.borrow_mut().push("computer".to_owned());
        Ok(BotComputerCheck::Stale)
    });
    let report = run(&d);
    assert_eq!(status_of(&report, BotHealthCheckId::Computer), Some(BotHealthCheckStatus::NeedsYou));
    assert_eq!(calls.borrow().iter().filter(|call| call.as_str() == "computer").count(), 1);
}

/// ts: a paused Bot is not checked further
#[test]
fn a_paused_bot_is_not_checked_further() {
    let (calls, mut d) = base_deps();
    d.session_state = Box::new(|_| Ok("paused".to_owned()));
    let report = run(&d);
    assert!(calls.borrow().is_empty());
    assert!(report.results.iter().all(|result| result.status == BotHealthCheckStatus::Skipped));
}

/// ts: a check that could not tell (offline, a passing error) raises nothing
#[test]
fn a_check_that_could_not_tell_raises_nothing() {
    type Override = fn(&mut Deps);
    let overrides: [Override; 3] = [
        |d| {
            d.refresh_model_binding = Box::new(|_| Err("socket hang up".to_owned()));
        },
        |d| {
            d.refresh_model_binding = Box::new(|_| Ok(ModelBindingCheck::Unknown));
        },
        |d| {
            d.provider_auth = Box::new(|_| Ok(ProviderAuthCheck::Unknown));
        },
    ];
    for apply in overrides {
        let (_calls, mut d) = base_deps();
        apply(&mut d);
        let report = run(&d);
        assert_eq!(report.results.iter().any(|r| r.status == BotHealthCheckStatus::NeedsYou), false);
    }
}

/// ts: a drifted model needs the person
#[test]
fn a_drifted_model_needs_the_person() {
    let (_calls, mut d) = base_deps();
    d.refresh_model_binding = Box::new(|_| Ok(ModelBindingCheck::Drifted));
    assert_eq!(status_of(&run(&d), BotHealthCheckId::Model), Some(BotHealthCheckStatus::NeedsYou));
}

/// ts: Bots open in another window is not a card
#[test]
fn bots_open_in_another_window_is_not_a_card() {
    let (_calls, mut d) = base_deps();
    d.session_state = Box::new(|_| Ok("unavailable".to_owned()));
    let report = run(&d);
    assert_eq!(report.results.iter().any(|r| r.status == BotHealthCheckStatus::NeedsYou), false);
}

/// ts: botHealthStatus prefers paused, then needs_you
#[test]
fn bot_health_status_prefers_paused_then_needs_you() {
    assert_eq!(bot_health_status(true, "idle", 2, None), BotHealthStatus::Paused);
    assert_eq!(bot_health_status(false, "idle", 1, None), BotHealthStatus::NeedsYou);
    assert_eq!(bot_health_status(false, "needs_model", 0, None), BotHealthStatus::NeedsYou);
    assert_eq!(bot_health_status(false, "idle", 0, None), BotHealthStatus::Ok);
    let report = BotHealthReport {
        bot_id: "b".to_owned(),
        checked_at: 1,
        trigger: BotHealthTrigger::Manual,
        routine_id: None,
        results: vec![BotHealthCheckResult {
            id: BotHealthCheckId::Model,
            status: BotHealthCheckStatus::Repaired,
            failure: None,
            label: "AI model".to_owned(),
        }],
    };
    assert_eq!(bot_health_status(false, "idle", 0, Some(&report)), BotHealthStatus::Ok);
}

trait FailureKindExt {
    fn as_str(&self) -> &'static str;
}
impl FailureKindExt for aiden_bots::health::BotRoutineFailureKind {
    fn as_str(&self) -> &'static str {
        match self {
            aiden_bots::health::BotRoutineFailureKind::Temporary => "temporary",
            aiden_bots::health::BotRoutineFailureKind::SignIn => "sign_in",
            aiden_bots::health::BotRoutineFailureKind::AccessChanged => "access_changed",
            aiden_bots::health::BotRoutineFailureKind::ModelSetup => "model_setup",
            aiden_bots::health::BotRoutineFailureKind::ToolError => "tool_error",
            aiden_bots::health::BotRoutineFailureKind::Stalled => "stalled",
            aiden_bots::health::BotRoutineFailureKind::Other => "other",
        }
    }
}
