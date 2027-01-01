//! From a request in the spending ledger back to the Bot's work that made it.

use super::*;

impl BotRoutineModelService {
    /// The claim whose request `input` is, when its answer was saved and its Bot is still the same one.
    pub fn claim_of_dispatch(&self, input: &SpendingDispatchInput) -> Result<Option<BotExecutionClaim>, String> {
        let digest = digest_json(&normalize_spending_dispatch(input)?);
        let (state, _) = self.load()?;
        let row = state
            .response_evidence
            .iter()
            .find(|row| row.observed && row.retired != Some(true) && digest_json(&row.dispatch) == digest);
        Ok(row.and_then(|row| self.get_claim(&row.facts.bot_id, &row.facts.claim_id, &row.facts.request_id).ok()))
    }
}
