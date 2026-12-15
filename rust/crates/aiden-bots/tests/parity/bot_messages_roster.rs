//! port-of: main/services/bot-messages/roster.test.ts

use std::cell::RefCell;

use aiden_bots::messages::roster::{BotRosterDeps, BotRosterSpendingError, project_bot_message_roster};
use aiden_bots::{BotDefinition, DEFAULT_BOT_AVATAR};

fn bot_fixture(id: &str, name: &str) -> BotDefinition {
    BotDefinition {
        id: id.to_owned(),
        revision: "rev-1".to_owned(),
        name: name.to_owned(),
        description: Some("Plans trips".to_owned()),
        instructions: "Plan trips.".to_owned(),
        avatar: DEFAULT_BOT_AVATAR,
        chat_activity: None,
        interruptions: None,
        self_wake_ups: None,
        accepts_bot_messages: None,
        messages_other_bots: None,
        thinking_level: None,
        created_at: 1,
        updated_at: 1,
    }
}

struct Deps<'a> {
    paused: &'a dyn Fn(&str) -> Result<bool, String>,
    has_model: &'a dyn Fn(&str) -> Result<bool, String>,
    spending: &'a dyn Fn(&str, &str) -> Result<Option<String>, BotRosterSpendingError>,
    reports: RefCell<Vec<String>>,
}

impl BotRosterDeps for Deps<'_> {
    fn paused(&self, id: &str) -> Result<bool, String> {
        (self.paused)(id)
    }
    fn has_model(&self, id: &str) -> Result<bool, String> {
        (self.has_model)(id)
    }
    fn spending_refusal(&self, id: &str, name: &str) -> Result<Option<String>, BotRosterSpendingError> {
        (self.spending)(id, name)
    }
    fn report(&self, id: &str, _error: &str) {
        self.reports.borrow_mut().push(id.to_owned());
    }
}

/// ts: roster reports local model, budget and pause availability independently for each Bot
#[test]
fn roster_reports_local_model_budget_and_pause_availability_independently() {
    let bots: Vec<BotDefinition> =
        ["ready", "paused", "no-model", "over-budget", "unreadable"].iter().map(|id| bot_fixture(id, id)).collect();
    let paused = |id: &str| {
        if id == "unreadable" {
            return Err("pause file damaged".to_owned());
        }
        Ok(id == "paused")
    };
    let has_model = |id: &str| Ok(id != "no-model");
    let spending = |id: &str, _name: &str| Ok((id == "over-budget").then(|| "Monthly limit reached".to_owned()));
    let deps = Deps { paused: &paused, has_model: &has_model, spending: &spending, reports: RefCell::new(Vec::new()) };
    let rows = project_bot_message_roster(&bots, &deps);
    assert_eq!(
        rows.iter().map(|row| (row.id.as_str(), row.unavailable.map(|u| u.as_str()))).collect::<Vec<_>>(),
        vec![
            ("ready", None),
            ("paused", Some("bot_paused")),
            ("no-model", Some("needs_model")),
            ("over-budget", Some("spending_limit")),
            ("unreadable", Some("unavailable")),
        ]
    );
    assert_eq!(*deps.reports.borrow(), vec!["unreadable"]);
}

/// ts: a Bot whose last request has an unknown cost stays reachable and is not reported as unreadable
#[test]
fn a_bot_whose_last_request_has_an_unknown_cost_stays_reachable() {
    let bots = vec![bot_fixture("unsure", "Unsure"), bot_fixture("broken", "Broken")];
    let paused = |_id: &str| Ok(false);
    let has_model = |_id: &str| Ok(true);
    let spending = |id: &str, _name: &str| {
        if id == "unsure" {
            return Err(BotRosterSpendingError::Uncertain("A previous request may have been billed.".to_owned()));
        }
        Err(BotRosterSpendingError::Other("spending file damaged".to_owned()))
    };
    let deps = Deps { paused: &paused, has_model: &has_model, spending: &spending, reports: RefCell::new(Vec::new()) };
    let rows = project_bot_message_roster(&bots, &deps);
    assert_eq!(
        rows.iter().map(|row| (row.id.as_str(), row.unavailable.map(|u| u.as_str()))).collect::<Vec<_>>(),
        vec![("unsure", None), ("broken", Some("unavailable"))]
    );
    assert_eq!(*deps.reports.borrow(), vec!["broken"]);
}
