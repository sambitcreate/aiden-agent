//! The approval cards on a phone's stream whose asker works on when the stream's turn ends: helpers in
//! the background. Such a card waits as long as its helper does. The turn's card lifetime does not
//! refuse it, and neither does the end of the turn, its Stop or the phone's removal: the host shows it
//! elsewhere then. (main has no such card: it cancels every open one at the end of the turn.)

use std::sync::Arc;

use aiden_json::Object;

use super::{Approval, Shared, State, StreamState, lock, obj_state};

/// `(approvalId) -> bool`: whether the card's asker works on when the stream's turn ends.
pub type OutlivesStream = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// No helper in the background lives longer (`MAX_DETACHED_DEADLINE_MS`), and it takes its card along.
pub(super) const HELPER_CARD_LIFETIME_MS: i64 = 24 * 60 * 60 * 1_000;

impl Shared {
    pub(super) fn outlives_stream(&self, approval_id: &str) -> bool {
        self.options.outlives_stream.as_ref().is_some_and(|outlives| outlives(approval_id))
    }

    /// The approvals of a stream that is stopped or taken away which are refused with it.
    pub(super) fn refused_with_stream(&self, approvals: Vec<(String, Approval)>) -> Vec<(String, Approval)> {
        approvals.into_iter().filter(|(id, _)| !self.outlives_stream(id)).collect()
    }

    /// Text, tools and new model calls say that the turn runs, and a phone drops its card when a status
    /// says so. While a background helper's card waits on the stream, the stream says that instead.
    pub(super) fn state_with_helper_cards(
        &self,
        state: &State,
        stream_id: &str,
        event_type: &str,
        payload: Object,
        next: Option<StreamState>,
    ) -> (Object, Option<StreamState>) {
        let waits = next == Some(StreamState::Running)
            && state.approvals.iter().any(|(id, card)| card.stream_id == stream_id && self.outlives_stream(id));
        if !waits {
            return (payload, next);
        }
        let waiting = StreamState::WaitingForApproval;
        (if event_type == "status" { obj_state(waiting.as_str()) } else { payload }, Some(waiting))
    }

    /// The card was answered or withdrawn elsewhere: the stream lets go of it and answers nobody.
    pub(super) fn retire_approval(this: &Arc<Self>, stream_id: &str, approval_id: &str) {
        let approval = {
            let mut state = lock(this);
            if state.approvals.get(approval_id).is_none_or(|approval| approval.stream_id != stream_id) {
                return;
            }
            state.approvals.shift_remove(approval_id)
        };
        if let Some(approval) = approval {
            Self::approval_settled(this, &approval, true);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::{Arc, Mutex};

    use aiden_json::{Value, json};
    use aiden_remote_proto::dto::ApprovalDecision;

    use super::super::{APPROVAL_LIFETIME_MS, StreamOptions, StreamOwner, StreamService};

    const PHONE: &str = "device-1";
    const STREAM: &str = "stream-1";

    struct Host {
        streams: StreamService,
        owner: StreamOwner,
        now: Arc<AtomicI64>,
        /// The answers that reached the host.
        answers: Arc<Mutex<Vec<String>>>,
    }

    /// A phone's running turn with a background helper's card ("helper") and one of its own ("own").
    fn host() -> Host {
        let now = Arc::new(AtomicI64::new(1_000));
        let answers: Arc<Mutex<Vec<String>>> = Arc::default();
        let (clock, heard) = (Arc::clone(&now), Arc::clone(&answers));
        let mut options = StreamOptions::new(
            Arc::new(move || clock.load(Ordering::SeqCst)),
            Arc::new(|_, _| true),
            Arc::new(move |id, decision, _, _| {
                let allowed = decision == ApprovalDecision::Allow;
                heard.lock().unwrap().push(format!("{id}:{}", if allowed { "allow" } else { "deny" }));
                true
            }),
        );
        options.outlives_stream = Some(Arc::new(|id| id == "helper"));
        let streams = StreamService::new(options).unwrap();
        let owner = streams.create(PHONE, STREAM, "chat-1", "turn-1").unwrap();
        for id in ["helper", "own"] {
            owner.send("chat:approval", &json!({ "approvalId": id, "summary": "Write", "toolName": "write" })).unwrap();
        }
        Host { streams, owner, now, answers }
    }

    impl Host {
        fn answers(&self) -> Vec<String> {
            self.answers.lock().unwrap().clone()
        }

        fn card(&self) -> Option<String> {
            self.streams.pending_approval(PHONE, STREAM).unwrap().map(|card| card.approval_id)
        }

        fn state(&self) -> Value {
            self.streams.status(PHONE, STREAM).unwrap().to_value().get("state").cloned().unwrap()
        }
    }

    #[tokio::test]
    async fn only_the_turns_own_card_is_refused_when_its_lifetime_ends() {
        let host = host();
        host.now.fetch_add(APPROVAL_LIFETIME_MS + 1, Ordering::SeqCst);
        assert_eq!(host.streams.approval_chat_id(PHONE, "helper").unwrap(), "chat-1");
        assert_eq!(host.answers(), ["own:deny"]);
        let key = "helper-card-answer-0001";
        host.streams.respond_approval(PHONE, "helper", ApprovalDecision::Allow, key, None).await.unwrap();
        assert_eq!(host.answers(), ["own:deny", "helper:allow"]);
    }

    #[tokio::test]
    async fn stopping_the_turn_or_removing_the_phone_refuses_only_the_turns_own_card() {
        let stopped = host();
        stopped.streams.cancel(PHONE, STREAM, "helper-card-stop-00001").await.unwrap();
        assert_eq!(stopped.answers(), ["own:deny"]);
        let removed = host();
        removed.streams.revoke_device(PHONE).await.unwrap();
        assert_eq!(removed.answers(), ["own:deny"]);
    }

    #[tokio::test]
    async fn the_stream_says_that_it_waits_until_the_helpers_card_is_gone() {
        let host = host();
        host.owner.send("chat:approval-withdrawn", &json!({ "approvalId": "own" })).unwrap();
        host.owner.send("chat:status", &json!({ "phase": "waiting-first-token" })).unwrap();
        host.owner.send("chat:delta", &json!({ "delta": "Still writing." })).unwrap();
        assert_eq!(host.state(), "waiting_for_approval".into());
        assert_eq!(host.card().as_deref(), Some("helper"));
        host.owner.send("chat:approval-withdrawn", &json!({ "approvalId": "helper" })).unwrap();
        assert_eq!(host.state(), "running".into());
        assert_eq!(host.card(), None);
        assert!(host.answers().is_empty(), "nobody is answered twice");
    }
}
