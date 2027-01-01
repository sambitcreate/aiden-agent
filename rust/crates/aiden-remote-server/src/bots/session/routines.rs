//! A Bot's routines, its suggested ones and what its routines reported, for a phone, on the shared
//! services of the desktop app and `aiden serve`.

use aiden_bots::routine_notifications::{BotNotificationFeed, BotNotificationFeedOptions};
use aiden_bots::routine_proposals::{BotRoutineProposalRespondInput, BotRoutineProposalService};
use aiden_bots::scheduled_routines::{
    BotRoutine, BotRoutineCreateInput, BotRoutineDeleteInput, BotRoutineService, BotRoutineUpdateInput,
};
use aiden_schedule::types::BotRoutineSchedule;

use super::*;

fn routine_data_from_real(routine: BotRoutine) -> RoutineData {
    RoutineData {
        id: routine.id,
        bot_id: routine.bot_id,
        name: routine.name,
        prompt: routine.prompt,
        schedule: routine
            .schedule
            .as_ref()
            .and_then(|schedule| serde_json::to_value(schedule).ok())
            .unwrap_or(SjValue::Null),
        timezone: routine.timezone,
        label: routine.label,
        enabled: routine.enabled,
        next_run_at: routine.next_run_at,
        last_run_at: routine.last_run_at,
        last_result: routine.last_result,
        last_error: routine.last_error,
        updated_at: routine.updated_at,
    }
}

fn routine_schedule_from_value(value: &SjValue) -> HostResult<BotRoutineSchedule> {
    serde_json::from_value(value.clone()).map_err(|_| HostError::msg("Invalid routine schedule."))
}

/// Puts a failed turn that can be sent again behind the reports that came after it: the phones offer Retry
/// only for the last entry of a chat. `reports` are the places of the entries that answer nobody.
pub(super) fn failed_turn_last(entries: &mut Vec<Value>, reports: &[usize]) {
    let Some(last_turn) = (0..entries.len()).rev().find(|place| !reports.contains(place)) else { return };
    if can_be_sent_again(&entries[last_turn]) {
        let failed = entries.remove(last_turn);
        entries.push(failed);
    }
}

fn can_be_sent_again(entry: &Value) -> bool {
    entry.get("type").and_then(Value::as_str) == Some("failed_turn") && entry.get("retryText").is_some()
}

/// Whether something new came in front of a failed turn that is `known`: a phone adds a single entry at the
/// end, so it needs the whole list.
pub(super) fn came_before_the_failed_turn(entries: &[Value], known: impl Fn(&str) -> bool) -> bool {
    let known = |entry: &Value| entry.get("id").and_then(Value::as_str).is_some_and(&known);
    match entries {
        [.., before, last] => can_be_sent_again(last) && known(last) && !known(before),
        _ => false,
    }
}

/// Runs store work off the async threads.
async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> HostResult<T> {
    tokio::task::spawn_blocking(work).await.map_err(|error| HostError::msg(error.to_string()))
}

impl RoutinesPort for BotRoutineService {
    fn list(&self, bot_id: String) -> BoxFut<'static, HostResult<Vec<RoutineData>>> {
        let service = self.clone();
        Box::pin(off_thread(move || service.list(&bot_id).into_iter().map(routine_data_from_real).collect()))
    }

    fn create(&self, input: RoutinePatch) -> BoxFut<'static, HostResult<RoutineData>> {
        let service = self.clone();
        Box::pin(async move {
            let input = BotRoutineCreateInput {
                schedule: routine_schedule_from_value(&input.schedule.unwrap_or(SjValue::Null))?,
                bot_id: input.bot_id,
                name: input.name.unwrap_or_default(),
                prompt: input.prompt.unwrap_or_default(),
                timezone: input.timezone,
                source_proposal_id: None,
                wake_up: None,
                enabled: input.enabled,
            };
            let routine = off_thread(move || service.create(input)).await?.map_err(HostError::msg)?;
            Ok(routine_data_from_real(routine))
        })
    }

    fn update(&self, input: RoutinePatch) -> BoxFut<'static, HostResult<RoutineData>> {
        let service = self.clone();
        Box::pin(async move {
            let input = BotRoutineUpdateInput {
                schedule: input.schedule.as_ref().map(routine_schedule_from_value).transpose()?,
                bot_id: input.bot_id,
                id: input.id.unwrap_or_default(),
                expected_updated_at: input.expected_updated_at.unwrap_or_default(),
                name: input.name,
                prompt: input.prompt,
                timezone: input.timezone,
                enabled: input.enabled,
            };
            let routine = off_thread(move || service.update(input)).await?.map_err(HostError::msg)?;
            Ok(routine_data_from_real(routine))
        })
    }

    fn delete(&self, input: RoutinePatch) -> BoxFut<'static, HostResult<()>> {
        let service = self.clone();
        let input = BotRoutineDeleteInput {
            bot_id: input.bot_id,
            id: input.id.unwrap_or_default(),
            expected_updated_at: input.expected_updated_at,
        };
        Box::pin(async move { off_thread(move || service.delete(input)).await?.map_err(HostError::msg) })
    }
}

impl ProposalsPort for BotRoutineProposalService {
    fn respond(&self, input: ProposalRespondInput) -> BoxFut<'static, Result<ProposalRespondResult, ProposalsError>> {
        let proposals = self.clone();
        Box::pin(async move {
            let input = BotRoutineProposalRespondInput {
                bot_id: input.bot_id,
                proposal_id: input.proposal_id,
                decision: input.decision,
                reason: None,
                settled_by: None,
            };
            let answer = off_thread(move || proposals.respond_remotely(input)).await;
            match answer.map_err(|error| ProposalsError::message(error.to_string()))? {
                Ok(answer) => Ok(ProposalRespondResult { status: answer.status, routine_id: answer.routine_id }),
                Err(message) if message.contains("no longer available") => {
                    Err(ProposalsError::code("routine_proposal_not_found", message))
                }
                Err(message) => Err(ProposalsError::message(message)),
            }
        })
    }
}

impl RoutineNotificationsPort for BotNotificationFeed {
    fn list(&self, since_ms: Option<i64>, options: NotificationOptions) -> BoxFut<'static, HostResult<Value>> {
        let feed = self.clone();
        let options = BotNotificationFeedOptions {
            issues: options.issues,
            peers: options.peers,
            messaging: options.messaging,
            access_requests: options.access_requests,
        };
        Box::pin(async move {
            let listed = off_thread(move || feed.list(since_ms, options)).await?.map_err(HostError::msg)?;
            let listed = serde_json::to_value(listed).map_err(|error| HostError::msg(error.to_string()))?;
            Ok(aj(&listed))
        })
    }
}
