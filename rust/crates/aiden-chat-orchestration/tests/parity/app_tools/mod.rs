//! The app-management tools of main #1129, each against a fake port.

use std::sync::{Arc, Mutex};

use aiden_app_proposals::{AppProposalService, NoProposalEvents, ProposalStore, ProposalView, StoredAppProposal};
use aiden_chat_orchestration::app_tools::ProposalTurn;
use aiden_core::{FakeClock, RandomIds};
use aiden_json::Value;
use aiden_tools::seam::{ToolCall, ToolResult, ToolSpec};

mod automation;
mod bots;
mod chats;
mod git;
mod mcp;
mod providers;
mod pull_request;
mod skill;
mod system;
mod utility;
mod workspaces;

#[derive(Default)]
struct MemoryStore(Mutex<Vec<StoredAppProposal>>);

impl ProposalStore for MemoryStore {
    fn load(&self) -> Result<Vec<StoredAppProposal>, String> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn save(&self, items: &[StoredAppProposal]) -> Result<(), String> {
        *self.0.lock().unwrap() = items.to_vec();
        Ok(())
    }
}

/// One reply in `chat-1`, workspace `ws-1`.
struct Reply {
    service: Arc<AppProposalService>,
    turn: Arc<ProposalTurn>,
}

impl Reply {
    fn new() -> Self {
        let service = Arc::new(AppProposalService::new(
            Arc::new(MemoryStore::default()),
            Arc::new(NoProposalEvents),
            Arc::new(FakeClock::new(1_760_000_000_000)),
            Arc::new(RandomIds),
        ));
        let turn = ProposalTurn::new("chat-1", Arc::clone(&service), Arc::new(RandomIds), Box::new(|_| {}));
        Self { service, turn: Arc::new(turn.in_workspace("ws-1", Some("Demo"))) }
    }

    fn shown(&self) -> usize {
        self.turn.refs().len()
    }

    /// The card an answer names.
    fn card(&self, answer: &Value) -> ProposalView {
        self.service.get(text(answer, "proposalId")).unwrap().expect("the card is stored")
    }

    fn payload(&self, answer: &Value) -> Value {
        self.service.payload(text(answer, "proposalId")).unwrap().expect("the card is stored").1
    }
}

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value.get(name).and_then(Value::as_str).unwrap_or_default()
}

/// A field that must be there.
fn at<'a>(value: &'a Value, name: &str) -> &'a Value {
    value.get(name).unwrap_or_else(|| panic!("no {name} in {value:?}"))
}

fn call(tool: &ToolSpec, arguments: Value) -> Result<ToolResult, String> {
    tool.call(&ToolCall::new("call-1", arguments), None).map_err(|error| error.message)
}

/// The JSON a call answers.
fn answer(tool: &ToolSpec, arguments: Value) -> Value {
    let result = call(tool, arguments).unwrap();
    aiden_json::parse(result.first_text().unwrap()).unwrap()
}

fn refused(tool: &ToolSpec, arguments: Value, words: &str) {
    let message = call(tool, arguments).expect_err("the call is refused");
    assert!(message.contains(words), "expected {words:?} in {message:?}");
}

fn is_outside(result: &ToolResult) -> bool {
    result.details.get("outside") == Some(&Value::Bool(true))
}
