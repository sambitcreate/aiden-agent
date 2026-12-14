//! port-of: main/services/subagents/subagent-file-mutation-transaction.test.ts

use std::sync::{Arc, Mutex};

use aiden_subagent_tools::file_mutation::io::{
    MutatorClientStateKind, SubagentFileMutationCommit, SubagentFileMutatorError, SubagentFileMutatorFailure,
};
use aiden_subagent_tools::file_mutation::transaction::{
    FileMutationTransactionClient, SubagentFileMutationOutcome, commit_subagent_file_mutation,
};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

struct FakeTransactionClient {
    state: Mutex<MutatorClientStateKind>,
    commit_state_after: MutatorClientStateKind,
    commit_result: Mutex<Option<Result<SubagentFileMutationCommit, SubagentFileMutatorError>>>,
    finalize_result: Mutex<Option<Result<(), SubagentFileMutatorError>>>,
    preserve_result: Mutex<Option<Result<(), SubagentFileMutatorError>>>,
    calls: Mutex<Vec<String>>,
}

impl FakeTransactionClient {
    fn new(
        commit_state_after: MutatorClientStateKind,
        commit_result: Result<SubagentFileMutationCommit, SubagentFileMutatorError>,
        finalize_result: Result<(), SubagentFileMutatorError>,
        preserve_result: Result<(), SubagentFileMutatorError>,
    ) -> Self {
        Self {
            state: Mutex::new(MutatorClientStateKind::Prepared),
            commit_state_after,
            commit_result: Mutex::new(Some(commit_result)),
            finalize_result: Mutex::new(Some(finalize_result)),
            preserve_result: Mutex::new(Some(preserve_result)),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl FileMutationTransactionClient for FakeTransactionClient {
    fn current_state(&self) -> MutatorClientStateKind {
        *self.state.lock().unwrap()
    }

    async fn commit(
        &self,
        effect_id: &str,
        _signal: Option<&CancellationToken>,
    ) -> Result<SubagentFileMutationCommit, SubagentFileMutatorError> {
        self.calls.lock().unwrap().push(format!("commit:{effect_id}"));
        *self.state.lock().unwrap() = self.commit_state_after;
        self.commit_result.lock().unwrap().take().unwrap()
    }

    async fn finalize(
        &self,
        effect_id: &str,
        _signal: Option<&CancellationToken>,
    ) -> Result<(), SubagentFileMutatorError> {
        self.calls.lock().unwrap().push(format!("finalize:{effect_id}"));
        let res = self.finalize_result.lock().unwrap().take().unwrap();
        if res.is_ok() {
            *self.state.lock().unwrap() = MutatorClientStateKind::Idle;
        }
        res
    }

    async fn preserve(
        &self,
        effect_id: &str,
        _signal: Option<&CancellationToken>,
    ) -> Result<(), SubagentFileMutatorError> {
        self.calls.lock().unwrap().push(format!("preserve:{effect_id}"));
        let res = self.preserve_result.lock().unwrap().take().unwrap();
        if res.is_ok() {
            *self.state.lock().unwrap() = MutatorClientStateKind::Idle;
        }
        res
    }
}

fn commit_ok(recovery_name: Option<&str>) -> SubagentFileMutationCommit {
    SubagentFileMutationCommit {
        effect_id: "effect-1".to_owned(),
        effect_digest: "a".repeat(64),
        postimage_sha256: "b".repeat(64),
        postimage_bytes: 12,
        recovery_name: recovery_name.map(str::to_owned),
    }
}

/// ts: a clean commit removes its recovery file and reports success
#[tokio::test]
async fn a_clean_commit_removes_its_recovery_file_and_reports_success() {
    let client = Arc::new(FakeTransactionClient::new(
        MutatorClientStateKind::Committed,
        Ok(commit_ok(Some(".aiden-subagent-file-effect-1-00000000-0000-4000-8000-000000000001.tmp"))),
        Ok(()),
        Ok(()),
    ));
    let outcome = commit_subagent_file_mutation(client.as_ref(), "effect-1", None).await;
    assert_eq!(outcome, SubagentFileMutationOutcome::Committed);
    assert_eq!(client.calls(), vec!["commit:effect-1", "finalize:effect-1"]);
}

/// ts: creating a new file has no recovery file to finalize
#[tokio::test]
async fn creating_a_new_file_has_no_recovery_file_to_finalize() {
    let client =
        Arc::new(FakeTransactionClient::new(MutatorClientStateKind::Idle, Ok(commit_ok(None)), Ok(()), Ok(())));
    let outcome = commit_subagent_file_mutation(client.as_ref(), "effect-1", None).await;
    assert_eq!(outcome, SubagentFileMutationOutcome::Committed);
    assert_eq!(client.calls(), vec!["commit:effect-1"]);
}

/// ts: a refusal before publishing touches nothing further
#[tokio::test]
async fn a_refusal_before_publishing_touches_nothing_further() {
    let client = Arc::new(FakeTransactionClient::new(
        MutatorClientStateKind::Idle,
        Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::Conflict)),
        Ok(()),
        Ok(()),
    ));
    let outcome = commit_subagent_file_mutation(client.as_ref(), "effect-1", None).await;
    assert!(matches!(
        outcome,
        SubagentFileMutationOutcome::NotCommitted(ref error)
            if error.failure == SubagentFileMutatorFailure::Conflict
    ));
    assert_eq!(client.calls(), vec!["commit:effect-1"]);
}

/// ts: an unknown commit keeps recovery evidence and never reads as a clean failure
#[tokio::test]
async fn an_unknown_commit_keeps_recovery_evidence_and_never_reads_as_a_clean_failure() {
    let client = Arc::new(FakeTransactionClient::new(
        MutatorClientStateKind::Indeterminate,
        Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::Indeterminate)),
        Ok(()),
        Ok(()),
    ));
    let outcome = commit_subagent_file_mutation(client.as_ref(), "effect-1", None).await;
    assert!(matches!(
        outcome,
        SubagentFileMutationOutcome::Unknown(ref error)
            if error.failure == SubagentFileMutatorFailure::Indeterminate
    ));
    assert_eq!(client.calls(), vec!["commit:effect-1", "preserve:effect-1"]);
}

/// ts: a cleanup failure after publishing is still a committed write
#[tokio::test]
async fn a_cleanup_failure_after_publishing_is_still_a_committed_write() {
    // Recovery kept when finalize fails and preserve succeeds.
    let client_kept = Arc::new(FakeTransactionClient::new(
        MutatorClientStateKind::Committed,
        Ok(commit_ok(Some(".aiden-subagent-file-effect-1-00000000-0000-4000-8000-000000000001.tmp"))),
        Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed)),
        Ok(()),
    ));
    let outcome_kept = commit_subagent_file_mutation(client_kept.as_ref(), "effect-1", None).await;
    assert_eq!(outcome_kept, SubagentFileMutationOutcome::RecoveryKept);
    assert_eq!(client_kept.calls(), vec!["commit:effect-1", "finalize:effect-1", "preserve:effect-1"]);

    // Cleanup unknown when both finalize and preserve fail.
    let client_unknown = Arc::new(FakeTransactionClient::new(
        MutatorClientStateKind::Committed,
        Ok(commit_ok(Some(".aiden-subagent-file-effect-1-00000000-0000-4000-8000-000000000001.tmp"))),
        Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed)),
        Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::Indeterminate)),
    ));
    let outcome_unknown = commit_subagent_file_mutation(client_unknown.as_ref(), "effect-1", None).await;
    assert_eq!(outcome_unknown, SubagentFileMutationOutcome::CleanupUnknown);
    assert_eq!(client_unknown.calls(), vec!["commit:effect-1", "finalize:effect-1", "preserve:effect-1"]);
}
